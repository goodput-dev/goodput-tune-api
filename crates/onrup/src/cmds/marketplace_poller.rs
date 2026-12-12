use std::sync::Arc;

use clap::Args as ClapArgs;
use onrup_marketplaces::mock::MockConfig;
use onrup_marketplaces::{Marketplace, MockMarketplace, OfferFilter, VastConfig, VastMarketplace};
use onrup_storage::shard::{put_record_batch_as_parquet, record_batch_for_offers, OfferRow};
use onrup_storage::{client::Config as S3Config, paths, AdminClient, Client};
use time::OffsetDateTime;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Marketplace id to poll. Defaults to `mock` so local-dev works without
    /// any third-party credentials.
    #[arg(long, default_value = "mock")]
    pub marketplace: String,

    /// Run one tick and exit (useful for tests + cron-like setups).
    #[arg(long)]
    pub once: bool,

    /// Poll interval in seconds when not --once.
    #[arg(long, default_value_t = 60)]
    pub interval_seconds: u64,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let mp = build_adapter(&a.marketplace)?;
    let s3 = build_s3().await?;
    let admin = AdminClient::new(s3.clone());

    if a.once {
        tick(mp.as_ref(), &admin).await?;
        return Ok(());
    }

    let mut interval = tokio::time::interval(std::time::Duration::from_secs(a.interval_seconds));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        if let Err(err) = tick(mp.as_ref(), &admin).await {
            tracing::error!(?err, "poller tick failed; continuing");
        }
    }
}

async fn tick(mp: &dyn Marketplace, admin: &AdminClient) -> anyhow::Result<()> {
    let now = OffsetDateTime::now_utc();
    let offers = mp.list_offers(OfferFilter::default()).await?;
    let count = offers.len();

    let rows: Vec<OfferRow> = offers
        .iter()
        .map(|o| OfferRow {
            marketplace: o.marketplace.clone(),
            offer_id: o.offer_id.clone(),
            host_id: o.host_id.clone(),
            gpu_class: o.gpu_class.clone(),
            region: o.region.clone(),
            dph_cents: o.dph_cents,
            reliability: o.reliability,
            dlperf: o.dlperf,
            inet_down_mbps: o.inet_down_mbps,
            inet_up_mbps: o.inet_up_mbps,
            pcie_bw_gbps: o.pcie_bw_gbps,
            cuda_vers: o.cuda_vers.clone(),
            disk_space_gb: o.disk_space_gb,
            rented: o.rented,
            interruptible: o.interruptible,
            static_ip: o.static_ip,
            observed_at_ms: (o.observed_at.unix_timestamp_nanos() / 1_000_000) as i64,
        })
        .collect();

    let batch = record_batch_for_offers(&rows)?;

    // admin/gpu-snapshots/<marketplace>/<yyyy>/<mm>/<dd>/<hh>.parquet — multiple
    // ticks within the same hour overwrite; the recompactor folds them later.
    let key = paths::gpu_snapshot_path(mp.id(), now);
    let key = admin.scoped_key(&key)?;

    put_record_batch_as_parquet(admin.inner(), admin.bucket(), key, &batch).await?;

    tracing::info!(
        marketplace = mp.id(),
        offers = count,
        bucket = admin.bucket(),
        key = %key,
        "wrote shard"
    );
    Ok(())
}

fn build_adapter(id: &str) -> anyhow::Result<Arc<dyn Marketplace>> {
    match id {
        "mock" => Ok(Arc::new(MockMarketplace::new(MockConfig::default()))),
        "vast" => {
            let cfg = VastConfig::from_env()?;
            Ok(Arc::new(VastMarketplace::new(cfg)?))
        }
        other => anyhow::bail!("no marketplace adapter for `{other}` (have: mock, vast)"),
    }
}

async fn build_s3() -> anyhow::Result<Client> {
    let cfg = S3Config::from_env()?;
    Client::new(cfg).await
}
