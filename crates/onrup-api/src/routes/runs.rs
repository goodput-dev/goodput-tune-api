//! Training run routes.
//!
//! ```text
//! POST /v1/runs             -> create a Draft run
//! GET  /v1/runs             -> list the tenant's runs
//! GET  /v1/runs/:id         -> one run
//! POST /v1/runs/:id/submit  -> authorize spend, queue it for matching
//! POST /v1/runs/:id/cancel  -> cancel
//! ```
//!
//! Create and submit are separate on purpose. Creating a run validates the
//! template, model, and dataset without committing money; submitting is the
//! step that takes a cost authorization and enqueues real compute. Collapsing
//! them would make every validation error a transaction that had already
//! reserved a tenant's budget.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use onrup_core::contracts::MatchRunPayload;
use onrup_core::fsm::run::{transition, Event, State as RunState};
use onrup_core::ids::{DatasetFormatId, RunId, TenantId};
use onrup_core::operations::{OperationEvent, OperationState};
use onrup_db::queue::{tables, Queue};
use onrup_storage::{events, paths};

use crate::billing;
use crate::error::{ApiError, ApiResult};
use crate::middleware::db::TenantDb;
use crate::state::AppState;

/// Hard ceiling on a leased instance's lifetime. The janitor enforces it
/// independently, so a dead controller cannot leave compute running.
const MAX_LIFETIME_SECONDS: u32 = 24 * 60 * 60;

/// Multiplier applied to the estimated runtime when reserving spend.
///
/// The estimate comes from the template's measured throughput, which is a
/// central tendency — real runs overshoot. Reserving exactly the estimate would
/// leave roughly half of all runs unable to finish inside their authorization.
const ESTIMATE_SAFETY_FACTOR: f64 = 1.5;

/// Record a progress event for a run.
///
/// Best-effort by design: a run that is genuinely queued and paid for must not
/// be reported as failed because the progress log was briefly unwritable. The
/// events are a projection surface, not the system of record — `runs.state` is.
async fn emit(
    state: &AppState,
    tenant_id: TenantId,
    run_id: RunId,
    op_state: OperationState,
    label: &str,
    message: Option<&str>,
) {
    let event = OperationEvent {
        seq: 0, // assigned by the store
        state: op_state,
        stage: label.to_string(),
        completed_units: 0,
        total_units: None,
        checkpoint: None,
        message: message.map(str::to_string),
        at: OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
    };
    if let Err(e) = events::append(
        &state.storage,
        &tenant_id,
        "runs",
        &run_id.to_string(),
        event,
    )
    .await
    {
        tracing::warn!(run_id = %run_id, error = %e, "could not append run progress event");
    }
}

fn state_name(state: RunState) -> String {
    // The FSM serializes PascalCase, matching the `runs.state` column.
    serde_json::to_value(state)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "Draft".to_string())
}

fn parse_state(raw: &str) -> ApiResult<RunState> {
    serde_json::from_value(serde_json::Value::String(raw.to_string()))
        .map_err(|_| ApiError::Internal(anyhow::anyhow!("run row holds unknown state `{raw}`")))
}

#[derive(Debug, Serialize)]
pub struct RunResponse {
    pub id: String,
    pub state: String,
    pub objective: String,
    pub model_id: String,
    pub template_id: String,
    pub template_version: i32,
    pub dataset_format_id: Option<String>,
    pub s3_run_prefix: String,
    pub cost_authorization_id: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub failure_reason: Option<String>,
}

impl From<onrup_db::runs::Run> for RunResponse {
    fn from(r: onrup_db::runs::Run) -> Self {
        Self {
            id: r.id.to_string(),
            state: r.state,
            objective: r.objective,
            model_id: r.model_id,
            template_id: r.template_id,
            template_version: r.template_version,
            dataset_format_id: r.dataset_format_id.map(|v| v.to_string()),
            s3_run_prefix: r.s3_run_prefix,
            cost_authorization_id: r.cost_authorization_id.map(|v| v.to_string()),
            created_at: r.created_at.to_string(),
            started_at: r.started_at.map(|t| t.to_string()),
            ended_at: r.ended_at.map(|t| t.to_string()),
            failure_reason: r.failure_reason,
        }
    }
}

