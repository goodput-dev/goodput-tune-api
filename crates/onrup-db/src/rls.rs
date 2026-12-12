//! Per-connection RLS context. Sets `app.tenant_id` and `app.role` so the
//! Postgres RLS policies in `migrations/00000000000012_rls_policies.sql` can
//! enforce isolation.
//!
//! The settings are session-scoped (`set_config(..., false)`), not
//! transaction-scoped. Transaction-scoped settings only survive inside an
//! explicit transaction, and a handler that runs three reads outside one would
//! silently lose its context after the first statement — every subsequent query
//! would see `app.tenant_id` as NULL and return zero rows. `pool::connect`
//! clears both settings when the connection is released, so a context cannot
//! outlive the request that set it.

use onrup_core::ids::TenantId;
use sqlx::PgConnection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Tenant,
    Admin,
    /// `service` role bypasses RLS via SET LOCAL ROLE in migrations. The
    /// background workers (orchestrators, janitor, billing) connect as this
    /// role explicitly via the connection user.
    Service,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tenant => "tenant",
            Self::Admin => "admin",
            Self::Service => "service",
        }
    }
}

/// Set the per-connection RLS context. Call once per connection acquisition,
/// before the connection runs any tenant-scoped query.
///
/// # Errors
/// Returns the underlying sqlx error if the `set_config` fails.
pub async fn set_tenant_context(
    conn: &mut PgConnection,
    tenant_id: TenantId,
    role: Role,
) -> Result<(), sqlx::Error> {
    set_context(conn, Some(tenant_id), role).await
}

/// Set the RLS context, optionally without a tenant.
///
/// A `None` tenant with [`Role::Admin`] is the pre-authentication case: the
/// login and refresh flows must find a tenant *by email or token hash* before
/// any tenant identity exists, so no tenant-scoped policy can apply yet. Keep
/// those call sites few and obvious — this is the one legitimate way to read a
/// tenant row without already knowing which tenant you are.
///
/// # Errors
/// Returns the underlying sqlx error if the `set_config` fails.
pub async fn set_context(
    conn: &mut PgConnection,
    tenant_id: Option<TenantId>,
    role: Role,
) -> Result<(), sqlx::Error> {
    let tenant = tenant_id.map(|t| t.to_string()).unwrap_or_default();
    sqlx::query("SELECT set_config('app.tenant_id', $1, false), set_config('app.role', $2, false)")
        .bind(tenant)
        .bind(role.as_str())
        .execute(&mut *conn)
        .await?;
    Ok(())
}
