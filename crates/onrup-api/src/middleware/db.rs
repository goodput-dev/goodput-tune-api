//! `TenantDb` — an authenticated request bound to a database connection that
//! already carries its RLS context.
//!
//! Handlers must not reach for `state.pool` directly for tenant-scoped tables.
//! The pool hands out an arbitrary connection per statement, so a context set
//! on one connection does not apply to the next query; row-level security would
//! silently see a NULL tenant and return nothing. Taking `TenantDb` guarantees
//! every statement in the handler runs on one connection whose
//! `app.tenant_id`/`app.role` match the caller.

use axum::extract::{FromRef, FromRequestParts};
use axum::http::request::Parts;
use sqlx::pool::PoolConnection;
use sqlx::Postgres;

use onrup_db::rls::Role;

use crate::error::ApiError;
use crate::middleware::auth::Auth;
use crate::state::AppState;

pub struct TenantDb {
    pub auth: Auth,
    conn: PoolConnection<Postgres>,
}

impl TenantDb {
    /// The underlying connection, for passing to `onrup_db` helpers.
    pub fn conn(&mut self) -> &mut sqlx::PgConnection {
        &mut self.conn
    }
}

impl<S> FromRequestParts<S> for TenantDb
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
        Box::pin(async move {
            let auth = Auth::from_request_parts(parts, state).await?;
            let app_state = AppState::from_ref(state);

            // An admin token gets the admin policy branch; everything else is
            // constrained to its own tenant_id by the table policies.
            let role = if auth.is_admin() {
                Role::Admin
            } else {
                Role::Tenant
            };

            let conn = app_state
                .tenant_conn(auth.tenant_id, role)
                .await
                .map_err(|e| ApiError::Internal(anyhow::anyhow!("acquire tenant conn: {e}")))?;

            Ok(Self { auth, conn })
        })
    }
}
