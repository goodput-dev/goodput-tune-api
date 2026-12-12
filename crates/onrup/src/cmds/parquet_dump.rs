//! Tiny utility: download a Parquet shard from S3 and print summary stats.
//! Useful for verifying the marketplace-poller end-to-end without bringing in
//! a notebook + boto setup.

use arrow::record_batch::RecordBatch;
use clap::Args as ClapArgs;
use onrup_storage::{client::Config as S3Config, paths, Client};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Bucket name. Defaults to the single onrup bucket.
    #[arg(long, default_value_t = paths::BUCKET.to_string())]
    pub bucket: String,
    /// Object key, e.g. `admin/gpu-snapshots/mock/2026/05/03/10.parquet`.
    #[arg(long)]
    pub key: String,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let s3 = Client::new(S3Config::from_env()?).await?;
    let resp = s3
        .inner()
        .get_object()
        .bucket(&a.bucket)
        .key(&a.key)
        .send()
        .await?;
    let bytes = resp.body.collect().await?.into_bytes();
    tracing::info!(size = bytes.len(), "fetched shard");

    let reader = ParquetRecordBatchReaderBuilder::try_new(bytes)?
        .with_batch_size(8192)
        .build()?;
    let mut total_rows = 0usize;
    let mut schema_printed = false;
    for batch in reader {
        let batch: RecordBatch = batch?;
        if !schema_printed {
            println!("Schema ({} columns):", batch.num_columns());
            for f in batch.schema().fields() {
                println!("  {}: {:?}", f.name(), f.data_type());
            }
            schema_printed = true;
        }
        total_rows += batch.num_rows();
    }
    println!("\nRows: {total_rows}");
    Ok(())
}
