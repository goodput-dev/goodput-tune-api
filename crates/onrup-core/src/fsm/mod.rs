//! State machines for every long-lived entity in onrup.
//!
//! Convention used by every FSM in this module:
//!
//! - `State` enum — the FSM's named states.
//! - `Event` enum — the events that can fire transitions.
//! - `transition(state, event) -> Result<State, TransitionError>` — pure function.
//!   `Err(TransitionError::Invalid)` for any disallowed `(state, event)` pair.
//! - Tests assert the transition table from `docs/state-machines.md` exhaustively.
//!
//! Not implemented with a state-machine framework — plain enums + match are
//! easier to test and easier to mirror to XState on the client. See
//! `docs/state-machines.md` for the orchestrator-side considerations.

use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TransitionError {
    #[error("invalid transition: {state} on event {event}")]
    Invalid {
        state: &'static str,
        event: &'static str,
    },
}

pub fn invalid(state: &'static str, event: &'static str) -> TransitionError {
    TransitionError::Invalid { state, event }
}

pub mod billing_period;
pub mod credit_transaction;
pub mod dataset;
pub mod instance;
pub mod publication;
pub mod run;
pub mod serving_deployment;
pub mod serving_pod;
pub mod serving_request_queue;
