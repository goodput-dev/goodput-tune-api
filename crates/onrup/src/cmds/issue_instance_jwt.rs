//! `onrup issue-instance-jwt` — emit an instance JWT bound to a single
//! (tenant, instance, parent_kind, parent_id). Used by smoke tests and ops
//! tools that need to spawn a `onrup-agent` outside the orchestrator path.

use clap::Args as ClapArgs;
use onrup_api::auth::jwt::{issue_instance, JwtKeys};
use onrup_core::ids::TenantId;
use uuid::Uuid;

#[derive(Debug, ClapArgs)]
pub struct Args {
    #[arg(long)]
    pub tenant_id: String,
    #[arg(long)]
    pub instance_id: String,
    /// `run` or `pod`.
    #[arg(long)]
    pub parent_kind: String,
    #[arg(long)]
    pub parent_id: String,
    /// Lifetime carried into `exp` (the helper adds a 30 min slack).
    #[arg(long, default_value_t = 600)]
    pub max_lifetime_seconds: i64,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let keys = JwtKeys::from_env().map_err(|e| {
        anyhow::anyhow!("JWT_SIGNING_KEY missing or invalid ({e}); run `onrup api-init` first")
    })?;
    let tenant_id: TenantId = a
        .tenant_id
        .parse()
        .map_err(|e| anyhow::anyhow!("tenant_id must be a UUID ({e})"))?;
    let _instance_uuid: Uuid = a
        .instance_id
        .parse()
        .map_err(|e| anyhow::anyhow!("instance_id must be a UUID ({e})"))?;
    let _parent_uuid: Uuid = a
        .parent_id
        .parse()
        .map_err(|e| anyhow::anyhow!("parent_id must be a UUID ({e})"))?;
    if a.parent_kind != "run" && a.parent_kind != "pod" {
        anyhow::bail!("parent_kind must be 'run' or 'pod'");
    }
    let token = issue_instance(
        &keys,
        tenant_id,
        &a.instance_id,
        &a.parent_kind,
        &a.parent_id,
        a.max_lifetime_seconds,
    )?;
    println!("{token}");
    Ok(())
}
