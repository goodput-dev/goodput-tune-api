//! ServingPod FSM. Per-tenant. See `docs/state-machines.md` §5.

use serde::{Deserialize, Serialize};

use super::{invalid, TransitionError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum State {
    Pending,
    Warming,
    Live,
    Draining,
    Destroyed,
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    OfferMatched,
    ReplicaHealthy,
    DeploymentAttached,
    DeploymentDetached,
    LastDeploymentGone,
    IdleCooldown,
    AgentExitClean,
    HeartbeatLost,
    DestroyConfirmed,
}

pub fn transition(state: State, event: Event) -> Result<State, TransitionError> {
    use Event as E;
    use State as S;
    match (state, event) {
        (S::Pending, E::OfferMatched) => Ok(S::Warming),
        (S::Warming, E::ReplicaHealthy) => Ok(S::Live),

        // Attach/detach are intra-Live churn — state stays Live.
        (S::Live, E::DeploymentAttached) => Ok(S::Live),
        (S::Live, E::DeploymentDetached) => Ok(S::Live),

        // Pod retires when last attached deployment leaves OR after idle cooldown.
        (S::Live, E::LastDeploymentGone) => Ok(S::Draining),
        (S::Live, E::IdleCooldown) => Ok(S::Draining),

        (S::Draining, E::AgentExitClean) => Ok(S::Destroyed),
        (S::Live, E::HeartbeatLost) => Ok(S::Lost),
        (S::Lost, E::DestroyConfirmed) => Ok(S::Destroyed),

        (S::Destroyed, _) => Err(invalid("Destroyed", "terminal")),
        _ => Err(invalid("ServingPod", "unknown")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path() {
        let mut s = State::Pending;
        for e in [
            Event::OfferMatched,
            Event::ReplicaHealthy,
            Event::DeploymentAttached,
            Event::DeploymentDetached,
            Event::LastDeploymentGone,
            Event::AgentExitClean,
        ] {
            s = transition(s, e).unwrap();
        }
        assert_eq!(s, State::Destroyed);
    }
}
