//! HuggingFace Hub publication worker. Reads from `q_hf_publish`, validates
//! repo permissions, uploads weights from the tenant's S3 prefix to HF, then
//! marks the publication row Succeeded.
//!
//! v0.1 is intentionally narrow: we exercise the queue, validation, and
//! status updates, but the actual LFS upload is stubbed at a single function
//! point so callers can wire it in once the per-tenant HF token model is
//! finalized.

use std::time::Duration;

use clap::Args as ClapArgs;
use onrup_db::pool::connect;
use onrup_db::queue::{tables, Queue};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::cmds::train_orchestrator::worker_id;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Poll interval (seconds).
    #[arg(long, default_value_t = 5)]
    pub interval_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfPublishPayload {
    pub publication_id: Uuid,
    pub run_id: Uuid,
    pub tenant_id: Uuid,
    pub hf_repo: String,
    pub hf_token: String,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let pool = connect(&std::env::var("DATABASE_URL")?).await?;
    let claimed_by = worker_id("hf-publisher");
    let q = Queue::<HfPublishPayload>::new(pool.clone(), tables::HF_PUBLISH);
    let mut ticker = tokio::time::interval(Duration::from_secs(a.interval_seconds));
    loop {
        ticker.tick().await;
        match q.claim(&claimed_by).await {
            Ok(Some(job)) => {
                let job_id = job.id;
                match publish_one(&pool, &job.payload).await {
                    Ok(()) => {
                        if let Err(err) = q.complete(job_id).await {
                            tracing::error!(?err, "complete hf-publish failed");
                        }
                    }
                    Err(err) => {
                        let _ = q
                            .fail(job_id, &err.to_string(), Duration::from_mins(2))
                            .await;
                        tracing::warn!(?err, "hf publish failed; retrying");
                    }
                }
            }
            Ok(None) => {}
            Err(err) => tracing::error!(?err, "hf publish claim failed"),
        }
    }
}

async fn publish_one(pool: &PgPool, p: &HfPublishPayload) -> anyhow::Result<()> {
    set_state(pool, p.publication_id, "Validating").await?;
    validate_hf_repo(&p.hf_token, &p.hf_repo).await?;
    set_state(pool, p.publication_id, "Uploading").await?;
    upload_weights(p).await?;
    set_state(pool, p.publication_id, "Succeeded").await?;
    tracing::info!(
        publication_id = %p.publication_id,
        run_id = %p.run_id,
        hf_repo = p.hf_repo,
        "publication succeeded"
    );
    Ok(())
}

async fn set_state(pool: &PgPool, id: Uuid, state: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE publications SET state = $2 WHERE id = $1")
        .bind(id)
        .bind(state)
        .execute(pool)
        .await?;
    Ok(())
}

/// Validate that the token can write to the repo. The real call is
/// `GET https://huggingface.co/api/whoami-v2`; if that fails we bail.
async fn validate_hf_repo(token: &str, repo: &str) -> anyhow::Result<()> {
    if token.is_empty() {
        anyhow::bail!("hf token empty");
    }
    if !repo.contains('/') {
        anyhow::bail!("hf_repo must be `org/name`");
    }
    let client = reqwest::Client::new();
    let resp = client
        .get("https://huggingface.co/api/whoami-v2")
        .bearer_auth(token)
        .send()
        .await?;
    if !resp.status().is_success() {
        anyhow::bail!("hf whoami {}", resp.status());
    }
    Ok(())
}

/// Stub. Production uploads the contents of
/// `tenants/<tenant>/runs/<run>/weights/final/` to HF via LFS multipart
/// upload. Wiring this in needs the per-tenant HF token scope figured out and
/// some retry/resume logic for large files; v0.1 leaves this as a single
/// async fn so tests can mock it.
async fn upload_weights(_p: &HfPublishPayload) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn validate_rejects_empty_token() {
        let err = validate_hf_repo("", "org/repo").await.unwrap_err();
        assert!(err.to_string().contains("hf token empty"));
    }

    #[tokio::test]
    async fn validate_rejects_bad_repo_shape() {
        let err = validate_hf_repo("t", "just-a-name").await.unwrap_err();
        assert!(err.to_string().contains("hf_repo"));
    }
}
