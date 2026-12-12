use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};

use onrup_core::ids::ApiKeyId;

use crate::auth::jwt::issue_api_key;
use crate::error::{ApiError, ApiResult};
use crate::middleware::db::TenantDb;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct CreateKeyRequest {
    pub label: String,
    #[serde(default)]
    pub scopes: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct CreateKeyResponse {
    pub id: String,
    pub label: String,
    /// The signed JWT. **Returned exactly once.** Caller must persist; we
    /// never store the JWT itself.
    pub key: String,
    pub scopes: Vec<String>,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct KeySummary {
    pub id: String,
    pub label: String,
    pub scopes: Vec<String>,
    pub created_at: String,
    pub revoked_at: Option<String>,
}

pub async fn create(
    State(state): State<AppState>,
    mut db: TenantDb,
    Json(body): Json<CreateKeyRequest>,
) -> ApiResult<(StatusCode, Json<CreateKeyResponse>)> {
    let auth = db.auth.clone();
    if body.label.trim().is_empty() {
        return Err(ApiError::bad_request(
            "keys.label_required",
            "label is required",
        ));
    }
    let scopes = if body.scopes.is_empty() {
        vec!["*".to_string()]
    } else {
        body.scopes
    };

    // Generate the api-key id first so we can reuse it as the JWT's `aki`.
    let api_key_id = ApiKeyId::new();
    let kid = api_key_id.to_string();

    let token = issue_api_key(&state.jwt, auth.tenant_id, &kid, &scopes, &auth.role)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("jwt issue: {e}")))?;

    let row =
        onrup_db::api_keys::insert(db.conn(), auth.tenant_id, body.label.trim(), &kid, &scopes)
            .await?;

    Ok((
        StatusCode::CREATED,
        Json(CreateKeyResponse {
            id: row.id.to_string(),
            label: row.label,
            key: token,
            scopes: row.scopes,
            created_at: row.created_at.to_string(),
        }),
    ))
}

pub async fn list(mut db: TenantDb) -> ApiResult<Json<Vec<KeySummary>>> {
    let tenant_id = db.auth.tenant_id;
    let rows = onrup_db::api_keys::list_by_tenant(db.conn(), tenant_id).await?;
    let summaries: Vec<KeySummary> = rows
        .into_iter()
        .map(|r| KeySummary {
            id: r.id.to_string(),
            label: r.label,
            scopes: r.scopes,
            created_at: r.created_at.to_string(),
            revoked_at: r.revoked_at.map(|t| t.to_string()),
        })
        .collect();
    Ok(Json(summaries))
}

pub async fn revoke(mut db: TenantDb, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let tenant_id = db.auth.tenant_id;
    let id: ApiKeyId = id
        .parse()
        .map_err(|_| ApiError::bad_request("keys.invalid_id", "invalid api key id"))?;
    let n = onrup_db::api_keys::revoke(db.conn(), tenant_id, id).await?;
    if n == 0 {
        return Err(ApiError::not_found("keys.not_found"));
    }
    Ok(StatusCode::NO_CONTENT)
}
