//! Magic-link codes. One-time, hashed.

use time::OffsetDateTime;

#[derive(Debug, Clone)]
pub struct MagicLinkCode {
    pub code_hash: String,
    pub email: String,
    pub expires_at: OffsetDateTime,
    pub used_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, sqlx::FromRow)]
struct Row {
    code_hash: String,
    email: String,
    expires_at: OffsetDateTime,
    used_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
}

impl From<Row> for MagicLinkCode {
    fn from(r: Row) -> Self {
        Self {
            code_hash: r.code_hash,
            email: r.email,
            expires_at: r.expires_at,
            used_at: r.used_at,
            created_at: r.created_at,
        }
    }
}

pub async fn insert(
    db: impl sqlx::PgExecutor<'_>,
    code_hash: &str,
    email: &str,
    expires_at: OffsetDateTime,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO magic_link_codes (code_hash, email, expires_at)
         VALUES ($1, $2::citext, $3)",
    )
    .bind(code_hash)
    .bind(email)
    .bind(expires_at)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn find(
    db: impl sqlx::PgExecutor<'_>,
    code_hash: &str,
) -> sqlx::Result<Option<MagicLinkCode>> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT code_hash, email::text AS email, expires_at, used_at, created_at
         FROM magic_link_codes WHERE code_hash = $1",
    )
    .bind(code_hash)
    .fetch_optional(db)
    .await?;
    Ok(row.map(Into::into))
}

/// Mark a code used. Returns rows-affected; 0 means it was already used.
pub async fn mark_used(db: impl sqlx::PgExecutor<'_>, code_hash: &str) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "UPDATE magic_link_codes SET used_at = now()
         WHERE code_hash = $1 AND used_at IS NULL",
    )
    .bind(code_hash)
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}
