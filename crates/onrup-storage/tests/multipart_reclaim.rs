//! Multipart reclamation against a real S3-compatible store.
//!
//! `#[ignore]`d like the other MinIO integration tests in this repo; CI runs
//! them explicitly with `--ignored`. Requires MinIO and `ONRUP_TEST_S3=1`.
//!
//! This is the test that matters for the leak: a janitor that never aborts
//! anything passes every "fresh uploads are preserved" check, so the abort path
//! has to be exercised directly.

use onrup_storage::client::Config;
use onrup_storage::multipart::abort_uploads_before;
use onrup_storage::{paths, Client};
use time::OffsetDateTime;

fn enabled() -> bool {
    std::env::var("ONRUP_TEST_S3").as_deref() == Ok("1")
}

async fn client() -> Client {
    Client::new(Config::from_env().expect("S3 config from env"))
        .await
        .expect("build S3 client")
}

async fn ensure_bucket(client: &Client, bucket: &str) {
    let _ = client.inner().create_bucket().bucket(bucket).send().await;
}

#[tokio::test]
#[ignore = "requires MinIO; run with --ignored"]
async fn aborts_uploads_older_than_the_cutoff() {
    if !enabled() {
        return;
    }
    let client = client().await;
    let bucket = paths::BUCKET;
    ensure_bucket(&client, bucket).await;

    let key = "admin/_test/multipart-reclaim-stale.bin";
    let created = client
        .inner()
        .create_multipart_upload()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .expect("create multipart upload");
    let upload_id = created.upload_id().expect("upload id").to_string();

    // Cutoff in the future makes every existing upload stale, so the abort path
    // runs without waiting out a real TTL.
    let cutoff = OffsetDateTime::now_utc() + time::Duration::hours(1);
    let reclaimed = abort_uploads_before(&client, bucket, cutoff, false)
        .await
        .expect("reclaim sweep");

    assert!(
        reclaimed.aborted >= 1,
        "expected at least one abort, got {reclaimed:?}"
    );

    // The upload must actually be gone, not merely reported as aborted.
    let listed = client
        .inner()
        .list_multipart_uploads()
        .bucket(bucket)
        .send()
        .await
        .expect("list multipart uploads");
    let still_present = listed
        .uploads()
        .iter()
        .any(|u| u.upload_id() == Some(upload_id.as_str()));
    assert!(!still_present, "upload survived the abort sweep");
}

#[tokio::test]
#[ignore = "requires MinIO; run with --ignored"]
async fn retains_uploads_newer_than_the_cutoff() {
    if !enabled() {
        return;
    }
    let client = client().await;
    let bucket = paths::BUCKET;
    ensure_bucket(&client, bucket).await;

    let key = "admin/_test/multipart-reclaim-fresh.bin";
    let created = client
        .inner()
        .create_multipart_upload()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .expect("create multipart upload");
    let upload_id = created.upload_id().expect("upload id").to_string();

    // Cutoff in the past: nothing qualifies. This is the guard against a
    // janitor that aborts a user's in-progress upload.
    let cutoff = OffsetDateTime::now_utc() - time::Duration::hours(48);
    let reclaimed = abort_uploads_before(&client, bucket, cutoff, false)
        .await
        .expect("reclaim sweep");
    assert_eq!(reclaimed.aborted, 0, "fresh upload must not be aborted");

    let listed = client
        .inner()
        .list_multipart_uploads()
        .bucket(bucket)
        .send()
        .await
        .expect("list multipart uploads");
    assert!(
        listed
            .uploads()
            .iter()
            .any(|u| u.upload_id() == Some(upload_id.as_str())),
        "fresh upload should still be listed"
    );

    // Clean up after ourselves.
    let _ = client
        .inner()
        .abort_multipart_upload()
        .bucket(bucket)
        .key(key)
        .upload_id(&upload_id)
        .send()
        .await;
}

#[tokio::test]
#[ignore = "requires MinIO; run with --ignored"]
async fn dry_run_reports_without_aborting() {
    if !enabled() {
        return;
    }
    let client = client().await;
    let bucket = paths::BUCKET;
    ensure_bucket(&client, bucket).await;

    let key = "admin/_test/multipart-reclaim-dryrun.bin";
    let created = client
        .inner()
        .create_multipart_upload()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .expect("create multipart upload");
    let upload_id = created.upload_id().expect("upload id").to_string();

    let cutoff = OffsetDateTime::now_utc() + time::Duration::hours(1);
    let reclaimed = abort_uploads_before(&client, bucket, cutoff, true)
        .await
        .expect("dry-run sweep");
    assert!(
        reclaimed.aborted >= 1,
        "dry run should report what it would abort"
    );

    let listed = client
        .inner()
        .list_multipart_uploads()
        .bucket(bucket)
        .send()
        .await
        .expect("list multipart uploads");
    assert!(
        listed
            .uploads()
            .iter()
            .any(|u| u.upload_id() == Some(upload_id.as_str())),
        "dry run must not actually abort"
    );

    let _ = client
        .inner()
        .abort_multipart_upload()
        .bucket(bucket)
        .key(key)
        .upload_id(&upload_id)
        .send()
        .await;
}
