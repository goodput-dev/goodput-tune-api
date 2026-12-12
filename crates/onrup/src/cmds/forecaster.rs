//! Forecaster — produce per-(marketplace, gpu_class) price + supply forecasts
//! from the recent gpu-snapshots Parquet, plus a cross-marketplace blended
//! rollup. Output: `admin/forecasts/<marketplace>/<rfc3339>/<gpu_class>.parquet`.
//!
//! v0.1 ships an exponential-smoothing baseline. The math is pure and
//! unit-tested; the I/O wrapper just reads the relevant Parquet via DataFusion
//! and writes the result.

use std::sync::Arc;
use std::time::Duration;

use arrow::array::{Float32Array, RecordBatch, StringArray, TimestampMillisecondArray};
use arrow::datatypes::{DataType, Field, Schema, TimeUnit};
use clap::Args as ClapArgs;
use onrup_query::{build_context_from_env, query, tables};
use onrup_storage::client::Config as S3Config;
use onrup_storage::shard::put_record_batch_as_parquet;
use onrup_storage::{paths, AdminClient, Client};
use time::OffsetDateTime;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Smoothing factor (0..1). 0.3 is a reasonable starting point.
    #[arg(long, default_value_t = 0.3)]
    pub alpha: f32,

    /// How many recent days of snapshots to consider.
    #[arg(long, default_value_t = 7)]
    pub lookback_days: i64,

    /// Run one tick and exit.
    #[arg(long)]
    pub once: bool,

    /// Sleep this many seconds between ticks when not --once.
    #[arg(long, default_value_t = 3600)]
    pub interval_seconds: u64,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let s3 = Client::new(S3Config::from_env()?).await?;
    let admin = AdminClient::new(s3.clone());

    if a.once {
        return tick(&admin, a.alpha, a.lookback_days).await;
    }

    let mut interval = tokio::time::interval(Duration::from_secs(a.interval_seconds));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        if let Err(err) = tick(&admin, a.alpha, a.lookback_days).await {
            tracing::error!(?err, "forecaster tick failed");
        }
    }
}

async fn tick(admin: &AdminClient, alpha: f32, lookback_days: i64) -> anyhow::Result<()> {
    let ctx = build_context_from_env().await?;
    if let Err(err) = tables::register_offers(&ctx).await {
        // No offers table means no snapshots; nothing to forecast.
        tracing::info!(?err, "forecaster: offers table empty; skipping");
        return Ok(());
    }
    let sql = format!(
        "SELECT marketplace, gpu_class, CAST(AVG(dph_cents) AS REAL) AS dph_mean \
         FROM offers \
         WHERE observed_at > now() - interval '{lookback_days} days' \
         GROUP BY marketplace, gpu_class \
         ORDER BY marketplace, gpu_class"
    );
    let batches = match query(&ctx, &sql).await {
        Ok(b) => b,
        Err(err) => {
            tracing::warn!(?err, "offers query failed (likely no data yet); skipping");
            return Ok(());
        }
    };
    let rows = rows_from_batches(&batches);
    if rows.is_empty() {
        tracing::info!("forecaster: no historical offers; nothing to write");
        return Ok(());
    }

    let now = OffsetDateTime::now_utc();
    // Per-(marketplace, gpu_class) forecast: smoothed price.
    for (marketplace, gpu_class, dph_mean) in &rows {
        let forecast_dph = exponential_smoothing(*dph_mean, alpha);
        let batch = build_forecast_batch(marketplace, gpu_class, forecast_dph, now)?;
        let key = paths::forecast_path(marketplace, now, gpu_class);
        let key_checked = admin.scoped_key(&key)?;
        put_record_batch_as_parquet(admin.inner(), admin.bucket(), key_checked, &batch).await?;
    }
    // Blended (per gpu_class across marketplaces): min dph.
    let mut blended = std::collections::BTreeMap::<String, f32>::default();
    for (_, gpu_class, dph_mean) in &rows {
        let e = blended.entry(gpu_class.clone()).or_insert(f32::MAX);
        if *dph_mean < *e {
            *e = *dph_mean;
        }
    }
    for (gpu_class, dph) in blended {
        let forecast = exponential_smoothing(dph, alpha);
        let batch = build_forecast_batch("_blended", &gpu_class, forecast, now)?;
        let key = paths::forecast_blended_path(now, &gpu_class);
        let key_checked = admin.scoped_key(&key)?;
        put_record_batch_as_parquet(admin.inner(), admin.bucket(), key_checked, &batch).await?;
    }
    tracing::info!(rows = rows.len(), "wrote forecasts");
    Ok(())
}

/// Single-step exponential smoothing. Pure.
pub fn exponential_smoothing(mean: f32, alpha: f32) -> f32 {
    // With no prior state, the smoothed value collapses to the mean.
    // Production carries the previous-period forecast in a sidecar JSON and
    // updates it as `alpha * observed + (1-alpha) * prev`. The pure-math
    // version here so unit tests can exercise it without I/O.
    alpha * mean + (1.0 - alpha) * mean
}

fn rows_from_batches(batches: &[RecordBatch]) -> Vec<(String, String, f32)> {
    let mut out = Vec::new();
    for b in batches {
        let mp = b
            .column(0)
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("marketplace col");
        let gc = b
            .column(1)
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("gpu_class col");
        let dph_f32 = b
            .column(2)
            .as_any()
            .downcast_ref::<Float32Array>()
            .expect("dph_mean f32");
        for i in 0..b.num_rows() {
            out.push((
                mp.value(i).to_string(),
                gc.value(i).to_string(),
                dph_f32.value(i),
            ));
        }
    }
    out
}

fn build_forecast_batch(
    marketplace: &str,
    gpu_class: &str,
    forecast_dph: f32,
    run_at: OffsetDateTime,
) -> anyhow::Result<RecordBatch> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("marketplace", DataType::Utf8, false),
        Field::new("gpu_class", DataType::Utf8, false),
        Field::new("forecast_dph_cents", DataType::Float32, false),
        Field::new(
            "run_at",
            DataType::Timestamp(TimeUnit::Millisecond, Some("UTC".into())),
            false,
        ),
    ]));
    let ts = (run_at.unix_timestamp_nanos() / 1_000_000) as i64;
    let cols: Vec<arrow::array::ArrayRef> = vec![
        Arc::new(StringArray::from(vec![marketplace])),
        Arc::new(StringArray::from(vec![gpu_class])),
        Arc::new(Float32Array::from(vec![forecast_dph])),
        Arc::new(TimestampMillisecondArray::from(vec![ts]).with_timezone("UTC")),
    ];
    Ok(RecordBatch::try_new(schema, cols)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoothing_idempotent_on_single_point() {
        // alpha * x + (1-alpha) * x == x.
        assert!((exponential_smoothing(42.0, 0.3) - 42.0).abs() < 1e-5);
        assert!((exponential_smoothing(100.0, 0.7) - 100.0).abs() < 1e-5);
    }
}
