//! Marketplace registry. Holds N concrete adapters behind a single Vec<Box<dyn
//! Marketplace>>; consumers (the matcher, poller, janitor) iterate over it.
//!
//! Construction follows `marketplaces.yml`'s `status` field:
//! - `live`   → must build (panic if mandatory env is missing in non-local).
//! - `planned`→ skipped at v0.1.
//! - `retired`→ skipped.
//!
//! The mock impl always wires up locally so dev workflows have a marketplace
//! even without VAST_API_KEY.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::adapter::Marketplace;
use crate::mock::{MockConfig, MockMarketplace};
use crate::vast::{VastConfig, VastMarketplace};

pub type Registry = BTreeMap<String, Arc<dyn Marketplace>>;

/// Build the registry. `enabled_ids` controls which marketplace adapters
/// to instantiate. Empty = build mock + vast (best-effort).
///
/// Errors only when `enabled_ids` includes an id we don't have an impl for.
pub fn build_registry(enabled_ids: &[String]) -> anyhow::Result<Registry> {
    let mut out: Registry = BTreeMap::new();
    let want: Box<dyn Fn(&str) -> bool> = if enabled_ids.is_empty() {
        Box::new(|_| true)
    } else {
        let set: std::collections::HashSet<String> = enabled_ids.iter().cloned().collect();
        Box::new(move |id| set.contains(id))
    };

    if want("mock") {
        out.insert(
            "mock".into(),
            Arc::new(MockMarketplace::new(MockConfig::default())),
        );
    }

    if want("vast") {
        match VastConfig::from_env() {
            Ok(cfg) => {
                let mp = VastMarketplace::new(cfg)?;
                out.insert("vast".into(), Arc::new(mp));
            }
            Err(e) => {
                tracing::warn!("skipping vast adapter ({e}); set VAST_API_KEY to enable");
            }
        }
    }

    // Fail loudly if the caller asked for an id we can't service.
    for id in enabled_ids {
        if !out.contains_key(id) {
            anyhow::bail!(
                "no marketplace adapter for `{id}` (configured ids: {:?})",
                out.keys().collect::<Vec<_>>()
            );
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_always_present() {
        let r = build_registry(&[]).unwrap();
        assert!(r.contains_key("mock"));
    }

    #[test]
    fn explicit_mock_only() {
        let r = build_registry(&["mock".to_string()]).unwrap();
        assert_eq!(r.len(), 1);
        assert!(r.contains_key("mock"));
    }
}
