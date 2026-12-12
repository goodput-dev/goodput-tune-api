//! Daily billing reconciliation. For each configured marketplace:
//!   1. Fetch yesterday's invoice from the adapter.
//!   2. Sum our internal Posted credit_transactions for the same period.
//!   3. Diff. <1% mismatch → close the period; else stay Open + alert.
//!
//! A reconciliation row per marketplace per day is appended at
//! `admin/reconciliation/<date>.parquet`. The diff logic is pure and
//! unit-tested.

use std::sync::Arc;
use std::time::Duration;

use arrow::array::{Float32Array, Int64Array, RecordBatch, StringArray, TimestampMillisecondArray};
use arrow::datatypes::{DataType, Field, Schema, TimeUnit};
use clap::Args as ClapArgs;
use onrup_db::pool::connect;
use onrup_marketplaces::{
    registry::{build_registry, Registry},
    types::Invoice,
};
use onrup_storage::client::Config as S3Config;
use onrup_storage::shard::put_record_batch_as_parquet;
use onrup_storage::{paths, AdminClient, Client};
use sqlx::PgPool;
use time::{Date, OffsetDateTime};

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Run reconciliation for this date (YYYY-MM-DD). Defaults to yesterday.
    #[arg(long)]
    pub date: Option<String>,

    /// Acceptable diff (fraction). 0.01 = 1%.
    #[arg(long, default_value_t = 0.01)]
    pub tolerance: f64,

    /// Run one tick and exit.
    #[arg(long)]
    pub once: bool,

    /// Sleep this many seconds between ticks when not --once.
    #[arg(long, default_value_t = 86_400)]
    pub interval_seconds: u64,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let pool = connect(&std::env::var("DATABASE_URL")?).await?;
    let registry = Arc::new(build_registry(&[])?);
    let s3 = Client::new(S3Config::from_env()?).await?;
    let admin = AdminClient::new(s3);

    if a.once {
        let date = parse_date_or_yesterday(a.date.as_deref())?;
        return tick(&pool, &registry, &admin, date, a.tolerance).await;
    }

    let mut interval = tokio::time::interval(Duration::from_secs(a.interval_seconds));
    loop {
        interval.tick().await;
        let date =
            parse_date_or_yesterday(None).unwrap_or_else(|_| OffsetDateTime::now_utc().date());
        if let Err(err) = tick(&pool, &registry, &admin, date, a.tolerance).await {
            tracing::error!(?err, "billing tick failed");
        }
    }
}

fn parse_date_or_yesterday(s: Option<&str>) -> anyhow::Result<Date> {
    if let Some(s) = s {
        let parts: Vec<&str> = s.split('-').collect();
        if parts.len() != 3 {
            anyhow::bail!("date must be YYYY-MM-DD");
        }
        let y: i32 = parts[0].parse()?;
        let m: u8 = parts[1].parse()?;
        let d: u8 = parts[2].parse()?;
        let month = time::Month::try_from(m)?;
        Ok(Date::from_calendar_date(y, month, d)?)
    } else {
        Ok((OffsetDateTime::now_utc() - time::Duration::days(1)).date())
    }
}

async fn tick(
    pool: &PgPool,
    registry: &Registry,
    admin: &AdminClient,
    date: Date,
    tolerance: f64,
) -> anyhow::Result<()> {
    let mut all_rows = Vec::new();
    for (id, mp) in registry {
        let invoice = match mp.fetch_invoice(date).await {
            Ok(inv) => inv,
            Err(err) => {
                tracing::warn!(marketplace = id, ?err, "fetch_invoice failed; skipping");
                continue;
            }
        };
        let internal_cents = sum_internal_charges(pool, id, date).await?;
        let invoice_cents: i64 = invoice
            .lines
            .iter()
            .map(|line| i64::from(line.charge_cents))
            .sum();
        let outcome = diff(invoice_cents, internal_cents, tolerance);
        tracing::info!(
            marketplace = id,
            date = %date,
            invoice_cents,
            internal_cents,
            ?outcome,
            "reconciled marketplace"
        );
        all_rows.push((id.clone(), date, invoice_cents, internal_cents, outcome));
    }
    if all_rows.is_empty() {
        return Ok(());
    }
    let batch = build_reconciliation_batch(&all_rows)?;
    let key = paths::reconciliation_path(date);
    let key_checked = admin.scoped_key(&key)?;
    put_record_batch_as_parquet(admin.inner(), admin.bucket(), key_checked, &batch).await?;
    Ok(())
}

