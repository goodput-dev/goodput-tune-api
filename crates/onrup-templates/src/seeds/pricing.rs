use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PricingRow {
    pub gpu_class: String,
    #[serde(default = "default_region")]
    pub region: String,
    pub base_markup_cents_per_hour: u32,
    pub serving_markup_cents_per_hour: u32,
}

fn default_region() -> String {
    "*".to_string()
}

#[derive(Debug, Deserialize)]
struct File {
    #[serde(default = "default_multiplier")]
    pub global_multiplier: f32,
    #[serde(default = "default_min_billable")]
    pub min_billable_seconds: u32,
    pub pricing: Vec<PricingRow>,
}

fn default_multiplier() -> f32 {
    1.0
}
fn default_min_billable() -> u32 {
    60
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub global_multiplier: f32,
    pub min_billable_seconds: u32,
    pub rows: Vec<PricingRow>,
}

impl Catalog {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes =
            std::fs::read(path).map_err(|e| anyhow::anyhow!("read {}: {e}", path.display()))?;
        let file: File = serde_yaml::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("parse {}: {e}", path.display()))?;
        Ok(Self {
            global_multiplier: file.global_multiplier,
            min_billable_seconds: file.min_billable_seconds,
            rows: file.pricing,
        })
    }

    pub fn for_class(&self, gpu_class: &str) -> Option<&PricingRow> {
        self.rows.iter().find(|r| r.gpu_class == gpu_class)
    }
}
