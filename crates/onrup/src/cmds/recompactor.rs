//! Parquet-side recompactor. Folds 24+ hourly shards under
//! `admin/gpu-snapshots/<marketplace>/<yyyy>/<mm>/<dd>/*.parquet` into one
//! `<dd>/day.parquet`, then deletes the source shards. Idempotent.

use std::time::Duration;

use arrow::array::RecordBatch;
use clap::Args as ClapArgs;
use onrup_storage::client::Config as S3Config;
use onrup_storage::shard::{encode_record_batch, put_record_batch_as_parquet};
use onrup_storage::{paths, AdminClient, Client};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use time::{Date, OffsetDateTime};

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Marketplaces to fold. Empty = scan every prefix under
    /// `admin/gpu-snapshots/`.
    #[arg(long)]
    pub marketplace: Vec<String>,

    /// How many days ago a day's hourly shards must be before we fold them.
    /// Folding a day too soon could race a still-pending hourly shard.
    #[arg(long, default_value_t = 2)]
    pub minimum_age_days: i64,

    /// Run one pass and exit.
    #[arg(long)]
    pub once: bool,

    /// Sleep this many seconds between passes.
    #[arg(long, default_value_t = 3600)]
    pub interval_seconds: u64,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let s3 = Client::new(S3Config::from_env()?).await?;
    let admin = AdminClient::new(s3);
    if a.once {
        return tick(&admin, &a.marketplace, a.minimum_age_days).await;
    }
    let mut ticker = tokio::time::interval(Duration::from_secs(a.interval_seconds));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        if let Err(err) = tick(&admin, &a.marketplace, a.minimum_age_days).await {
            tracing::error!(?err, "recompactor tick failed");
        }
    }
}

async fn tick(
    admin: &AdminClient,
    marketplaces: &[String],
    min_age_days: i64,
) -> anyhow::Result<()> {
    let cutoff = OffsetDateTime::now_utc().date() - time::Duration::days(min_age_days);
    let candidates = list_marketplaces(admin, marketplaces).await?;
    for marketplace in candidates {
        let dates = list_dates(admin, &marketplace).await?;
        for date in dates {
            if date >= cutoff {
                continue;
            }
            if let Err(err) = compact_day(admin, &marketplace, date).await {
                tracing::warn!(marketplace, ?date, ?err, "compact_day failed");
            }
        }
    }
    Ok(())
}

async fn list_marketplaces(
    admin: &AdminClient,
    explicit: &[String],
) -> anyhow::Result<Vec<String>> {
    if !explicit.is_empty() {
        return Ok(explicit.to_vec());
    }
    let prefix = format!("{}gpu-snapshots/", paths::ADMIN_PREFIX);
    let mut out = Vec::new();
    let mut continuation: Option<String> = None;
    loop {
        let mut req = admin
            .inner()
            .inner()
            .list_objects_v2()
            .bucket(admin.bucket())
            .prefix(&prefix)
            .delimiter("/");
        if let Some(t) = continuation.take() {
            req = req.continuation_token(t);
        }
        let resp = req.send().await?;
        for cp in resp.common_prefixes() {
            if let Some(p) = cp.prefix() {
                if let Some(name) = p.strip_prefix(&prefix).and_then(|s| s.strip_suffix('/')) {
                    out.push(name.to_string());
                }
            }
        }
        if resp.is_truncated().unwrap_or(false) {
            continuation = resp.next_continuation_token().map(str::to_string);
            if continuation.is_none() {
                break;
            }
        } else {
            break;
        }
    }
    Ok(out)
}

