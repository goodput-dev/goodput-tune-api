//! Append-only Parquet shard writer.
//!
//! Used by:
//! - `onrup marketplace-poller` to snapshot offer rows into
//!   `s3://onrup/admin/gpu-snapshots/<marketplace>/<yyyy>/<mm>/<dd>/<hh>.parquet`.
//! - `onrup-agent` to stream training logs/metrics to
//!   `s3://onrup/tenants/<tenant>/runs/<id>/logs/<shard>.parquet` (Parquet-side
//!   rollups; the hot tier is msgpack via `onrup-logpipe`).
//! - `onrup serve-gateway` to stream access logs.
//!
//! The single helper `put_record_batch_as_parquet` builds an in-memory Parquet
//! file from an Arrow `RecordBatch` and uploads it as one PutObject.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use arrow::array::{
    ArrayRef, BooleanArray, Float32Array, RecordBatch, StringArray, TimestampMillisecondArray,
    UInt32Array,
};
use arrow::datatypes::{DataType, Field, Schema, TimeUnit};
use aws_sdk_s3::primitives::ByteStream;
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use uuid::Uuid;

use crate::client::Client;

#[derive(Debug, Clone)]
pub struct ShardWriterConfig {
    pub flush_interval_seconds: u32,
    pub flush_max_rows: u32,
    pub local_buffer_dir: Option<PathBuf>,
}

impl Default for ShardWriterConfig {
    fn default() -> Self {
        Self {
            flush_interval_seconds: 30,
            flush_max_rows: 10_000,
            local_buffer_dir: None,
        }
    }
}

/// Returns a UUIDv7-named shard filename. Sortable by creation time when
/// listed, which matters for downstream consumers that iterate in order.
pub fn new_shard_name() -> String {
    let now = time::OffsetDateTime::now_utc();
    let secs = u64::try_from(now.unix_timestamp()).unwrap_or(0);
    let nanos = now.nanosecond();
    let ts = uuid::Timestamp::from_unix(uuid::NoContext, secs, nanos);
    let id = Uuid::new_v7(ts);
    format!("{id}.parquet")
}

/// Write a single Arrow `RecordBatch` as Parquet, then PUT to S3.
pub async fn put_record_batch_as_parquet(
    client: &Client,
    bucket: &str,
    key: &str,
    batch: &RecordBatch,
) -> anyhow::Result<()> {
    let bytes = encode_record_batch(batch).context("encode record batch")?;
    client
        .inner()
        .put_object()
        .bucket(bucket)
        .key(key)
        .body(ByteStream::from(bytes))
        .send()
        .await
        .context("s3 put_object")?;
    Ok(())
}

/// Encode a RecordBatch into Parquet bytes. Pure (no I/O).
pub fn encode_record_batch(batch: &RecordBatch) -> anyhow::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(64 * 1024);
    {
        let props = WriterProperties::builder()
            .set_compression(Compression::SNAPPY)
            .build();
        let mut writer = ArrowWriter::try_new(&mut buf, batch.schema(), Some(props))
            .context("arrow writer init")?;
        writer.write(batch).context("arrow writer write")?;
        writer.close().context("arrow writer close")?;
    }
    Ok(buf)
}

// ---------- Offer-snapshot schema. The first concrete schema onrup-storage
// emits. Future schemas (training logs, metrics, access logs) get their own
// builders. ----------

/// Arrow schema for one row of `gpu-snapshots/<marketplace>/<...>.parquet`.
/// Mirrors `onrup_marketplaces::types::Offer`.
pub fn offer_snapshot_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("marketplace", DataType::Utf8, false),
        Field::new("offer_id", DataType::Utf8, false),
        Field::new("host_id", DataType::Utf8, false),
        Field::new("gpu_class", DataType::Utf8, false),
        Field::new("region", DataType::Utf8, false),
        Field::new("dph_cents", DataType::UInt32, false),
        Field::new("reliability", DataType::Float32, false),
        Field::new("dlperf", DataType::Float32, false),
        Field::new("inet_down_mbps", DataType::UInt32, false),
        Field::new("inet_up_mbps", DataType::UInt32, false),
        Field::new("pcie_bw_gbps", DataType::Float32, false),
        Field::new("cuda_vers", DataType::Utf8, false),
        Field::new("disk_space_gb", DataType::UInt32, false),
        Field::new("rented", DataType::Boolean, false),
        Field::new("interruptible", DataType::Boolean, false),
        Field::new("static_ip", DataType::Boolean, false),
        Field::new(
            "observed_at",
            DataType::Timestamp(TimeUnit::Millisecond, Some("UTC".into())),
            false,
        ),
    ]))
}

