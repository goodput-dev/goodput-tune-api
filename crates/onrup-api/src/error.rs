//! Standard error envelope.
//!
//! Wire shape (`docs/api.md`):
//! ```json
//! {"error":{"code":"...","message":"...","detail":{...}}}
//! ```

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use thiserror::Error;

pub type ApiResult<T> = Result<T, ApiError>;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("bad request: {message}")]
    BadRequest {
        code: String,
        message: String,
        detail: Value,
    },

    #[error("unauthorized: {code}")]
    Unauthorized { code: String },

    #[error("forbidden: {code}")]
    Forbidden { code: String },

    #[error("not found: {code}")]
    NotFound { code: String },

    #[error("conflict: {code}")]
    Conflict { code: String, message: String },

    #[error("internal: {0}")]
    Internal(#[from] anyhow::Error),
}

impl ApiError {
    pub fn bad_request(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::BadRequest {
            code: code.into(),
            message: message.into(),
            detail: Value::Null,
        }
    }
    pub fn bad_request_with(code: &str, message: &str, detail: Value) -> Self {
        Self::BadRequest {
            code: code.to_string(),
            message: message.to_string(),
            detail,
        }
    }
    pub fn unauthorized(code: &str) -> Self {
        Self::Unauthorized {
            code: code.to_string(),
        }
    }
    pub fn forbidden(code: &str) -> Self {
        Self::Forbidden {
            code: code.to_string(),
        }
    }
    pub fn not_found(code: &str) -> Self {
        Self::NotFound {
            code: code.to_string(),
        }
    }
    pub fn conflict(code: &str, message: &str) -> Self {
        Self::Conflict {
            code: code.to_string(),
            message: message.to_string(),
        }
    }

    fn status(&self) -> StatusCode {
        match self {
            Self::BadRequest { .. } => StatusCode::BAD_REQUEST,
            Self::Unauthorized { .. } => StatusCode::UNAUTHORIZED,
            Self::Forbidden { .. } => StatusCode::FORBIDDEN,
            Self::NotFound { .. } => StatusCode::NOT_FOUND,
            Self::Conflict { .. } => StatusCode::CONFLICT,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        match e {
            sqlx::Error::RowNotFound => Self::not_found("not_found"),
            other => Self::Internal(anyhow::anyhow!("database: {other}")),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        let (code, message, detail) = match &self {
            Self::BadRequest {
                code,
                message,
                detail,
            } => (code.clone(), message.clone(), detail.clone()),
            Self::Unauthorized { code } => (
                code.clone(),
                "authentication required".to_string(),
                Value::Null,
            ),
            Self::Forbidden { code } => (code.clone(), "forbidden".to_string(), Value::Null),
            Self::NotFound { code } => (code.clone(), "not found".to_string(), Value::Null),
            Self::Conflict { code, message } => (code.clone(), message.clone(), Value::Null),
            Self::Internal(e) => {
                tracing::error!(error = %e, "internal server error");
                (
                    "internal_error".to_string(),
                    "an internal error occurred".to_string(),
                    Value::Null,
                )
            }
        };
        let body = json!({
            "error": {
                "code": code,
                "message": message,
                "detail": detail,
            }
        });
        (status, Json(body)).into_response()
    }
}
