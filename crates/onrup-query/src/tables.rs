//! Convenience registrators for the well-known tables in the onrup bucket.
//!
//! Each `register_*` helper picks the right ListingTable shape for the
//! corresponding rollup-Parquet prefix.

use anyhow::Context;
use datafusion::datasource::file_format::parquet::ParquetFormat;
use datafusion::datasource::listing::{ListingOptions, ListingTableUrl};
use datafusion::prelude::SessionContext;

use crate::ctx::BUCKET_URL;

fn listing_options() -> ListingOptions {
    ListingOptions::new(std::sync::Arc::new(ParquetFormat::default()))
        .with_file_extension(".parquet")
}

/// Register `offers` — GPU snapshots from `admin/gpu-snapshots/`.
pub async fn register_offers(ctx: &SessionContext) -> anyhow::Result<()> {
    register_parquet_dir(ctx, "offers", "admin/gpu-snapshots/").await
}

/// Register `forecasts` — `admin/forecasts/`.
pub async fn register_forecasts(ctx: &SessionContext) -> anyhow::Result<()> {
    register_parquet_dir(ctx, "forecasts", "admin/forecasts/").await
}

/// Register `reconciliation` — `admin/reconciliation/`.
pub async fn register_reconciliation(ctx: &SessionContext) -> anyhow::Result<()> {
    register_parquet_dir(ctx, "reconciliation", "admin/reconciliation/").await
}

/// Register the per-run logs Parquet rollup, named `run_logs`.
pub async fn register_run_logs(
    ctx: &SessionContext,
    tenant_id: &str,
    run_id: &str,
) -> anyhow::Result<()> {
    let prefix = format!("tenants/{tenant_id}/runs/{run_id}/logs/");
    register_parquet_dir(ctx, "run_logs", &prefix).await
}

/// Register the per-run training metrics rollup, named `run_metrics`.
pub async fn register_run_metrics(
    ctx: &SessionContext,
    tenant_id: &str,
    run_id: &str,
) -> anyhow::Result<()> {
    let prefix = format!("tenants/{tenant_id}/runs/{run_id}/metrics/");
    register_parquet_dir(ctx, "run_metrics", &prefix).await
}

/// Register a Parquet dir as a DataFusion table. The path is a prefix inside
/// the onrup bucket (must end with `/`).
pub async fn register_parquet_dir(
    ctx: &SessionContext,
    name: &str,
    prefix: &str,
) -> anyhow::Result<()> {
    debug_assert!(prefix.ends_with('/'));
    let url = ListingTableUrl::parse(format!("{BUCKET_URL}{prefix}"))
        .with_context(|| format!("listing url for {prefix}"))?;
    ctx.register_listing_table(name, url, listing_options(), None, None)
        .await
        .with_context(|| format!("register table {name}"))?;
    Ok(())
}

/// Register every well-known admin table in one call.
pub async fn register_admin_defaults(ctx: &SessionContext) -> anyhow::Result<()> {
    // Best-effort: skip ones whose prefix is empty so a fresh bucket still
    // returns a usable context.
    let _ = register_offers(ctx).await;
    let _ = register_forecasts(ctx).await;
    let _ = register_reconciliation(ctx).await;
    Ok(())
}
