//! Admin client. Keys must live under the `admin/` prefix in the `onrup`
//! bucket. Operator-only data.

use crate::{client::Client, paths, ScopeError};

#[derive(Clone)]
pub struct AdminClient {
    client: Client,
}

impl AdminClient {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    /// Always returns the single onrup bucket.
    pub fn bucket(&self) -> &'static str {
        paths::BUCKET
    }

    /// The prefix this client is allowed to write under.
    pub fn prefix(&self) -> &'static str {
        paths::ADMIN_PREFIX
    }

    /// Validate that the supplied key lives under the admin prefix. Returns the
    /// key unchanged on success; this is the chokepoint every PutObject /
    /// GetObject call should pass through.
    pub fn scoped_key<'a>(&self, key: &'a str) -> Result<&'a str, ScopeError> {
        if key.starts_with(self.prefix()) {
            Ok(key)
        } else {
            Err(ScopeError {
                prefix: self.prefix().to_string(),
                key: key.to_string(),
            })
        }
    }

    pub fn inner(&self) -> &Client {
        &self.client
    }
}

impl std::fmt::Debug for AdminClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `client` redacted — carries credentials.
        f.debug_struct("AdminClient")
            .field("bucket", &self.bucket())
            .field("prefix", &self.prefix())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_prefix_accepts_admin_keys() {
        let prefix = paths::ADMIN_PREFIX;
        assert!("admin/foo".starts_with(prefix));
        assert!("admin/gpu-snapshots/vast/2026/01/01/00.parquet".starts_with(prefix));
    }

    #[test]
    fn admin_prefix_rejects_other_scopes() {
        let prefix = paths::ADMIN_PREFIX;
        assert!(!"tenants/abc/foo".starts_with(prefix));
        assert!(!"foo".starts_with(prefix));
        assert!(!"/admin/foo".starts_with(prefix));
    }
}
