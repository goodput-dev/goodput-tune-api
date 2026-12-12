//! `onrup storage-janitor` — reclaim abandoned multipart uploads and report
//! bucket capacity against the provider's hard ceilings.
//!
//! Two jobs, both driven by Hetzner Object Storage's per-bucket limits
//! (50M objects / 100 TB — see `onrup_storage::capacity`).
//!
//! **Abort abandoned multipart uploads.** `/v1/data-assets/uploads` hands the
//! browser presigned part URLs. A user who closes the tab mid-upload leaves
//! stored parts behind: `ListObjects` does not return them, so they are
//! invisible to every other accounting path, but they are billed and they count
//! against the account. Nothing else in the system reclaims them — the upload
//! module's `SESSION_TTL_HOURS` describes this janitor's contract, and without
//! it that TTL is a comment rather than a mechanism.
//!
//! **Report capacity.** Object count and stored bytes are both first-class
//! costs. A LIST-based scan is a *lower bound* — it cannot see versions, delete
//! markers, or the incomplete uploads above — so provider account totals remain
//! the authority. This exists to catch a trend early, not to be exact.

use std::time::Duration;

use clap::Args as ClapArgs;
use onrup_storage::capacity::{CapacityAction, Utilisation};
use onrup_storage::multipart::abort_uploads_before;
use onrup_storage::{client::Config as S3Config, paths, Client};
use time::OffsetDateTime;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Abort multipart uploads older than this many hours. Must exceed the
    /// upload session TTL, or an upload still legitimately in progress gets
    /// aborted underneath the user.
    #[arg(long, env = "ONRUP_MULTIPART_ABORT_AFTER_HOURS", default_value = "48")]
    pub abort_after_hours: i64,

    /// Report capacity but change nothing.
    #[arg(long)]
    pub dry_run: bool,

    /// Skip the capacity scan. The scan is a full LIST, so it is proportional
    /// to physical object count and worth skipping on a frequent schedule.
    #[arg(long)]
    pub skip_capacity_scan: bool,

    /// Seconds between passes. Runs once and exits when unset.
    #[arg(long, env = "ONRUP_STORAGE_JANITOR_INTERVAL")]
    pub interval: Option<u64>,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    // The upload session TTL is 24h; aborting anything younger than that could
    // destroy an upload the user is still working through.
    if a.abort_after_hours < 24 {
        anyhow::bail!(
            "--abort-after-hours must be at least 24 to stay clear of the upload session TTL, got {}",
            a.abort_after_hours
        );
    }

    let s3 = Client::new(S3Config::from_env()?).await?;
    let bucket = paths::BUCKET;

    loop {
        match pass(&s3, bucket, &a).await {
            Ok(()) => {}
            // Never exit the loop: an unreclaimed multipart leak compounds.
            Err(e) => tracing::error!(error = %e, "storage janitor pass failed"),
        }

        match a.interval {
            Some(secs) => tokio::time::sleep(Duration::from_secs(secs)).await,
            None => return Ok(()),
        }
    }
}

async fn pass(s3: &Client, bucket: &str, a: &Args) -> anyhow::Result<()> {
    let cutoff = OffsetDateTime::now_utc() - time::Duration::hours(a.abort_after_hours);
    let reclaimed = abort_uploads_before(s3, bucket, cutoff, a.dry_run).await?;
    if reclaimed.aborted > 0 || reclaimed.failed > 0 {
        tracing::info!(
            aborted = reclaimed.aborted,
            retained = reclaimed.retained,
            failed = reclaimed.failed,
            dry_run = a.dry_run,
            "reclaimed abandoned multipart uploads"
        );
    }

    if !a.skip_capacity_scan {
        let utilisation = scan_capacity(s3, bucket).await?;
        report_capacity(bucket, utilisation);
    }
    Ok(())
}

/// Full LIST of live objects. Lower bound — see the module docs.
async fn scan_capacity(s3: &Client, bucket: &str) -> anyhow::Result<Utilisation> {
    let mut objects = 0u64;
    let mut bytes = 0u64;
    let mut continuation: Option<String> = None;

    loop {
        let mut request = s3.inner().list_objects_v2().bucket(bucket);
        if let Some(token) = &continuation {
            request = request.continuation_token(token);
        }
        let page = request
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("list_objects_v2: {e}"))?;

        for object in page.contents() {
            objects += 1;
            bytes += u64::try_from(object.size().unwrap_or(0)).unwrap_or(0);
        }

        if page.is_truncated().unwrap_or(false) {
            continuation = page.next_continuation_token().map(str::to_string);
            if continuation.is_none() {
                break;
            }
        } else {
            break;
        }
    }

    Ok(Utilisation { objects, bytes })
}

fn report_capacity(bucket: &str, u: Utilisation) {
    let action = u.action();
    let mean = u.mean_object_bytes().unwrap_or(0);

    tracing::info!(
        bucket,
        objects = u.objects,
        bytes = u.bytes,
        object_pct = format!("{:.2}", u.object_fraction() * 100.0),
        byte_pct = format!("{:.2}", u.byte_fraction() * 100.0),
        mean_object_bytes = mean,
        object_count_binding = u.object_count_is_binding(),
        "bucket capacity (LIST lower bound; provider totals are authoritative)"
    );

    match action {
        CapacityAction::Ok => {}
        CapacityAction::Plan => tracing::warn!(
            bucket,
            "bucket past 80% of a hard ceiling — plan the next bucket"
        ),
        CapacityAction::Provision => tracing::warn!(
            bucket,
            "bucket past 85% of a hard ceiling — provision the next bucket now"
        ),
        CapacityAction::CutOver => tracing::error!(
            bucket,
            "bucket past 90% of a hard ceiling — cut writes over to the next bucket"
        ),
    }

    // 2 MB is the average the two ceilings imply. Materially under it means
    // object count will bind first, and the fix is packing small records, not
    // compressing them.
    if u.objects > 100_000 && mean > 0 && mean < 256 * 1024 && u.object_count_is_binding() {
        tracing::warn!(
            bucket,
            mean_object_bytes = mean,
            "mean object size is far below the 2 MB the ceilings imply; \
             object count will exhaust before byte capacity — pack small records"
        );
    }
}