// ---- POST /v1/runs ----

#[derive(Debug, Deserialize)]
pub struct CreateRunRequest {
    pub model_id: String,
    pub template_id: String,
    /// Pinned template version. Omitted means the latest non-deprecated one,
    /// resolved now and stored, so a later template change cannot silently
    /// alter what this run does.
    #[serde(default)]
    pub template_version: Option<i32>,
    pub dataset_format_id: String,
    #[serde(default)]
    pub hyperparameter_overrides: serde_json::Value,
}

pub async fn create(
    State(state): State<AppState>,
    mut db: TenantDb,
    Json(body): Json<CreateRunRequest>,
) -> ApiResult<(StatusCode, Json<RunResponse>)> {
    let tenant_id = db.auth.tenant_id;
    let conn = db.conn();

    let dataset_format_id: DatasetFormatId = body.dataset_format_id.parse().map_err(|_| {
        ApiError::bad_request("runs.invalid_dataset_format", "invalid dataset_format_id")
    })?;

    let template_version = match body.template_version {
        Some(v) => v,
        None => onrup_db::runs::latest_template_version(&mut *conn, &body.template_id)
            .await?
            .ok_or_else(|| {
                ApiError::bad_request_with(
                    "runs.unknown_template",
                    "no such template, or every version is deprecated",
                    serde_json::json!({"template_id": body.template_id}),
                )
            })?,
    };

    let basis =
        onrup_db::runs::template_cost_basis(&mut *conn, &body.template_id, template_version)
            .await?
            .ok_or_else(|| {
                ApiError::bad_request_with(
                    "runs.unknown_template",
                    "no such template version",
                    serde_json::json!({
                        "template_id": body.template_id,
                        "template_version": template_version,
                    }),
                )
            })?;

    if !basis.applies_to_models.iter().any(|m| m == &body.model_id) {
        return Err(ApiError::bad_request_with(
            "runs.model_template_mismatch",
            "this template does not apply to that model",
            serde_json::json!({
                "model_id": body.model_id,
                "applies_to_models": basis.applies_to_models,
            }),
        ));
    }

    // RLS scopes this to the caller, so another tenant's format simply does
    // not resolve — the error is "not found", never "forbidden", which would
    // confirm the id exists.
    let (target_format, format_state) =
        onrup_db::runs::owned_dataset_format(&mut *conn, tenant_id, dataset_format_id)
            .await?
            .ok_or_else(|| ApiError::not_found("runs.dataset_format_not_found"))?;

    if target_format != basis.input_format {
        return Err(ApiError::bad_request_with(
            "runs.format_mismatch",
            "the dataset format does not match what this template consumes",
            serde_json::json!({
                "dataset_format": target_format,
                "template_expects": basis.input_format,
            }),
        ));
    }
    if format_state != "Formatted" && format_state != "Ready" {
        return Err(ApiError::bad_request_with(
            "runs.dataset_not_ready",
            "the dataset format is not ready to train on",
            serde_json::json!({"state": format_state}),
        ));
    }

    let run_id = RunId::new();
    let prefix = paths::run_config_prefix(&tenant_id, &run_id);
    let s3_run_prefix = prefix
        .strip_suffix("config/")
        .unwrap_or(&prefix)
        .to_string();

    let run = onrup_db::runs::insert(
        &mut *conn,
        run_id,
        tenant_id,
        &basis.objective,
        &state_name(RunState::Draft),
        &body.model_id,
        &body.template_id,
        template_version,
        Some(dataset_format_id.as_uuid()),
        &body.hyperparameter_overrides,
        &s3_run_prefix,
    )
    .await?;

    // First event, so the operation exists to watch the moment it is created.
    emit(
        &state,
        tenant_id,
        run_id,
        OperationState::Queued,
        "Draft",
        Some("run created; submit to authorize spend and queue it"),
    )
    .await;

    Ok((StatusCode::CREATED, Json(run.into())))
}

