//! Top-level runner: spawn the trainer, fan stdout/stderr into the log sink
//! and the metrics parser, run heartbeats + sentinel poller + TTL backstop in
//! parallel, then drive self-destruct on whichever exits first.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use onrup_storage::{client::Config as S3Config, Client};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::config::AgentConfig;
use crate::heartbeat::{new_shared_snapshot, SharedSnapshot};
use crate::logs::{
    build_log_sink, build_metric_sink, push_log_line, push_metric, LogSinkArc, MetricSinkArc,
};
use crate::metrics;
use crate::progress::{emit as emit_progress, spawn_progress_loop, terminal_state_for, Report};
use crate::selfdestruct;
use onrup_core::operations::OperationState;

pub async fn run(cfg: AgentConfig) -> anyhow::Result<()> {
    tracing::info!(
        instance_id = %cfg.instance_id,
        mode = ?cfg.mode,
        max_lifetime_seconds = cfg.max_lifetime_seconds,
        "agent boot"
    );

    let s3 = Client::new(S3Config::from_env()?)
        .await
        .context("agent S3 client")?;

    let log_sink = build_log_sink(s3.clone(), cfg.bucket.clone(), cfg.log_prefix.clone());
    let metric_sink = build_metric_sink(s3.clone(), cfg.bucket.clone(), cfg.metric_prefix.clone());
    let _log_flush = log_sink.spawn_flush_loop();
    let _metric_flush = metric_sink.spawn_flush_loop();

    let snapshot = new_shared_snapshot();

    // Drain trigger is shared between the sentinel poller, the TTL backstop,
    // and the process supervisor.
    let drain = Arc::new(Notify::new());
    let cancel_all = Arc::new(Notify::new());

    let hb_handle = crate::heartbeat::spawn(
        cfg.heartbeat_url.clone(),
        cfg.instance_jwt.clone(),
        snapshot.clone(),
        cancel_all.clone(),
    );

    let sentinel_handle = crate::control::spawn(
        s3.clone(),
        cfg.bucket.clone(),
        cfg.stop_flag_key.clone(),
        drain.clone(),
        cancel_all.clone(),
    );

    let ttl_handle = spawn_ttl(cfg.max_lifetime_seconds, drain.clone(), cancel_all.clone());

    let progress_handle = spawn_progress_loop(
        s3.clone(),
        cfg.tenant_id,
        cfg.run_id,
        snapshot.clone(),
        cancel_all.clone(),
    );

    let proc_handle = supervise_process(
        cfg.clone(),
        log_sink.clone(),
        metric_sink.clone(),
        snapshot.clone(),
        drain.clone(),
    );

    // The box is up and the trainer is supervised — the run has genuinely
    // started. Emitted before the select so a watcher sees "Training" even for
    // a run that fails seconds later.
    // No total yet: the trainer has not announced its step count.
    emit_progress(
        &s3,
        cfg.tenant_id,
        cfg.run_id,
        Report::new(OperationState::Running, "Training")
            .message("training started on the provider instance"),
    )
    .await;

    // Wait for either: process exits, sentinel observed, TTL hits.
    let reason = tokio::select! {
        r = proc_handle => match r {
            Ok(Ok(())) => "trainer exited cleanly".to_string(),
            Ok(Err(err)) => format!("trainer error: {err}"),
            Err(err) => format!("trainer join error: {err}"),
        },
        () = drain.notified() => "drain signal".to_string(),
    };

    // Cancel the always-on loops before we begin teardown.
    cancel_all.notify_waiters();
    let _ = hb_handle.await;
    let _ = sentinel_handle.await;
    let _ = ttl_handle.await;
    let _ = progress_handle.await;

    let final_snapshot = snapshot.lock().await.clone();

    // Emit the terminal event *before* self-destruct: once that runs the
    // instance is gone, and a watcher would otherwise be left on the last
    // in-progress event forever with nothing to explain the silence.
    let (outcome, outcome_label) = terminal_state_for(&reason);
    emit_progress(
        &s3,
        cfg.tenant_id,
        cfg.run_id,
        Report::new(outcome, outcome_label)
            .message(reason.clone())
            .units(
                final_snapshot
                    .step
                    .and_then(|s| u64::try_from(s).ok())
                    .unwrap_or(0),
                final_snapshot
                    .total_steps
                    .and_then(|t| u64::try_from(t).ok()),
            ),
    )
    .await;

    selfdestruct::run(&cfg, log_sink, metric_sink, final_snapshot, &reason).await?;
    Ok(())
}

