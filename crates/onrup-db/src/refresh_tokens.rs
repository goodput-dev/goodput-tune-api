//! Refresh tokens. Stored as hashes, single-use rotation.
//!
//! The plaintext refresh token is set as an HttpOnly cookie on the client.
//! The server hashes it (blake3) and stores only the hash. On `POST /refresh`,
//! we look up the hash, mark it used, and issue both a new access JWT *and* a
//! new refresh token. Re-presentation of an already-used refresh token is a
//! strong compromise indicator and revokes all of the user's sessions.

use onrup_core::ids::TenantId;
use time::OffsetDateTime;

#[derive(Debug, Clone)]
pub struct RefreshToken {
    pub id: uuid::Uuid,
    pub tenant_id: TenantId,
    pub token_hash: String,
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    pub revoked_at: Option<OffsetDateTime>,
    pub used_at: Option<OffsetDateTime>,
}

#[derive(Debug, sqlx::FromRow)]
struct Row {
    id: uuid::Uuid,
    tenant_id: uuid::Uuid,
    token_hash: String,
    created_at: OffsetDateTime,
    expires_at: OffsetDateTime,
    revoked_at: Option<OffsetDateTime>,
    used_at: Option<OffsetDateTime>,
}

impl From<Row> for RefreshToken {
    fn from(r: Row) -> Self {
        Self {
            id: r.id,
            tenant_id: TenantId::from_uuid(r.tenant_id),
            token_hash: r.token_hash,
            created_at: r.created_at,
            expires_at: r.expires_at,
            revoked_at: r.revoked_at,
            used_at: r.used_at,
        }
    }
}

pub async fn insert(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
    token_hash: &str,
    expires_at: OffsetDateTime,
) -> sqlx::Result<RefreshToken> {
    let id = {
        // Project standard: UUIDv7 everywhere.
        let now = OffsetDateTime::now_utc();
        let secs = u64::try_from(now.unix_timestamp()).unwrap_or(0);
        let ts = uuid::Timestamp::from_unix(uuid::NoContext, secs, now.nanosecond());
        uuid::Uuid::new_v7(ts)
    };
    let row: Row = sqlx::query_as(
        "INSERT INTO refresh_tokens (id, tenant_id, token_hash, expires_at)
         VALUES ($1, $2, $3, $4)
         RETURNING id, tenant_id, token_hash, created_at, expires_at, revoked_at, used_at",
    )
    .bind(id)
    .bind(tenant_id.as_uuid())
    .bind(token_hash)
    .bind(expires_at)
    .fetch_one(db)
    .await?;
    Ok(row.into())
}

/// Look up by hash. Returns the row regardless of state — caller decides.
pub async fn find_by_hash(
    db: impl sqlx::PgExecutor<'_>,
    hash: &str,
) -> sqlx::Result<Option<RefreshToken>> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT id, tenant_id, token_hash, created_at, expires_at, revoked_at, used_at
         FROM refresh_tokens WHERE token_hash = $1",
    )
    .bind(hash)
    .fetch_optional(db)
    .await?;
    Ok(row.map(Into::into))
}

pub async fn mark_used(db: impl sqlx::PgExecutor<'_>, id: uuid::Uuid) -> sqlx::Result<u64> {
    let result =
        sqlx::query("UPDATE refresh_tokens SET used_at = now() WHERE id = $1 AND used_at IS NULL")
            .bind(id)
            .execute(db)
            .await?;
    Ok(result.rows_affected())
}

pub async fn revoke(db: impl sqlx::PgExecutor<'_>, id: uuid::Uuid) -> sqlx::Result<u64> {
    let result = sqlx::query("UPDATE refresh_tokens SET revoked_at = now() WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(result.rows_affected())
}

/// Revoke every refresh token for a tenant. Used when we detect refresh-token
/// reuse — a strong compromise indicator.
pub async fn revoke_all_for_tenant(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "UPDATE refresh_tokens SET revoked_at = now()
         WHERE tenant_id = $1 AND revoked_at IS NULL",
    )
    .bind(tenant_id.as_uuid())
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}
