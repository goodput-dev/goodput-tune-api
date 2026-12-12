//! Generic job-queue runtime over the `q_*` tables (migration 11).
//!
//! Each queue is a Postgres table with a fixed shape `(id, payload, not_before,
//! attempts, last_error, claimed_by, claimed_at, created_at)`. `Queue<P>` is a
//! typed accessor: the caller picks the table name once and reads/writes
//! payloads of type `P` (any `Serialize + DeserializeOwned`).
//!
//! Claim semantics: `SELECT ... FOR UPDATE SKIP LOCKED`. A lease reaper task
//! (`spawn_lease_reaper`) periodically releases jobs whose lease expired
//! without `complete` or `fail`.

use std::marker::PhantomData;
use std::time::Duration;

use serde::{de::DeserializeOwned, Serialize};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

/// One queue, parametrised by table name and payload type.
#[derive(Debug)]
pub struct Queue<P> {
    pool: PgPool,
    table: &'static str,
    _phantom: PhantomData<P>,
}

#[derive(Debug, Clone)]
pub struct Job<P> {
    pub id: Uuid,
    pub payload: P,
    pub attempts: i32,
    pub last_error: Option<String>,
    pub created_at: OffsetDateTime,
    pub claimed_by: String,
    pub claimed_at: OffsetDateTime,
}

#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    #[error("sqlx error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("payload encode failure: {0}")]
    Encode(serde_json::Error),
    #[error("payload decode failure: {0}")]
    Decode(serde_json::Error),
}

impl<P> Queue<P>
where
    P: Serialize + DeserializeOwned + Send + Unpin + 'static,
{
    /// New queue handle. `table` must be a static string and must match one of
    /// the `q_*` tables created by migration 11. We use string concatenation
    /// for the table name; payload + ids go through parameterised queries.
    pub fn new(pool: PgPool, table: &'static str) -> Self {
        assert!(table.starts_with("q_"), "queue table names start with q_");
        Self {
            pool,
            table,
            _phantom: PhantomData,
        }
    }

    /// Enqueue a job. `not_before` defaults to now if `None`.
    pub async fn enqueue(
        &self,
        payload: &P,
        not_before: Option<OffsetDateTime>,
    ) -> Result<Uuid, QueueError> {
        let id = Uuid::now_v7();
        let payload_json = serde_json::to_value(payload).map_err(QueueError::Encode)?;
        let nb = not_before.unwrap_or_else(OffsetDateTime::now_utc);
        let sql = format!(
            "INSERT INTO {tbl} (id, payload, not_before) VALUES ($1, $2, $3)",
            tbl = self.table
        );
        sqlx::query(&sql)
            .bind(id)
            .bind(&payload_json)
            .bind(nb)
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    /// Atomically claim the next ready job for `claimed_by`. Returns `None`
    /// if the queue is empty or every ready job is locked.
    pub async fn claim(&self, claimed_by: &str) -> Result<Option<Job<P>>, QueueError> {
        let sql = format!(
            r"
            UPDATE {tbl} SET
                claimed_by = $1,
                claimed_at = now(),
                attempts   = attempts + 1
            WHERE id = (
                SELECT id FROM {tbl}
                WHERE claimed_by IS NULL AND not_before <= now()
                ORDER BY not_before, created_at
                FOR UPDATE SKIP LOCKED
                LIMIT 1
            )
            RETURNING id, payload, attempts, last_error, created_at, claimed_at
            ",
            tbl = self.table
        );
        let row: Option<(
            Uuid,
            serde_json::Value,
            i32,
            Option<String>,
            OffsetDateTime,
            OffsetDateTime,
        )> = sqlx::query_as(&sql)
            .bind(claimed_by)
            .fetch_optional(&self.pool)
            .await?;
        let Some((id, payload_json, attempts, last_error, created_at, claimed_at)) = row else {
            return Ok(None);
        };
        let payload: P = serde_json::from_value(payload_json).map_err(QueueError::Decode)?;
        Ok(Some(Job {
            id,
            payload,
            attempts,
            last_error,
            created_at,
            claimed_by: claimed_by.to_string(),
            claimed_at,
        }))
    }

    /// Mark a claimed job complete (deletes the row).
    pub async fn complete(&self, id: Uuid) -> Result<(), QueueError> {
        let sql = format!("DELETE FROM {tbl} WHERE id = $1", tbl = self.table);
        sqlx::query(&sql).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    /// Mark a job failed and schedule a retry. The job stays in the queue with
    /// `not_before = now() + backoff` and `claimed_by` cleared.
    pub async fn fail(&self, id: Uuid, err: &str, backoff: Duration) -> Result<(), QueueError> {
        let sql = format!(
            r"
            UPDATE {tbl} SET
                claimed_by = NULL,
                claimed_at = NULL,
                last_error = $2,
                not_before = now() + ($3 || ' seconds')::interval
            WHERE id = $1
            ",
            tbl = self.table
        );
        sqlx::query(&sql)
            .bind(id)
            .bind(err)
            .bind(i64::try_from(backoff.as_secs()).unwrap_or(i64::MAX))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Release leases older than `lease`: rows claimed but never completed
    /// drop their `claimed_by` so the next `claim` will pick them up. Returns
    /// the number of rows released.
    pub async fn reap_expired_leases(&self, lease: Duration) -> Result<u64, QueueError> {
        let sql = format!(
            r"
            UPDATE {tbl} SET claimed_by = NULL, claimed_at = NULL
            WHERE claimed_by IS NOT NULL
              AND claimed_at < now() - ($1 || ' seconds')::interval
            ",
            tbl = self.table
        );
        let res = sqlx::query(&sql)
            .bind(i64::try_from(lease.as_secs()).unwrap_or(i64::MAX))
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    pub fn table(&self) -> &'static str {
        self.table
    }
}

/// Spawn a background task that periodically reaps expired leases on `q`.
/// Returns a handle that, when dropped, cancels the task.
pub fn spawn_lease_reaper<P>(
    q: Queue<P>,
    lease: Duration,
    tick: Duration,
) -> tokio::task::JoinHandle<()>
where
    P: Serialize + DeserializeOwned + Send + Sync + Unpin + 'static,
{
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(tick);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            match q.reap_expired_leases(lease).await {
                Ok(n) if n > 0 => {
                    tracing::info!(table = q.table(), released = n, "released expired leases");
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(table = q.table(), ?err, "lease reaper failed");
                }
            }
        }
    })
}

// Known queue table names. Use these so subcommand callers don't typo strings.
pub mod tables {
    pub const VALIDATE_DATASET: &str = "q_validate_dataset";
    pub const FORMAT_ADAPT: &str = "q_format_adapt";
    pub const MATCH_RUN: &str = "q_match_run";
    pub const PROVISION_INSTANCE: &str = "q_provision_instance";
    pub const WARM_POD: &str = "q_warm_pod";
    pub const RECOMPACT: &str = "q_recompact";
    pub const RECONCILE: &str = "q_reconcile";
    pub const HF_PUBLISH: &str = "q_hf_publish";
}
