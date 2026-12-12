//! `onrup-logpipe` — msgpack-on-object-storage log/event pipeline.
//!
//! Architecture: producers write small msgpack-encoded, zstd-compressed shards
//! to a `_msgpack/` hot tier under any prefix in the onrup bucket. A periodic
//! `log-rollup` worker compacts them into a single hourly Parquet file under
//! the same prefix, then deletes the consumed msgpack shards. Queries run via
//! `onrup-query`'s DataFusion context over the Parquet rollups.

#![forbid(unsafe_code)]

pub mod codec;
pub mod paths;
pub mod rollup;
pub mod schema;
pub mod sink;

pub use codec::{decode_shard, encode_shard};
pub use rollup::{rollup_hour, RollupReport};
pub use schema::{AccessLog, LogEvent, LogLevel, TrainingMetric};
pub use sink::{LogSink, ShardingLogSink};
