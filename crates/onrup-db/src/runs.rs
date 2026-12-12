//! Run queries.
//!
//! Runs are tenant-scoped and RLS-protected, so every function here takes an
//! executor the caller has already bound to a tenant context (see
//! `onrup_api::middleware::db::TenantDb`).

use onrup_core::ids::{DatasetFormatId, RunId, TenantId};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct Run {
    pub id: RunId,
    pub tenant_id: TenantId,
    pub objective: String,
    pub state: String,
    pub model_id: String,
    pub template_id: String,
    pub template_version: i32,
    pub dataset_format_id: Option<Uuid>,
    pub s3_run_prefix: String,
    pub instance_id: Option<Uuid>,
    pub cost_authorization_id: Option<Uuid>,
    pub created_at: OffsetDateTime,
    pub started_at: Option<OffsetDateTime>,
    pub ended_at: Option<OffsetDateTime>,
    pub failure_reason: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct RunRow {
    id: Uuid,
    tenant_id: Uuid,
    objective: String,
    state: String,
    model_id: String,
    template_id: String,
    template_version: i32,
    dataset_format_id: Option<Uuid>,
    s3_run_prefix: String,
    instance_id: Option<Uuid>,
    cost_authorization_id: Option<Uuid>,
    created_at: OffsetDateTime,
    started_at: Option<OffsetDateTime>,
    ended_at: Option<OffsetDateTime>,
    failure_reason: Option<String>,
}

impl From<RunRow> for Run {
    fn from(r: RunRow) -> Self {
        Self {
            id: RunId::from_uuid(r.id),
            tenant_id: TenantId::from_uuid(r.tenant_id),
            objective: r.objective,
            state: r.state,
            model_id: r.model_id,
            template_id: r.template_id,
            template_version: r.template_version,
            dataset_format_id: r.dataset_format_id,
            s3_run_prefix: r.s3_run_prefix,
            instance_id: r.instance_id,
            cost_authorization_id: r.cost_authorization_id,
            created_at: r.created_at,
            started_at: r.started_at,
            ended_at: r.ended_at,
            failure_reason: r.failure_reason,
        }
    }
}

const COLS: &str = "id, tenant_id, objective, state, model_id, template_id, template_version, \
                    dataset_format_id, s3_run_prefix, instance_id, cost_authorization_id, \
                    created_at, started_at, ended_at, failure_reason";

/// What a template implies about cost, resolved at submit time.
#[derive(Debug, Clone)]
pub struct TemplateCostBasis {
    pub gpu_class: String,
    pub expected_minutes_per_1k_rows: f32,
    pub typical_dph_cents: i32,
    pub objective: String,
    pub applies_to_models: Vec<String>,
    pub input_format: String,
}

/// Resolve the cost basis for a template version.
///
/// Joins the template to its GPU class so the caller can derive a spend
/// estimate rather than being handed one. A caller-supplied estimate is a
/// number the tenant controls, which is the wrong side of a spend limit.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn template_cost_basis(
    db: impl sqlx::PgExecutor<'_>,
    template_id: &str,
    template_version: i32,
) -> sqlx::Result<Option<TemplateCostBasis>> {
    let row: Option<(String, f32, i32, String, Vec<String>, String)> = sqlx::query_as(
        "SELECT t.gpu_class, t.expected_minutes_per_1k_rows, g.typical_dph_cents,
                t.objective, t.applies_to_models, t.input_format
         FROM training_templates t
         JOIN gpu_classes g ON g.id = t.gpu_class
         WHERE t.id = $1 AND t.version = $2",
    )
    .bind(template_id)
    .bind(template_version)
    .fetch_optional(db)
    .await?;

    Ok(row.map(
        |(gpu_class, mins, dph, objective, models, input_format)| TemplateCostBasis {
            gpu_class,
            expected_minutes_per_1k_rows: mins,
            typical_dph_cents: dph,
            objective,
            applies_to_models: models,
            input_format,
        },
    ))
}