/// Plain-old-data view of an offer, suitable for passing to
/// `record_batch_for_offers` without depending on `onrup-marketplaces`.
/// `marketplace-poller` adapts the marketplace adapter's `Offer` into a
/// `OfferRow` before invoking the shard writer.
#[derive(Debug, Clone)]
pub struct OfferRow {
    pub marketplace: String,
    pub offer_id: String,
    pub host_id: String,
    pub gpu_class: String,
    pub region: String,
    pub dph_cents: u32,
    pub reliability: f32,
    pub dlperf: f32,
    pub inet_down_mbps: u32,
    pub inet_up_mbps: u32,
    pub pcie_bw_gbps: f32,
    pub cuda_vers: String,
    pub disk_space_gb: u32,
    pub rented: bool,
    pub interruptible: bool,
    pub static_ip: bool,
    /// Milliseconds since epoch (UTC).
    pub observed_at_ms: i64,
}

/// Build a `RecordBatch` from a slice of `OfferRow`. No I/O.
pub fn record_batch_for_offers(rows: &[OfferRow]) -> anyhow::Result<RecordBatch> {
    let schema = offer_snapshot_schema();

    let cols: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.marketplace.as_str()),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.offer_id.as_str()),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.host_id.as_str()),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.gpu_class.as_str()),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.region.as_str()),
        )),
        Arc::new(UInt32Array::from_iter_values(
            rows.iter().map(|r| r.dph_cents),
        )),
        Arc::new(Float32Array::from_iter_values(
            rows.iter().map(|r| r.reliability),
        )),
        Arc::new(Float32Array::from_iter_values(
            rows.iter().map(|r| r.dlperf),
        )),
        Arc::new(UInt32Array::from_iter_values(
            rows.iter().map(|r| r.inet_down_mbps),
        )),
        Arc::new(UInt32Array::from_iter_values(
            rows.iter().map(|r| r.inet_up_mbps),
        )),
        Arc::new(Float32Array::from_iter_values(
            rows.iter().map(|r| r.pcie_bw_gbps),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.cuda_vers.as_str()),
        )),
        Arc::new(UInt32Array::from_iter_values(
            rows.iter().map(|r| r.disk_space_gb),
        )),
        Arc::new(
            rows.iter()
                .map(|r| Some(r.rented))
                .collect::<BooleanArray>(),
        ),
        Arc::new(
            rows.iter()
                .map(|r| Some(r.interruptible))
                .collect::<BooleanArray>(),
        ),
        Arc::new(
            rows.iter()
                .map(|r| Some(r.static_ip))
                .collect::<BooleanArray>(),
        ),
        Arc::new(
            TimestampMillisecondArray::from_iter_values(rows.iter().map(|r| r.observed_at_ms))
                .with_timezone("UTC"),
        ),
    ];

    RecordBatch::try_new(schema, cols).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(i: usize) -> OfferRow {
        OfferRow {
            marketplace: "mock".into(),
            offer_id: format!("o-{i}"),
            host_id: format!("h-{i}"),
            gpu_class: "rtx-4090-24g".into(),
            region: "us-east".into(),
            dph_cents: 29,
            reliability: 0.99,
            dlperf: 35.0,
            inet_down_mbps: 1500,
            inet_up_mbps: 300,
            pcie_bw_gbps: 16.0,
            cuda_vers: "12.4".into(),
            disk_space_gb: 100,
            rented: false,
            interruptible: false,
            static_ip: true,
            observed_at_ms: 1_714_867_200_000,
        }
    }

    #[test]
    fn shard_names_unique_and_parquet_suffixed() {
        let a = new_shard_name();
        let b = new_shard_name();
        assert_ne!(a, b);
        assert!(a.ends_with(".parquet"));
    }

    #[test]
    fn record_batch_round_trips() {
        let rows: Vec<_> = (0..5).map(sample_row).collect();
        let batch = record_batch_for_offers(&rows).unwrap();
        assert_eq!(batch.num_rows(), 5);
        assert_eq!(batch.num_columns(), 17);
    }

    #[test]
    fn parquet_encode_has_magic() {
        let rows: Vec<_> = (0..5).map(sample_row).collect();
        let batch = record_batch_for_offers(&rows).unwrap();
        let bytes = encode_record_batch(&batch).unwrap();
        assert!(
            bytes.len() > 100,
            "parquet should produce non-trivial bytes"
        );
        assert_eq!(&bytes[..4], b"PAR1");
        assert_eq!(&bytes[bytes.len() - 4..], b"PAR1");
    }
}
