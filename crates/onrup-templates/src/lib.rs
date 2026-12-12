//! `onrup-templates` — YAML schema types, loaders, and validators.
//!
//! Two surfaces:
//! - `seeds::*` — the six seed catalogs (gpu_classes, models, format_adapters,
//!   pricing, scoring, marketplaces). Loaded once at boot or on
//!   `onrup templates reload`.
//! - `training::*`, `inference::*`, and `automation::*` — declarative
//!   contracts in `templates/`.
//!
//! `validate::Catalog::validate()` is the contract `onrup templates check` runs.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

pub mod automation;
pub mod inference;
pub mod seeds;
pub mod training;
pub mod validate;

/// One fully-loaded view of `templates/`. Built by `Catalog::load_from`.
#[derive(Debug)]
pub struct Catalog {
    pub gpu_classes: seeds::gpu_classes::Catalog,
    pub models: seeds::models::Catalog,
    pub format_adapters: seeds::format_adapters::Catalog,
    pub pricing: seeds::pricing::Catalog,
    pub scoring: seeds::scoring::Config,
    pub marketplaces: seeds::marketplaces::Catalog,

    pub training: Vec<training::TrainingTemplate>,
    pub inference: Vec<inference::InferenceTemplate>,

    pub onstart_variants: Vec<String>,
}

impl Catalog {
    /// Load every YAML file under `templates_dir` into a single Catalog.
    /// Does not validate — call `validate()` for that.
    ///
    /// # Errors
    /// Any YAML parse error or missing required file.
    pub fn load_from(templates_dir: &Path) -> anyhow::Result<Self> {
        let seed = templates_dir.join("seed");

        let gpu_classes = seeds::gpu_classes::Catalog::load(&seed.join("gpu_classes.yml"))?;
        let models = seeds::models::Catalog::load(&seed.join("models.yml"))?;
        let format_adapters =
            seeds::format_adapters::Catalog::load(&seed.join("format_adapters.yml"))?;
        let pricing = seeds::pricing::Catalog::load(&seed.join("pricing.yml"))?;
        let scoring = seeds::scoring::Config::load(&seed.join("scoring.yml"))?;
        let marketplaces = seeds::marketplaces::Catalog::load(&seed.join("marketplaces.yml"))?;

        let training =
            load_yaml_dir::<training::TrainingTemplate>(&templates_dir.join("training"))?;
        let inference =
            load_yaml_dir::<inference::InferenceTemplate>(&templates_dir.join("inference"))?;

        let onstart_variants = list_onstart_variants(&templates_dir.join("onstart"))?;

        Ok(Self {
            gpu_classes,
            models,
            format_adapters,
            pricing,
            scoring,
            marketplaces,
            training,
            inference,
            onstart_variants,
        })
    }

    /// Validate the catalog. Returns the structured report; emptiness =
    /// success.
    #[must_use]
    pub fn validate(&self) -> validate::Report {
        validate::Report::compute(self)
    }

    /// Counts for human-readable summaries.
    pub fn stable_training_count(&self) -> usize {
        self.training
            .iter()
            .filter(|t| t.status == training::Status::Stable)
            .count()
    }
    pub fn experimental_training_count(&self) -> usize {
        self.training
            .iter()
            .filter(|t| t.status == training::Status::Experimental)
            .count()
    }
}

fn load_yaml_dir<T: serde::de::DeserializeOwned>(dir: &Path) -> anyhow::Result<Vec<T>> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(std::result::Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("yml"))
        .collect();
    entries.sort();
    for path in entries {
        let bytes = std::fs::read(&path)?;
        let parsed: T = serde_yaml::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("parse {}: {}", path.display(), e))?;
        out.push(parsed);
    }
    Ok(out)
}

fn list_onstart_variants(dir: &Path) -> anyhow::Result<Vec<String>> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if let Some(variant) = name.strip_suffix(".sh.tera") {
            out.push(variant.to_string());
        }
    }
    out.sort();
    Ok(out)
}
