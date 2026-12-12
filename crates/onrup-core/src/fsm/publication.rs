//! Publication FSM (HF Hub). See `docs/state-machines.md` §9.

use serde::{Deserialize, Serialize};

use super::{invalid, TransitionError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum State {
    Pending,
    Validating,
    Uploading,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Claim,
    PreflightOk,
    PreflightFailed,
    UploadOk,
    UploadFailed,
    Cancel,
}

pub fn transition(state: State, event: Event) -> Result<State, TransitionError> {
    use Event as E;
    use State as S;
    match (state, event) {
        (S::Pending, E::Claim) => Ok(S::Validating),
        (S::Validating, E::PreflightOk) => Ok(S::Uploading),
        (S::Validating, E::PreflightFailed) => Ok(S::Failed),
        (S::Uploading, E::UploadOk) => Ok(S::Succeeded),
        (S::Uploading, E::UploadFailed) => Ok(S::Failed),

        (S::Pending | S::Validating | S::Uploading, E::Cancel) => Ok(S::Cancelled),
        (S::Succeeded | S::Failed | S::Cancelled, _) => Err(invalid("terminal", "publication")),
        _ => Err(invalid("Publication", "unknown")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path() {
        let mut s = State::Pending;
        for e in [Event::Claim, Event::PreflightOk, Event::UploadOk] {
            s = transition(s, e).unwrap();
        }
        assert_eq!(s, State::Succeeded);
    }

    #[test]
    fn cancel_from_any_active() {
        for s in [State::Pending, State::Validating, State::Uploading] {
            assert_eq!(transition(s, Event::Cancel), Ok(State::Cancelled));
        }
    }
}
