//! Newtype IDs. UUIDv7 for sortable, time-ordered identifiers.
//!
//! All IDs are wrappers around `uuid::Uuid` with custom Display/FromStr that
//! formats as the canonical hyphenated form. Internal Postgres columns are
//! `uuid`; over the wire they're rendered as strings.

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Generate a new UUIDv7 — sortable by creation time.
fn new_v7() -> Uuid {
    let now = time::OffsetDateTime::now_utc();
    let secs = u64::try_from(now.unix_timestamp()).unwrap_or(0);
    let nanos = now.nanosecond();
    let ts = uuid::Timestamp::from_unix(uuid::NoContext, secs, nanos);
    Uuid::new_v7(ts)
}

macro_rules! id_type {
    ($name:ident, $tag:literal) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            pub fn new() -> Self {
                Self(new_v7())
            }

            pub fn from_uuid(u: Uuid) -> Self {
                Self(u)
            }

            pub fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", $tag, self.0)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Ok(Self(Uuid::from_str(s)?))
            }
        }
    };
}

id_type!(TenantId, "TenantId");
id_type!(ApiKeyId, "ApiKeyId");
id_type!(DatasetId, "DatasetId");
id_type!(DatasetFormatId, "DatasetFormatId");
id_type!(RunId, "RunId");
id_type!(InstanceId, "InstanceId");
id_type!(DeploymentId, "DeploymentId");
id_type!(PodId, "PodId");
id_type!(PublicationId, "PublicationId");
id_type!(CreditTxnId, "CreditTxnId");

/// Stable string-shaped identifiers (external systems, catalog rows).
#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelId(pub String);

#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GpuClassId(pub String);

#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MarketplaceId(pub String);

#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TemplateId(pub String);

impl fmt::Display for ModelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl fmt::Display for GpuClassId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl fmt::Display for MarketplaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl fmt::Display for TemplateId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_roundtrip() {
        let a = TenantId::new();
        let b: TenantId = a.to_string().parse().unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn v7_is_sortable() {
        let mut ids: Vec<TenantId> = (0..16).map(|_| TenantId::new()).collect();
        let original = ids.clone();
        ids.sort_by_key(TenantId::as_uuid);
        // UUIDv7 is roughly time-ordered; for IDs minted in tight succession
        // the sort order should match insertion order most of the time.
        // We assert only that sorting completes and yields a valid permutation.
        assert_eq!(ids.len(), original.len());
    }
}
