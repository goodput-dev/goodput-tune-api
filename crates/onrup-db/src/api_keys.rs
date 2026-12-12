//! API-key queries. The plaintext token is the JWT itself; only `id` (the
//! `kid` claim) and metadata live in the DB. Verification happens at the JWT
//! layer; this row exists so we can revoke without re-issuing the signing key.

use onrup_core::ids::{ApiKeyId, TenantId};
use time::OffsetDateTime;

#[derive(Debug, Clone)]
pub struct ApiKey {
    pub id: ApiKeyId,
    pub tenant_id: TenantId,
    pub label: String,
    pub jwt_kid: String,
    pub scopes: Vec<String>,
    pub created_at: OffsetDateTime,
    pub revoked_at: Option<OffsetDateTime>,
}

#[derive(Debug, sqlx::FromRow)]
struct ApiKeyRow {
    id: uuid::Uuid,
    tenant_id: uuid::Uuid,
    label: String,
    jwt_kid: String,
    scopes: Vec<String>,
    created_at: OffsetDateTime,
    revoked_at: Option<OffsetDateTime>,
}

impl From<ApiKeyRow> for ApiKey {
    fn from(r: ApiKeyRow) -> Self {
        Self {
            id: ApiKeyId::from_uuid(r.id),
            tenant_id: TenantId::from_uuid(r.tenant_id),
            label: r.label,
            jwt_kid: r.jwt_kid,
            scopes: r.scopes,
            created_at: r.created_at,
            revoked_at: r.revoked_at,
        }
    }
}

/// Insert a new api_key row. Caller generates the JWT and uses its `kid` claim
/// here; we never store the JWT itself.
pub async fn insert(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
    label: &str,
    jwt_kid: &str,
    scopes: &[String],
) -> sqlx::Result<ApiKey> {
    let id = ApiKeyId::new();
    let row: ApiKeyRow = sqlx::query_as(
        "INSERT INTO api_keys (id, tenant_id, label, jwt_kid, scopes)
         VALUES ($1, $2, $3, $4, $5)
         RETURNING id, tenant_id, label, jwt_kid, scopes, created_at, revoked_at",
    )
    .bind(id.as_uuid())
    .bind(tenant_id.as_uuid())
    .bind(label)
    .bind(jwt_kid)
    .bind(scopes)
    .fetch_one(db)
    .await?;
    Ok(row.into())
}

/// Look up an api-key row by its JWT `kid`. Returns Some only for non-revoked rows.
pub async fn find_active_by_kid(
    db: impl sqlx::PgExecutor<'_>,
    kid: &str,
) -> sqlx::Result<Option<ApiKey>> {
    let row: Option<ApiKeyRow> = sqlx::query_as(
        "SELECT id, tenant_id, label, jwt_kid, scopes, created_at, revoked_at
         FROM api_keys WHERE jwt_kid = $1 AND revoked_at IS NULL",
    )
    .bind(kid)
    .fetch_optional(db)
    .await?;
    Ok(row.map(Into::into))
}

/// List all api-keys for a tenant (including revoked, for audit).
pub async fn list_by_tenant(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
) -> sqlx::Result<Vec<ApiKey>> {
    let rows: Vec<ApiKeyRow> = sqlx::query_as(
        "SELECT id, tenant_id, label, jwt_kid, scopes, created_at, revoked_at
         FROM api_keys WHERE tenant_id = $1 ORDER BY created_at DESC",
    )
    .bind(tenant_id.as_uuid())
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// Mark an api-key revoked. Idempotent — re-revoking is a no-op.
pub async fn revoke(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
    id: ApiKeyId,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "UPDATE api_keys SET revoked_at = now()
         WHERE id = $1 AND tenant_id = $2 AND revoked_at IS NULL",
    )
    .bind(id.as_uuid())
    .bind(tenant_id.as_uuid())
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}
