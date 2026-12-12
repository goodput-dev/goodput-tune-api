//! Typed event schemas + Arrow shapes for the rollup output.
//!
//! Three event families:
//! - `LogEvent` — generic structured log line (stdout/stderr from agents, API
//!   request lines, etc.).
//! - `TrainingMetric` — parsed metrics emitted by the in-instance agent.
//! - `AccessLog` — serving-gateway access logs.
//!
//! All three are serializable via `rmp-serde` (the msgpack hot path) and have a
//! matching `record_batch_for_*` builder for the Parquet rollup path.

use std::sync::Arc;

use arrow::array::{
    ArrayRef, BooleanArray, Float32Array, Int64Array, RecordBatch, StringArray,
    TimestampMillisecondArray, UInt16Array,
};
use arrow::datatypes::{DataType, Field, Schema, TimeUnit};
use serde::{Deserialize, Serialize};

// ---------- LogEvent ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Trace => "trace",
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        }
    }
}

/// Generic structured log line. `fields` is a JSON-encoded string so that
/// arbitrary per-event structured data can ride along without schema
/// expansion; queries can use DataFusion's `json_get`-style functions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEvent {
    pub ts_ms: i64,
    pub level: LogLevel,
    pub source: String,
    pub instance_id: Option<String>,
    pub run_id: Option<String>,
    pub deployment_id: Option<String>,
    pub fields: String,
    pub message: String,
}

pub fn log_event_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new(
            "ts_ms",
            DataType::Timestamp(TimeUnit::Millisecond, Some("UTC".into())),
            false,
        ),
        Field::new("level", DataType::Utf8, false),
        Field::new("source", DataType::Utf8, false),
        Field::new("instance_id", DataType::Utf8, true),
        Field::new("run_id", DataType::Utf8, true),
        Field::new("deployment_id", DataType::Utf8, true),
        Field::new("fields", DataType::Utf8, false),
        Field::new("message", DataType::Utf8, false),
    ]))
}

pub fn record_batch_for_log_events(rows: &[LogEvent]) -> anyhow::Result<RecordBatch> {
    let schema = log_event_schema();
    let cols: Vec<ArrayRef> = vec![
        Arc::new(
            TimestampMillisecondArray::from_iter_values(rows.iter().map(|r| r.ts_ms))
                .with_timezone("UTC"),
        ),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.level.as_str()),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.source.as_str()),
        )),
        Arc::new(StringArray::from(
            rows.iter()
                .map(|r| r.instance_id.as_deref())
                .collect::<Vec<_>>(),
        )),
        Arc::new(StringArray::from(
            rows.iter().map(|r| r.run_id.as_deref()).collect::<Vec<_>>(),
        )),
        Arc::new(StringArray::from(
            rows.iter()
                .map(|r| r.deployment_id.as_deref())
                .collect::<Vec<_>>(),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.fields.as_str()),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.message.as_str()),
        )),
    ];
    RecordBatch::try_new(schema, cols).map_err(Into::into)
}

// ---------- TrainingMetric ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrainingMetric {
    pub ts_ms: i64,
    pub run_id: String,
    pub step: i64,
    pub loss: f32,
    pub lr: f32,
    pub throughput_tps: f32,
    pub vram_used_mb: i64,
}

pub fn training_metric_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new(
            "ts_ms",
            DataType::Timestamp(TimeUnit::Millisecond, Some("UTC".into())),
            false,
        ),
        Field::new("run_id", DataType::Utf8, false),
        Field::new("step", DataType::Int64, false),
        Field::new("loss", DataType::Float32, false),
        Field::new("lr", DataType::Float32, false),
        Field::new("throughput_tps", DataType::Float32, false),
        Field::new("vram_used_mb", DataType::Int64, false),
    ]))
}

