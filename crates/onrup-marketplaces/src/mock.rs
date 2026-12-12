//! `MockMarketplace` — deterministic synthetic marketplace for tests + dev.
//!
//! Generates a realistic distribution of offers across the v0.1 GPU classes
//! without ever spending real money. Used by:
//! - Unit/integration tests that need a Marketplace impl.
//! - `onrup marketplace-poller --marketplace mock --once` (writes a real
//!   Parquet shard to MinIO so the poller path is exercised end-to-end).
//! - Local-dev when `VAST_API_KEY` is unset.

use std::sync::Mutex;

use async_trait::async_trait;
use time::OffsetDateTime;

use crate::adapter::Marketplace;
use crate::types::{InstanceSpec, Invoice, MarketplaceInstanceHandle, Offer, OfferFilter};

/// Configuration for the mock generator.
#[derive(Debug, Clone)]
pub struct MockConfig {
    pub seed: u64,
    pub offers_per_class: u32,
}

impl Default for MockConfig {
    fn default() -> Self {
        Self {
            seed: 0xDEAD_BEEF_DF1E_DCAF, // stable across runs (mock seed; deterministic)
            offers_per_class: 4,
        }
    }
}

pub struct MockMarketplace {
    cfg: MockConfig,
    /// Tracks "owned instances" so create/destroy/list_owned hang together.
    owned: Mutex<Vec<MarketplaceInstanceHandle>>,
}

impl MockMarketplace {
    pub fn new(cfg: MockConfig) -> Self {
        Self {
            cfg,
            owned: Mutex::new(Vec::new()),
        }
    }
}

impl Default for MockMarketplace {
    fn default() -> Self {
        Self::new(MockConfig::default())
    }
}

/// The set of GPU classes the mock generates offers for. Covers the v0.1
/// `templates/seed/gpu_classes.yml`.
const CLASSES: &[(&str, u32, f32, u32, u32, f32)] = &[
    // (id, base_dph_cents, base_dlperf, base_inet_down_mbps, base_inet_up_mbps, base_pcie_gbps)
    ("rtx-3080-12g", 7, 12.0, 600, 120, 12.0),
    ("rtx-4000-ada-20g", 7, 16.0, 800, 150, 14.0),
    ("l4-24g", 13, 18.0, 1000, 200, 14.0),
    ("rtx-3090-24g", 17, 22.0, 700, 150, 14.0),
    ("rtx-4090-24g", 29, 35.0, 1500, 300, 16.0),
    ("a40-48g", 32, 25.0, 1200, 250, 14.0),
    ("rtx-6000-ada-48g", 47, 38.0, 2000, 400, 16.0),
    ("l40s-48g", 60, 40.0, 2500, 500, 16.0),
    ("a6000-48g", 50, 28.0, 1200, 250, 14.0),
    ("a100-40g", 90, 50.0, 3000, 600, 16.0),
    ("a100-80g", 129, 50.0, 3000, 600, 16.0),
    ("h100-80g", 199, 90.0, 5000, 1000, 24.0),
    ("h200-141g", 350, 100.0, 5000, 1000, 24.0),
];

const REGIONS: &[&str] = &[
    "us-east",
    "us-west",
    "eu-fra",
    "eu-fin",
    "ap-tokyo",
    "ap-singapore",
];

/// Dead-simple linear-congruential RNG. Deterministic, no extra dep.
struct Lcg {
    state: u64,
}
impl Lcg {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
        }
    }
    fn next_u32(&mut self) -> u32 {
        self.state = self
            .state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.state >> 33) as u32
    }
    /// Uniform in [0, n).
    fn range_u32(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        self.next_u32() % n
    }
    /// Uniform in [0, 1).
    fn unit_f32(&mut self) -> f32 {
        // 24-bit mantissa.
        (self.next_u32() & 0x00FF_FFFF) as f32
            / f32::from(0x0100_u16)
            / f32::from(0x0100_u16)
            / f32::from(0x0100_u16)
    }
    /// Uniform in [lo, hi].
    fn between_f32(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit_f32()
    }
}

