use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Floors {
    #[serde(default)]
    pub reliability: Option<f32>,
    #[serde(default)]
    pub dlperf: Option<f32>,
    #[serde(default)]
    pub inet_down_mbps: Option<u32>,
    #[serde(default)]
    pub inet_up_mbps: Option<u32>,
    #[serde(default)]
    pub pcie_bw_gbps: Option<f32>,
    #[serde(default)]
    pub cuda_vers: Option<String>,
    #[serde(default)]
    pub disk_space_gb: Option<u32>,
    #[serde(default)]
    pub rented: Option<bool>,
    #[serde(default)]
    pub interruptible: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct File {
    pub training_floors: Floors,
    pub serving_floors: Floors,
    pub weights: BTreeMap<String, f32>,
    #[serde(default = "default_window")]
    pub recent_failure_window_hours: u32,
    #[serde(default = "default_after")]
    pub hard_blacklist_after_failures: u32,
    #[serde(default = "default_topk")]
    pub top_k: u32,
    #[serde(default = "default_match_retry")]
    pub matching_retry_budget: u32,
    #[serde(default = "default_prov_retry")]
    pub provisioning_retry_budget: u32,
}

fn default_window() -> u32 {
    24
}
fn default_after() -> u32 {
    3
}
fn default_topk() -> u32 {
    5
}
fn default_match_retry() -> u32 {
    5
}
fn default_prov_retry() -> u32 {
    3
}

#[derive(Debug, Default)]
pub struct Config {
    pub training_floors: Floors,
    pub serving_floors: Floors,
    pub weights: BTreeMap<String, f32>,
    pub recent_failure_window_hours: u32,
    pub hard_blacklist_after_failures: u32,
    pub top_k: u32,
    pub matching_retry_budget: u32,
    pub provisioning_retry_budget: u32,
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes =
            std::fs::read(path).map_err(|e| anyhow::anyhow!("read {}: {e}", path.display()))?;
        let file: File = serde_yaml::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("parse {}: {e}", path.display()))?;
        Ok(Self {
            training_floors: file.training_floors,
            serving_floors: file.serving_floors,
            weights: file.weights,
            recent_failure_window_hours: file.recent_failure_window_hours,
            hard_blacklist_after_failures: file.hard_blacklist_after_failures,
            top_k: file.top_k,
            matching_retry_budget: file.matching_retry_budget,
            provisioning_retry_budget: file.provisioning_retry_budget,
        })
    }
}