fn spawn_ttl(seconds: u64, drain: Arc<Notify>, cancel: Arc<Notify>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let timer = tokio::time::sleep(Duration::from_secs(seconds));
        tokio::pin!(timer);
        tokio::select! {
            () = &mut timer => {
                tracing::warn!(seconds, "TTL backstop fired");
                drain.notify_waiters();
            }
            () = cancel.notified() => {}
        }
    })
}

fn supervise_process(
    cfg: AgentConfig,
    log_sink: LogSinkArc,
    metric_sink: MetricSinkArc,
    snapshot: SharedSnapshot,
    drain: Arc<Notify>,
) -> JoinHandle<anyhow::Result<()>> {
    tokio::spawn(async move {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(&cfg.trainer_cmd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("spawn trainer")?;
        let stdout = child.stdout.take().context("trainer stdout missing")?;
        let stderr = child.stderr.take().context("trainer stderr missing")?;

        let instance_id = cfg.instance_id.to_string();
        let run_id = cfg.run_id.as_ref().map(ToString::to_string);
        let deployment_id = cfg.deployment_id.as_ref().map(ToString::to_string);

        // stdout reader: fan to log sink + metric parser.
        let stdout_task = {
            let log_sink = log_sink.clone();
            let metric_sink = metric_sink.clone();
            let snapshot = snapshot.clone();
            let instance_id = instance_id.clone();
            let run_id = run_id.clone();
            let deployment_id = deployment_id.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    push_log_line(
                        &log_sink,
                        &instance_id,
                        run_id.as_deref(),
                        deployment_id.as_deref(),
                        "trainer.stdout",
                        &line,
                    )
                    .await;
                    let m = metrics::parse_line(&line);
                    if !m.is_empty() {
                        if let Some(run_id) = run_id.as_deref() {
                            push_metric(
                                &metric_sink,
                                run_id,
                                m.step.unwrap_or(-1),
                                m.loss.unwrap_or(f32::NAN),
                                m.lr.unwrap_or(f32::NAN),
                                m.throughput_tps.unwrap_or(f32::NAN),
                                -1,
                            )
                            .await;
                        }
                        let mut snap = snapshot.lock().await;
                        if let Some(s) = m.step {
                            snap.step = Some(s);
                        }
                        if let Some(t) = m.total_steps {
                            snap.total_steps = Some(t);
                        }
                        if let Some(l) = m.loss {
                            snap.loss = Some(l);
                        }
                        if let Some(t) = m.throughput_tps {
                            snap.throughput_tps = Some(t);
                        }
                    }
                }
            })
        };

        let stderr_task = {
            let log_sink = log_sink.clone();
            let instance_id = instance_id.clone();
            let run_id = run_id.clone();
            let deployment_id = deployment_id.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    push_log_line(
                        &log_sink,
                        &instance_id,
                        run_id.as_deref(),
                        deployment_id.as_deref(),
                        "trainer.stderr",
                        &line,
                    )
                    .await;
                }
            })
        };

        // Watch for drain notifications while child runs.
        let wait = tokio::select! {
            status = child.wait() => status,
            () = drain.notified() => {
                tracing::info!("drain observed; signalling trainer SIGTERM");
                // Best-effort SIGTERM; ignore errors. tokio::process kills on
                // drop, but a clean SIGTERM lets the trainer flush its own
                // state.
                let _ = child.start_kill();
                child.wait().await
            }
        };
        let status = wait.context("wait for trainer")?;
        tracing::info!(?status, "trainer exited");

        // Drain the line tasks so the final flush picks up the tail of the
        // output. They terminate when the pipes EOF.
        let _ = stdout_task.await;
        let _ = stderr_task.await;
        Ok(())
    })
}
