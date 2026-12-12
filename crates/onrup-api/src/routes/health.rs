//! Liveness and readiness.
//!
//! These answer different questions and must not share an implementation:
//!
//! - **liveness** — is this process's event loop still turning? A failure here
//!   means the kubelet should restart the pod. Dependency outages must *not*
//!   fail it, or a database blip cascades into a cluster-wide restart storm.
//! - **readiness** — can this replica serve a request right now? A failure
//!   removes the pod from the Service endpoints without killing it.
//!
//! Readiness deliberately checks Postgres and schema compatibility but *not*
//! object storage. Postgres is required to serve any authenticated request, so
//! a pod without it is useless. Object storage is required only by the data
//! routes, and a transient provider blip would otherwise pull every replica out
//! of service at once — a total outage in place of a partial one. Storage
//! failures surface as request errors instead.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::json;

use crate::state::AppState;

/// Number of migrations this binary was built with. A replica whose database
/// is behind this is running against a schema it does not expect.
fn expected_migrations() -> i64 {
    i64::try_from(onrup_db::MIGRATOR.iter().count()).unwrap_or(i64::MAX)
}

pub async fn livez() -> &'static str {
    "ok"
}

pub async fn readyz(State(state): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    let applied: Result<i64, sqlx::Error> =
        sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations WHERE success = true")
            .fetch_one(&state.pool)
            .await;

    match applied {
        Err(e) => {
            tracing::warn!(error = %e, "readiness: database unreachable");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"status": "unready", "reason": "database_unreachable"})),
            )
        }
        Ok(applied) => {
            let expected = expected_migrations();
            if applied < expected {
                tracing::warn!(
                    applied,
                    expected,
                    "readiness: database schema is behind this binary"
                );
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({
                        "status": "unready",
                        "reason": "schema_behind",
                        "applied": applied,
                        "expected": expected,
                    })),
                );
            }
            (
                StatusCode::OK,
                Json(json!({"status": "ready", "migrations": applied})),
            )
        }
    }
}
