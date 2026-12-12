//! ServingDeployment FSM. Parameterised by `min_replicas`. See `docs/state-machines.md` §4.

use serde::{Deserialize, Serialize};

use super::{invalid, TransitionError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum State {
    Pending,
    Warming,
    Live,
    ScalingDown,
    Cold,
    Retiring,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// `POST /v1/deployments` accepted.
    AcceptedCreate,
    /// First replica reports healthy.
    ReplicaReady,
    /// Idle for `cooldown_seconds` (scale-to-zero only).
    Idle,
    /// Last replica drained (scale-to-zero only).
    LastReplicaGone,
    /// Request arrives and there's no live replica.
    RequestArrived,
    /// `DELETE /v1/deployments/{id}`.
    Retire,
    /// Last in-flight request done; pod can detach.
    Drained,
    /// Unrecoverable error budget exhausted.
    FailureBudgetExhausted,
}

pub fn transition(state: State, event: Event) -> Result<State, TransitionError> {
    use Event as E;
    use State as S;
    match (state, event) {
        (S::Pending, E::AcceptedCreate) => Ok(S::Warming),
        (S::Pending, E::RequestArrived) => Ok(S::Warming),
        (S::Warming, E::ReplicaReady) => Ok(S::Live),

        (S::Live, E::Idle) => Ok(S::ScalingDown),
        (S::ScalingDown, E::LastReplicaGone) => Ok(S::Cold),

        (S::Cold, E::RequestArrived) => Ok(S::Warming),

        (S::Live | S::Cold | S::Warming | S::ScalingDown, E::Retire) => Ok(S::Retiring),
        (S::Retiring, E::Drained) => Err(invalid("Retiring", "terminal")), // terminal at Retiring per docs

        (
            S::Pending | S::Warming | S::Live | S::ScalingDown | S::Cold,
            E::FailureBudgetExhausted,
        ) => Ok(S::Failed),

        (S::Failed, _) => Err(invalid("Failed", "terminal")),
        _ => Err(invalid("ServingDeployment", "unknown")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_warm_path() {
        let mut s = State::Pending;
        for e in [Event::AcceptedCreate, Event::ReplicaReady] {
            s = transition(s, e).unwrap();
        }
        assert_eq!(s, State::Live);
    }

    #[test]
    fn scale_to_zero_path() {
        let mut s = State::Pending;
        for e in [
            Event::AcceptedCreate,
            Event::ReplicaReady,
            Event::Idle,
            Event::LastReplicaGone,
            Event::RequestArrived,
            Event::ReplicaReady,
        ] {
            s = transition(s, e).unwrap();
        }
        assert_eq!(s, State::Live);
    }

    #[test]
    fn retire_from_any_active() {
        for s in [State::Live, State::Cold, State::Warming, State::ScalingDown] {
            assert_eq!(transition(s, Event::Retire), Ok(State::Retiring));
        }
    }
}
