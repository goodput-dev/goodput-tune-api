//! `onrup-storage` — object storage wrapper.
//!
//! All onrup storage lives in one bucket (`paths::BUCKET == "onrup"`) with
//! two top-level prefixes (`admin/` and `tenants/<tenant>/`). Two scoped
//! client wrappers carry the prefix discipline:
//!
//! - `TenantClient` — keys must live under `tenants/<tenant>/`.
//! - `AdminClient`  — keys must live under `admin/`.
//!
//! Cross-scope key access is rejected at the API surface (`scoped_key`)
//! before the SDK ever sees it.
//!
//! Both wrap `aws-sdk-s3`. MinIO, Hetzner Object Storage, and Backblaze B2 are
//! all addressable via the standard S3 endpoint config.

#![forbid(unsafe_code)]

pub mod admin;
pub mod capacity;
pub mod client;
pub mod conditional;
pub mod events;
pub mod multipart;
pub mod paths;
pub mod shard;
pub mod tenant;

pub use admin::AdminClient;
pub use capacity::{CapacityAction, Utilisation};
pub use client::Client;
pub use conditional::{claim, Claim, ConditionalWriteSupport};
pub use tenant::TenantClient;

/// Returned when a caller asks a scoped client to operate on a key that does
/// not live under its allowed prefix. Distinct from S3 SDK errors so callers
/// can treat it as a programmer bug, not a transient I/O failure.
#[derive(Debug, thiserror::Error)]
#[error("key `{key}` is outside the allowed scope `{prefix}`")]
pub struct ScopeError {
    pub prefix: String,
    pub key: String,
}
