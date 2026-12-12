//! ServingRequestQueue FSM. In-memory, per-deployment, in the gateway.
//! See `docs/state-machines.md` §6.

use serde::{Deserialize, Serialize};

use super::{invalid, TransitionError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum State {
    Idle,
    Queued,
    Dispatched,
    Rejected,
    TimedOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Warm replica with free slot available.
    SlotFree,
    /// No warm replica.
    NoSlot,
    /// Queue depth would exceed `max_queue_depth`.
    DepthExceeded,
    /// Wait exceeded `max_wait_seconds`.
    WaitExceeded,
    /// Replica became available within wait window.
    ReplicaAvailable,
    /// Upstream returned.
    UpstreamReturned,
}

pub fn transition(state: State, event: Event) -> Result<State, TransitionError> {
    use Event as E;
    use State as S;
    match (state, event) {
        (S::Idle, E::SlotFree) => Ok(S::Dispatched),
        (S::Idle, E::NoSlot) => Ok(S::Queued),
        (S::Queued, E::ReplicaAvailable) => Ok(S::Dispatched),
        (S::Queued, E::DepthExceeded) => Ok(S::Rejected),
        (S::Queued, E::WaitExceeded) => Ok(S::TimedOut),
        (S::Dispatched, E::UpstreamReturned) => Err(invalid("Dispatched", "terminal")),

        (S::Rejected | S::TimedOut, _) => Err(invalid("ServingRequestQueue", "terminal")),
        _ => Err(invalid("ServingRequestQueue", "unknown")),
    }
}
