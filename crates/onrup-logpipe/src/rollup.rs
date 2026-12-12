//! Rollup worker — list msgpack shards under one hour, fold into a single
//! Parquet file under the same prefix, delete consumed shards on success.
//!
//! Idempotent: the Parquet target key is deterministic per hour; re-running
//! after a partial failure simply rewrites it with the same content.

use anyhow::Context;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{Delete, ObjectIdentifier};
use onrup_storage::shard::encode_record_batch;
use onrup_storage::Client;
use serde::Serialize;
use time::OffsetDateTime;

use crate::{codec, paths, schema::RowFamily};

#[derive(Debug, Clone, Serialize)]
pub struct RollupReport {
    pub shards_consumed: usize,
    pub rows: usize,
    pub parquet_bytes: usize,
    pub finished_at_ms: i64,
    pub parquet_key: String,
}

/// List msgpack shards under `<prefix>_msgpack/YYYY/MM/DD/HH/`, decode them,
/// concatenate into a single RecordBatch, write Parquet at
/// `<prefix>YYYY/MM/DD/HH.parquet`, and delete the source shards.
pub async fn rollup_hour<T: RowFamily>(
    client: &Client,
    bucket: &str,
    prefix: &str,
    hour: OffsetDateTime,
) -> anyhow::Result<RollupReport> {
    debug_assert!(prefix.ends_with('/'));

    let hour_dir = paths::msgpack_hour_dir(prefix, hour);
    let parquet_key = paths::rollup_parquet_key(prefix, hour);
    let marker_key = paths::rollup_marker_key(prefix, hour);

    // 1. List shards.
    let keys = list_all(client, bucket, &hour_dir).await?;
    if keys.is_empty() {
        return Ok(RollupReport {
            shards_consumed: 0,
            rows: 0,
            parquet_bytes: 0,
            finished_at_ms: now_ms(),
            parquet_key,
        });
    }

    // 2. Fetch + decode each shard.
    let mut all_rows: Vec<T> = Vec::new();
    for key in &keys {
        let resp = client
            .inner()
            .get_object()
            .bucket(bucket)
            .key(key)
            .send()
            .await
            .with_context(|| format!("get_object {key}"))?;
        let bytes = resp
            .body
            .collect()
            .await
            .context("collect body")?
            .into_bytes();
        let rows: Vec<T> =
            codec::decode_shard(&bytes).with_context(|| format!("decode shard {key}"))?;
        all_rows.extend(rows);
    }
    let rows = all_rows.len();

    // 3. Build RecordBatch + encode Parquet.
    let batch = T::record_batch(&all_rows).context("record batch")?;
    let parquet_bytes = encode_record_batch(&batch).context("encode parquet")?;
    let parquet_len = parquet_bytes.len();

    // 4. PUT the Parquet result.
    client
        .inner()
        .put_object()
        .bucket(bucket)
        .key(&parquet_key)
        .body(ByteStream::from(parquet_bytes))
        .send()
        .await
        .with_context(|| format!("put rollup parquet {parquet_key}"))?;

    // 5. Delete consumed shards. DeleteObjects supports up to 1000 keys per
    //    request — we loop in chunks.
    delete_keys(client, bucket, &keys).await?;

    // 6. Write the sidecar marker.
    let finished_at_ms = now_ms();
    let report = RollupReport {
        shards_consumed: keys.len(),
        rows,
        parquet_bytes: parquet_len,
        finished_at_ms,
        parquet_key: parquet_key.clone(),
    };
    let marker = serde_json::to_vec_pretty(&report).context("encode marker")?;
    let _ = client
        .inner()
        .put_object()
        .bucket(bucket)
        .key(&marker_key)
        .body(ByteStream::from(marker))
        .send()
        .await; // marker failure is non-fatal

    Ok(report)
}

async fn list_all(client: &Client, bucket: &str, prefix: &str) -> anyhow::Result<Vec<String>> {
    let mut out = Vec::new();
    let mut continuation_token: Option<String> = None;
    loop {
        let mut req = client
            .inner()
            .list_objects_v2()
            .bucket(bucket)
            .prefix(prefix);
        if let Some(token) = continuation_token.take() {
            req = req.continuation_token(token);
        }
        let resp = req.send().await.with_context(|| format!("list {prefix}"))?;
        for obj in resp.contents() {
            if let Some(key) = obj.key() {
                if key.ends_with(".mp.zst") {
                    out.push(key.to_string());
                }
            }
        }
        if resp.is_truncated().unwrap_or(false) {
            continuation_token = resp.next_continuation_token().map(str::to_string);
            if continuation_token.is_none() {
                break;
            }
        } else {
            break;
        }
    }
    Ok(out)
}

async fn delete_keys(client: &Client, bucket: &str, keys: &[String]) -> anyhow::Result<()> {
    for chunk in keys.chunks(1000) {
        let objects: Vec<ObjectIdentifier> = chunk
            .iter()
            .map(|k| {
                ObjectIdentifier::builder()
                    .key(k)
                    .build()
                    .expect("ObjectIdentifier builder")
            })
            .collect();
        let delete = Delete::builder()
            .set_objects(Some(objects))
            .quiet(true)
            .build()
            .context("Delete builder")?;
        let res = client
            .inner()
            .delete_objects()
            .bucket(bucket)
            .delete(delete)
            .send()
            .await;
        match res {
            Ok(_) => {}
            Err(_) => {
                // Some providers (notably Backblaze B2) don't support
                // DeleteObjects; fall back to one-by-one.
                for k in chunk {
                    client
                        .inner()
                        .delete_object()
                        .bucket(bucket)
                        .key(k)
                        .send()
                        .await
                        .with_context(|| format!("delete_object {k}"))?;
                }
            }
        }
    }
    Ok(())
}

fn now_ms() -> i64 {
    let now = OffsetDateTime::now_utc();
    (now.unix_timestamp_nanos() / 1_000_000) as i64
}
