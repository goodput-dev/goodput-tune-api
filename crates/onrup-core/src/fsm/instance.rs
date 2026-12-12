//! Instance FSM (per-marketplace). See `docs/state-machines.md` §3.

use serde::{Deserialize, Serialize};

use super::{invalid, TransitionError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum State {
    Requested,
    Bid,
    Live,
    Draining,
    Destroyed,
    Lost,
    Orphaned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    OfferMatched,
    HeartbeatLive,
    BidExpired,
    ParentTerminal,
    AgentExitClean,
    HeartbeatLost,
    JanitorFoundOrphan,
    DestroyConfirmed,
    TtlExpired,
}

pub fn transition(state: State, event: Event) -> Result<State, TransitionError> {
    use Event as E;
    use State as S;
    match (state, event) {
        (S::Requested, E::OfferMatched) => Ok(S::Bid),
        (S::Bid, E::HeartbeatLive) => Ok(S::Live),
        (S::Bid, E::BidExpired) => Ok(S::Lost),

        (S::Live, E::ParentTerminal) => Ok(S::Draining),
        (S::Draining, E::AgentExitClean) => Ok(S::Destroyed),

        (S::Live, E::HeartbeatLost) => Ok(S::Lost),
        (S::Live, E::JanitorFoundOrphan) => Ok(S::Orphaned),

        (S::Lost, E::DestroyConfirmed) => Ok(S::Destroyed),
        (S::Orphaned, E::DestroyConfirmed) => Ok(S::Destroyed),

        // TTL backstop applies from any non-terminal state.
        (S::Requested | S::Bid | S::Live | S::Draining | S::Lost | S::Orphaned, E::TtlExpired) => {
            Ok(S::Destroyed)
        }

        (S::Destroyed, _) => Err(invalid("Destroyed", "terminal")),
        _ => Err(invalid("Instance", "unknown")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path() {
        let mut s = State::Requested;
        for e in [
            Event::OfferMatched,
            Event::HeartbeatLive,
            Event::ParentTerminal,
            Event::AgentExitClean,
        ] {
            s = transition(s, e).unwrap();
        }
        assert_eq!(s, State::Destroyed);
    }

    #[test]
    fn orphaned_instance_destroyed_by_janitor() {
        let s = transition(State::Live, Event::JanitorFoundOrphan).unwrap();
        assert_eq!(s, State::Orphaned);
        let s = transition(s, Event::DestroyConfirmed).unwrap();
        assert_eq!(s, State::Destroyed);
    }

    #[test]
    fn ttl_kills_from_anywhere_active() {
        for s in [
            State::Requested,
            State::Bid,
            State::Live,
            State::Draining,
            State::Lost,
            State::Orphaned,
        ] {
            assert_eq!(transition(s, Event::TtlExpired), Ok(State::Destroyed));
        }
    }
}
