//! Cross-reference validation: every applies_to_models, gpu_class, onstart_variant,
//! input_format mentioned in a template must resolve in the seed catalogs.

use super::{Issue, IssueKind, Report};
use crate::Catalog;

pub fn check(catalog: &Catalog, report: &mut Report) {
    let model_ids: std::collections::HashSet<&str> = catalog
        .models
        .models
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    let gpu_class_ids: std::collections::HashSet<&str> = catalog
        .gpu_classes
        .classes
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    let onstart_set: std::collections::HashSet<&str> = catalog
        .onstart_variants
        .iter()
        .map(String::as_str)
        .collect();
    let target_formats: std::collections::HashSet<String> = catalog
        .format_adapters
        .target_formats()
        .into_iter()
        .collect();
    let marketplace_ids: std::collections::HashSet<&str> = catalog
        .marketplaces
        .marketplaces
        .iter()
        .map(|m| m.id.as_str())
        .collect();

    // Pricing rows must reference real GPU classes.
    for row in &catalog.pricing.rows {
        if !gpu_class_ids.contains(row.gpu_class.as_str()) {
            report.issues.push(Issue {
                kind: IssueKind::CrossReference,
                source: format!("pricing[{}]", row.gpu_class),
                message: format!(
                    "pricing.yml references gpu_class `{}` which is not in gpu_classes.yml",
                    row.gpu_class
                ),
            });
        }
    }

    // Models reference real GPU classes.
    for m in &catalog.models.models {
        for c in &m.recommended_gpu_classes {
            if !gpu_class_ids.contains(c.as_str()) {
                report.issues.push(Issue {
                    kind: IssueKind::CrossReference,
                    source: format!("models[{}]", m.id),
                    message: format!(
                        "models.yml model `{}` references gpu_class `{}` which is not in gpu_classes.yml",
                        m.id, c
                    ),
                });
            }
        }
    }

    // Training templates: applies_to_models, gpu_class, onstart_variant, input_format.
    for t in &catalog.training {
        for m in &t.applies_to_models {
            if !model_ids.contains(m.as_str()) {
                report.issues.push(Issue {
                    kind: IssueKind::CrossReference,
                    source: format!("training/{}", t.id),
                    message: format!("applies_to_models `{m}` not in models.yml"),
                });
            }
        }
        if !gpu_class_ids.contains(t.gpu_class.as_str()) {
            report.issues.push(Issue {
                kind: IssueKind::CrossReference,
                source: format!("training/{}", t.id),
                message: format!("gpu_class `{}` not in gpu_classes.yml", t.gpu_class),
            });
        }
        if !onstart_set.contains(t.onstart_variant.as_str()) {
            report.issues.push(Issue {
                kind: IssueKind::CrossReference,
                source: format!("training/{}", t.id),
                message: format!(
                    "onstart_variant `{}` has no matching templates/onstart/{}.sh.tera",
                    t.onstart_variant, t.onstart_variant
                ),
            });
        }
        if !target_formats.contains(&t.input_format) {
            report.issues.push(Issue {
                kind: IssueKind::CrossReference,
                source: format!("training/{}", t.id),
                message: format!(
                    "input_format `{}` is not produced by any format_adapter",
                    t.input_format
                ),
            });
        }
    }

    // Inference templates: applies_to_models, gpu_class.
    for t in &catalog.inference {
        for m in &t.applies_to_models {
            if !model_ids.contains(m.as_str()) {
                report.issues.push(Issue {
                    kind: IssueKind::CrossReference,
                    source: format!("inference/{}", t.id),
                    message: format!("applies_to_models `{m}` not in models.yml"),
                });
            }
        }
        if !gpu_class_ids.contains(t.gpu_class.as_str()) {
            report.issues.push(Issue {
                kind: IssueKind::CrossReference,
                source: format!("inference/{}", t.id),
                message: format!("gpu_class `{}` not in gpu_classes.yml", t.gpu_class),
            });
        }
    }

    // Marketplaces: typical_supply_floor keys must be real GPU classes.
    for mp in &catalog.marketplaces.marketplaces {
        for k in mp.typical_supply_floor.keys() {
            if !gpu_class_ids.contains(k.as_str()) {
                let mp_id = &mp.id;
                report.issues.push(Issue {
                    kind: IssueKind::CrossReference,
                    source: format!("marketplaces[{mp_id}]"),
                    message: format!("typical_supply_floor key `{k}` is not a known gpu_class"),
                });
            }
        }
    }

    // Sanity touch — keep the marketplace ids referenced from other places (none yet at v0.1
    // beyond instances/blacklist which live in DB rows, not YAML). Intentional no-op so the
    // variable doesn't go unused once we add references.
    let _ = marketplace_ids;
}