pub fn record_batch_for_training_metrics(rows: &[TrainingMetric]) -> anyhow::Result<RecordBatch> {
    let schema = training_metric_schema();
    let cols: Vec<ArrayRef> = vec![
        Arc::new(
            TimestampMillisecondArray::from_iter_values(rows.iter().map(|r| r.ts_ms))
                .with_timezone("UTC"),
        ),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.run_id.as_str()),
        )),
        Arc::new(Int64Array::from_iter_values(rows.iter().map(|r| r.step))),
        Arc::new(Float32Array::from_iter_values(rows.iter().map(|r| r.loss))),
        Arc::new(Float32Array::from_iter_values(rows.iter().map(|r| r.lr))),
        Arc::new(Float32Array::from_iter_values(
            rows.iter().map(|r| r.throughput_tps),
        )),
        Arc::new(Int64Array::from_iter_values(
            rows.iter().map(|r| r.vram_used_mb),
        )),
    ];
    RecordBatch::try_new(schema, cols).map_err(Into::into)
}

// ---------- AccessLog ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessLog {
    pub ts_ms: i64,
    pub deployment_id: String,
    pub replica_id: String,
    pub path: String,
    pub status: u16,
    pub latency_ms: i64,
    pub queue_ms: i64,
    pub was_429: bool,
}

pub fn access_log_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new(
            "ts_ms",
            DataType::Timestamp(TimeUnit::Millisecond, Some("UTC".into())),
            false,
        ),
        Field::new("deployment_id", DataType::Utf8, false),
        Field::new("replica_id", DataType::Utf8, false),
        Field::new("path", DataType::Utf8, false),
        Field::new("status", DataType::UInt16, false),
        Field::new("latency_ms", DataType::Int64, false),
        Field::new("queue_ms", DataType::Int64, false),
        Field::new("was_429", DataType::Boolean, false),
    ]))
}

pub fn record_batch_for_access_logs(rows: &[AccessLog]) -> anyhow::Result<RecordBatch> {
    let schema = access_log_schema();
    let cols: Vec<ArrayRef> = vec![
        Arc::new(
            TimestampMillisecondArray::from_iter_values(rows.iter().map(|r| r.ts_ms))
                .with_timezone("UTC"),
        ),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.deployment_id.as_str()),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.replica_id.as_str()),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.path.as_str()),
        )),
        Arc::new(UInt16Array::from_iter_values(rows.iter().map(|r| r.status))),
        Arc::new(Int64Array::from_iter_values(
            rows.iter().map(|r| r.latency_ms),
        )),
        Arc::new(Int64Array::from_iter_values(
            rows.iter().map(|r| r.queue_ms),
        )),
        Arc::new(
            rows.iter()
                .map(|r| Some(r.was_429))
                .collect::<BooleanArray>(),
        ),
    ];
    RecordBatch::try_new(schema, cols).map_err(Into::into)
}

/// Common trait: a row family that knows how to render itself as a
/// `RecordBatch`. The rollup worker is generic over `T: RowFamily + Sized` so
/// the same code path serves logs, metrics, and access rows.
pub trait RowFamily: Serialize + for<'de> Deserialize<'de> + Send + Sync {
    fn arrow_schema() -> Arc<Schema>;
    fn record_batch(rows: &[Self]) -> anyhow::Result<RecordBatch>
    where
        Self: Sized;
}

impl RowFamily for LogEvent {
    fn arrow_schema() -> Arc<Schema> {
        log_event_schema()
    }
    fn record_batch(rows: &[Self]) -> anyhow::Result<RecordBatch> {
        record_batch_for_log_events(rows)
    }
}

impl RowFamily for TrainingMetric {
    fn arrow_schema() -> Arc<Schema> {
        training_metric_schema()
    }
    fn record_batch(rows: &[Self]) -> anyhow::Result<RecordBatch> {
        record_batch_for_training_metrics(rows)
    }
}

impl RowFamily for AccessLog {
    fn arrow_schema() -> Arc<Schema> {
        access_log_schema()
    }
    fn record_batch(rows: &[Self]) -> anyhow::Result<RecordBatch> {
        record_batch_for_access_logs(rows)
    }
}
