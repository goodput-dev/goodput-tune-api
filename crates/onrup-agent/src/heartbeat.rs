//! Periodic heartbeats to the control plane. Auth is the instance JWT
//! supplied at boot.

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::Mutex;
use tokio::sync::Notify;

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub step: Option<i64>,
    /// Planned total steps, once the trainer has announced it. Absent until
    /// then, which is why progress events carry no total early on.
    pub total_steps: Option<i64>,
    pub loss: Option<f32>,
    pub throughput_tps: Option<f32>,
    pub vram_used_mb: Option<i64>,
    pub elapsed_dph_cents: Option<i64>,
    pub message: Option<String>,
}

#[derive(Serialize)]
struct Body<'a> {
    ts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    step: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    loss: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    throughput_tps: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vram_used_mb: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    elapsed_dph_cents: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
}

/// In-process latest-known snapshot. Updated by the metrics parser, read by
/// the heartbeat task. `Arc<Mutex<_>>` is fine: writes are infrequent and
/// reads happen once per 30 s tick.
pub type SharedSnapshot = Arc<Mutex<Snapshot>>;

pub fn new_shared_snapshot() -> SharedSnapshot {
    Arc::new(Mutex::new(Snapshot::default()))
}

/// Spawn a 30s heartbeat loop. Returns the join handle so the supervisor can
/// abort it during shutdown. The `notify` is woken (best-effort) before
/// returning from the loop on `Drop` of the handle.
pub fn spawn(
    url: String,
    bearer: String,
    snapshot: SharedSnapshot,
    cancel: Arc<Notify>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let client = match reqwest::Client::builder().build() {
            Ok(c) => c,
            Err(err) => {
                tracing::error!(?err, "heartbeat reqwest client init failed");
                return;
            }
        };
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    let snap = snapshot.lock().await.clone();
                    if let Err(err) = post_once(&client, &url, &bearer, &snap, None).await {
                        tracing::warn!(?err, "heartbeat post failed");
                    }
                }
                () = cancel.notified() => {
                    tracing::info!("heartbeat task cancelled");
                    return;
                }
            }
        }
    })
}

/// Synchronous one-off post — used as the final terminal beat before
/// self-destruct.
pub async fn post_once(
    client: &reqwest::Client,
    url: &str,
    bearer: &str,
    snap: &Snapshot,
    message: Option<&str>,
) -> anyhow::Result<()> {
    let body = Body {
        ts: time::OffsetDateTime::now_utc().unix_timestamp(),
        step: snap.step,
        loss: snap.loss,
        throughput_tps: snap.throughput_tps,
        vram_used_mb: snap.vram_used_mb,
        elapsed_dph_cents: snap.elapsed_dph_cents,
        message: message.or(snap.message.as_deref()),
    };
    let resp = client
        .post(url)
        .bearer_auth(bearer)
        .json(&body)
        .send()
        .await?;
    if !resp.status().is_success() {
        anyhow::bail!("heartbeat HTTP {}", resp.status());
    }
    Ok(())
}
