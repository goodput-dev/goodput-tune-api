//! `onrup commerce-worker` — meter-event delivery + Stripe webhook projection.
//!
//! Deliberately a separate process from the API. The API's webhook handler only
//! verifies, deduplicates, and persists, because Stripe treats a slow response
//! as a failure and retries; the projection work happens here where taking a
//! second is harmless.
//!
//! Also expires stale cost authorizations, so a controller that died holding a
//! reservation cannot pin a tenant's spend headroom indefinitely.

use std::time::Duration;

use clap::Args as ClapArgs;
use onrup_api::billing::outbox;
use onrup_api::billing::stripe::{StripeClient, StripeConfig};

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Seconds between passes.
    #[arg(long, env = "ONRUP_COMMERCE_WORKER_INTERVAL", default_value = "30")]
    pub interval: u64,

    /// Maximum events handled per pass, per queue.
    #[arg(long, default_value = "100")]
    pub batch_size: i64,

    /// Run a single pass and exit. Used by tests and manual operation.
    #[arg(long)]
    pub once: bool,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let database_url =
        std::env::var("DATABASE_URL").map_err(|_| anyhow::anyhow!("DATABASE_URL is required"))?;
    let pool = onrup_db::pool::connect(&database_url).await?;

    let stripe = StripeConfig::from_env()?
        .map(StripeClient::new)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "STRIPE_SECRET_KEY and STRIPE_WEBHOOK_SECRET are required to run the commerce \
                 worker; without them meter events would queue forever"
            )
        })?;

    tracing::info!(interval = a.interval, "commerce worker started");

    loop {
        if let Err(e) = pass(&pool, &stripe, a.batch_size).await {
            // Never exit the loop on a pass failure: the outbox is the only
            // thing standing between recorded usage and unbilled revenue.
            tracing::error!(error = %e, "commerce worker pass failed");
        }

        if a.once {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(a.interval)).await;
    }
}

async fn pass(pool: &sqlx::PgPool, stripe: &StripeClient, batch_size: i64) -> anyhow::Result<()> {
    let mut conn = pool.acquire().await?;

    // Workers connect as a privileged role that bypasses RLS; set the service
    // context explicitly so the intent is visible in the audit trail either way.
    onrup_db::rls::set_context(&mut conn, None, onrup_db::rls::Role::Service).await?;

    let processed = outbox::process_webhook_events(&mut conn, batch_size).await?;
    let delivered = outbox::deliver_batch(&mut conn, stripe, batch_size).await?;
    let expired = onrup_db::billing::expire_stale(&mut *conn).await?;

    if processed > 0 || delivered > 0 || expired > 0 {
        tracing::info!(
            webhook_events = processed,
            meter_events = delivered,
            expired_reservations = expired,
            "commerce worker pass"
        );
    }
    Ok(())
}
