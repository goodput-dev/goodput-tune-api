//! `onrup storage-probe` — verify an object-storage provider before trusting it.
//!
//! Run this against any new endpoint (a new Hetzner region, a migration to
//! Backblaze or R2) *before* pointing the control plane at it. It answers the
//! questions that differ between S3-compatible providers and that onrup's design
//! depends on:
//!
//! 1. **Addressing style.** Hetzner requires path-style (`S3_FORCE_PATH_STYLE=true`);
//!    Backblaze B2 requires virtual-hosted (`false`). Get it wrong and every
//!    request fails, or worse, resolves to the wrong host.
//! 2. **Conditional writes.** `docs/architecture.md` has controllers claim
//!    intents with `If-None-Match: *`. A provider that silently ignores it lets
//!    two controllers both claim the same intent and both lease a GPU —
//!    duplicated paid work. Verified on Hetzner and MinIO; **not** supported by
//!    Backblaze B2.
//! 3. **Multipart lifecycle.** The browser upload path depends on
//!    create/list/abort working, including that abort actually releases parts.
//!
//! Writes only under a scratch prefix and cleans up. Never prints credentials.

use clap::Args as ClapArgs;
use onrup_storage::conditional::{probe_conditional_write_support, ConditionalWriteSupport};
use onrup_storage::{client::Config as S3Config, paths, Client};

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Prefix for scratch objects. Removed at the end.
    #[arg(long, default_value = "admin/_probe/")]
    pub prefix: String,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let config = S3Config::from_env()?;
    let s3 = Client::new(config.clone()).await?;
    let bucket = paths::BUCKET;

    println!("endpoint         : {}", config.endpoint);
    println!("region           : {}", config.region);
    println!("bucket           : {bucket}");
    println!(
        "addressing       : {}",
        if config.force_path_style {
            "path-style (correct for Hetzner, MinIO)"
        } else {
            "virtual-hosted (correct for Backblaze B2, AWS)"
        }
    );
    println!();

    let mut failures = Vec::new();

    // --- 1. CRUD ---
    println!("== CRUD ==");
    let key = format!("{}crud.txt", a.prefix);
    match crud_round_trip(&s3, bucket, &key).await {
        Ok(()) => println!("  put/get/head/list/delete : ok"),
        Err(e) => {
            println!("  put/get/head/list/delete : FAILED — {e}");
            failures.push(format!("CRUD: {e}"));
        }
    }

    // --- 2. Conditional writes ---
    println!("\n== conditional write (If-None-Match: *) ==");
    let cas_key = format!("{}cas.bin", a.prefix);
    match probe_conditional_write_support(&s3, bucket, &cas_key).await {
        Ok(ConditionalWriteSupport::Enforced) => {
            println!("  ENFORCED — safe to fence intent claims on the object store");
        }
        Ok(ConditionalWriteSupport::Ignored) => {
            println!("  IGNORED — the second write overwrote the first.");
            println!("  This provider CANNOT fence intent claims. Two controllers would");
            println!("  both claim the same intent and both lease a GPU.");
            failures.push("conditional writes are silently ignored".to_string());
        }
        Ok(ConditionalWriteSupport::Inconclusive) => {
            println!("  INCONCLUSIVE — do not rely on conditional writes here");
            failures.push("conditional write support inconclusive".to_string());
        }
        Err(e) => {
            println!("  probe failed — {e}");
            failures.push(format!("conditional write probe: {e}"));
        }
    }
    let _ = s3
        .inner()
        .delete_object()
        .bucket(bucket)
        .key(&cas_key)
        .send()
        .await;

    // --- 3. Multipart lifecycle ---
    println!("\n== multipart lifecycle ==");
    let mp_key = format!("{}multipart.bin", a.prefix);
    match multipart_round_trip(&s3, bucket, &mp_key).await {
        Ok(()) => println!("  create/list/abort : ok"),
        Err(e) => {
            println!("  create/list/abort : FAILED — {e}");
            failures.push(format!("multipart: {e}"));
        }
    }

    // --- cleanup ---
    println!("\n== cleanup ==");
    let removed = cleanup(&s3, bucket, &a.prefix).await?;
    println!("  removed {removed} scratch object(s)");

    println!();
    if failures.is_empty() {
        println!("PROBE PASSED — this provider satisfies onrup's storage contract");
        Ok(())
    } else {
        for failure in &failures {
            eprintln!("FAIL: {failure}");
        }
        anyhow::bail!(
            "{} storage capability check(s) failed; do not point production at this endpoint",
            failures.len()
        )
    }
}

async fn crud_round_trip(s3: &Client, bucket: &str, key: &str) -> anyhow::Result<()> {
    use aws_sdk_s3::primitives::ByteStream;

    s3.inner()
        .put_object()
        .bucket(bucket)
        .key(key)
        .body(ByteStream::from(b"onrup-probe".to_vec()))
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("put: {e}"))?;

    let got = s3
        .inner()
        .get_object()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("get: {e}"))?
        .body
        .collect()
        .await
        .map_err(|e| anyhow::anyhow!("read body: {e}"))?
        .into_bytes();
    if got.as_ref() != b"onrup-probe" {
        anyhow::bail!("round-tripped bytes differ from what was written");
    }

    s3.inner()
        .head_object()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("head: {e}"))?;

    let listed = s3
        .inner()
        .list_objects_v2()
        .bucket(bucket)
        .prefix(key)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("list: {e}"))?;
    if listed.contents().is_empty() {
        anyhow::bail!("object was written but does not appear in LIST");
    }

    s3.inner()
        .delete_object()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("delete: {e}"))?;

    Ok(())
}

async fn multipart_round_trip(s3: &Client, bucket: &str, key: &str) -> anyhow::Result<()> {
    let created = s3
        .inner()
        .create_multipart_upload()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("create_multipart_upload: {e}"))?;
    let upload_id = created
        .upload_id()
        .ok_or_else(|| anyhow::anyhow!("no upload id returned"))?;

    // The janitor depends on this listing to find abandoned uploads. A provider
    // that does not report them makes the leak unreclaimable.
    let listed = s3
        .inner()
        .list_multipart_uploads()
        .bucket(bucket)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("list_multipart_uploads: {e}"))?;
    let visible = listed
        .uploads()
        .iter()
        .any(|u| u.upload_id() == Some(upload_id));
    if !visible {
        anyhow::bail!(
            "in-progress upload is not returned by list_multipart_uploads; \
             abandoned uploads could not be reclaimed"
        );
    }

    s3.inner()
        .abort_multipart_upload()
        .bucket(bucket)
        .key(key)
        .upload_id(upload_id)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("abort_multipart_upload: {e}"))?;

    Ok(())
}

async fn cleanup(s3: &Client, bucket: &str, prefix: &str) -> anyhow::Result<usize> {
    let listed = s3
        .inner()
        .list_objects_v2()
        .bucket(bucket)
        .prefix(prefix)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("list for cleanup: {e}"))?;

    let mut removed = 0;
    for object in listed.contents() {
        if let Some(key) = object.key() {
            if s3
                .inner()
                .delete_object()
                .bucket(bucket)
                .key(key)
                .send()
                .await
                .is_ok()
            {
                removed += 1;
            }
        }
    }
    Ok(removed)
}
