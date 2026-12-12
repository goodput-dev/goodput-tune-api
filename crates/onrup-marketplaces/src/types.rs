//! Normalised types every marketplace adapter speaks.

use std::collections::BTreeMap;

use onrup_core::ids::GpuClassId;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Offer {
    pub marketplace: String,
    pub offer_id: String,
    pub host_id: String,
    pub gpu_class: String,
    pub region: String,
    pub dph_cents: u32,
    pub reliability: f32,
    pub dlperf: f32,
    pub inet_down_mbps: u32,
    pub inet_up_mbps: u32,
    pub pcie_bw_gbps: f32,
    pub cuda_vers: String,
    pub disk_space_gb: u32,
    pub rented: bool,
    pub interruptible: bool,
    pub static_ip: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub observed_at: OffsetDateTime,
}

#[derive(Debug, Clone, Default)]
pub struct OfferFilter {
    /// Restrict to these GPU classes only. Empty = no filter.
    pub gpu_classes: Vec<GpuClassId>,
    /// Skip rented and interruptible offers.
    pub on_demand_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceSpec {
    pub image: String,
    pub disk_gb: u32,
    pub onstart: String,
    pub env: BTreeMap<String, String>,
    pub label: String,
    pub max_lifetime_seconds: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MarketplaceInstanceHandle {
    pub marketplace: String,
    pub marketplace_instance_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvoiceLine {
    pub marketplace_instance_id: String,
    pub host_id: String,
    pub seconds_billed: u64,
    pub charge_cents: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invoice {
    pub marketplace: String,
    pub date: time::Date,
    pub lines: Vec<InvoiceLine>,
}
