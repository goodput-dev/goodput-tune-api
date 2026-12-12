//! Declarative contracts for synthetic-data generation and model evaluation.

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};

/// A short-lived automation job. Runtime state and artifacts live in object
/// storage; this structure is safe to keep in source control.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationTemplate {
    pub schema_version: String,
    pub id: String,
    pub description: String,
    pub kind: Kind,
    pub skill: String,
    pub backend: Backend,
    pub input: Input,
    pub output: Output,
    pub limits: Limits,
    #[serde(default)]
    pub acceptance: BTreeMap<String, f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    DatasetGeneration,
    FinetuneEvaluation,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Backend {
    pub provider: Provider,
    pub model: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    OllamaCloud,
    Anthropic,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    /// Immutable source material under the tenant's object-store prefix.
    pub source_prefix: String,
    /// JSON Schema used to validate every generated/evaluation record.
    pub schema_path: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Output {
    /// A tenant-relative object-store prefix. The controller appends a job ID.
    pub artifact_prefix: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub max_turns: u16,
    pub max_runtime_seconds: u32,
    pub max_examples: u32,
    /// Platform-side authorization ceiling; never delegated to the agent.
    pub max_cost_usd_micros: u64,
}

impl AutomationTemplate {
    /// Load one automation template.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path)?;
        serde_yaml::from_slice(&bytes)
            .map_err(|error| anyhow::anyhow!("parse {}: {error}", path.display()))
    }

    /// Validate invariants that must hold before a Kubernetes Job is created.
    pub fn validate(&self) -> Vec<String> {
        let mut errors = Vec::new();
        if self.schema_version != "onrup.automation/v1" {
            errors.push("schema_version must be onrup.automation/v1".to_string());
        }
        if self.id.is_empty()
            || !self.id.chars().all(|character| {
                character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
            })
        {
            errors.push("id must contain only lowercase ASCII, digits, and hyphens".to_string());
        }
        if !self.input.source_prefix.starts_with("tenants/") {
            errors.push("input.source_prefix must be tenant-scoped".to_string());
        }
        if !self.output.artifact_prefix.starts_with("tenants/") {
            errors.push("output.artifact_prefix must be tenant-scoped".to_string());
        }
        if self.limits.max_turns == 0 || self.limits.max_turns > 100 {
            errors.push("limits.max_turns must be between 1 and 100".to_string());
        }
        if !(30..=86_400).contains(&self.limits.max_runtime_seconds) {
            errors.push("limits.max_runtime_seconds must be between 30 and 86400".to_string());
        }
        if self.limits.max_examples == 0 {
            errors.push("limits.max_examples must be greater than zero".to_string());
        }
        if self.limits.max_cost_usd_micros == 0 {
            errors.push("limits.max_cost_usd_micros must be greater than zero".to_string());
        }
        if self.backend.model.trim().is_empty() {
            errors.push("backend.model must not be empty".to_string());
        }
        errors
    }
}

#[cfg(test)]
mod tests {
    use super::AutomationTemplate;

    #[test]
    fn shipped_templates_are_valid() {
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/automation");
        for entry in std::fs::read_dir(root).expect("automation templates directory") {
            let path = entry.expect("directory entry").path();
            if path.extension().and_then(|value| value.to_str()) != Some("yml") {
                continue;
            }
            let template = AutomationTemplate::load(&path).expect("valid YAML");
            assert!(
                template.validate().is_empty(),
                "{}: {:?}",
                path.display(),
                template.validate()
            );
        }
    }
}
