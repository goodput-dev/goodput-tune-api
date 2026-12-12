//! Shared app state.

use std::sync::Arc;

use sqlx::PgPool;

use crate::auth::jwt::JwtKeys;

/// Whether dev-login + email-to-console are enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Env {
    Local,
    Prod,
}

impl Env {
    pub fn from_env() -> Self {
        match std::env::var("ONRUP_ENV").as_deref() {
            Ok("local") => Self::Local,
            _ => Self::Prod,
        }
    }
    pub fn is_local(self) -> bool {
        matches!(self, Self::Local)
    }
}

/// SMTP connection settings for the production email transport.
#[derive(Debug, Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub from: String,
}

impl SmtpConfig {
    fn from_env() -> anyhow::Result<Self> {
        let mut missing = Vec::new();
        let mut req = |key: &str| -> String {
            match std::env::var(key) {
                Ok(v) if !v.trim().is_empty() => v,
                _ => {
                    missing.push(key.to_string());
                    String::new()
                }
            }
        };
        let host = req("SMTP_HOST");
        let username = req("SMTP_USERNAME");
        let password = req("SMTP_PASSWORD");
        let from = req("SMTP_FROM");
        if !missing.is_empty() {
            anyhow::bail!("missing SMTP settings: {}", missing.join(", "));
        }
        let port = match std::env::var("SMTP_PORT") {
            Ok(v) => v
                .parse()
                .map_err(|_| anyhow::anyhow!("SMTP_PORT must be a port number, got `{v}`"))?,
            Err(_) => 587,
        };
        Ok(Self {
            host,
            port,
            username,
            password,
            from,
        })
    }
}

/// Email transport for magic-link delivery.
///
/// `Console` prints the login code to stderr. That is a credential in the pod
/// log, so it is only constructible in local-dev; `from_env` refuses to hand
/// back a console transport outside `ONRUP_ENV=local`.
#[derive(Debug, Clone)]
pub enum EmailTransport {
    Console,
    Smtp(Box<SmtpConfig>),
}

impl EmailTransport {
    pub fn from_env(env: Env) -> anyhow::Result<Self> {
        match SmtpConfig::from_env() {
            Ok(cfg) => Ok(Self::Smtp(Box::new(cfg))),
            Err(e) if env.is_local() => {
                tracing::warn!(
                    reason = %e,
                    "no SMTP configuration; magic-link codes will print to stderr (local only)"
                );
                Ok(Self::Console)
            }
            Err(e) => Err(anyhow::anyhow!(
                "email transport is required when ONRUP_ENV is not `local`: {e}. \
                 The console transport writes login codes to the pod log and is refused here."
            )),
        }
    }
}

/// Non-secret runtime configuration resolved once at startup.
#[derive(Debug, Clone)]
pub struct ApiConfig {
    /// Exact origins permitted to make credentialed browser requests.
    /// Wildcards are not usable here: browsers reject `*` when the request
    /// carries credentials, which is exactly how the console calls us.
    pub cors_allowed_origins: Vec<String>,
    /// Public base URL of the console, used to build magic-link URLs.
    pub console_base_url: String,
}

impl ApiConfig {
    pub fn from_env(env: Env) -> anyhow::Result<Self> {
        let raw = std::env::var("ONRUP_CORS_ALLOWED_ORIGINS").unwrap_or_default();
        let mut cors_allowed_origins: Vec<String> = raw
            .split(',')
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .collect();

        if cors_allowed_origins.is_empty() {
            if env.is_local() {
                cors_allowed_origins = vec![
                    "http://localhost:4321".to_string(),
                    "http://127.0.0.1:4321".to_string(),
                ];
            } else {
                anyhow::bail!(
                    "ONRUP_CORS_ALLOWED_ORIGINS is required when ONRUP_ENV is not `local`; \
                     set it to the console origin (e.g. https://console.onrup.com)"
                );
            }
        }

        for origin in &cors_allowed_origins {
            if origin == "*" {
                anyhow::bail!(
                    "ONRUP_CORS_ALLOWED_ORIGINS cannot contain `*`: browsers reject a wildcard \
                     origin on credentialed requests, and the console sends credentials"
                );
            }
            if !origin.starts_with("http://") && !origin.starts_with("https://") {
                anyhow::bail!("CORS origin `{origin}` must include a scheme");
            }
            if !env.is_local() && origin.starts_with("http://") {
                anyhow::bail!(
                    "CORS origin `{origin}` is plaintext http; session cookies and bearer \
                     tokens must not cross an unencrypted origin in production"
                );
            }
        }

        let console_base_url = std::env::var("ONRUP_CONSOLE_BASE_URL")
            .unwrap_or_else(|_| cors_allowed_origins[0].clone())
            .trim_end_matches('/')
            .to_string();

        Ok(Self {
            cors_allowed_origins,
            console_base_url,
        })
    }
}

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub jwt: Arc<JwtKeys>,
    pub env: Env,
    pub email: Arc<EmailTransport>,
    /// Built once at startup. Constructing an S3 client per request re-probes
    /// credentials and hides configuration errors behind request failures.
    pub storage: Arc<onrup_storage::Client>,
    pub config: Arc<ApiConfig>,
    /// `None` when Stripe is not configured, which is only permitted in
    /// local-dev — `onrup api` refuses to boot without it in production.
    pub stripe: Option<Arc<crate::billing::stripe::StripeClient>>,
}

impl AppState {
    /// A connection scoped to one tenant. Every tenant-facing query must run
    /// on one of these so the RLS policies have a `app.tenant_id` to match.
    ///
    /// # Errors
    /// Returns the sqlx error if the pool cannot hand out a connection or the
    /// context cannot be set.
    pub async fn tenant_conn(
        &self,
        tenant_id: onrup_core::ids::TenantId,
        role: onrup_db::rls::Role,
    ) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, sqlx::Error> {
        let mut conn = self.pool.acquire().await?;
        onrup_db::rls::set_tenant_context(&mut conn, tenant_id, role).await?;
        Ok(conn)
    }

    /// A connection for the pre-authentication path only.
    ///
    /// Login, refresh, and API-key verification have to find a tenant *before*
    /// a tenant identity exists — by email, by refresh-token hash, by key id —
    /// so no tenant-scoped policy can apply yet. Everything reached this way is
    /// looked up by an unguessable secret or is followed immediately by an
    /// authorization decision. Do not use it for tenant data.
    ///
    /// # Errors
    /// Returns the sqlx error if the pool cannot hand out a connection or the
    /// context cannot be set.
    pub async fn auth_conn(
        &self,
    ) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, sqlx::Error> {
        let mut conn = self.pool.acquire().await?;
        onrup_db::rls::set_context(&mut conn, None, onrup_db::rls::Role::Admin).await?;
        Ok(conn)
    }
}
