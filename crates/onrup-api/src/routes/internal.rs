//! Internal endpoints used by the on-box `onrup-agent`. Authenticated via
//! per-instance JWT issued at provisioning time. Tenant-side traffic must not
//! reach these handlers; they're nested at `/internal` and the only token type
//! that passes the extractor is `TokenType::Instance`.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::middleware::instance_auth::InstanceAuth;
use crate::state::AppState;

/// Heartbeat payload. Mirrors `docs/in-instance-agent.md` §1.4. Producers may
/// omit metric fields; only `ts` is required.
#[derive(Debug, Deserialize)]
pub struct HeartbeatBody {
    pub ts: i64,
    #[serde(default)]
    pub step: Option<i64>,
    #[serde(default)]
    pub loss: Option<f32>,
    #[serde(default)]
    pub throughput_tps: Option<f32>,
    #[serde(default)]
    pub vram_used_mb: Option<i64>,
    #[serde(default)]
    pub elapsed_dph_cents: Option<i64>,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct HeartbeatAck {
    pub instance_id: String,
    pub server_ts: i64,
}

/// `POST /internal/heartbeat` — bump `instances.last_heartbeat_at` and return
/// the server time so the agent can correct for clock drift in its log
/// timestamps.
pub async fn heartbeat(
    State(state): State<AppState>,
    auth: InstanceAuth,
    Json(_body): Json<HeartbeatBody>,
) -> ApiResult<Json<HeartbeatAck>> {
    let row = onrup_db::instances::record_heartbeat(&state.pool, auth.instance_id)
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("heartbeat update: {e}")))?
        .ok_or_else(|| ApiError::not_found("instance.not_found"))?;
    Ok(Json(HeartbeatAck {
        instance_id: row.id.to_string(),
        server_ts: time::OffsetDateTime::now_utc().unix_timestamp(),
    }))
}

/// Body of `POST /internal/instance/:id/terminal`.
#[derive(Debug, Deserialize)]
pub struct TerminalBody {
    pub reason: String,
    #[serde(default)]
    pub weights_uri: Option<String>,
}

/// `POST /internal/instance/:id/terminal` — the agent's final beat. Marks the
/// instance as Draining → Destroyed once the orchestrator's watcher confirms
/// weights are present. Here we just transition Live/Draining to Drained and
/// stamp `destroyed_at`; the orchestrator turns that into terminal Run/Pod
/// states based on the wider context.
pub async fn terminal(
    State(state): State<AppState>,
    auth: InstanceAuth,
    Path(id): Path<Uuid>,
    Json(body): Json<TerminalBody>,
) -> ApiResult<StatusCode> {
    auth.ensure_for(id)?;
    tracing::info!(
        instance_id = %id,
        reason = body.reason,
        weights_uri = ?body.weights_uri,
        "agent terminal beat"
    );
    onrup_db::instances::set_destroyed(&state.pool, id, "Drained")
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("set_destroyed: {e}")))?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize)]
pub struct ControlState {
    pub stop: bool,
    pub drain: bool,
}

/// `GET /internal/instance/:id/control` — control signals the agent polls when
/// it can't read S3 sentinels. For now we surface a simple stop/drain pair
/// inferred from the instance row's state.
pub async fn control(
    State(state): State<AppState>,
    auth: InstanceAuth,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<ControlState>> {
    auth.ensure_for(id)?;
    let row = onrup_db::instances::find_by_id(&state.pool, id)
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("find_by_id: {e}")))?
        .ok_or_else(|| ApiError::not_found("instance.not_found"))?;
    let drain = matches!(row.state.as_str(), "Draining" | "Drained" | "Destroyed");
    let stop = matches!(row.state.as_str(), "Drained" | "Destroyed" | "Lost");
    Ok(Json(ControlState { stop, drain }))
}
