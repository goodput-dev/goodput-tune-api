//! Build a DataFusion `SessionContext` configured to read from the onrup
//! object-storage bucket. Works with any S3-compatible endpoint (MinIO,
//! Backblaze B2, AWS S3) — config is read from the standard `S3_*` env vars
//! via `onrup_storage::client::Config::from_env`.

use std::sync::Arc;

use anyhow::Context;
use datafusion::execution::object_store::ObjectStoreUrl;
use datafusion::prelude::{SessionConfig, SessionContext};
use object_store::aws::AmazonS3Builder;
use url::Url;

use onrup_storage::client::Config as S3Config;
use onrup_storage::paths;

/// Canonical URL used to register the onrup bucket in DataFusion's object
/// store registry. Tables built via `tables::*` reference this URL.
pub const BUCKET_URL: &str = "s3://onrup/";

/// Build a `SessionContext` with the onrup bucket registered. Reads S3
/// configuration from env via `S3Config::from_env`.
pub async fn build_context_from_env() -> anyhow::Result<SessionContext> {
    let cfg = S3Config::from_env().context("S3 config from env")?;
    build_context(&cfg).await
}

/// Build a `SessionContext` with the onrup bucket registered. The supplied
/// `S3Config` is used to construct an `AmazonS3` object store; HTTP is allowed
/// only when the endpoint is plaintext (MinIO local dev).
///
/// The session is configured with `listing_table_ignore_subdirectory = false`
/// so that hourly-partitioned rollups (`<prefix>YYYY/MM/DD/HH.parquet`) are
/// discovered when a caller registers `<prefix>` as a directory.
pub async fn build_context(cfg: &S3Config) -> anyhow::Result<SessionContext> {
    let mut config = SessionConfig::new();
    config
        .options_mut()
        .execution
        .listing_table_ignore_subdirectory = false;
    let ctx = SessionContext::new_with_config(config);
    let store = build_object_store(cfg)?;
    let store_url = ObjectStoreUrl::parse(BUCKET_URL).context("ObjectStoreUrl::parse")?;
    ctx.runtime_env()
        .register_object_store(store_url.as_ref(), Arc::new(store));
    Ok(ctx)
}

fn build_object_store(cfg: &S3Config) -> anyhow::Result<object_store::aws::AmazonS3> {
    let allow_http = cfg.endpoint.starts_with("http://");
    // Many S3-compatible providers (notably Backblaze B2 and MinIO) work
    // reliably with path-style ListBucket calls against the regional endpoint.
    // Virtual-hosted style requires DNS for `<bucket>.<endpoint>` to resolve
    // and can fail intermittently on B2. Path-style is universally supported,
    // so default to it regardless of the SDK's `force_path_style` setting.
    let builder = AmazonS3Builder::new()
        .with_bucket_name(paths::BUCKET)
        .with_region(&cfg.region)
        .with_endpoint(&cfg.endpoint)
        .with_access_key_id(&cfg.access_key)
        .with_secret_access_key(&cfg.secret_key)
        .with_allow_http(allow_http)
        .with_virtual_hosted_style_request(false);
    let store = builder.build().context("AmazonS3Builder::build")?;
    Ok(store)
}

/// Helper: build a full `s3://onrup/<key>` URL for `register_listing_table`.
pub fn s3_url(key: &str) -> anyhow::Result<Url> {
    Url::parse(&format!("{BUCKET_URL}{key}")).context("compose s3 url")
}
