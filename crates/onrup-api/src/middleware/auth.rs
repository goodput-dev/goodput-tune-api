//! Bearer-token extraction + JWT verification + (for API keys) revocation
//! check. Exposes `Auth` as an Axum extractor.

use axum::extract::{FromRef, FromRequestParts};
use axum::http::header;
use axum::http::request::Parts;
use onrup_core::ids::TenantId;

use crate::auth::jwt::{verify, TokenType, VerifiedToken};
use crate::error::ApiError;
use crate::state::AppState;

/// Successfully-authenticated request context. Use as an axum extractor on
/// any handler that requires auth.
#[derive(Debug, Clone)]
pub struct Auth {
    pub tenant_id: TenantId,
    pub token_type: TokenType,
    pub scopes: Vec<String>,
    pub role: String,
    pub api_key_id: Option<String>,
}

impl Auth {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == "*" || s == scope)
    }
}

impl<S> FromRequestParts<S> for Auth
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
            let header =
                header_value.ok_or_else(|| ApiError::unauthorized("auth.missing_token"))?;
            let raw = header
                .to_str()
                .map_err(|_| ApiError::unauthorized("auth.malformed_header"))?;
            let token = raw
                .strip_prefix("Bearer ")
                .ok_or_else(|| ApiError::unauthorized("auth.malformed_header"))?;
            let v: VerifiedToken =
                verify(&app_state.jwt, token).map_err(|e| jwt_to_api_error(&e))?;

            if v.token_type == TokenType::ApiKey {
                let kid = v
                    .api_key_id
                    .as_deref()
                    .ok_or_else(|| ApiError::unauthorized("auth.malformed_token"))?;
                // Revocation check runs before a tenant identity is trusted,
                // so it uses the pre-auth context. The lookup key is the `kid`
                // claim from an already signature-verified token.
                let mut conn = app_state
                    .auth_conn()
                    .await
                    .map_err(|_| ApiError::unauthorized("auth.lookup_failed"))?;
                let active = onrup_db::api_keys::find_active_by_kid(&mut *conn, kid)
                    .await
                    .map_err(|_| ApiError::unauthorized("auth.lookup_failed"))?;
                if active.is_none() {
                    return Err(ApiError::unauthorized("auth.revoked"));
                }
            }

            Ok(Auth {
                tenant_id: v.tenant_id,
                token_type: v.token_type,
                scopes: v.scopes,
                role: v.role,
                api_key_id: v.api_key_id,
            })
        })
    }
}

fn jwt_to_api_error(e: &crate::auth::jwt::JwtError) -> ApiError {
    use crate::auth::jwt::JwtError as E;
    match e {
        E::MissingEnv | E::KeyDecode => {
            tracing::error!(error = %e, "JWT key configuration broken");
            ApiError::Internal(anyhow::anyhow!("jwt key error: {e}"))
        }
        E::Expired => ApiError::unauthorized("auth.expired"),
        E::Signature => ApiError::unauthorized("auth.bad_signature"),
        _ => ApiError::unauthorized("auth.invalid_token"),
    }
}
