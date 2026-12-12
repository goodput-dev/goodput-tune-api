use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Live,
    Planned,
    Retired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Marketplace {
    pub id: String,
    pub display: String,
    pub status: Status,
    pub integration_target: String,
    pub poll_interval_seconds: u32,
    #[serde(default)]
    pub typical_supply_floor: BTreeMap<String, u32>,
    pub pricing_tier_bias: String,
    pub reliability_bias: String,
    pub destroy_api: String,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
struct File {
    marketplaces: Vec<Marketplace>,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub marketplaces: Vec<Marketplace>,
}

impl Catalog {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes =
            std::fs::read(path).map_err(|e| anyhow::anyhow!("read {}: {e}", path.display()))?;
        let file: File = serde_yaml::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("parse {}: {e}", path.display()))?;
        Ok(Self {
            marketplaces: file.marketplaces,
        })
    }

    pub fn live(&self) -> impl Iterator<Item = &Marketplace> {
        self.marketplaces
            .iter()
            .filter(|m| m.status == Status::Live)
    }
}
