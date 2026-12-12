//! VRAM-fit validation: every training template's chosen GPU class must
//! provide enough VRAM for the model's adapter mode.

use super::{Issue, IssueKind, Report};
use crate::{training::Adapter, Catalog};

pub fn check(catalog: &Catalog, report: &mut Report) {
    for t in &catalog.training {
        // Already reported by cross_ref if missing.
        let Some(gpu) = catalog.gpu_classes.get(&t.gpu_class) else {
            continue;
        };
        // Use the first applies_to_models entry as the representative model.
        let Some(model_id) = t.applies_to_models.first() else {
            continue;
        };
        let Some(model) = catalog.models.get(model_id) else {
            continue;
        };

        let required = match t.adapter {
            Adapter::Lora => model.min_vram_gb,
            Adapter::Qlora => model.min_vram_qlora_gb,
            // Full SFT VRAM is roughly 8× the LoRA fp16 figure; we don't store
            // it in models.yml at v0.1 because there are only 3 full-SFT
            // templates (smollm2-1.7b, qwen3-1.7b, llama-3.2-3b), all
            // intentionally on a sized-up gpu_class. Skip the strict check for
            // adapter=full and rely on author judgement + selection_rationale.
            Adapter::Full => continue,
        };

        if required > gpu.vram_gb {
            let template_id = &t.id;
            let model_id = &model.id;
            let adapter = t.adapter;
            let gpu_id = &gpu.id;
            let gpu_vram = gpu.vram_gb;
            report.issues.push(Issue {
                kind: IssueKind::VramFit,
                source: format!("training/{template_id}"),
                message: format!(
                    "model `{model_id}` requires ~{required} GB ({adapter:?}) but `{gpu_id}` has {gpu_vram} GB",
                ),
            });
        }
    }
}
