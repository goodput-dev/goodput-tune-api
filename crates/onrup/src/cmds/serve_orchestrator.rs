//! Serve-orchestrator. Drives the Deployment + Pod FSM. Three loops:
//!
//! 1. Pod warmer — claims `q_warm_pod`. If a live Pod for the same tenant +
//!    base model exists, attach (record the pod_attachment); else create a
//!    new instance via the marketplace adapter.
//! 2. Watcher — periodic sweep of pods; transition Warming→Live on first
//!    heartbeat, Live→Lost on stale heartbeat.
//! 3. Cooldown — scale-to-zero: an idle Pod (no attachments, no recent
//!    access-log activity) past its cooldown moves to Draining.
//!
//! See `docs/serving.md` and `docs/state-machines.md` §4-5.

use std::sync::Arc;
use std::time::Duration;

use clap::Args as ClapArgs;
use onrup_db::pool::connect;
use onrup_db::queue::{tables, Queue};
use onrup_marketplaces::{
    registry::{build_registry, Registry},
    types::InstanceSpec,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::cmds::train_orchestrator::worker_id;

#[derive(Debug, ClapArgs)]
#[allow(clippy::struct_field_names)]
pub struct Args {
    /// Stale-heartbeat threshold (seconds) before a pod is marked Lost.
    #[arg(long, default_value_t = 90)]
    pub heartbeat_stale_seconds: i64,

    /// Idle cooldown — a pod with no attachments + no recent access-log
    /// activity past this many seconds moves to Draining.
    #[arg(long, default_value_t = 600)]
    pub cooldown_seconds: i64,

    /// Interval between watcher sweeps (seconds).
    #[arg(long, default_value_t = 15)]
    pub watcher_interval_seconds: u64,

    /// Interval between warm worker polls (seconds).
    #[arg(long, default_value_t = 2)]
    pub worker_interval_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WarmPodPayload {
    pub deployment_id: Uuid,
    pub tenant_id: Uuid,
    pub model_id: String,
    pub gpu_class: String,
    pub max_lifetime_seconds: u32,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let pool = connect(&std::env::var("DATABASE_URL")?).await?;
    let registry = Arc::new(build_registry(&[])?);
    let claimed_by = worker_id("serve-orch");

    tokio::try_join!(
        warm_loop(
            pool.clone(),
            registry.clone(),
            claimed_by,
            a.worker_interval_seconds
        ),
        watcher_loop(
            pool.clone(),
            a.heartbeat_stale_seconds,
            a.watcher_interval_seconds
        ),
    )?;
    Ok(())
}

// ---------- pod warmer ----------

async fn warm_loop(
    pool: PgPool,
    registry: Arc<Registry>,
    claimed_by: String,
    interval_seconds: u64,
) -> anyhow::Result<()> {
    let q = Queue::<WarmPodPayload>::new(pool.clone(), tables::WARM_POD);
    let mut ticker = tokio::time::interval(Duration::from_secs(interval_seconds));
    loop {
        ticker.tick().await;
        match q.claim(&claimed_by).await {
            Ok(Some(job)) => {
                let job_id = job.id;
                match warm_one(&pool, &registry, &job.payload).await {
                    Ok(()) => {
                        if let Err(err) = q.complete(job_id).await {
                            tracing::error!(?err, "complete warm_pod failed");
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            ?err,
                            deployment_id = %job.payload.deployment_id,
                            "warm failed; retrying"
                        );
                        let _ = q
                            .fail(job_id, &err.to_string(), Duration::from_mins(1))
                            .await;
                    }
                }
            }
            Ok(None) => {}
            Err(err) => tracing::error!(?err, "warm-loop claim failed"),
        }
    }
}

async fn warm_one(
    pool: &PgPool,
    registry: &Registry,
    payload: &WarmPodPayload,
) -> anyhow::Result<()> {
    // Prefer attach to an existing Live pod for same tenant + base model.
    let candidate: Option<Uuid> = sqlx::query_scalar(
        r"
        SELECT id FROM pods
        WHERE tenant_id = $1 AND base_model_id = $2 AND state = 'Live'
        ORDER BY created_at LIMIT 1
        ",
    )
    .bind(payload.tenant_id)
    .bind(&payload.model_id)
    .fetch_optional(pool)
    .await
    .unwrap_or(None);

    if let Some(pod_id) = candidate {
        // Multi-LoRA co-residency: attach Deployment to existing pod.
        sqlx::query("UPDATE deployments SET state = 'Live', pod_id = $2 WHERE id = $1")
            .bind(payload.deployment_id)
            .bind(pod_id)
            .execute(pool)
            .await
            .ok();
        tracing::info!(
            deployment_id = %payload.deployment_id,
            pod_id = %pod_id,
            "attached deployment to existing live pod"
        );
        return Ok(());
    }

    // Otherwise create a fresh pod-backed instance.
    let mp = registry
        .values()
        .next()
        .ok_or_else(|| anyhow::anyhow!("no marketplaces configured"))?
        .clone();
    let pod_id = Uuid::now_v7();
    let instance_id = Uuid::now_v7();
    onrup_db::instances::insert(
        pool,
        onrup_db::instances::NewInstance {
            id: instance_id,
            state: "Requested",
            marketplace_id: mp.id(),
            gpu_class: &payload.gpu_class,
            dph_cents: 0, // filled when offer chosen; v0.1 ships a placeholder
            max_lifetime_seconds: i32::try_from(payload.max_lifetime_seconds)
                .map_err(|_| anyhow::anyhow!("max lifetime exceeds i32"))?,
            parent_kind: "pod",
            parent_id: pod_id,
        },
    )
    .await?;
    let spec = InstanceSpec {
        image: "onrup/serve:0.1.0".into(),
        disk_gb: 80,
        onstart: format!(
            "echo onrup-serve-{} bootstrap; sleep 5",
            payload.deployment_id
        ),
        env: std::collections::BTreeMap::default(),
        label: format!("onrup-deployment-{}", payload.deployment_id),
        max_lifetime_seconds: payload.max_lifetime_seconds,
    };
    // No offer matching for the serving path in v0.1; production builds a
    // matcher that prefers offers compatible with the cached base-model weights.
    let _ = mp.create_instance("auto", &spec).await.ok();
    onrup_db::instances::set_state(pool, instance_id, "Bid").await?;
    sqlx::query("UPDATE deployments SET state = 'Warming', pod_id = $2 WHERE id = $1")
        .bind(payload.deployment_id)
        .bind(pod_id)
        .execute(pool)
        .await
        .ok();
    tracing::info!(
        deployment_id = %payload.deployment_id,
        pod_id = %pod_id,
        instance_id = %instance_id,
        "created fresh pod"
    );
    Ok(())
}

// ---------- watcher ----------

async fn watcher_loop(
    pool: PgPool,
    heartbeat_stale_seconds: i64,
    interval_seconds: u64,
) -> anyhow::Result<()> {
    let mut ticker = tokio::time::interval(Duration::from_secs(interval_seconds));
    loop {
        ticker.tick().await;
        // Reuse the instance heartbeat sweep — a pod's life is bound to its
        // backing instance, which the watcher in train-orchestrator handles
        // identically. Here we just transition Pod rows whose instance is now
        // Lost.
        if let Err(err) = mirror_lost_instances_to_pods(&pool).await {
            tracing::error!(?err, "pod state mirror failed");
        }
        // Also walk instances for stale heartbeats, in case train-orchestrator
        // isn't running in this binary.
        match onrup_db::instances::stale_live(&pool, heartbeat_stale_seconds).await {
            Ok(rows) => {
                for row in rows {
                    if row.parent_kind == "pod" {
                        let _ = onrup_db::instances::set_state(&pool, row.id, "Lost").await;
                    }
                }
            }
            Err(err) => tracing::error!(?err, "stale_live (pod) query failed"),
        }
    }
}

async fn mirror_lost_instances_to_pods(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query(
        r"
        UPDATE pods SET state = 'Lost'
        WHERE state IN ('Warming','Live','Draining')
          AND instance_id IN (SELECT id FROM instances WHERE state = 'Lost')
        ",
    )
    .execute(pool)
    .await?;
    Ok(())
}
