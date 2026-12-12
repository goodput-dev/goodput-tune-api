//! Reclaiming abandoned multipart uploads.
//!
//! A multipart upload that is never completed or aborted leaves its stored parts
//! behind. `ListObjectsV2` does not return them, so they are invisible to every
//! ordinary accounting path — but the provider still bills them and still counts
//! them against the account. On Hetzner, where each bucket has a hard 50M-object
//! ceiling, an unreclaimed leak is a slow walk toward a wall you cannot see.
//!
//! `/v1/data-assets/uploads` hands presigned part URLs to a browser, so "user
//! closed the tab" is a routine event rather than an edge case.
//!
//! The cutoff is an explicit parameter rather than derived from the clock
//! inside, so the abort path can be tested without waiting out a real TTL.

use time::OffsetDateTime;

use crate::client::Client;

/// Outcome of a reclamation sweep.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reclaimed {
    /// Uploads aborted (or that would be, when `dry_run`).
    pub aborted: usize,
    /// Uploads examined and left alone because they are newer than the cutoff.
    pub retained: usize,
    /// Uploads that could not be aborted. Non-fatal — the sweep continues, since
    /// one stuck upload must not block reclaiming the rest.
    pub failed: usize,
}

/// Abort every multipart upload initiated before `cutoff`.
///
/// Uploads with no initiation timestamp are retained: without one there is no
/// way to prove staleness, and aborting a live upload destroys a user's work.
///
/// # Errors
/// Returns an error only if listing fails. Individual abort failures are
/// counted in [`Reclaimed::failed`], not propagated.
pub async fn abort_uploads_before(
    client: &Client,
    bucket: &str,
    cutoff: OffsetDateTime,
    dry_run: bool,
) -> anyhow::Result<Reclaimed> {
    let mut out = Reclaimed::default();
    let mut key_marker: Option<String> = None;
    let mut upload_id_marker: Option<String> = None;

    loop {
        let mut request = client.inner().list_multipart_uploads().bucket(bucket);
        if let Some(marker) = &key_marker {
            request = request.key_marker(marker);
        }
        if let Some(marker) = &upload_id_marker {
            request = request.upload_id_marker(marker);
        }

        let page = request
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("list_multipart_uploads: {e}"))?;

        for upload in page.uploads() {
            let (Some(key), Some(upload_id)) = (upload.key(), upload.upload_id()) else {
                continue;
            };
            let Some(initiated) = upload.initiated() else {
                tracing::warn!(
                    key,
                    "multipart upload has no initiated timestamp; retaining"
                );
                out.retained += 1;
                continue;
            };
            let initiated = OffsetDateTime::from_unix_timestamp(initiated.secs())
                .unwrap_or(OffsetDateTime::UNIX_EPOCH);
            if initiated >= cutoff {
                out.retained += 1;
                continue;
            }

            if dry_run {
                tracing::info!(key, %initiated, "would abort stale multipart upload");
                out.aborted += 1;
                continue;
            }

            match client
                .inner()
                .abort_multipart_upload()
                .bucket(bucket)
                .key(key)
                .upload_id(upload_id)
                .send()
                .await
            {
                Ok(_) => {
                    tracing::info!(key, %initiated, "aborted stale multipart upload");
                    out.aborted += 1;
                }
                Err(e) => {
                    tracing::warn!(key, error = %e, "failed to abort multipart upload");
                    out.failed += 1;
                }
            }
        }

        if page.is_truncated().unwrap_or(false) {
            key_marker = page.next_key_marker().map(str::to_string);
            upload_id_marker = page.next_upload_id_marker().map(str::to_string);
            if key_marker.is_none() && upload_id_marker.is_none() {
                break;
            }
        } else {
            break;
        }
    }

    Ok(out)
}
