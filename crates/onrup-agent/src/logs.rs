//! Log + metric sinks for the agent. Thin wrappers around
//! `onrup_logpipe::ShardingLogSink` so flush behavior + B2 PUTs stay in one
//! place.

use std::sync::Arc;

use onrup_logpipe::schema::{LogEvent, LogLevel, TrainingMetric};
use onrup_logpipe::sink::{LogSink, ShardingLogSink};
use onrup_storage::Client;

pub type LogSinkArc = Arc<ShardingLogSink<LogEvent>>;
pub type MetricSinkArc = Arc<ShardingLogSink<TrainingMetric>>;

pub fn build_log_sink(client: Client, bucket: String, log_prefix: String) -> LogSinkArc {
    Arc::new(ShardingLogSink::<LogEvent>::new(client, bucket, log_prefix))
}

pub fn build_metric_sink(client: Client, bucket: String, metric_prefix: String) -> MetricSinkArc {
    Arc::new(ShardingLogSink::<TrainingMetric>::new(
        client,
        bucket,
        metric_prefix,
    ))
}

pub async fn push_log_line(
    sink: &LogSinkArc,
    instance_id: &str,
    run_id: Option<&str>,
    deployment_id: Option<&str>,
    source: &str,
    line: &str,
) {
    let event = LogEvent {
        ts_ms: (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64,
        level: classify_level(line),
        source: source.into(),
        instance_id: Some(instance_id.into()),
        run_id: run_id.map(str::to_string),
        deployment_id: deployment_id.map(str::to_string),
        fields: "{}".into(),
        message: line.into(),
    };
    sink.push(event).await;
}

pub async fn push_metric(
    sink: &MetricSinkArc,
    run_id: &str,
    step: i64,
    loss: f32,
    lr: f32,
    throughput_tps: f32,
    vram_used_mb: i64,
) {
    let m = TrainingMetric {
        ts_ms: (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64,
        run_id: run_id.into(),
        step,
        loss,
        lr,
        throughput_tps,
        vram_used_mb,
    };
    sink.push(m).await;
}

/// Cheap heuristic: classify a log line based on the leading keyword.
fn classify_level(line: &str) -> LogLevel {
    let t = line.trim_start();
    if t.starts_with("ERROR") || t.starts_with("error") || t.starts_with("[ERROR]") {
        LogLevel::Error
    } else if t.starts_with("WARN") || t.starts_with("warning") || t.starts_with("[WARN]") {
        LogLevel::Warn
    } else if t.starts_with("DEBUG") || t.starts_with("[DEBUG]") {
        LogLevel::Debug
    } else if t.starts_with("TRACE") {
        LogLevel::Trace
    } else {
        LogLevel::Info
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_classification() {
        assert!(matches!(classify_level("ERROR: bad"), LogLevel::Error));
        assert!(matches!(classify_level("WARN: meh"), LogLevel::Warn));
        assert!(matches!(classify_level("DEBUG: ok"), LogLevel::Debug));
        assert!(matches!(classify_level("step=1 loss=0.1"), LogLevel::Info));
    }
}
