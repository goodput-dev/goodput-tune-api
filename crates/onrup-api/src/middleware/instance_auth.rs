//! Bearer-token extractor for on-box agent endpoints.
//!
//! Verifies the bearer JWT, rejects anything that isn't `TokenType::Instance`,
//! and surfaces `instance_id` + parent fields as a typed `InstanceAuth`. The
//! `/internal/instance/:id/*` handlers additionally check that the path-id
//! matches the JWT-bound instance id — different rejection (`forbidden`) so we
//! can tell the cases apart in logs.

use axum::extract::{FromRef, FromRequestParts};
use axum::http::header;
use axum::http::request::Parts;
use uuid::Uuid;

use crate::auth::jwt::{verify, TokenType, VerifiedToken};
use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Clone)]
pub struct InstanceAuth {
    pub instance_id: Uuid,
    pub parent_kind: String,
    pub parent_id: Uuid,
    pub tenant_id: onrup_core::ids::TenantId,
}

impl InstanceAuth {
    /// Reject if the caller's JWT-bound instance id doesn't match the
    /// path-supplied instance id. Used by `/internal/instance/:id/*` handlers
    /// to enforce one-instance-per-token scoping.
    pub fn ensure_for(&self, path_instance_id: Uuid) -> Result<(), ApiError> {
        if self.instance_id == path_instance_id {
            Ok(())
        } else {
            Err(ApiError::forbidden("instance_auth.scope_mismatch"))
        }
    }
}

impl<S> FromRequestParts<S> for InstanceAuth
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = ApiError;

    fn from_request_parts<'a, 'b, 'fut>(
        parts: &'a mut Parts,
        state: &'b S,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Self, Self::Rejection>> + Send + 'fut>,
    >
    where
        'a: 'fut,
        'b: 'fut,
        S: 'fut,
    {
        let app_state = AppState::from_ref(state);
        let header_value = parts.headers.get(header::AUTHORIZATION).cloned();
        Box::pin(async move {
            let header = header_value
                .ok_or_else(|| ApiError::unauthorized("instance_auth.missing_token"))?;
            let raw = header
                .to_str()
                .map_err(|_| ApiError::unauthorized("instance_auth.malformed_header"))?;
            let token = raw
                .strip_prefix("Bearer ")
                .ok_or_else(|| ApiError::unauthorized("instance_auth.malformed_header"))?;
            let v: VerifiedToken = verify(&app_state.jwt, token)
                .map_err(|_| ApiError::unauthorized("instance_auth.invalid_token"))?;

            if v.token_type != TokenType::Instance {
                return Err(ApiError::unauthorized("instance_auth.wrong_token_type"));
            }
            let iid_str = v
                .instance_id
                .as_deref()
                .ok_or_else(|| ApiError::unauthorized("instance_auth.missing_iid"))?;
            let pid_str = v
                .parent_id
                .as_deref()
                .ok_or_else(|| ApiError::unauthorized("instance_auth.missing_pid"))?;
            let pkind = v
                .parent_kind
                .clone()
                .ok_or_else(|| ApiError::unauthorized("instance_auth.missing_pkind"))?;
            let instance_id: Uuid = iid_str
                .parse()
                .map_err(|_| ApiError::unauthorized("instance_auth.malformed_iid"))?;
            let parent_id: Uuid = pid_str
                .parse()
                .map_err(|_| ApiError::unauthorized("instance_auth.malformed_pid"))?;

            Ok(InstanceAuth {
                instance_id,
                parent_kind: pkind,
                parent_id,
                tenant_id: v.tenant_id,
            })
        })
    }
}
