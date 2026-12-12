//! The Marketplace adapter trait. Every concrete marketplace implements this.
//! See `docs/marketplaces.md`.

use async_trait::async_trait;

use crate::types::{InstanceSpec, Invoice, MarketplaceInstanceHandle, Offer, OfferFilter};

#[async_trait]
pub trait Marketplace: Send + Sync {
    fn id(&self) -> &'static str;

    async fn list_offers(&self, filter: OfferFilter) -> anyhow::Result<Vec<Offer>>;

    async fn create_instance(
        &self,
        offer_id: &str,
        spec: &InstanceSpec,
    ) -> anyhow::Result<MarketplaceInstanceHandle>;

    async fn destroy_instance(&self, h: &MarketplaceInstanceHandle) -> anyhow::Result<()>;

    async fn list_owned_instances(&self) -> anyhow::Result<Vec<MarketplaceInstanceHandle>>;

    async fn fetch_invoice(&self, date: time::Date) -> anyhow::Result<Invoice>;
}
