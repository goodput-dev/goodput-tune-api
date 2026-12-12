use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuClass {
    pub id: String,
    pub display: String,
    pub vram_gb: u32,
    #[serde(default)]
    pub pcie_bw_gbps_floor: Option<f32>,
    #[serde(default)]
    pub dlperf_floor: Option<f32>,
    pub typical_dph_cents: u32,
    #[serde(default)]
    pub suggested_batch_sizes: BTreeMap<String, u32>,
    #[serde(default)]
    pub use_cases: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct File {
    classes: Vec<GpuClass>,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub classes: Vec<GpuClass>,
}

impl Catalog {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes =
            std::fs::read(path).map_err(|e| anyhow::anyhow!("read {}: {e}", path.display()))?;
        let file: File = serde_yaml::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("parse {}: {e}", path.display()))?;
        Ok(Self {
            classes: file.classes,
        })
    }

    pub fn get(&self, id: &str) -> Option<&GpuClass> {
        self.classes.iter().find(|c| c.id == id)
    }
}
