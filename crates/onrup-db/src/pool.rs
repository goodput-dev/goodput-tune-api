//! sqlx Postgres pool builder.

use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::Executor;

/// Connect to `DATABASE_URL`. Caller passes the URL explicitly to keep this
/// crate environment-free; the binary reads `DATABASE_URL` from .env.
///
/// The pool scrubs the RLS context (`app.tenant_id`, `app.role`) on release.
/// Those settings are session-scoped rather than transaction-scoped so a
/// handler can run several statements under one context without wrapping every
/// read in an explicit transaction — which means a connection returned to the
/// pool would otherwise keep the previous request's tenant identity and hand it
/// to whoever borrows it next.
pub async fn connect(database_url: &str) -> anyhow::Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(20)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .after_release(|conn, _meta| {
            Box::pin(async move {
                conn.execute(
                    "SELECT set_config('app.tenant_id', '', false), \
                            set_config('app.role', '', false)",
                )
                .await?;
                Ok(true)
            })
        })
        .connect(database_url)
        .await?;
    Ok(pool)
}

/// Ownership/bypass posture of the role the pool is connected as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RolePosture {
    pub role: String,
    /// `rolsuper` or `rolbypassrls` — either makes every RLS policy advisory.
    pub bypasses_rls: bool,
    /// Owns at least one RLS-protected table that is not FORCE'd. Table owners
    /// bypass their own row-level security unless the table forces it.
    pub owns_protected_tables: bool,
}

impl RolePosture {
    pub fn enforces_rls(&self) -> bool {
        !self.bypasses_rls && !self.owns_protected_tables
    }
}

/// Determine whether row-level security actually constrains this connection.
///
/// RLS that is enabled but not enforced is worse than no RLS: it reads as a
/// control in review and does nothing at runtime. The API calls this at startup
/// and refuses to serve production traffic as a role that bypasses it.
///
/// # Errors
/// Returns the underlying sqlx error if the catalog queries fail.
pub async fn role_posture(pool: &PgPool) -> sqlx::Result<RolePosture> {
    let (role, bypasses_rls): (String, bool) = sqlx::query_as(
        "SELECT current_user::text, (rolsuper OR rolbypassrls)
         FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(pool)
    .await?;

    let owned: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM pg_class c
         JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public'
           AND c.relrowsecurity
           AND NOT c.relforcerowsecurity
           AND pg_get_userbyid(c.relowner) = current_user",
    )
    .fetch_one(pool)
    .await?;

    Ok(RolePosture {
        role,
        bypasses_rls,
        owns_protected_tables: owned > 0,
    })
}
