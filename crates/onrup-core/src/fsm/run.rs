//! Run FSM. See `docs/state-machines.md` §1.

use serde::{Deserialize, Serialize};

use super::{invalid, TransitionError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum State {
    Draft,
    Validating,
    Queued,
    Matching,
    Provisioning,
    /// GRPO-only sub-state between Provisioning and Training.
    RewardModelLoading,
    Training,
    Checkpointing,
    Uploading,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// `POST /v1/runs/{id}/submit`.
    Submit,
    /// Dataset matches template's input_format.
    ValidatedReady,
    /// Dataset rejected by judge or schema.
    ValidatedFailed,
    /// Orchestrator pulled from queue.
    Pulled,
    /// Scored offer accepted.
    OfferAccepted,
    /// Provisioning failed but retry budget remains.
    ProvisioningRetry,
    /// All retries exhausted.
    ProvisioningExhausted,
    /// Reached the GRPO sub-state.
    GrpoLoadStart,
    /// Reward model loaded.
    GrpoLoadDone,
    /// First agent heartbeat received.
    HeartbeatLive,
    /// Step % checkpoint_every == 0.
    CheckpointTick,
    /// Trainer exited 0.
    TrainerSucceeded,
    /// Trainer non-recoverable error.
    TrainerFailed,
    /// Heartbeat timeout / janitor mark.
    InstanceLost,
    /// Final weights verified in S3.
    UploadSucceeded,
    /// Upload retries exhausted.
    UploadFailed,
    /// `POST /v1/runs/{id}/cancel`.
    Cancel,
}

#[allow(clippy::too_many_lines)]
pub fn transition(state: State, event: Event) -> Result<State, TransitionError> {
    use Event as E;
    use State as S;
    match (state, event) {
        (S::Draft, E::Submit) => Ok(S::Validating),
        (S::Draft, E::Cancel) => Ok(S::Cancelled),

        (S::Validating, E::ValidatedReady) => Ok(S::Queued),
        (S::Validating, E::ValidatedFailed) => Ok(S::Failed),
        (S::Validating, E::Cancel) => Ok(S::Cancelled),

        (S::Queued, E::Pulled) => Ok(S::Matching),
        (S::Queued, E::Cancel) => Ok(S::Cancelled),

        (S::Matching, E::OfferAccepted) => Ok(S::Provisioning),
        (S::Matching, E::ProvisioningExhausted) => Ok(S::Failed),
        (S::Matching, E::Cancel) => Ok(S::Cancelled),

        (S::Provisioning, E::HeartbeatLive) => Ok(S::Training),
        (S::Provisioning, E::GrpoLoadStart) => Ok(S::RewardModelLoading),
        (S::Provisioning, E::ProvisioningRetry) => Ok(S::Matching),
        (S::Provisioning, E::ProvisioningExhausted) => Ok(S::Failed),
        (S::Provisioning, E::Cancel) => Ok(S::Cancelled),

        (S::RewardModelLoading, E::GrpoLoadDone) => Ok(S::Training),
        (S::RewardModelLoading, E::TrainerFailed) => Ok(S::Failed),
        (S::RewardModelLoading, E::Cancel) => Ok(S::Cancelled),

        (S::Training, E::CheckpointTick) => Ok(S::Checkpointing),
        (S::Training, E::TrainerSucceeded) => Ok(S::Uploading),
        (S::Training, E::TrainerFailed) => Ok(S::Failed),
        (S::Training, E::InstanceLost) => Ok(S::Matching),
        (S::Training, E::Cancel) => Ok(S::Cancelled),

        (S::Checkpointing, E::CheckpointTick) => Ok(S::Training), // checkpoint flushed, resume
        (S::Checkpointing, E::TrainerSucceeded) => Ok(S::Uploading),
        (S::Checkpointing, E::TrainerFailed) => Ok(S::Failed),
        (S::Checkpointing, E::InstanceLost) => Ok(S::Matching),
        (S::Checkpointing, E::Cancel) => Ok(S::Cancelled),

        (S::Uploading, E::UploadSucceeded) => Ok(S::Succeeded),
        (S::Uploading, E::UploadFailed) => Ok(S::Failed),
        (S::Uploading, E::Cancel) => Ok(S::Cancelled),

        // Terminal states.
        (S::Succeeded | S::Failed | S::Cancelled, _) => Err(invalid("terminal", "any")),
        _ => Err(invalid("Run", "unknown")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path_sft() {
        let mut s = State::Draft;
        for e in [
            Event::Submit,
            Event::ValidatedReady,
            Event::Pulled,
            Event::OfferAccepted,
            Event::HeartbeatLive,
            Event::TrainerSucceeded,
            Event::UploadSucceeded,
        ] {
            s = transition(s, e).expect("happy path");
        }
        assert_eq!(s, State::Succeeded);
    }

    #[test]
    fn happy_path_grpo() {
        let mut s = State::Draft;
        for e in [
            Event::Submit,
            Event::ValidatedReady,
            Event::Pulled,
            Event::OfferAccepted,
            Event::GrpoLoadStart,
            Event::GrpoLoadDone,
            Event::TrainerSucceeded,
            Event::UploadSucceeded,
        ] {
            s = transition(s, e).expect("grpo happy path");
        }
        assert_eq!(s, State::Succeeded);
    }

    #[test]
    fn cancel_from_any_active_state() {
        for s in [
            State::Draft,
            State::Validating,
            State::Queued,
            State::Matching,
            State::Provisioning,
            State::RewardModelLoading,
            State::Training,
            State::Checkpointing,
            State::Uploading,
        ] {
            assert_eq!(transition(s, Event::Cancel), Ok(State::Cancelled));
        }
    }

    #[test]
    fn lost_during_training_returns_to_matching() {
        assert_eq!(
            transition(State::Training, Event::InstanceLost),
            Ok(State::Matching)
        );
    }

    #[test]
    fn terminal_states_reject_events() {
        for s in [State::Succeeded, State::Failed, State::Cancelled] {
            assert!(transition(s, Event::Submit).is_err());
        }
    }
}
