//! `onrup-db` — sqlx migrations, RLS helpers, seed loader.
//!
//! M0 ships the crate skeleton. M2 fills in:
//! - 12 migration files in `migrations/`.
//! - `pool::connect` and friends.
//! - `rls::set_tenant_context`.
//! - `seed::run` that loads `templates/seed/*.yml` via `onrup-templates`.

#![forbid(unsafe_code)]

pub mod api_keys;
pub mod billing;
pub mod datasets;
pub mod instances;
pub mod magic_link_codes;
pub mod pool;
pub mod queue;
pub mod refresh_tokens;
pub mod rls;
pub mod runs;
pub mod seed;
pub mod tenants;

/// Bundled migrations. Lives in the binary so `onrup db migrate` works
/// against any deployment without needing the source tree.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Run all bundled migrations against `pool`.
///
/// # Errors
/// Returns the underlying sqlx migration error.
pub async fn migrate(pool: &sqlx::PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    MIGRATOR.run(pool).await
}
