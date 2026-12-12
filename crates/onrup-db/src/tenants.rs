//! Tenant queries.

use onrup_core::ids::TenantId;
use time::OffsetDateTime;

#[derive(Debug, Clone)]
pub struct Tenant {
    pub id: TenantId,
    pub email: String,
    pub display_name: String,
    pub role: String,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, sqlx::FromRow)]
struct TenantRow {
    id: uuid::Uuid,
    email: String,
    display_name: String,
    role: String,
    created_at: OffsetDateTime,
}

impl From<TenantRow> for Tenant {
    fn from(r: TenantRow) -> Self {
        Self {
            id: TenantId::from_uuid(r.id),
            email: r.email,
            display_name: r.display_name,
            role: r.role,
            created_at: r.created_at,
        }
    }
}

pub async fn find_by_email(
    db: impl sqlx::PgExecutor<'_>,
    email: &str,
) -> sqlx::Result<Option<Tenant>> {
    let row: Option<TenantRow> = sqlx::query_as(
        "SELECT id, email::text AS email, display_name, role, created_at
         FROM tenants WHERE email = $1::citext",
    )
    .bind(email)
    .fetch_optional(db)
    .await?;
    Ok(row.map(Into::into))
}

pub async fn find_by_id(
    db: impl sqlx::PgExecutor<'_>,
    id: TenantId,
) -> sqlx::Result<Option<Tenant>> {
    let row: Option<TenantRow> = sqlx::query_as(
        "SELECT id, email::text AS email, display_name, role, created_at
         FROM tenants WHERE id = $1",
    )
    .bind(id.as_uuid())
    .fetch_optional(db)
    .await?;
    Ok(row.map(Into::into))
}

pub async fn insert(
    db: impl sqlx::PgExecutor<'_>,
    email: &str,
    display_name: &str,
    role: &str,
) -> sqlx::Result<Tenant> {
    let id = TenantId::new();
    let row: TenantRow = sqlx::query_as(
        "INSERT INTO tenants (id, email, display_name, role)
         VALUES ($1, $2::citext, $3, $4)
         RETURNING id, email::text AS email, display_name, role, created_at",
    )
    .bind(id.as_uuid())
    .bind(email)
    .bind(display_name)
    .bind(role)
    .fetch_one(db)
    .await?;
    Ok(row.into())
}
