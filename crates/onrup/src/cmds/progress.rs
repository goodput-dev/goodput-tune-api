//! Emitting run progress events from background workers.
//!
//! The API emits events for the steps a tenant drives (create, submit, cancel).
//! Everything between queueing and completion happens out here, so without this
//! a submitted run goes silent for the entire time it is actually doing work —
//! which is precisely the window a caller most wants to watch.
//!
//! Emission is deliberately best-effort. `runs.state` is the system of record;
//! these events are a projection surface. A run that is genuinely provisioning
//! must not be reported as failed because the progress log was briefly
//! unwritable, and a worker must never abandon real work because it could not
//! narrate it.

use onrup_core::ids::{RunId, TenantId};
use onrup_core::operations::{OperationEvent, OperationState};
use onrup_storage::{events, Client};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

/// One progress emission.
pub struct Progress<'a> {
    pub state: OperationState,
    pub stage: &'a str,
    pub message: Option<String>,
    pub completed_units: u64,
    pub total_units: Option<u64>,
    pub checkpoint: Option<String>,
}

impl<'a> Progress<'a> {
    pub fn new(state: OperationState, label: &'a str) -> Self {
        Self {
            state,
            stage: label,
            message: None,
            completed_units: 0,
            total_units: None,
            checkpoint: None,
        }
    }

    #[must_use]
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }
}

/// Emit a progress event for a run, resolving its tenant first.
///
/// Workers hold a `run_id` but not a `tenant_id`, and the event key is
/// tenant-prefixed. Looking it up here keeps every call site to one line and
/// keeps the tenant scoping in one place rather than reconstructed per worker.
///
/// Never returns an error: failures are logged and swallowed. See the module
/// docs for why.
pub async fn emit_run(pool: &PgPool, s3: &Client, run_id: Uuid, progress: Progress<'_>) {
    let tenant_id: Result<Option<(Uuid,)>, _> =
        sqlx::query_as("SELECT tenant_id FROM runs WHERE id = $1")
            .bind(run_id)
            .fetch_optional(pool)
            .await;

    let tenant_id = match tenant_id {
        Ok(Some((id,))) => TenantId::from_uuid(id),
        Ok(None) => {
            tracing::warn!(%run_id, "cannot emit progress: no such run");
            return;
        }
        Err(e) => {
            tracing::warn!(%run_id, error = %e, "cannot emit progress: tenant lookup failed");
            return;
        }
    };

    let event = OperationEvent {
        seq: 0, // assigned by the store
        state: progress.state,
        stage: progress.stage.to_string(),
        completed_units: progress.completed_units,
        total_units: progress.total_units,
        checkpoint: progress.checkpoint,
        message: progress.message,
        at: OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
    };

    let operation_id = RunId::from_uuid(run_id).to_string();
    if let Err(e) = events::append(s3, &tenant_id, "runs", &operation_id, event).await {
        tracing::warn!(%run_id, error = %e, "could not append run progress event");
    }
}

/// Emit for the run an instance belongs to, when the caller only has the
/// instance.
///
/// The heartbeat watcher works in instance terms; a caller watching progress
/// thinks in runs. An instance attached to something other than a run is
/// silently skipped rather than mis-filed under `runs/`.
pub async fn emit_for_instance(
    pool: &PgPool,
    s3: &Client,
    instance_id: Uuid,
    progress: Progress<'_>,
) {
    let parent: Result<Option<(String, Uuid)>, _> =
        sqlx::query_as("SELECT parent_kind, parent_id FROM instances WHERE id = $1")
            .bind(instance_id)
            .fetch_optional(pool)
            .await;

    match parent {
        Ok(Some((kind, parent_id))) if kind == "run" => {
            emit_run(pool, s3, parent_id, progress).await;
        }
        Ok(Some((kind, _))) => {
            tracing::debug!(%instance_id, kind, "instance is not attached to a run; no event");
        }
        Ok(None) => tracing::warn!(%instance_id, "cannot emit progress: no such instance"),
        Err(e) => {
            tracing::warn!(%instance_id, error = %e, "cannot emit progress: parent lookup failed");
        }
    }
}
