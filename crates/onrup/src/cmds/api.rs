//! `onrup api` — run the HTTP API server.

use std::sync::Arc;

use clap::Args as ClapArgs;
use onrup_api::auth::jwt::JwtKeys;
use onrup_api::billing::stripe::{StripeClient, StripeConfig};
use onrup_api::state::{ApiConfig, AppState, EmailTransport, Env};
use tokio::net::TcpListener;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Bind address. Default 0.0.0.0:8080.
    #[arg(long, env = "ONRUP_API_BIND", default_value = "0.0.0.0:8080")]
    pub bind: String,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let env = Env::from_env();

    let database_url =
        std::env::var("DATABASE_URL").map_err(|_| anyhow::anyhow!("DATABASE_URL is required"))?;
    let pool = onrup_db::pool::connect(&database_url).await?;

    check_rls_posture(&pool, env).await?;

    let jwt = Arc::new(JwtKeys::from_env().map_err(|e| {
        anyhow::anyhow!(
            "JWT_SIGNING_KEY missing or invalid ({e}); run `onrup api init` to generate one",
        )
    })?);
    tracing::info!(jwt_kid = %jwt.kid, "loaded JWT signing key");

    // Built once. A per-request client re-probes credentials on every upload
    // and turns a misconfiguration into a confusing 500 instead of a refusal
    // to start.
    let storage_config = onrup_storage::client::Config::from_env()?;
    let storage = Arc::new(onrup_storage::Client::new(storage_config).await?);

    let email = Arc::new(EmailTransport::from_env(env)?);
    let config = Arc::new(ApiConfig::from_env(env)?);

    let stripe = match StripeConfig::from_env()? {
        Some(cfg) => {
            tracing::info!(meter_event = %cfg.meter_event_name, "stripe configured");
            Some(Arc::new(StripeClient::new(cfg)))
        }
        None if env.is_local() => {
            tracing::warn!("stripe is not configured; billing routes will refuse requests");
            None
        }
        None => anyhow::bail!(
            "STRIPE_SECRET_KEY and STRIPE_WEBHOOK_SECRET are required when ONRUP_ENV is not \
             `local`: without them nothing enforces a spend limit before compute is leased"
        ),
    };

    let state = AppState {
        pool,
        jwt,
        env,
        email,
        storage,
        config,
        stripe,
    };
    let app = onrup_api::router(state);

    let listener = TcpListener::bind(&a.bind).await?;
    tracing::info!(bind = %a.bind, "onrup api listening");

    axum::serve(listener, app.into_make_service())
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    tracing::info!("onrup api stopped");
    Ok(())
}

/// Verify that row-level security actually binds this connection.
///
/// The RLS policies are only a control if the connecting role is subject to
/// them. A superuser, a `BYPASSRLS` role, or the table owner silently ignores
/// every policy — the API would still work, and the isolation it appears to
/// have would not exist. Refuse to serve production traffic in that state.
///
/// Local dev connects as the owner (`onrup`) so `docker compose up` needs no
/// role setup; there it is a warning.
async fn check_rls_posture(pool: &sqlx::PgPool, env: Env) -> anyhow::Result<()> {
    let posture = onrup_db::pool::role_posture(pool).await?;

    if posture.enforces_rls() {
        tracing::info!(role = %posture.role, "row-level security is enforced for the API role");
        return Ok(());
    }

    let reason = if posture.bypasses_rls {
        "the role is a superuser or has BYPASSRLS"
    } else {
        "the role owns the RLS-protected tables, and owners bypass their own policies"
    };

    if env.is_local() {
        tracing::warn!(
            role = %posture.role,
            reason,
            "row-level security is NOT enforced; acceptable in local-dev only"
        );
        return Ok(());
    }

    anyhow::bail!(
        "refusing to start: row-level security is not enforced for database role `{}` — {reason}. \
         Point DATABASE_URL at a non-owner role (see deploy/k8s/base/migration-job.yaml), or the \
         tenant isolation policies will have no effect.",
        posture.role
    )
}

/// Resolve when the process is asked to stop.
///
/// Kubernetes sends SIGTERM and then waits `terminationGracePeriodSeconds`
/// before SIGKILL. Without this, `axum::serve` returns immediately on the
/// signal and every in-flight request is severed mid-response — which a
/// `maxUnavailable: 0` rollout would otherwise do on every single deploy.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(e) => {
                tracing::error!(error = %e, "failed to install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => tracing::info!("received SIGINT; draining"),
        () = terminate => tracing::info!("received SIGTERM; draining"),
    }
}
