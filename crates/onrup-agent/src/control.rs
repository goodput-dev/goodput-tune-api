//! S3 sentinel poller. The control plane signals drain/stop by PUT-ing an
//! object at a known key; the agent HEADs the key on a 30 s cadence.

use std::sync::Arc;
use std::time::Duration;

use onrup_storage::Client;
use tokio::sync::Notify;

/// Poll the stop flag every 30 s. When found, fire `triggered` and exit.
pub fn spawn(
    client: Client,
    bucket: String,
    stop_flag_key: String,
    triggered: Arc<Notify>,
    cancel: Arc<Notify>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if exists(&client, &bucket, &stop_flag_key).await {
                        tracing::info!(key = %stop_flag_key, "stop sentinel observed; signalling drain");
                        triggered.notify_waiters();
                        return;
                    }
                }
                () = cancel.notified() => return,
            }
        }
    })
}

async fn exists(client: &Client, bucket: &str, key: &str) -> bool {
    client
        .inner()
        .head_object()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .is_ok()
}
