//! User-owned data assets and durable operation progress.

use serde::{Deserialize, Serialize};

/// What a user uploaded. Generated derivatives always retain a reference to
/// their source asset and never overwrite it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DataAssetKind {
    TrainingFull,
    TrainingSeed,
    EvaluationFull,
    EvaluationSeed,
}

impl DataAssetKind {
    /// Seed assets may be expanded by an explicitly requested automation job.
    #[must_use]
    pub const fn supports_generation(self) -> bool {
        matches!(self, Self::TrainingSeed | Self::EvaluationSeed)
    }

    /// Full assets can be used directly after deterministic validation.
    #[must_use]
    pub const fn is_complete_input(self) -> bool {
        matches!(self, Self::TrainingFull | Self::EvaluationFull)
    }
}

// `OperationState`, `ProgressSnapshot`, and its `percent()` helper used to live
// here as well. They were an earlier sketch with a string cursor, had no
// callers, and duplicated the types in `operations.rs` — two `OperationState`
// enums in one crate is a trap, not a convenience. The live definitions are in
// `onrup_core::operations`.
