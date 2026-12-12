//! Operation progress: append-only events and the projection over them.
//!
//! `docs/architecture.md`: "Every long operation emits append-only progress
//! events. SSE resumes with `Last-Event-ID`, polling can replay from an event
//! cursor... UI percentages are projections of durable units, never the source
//! of truth."
//!
//! That last clause is the design constraint. A percentage is derived at read
//! time from `completed_units / total_units`; nothing stores a percentage, so
//! there is no field that can disagree with the events behind it.
//!
//! Events carry a monotonic `seq` starting at 1 rather than a timestamp or a
//! random id. A cursor is then just an integer the client already has, replay is
//! "everything after N", and SSE's `Last-Event-ID` maps onto it directly.

use serde::{Deserialize, Serialize};

/// Lifecycle state of an operation. Deliberately smaller than any individual
/// FSM: a caller watching progress wants "is it still going, did it work", not
/// the twelve-state Run machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationState {
    Queued,
    Running,
    Paused,
    Succeeded,
    Failed,
    Cancelled,
}

impl OperationState {
    /// Whether no further events will arrive. Streams close on this, and
    /// pollers can stop.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

/// What kind of work an operation tracks. Part of the object-storage path, so
/// the serialized form is a stable wire value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OperationKind {
    DataAsset,
    Run,
    Evaluation,
    Publication,
}

impl OperationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DataAsset => "data-assets",
            Self::Run => "runs",
            Self::Evaluation => "evaluations",
            Self::Publication => "publications",
        }
    }
}

/// One append-only progress event.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OperationEvent {
    /// Monotonic within an operation, starting at 1.
    pub seq: u64,
    pub state: OperationState,
    /// Human-facing stage label, e.g. "Provisioning".
    pub stage: String,
    /// Durable units completed. Steps, rows, cases — whatever the operation
    /// counts. Never a percentage.
    #[serde(default)]
    pub completed_units: u64,
    /// Total units, when known. Absent early in an operation that has not yet
    /// measured its work, which is why a percentage cannot always be computed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_units: Option<u64>,
    /// Opaque checkpoint reference a resume can restart from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<String>,
    /// Free-text detail. Failure reason on a failed event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// RFC3339.
    pub at: String,
}

/// Projection over an operation's events. Rebuilt by replaying, never stored:
/// a stored projection is a second source of truth that drifts.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OperationSnapshot {
    pub operation_id: String,
    pub kind: String,
    pub state: OperationState,
    pub stage: String,
    pub completed_units: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_units: Option<u64>,
    /// Cursor to resume from. `0` means nothing has happened yet.
    pub last_event_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Whether a resume could pick this up. Requires a checkpoint and a
    /// non-terminal state — a succeeded operation has nothing to resume, and a
    /// failed one without a checkpoint has nowhere to resume from.
    pub resumable: bool,
    /// Derived at read time from completed/total. `None` when total is unknown,
    /// rather than inventing a number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
}

