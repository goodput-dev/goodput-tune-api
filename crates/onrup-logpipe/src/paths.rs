//! Key conventions for the hot tier (`_msgpack/`) and rollup tier.
//!
//! A producer writes to:
//!   `<prefix>_msgpack/YYYY/MM/DD/HH/<uuidv7>.mp.zst`
//!
//! A rollup job reads all msgpack shards under the given hour and writes:
//!   `<prefix>YYYY/MM/DD/HH.parquet`
//! plus a sidecar marker:
//!   `<prefix>YYYY/MM/DD/HH._rollup.json`
//!
//! Prefixes always end with `/`.

use time::OffsetDateTime;
use uuid::Uuid;

/// The `_msgpack/YYYY/MM/DD/HH/` directory for one hour.
pub fn msgpack_hour_dir(prefix: &str, hour: OffsetDateTime) -> String {
    format!(
        "{prefix}_msgpack/{:04}/{:02}/{:02}/{:02}/",
        hour.year(),
        u8::from(hour.month()),
        hour.day(),
        hour.hour(),
    )
}

/// Full key for a single msgpack shard. Uses a UUIDv7 so listing is
/// time-ordered.
pub fn msgpack_shard_key(prefix: &str, at: OffsetDateTime) -> String {
    let secs = u64::try_from(at.unix_timestamp()).unwrap_or(0);
    let nanos = at.nanosecond();
    let ts = uuid::Timestamp::from_unix(uuid::NoContext, secs, nanos);
    let id = Uuid::new_v7(ts);
    format!("{}{id}.mp.zst", msgpack_hour_dir(prefix, at))
}

/// Full key for the Parquet rollup file for one hour.
pub fn rollup_parquet_key(prefix: &str, hour: OffsetDateTime) -> String {
    format!(
        "{prefix}{:04}/{:02}/{:02}/{:02}.parquet",
        hour.year(),
        u8::from(hour.month()),
        hour.day(),
        hour.hour(),
    )
}

/// Full key for the sidecar JSON marker that records the rollup outcome.
pub fn rollup_marker_key(prefix: &str, hour: OffsetDateTime) -> String {
    format!(
        "{prefix}{:04}/{:02}/{:02}/{:02}._rollup.json",
        hour.year(),
        u8::from(hour.month()),
        hour.day(),
        hour.hour(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::{Date, Month, PrimitiveDateTime, Time, UtcOffset};

    fn at(year: i32, month: Month, day: u8, hh: u8, mm: u8) -> OffsetDateTime {
        let date = Date::from_calendar_date(year, month, day).unwrap();
        let time = Time::from_hms(hh, mm, 0).unwrap();
        PrimitiveDateTime::new(date, time).assume_offset(UtcOffset::UTC)
    }

    #[test]
    fn shard_key_layout() {
        let prefix = "tenants/abc/runs/r-1/logs/";
        let when = at(2026, Month::June, 10, 14, 33);
        let key = msgpack_shard_key(prefix, when);
        assert!(key.starts_with(&format!("{prefix}_msgpack/2026/06/10/14/")));
        assert!(key.ends_with(".mp.zst"));
    }

    #[test]
    fn rollup_key_layout() {
        let prefix = "tenants/abc/runs/r-1/logs/";
        let when = at(2026, Month::June, 10, 14, 0);
        assert_eq!(
            rollup_parquet_key(prefix, when),
            format!("{prefix}2026/06/10/14.parquet")
        );
        assert_eq!(
            rollup_marker_key(prefix, when),
            format!("{prefix}2026/06/10/14._rollup.json")
        );
    }
}
