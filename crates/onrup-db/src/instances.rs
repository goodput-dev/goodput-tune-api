//! Instance row helpers. Reads + writes for the `instances` table.
//!
//! Used by the train- and serve-orchestrators (to insert + transition) and by
//! the internal heartbeat endpoint (to record `last_heartbeat_at`).

use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct InstanceRow {
    pub id: Uuid,
    pub state: String,
    pub marketplace_id: String,
    pub marketplace_instance_id: Option<String>,
    pub marketplace_host_id: Option<String>,
    pub gpu_class: String,
    pub dph_cents: i32,
    pub max_lifetime_seconds: i32,
    pub parent_kind: String,
    pub parent_id: Uuid,
    pub created_at: OffsetDateTime,
    pub last_heartbeat_at: Option<OffsetDateTime>,
    pub destroyed_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone)]
pub struct NewInstance<'a> {
    pub id: Uuid,
    pub state: &'a str,
    pub marketplace_id: &'a str,
    pub gpu_class: &'a str,
    pub dph_cents: i32,
    pub max_lifetime_seconds: i32,
    pub parent_kind: &'a str,
    pub parent_id: Uuid,
}

/// Insert an instance row in a pre-provisioned state (e.g. `Requested`).
pub async fn insert(pool: &PgPool, n: NewInstance<'_>) -> sqlx::Result<InstanceRow> {
    sqlx::query_as::<_, InstanceRow>(
        r"
        INSERT INTO instances (
            id, state, marketplace_id, gpu_class, dph_cents,
            max_lifetime_seconds, parent_kind, parent_id
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        RETURNING *
        ",
    )
    .bind(n.id)
    .bind(n.state)
    .bind(n.marketplace_id)
    .bind(n.gpu_class)
    .bind(n.dph_cents)
    .bind(n.max_lifetime_seconds)
    .bind(n.parent_kind)
    .bind(n.parent_id)
    .fetch_one(pool)
    .await
}

pub async fn find_by_id(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<InstanceRow>> {
    sqlx::query_as::<_, InstanceRow>("SELECT * FROM instances WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Record a heartbeat from the on-box agent. Idempotent — repeated calls just
/// bump the timestamp. Returns the row.
pub async fn record_heartbeat(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<InstanceRow>> {
    sqlx::query_as::<_, InstanceRow>(
        "UPDATE instances SET last_heartbeat_at = now() WHERE id = $1 RETURNING *",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Transition state. Idempotent if the requested state equals the current one.
pub async fn set_state(pool: &PgPool, id: Uuid, state: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE instances SET state = $2 WHERE id = $1")
        .bind(id)
        .bind(state)
        .execute(pool)
        .await?;
    Ok(())
}

/// Mark the instance destroyed (FSM terminal); sets `destroyed_at` if NULL.
pub async fn set_destroyed(pool: &PgPool, id: Uuid, terminal_state: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE instances SET state = $2, destroyed_at = COALESCE(destroyed_at, now()) WHERE id = $1",
    )
    .bind(id)
    .bind(terminal_state)
    .execute(pool)
    .await?;
    Ok(())
}

/// Set the marketplace-side identifiers once we know them. Called after
/// `create_instance` returns.
pub async fn set_marketplace_handle(
    pool: &PgPool,
    id: Uuid,
    marketplace_instance_id: &str,
    marketplace_host_id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        UPDATE instances SET
            marketplace_instance_id = $2,
            marketplace_host_id = $3
        WHERE id = $1
        ",
    )
    .bind(id)
    .bind(marketplace_instance_id)
    .bind(marketplace_host_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Instances that are live but haven't heartbeated in `seconds_since_last`.
pub async fn stale_live(pool: &PgPool, seconds_since_last: i64) -> sqlx::Result<Vec<InstanceRow>> {
    sqlx::query_as::<_, InstanceRow>(
        r"
        SELECT * FROM instances
        WHERE state IN ('Bid','Live','Draining')
          AND (last_heartbeat_at IS NULL
               OR last_heartbeat_at < now() - ($1 || ' seconds')::interval)
          AND destroyed_at IS NULL
        ",
    )
    .bind(seconds_since_last)
    .fetch_all(pool)
    .await
}

/// All not-destroyed instances on a given marketplace. Used by the janitor.
pub async fn live_on_marketplace(
    pool: &PgPool,
    marketplace_id: &str,
) -> sqlx::Result<Vec<InstanceRow>> {
    sqlx::query_as::<_, InstanceRow>(
        r"
        SELECT * FROM instances
        WHERE marketplace_id = $1 AND destroyed_at IS NULL
        ",
    )
    .bind(marketplace_id)
    .fetch_all(pool)
    .await
}
