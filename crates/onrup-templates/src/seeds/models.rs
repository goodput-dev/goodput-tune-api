use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Architecture {
    Dense,
    Moe,
    Hybrid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub family: String,
    pub hf_id: String,
    pub params_b: f32,
    #[serde(default)]
    pub active_params_b: Option<f32>,
    pub architecture: Architecture,
    pub min_vram_gb: u32,
    pub min_vram_qlora_gb: u32,
    pub min_vram_serve_gb: u32,
    pub supported_objectives: Vec<String>,
    pub supported_runtimes: Vec<String>,
    pub recommended_gpu_classes: Vec<String>,
    pub tier: String,
    pub license: String,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
struct File {
    models: Vec<Model>,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub models: Vec<Model>,
}

impl Catalog {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes =
            std::fs::read(path).map_err(|e| anyhow::anyhow!("read {}: {e}", path.display()))?;
        let file: File = serde_yaml::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("parse {}: {e}", path.display()))?;
        Ok(Self {
            models: file.models,
        })
    }

    pub fn get(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.id == id)
    }
}
