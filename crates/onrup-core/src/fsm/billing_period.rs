//! BillingPeriod FSM. See `docs/state-machines.md` §8.

use serde::{Deserialize, Serialize};

use super::{invalid, TransitionError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum State {
    Open,
    Reconciling,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    StartReconcile,
    DiffWithinTolerance,
    DiffExceedsTolerance,
}

pub fn transition(state: State, event: Event) -> Result<State, TransitionError> {
    use Event as E;
    use State as S;
    match (state, event) {
        (S::Open, E::StartReconcile) => Ok(S::Reconciling),
        (S::Reconciling, E::DiffWithinTolerance) => Ok(S::Closed),
        (S::Reconciling, E::DiffExceedsTolerance) => Ok(S::Open),
        (S::Closed, _) => Err(invalid("Closed", "terminal")),
        _ => Err(invalid("BillingPeriod", "unknown")),
    }
}