/// Fold events into the current projection.
///
/// Events must be in ascending `seq`. Returns `None` for an empty stream, which
/// the caller renders as "unknown operation" — an operation with no events is
/// indistinguishable from one that never existed.
pub fn project(
    operation_id: &str,
    kind: &str,
    events: &[OperationEvent],
) -> Option<OperationSnapshot> {
    let last = events.last()?;

    // Carry forward the most recent non-empty value for fields a later event
    // may omit: a "Training" event that reports only step counts should not
    // erase the checkpoint an earlier event recorded.
    let checkpoint = events.iter().rev().find_map(|e| e.checkpoint.clone());
    let total_units = events.iter().rev().find_map(|e| e.total_units);
    let completed_units = events
        .iter()
        .rev()
        .map(|e| e.completed_units)
        .max()
        .unwrap_or(0);

    let percent = total_units.and_then(|total| {
        (total > 0).then(|| {
            let pct = (completed_units.min(total) * 100) / total;
            u8::try_from(pct).unwrap_or(100)
        })
    });

    Some(OperationSnapshot {
        operation_id: operation_id.to_string(),
        kind: kind.to_string(),
        state: last.state,
        stage: last.stage.clone(),
        completed_units,
        total_units,
        last_event_id: last.seq,
        checkpoint: checkpoint.clone(),
        message: last.message.clone(),
        resumable: checkpoint.is_some() && !last.state.is_terminal(),
        percent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: u64, state: OperationState, label: &str) -> OperationEvent {
        OperationEvent {
            seq,
            state,
            stage: label.into(),
            completed_units: 0,
            total_units: None,
            checkpoint: None,
            message: None,
            at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn empty_stream_has_no_projection() {
        assert!(project("op", "runs", &[]).is_none());
    }

    #[test]
    fn latest_event_sets_state_and_cursor() {
        let events = vec![
            event(1, OperationState::Queued, "Queued"),
            event(2, OperationState::Running, "Training"),
        ];
        let s = project("op", "runs", &events).unwrap();
        assert_eq!(s.state, OperationState::Running);
        assert_eq!(s.stage, "Training");
        assert_eq!(s.last_event_id, 2);
    }

    #[test]
    fn percent_is_derived_not_stored() {
        let mut e = event(1, OperationState::Running, "Training");
        e.completed_units = 250;
        e.total_units = Some(1000);
        let s = project("op", "runs", &[e]).unwrap();
        assert_eq!(s.percent, Some(25));
    }

    #[test]
    fn unknown_total_yields_no_percent_rather_than_a_guess() {
        let mut e = event(1, OperationState::Running, "Training");
        e.completed_units = 250;
        let s = project("op", "runs", &[e]).unwrap();
        assert_eq!(s.percent, None);
    }

    #[test]
    fn percent_never_exceeds_100_when_units_overshoot() {
        // A trainer that reports more steps than it predicted must not produce
        // a 130% progress bar.
        let mut e = event(1, OperationState::Running, "Training");
        e.completed_units = 1300;
        e.total_units = Some(1000);
        let s = project("op", "runs", &[e]).unwrap();
        assert_eq!(s.percent, Some(100));
    }

    #[test]
    fn checkpoint_and_total_carry_forward_across_later_events() {
        let mut first = event(1, OperationState::Running, "Training");
        first.checkpoint = Some("step-500".into());
        first.total_units = Some(1000);
        let mut second = event(2, OperationState::Running, "Training");
        second.completed_units = 600;
        let s = project("op", "runs", &[first, second]).unwrap();
        assert_eq!(s.checkpoint.as_deref(), Some("step-500"));
        assert_eq!(s.total_units, Some(1000));
        assert_eq!(s.completed_units, 600);
    }

    #[test]
    fn progress_never_goes_backwards() {
        // A late-arriving or retried event reporting fewer units must not make
        // a progress bar jump backwards.
        let mut a = event(1, OperationState::Running, "Training");
        a.completed_units = 900;
        let mut b = event(2, OperationState::Running, "Training");
        b.completed_units = 100;
        let s = project("op", "runs", &[a, b]).unwrap();
        assert_eq!(s.completed_units, 900);
    }

    #[test]
    fn terminal_states_are_not_resumable_even_with_a_checkpoint() {
        let mut e = event(1, OperationState::Succeeded, "Done");
        e.checkpoint = Some("step-1000".into());
        assert!(!project("op", "runs", &[e]).unwrap().resumable);

        let mut f = event(1, OperationState::Failed, "Training");
        f.checkpoint = Some("step-500".into());
        assert!(!project("op", "runs", &[f]).unwrap().resumable);
    }

    #[test]
    fn running_with_a_checkpoint_is_resumable() {
        let mut e = event(1, OperationState::Paused, "Training");
        e.checkpoint = Some("step-500".into());
        assert!(project("op", "runs", &[e]).unwrap().resumable);
    }

    #[test]
    fn terminal_classification() {
        assert!(OperationState::Succeeded.is_terminal());
        assert!(OperationState::Failed.is_terminal());
        assert!(OperationState::Cancelled.is_terminal());
        assert!(!OperationState::Running.is_terminal());
        assert!(!OperationState::Queued.is_terminal());
        assert!(!OperationState::Paused.is_terminal());
    }
}