// ---- GET /v1/runs ----

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub limit: Option<i64>,
}

pub async fn list(
    mut db: TenantDb,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Vec<RunResponse>>> {
    let tenant_id = db.auth.tenant_id;
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let runs = onrup_db::runs::list_by_tenant(db.conn(), tenant_id, limit).await?;
    Ok(Json(runs.into_iter().map(Into::into).collect()))
}

// ---- GET /v1/runs/:id ----

pub async fn detail(mut db: TenantDb, Path(id): Path<String>) -> ApiResult<Json<RunResponse>> {
    let tenant_id = db.auth.tenant_id;
    let id: RunId = id
        .parse()
        .map_err(|_| ApiError::bad_request("runs.invalid_id", "invalid run id"))?;
    let run = onrup_db::runs::find_by_id(db.conn(), tenant_id, id)
        .await?
        .ok_or_else(|| ApiError::not_found("runs.not_found"))?;
    Ok(Json(run.into()))
}

// ---- POST /v1/runs/:id/submit ----

#[derive(Debug, Deserialize, Default)]
pub struct SubmitRequest {
    /// Rows in the dataset, used to size the spend reservation.
    ///
    /// A hint only, and one-directional: values below the internal floor are
    /// ignored, so this can raise the reservation but never lower it.
    #[serde(default)]
    pub estimated_rows: Option<i64>,
    /// Retrying a submit with the same key returns the original reservation
    /// instead of stacking a second hold on the same run.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SubmitResponse {
    pub run: RunResponse,
    pub cost_authorization_id: String,
    pub authorized_cents: i64,
    pub estimated_minutes: i64,
}

pub async fn submit(
    State(state): State<AppState>,
    mut db: TenantDb,
    Path(id): Path<String>,
    body: Option<Json<SubmitRequest>>,
) -> ApiResult<Json<SubmitResponse>> {
    let tenant_id = db.auth.tenant_id;
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let id: RunId = id
        .parse()
        .map_err(|_| ApiError::bad_request("runs.invalid_id", "invalid run id"))?;

    let conn = db.conn();
    let run = onrup_db::runs::find_by_id(&mut *conn, tenant_id, id)
        .await?
        .ok_or_else(|| ApiError::not_found("runs.not_found"))?;

    let current = parse_state(&run.state)?;
    // Ask the FSM whether this is legal before touching money or the queue.
    let next = transition(current, Event::Submit).map_err(|_| {
        ApiError::conflict(
            "runs.not_submittable",
            &format!("a run in {} cannot be submitted", run.state),
        )
    })?;

    let basis =
        onrup_db::runs::template_cost_basis(&mut *conn, &run.template_id, run.template_version)
            .await?
            .ok_or_else(|| {
                ApiError::Internal(anyhow::anyhow!(
                    "run references template {}v{} which no longer exists",
                    run.template_id,
                    run.template_version
                ))
            })?;

    let estimate = estimate_cost(&basis, body.estimated_rows);

    // Reserve before enqueuing. The reverse order would let a job reach the
    // matcher — and lease a GPU — while the tenant is over its limit.
    let authorization = billing::reserve_for_workload(
        &mut *conn,
        tenant_id,
        "training",
        Some(&run.id.to_string()),
        estimate.cents,
        body.idempotency_key.as_deref(),
    )
    .await?;

    // Guarded transition: exactly one racing submit wins.
    let moved = onrup_db::runs::transition(&mut *conn, id, &run.state, &state_name(next)).await?;
    if moved == 0 {
        // Someone else moved the run first. Release the hold we just took
        // rather than leaving a reservation against work we will not queue.
        let _ = onrup_db::billing::release(&mut *conn, authorization.id).await;
        return Err(ApiError::conflict(
            "runs.state_changed",
            "the run changed state concurrently; re-read it and retry",
        ));
    }

    onrup_db::runs::set_cost_authorization(&mut *conn, id, authorization.id).await?;

    // Enqueue last: if this fails the run is Queued with a reservation but no
    // job, which the janitor's expiry sweep reclaims. The opposite order could
    // lease compute for a run that was never authorized.
    let queue = Queue::<MatchRunPayload>::new(state.pool.clone(), tables::MATCH_RUN);
    queue
        .enqueue(
            &MatchRunPayload {
                run_id: id.as_uuid(),
                tenant_id: tenant_id.as_uuid(),
                gpu_class: basis.gpu_class.clone(),
                template_id: run.template_id.clone(),
                max_lifetime_seconds: MAX_LIFETIME_SECONDS,
            },
            None,
        )
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("enqueue match_run: {e}")))?;

    emit(
        &state,
        tenant_id,
        id,
        OperationState::Queued,
        &state_name(next),
        Some(&format!(
            "queued for matching; {} cents authorized",
            authorization.authorized_cents
        )),
    )
    .await;

    let refreshed = onrup_db::runs::find_by_id(&mut *conn, tenant_id, id)
        .await?
        .ok_or_else(|| ApiError::not_found("runs.not_found"))?;

    Ok(Json(SubmitResponse {
        run: refreshed.into(),
        cost_authorization_id: authorization.id.to_string(),
        authorized_cents: authorization.authorized_cents,
        estimated_minutes: estimate.minutes,
    }))
}

