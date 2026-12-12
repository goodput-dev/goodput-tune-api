//! `onrup-query` — DataFusion-backed query layer over Parquet rollups in the
//! onrup object-storage bucket.
//!
//! The hot tier (`_msgpack/` shards) is intentionally NOT queryable from here.
//! Queries see Parquet rollups produced by `onrup-logpipe::rollup_hour` and
//! direct-write Parquet (gpu-snapshots, forecasts, reconciliation).

#![forbid(unsafe_code)]

pub mod ctx;
pub mod tables;

pub use ctx::{build_context, build_context_from_env, BUCKET_URL};

use anyhow::Context;
use arrow::record_batch::RecordBatch;
use datafusion::prelude::SessionContext;

/// Run a SQL query against the supplied session context and collect results
/// into a vector of `RecordBatch`. Convenience wrapper that hides the
/// `LogicalPlan -> ExecutionPlan -> collect` ceremony.
pub async fn query(ctx: &SessionContext, sql: &str) -> anyhow::Result<Vec<RecordBatch>> {
    let df = ctx.sql(sql).await.context("plan sql")?;
    let batches = df.collect().await.context("collect sql results")?;
    Ok(batches)
}
