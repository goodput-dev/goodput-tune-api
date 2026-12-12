//! Dataset FSM. One per (dataset, target-format) pair. See `docs/state-machines.md` §2.

use serde::{Deserialize, Serialize};

use super::{invalid, TransitionError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum State {
    Uploading,
    Validating,
    ValidationFailed,
    Ready,
    Augmenting,
    Formatted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    UploadComplete,
    JudgePassed,
    JudgeFailed,
    AugmentationStart,
    AugmentationDone,
    FormatAdapterDone,
    ReplaceWithNewUpload,
}

pub fn transition(state: State, event: Event) -> Result<State, TransitionError> {
    use Event as E;
    use State as S;
    match (state, event) {
        (S::Uploading, E::UploadComplete) => Ok(S::Validating),
        (S::Validating, E::JudgePassed) => Ok(S::Ready),
        (S::Validating, E::JudgeFailed) => Ok(S::ValidationFailed),

        (S::Ready, E::AugmentationStart) => Ok(S::Augmenting),
        (S::Augmenting, E::AugmentationDone) => Ok(S::Ready),
        (S::Ready, E::FormatAdapterDone) => Ok(S::Formatted),

        (S::ValidationFailed, E::ReplaceWithNewUpload) => Ok(S::Uploading),

        // Formatted is terminal for this (dataset, format) pair.
        (S::Formatted, _) => Err(invalid("Formatted", "terminal")),
        _ => Err(invalid("Dataset", "unknown")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path_no_augmentation() {
        let mut s = State::Uploading;
        for e in [
            Event::UploadComplete,
            Event::JudgePassed,
            Event::FormatAdapterDone,
        ] {
            s = transition(s, e).unwrap();
        }
        assert_eq!(s, State::Formatted);
    }

    #[test]
    fn happy_path_with_augmentation() {
        let mut s = State::Uploading;
        for e in [
            Event::UploadComplete,
            Event::JudgePassed,
            Event::AugmentationStart,
            Event::AugmentationDone,
            Event::FormatAdapterDone,
        ] {
            s = transition(s, e).unwrap();
        }
        assert_eq!(s, State::Formatted);
    }

    #[test]
    fn rejected_dataset_can_be_replaced() {
        let s = transition(State::ValidationFailed, Event::ReplaceWithNewUpload);
        assert_eq!(s, Ok(State::Uploading));
    }
}