// ---- POST /v1/runs/:id/cancel ----

pub async fn cancel(
    State(state): State<AppState>,
    mut db: TenantDb,
    Path(id): Path<String>,
) -> ApiResult<Json<RunResponse>> {
    let tenant_id = db.auth.tenant_id;
    let id: RunId = id
        .parse()
        .map_err(|_| ApiError::bad_request("runs.invalid_id", "invalid run id"))?;

    let conn = db.conn();
    let run = onrup_db::runs::find_by_id(&mut *conn, tenant_id, id)
        .await?
        .ok_or_else(|| ApiError::not_found("runs.not_found"))?;

    let current = parse_state(&run.state)?;
    let next = transition(current, Event::Cancel).map_err(|_| {
        ApiError::conflict(
            "runs.not_cancellable",
            &format!("a run in {} cannot be cancelled", run.state),
        )
    })?;

    let moved = onrup_db::runs::transition(&mut *conn, id, &run.state, &state_name(next)).await?;
    if moved == 0 {
        return Err(ApiError::conflict(
            "runs.state_changed",
            "the run changed state concurrently; re-read it and retry",
        ));
    }

    // Release the hold so a cancelled run stops occupying the tenant's
    // headroom. Settlement of what was actually spent happens separately from
    // the usage records; this only frees the unspent remainder.
    if let Some(authorization_id) = run.cost_authorization_id {
        let _ = onrup_db::billing::release(&mut *conn, authorization_id).await;
    }

    emit(
        &state,
        tenant_id,
        id,
        OperationState::Cancelled,
        "Cancelled",
        Some("cancelled by the tenant; unspent authorization released"),
    )
    .await;

    let refreshed = onrup_db::runs::find_by_id(&mut *conn, tenant_id, id)
        .await?
        .ok_or_else(|| ApiError::not_found("runs.not_found"))?;
    Ok(Json(refreshed.into()))
}

// ---- cost estimation ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CostEstimate {
    pub minutes: i64,
    pub cents: i64,
}

/// Rows assumed when the caller does not say, and the floor under any value
/// they do supply. Deliberately not tiny: an under-estimate authorizes less
/// than the run needs and it dies mid-training having already spent the money.
const DEFAULT_ASSUMED_ROWS: i64 = 50_000;

