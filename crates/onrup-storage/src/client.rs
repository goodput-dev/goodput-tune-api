//! Configured `aws-sdk-s3` client. Used to construct tenant- or admin-scoped
//! wrappers; no direct read/write API exposed at this level.

use aws_credential_types::Credentials;
use aws_sdk_s3::config::Region;
use aws_sdk_s3::Client as AwsClient;

#[derive(Clone, Debug)]
pub struct Config {
    pub endpoint: String,
    pub region: String,
    pub access_key: String,
    pub secret_key: String,
    pub force_path_style: bool,
}

impl Config {
    /// Read object-storage configuration from the environment.
    ///
    /// Outside `ONRUP_ENV=local` every credential must be supplied explicitly.
    /// The MinIO defaults below exist so `docker compose up` works with no
    /// setup; silently falling back to them in production would point the
    /// control plane at a non-existent local endpoint with throwaway keys and
    /// only surface as a confusing per-request failure.
    pub fn from_env() -> anyhow::Result<Self> {
        let local = std::env::var("ONRUP_ENV").as_deref() == Ok("local");
        if !local {
            for key in ["S3_ENDPOINT", "S3_REGION", "S3_ACCESS_KEY", "S3_SECRET_KEY"] {
                if std::env::var(key).ok().is_none_or(|v| v.trim().is_empty()) {
                    anyhow::bail!(
                        "{key} is required when ONRUP_ENV is not `local` \
                         (refusing to fall back to the local MinIO defaults)"
                    );
                }
            }
        }

        Ok(Self {
            endpoint: std::env::var("S3_ENDPOINT")
                .unwrap_or_else(|_| "http://localhost:9000".into()),
            region: std::env::var("S3_REGION").unwrap_or_else(|_| "us-east-1".into()),
            access_key: std::env::var("S3_ACCESS_KEY").unwrap_or_else(|_| "onrup".into()),
            secret_key: std::env::var("S3_SECRET_KEY").unwrap_or_else(|_| "onruplocal".into()),
            force_path_style: std::env::var("S3_FORCE_PATH_STYLE")
                .map_or(true, |value| value == "true" || value == "1"),
        })
    }

    /// Preset for Backblaze B2. `region_id` is the B2 region identifier
    /// returned by `b2_authorize_account` (e.g. `us-west-000`,
    /// `us-west-004`, `eu-central-003`). The S3 endpoint is derived from it.
    pub fn backblaze_b2(region_id: &str, access_key: String, secret_key: String) -> Self {
        Self {
            endpoint: format!("https://s3.{region_id}.backblazeb2.com"),
            region: region_id.to_string(),
            access_key,
            secret_key,
            // B2 is virtual-hosted-style.
            force_path_style: false,
        }
    }
}

#[derive(Clone)]
pub struct Client {
    inner: AwsClient,
    cfg: Config,
}

impl Client {
    /// Build a client. Async because aws-config probes credentials.
    pub async fn new(cfg: Config) -> anyhow::Result<Self> {
        let creds = Credentials::new(&cfg.access_key, &cfg.secret_key, None, None, "static");
        let region = Region::new(cfg.region.clone());
        let s3_cfg = aws_sdk_s3::Config::builder()
            .endpoint_url(cfg.endpoint.clone())
            .region(region)
            .credentials_provider(creds)
            .force_path_style(cfg.force_path_style)
            .behavior_version_latest()
            .build();
        let inner = AwsClient::from_conf(s3_cfg);
        Ok(Self { inner, cfg })
    }

    pub fn inner(&self) -> &AwsClient {
        &self.inner
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Intentional partial debug — never expose access_key / secret_key.
        f.debug_struct("Client")
            .field("endpoint", &self.cfg.endpoint)
            .field("region", &self.cfg.region)
            .finish_non_exhaustive()
    }
}
