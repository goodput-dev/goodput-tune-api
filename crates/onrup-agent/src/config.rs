//! Agent configuration. All inputs come from env vars set by the
//! orchestrator-rendered onstart script, plus the CLI flags.

use anyhow::Context;
use onrup_core::ids::{DeploymentId, RunId, TenantId};
use uuid::Uuid;

use crate::{Mode, RunArgs};

#[derive(Debug, Clone)]
#[allow(dead_code)] // parent_kind is written by callers for future use.
pub struct AgentConfig {
    pub mode: Mode,
    pub trainer_cmd: String,
    pub instance_id: Uuid,
    pub tenant_id: TenantId,
    pub parent_kind: ParentKind,
    pub run_id: Option<RunId>,
    pub deployment_id: Option<DeploymentId>,
    pub heartbeat_url: String,
    pub instance_jwt: String,
    pub vast_api_key: Option<String>,
    pub vast_container_id: Option<String>,
    pub max_lifetime_seconds: u64,
    pub log_prefix: String,
    pub metric_prefix: String,
    pub stop_flag_key: String,
    pub bucket: String,
}

#[derive(Debug, Clone, Copy)]
pub enum ParentKind {
    Run,
    Pod,
}

impl ParentKind {
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            ParentKind::Run => "run",
            ParentKind::Pod => "pod",
        }
    }
}

impl AgentConfig {
    pub fn from_env(args: &RunArgs) -> anyhow::Result<Self> {
        let instance_id: Uuid = env("ONRUP_INSTANCE_ID")?
            .parse()
            .context("ONRUP_INSTANCE_ID must be a UUID")?;
        let tenant_id: TenantId = env("ONRUP_TENANT_ID")?
            .parse()
            .context("ONRUP_TENANT_ID must be a UUID")?;
        let heartbeat_url = env("ONRUP_HEARTBEAT_URL")?;
        let instance_jwt = env("ONRUP_INSTANCE_JWT")?;
        let bucket =
            std::env::var("ONRUP_BUCKET").unwrap_or_else(|_| onrup_storage::paths::BUCKET.into());
        let max_lifetime_seconds = args
            .max_lifetime_seconds
            .or_else(|| {
                std::env::var("ONRUP_MAX_LIFETIME_SECONDS")
                    .ok()
                    .and_then(|s| s.parse().ok())
            })
            .unwrap_or(900);

        let (parent_kind, run_id, deployment_id, log_prefix, metric_prefix, stop_flag_key) =
            match args.mode {
                Mode::Train => {
                    let r: RunId = env("ONRUP_RUN_ID")?.parse().context("ONRUP_RUN_ID")?;
                    let log = onrup_storage::paths::run_logs_prefix(&tenant_id, &r);
                    let metric = onrup_storage::paths::run_metrics_prefix(&tenant_id, &r);
                    let stop = onrup_storage::paths::run_control_stop_flag(&tenant_id, &r);
                    (ParentKind::Run, Some(r), None, log, metric, stop)
                }
                Mode::Serve => {
                    let d: DeploymentId = env("ONRUP_DEPLOYMENT_ID")?
                        .parse()
                        .context("ONRUP_DEPLOYMENT_ID")?;
                    let replica =
                        std::env::var("ONRUP_REPLICA_ID").unwrap_or_else(|_| "default".into());
                    let log = onrup_storage::paths::deployment_replica_logs_prefix(
                        &tenant_id, &d, &replica,
                    );
                    let metric =
                        onrup_storage::paths::deployment_access_logs_prefix(&tenant_id, &d);
                    let stop = format!(
                        "{}control/drain.flag",
                        onrup_storage::paths::deployment_weights_prefix(&tenant_id, &d)
                            .trim_end_matches("weights/")
                    );
                    (ParentKind::Pod, None, Some(d), log, metric, stop)
                }
            };

        Ok(Self {
            mode: args.mode,
            trainer_cmd: args.trainer_cmd.clone(),
            instance_id,
            tenant_id,
            parent_kind,
            run_id,
            deployment_id,
            heartbeat_url,
            instance_jwt,
            vast_api_key: std::env::var("VAST_API_KEY").ok(),
            vast_container_id: std::env::var("VAST_CONTAINER_ID").ok(),
            max_lifetime_seconds,
            log_prefix,
            metric_prefix,
            stop_flag_key,
            bucket,
        })
    }
}

fn env(name: &str) -> anyhow::Result<String> {
    std::env::var(name).with_context(|| format!("env var {name} is required"))
}
