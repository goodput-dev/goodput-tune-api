//! `onrup-marketplaces` — marketplace adapter trait, normalised offer type,
//! pure scoring function, and concrete impls (`mock`, `vast`).
//!
//! The contract this crate enforces: every marketplace adapter conforms to a
//! single trait so the orchestrators, poller, and janitor never branch on
//! marketplace identity. See `docs/marketplaces.md`.

#![forbid(unsafe_code)]

pub mod adapter;
pub mod mock;
pub mod registry;
pub mod scoring;
pub mod types;
pub mod vast;

pub use adapter::Marketplace;
pub use mock::MockMarketplace;
pub use registry::{build_registry, Registry};
pub use scoring::{score_offer, Blacklist, BlacklistEntry, Floors, ScoreMode, ScoringConfig};
pub use types::{
    InstanceSpec, Invoice, InvoiceLine, MarketplaceInstanceHandle, Offer, OfferFilter,
};
pub use vast::{VastConfig, VastMarketplace};

use onrup_core::ids::MarketplaceId;

/// Helper: resolve the canonical marketplace id from configuration.
pub fn parse_marketplace_id(s: &str) -> MarketplaceId {
    MarketplaceId(s.to_string())
}
