//! Local-only dev-login. Bypasses email round-trip; mounted only when
//! `ONRUP_ENV=local` (gated in `app::router`).

use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::auth::jwt::issue_session;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub email: String,
}

#[derive(Debug, Serialize)]
pub struct LoginResponse {
    pub access_token: String,
    pub tenant_id: String,
    pub role: String,
    pub expires_in: i64,
}

pub async fn login(
    State(state): State<AppState>,
    Json(body): Json<LoginRequest>,
) -> ApiResult<Json<LoginResponse>> {
    if !state.env.is_local() {
        return Err(ApiError::not_found("dev.disabled"));
    }
    let email = body.email.trim().to_lowercase();
    let mut conn = state.auth_conn().await?;
    let tenant = onrup_db::tenants::find_by_email(&mut *conn, &email)
        .await?
        .ok_or_else(|| ApiError::not_found("dev.no_such_tenant"))?;
    let access_token = issue_session(&state.jwt, tenant.id, &tenant.role)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("jwt issue: {e}")))?;
    Ok(Json(LoginResponse {
        access_token,
        tenant_id: tenant.id.to_string(),
        role: tenant.role,
        expires_in: 15 * 60,
    }))
}
