//! Run every long-lived role in a single process. Convenience for single-box
//! deployment and the local-dev demo. Each role gets its own tokio task with
//! the role's clap `Args::default()` (or the equivalent here).
//!
//! Shutdown: a top-level `tokio::signal::ctrl_c` listener sends an abort to
//! every spawned task and then exits. We don't share a graceful-shutdown
//! channel because each role's loop is idempotent — re-running picks up from
//! the queue.

use std::net::SocketAddr;

use clap::Args as ClapArgs;
use tokio::signal;

use super::{
    api, billing, forecaster, hf_publisher, janitor, log_rollup, marketplace_poller, recompactor,
    serve_gateway, serve_orchestrator, train_orchestrator,
};

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// API listen address.
    #[arg(long, default_value = "0.0.0.0:8080")]
    pub api_addr: SocketAddr,

    /// Serve-gateway listen address.
    #[arg(long, default_value = "0.0.0.0:8081")]
    pub gateway_addr: SocketAddr,

    /// Hot-tier prefix for the API + service logs. Defaults to admin/_logs/.
    #[arg(long, default_value = "admin/_logs/")]
    pub log_prefix: String,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    tracing::info!("all-in-one: spawning every role");

    let api_bind = a.api_addr.to_string();
    let api_h = tokio::spawn(async move { api::run(api::Args { bind: api_bind }).await });

    let train_h = tokio::spawn(async {
        Box::pin(train_orchestrator::run(train_orchestrator::Args {
            heartbeat_stale_seconds: 90,
            watcher_interval_seconds: 15,
            worker_interval_seconds: 2,
        }))
        .await
    });

    let serve_h = tokio::spawn(async {
        serve_orchestrator::run(serve_orchestrator::Args {
            heartbeat_stale_seconds: 90,
            cooldown_seconds: 600,
            watcher_interval_seconds: 15,
            worker_interval_seconds: 2,
        })
        .await
    });

    let gateway_addr = a.gateway_addr;
    let gateway_h = tokio::spawn(async move {
        serve_gateway::run(serve_gateway::Args {
            addr: gateway_addr,
            max_queue_depth: 16,
            max_wait_seconds: 30,
        })
        .await
    });

    let poller_h = tokio::spawn(async {
        marketplace_poller::run(marketplace_poller::Args {
            marketplace: "mock".into(),
            once: false,
            interval_seconds: 300,
        })
        .await
    });

    let janitor_h = tokio::spawn(async {
        janitor::run(janitor::Args {
            interval_seconds: 60,
        })
        .await
    });

    let forecaster_h = tokio::spawn(async {
        forecaster::run(forecaster::Args {
            alpha: 0.3,
            lookback_days: 7,
            once: false,
            interval_seconds: 3600,
        })
        .await
    });

    let billing_h = tokio::spawn(async {
        billing::run(billing::Args {
            date: None,
            tolerance: 0.01,
            once: false,
            interval_seconds: 86_400,
        })
        .await
    });

    let recompactor_h = tokio::spawn(async {
        recompactor::run(recompactor::Args {
            marketplace: vec![],
            minimum_age_days: 2,
            once: false,
            interval_seconds: 3600,
        })
        .await
    });

    let hf_h = tokio::spawn(async {
        hf_publisher::run(hf_publisher::Args {
            interval_seconds: 5,
        })
        .await
    });

    let log_prefix = a.log_prefix.clone();
    let rollup_h = tokio::spawn(async move {
        log_rollup::run(log_rollup::Args {
            prefix: log_prefix,
            family: log_rollup::Family::Logs,
            lag_hours: 2,
            once: false,
            interval_seconds: 600,
        })
        .await
    });

    let _ = signal::ctrl_c().await;
    tracing::info!("ctrl-c received; aborting tasks");
    for h in [
        api_h,
        train_h,
        serve_h,
        gateway_h,
        poller_h,
        janitor_h,
        forecaster_h,
        billing_h,
        recompactor_h,
        hf_h,
        rollup_h,
    ] {
        h.abort();
    }
    Ok(())
}
