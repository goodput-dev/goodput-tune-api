//! CreditTransaction FSM. Append-only ledger entry. See `docs/state-machines.md` §7.

use serde::{Deserialize, Serialize};

use super::{invalid, TransitionError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum State {
    Pending,
    Posted,
    Voided,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Settle,
    Void,
}

pub fn transition(state: State, event: Event) -> Result<State, TransitionError> {
    use Event as E;
    use State as S;
    match (state, event) {
        (S::Pending, E::Settle) => Ok(S::Posted),
        (S::Pending, E::Void) => Ok(S::Voided),
        (S::Posted | S::Voided, _) => Err(invalid("terminal", "credit")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_can_settle() {
        assert_eq!(transition(State::Pending, Event::Settle), Ok(State::Posted));
    }

    #[test]
    fn pending_can_void() {
        assert_eq!(transition(State::Pending, Event::Void), Ok(State::Voided));
    }

    #[test]
    fn posted_is_terminal() {
        assert!(transition(State::Posted, Event::Void).is_err());
    }
}
