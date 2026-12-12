//! `onrup log-rollup` — fold msgpack hot shards under a prefix into the
//! Parquet rollup for one or more hours.

use clap::{Args as ClapArgs, ValueEnum};
use onrup_logpipe::rollup::rollup_hour;
use onrup_logpipe::schema::{AccessLog, LogEvent, TrainingMetric};
use onrup_storage::client::Config as S3Config;
use onrup_storage::{paths, Client};
use time::OffsetDateTime;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Family {
    /// Generic log lines (stdout/stderr from agents, etc.).
    Logs,
    /// Training metrics.
    Metrics,
    /// Serving access logs.
    Access,
}

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Prefix inside the onrup bucket (must end with `/`). Hot shards live at
    /// `<prefix>_msgpack/...` and rollup output goes at `<prefix>...HH.parquet`.
    #[arg(long)]
    pub prefix: String,

    /// Which row family the shards encode.
    #[arg(long, value_enum, default_value_t = Family::Logs)]
    pub family: Family,

    /// Roll up the hour that ended `--lag-hours` ago. Defaults to 2 so the
    /// current hour's producers have time to finish flushing.
    #[arg(long, default_value_t = 2)]
    pub lag_hours: i64,

    /// Run one rollup and exit.
    #[arg(long)]
    pub once: bool,

    /// Sleep this many seconds between rollups when not --once.
    #[arg(long, default_value_t = 600)]
    pub interval_seconds: u64,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    if !a.prefix.ends_with('/') {
        anyhow::bail!("--prefix must end with '/'");
    }
    let s3 = Client::new(S3Config::from_env()?).await?;
    let bucket = paths::BUCKET;

    if a.once {
        tick(&s3, bucket, &a.prefix, a.family, a.lag_hours).await?;
        return Ok(());
    }

    let mut interval = tokio::time::interval(std::time::Duration::from_secs(a.interval_seconds));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        if let Err(err) = tick(&s3, bucket, &a.prefix, a.family, a.lag_hours).await {
            tracing::error!(?err, "rollup tick failed; continuing");
        }
    }
}

async fn tick(
    s3: &Client,
    bucket: &str,
    prefix: &str,
    family: Family,
    lag_hours: i64,
) -> anyhow::Result<()> {
    let hour = hour_floor(OffsetDateTime::now_utc() - time::Duration::hours(lag_hours));
    let report = match family {
        Family::Logs => rollup_hour::<LogEvent>(s3, bucket, prefix, hour).await?,
        Family::Metrics => rollup_hour::<TrainingMetric>(s3, bucket, prefix, hour).await?,
        Family::Access => rollup_hour::<AccessLog>(s3, bucket, prefix, hour).await?,
    };
    tracing::info!(
        prefix,
        hour = %hour,
        shards = report.shards_consumed,
        rows = report.rows,
        parquet_bytes = report.parquet_bytes,
        target = %report.parquet_key,
        "rolled up hour"
    );
    Ok(())
}

fn hour_floor(t: OffsetDateTime) -> OffsetDateTime {
    let t = t.replace_minute(0).unwrap_or(t);
    let t = t.replace_second(0).unwrap_or(t);
    t.replace_nanosecond(0).unwrap_or(t)
}
