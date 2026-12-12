//! Final-flush + final-heartbeat + box-destroy sequence.

use std::process::Stdio;

use onrup_logpipe::sink::LogSink;

use crate::config::AgentConfig;
use crate::heartbeat::{post_once, Snapshot};
use crate::logs::{LogSinkArc, MetricSinkArc};

/// Drain everything and tear the box down. Best-effort: errors are logged but
/// don't prevent further steps. The vast destroy at the end is the only
/// step the orchestrator absolutely needs to happen.
pub async fn run(
    cfg: &AgentConfig,
    log_sink: LogSinkArc,
    metric_sink: MetricSinkArc,
    snapshot: Snapshot,
    reason: &str,
) -> anyhow::Result<()> {
    tracing::info!(reason, "self-destruct sequence start");

    if let Err(err) = log_sink.flush_now().await {
        tracing::warn!(?err, "final log flush failed");
    }
    if let Err(err) = metric_sink.flush_now().await {
        tracing::warn!(?err, "final metric flush failed");
    }

    // Final terminal heartbeat with a message so the orchestrator's watcher can
    // tell apart "agent died gracefully" from "heartbeat went silent".
    let client = reqwest::Client::new();
    let terminal_url = format!(
        "{}/instance/{}/terminal",
        cfg.heartbeat_url
            .trim_end_matches('/')
            .trim_end_matches("/heartbeat"),
        cfg.instance_id
    );
    let resp = client
        .post(&terminal_url)
        .bearer_auth(&cfg.instance_jwt)
        .json(&serde_json::json!({ "reason": reason }))
        .send()
        .await;
    if let Err(err) = resp {
        tracing::warn!(?err, "terminal POST failed; falling back to heartbeat");
        let _ = post_once(
            &client,
            &cfg.heartbeat_url,
            &cfg.instance_jwt,
            &snapshot,
            Some(reason),
        )
        .await;
    }

    vast_destroy(cfg).await;
    Ok(())
}

async fn vast_destroy(cfg: &AgentConfig) {
    let (Some(api_key), Some(container_id)) =
        (cfg.vast_api_key.as_ref(), cfg.vast_container_id.as_ref())
    else {
        tracing::warn!("vast credentials not present; janitor will destroy on its next sweep");
        return;
    };
    let status = tokio::process::Command::new("vastai")
        .args(["destroy", container_id, "--api-key", api_key])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    match status {
        Ok(s) if s.success() => tracing::info!(container_id, "vast destroy succeeded"),
        Ok(s) => tracing::warn!(?s, "vast destroy exited non-zero"),
        Err(err) => tracing::warn!(?err, "vast destroy could not be exec'd"),
    }
}