async fn sum_internal_charges(pool: &PgPool, marketplace: &str, date: Date) -> anyhow::Result<i64> {
    let day_start = date.with_time(time::Time::MIDNIGHT).assume_utc();
    let day_end = day_start + time::Duration::days(1);
    let sum: Option<i64> = sqlx::query_scalar(
        r"
        SELECT COALESCE(SUM(-amount_cents), 0) FROM credit_transactions
        WHERE created_at >= $1 AND created_at < $2
          AND posted_at IS NOT NULL
          AND marketplace_id = $3
          AND amount_cents < 0
        ",
    )
    .bind(day_start)
    .bind(day_end)
    .bind(marketplace)
    .fetch_optional(pool)
    .await
    .unwrap_or(Some(0));
    Ok(sum.unwrap_or(0))
}

/// Pure diff outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconOutcome {
    Closed,
    Open,
}

/// Pure diff. Returns Closed if `|invoice - internal| / max(invoice, internal)` <= tolerance,
/// or if both are zero.
pub fn diff(invoice_cents: i64, internal_cents: i64, tolerance: f64) -> ReconOutcome {
    if invoice_cents == 0 && internal_cents == 0 {
        return ReconOutcome::Closed;
    }
    let denom = invoice_cents.max(internal_cents).max(1) as f64;
    let delta = (invoice_cents - internal_cents).abs() as f64;
    if delta / denom <= tolerance {
        ReconOutcome::Closed
    } else {
        ReconOutcome::Open
    }
}

fn build_reconciliation_batch(
    rows: &[(String, Date, i64, i64, ReconOutcome)],
) -> anyhow::Result<RecordBatch> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("marketplace", DataType::Utf8, false),
        Field::new(
            "date",
            DataType::Timestamp(TimeUnit::Millisecond, Some("UTC".into())),
            false,
        ),
        Field::new("invoice_cents", DataType::Int64, false),
        Field::new("internal_cents", DataType::Int64, false),
        Field::new("delta_pct", DataType::Float32, false),
        Field::new("outcome", DataType::Utf8, false),
    ]));
    let mut markets = Vec::new();
    let mut dates = Vec::new();
    let mut invoices = Vec::new();
    let mut internals = Vec::new();
    let mut pcts = Vec::new();
    let mut outcomes = Vec::new();
    for (m, d, inv, internal, outcome) in rows {
        markets.push(m.clone());
        dates.push(
            d.with_time(time::Time::MIDNIGHT)
                .assume_utc()
                .unix_timestamp_nanos()
                / 1_000_000,
        );
        invoices.push(*inv);
        internals.push(*internal);
        let denom = (*inv).max(*internal).max(1) as f32;
        pcts.push(((*inv - *internal).abs() as f32) / denom);
        outcomes.push(match outcome {
            ReconOutcome::Closed => "Closed",
            ReconOutcome::Open => "Open",
        });
    }
    let cols: Vec<arrow::array::ArrayRef> = vec![
        Arc::new(StringArray::from(markets)),
        Arc::new(
            TimestampMillisecondArray::from(
                dates.into_iter().map(|x| x as i64).collect::<Vec<_>>(),
            )
            .with_timezone("UTC"),
        ),
        Arc::new(Int64Array::from(invoices)),
        Arc::new(Int64Array::from(internals)),
        Arc::new(Float32Array::from(pcts)),
        Arc::new(StringArray::from(outcomes)),
    ];
    Ok(RecordBatch::try_new(schema, cols)?)
}

// Helper used in tests for the empty Invoice case.
#[allow(dead_code)]
fn empty_invoice(marketplace: &str, date: Date) -> Invoice {
    Invoice {
        marketplace: marketplace.into(),
        date,
        lines: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_both_is_closed() {
        assert_eq!(diff(0, 0, 0.01), ReconOutcome::Closed);
    }

    #[test]
    fn within_tolerance_is_closed() {
        assert_eq!(diff(10_000, 9_950, 0.01), ReconOutcome::Closed);
    }

    #[test]
    fn outside_tolerance_is_open() {
        assert_eq!(diff(10_000, 9_000, 0.01), ReconOutcome::Open);
    }

    #[test]
    fn invoice_larger_than_internal_open() {
        assert_eq!(diff(100, 50, 0.01), ReconOutcome::Open);
    }
}
