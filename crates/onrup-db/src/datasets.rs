//! Dataset + dataset_formats queries.

use onrup_core::ids::{DatasetFormatId, DatasetId, TenantId};
use time::OffsetDateTime;

#[derive(Debug, Clone)]
pub struct Dataset {
    pub id: DatasetId,
    pub tenant_id: TenantId,
    pub name: String,
    pub state: String, // Dataset FSM state
    pub source_format: String,
    pub s3_raw_prefix: String,
    pub validation_report_key: Option<String>,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, sqlx::FromRow)]
struct DatasetRow {
    id: uuid::Uuid,
    tenant_id: uuid::Uuid,
    name: String,
    state: String,
    source_format: String,
    s3_raw_prefix: String,
    validation_report_key: Option<String>,
    created_at: OffsetDateTime,
}

impl From<DatasetRow> for Dataset {
    fn from(r: DatasetRow) -> Self {
        Self {
            id: DatasetId::from_uuid(r.id),
            tenant_id: TenantId::from_uuid(r.tenant_id),
            name: r.name,
            state: r.state,
            source_format: r.source_format,
            s3_raw_prefix: r.s3_raw_prefix,
            validation_report_key: r.validation_report_key,
            created_at: r.created_at,
        }
    }
}

pub async fn insert(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
    name: &str,
    source_format: &str,
    s3_raw_prefix: &str,
) -> sqlx::Result<Dataset> {
    let id = DatasetId::new();
    let row: DatasetRow = sqlx::query_as(
        "INSERT INTO datasets (id, tenant_id, name, state, source_format, s3_raw_prefix)
         VALUES ($1, $2, $3, 'Uploading', $4, $5)
         RETURNING id, tenant_id, name, state, source_format, s3_raw_prefix,
                   validation_report_key, created_at",
    )
    .bind(id.as_uuid())
    .bind(tenant_id.as_uuid())
    .bind(name)
    .bind(source_format)
    .bind(s3_raw_prefix)
    .fetch_one(db)
    .await?;
    Ok(row.into())
}

pub async fn list_by_tenant(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
) -> sqlx::Result<Vec<Dataset>> {
    let rows: Vec<DatasetRow> = sqlx::query_as(
        "SELECT id, tenant_id, name, state, source_format, s3_raw_prefix,
                validation_report_key, created_at
         FROM datasets WHERE tenant_id = $1 ORDER BY created_at DESC",
    )
    .bind(tenant_id.as_uuid())
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

pub async fn find_by_id(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
    id: DatasetId,
) -> sqlx::Result<Option<Dataset>> {
    let row: Option<DatasetRow> = sqlx::query_as(
        "SELECT id, tenant_id, name, state, source_format, s3_raw_prefix,
                validation_report_key, created_at
         FROM datasets WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id.as_uuid())
    .bind(tenant_id.as_uuid())
    .fetch_optional(db)
    .await?;
    Ok(row.map(Into::into))
}

pub async fn update_state(
    db: impl sqlx::PgExecutor<'_>,
    id: DatasetId,
    state: &str,
) -> sqlx::Result<u64> {
    let result = sqlx::query("UPDATE datasets SET state = $2 WHERE id = $1")
        .bind(id.as_uuid())
        .bind(state)
        .execute(db)
        .await?;
    Ok(result.rows_affected())
}

pub async fn set_validation_report_key(
    db: impl sqlx::PgExecutor<'_>,
    id: DatasetId,
    key: &str,
) -> sqlx::Result<u64> {
    let result = sqlx::query("UPDATE datasets SET validation_report_key = $2 WHERE id = $1")
        .bind(id.as_uuid())
        .bind(key)
        .execute(db)
        .await?;
    Ok(result.rows_affected())
}

// ---- dataset_formats ----

#[derive(Debug, Clone)]
pub struct DatasetFormat {
    pub id: DatasetFormatId,
    pub dataset_id: DatasetId,
    pub target_format: String,
    pub state: String,
    pub s3_prefix: String,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, sqlx::FromRow)]
struct DatasetFormatRow {
    id: uuid::Uuid,
    dataset_id: uuid::Uuid,
    target_format: String,
    state: String,
    s3_prefix: String,
    created_at: OffsetDateTime,
}

impl From<DatasetFormatRow> for DatasetFormat {
    fn from(r: DatasetFormatRow) -> Self {
        Self {
            id: DatasetFormatId::from_uuid(r.id),
            dataset_id: DatasetId::from_uuid(r.dataset_id),
            target_format: r.target_format,
            state: r.state,
            s3_prefix: r.s3_prefix,
            created_at: r.created_at,
        }
    }
}

pub async fn insert_format(
    db: impl sqlx::PgExecutor<'_>,
    dataset_id: DatasetId,
    target_format: &str,
    state: &str,
    s3_prefix: &str,
) -> sqlx::Result<DatasetFormat> {
    let id = DatasetFormatId::new();
    let row: DatasetFormatRow = sqlx::query_as(
        "INSERT INTO dataset_formats (id, dataset_id, target_format, state, s3_prefix)
         VALUES ($1, $2, $3, $4, $5)
         RETURNING id, dataset_id, target_format, state, s3_prefix, created_at",
    )
    .bind(id.as_uuid())
    .bind(dataset_id.as_uuid())
    .bind(target_format)
    .bind(state)
    .bind(s3_prefix)
    .fetch_one(db)
    .await?;
    Ok(row.into())
}

pub async fn list_formats(
    db: impl sqlx::PgExecutor<'_>,
    dataset_id: DatasetId,
) -> sqlx::Result<Vec<DatasetFormat>> {
    let rows: Vec<DatasetFormatRow> = sqlx::query_as(
        "SELECT id, dataset_id, target_format, state, s3_prefix, created_at
         FROM dataset_formats WHERE dataset_id = $1 ORDER BY created_at",
    )
    .bind(dataset_id.as_uuid())
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}
