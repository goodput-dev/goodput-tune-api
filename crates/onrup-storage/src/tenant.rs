//! Tenant-scoped client. Keys must live under the
//! `tenants/<tenant_id>/` prefix in the `onrup` bucket. Cross-tenant access is
//! rejected by `scoped_key` before the S3 SDK is touched.

use onrup_core::ids::TenantId;

use crate::{client::Client, paths, ScopeError};

#[derive(Clone)]
pub struct TenantClient {
    client: Client,
    tenant_id: TenantId,
    prefix: String,
}

impl TenantClient {
    pub fn new(client: Client, tenant_id: TenantId) -> Self {
        let prefix = paths::tenant_prefix(&tenant_id);
        Self {
            client,
            tenant_id,
            prefix,
        }
    }

    pub fn tenant_id(&self) -> TenantId {
        self.tenant_id
    }

    /// Always returns the single onrup bucket.
    pub fn bucket(&self) -> &'static str {
        paths::BUCKET
    }

    /// The prefix this client is allowed to read/write under.
    /// Includes the trailing slash, e.g. `tenants/<tenant_id>/`.
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// Validate that the supplied key lives under this tenant's prefix.
    /// Returns the key unchanged on success. Every PutObject / GetObject call
    /// should pass keys through this method before invoking the SDK.
    pub fn scoped_key<'a>(&self, key: &'a str) -> Result<&'a str, ScopeError> {
        if key.starts_with(&self.prefix) {
            Ok(key)
        } else {
            Err(ScopeError {
                prefix: self.prefix.clone(),
                key: key.to_string(),
            })
        }
    }

    pub fn inner(&self) -> &Client {
        &self.client
    }
}

impl std::fmt::Debug for TenantClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `client` redacted — carries credentials.
        f.debug_struct("TenantClient")
            .field("tenant_id", &self.tenant_id)
            .field("bucket", &self.bucket())
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenant_prefix_shape() {
        let t = TenantId::new();
        let prefix = paths::tenant_prefix(&t);
        assert!(prefix.starts_with("tenants/"));
        assert!(prefix.ends_with('/'));
        // ID + two slashes + literal "tenants" prefix.
        assert!(prefix.len() > "tenants//".len());
    }

    #[test]
    fn cross_tenant_keys_dont_match() {
        let a = TenantId::new();
        let b = TenantId::new();
        let prefix_a = paths::tenant_prefix(&a);
        let prefix_b = paths::tenant_prefix(&b);
        let key_b = format!("{prefix_b}datasets/d/raw/foo.jsonl");
        // A key for tenant B must not pass tenant A's scope check.
        assert!(!key_b.starts_with(&prefix_a));
    }
}
