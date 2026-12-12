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
pub enum Objective {
    Sft,
    Dpo,
    Grpo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Adapter {
    Lora,
    Qlora,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Unsloth,
    Axolotl,
    Trl,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrainingTemplate {
    pub id: String,
    pub version: u32,
    pub label: String,
    pub description: String,
    pub status: Status,

    pub applies_to_models: Vec<String>,
    pub objective: Objective,
    pub runtime: Runtime,
    pub selection_rationale: String,
    pub adapter: Adapter,
    pub gpu_class: String,
    pub expected_minutes_per_1k_rows: f32,

    pub input_format: String,
    pub onstart_variant: String,

    pub hyperparameters: serde_yaml::Value,
    pub overridable: Vec<String>,
}

impl TrainingTemplate {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes =
            std::fs::read(path).map_err(|e| anyhow::anyhow!("read {}: {e}", path.display()))?;
        let parsed: TrainingTemplate = serde_yaml::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("parse {}: {e}", path.display()))?;
        Ok(parsed)
    }
}
