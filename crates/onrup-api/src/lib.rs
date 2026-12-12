//! `onrup-api` — HTTP control-plane API.
//!
//! Public surface:
//! - `app::router(state)` — builds the full axum Router.
//! - `state::AppState` — the shared state every handler reads.
//! - `auth::jwt::{issue_session, issue_api_key, verify}` — JWT primitives.
//!
//! See `docs/api.md` and `docs/auth.md`.

#![forbid(unsafe_code)]

pub mod app;
pub mod auth;
pub mod billing;
pub mod datasets;
pub mod error;
pub mod middleware;
pub mod routes;
pub mod state;

pub use app::router;
pub use error::{ApiError, ApiResult};
pub use state::AppState;
