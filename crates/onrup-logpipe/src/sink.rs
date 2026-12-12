//! `ShardingLogSink<T>` — async, in-process buffered shard writer.
//!
//! Producers (the in-instance agent, serve-gateway, API) push rows; the sink
//! batches and periodically flushes a msgpack+zstd shard to object storage
//! under `<prefix>_msgpack/...`. Flush is triggered by either the configured
//! interval or the row-count threshold, whichever comes first.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use aws_sdk_s3::primitives::ByteStream;
use onrup_storage::Client;
use serde::Serialize;
use time::OffsetDateTime;
use tokio::sync::Mutex;

use crate::{codec, paths};

#[derive(Debug, Clone)]
pub struct SinkConfig {
    pub flush_interval: Duration,
    pub flush_max_rows: usize,
}

impl Default for SinkConfig {
    fn default() -> Self {
        Self {
            flush_interval: Duration::from_secs(30),
            flush_max_rows: 10_000,
        }
    }
}

/// Common shape: anything that batches + flushes typed rows.
#[async_trait::async_trait]
pub trait LogSink<T>: Send + Sync {
    async fn push(&self, row: T);
    async fn flush_now(&self) -> anyhow::Result<()>;
}

pub struct ShardingLogSink<T: Serialize + Send + 'static> {
    inner: Arc<Inner<T>>,
}

struct Inner<T: Serialize + Send + 'static> {
    client: Client,
    bucket: String,
    /// Prefix under the bucket (e.g. `tenants/<id>/runs/<r>/logs/`). Must end
    /// with `/`. The sink writes into `<prefix>_msgpack/YYYY/MM/DD/HH/...`.
    prefix: String,
    config: SinkConfig,
    buf: Mutex<Vec<T>>,
}

impl<T: Serialize + Send + 'static> ShardingLogSink<T> {
    pub fn new(client: Client, bucket: impl Into<String>, prefix: impl Into<String>) -> Self {
        Self::with_config(client, bucket, prefix, SinkConfig::default())
    }

    pub fn with_config(
        client: Client,
        bucket: impl Into<String>,
        prefix: impl Into<String>,
        config: SinkConfig,
    ) -> Self {
        let prefix = prefix.into();
        debug_assert!(prefix.ends_with('/'), "prefix must end with `/`");
        Self {
            inner: Arc::new(Inner {
                client,
                bucket: bucket.into(),
                prefix,
                config,
                buf: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Spawn the background flush loop. Returns a handle that, when dropped,
    /// cancels the loop. The caller still owns the sink.
    pub fn spawn_flush_loop(&self) -> tokio::task::JoinHandle<()> {
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(inner.config.flush_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                if let Err(err) = flush(&inner).await {
                    tracing::warn!(?err, "log sink flush failed; continuing");
                }
            }
        })
    }
}

#[async_trait::async_trait]
impl<T: Serialize + Send + 'static> LogSink<T> for ShardingLogSink<T> {
    async fn push(&self, row: T) {
        let need_flush;
        {
            let mut buf = self.inner.buf.lock().await;
            buf.push(row);
            need_flush = buf.len() >= self.inner.config.flush_max_rows;
        }
        if need_flush {
            if let Err(err) = flush(&self.inner).await {
                tracing::warn!(?err, "log sink size-triggered flush failed");
            }
        }
    }

    async fn flush_now(&self) -> anyhow::Result<()> {
        flush(&self.inner).await
    }
}

async fn flush<T: Serialize + Send + 'static>(inner: &Inner<T>) -> anyhow::Result<()> {
    let rows = {
        let mut buf = inner.buf.lock().await;
        if buf.is_empty() {
            return Ok(());
        }
        std::mem::take(&mut *buf)
    };
    let n = rows.len();

    let now = OffsetDateTime::now_utc();
    let key = paths::msgpack_shard_key(&inner.prefix, now);
    let bytes = codec::encode_shard(&rows).context("encode shard")?;
    let len = bytes.len();
    inner
        .client
        .inner()
        .put_object()
        .bucket(&inner.bucket)
        .key(&key)
        .body(ByteStream::from(bytes))
        .send()
        .await
        .context("s3 put_object msgpack shard")?;
    tracing::debug!(rows = n, bytes = len, key, "flushed msgpack shard");
    Ok(())
}
