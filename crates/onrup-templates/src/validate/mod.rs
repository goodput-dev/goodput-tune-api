//! Catalog-level validation. The contract `onrup templates check` runs.

use std::collections::BTreeMap;

use crate::Catalog;

mod cross_ref;
mod rationale;
mod vram_fit;

const MIN_RATIONALE_CHARS: usize = 50;

/// One validation finding.
#[derive(Debug, Clone)]
pub struct Issue {
    pub kind: IssueKind,
    pub source: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueKind {
    CrossReference,
    VramFit,
    Rationale,
}

/// Result of catalog validation.
#[derive(Debug, Default)]
pub struct Report {
    pub issues: Vec<Issue>,
    pub counts: BTreeMap<&'static str, usize>,
}

impl Report {
    pub fn compute(catalog: &Catalog) -> Self {
        let mut report = Self::default();
        report.counts.insert("seeds", 6);
        report.counts.insert("training", catalog.training.len());
        report
            .counts
            .insert("training_stable", catalog.stable_training_count());
        report.counts.insert(
            "training_experimental",
            catalog.experimental_training_count(),
        );
        report.counts.insert("inference", catalog.inference.len());
        report
            .counts
            .insert("onstart", catalog.onstart_variants.len());

        cross_ref::check(catalog, &mut report);
        vram_fit::check(catalog, &mut report);
        rationale::check(catalog, &mut report);

        report
    }

    /// Group issues by kind.
    pub fn group_by_kind(&self) -> BTreeMap<&'static str, Vec<&Issue>> {
        let mut out: BTreeMap<&'static str, Vec<&Issue>> = BTreeMap::new();
        for issue in &self.issues {
            let key = match issue.kind {
                IssueKind::CrossReference => "cross-reference",
                IssueKind::VramFit => "vram-fit",
                IssueKind::Rationale => "selection-rationale",
            };
            out.entry(key).or_default().push(issue);
        }
        out
    }

    pub fn is_ok(&self) -> bool {
        self.issues.is_empty()
    }
}

pub(super) fn min_rationale_chars() -> usize {
    MIN_RATIONALE_CHARS
}