#[async_trait]
impl Marketplace for MockMarketplace {
    fn id(&self) -> &'static str {
        "mock"
    }

    async fn list_offers(&self, filter: OfferFilter) -> anyhow::Result<Vec<Offer>> {
        let now = OffsetDateTime::now_utc();
        let mut rng = Lcg::new(
            self.cfg
                .seed
                .wrapping_add(now.unix_timestamp() as u64 / 3600),
        );
        let mut out = Vec::new();
        let want_classes: Option<Vec<String>> = if filter.gpu_classes.is_empty() {
            None
        } else {
            Some(filter.gpu_classes.iter().map(|c| c.0.clone()).collect())
        };

        for (class_id, base_dph, base_dlperf, base_in, base_up, base_pcie) in CLASSES {
            if let Some(want) = &want_classes {
                if !want.iter().any(|c| c == class_id) {
                    continue;
                }
            }
            for n in 0..self.cfg.offers_per_class {
                let region = REGIONS[(rng.range_u32(REGIONS.len() as u32)) as usize];
                // Add ±20% jitter on price.
                let jitter = rng.between_f32(0.8, 1.2);
                let dph_cents = ((f32_from_u32(*base_dph) * jitter).max(1.0)) as u32;
                let reliability = rng.between_f32(0.94, 0.999);
                let dlperf = base_dlperf * rng.between_f32(0.85, 1.10);
                let inet_down_mbps = (f32_from_u32(*base_in) * rng.between_f32(0.6, 1.3)) as u32;
                let inet_up_mbps = (f32_from_u32(*base_up) * rng.between_f32(0.6, 1.3)) as u32;
                let pcie_bw_gbps = base_pcie * rng.between_f32(0.85, 1.1);
                let cuda_vers = if rng.unit_f32() < 0.85 {
                    "12.4"
                } else {
                    "12.2"
                };
                let interruptible = if filter.on_demand_only {
                    false
                } else {
                    rng.unit_f32() < 0.20
                };

                out.push(Offer {
                    marketplace: "mock".into(),
                    offer_id: format!("mock-{class_id}-{n}"),
                    host_id: format!("mock-host-{}", rng.next_u32() % 200),
                    gpu_class: (*class_id).to_string(),
                    region: region.to_string(),
                    dph_cents,
                    reliability,
                    dlperf,
                    inet_down_mbps,
                    inet_up_mbps,
                    pcie_bw_gbps,
                    cuda_vers: cuda_vers.to_string(),
                    disk_space_gb: 80 + rng.range_u32(120),
                    rented: rng.unit_f32() < 0.05,
                    interruptible,
                    static_ip: rng.unit_f32() < 0.5,
                    observed_at: now,
                });
            }
        }

        if filter.on_demand_only {
            out.retain(|o| !o.rented && !o.interruptible);
        }

        Ok(out)
    }

    async fn create_instance(
        &self,
        offer_id: &str,
        _spec: &InstanceSpec,
    ) -> anyhow::Result<MarketplaceInstanceHandle> {
        let h = MarketplaceInstanceHandle {
            marketplace: "mock".into(),
            marketplace_instance_id: format!("mock-instance-{offer_id}"),
        };
        self.owned.lock().expect("mock owned lock").push(h.clone());
        Ok(h)
    }

    async fn destroy_instance(&self, h: &MarketplaceInstanceHandle) -> anyhow::Result<()> {
        let mut owned = self.owned.lock().expect("mock owned lock");
        owned.retain(|x| x != h);
        Ok(())
    }

    async fn list_owned_instances(&self) -> anyhow::Result<Vec<MarketplaceInstanceHandle>> {
        Ok(self.owned.lock().expect("mock owned lock").clone())
    }

    async fn fetch_invoice(&self, date: time::Date) -> anyhow::Result<Invoice> {
        // The mock has no real cost — return an empty invoice for the date.
        Ok(Invoice {
            marketplace: "mock".into(),
            date,
            lines: Vec::new(),
        })
    }
}

fn f32_from_u32(n: u32) -> f32 {
    n as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lists_offers_for_every_class() {
        let mp = MockMarketplace::default();
        let offers = mp.list_offers(OfferFilter::default()).await.unwrap();
        let mut classes: Vec<&str> = offers.iter().map(|o| o.gpu_class.as_str()).collect();
        classes.sort_unstable();
        classes.dedup();
        assert_eq!(classes.len(), CLASSES.len(), "all 13 classes appear");
    }

    #[tokio::test]
    async fn filter_narrows_classes() {
        let mp = MockMarketplace::default();
        let filter = OfferFilter {
            gpu_classes: vec![onrup_core::ids::GpuClassId("rtx-4090-24g".into())],
            on_demand_only: true,
        };
        let offers = mp.list_offers(filter).await.unwrap();
        assert!(!offers.is_empty());
        assert!(offers.iter().all(|o| o.gpu_class == "rtx-4090-24g"));
        assert!(offers.iter().all(|o| !o.rented && !o.interruptible));
    }

    #[tokio::test]
    async fn create_and_destroy_round_trip() {
        let mp = MockMarketplace::default();
        let h = mp
            .create_instance(
                "offer-x",
                &InstanceSpec {
                    image: "img".into(),
                    disk_gb: 80,
                    onstart: String::new(),
                    env: std::collections::BTreeMap::new(),
                    label: "test".into(),
                    max_lifetime_seconds: 3600,
                },
            )
            .await
            .unwrap();
        let owned = mp.list_owned_instances().await.unwrap();
        assert!(owned.contains(&h));
        mp.destroy_instance(&h).await.unwrap();
        let owned = mp.list_owned_instances().await.unwrap();
        assert!(!owned.contains(&h));
    }
}
