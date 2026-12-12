//! Run progress events emitted from the GPU box.
//!
//! The agent is the only thing that knows what the trainer is actually doing.
//! Without this, a run's progress log jumps from "provisioning" straight to a
//! terminal state, with the entire training window — the part that takes hours
//! and costs money — silent.
//!
//! The agent already writes logs, metrics, and checkpoints straight to object
//! storage, so appending events there too keeps one trust boundary rather than
//! adding a control-plane callback. It holds only its own tenant's credentials
//! and its events are written under its own tenant prefix.
//!
//! Best-effort throughout: a trainer that is running fine must not be reported
//! as failed because a progress write did not land, and the agent must never
//! abandon a run because it could not narrate it.

use onrup_core::ids::{RunId, TenantId};
use onrup_core::operations::{OperationEvent, OperationState};
use onrup_storage::{events, Client};
use time::OffsetDateTime;

/// One progress emission. A struct rather than a long argument list — the
/// call sites differ mostly in which optional fields they set.
pub struct Report<'a> {
    pub state: OperationState,
    pub label: &'a str,
    pub message: Option<String>,
    pub completed_units: u64,
    pub total_units: Option<u64>,
    pub checkpoint: Option<String>,
}

impl<'a> Report<'a> {
    pub fn new(state: OperationState, label: &'a str) -> Self {
        Self {
            state,
            label,
            message: None,
            completed_units: 0,
            total_units: None,
            checkpoint: None,
        }
    }

    #[must_use]
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    #[must_use]
    pub fn units(mut self, completed: u64, total: Option<u64>) -> Self {
        self.completed_units = completed;
        self.total_units = total;
        self
    }
}

/// Emit one run progress event.
///
/// Does nothing for a non-run agent (serving pods have no run to report on).
pub async fn emit(s3: &Client, tenant_id: TenantId, run_id: Option<RunId>, report: Report<'_>) {
    let Some(run_id) = run_id else {
        return;
    };

    let event = OperationEvent {
        seq: 0, // assigned by the store
        state: report.state,
        stage: report.label.to_string(),
        completed_units: report.completed_units,
        // Parsed from the trainer's own output rather than computed. The real
        // total depends on how the trainer resolved dataset size, batching, and
        // gradient accumulation; a guess would produce a percentage that jumps
        // when the truth arrives.
        total_units: report.total_units,
        checkpoint: report.checkpoint,
        message: report.message,
        at: OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
    };

    if let Err(e) = events::append(s3, &tenant_id, "runs", &run_id.to_string(), event).await {
        tracing::warn!(%run_id, error = %e, "could not append agent progress event");
    }
}

/// How often training progress is reported as an operation event.
///
/// Deliberately far slower than the 30-second heartbeat. Each event is an
/// object, and `onrup_storage::capacity` makes physical object count a
/// first-class cost — a 30-second cadence would produce ~1,200 objects for a
/// ten-hour run, for a narrative nobody reads at that resolution. Fine-grained
/// step data already goes to the metrics shards, which are packed and rolled
/// up. Five minutes gives a watcher a moving number at ~120 objects per run.
pub const PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_mins(5);

/// Emit training progress on a timer until cancelled.
///
/// Only emits when the step count has actually advanced: a stalled trainer
/// should not produce a stream of identical events implying activity, and a
/// watcher seeing no new events is a real signal.
pub fn spawn_progress_loop(
    s3: Client,
    tenant_id: TenantId,
    run_id: Option<RunId>,
    snapshot: crate::heartbeat::SharedSnapshot,
    cancel: std::sync::Arc<tokio::sync::Notify>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if run_id.is_none() {
            return;
        }
        let mut ticker = tokio::time::interval(PROGRESS_INTERVAL);
        ticker.tick().await; // the first tick fires immediately; skip it
        let mut last_reported_step: i64 = -1;

        loop {
            tokio::select! {
                () = cancel.notified() => return,
                _ = ticker.tick() => {}
            }

            let current = snapshot.lock().await.clone();
            let Some(step) = current.step else { continue };
            if step <= last_reported_step {
                continue;
            }
            last_reported_step = step;

            let progress = current.total_steps.map_or_else(
                || format!("step {step}"),
                |total| format!("step {step}/{total}"),
            );
            let message = current.loss.map_or_else(
                || progress.clone(),
                |loss| format!("{progress}, loss {loss:.4}"),
            );

            emit(
                &s3,
                tenant_id,
                run_id,
                Report::new(OperationState::Running, "Training")
                    .message(message)
                    .units(
                        u64::try_from(step).unwrap_or(0),
                        current.total_steps.and_then(|t| u64::try_from(t).ok()),
                    ),
            )
            .await;
        }
    })
}

/// Map the agent's exit reason onto a terminal operation state.
///
/// The agent stops for several reasons and they are not equivalent to a
/// watcher: a clean trainer exit succeeded, a TTL or stop-flag drain was
/// deliberate, and anything else failed. Collapsing them would report a
/// user-requested stop as a crash.
pub fn terminal_state_for(reason: &str) -> (OperationState, &'static str) {
    let lowered = reason.to_lowercase();
    if lowered.contains("exited cleanly") {
        (OperationState::Succeeded, "Succeeded")
    } else if lowered.contains("drain signal") || lowered.contains("ttl") {
        (OperationState::Cancelled, "Cancelled")
    } else {
        (OperationState::Failed, "Failed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_exit_is_success() {
        let (outcome, label) = terminal_state_for("trainer exited cleanly");
        assert_eq!(outcome, OperationState::Succeeded);
        assert_eq!(label, "Succeeded");
    }

    #[test]
    fn a_deliberate_stop_is_not_a_crash() {
        // Stop-flag and TTL are operator/tenant actions. Reporting them as
        // Failed would put a red mark against a run that did what was asked.
        assert_eq!(
            terminal_state_for("drain signal").0,
            OperationState::Cancelled
        );
        assert_eq!(
            terminal_state_for("TTL backstop fired").0,
            OperationState::Cancelled
        );
    }

    #[test]
    fn everything_else_failed() {
        assert_eq!(
            terminal_state_for("trainer error: exit code 1").0,
            OperationState::Failed
        );
        assert_eq!(
            terminal_state_for("trainer join error: panicked").0,
            OperationState::Failed
        );
    }
}
