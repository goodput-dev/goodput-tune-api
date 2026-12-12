use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Stable,
    Experimental,
    Deprecated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Vllm,
    Sglang,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferenceTemplate {
    pub id: String,
    pub version: u32,
    pub label: String,
    pub description: String,
    pub status: Status,

    pub applies_to_models: Vec<String>,
    pub runtime: Runtime,
    #[serde(default)]
    pub selection_rationale: String,
    pub gpu_class: String,

    pub engine_config: serde_yaml::Value,

    pub max_loras_per_pod: u32,
    pub base_vram_budget_mb: u32,
    pub per_lora_vram_budget_mb: u32,
}

impl InferenceTemplate {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes =
            std::fs::read(path).map_err(|e| anyhow::anyhow!("read {}: {e}", path.display()))?;
        let parsed: InferenceTemplate = serde_yaml::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("parse {}: {e}", path.display()))?;
        Ok(parsed)
    }
}