/// Derive a spend reservation from the template's measured throughput.
///
/// The estimate is computed here rather than accepted from the request. A
/// client-supplied estimate is a number the tenant controls, and it sits
/// directly on the input side of the spend limit that is supposed to constrain
/// them.
///
/// `estimated_rows` is therefore a one-directional hint: it is clamped to a
/// floor of [`DEFAULT_ASSUMED_ROWS`], so a caller can only ever *raise* their
/// own reservation. Honouring a smaller value would let a tenant declare one
/// row, reserve a cent, and then train on a million — the spend limit would
/// still be enforced, but against a number they chose.
pub fn estimate_cost(
    basis: &onrup_db::runs::TemplateCostBasis,
    estimated_rows: Option<i64>,
) -> CostEstimate {
    let rows = estimated_rows.unwrap_or(0).max(DEFAULT_ASSUMED_ROWS);
    let thousands = rows as f64 / 1000.0;
    let raw_minutes = f64::from(basis.expected_minutes_per_1k_rows) * thousands;
    let minutes = (raw_minutes * ESTIMATE_SAFETY_FACTOR).ceil().max(1.0);

    let hours = minutes / 60.0;
    let cents = (hours * f64::from(basis.typical_dph_cents)).ceil().max(1.0);

    CostEstimate {
        minutes: minutes as i64,
        cents: cents as i64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use onrup_db::runs::TemplateCostBasis;

    fn basis(minutes_per_1k: f32, dph_cents: i32) -> TemplateCostBasis {
        TemplateCostBasis {
            gpu_class: "rtx-4090-24g".into(),
            expected_minutes_per_1k_rows: minutes_per_1k,
            typical_dph_cents: dph_cents,
            objective: "sft".into(),
            applies_to_models: vec!["m".into()],
            input_format: "sft-chatml".into(),
        }
    }

    #[test]
    fn estimate_scales_with_rows_above_the_floor() {
        let b = basis(2.0, 6000);
        let small = estimate_cost(&b, Some(DEFAULT_ASSUMED_ROWS));
        let large = estimate_cost(&b, Some(DEFAULT_ASSUMED_ROWS * 10));
        assert!(large.cents > small.cents);
        assert!(large.minutes > small.minutes);
    }

    #[test]
    fn estimate_includes_the_safety_factor() {
        // 100k rows at 2 min/1k = 200 min raw; x1.5 = 300.
        let e = estimate_cost(&basis(2.0, 6000), Some(100_000));
        assert_eq!(e.minutes, 300);
    }

    #[test]
    fn a_client_cannot_shrink_its_own_reservation() {
        // The hole this guards: declare one row, reserve a cent, train on a
        // million. The limit would still be "enforced" — against a number the
        // tenant picked.
        let b = basis(2.0, 6000);
        let floor = estimate_cost(&b, None);
        for claimed in [
            Some(1),
            Some(10),
            Some(DEFAULT_ASSUMED_ROWS - 1),
            Some(-99),
            Some(0),
        ] {
            assert_eq!(
                estimate_cost(&b, claimed),
                floor,
                "rows={claimed:?} must not reserve less than the floor"
            );
        }
        // Above the floor it still scales up.
        assert!(estimate_cost(&b, Some(DEFAULT_ASSUMED_ROWS * 2)).cents > floor.cents);
    }

    #[test]
    fn estimate_is_never_zero() {
        // A tiny dataset must still reserve something, or a run costs nothing
        // to start and the spend limit stops being a limit.
        let e = estimate_cost(&basis(0.001, 1), Some(1));
        assert!(e.minutes >= 1);
        assert!(e.cents >= 1);
    }

    #[test]
    fn missing_or_nonsense_row_counts_fall_back_to_the_default() {
        let b = basis(1.0, 6000);
        let expected = estimate_cost(&b, Some(DEFAULT_ASSUMED_ROWS));
        assert_eq!(estimate_cost(&b, None), expected);
        assert_eq!(estimate_cost(&b, Some(0)), expected);
        assert_eq!(estimate_cost(&b, Some(-5)), expected);
    }

    #[test]
    fn tiny_dataset_hint_still_reserves_the_floor() {
        let e = estimate_cost(&basis(0.001, 1), Some(1));
        assert_eq!(e, estimate_cost(&basis(0.001, 1), None));
    }

    #[test]
    fn cost_tracks_the_gpu_hourly_rate() {
        let cheap = estimate_cost(&basis(60.0, 1000), Some(1_000));
        let dear = estimate_cost(&basis(60.0, 8000), Some(1_000));
        assert!(dear.cents > cheap.cents);
    }
}
