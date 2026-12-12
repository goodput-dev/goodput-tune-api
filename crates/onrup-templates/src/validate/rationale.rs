//! `selection_rationale` length validation. ≥ 50 chars per stack-selection.md.

use super::{min_rationale_chars, Issue, IssueKind, Report};
use crate::Catalog;

pub fn check(catalog: &Catalog, report: &mut Report) {
    let min = min_rationale_chars();
    for t in &catalog.training {
        let len = t.selection_rationale.trim().len();
        if len < min {
            report.issues.push(Issue {
                kind: IssueKind::Rationale,
                source: format!("training/{}", t.id),
                message: format!("selection_rationale is {len} chars; minimum is {min}"),
            });
        }
    }
    // Inference templates have selection_rationale optional at v0.1 schema-level
    // (the field is `default = ""`), but we still warn if it's absent for stable
    // ones. Pure inference templates ship with rationales filled in (see catalog.md).
    for t in &catalog.inference {
        let len = t.selection_rationale.trim().len();
        if matches!(t.status, crate::inference::Status::Stable) && len < min {
            report.issues.push(Issue {
                kind: IssueKind::Rationale,
                source: format!("inference/{}", t.id),
                message: format!(
                    "selection_rationale is {len} chars; stable templates require ≥ {min}"
                ),
            });
        }
    }
}