async fn list_dates(admin: &AdminClient, marketplace: &str) -> anyhow::Result<Vec<Date>> {
    // Cheap scan: list all .parquet keys under the marketplace prefix,
    // extract `YYYY/MM/DD`, dedup. Works for any volume we'll see in v0.1; if
    // the volume grows, switch to delimiter-based hierarchical listing.
    let prefix = paths::gpu_snapshots_prefix(marketplace);
    let mut continuation: Option<String> = None;
    let mut dates = std::collections::BTreeSet::<Date>::default();
    loop {
        let mut req = admin
            .inner()
            .inner()
            .list_objects_v2()
            .bucket(admin.bucket())
            .prefix(&prefix);
        if let Some(t) = continuation.take() {
            req = req.continuation_token(t);
        }
        let resp = req.send().await?;
        for obj in resp.contents() {
            if let Some(k) = obj.key() {
                if let Some(rest) = k.strip_prefix(&prefix) {
                    // rest = "<yyyy>/<mm>/<dd>/<hh>.parquet" or "<yyyy>/<mm>/<dd>/day.parquet"
                    let parts: Vec<&str> = rest.split('/').collect();
                    if parts.len() >= 4 {
                        if parts[3] == "day.parquet" {
                            continue; // already folded
                        }
                        if let (Ok(y), Ok(m), Ok(d)) = (
                            parts[0].parse::<i32>(),
                            parts[1].parse::<u8>(),
                            parts[2].parse::<u8>(),
                        ) {
                            if let Ok(month) = time::Month::try_from(m) {
                                if let Ok(date) = Date::from_calendar_date(y, month, d) {
                                    dates.insert(date);
                                }
                            }
                        }
                    }
                }
            }
        }
        if resp.is_truncated().unwrap_or(false) {
            continuation = resp.next_continuation_token().map(str::to_string);
            if continuation.is_none() {
                break;
            }
        } else {
            break;
        }
    }
    Ok(dates.into_iter().collect())
}

async fn compact_day(admin: &AdminClient, marketplace: &str, date: Date) -> anyhow::Result<()> {
    let prefix = paths::gpu_snapshots_prefix(marketplace);
    let day_prefix = format!(
        "{prefix}{:04}/{:02}/{:02}/",
        date.year(),
        u8::from(date.month()),
        date.day(),
    );
    let mut keys = Vec::new();
    let mut continuation: Option<String> = None;
    loop {
        let mut req = admin
            .inner()
            .inner()
            .list_objects_v2()
            .bucket(admin.bucket())
            .prefix(&day_prefix);
        if let Some(t) = continuation.take() {
            req = req.continuation_token(t);
        }
        let resp = req.send().await?;
        for obj in resp.contents() {
            if let Some(k) = obj.key() {
                if k.ends_with(".parquet") && !k.ends_with("day.parquet") {
                    keys.push(k.to_string());
                }
            }
        }
        if resp.is_truncated().unwrap_or(false) {
            continuation = resp.next_continuation_token().map(str::to_string);
            if continuation.is_none() {
                break;
            }
        } else {
            break;
        }
    }
    if keys.is_empty() {
        return Ok(());
    }

    // Read every shard, accumulate batches, build one merged batch.
    let mut all_batches: Vec<RecordBatch> = Vec::new();
    for key in &keys {
        let resp = admin
            .inner()
            .inner()
            .get_object()
            .bucket(admin.bucket())
            .key(key)
            .send()
            .await?;
        let bytes = resp.body.collect().await?.into_bytes();
        let reader = ParquetRecordBatchReaderBuilder::try_new(bytes)?
            .with_batch_size(8192)
            .build()?;
        for batch in reader {
            all_batches.push(batch?);
        }
    }
    if all_batches.is_empty() {
        return Ok(());
    }
    let merged = arrow::compute::concat_batches(&all_batches[0].schema(), &all_batches)?;

    // Write day.parquet. We re-encode rather than concat the raw shard bytes
    // (Parquet metadata isn't trivially mergeable). Output filename intent:
    // it's the canonical roll-up; subsequent recompactor passes are no-ops
    // because we filter out `day.parquet` at list time.
    let day_key = format!("{day_prefix}day.parquet");
    let _ = encode_record_batch(&merged)?;
    put_record_batch_as_parquet(admin.inner(), admin.bucket(), &day_key, &merged).await?;

    // Delete source shards after successful PUT.
    for key in &keys {
        let _ = admin
            .inner()
            .inner()
            .delete_object()
            .bucket(admin.bucket())
            .key(key)
            .send()
            .await;
    }
    tracing::info!(
        marketplace,
        date = %date,
        folded = keys.len(),
        "compacted day"
    );
    Ok(())
}
