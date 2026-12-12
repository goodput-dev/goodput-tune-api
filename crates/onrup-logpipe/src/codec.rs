//! Msgpack + zstd codec for hot shards.

use anyhow::Context;
use serde::{Deserialize, Serialize};

/// Default zstd level. 3 is the standard fast-write compression preset.
pub const ZSTD_LEVEL: i32 = 3;

/// Encode a batch of rows as zstd-compressed msgpack bytes.
pub fn encode_shard<T: Serialize>(rows: &[T]) -> anyhow::Result<Vec<u8>> {
    let msgpack = rmp_serde::to_vec_named(rows).context("rmp-serde encode")?;
    let compressed =
        zstd::stream::encode_all(msgpack.as_slice(), ZSTD_LEVEL).context("zstd encode")?;
    Ok(compressed)
}

/// Decode a shard produced by `encode_shard`.
pub fn decode_shard<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> anyhow::Result<Vec<T>> {
    let msgpack = zstd::stream::decode_all(bytes).context("zstd decode")?;
    let rows: Vec<T> = rmp_serde::from_slice(&msgpack).context("rmp-serde decode")?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{LogEvent, LogLevel};

    fn sample(i: i64) -> LogEvent {
        LogEvent {
            ts_ms: 1_700_000_000_000 + i,
            level: LogLevel::Info,
            source: "agent".into(),
            instance_id: Some(format!("inst-{i}")),
            run_id: None,
            deployment_id: None,
            fields: "{}".into(),
            message: format!("hello {i}"),
        }
    }

    #[test]
    fn round_trip_empty() {
        let rows: Vec<LogEvent> = Vec::new();
        let bytes = encode_shard(&rows).unwrap();
        let decoded: Vec<LogEvent> = decode_shard(&bytes).unwrap();
        assert!(decoded.is_empty());
    }

    #[test]
    fn round_trip_many() {
        let rows: Vec<LogEvent> = (0..100).map(sample).collect();
        let bytes = encode_shard(&rows).unwrap();
        // zstd magic
        assert_eq!(&bytes[..4], &[0x28, 0xB5, 0x2F, 0xFD]);
        let decoded: Vec<LogEvent> = decode_shard(&bytes).unwrap();
        assert_eq!(decoded.len(), 100);
        assert_eq!(decoded[42].message, "hello 42");
        assert_eq!(decoded[42].ts_ms, 1_700_000_000_000 + 42);
    }
}