/// Latest version of a template, or `None` if the template is unknown.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn latest_template_version(
    db: impl sqlx::PgExecutor<'_>,
    template_id: &str,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(
        "SELECT MAX(version) FROM training_templates WHERE id = $1 AND status <> 'deprecated'",
    )
    .bind(template_id)
    .fetch_optional(db)
    .await
    .map(Option::flatten)
}

/// Resolve a dataset format the tenant owns, returning its prefix.
///
/// RLS constrains `dataset_formats` through its parent dataset, so a format
/// belonging to another tenant simply does not resolve.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn owned_dataset_format(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
    dataset_format_id: DatasetFormatId,
) -> sqlx::Result<Option<(String, String)>> {
    sqlx::query_as(
        "SELECT f.target_format, f.state
         FROM dataset_formats f
         JOIN datasets d ON d.id = f.dataset_id
         WHERE f.id = $1 AND d.tenant_id = $2",
    )
    .bind(dataset_format_id.as_uuid())
    .bind(tenant_id.as_uuid())
    .fetch_optional(db)
    .await
}

/// Insert a run in its initial state.
///
/// # Errors
/// Returns the underlying sqlx error.
#[allow(clippy::too_many_arguments)]
pub async fn insert(
    db: impl sqlx::PgExecutor<'_>,
    id: RunId,
    tenant_id: TenantId,
    objective: &str,
    state: &str,
    model_id: &str,
    template_id: &str,
    template_version: i32,
    dataset_format_id: Option<Uuid>,
    hyperparameter_overrides: &serde_json::Value,
    s3_run_prefix: &str,
) -> sqlx::Result<Run> {
    let row: RunRow = sqlx::query_as(&format!(
        "INSERT INTO runs (id, tenant_id, objective, state, model_id, template_id,
                           template_version, dataset_format_id, hyperparameter_overrides,
                           s3_run_prefix)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         RETURNING {COLS}"
    ))
    .bind(id.as_uuid())
    .bind(tenant_id.as_uuid())
    .bind(objective)
    .bind(state)
    .bind(model_id)
    .bind(template_id)
    .bind(template_version)
    .bind(dataset_format_id)
    .bind(hyperparameter_overrides)
    .bind(s3_run_prefix)
    .fetch_one(db)
    .await?;
    Ok(row.into())
}

/// List a tenant's runs, newest first.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn list_by_tenant(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
    limit: i64,
) -> sqlx::Result<Vec<Run>> {
    let rows: Vec<RunRow> = sqlx::query_as(&format!(
        "SELECT {COLS} FROM runs WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT $2"
    ))
    .bind(tenant_id.as_uuid())
    .bind(limit)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// Fetch one run the tenant owns.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn find_by_id(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
    id: RunId,
) -> sqlx::Result<Option<Run>> {
    let row: Option<RunRow> = sqlx::query_as(&format!(
        "SELECT {COLS} FROM runs WHERE id = $1 AND tenant_id = $2"
    ))
    .bind(id.as_uuid())
    .bind(tenant_id.as_uuid())
    .fetch_optional(db)
    .await?;
    Ok(row.map(Into::into))
}

/// Move a run to a new state, but only from the state the caller observed.
///
/// The `AND state = $3` guard is what makes concurrent submits and cancels
/// safe: the transition is applied by the database, so exactly one racing
/// request sees `rows_affected == 1` and the loser is told the run already
/// moved rather than both proceeding.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn transition(
    db: impl sqlx::PgExecutor<'_>,
    id: RunId,
    from_state: &str,
    to_state: &str,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "UPDATE runs
         SET state = $2,
             ended_at = CASE WHEN $2 IN ('Succeeded','Failed','Cancelled') THEN now() ELSE ended_at END
         WHERE id = $1 AND state = $3",
    )
    .bind(id.as_uuid())
    .bind(to_state)
    .bind(from_state)
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}

/// Record the cost authorization backing a run.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn set_cost_authorization(
    db: impl sqlx::PgExecutor<'_>,
    id: RunId,
    authorization_id: Uuid,
) -> sqlx::Result<u64> {
    let result = sqlx::query("UPDATE runs SET cost_authorization_id = $2 WHERE id = $1")
        .bind(id.as_uuid())
        .bind(authorization_id)
        .execute(db)
        .await?;
    Ok(result.rows_affected())
}
