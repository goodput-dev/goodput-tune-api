//! End-to-end: write msgpack shards via `ShardingLogSink`, run `rollup_hour`,
//! confirm hot shards are gone, query the Parquet via DataFusion, assert row
//! count + idempotency.
//!
//! Skipped by default; set `ONRUP_TEST_S3=1` and configure `S3_*` env vars
//! (works with MinIO and Backblaze B2).

use onrup_logpipe::rollup::rollup_hour;
use onrup_logpipe::schema::{LogEvent, LogLevel};
use onrup_logpipe::sink::{LogSink, ShardingLogSink};
use onrup_query::{build_context_from_env, query};
use onrup_storage::client::Config;
use onrup_storage::{paths, Client};
use time::OffsetDateTime;
use uuid::Uuid;

fn enabled() -> bool {
    std::env::var("ONRUP_TEST_S3").as_deref() == Ok("1")
}

fn sample(i: i64) -> LogEvent {
    LogEvent {
        ts_ms: 1_700_000_000_000 + i,
        level: LogLevel::Info,
        source: "test".into(),
        instance_id: Some(format!("inst-{i}")),
        run_id: Some(format!("run-{}", i % 4)),
        deployment_id: None,
        fields: "{}".into(),
        message: format!("event {i}"),
    }
}

#[tokio::test]
#[ignore = "needs S3-compatible storage; set ONRUP_TEST_S3=1"]
async fn msgpack_rollup_then_datafusion_query() {
    if !enabled() {
        return;
    }

    let cfg = Config::from_env().expect("S3 config from env");
    let s3 = Client::new(cfg).await.expect("client");

    // Unique prefix per run so concurrent test runs don't collide.
    let prefix = format!("admin/_logpipe_it/{}/", Uuid::new_v4());

    // 1. Push 100 events through the sink and force a flush.
    let sink = ShardingLogSink::<LogEvent>::new(s3.clone(), paths::BUCKET, &prefix);
    for i in 0..100 {
        sink.push(sample(i)).await;
    }
    sink.flush_now().await.expect("flush");

    // 2. Run rollup for the current hour.
    let hour = hour_floor(OffsetDateTime::now_utc());
    let report = rollup_hour::<LogEvent>(&s3, paths::BUCKET, &prefix, hour)
        .await
        .expect("rollup");
    assert_eq!(report.rows, 100, "row count after first rollup");
    assert!(
        report.shards_consumed >= 1,
        "should consume at least one shard"
    );

    // 3. Idempotency: second rollup over the same hour finds no shards.
    let report2 = rollup_hour::<LogEvent>(&s3, paths::BUCKET, &prefix, hour)
        .await
        .expect("idempotent rollup");
    assert_eq!(report2.shards_consumed, 0);

    // 4. Query the Parquet rollup via DataFusion.
    let ctx = build_context_from_env().await.expect("datafusion ctx");
    onrup_query::tables::register_parquet_dir(&ctx, "events", &prefix)
        .await
        .expect("register table");
    let batches = query(&ctx, "SELECT COUNT(*) FROM events")
        .await
        .expect("count(*) query");
    let n = total_count(&batches);
    assert_eq!(n, 100, "DataFusion COUNT(*) over directory should match");

    let batches = query(
        &ctx,
        "SELECT run_id, COUNT(*) AS n FROM events GROUP BY run_id ORDER BY run_id",
    )
    .await
    .expect("group-by query");
    let n_groups: usize = batches
        .iter()
        .map(arrow::array::RecordBatch::num_rows)
        .sum();
    assert_eq!(n_groups, 4, "events come from 4 distinct run_ids");

    // 5. Cleanup: best-effort delete of the Parquet + marker.
    let _ = s3
        .inner()
        .delete_object()
        .bucket(paths::BUCKET)
        .key(&report.parquet_key)
        .send()
        .await;
}

fn hour_floor(t: OffsetDateTime) -> OffsetDateTime {
    let t = t.replace_minute(0).unwrap();
    let t = t.replace_second(0).unwrap();
    t.replace_nanosecond(0).unwrap()
}

fn total_count(batches: &[arrow::record_batch::RecordBatch]) -> i64 {
    use arrow::array::Int64Array;
    let mut total = 0i64;
    for b in batches {
        let col = b
            .column(0)
            .as_any()
            .downcast_ref::<Int64Array>()
            .expect("count column must be Int64");
        for i in 0..col.len() {
            total += col.value(i);
        }
    }
    total
}
