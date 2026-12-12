//! Time utilities. `OffsetDateTime` with nanosecond precision matches Postgres
//! `timestamptz` and our object-storage UUIDv7 shard naming.

pub use time::OffsetDateTime;

/// Current UTC time.
pub fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

/// Format a timestamp as RFC3339 (the wire format we use everywhere).
pub fn to_rfc3339(t: OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| String::from("invalid-timestamp"))
}
