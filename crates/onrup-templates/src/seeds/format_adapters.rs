use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatAdapter {
    pub id: String,
    pub from_format: String,
    pub to_format: String,
    pub python_module: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct File {
    adapters: Vec<FormatAdapter>,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub adapters: Vec<FormatAdapter>,
}

impl Catalog {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes =
            std::fs::read(path).map_err(|e| anyhow::anyhow!("read {}: {e}", path.display()))?;
        let file: File = serde_yaml::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("parse {}: {e}", path.display()))?;
        Ok(Self {
            adapters: file.adapters,
        })
    }

    /// Return the set of `to_format` values — the formats trainers can consume.
    pub fn target_formats(&self) -> Vec<String> {
        let mut formats: Vec<String> = self.adapters.iter().map(|a| a.to_format.clone()).collect();
        formats.sort();
        formats.dedup();
        formats
    }
}
