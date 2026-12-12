//! Integration test for the single-bucket prefix scheme.
//!
//! Skipped by default — set `ONRUP_TEST_S3=1` to enable. Reads the standard
//! `S3_*` env vars (same shape as the binary) so this runs against any
//! S3-compatible target: MinIO, Backblaze B2, etc.

use aws_sdk_s3::primitives::ByteStream;
use onrup_core::ids::{DatasetId, TenantId};
use onrup_storage::{client::Config, paths, AdminClient, Client, TenantClient};
use time::OffsetDateTime;

fn enabled() -> bool {
    std::env::var("ONRUP_TEST_S3").as_deref() == Ok("1")
}

async fn put_get_delete(s3: &Client, bucket: &str, key: &str, body: &[u8]) {
    s3.inner()
        .put_object()
        .bucket(bucket)
        .key(key)
        .body(ByteStream::from(body.to_vec()))
        .send()
        .await
        .expect("put_object");

    let resp = s3
        .inner()
        .get_object()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .expect("get_object");
    let got = resp.body.collect().await.expect("collect").into_bytes();
    assert_eq!(&got[..], body, "round-tripped bytes must match");

    s3.inner()
        .delete_object()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .expect("delete_object");
}

async fn ensure_bucket(s3: &Client, bucket: &str) {
    // CreateBucket is idempotent in spirit but providers disagree on the exact
    // error shape. If the bucket already exists, list_buckets will confirm it
    // is accessible — that's the real precondition we care about.
    let _ = s3.inner().create_bucket().bucket(bucket).send().await;
    let buckets = s3
        .inner()
        .list_buckets()
        .send()
        .await
        .expect("list_buckets");
    let names: Vec<&str> = buckets.buckets().iter().filter_map(|b| b.name()).collect();
    assert!(
        names.contains(&bucket),
        "bucket {bucket} not visible (have: {names:?})"
    );
}

#[tokio::test]
#[ignore = "needs S3-compatible storage (MinIO/B2); set ONRUP_TEST_S3=1"]
async fn admin_and_tenant_round_trip() {
    if !enabled() {
        return;
    }

    let cfg = Config::from_env().expect("S3 config from env");
    let s3 = Client::new(cfg).await.expect("client");
    ensure_bucket(&s3, paths::BUCKET).await;

    // Admin scope.
    let admin = AdminClient::new(s3.clone());
    assert_eq!(admin.bucket(), paths::BUCKET);
    let now = OffsetDateTime::now_utc();
    let admin_key = paths::gpu_snapshot_path("mock-it", now);
    let admin_key_checked = admin.scoped_key(&admin_key).expect("admin key in scope");
    put_get_delete(
        admin.inner(),
        admin.bucket(),
        admin_key_checked,
        b"admin-payload",
    )
    .await;

    // Reject a non-admin key at the scoping layer.
    assert!(admin.scoped_key("tenants/whatever/foo").is_err());

    // Tenant scope.
    let tenant_id = TenantId::new();
    let tenant = TenantClient::new(s3.clone(), tenant_id);
    assert_eq!(tenant.bucket(), paths::BUCKET);
    let dataset_id = DatasetId::new();
    let prefix = paths::dataset_raw_prefix(&tenant_id, &dataset_id);
    let tenant_key = format!("{prefix}sample.jsonl");
    let tenant_key_checked = tenant.scoped_key(&tenant_key).expect("tenant key in scope");
    put_get_delete(
        tenant.inner(),
        tenant.bucket(),
        tenant_key_checked,
        b"tenant-payload",
    )
    .await;

    // Reject another tenant's key.
    let other = TenantId::new();
    let foreign_prefix = paths::tenant_prefix(&other);
    let foreign_key = format!("{foreign_prefix}datasets/x/raw/foo");
    assert!(tenant.scoped_key(&foreign_key).is_err());
}
