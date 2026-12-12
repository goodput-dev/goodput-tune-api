//! Train-orchestrator. Drives the Run + Instance FSM end-to-end:
//!
//! 1. Match worker — claims `q_match_run`, picks the cheapest acceptable offer
//!    via `onrup_marketplaces::scoring`, enqueues `q_provision_instance`.
//! 2. Provision worker — claims `q_provision_instance`, calls the marketplace
//!    adapter's `create_instance` with a rendered onstart, stamps the marketplace
//!    handle on the instance row.
//! 3. Heartbeat watcher — periodic sweep: instances whose heartbeat went silent
//!    flip to `Lost` and are queued for destruction.
//!
//! See `docs/training.md` and `docs/state-machines.md`.

use std::sync::Arc;
use std::time::Duration;

use clap::Args as ClapArgs;
use onrup_core::contracts::{MatchRunPayload, ProvisionPayload};
use onrup_core::operations::OperationState;
use onrup_storage::{client::Config as S3Config, Client as S3Client};

use crate::cmds::progress::{emit_for_instance, emit_run, Progress};
use onrup_db::pool::connect;
use onrup_db::queue::{tables, Queue};
use onrup_marketplaces::{
    registry::{build_registry, Registry},
    types::{InstanceSpec, OfferFilter},
};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, ClapArgs)]
#[allow(clippy::struct_field_names)]
pub struct Args {
    /// Stale-heartbeat threshold (seconds) before an instance is marked Lost.
    #[arg(long, default_value_t = 90)]
    pub heartbeat_stale_seconds: i64,

    /// Interval between heartbeat watcher sweeps (seconds).
    #[arg(long, default_value_t = 15)]
    pub watcher_interval_seconds: u64,

    /// Interval between match/provision worker polls (seconds).
    #[arg(long, default_value_t = 2)]
    pub worker_interval_seconds: u64,
}

// MatchRunPayload / ProvisionPayload now live in `onrup_core::contracts`
// so the API can enqueue work this orchestrator understands.

pub async fn run(a: Args) -> anyhow::Result<()> {
    let pool = connect(&std::env::var("DATABASE_URL")?).await?;
    let registry = Arc::new(build_registry(&[])?);
    let claimed_by = worker_id("train-orch");
    // Built once and shared: progress events are appended from all three loops.
    let s3 = Arc::new(S3Client::new(S3Config::from_env()?).await?);

    tokio::try_join!(
        match_loop(
            pool.clone(),
            registry.clone(),
            s3.clone(),
            claimed_by.clone(),
            a.worker_interval_seconds
        ),
        provision_loop(
            pool.clone(),
            registry.clone(),
            s3.clone(),
            claimed_by.clone(),
            a.worker_interval_seconds
        ),
        watcher_loop(
            pool.clone(),
            s3.clone(),
            a.heartbeat_stale_seconds,
            a.watcher_interval_seconds
        ),
    )?;
    Ok(())
}

// ---------- match loop ----------

async fn match_loop(
    pool: PgPool,
    registry: Arc<Registry>,
    s3: Arc<S3Client>,
    claimed_by: String,
    interval_seconds: u64,
) -> anyhow::Result<()> {
    let q = Queue::<MatchRunPayload>::new(pool.clone(), tables::MATCH_RUN);
    let provision_q = Queue::<ProvisionPayload>::new(pool.clone(), tables::PROVISION_INSTANCE);
    let mut ticker = tokio::time::interval(Duration::from_secs(interval_seconds));
    loop {
        ticker.tick().await;
        match q.claim(&claimed_by).await {
            Ok(Some(job)) => {
                let job_id = job.id;
                emit_run(
                    &pool,
                    &s3,
                    job.payload.run_id,
                    Progress::new(OperationState::Running, "Matching")
                        .message("selecting the cheapest acceptable GPU offer"),
                )
                .await;

                match match_one(&pool, &registry, &s3, &job.payload, &provision_q).await {
                    Ok(()) => {
                        if let Err(err) = q.complete(job_id).await {
                            tracing::error!(?err, "complete match_run failed");
                        }
                    }
                    Err(err) => {
                        tracing::warn!(?err, run_id = %job.payload.run_id, "match failed; retrying");
                        // Still Running, not Failed: the job is retried, and
                        // reporting a terminal state here would tell a watcher
                        // the run had ended when it had not.
                        emit_run(
                            &pool,
                            &s3,
                            job.payload.run_id,
                            Progress::new(OperationState::Running, "Matching")
                                .message(format!("no offer yet, retrying: {err}")),
                        )
                        .await;
                        let _ = q
                            .fail(job_id, &err.to_string(), Duration::from_mins(1))
                            .await;
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                tracing::error!(?err, "match-loop claim failed");
            }
        }
    }
}

async fn match_one(
    pool: &PgPool,
    registry: &Registry,
    s3: &S3Client,
    payload: &MatchRunPayload,
    provision_q: &Queue<ProvisionPayload>,
) -> anyhow::Result<()> {
    let blacklist = load_blacklist(pool).await?;
    let offers = gather_offers(registry, &payload.gpu_class).await;
    let chosen = pick_offer(&offers, &blacklist)?;

    // Insert instance row in Requested state.
    let instance_id = Uuid::now_v7();
    onrup_db::instances::insert(
        pool,
        onrup_db::instances::NewInstance {
            id: instance_id,
            state: "Requested",
            marketplace_id: &chosen.marketplace,
            gpu_class: &payload.gpu_class,
            dph_cents: i32::try_from(chosen.dph_cents)
                .map_err(|_| anyhow::anyhow!("offer price exceeds i32"))?,
            max_lifetime_seconds: i32::try_from(payload.max_lifetime_seconds)
                .map_err(|_| anyhow::anyhow!("max lifetime exceeds i32"))?,
            parent_kind: "run",
            parent_id: payload.run_id,
        },
    )
    .await?;

    // Bind the chosen instance + transition Run to Matching → Provisioning.
    sqlx::query(
        r"
        UPDATE runs SET state = 'Provisioning', instance_id = $2 WHERE id = $1
        ",
    )
    .bind(payload.run_id)
    .bind(instance_id)
    .execute(pool)
    .await?;

    // Enqueue provision.
    let provision = ProvisionPayload {
        run_id: payload.run_id,
        instance_id,
        marketplace_id: chosen.marketplace.clone(),
        offer_id: chosen.offer_id.clone(),
        dph_cents: chosen.dph_cents,
        onstart: render_onstart(payload, instance_id, &chosen.marketplace),
        image: default_train_image().into(),
        disk_gb: 100,
        label: format!("onrup-run-{}", payload.run_id),
        max_lifetime_seconds: payload.max_lifetime_seconds,
    };
    provision_q.enqueue(&provision, None).await?;
    emit_run(
        pool,
        s3,
        payload.run_id,
        Progress::new(OperationState::Running, "Provisioning").message(format!(
            "matched {} on {} at {}¢/hour; provisioning",
            payload.gpu_class, chosen.marketplace, chosen.dph_cents
        )),
    )
    .await;
    tracing::info!(
        run_id = %payload.run_id,
        instance_id = %instance_id,
        marketplace = chosen.marketplace,
        offer_id = chosen.offer_id,
        dph_cents = chosen.dph_cents,
        "matched run to offer"
    );
    Ok(())
}

async fn gather_offers(
    registry: &Registry,
    gpu_class: &str,
) -> Vec<onrup_marketplaces::types::Offer> {
    let mut all = Vec::new();
    for (id, mp) in registry {
        match mp.list_offers(OfferFilter::default()).await {
            Ok(mut offers) => {
                offers.retain(|o| o.gpu_class == gpu_class && !o.rented);
                all.extend(offers);
            }
            Err(err) => {
                tracing::warn!(marketplace = id, ?err, "list_offers failed");
            }
        }
    }
    all
}

#[derive(Debug, Clone)]
pub struct BlacklistEntry {
    pub marketplace: String,
    pub host_id: String,
}

async fn load_blacklist(pool: &PgPool) -> anyhow::Result<Vec<BlacklistEntry>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT marketplace_id, host_id FROM host_blacklist \
         WHERE expires_at IS NULL OR expires_at > now()",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    Ok(rows
        .into_iter()
        .map(|(m, h)| BlacklistEntry {
            marketplace: m,
            host_id: h,
        })
        .collect())
}

/// Stable per-process worker id used for `claimed_by`. The PID makes it unique
/// across roles co-located in `all-in-one`; the prefix makes it scannable in
/// logs.
pub fn worker_id(prefix: &str) -> String {
    format!("{prefix}-{}", std::process::id())
}

/// Pick the cheapest acceptable offer that isn't on the blacklist.
pub fn pick_offer<'a>(
    offers: &'a [onrup_marketplaces::types::Offer],
    blacklist: &[BlacklistEntry],
) -> anyhow::Result<&'a onrup_marketplaces::types::Offer> {
    let mut candidates: Vec<&onrup_marketplaces::types::Offer> = offers
        .iter()
        .filter(|o| !o.rented)
        .filter(|o| {
            !blacklist
                .iter()
                .any(|b| b.marketplace == o.marketplace && b.host_id == o.host_id)
        })
        .filter(|o| o.reliability >= 0.95)
        .filter(|o| o.dlperf >= 10.0)
        .collect();
    candidates.sort_by_key(|o| o.dph_cents);
    candidates
        .first()
        .copied()
        .ok_or_else(|| anyhow::anyhow!("no acceptable offers (have {} total)", offers.len()))
}

fn default_train_image() -> &'static str {
    // v0.1 baseline. Templates may override; orchestrator picks per-template image
    // later. For now we ship a one-size-fits-most fine-tuning image.
    "onrup/train:0.1.0"
}

fn render_onstart(payload: &MatchRunPayload, instance_id: Uuid, marketplace: &str) -> String {
    // Simplified — production orchestrator renders Tera templates from
    // `templates/onstart/<variant>.sh.tera`. Here we ship a minimal one-liner
    // that downloads the agent + execs it with the right env.
    format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
export ONRUP_RUN_ID="{run_id}"
export ONRUP_INSTANCE_ID="{instance_id}"
export ONRUP_TEMPLATE_ID="{template_id}"
export ONRUP_MARKETPLACE="{marketplace}"
export ONRUP_MAX_LIFETIME_SECONDS="{max_life}"
aws s3 cp "s3://onrup/admin/agent/latest/onrup-agent" /usr/local/bin/onrup-agent
chmod +x /usr/local/bin/onrup-agent
/usr/local/bin/onrup-agent run --mode train --trainer-cmd "python -m axolotl.cli.train"
"#,
        run_id = payload.run_id,
        instance_id = instance_id,
        template_id = payload.template_id,
        marketplace = marketplace,
        max_life = payload.max_lifetime_seconds,
    )
}

// ---------- provision loop ----------

async fn provision_loop(
    pool: PgPool,
    registry: Arc<Registry>,
    s3: Arc<S3Client>,
    claimed_by: String,
    interval_seconds: u64,
) -> anyhow::Result<()> {
    let q = Queue::<ProvisionPayload>::new(pool.clone(), tables::PROVISION_INSTANCE);
    let mut ticker = tokio::time::interval(Duration::from_secs(interval_seconds));
    loop {
        ticker.tick().await;
        match q.claim(&claimed_by).await {
            Ok(Some(job)) => {
                let job_id = job.id;
                match provision_one(&pool, &registry, &s3, &job.payload).await {
                    Ok(()) => {
                        if let Err(err) = q.complete(job_id).await {
                            tracing::error!(?err, "complete provision failed");
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            ?err,
                            instance_id = %job.payload.instance_id,
                            "provision failed; retrying"
                        );
                        let _ = q
                            .fail(job_id, &err.to_string(), Duration::from_mins(2))
                            .await;
                    }
                }
            }
            Ok(None) => {}
            Err(err) => tracing::error!(?err, "provision-loop claim failed"),
        }
    }
}

async fn provision_one(
    pool: &PgPool,
    registry: &Registry,
    s3: &S3Client,
    payload: &ProvisionPayload,
) -> anyhow::Result<()> {
    let mp = registry.get(&payload.marketplace_id).ok_or_else(|| {
        anyhow::anyhow!("no adapter for marketplace `{}`", payload.marketplace_id)
    })?;
    let spec = InstanceSpec {
        image: payload.image.clone(),
        disk_gb: payload.disk_gb,
        onstart: payload.onstart.clone(),
        env: std::collections::BTreeMap::default(),
        label: payload.label.clone(),
        max_lifetime_seconds: payload.max_lifetime_seconds,
    };
    let handle = mp.create_instance(&payload.offer_id, &spec).await?;
    onrup_db::instances::set_marketplace_handle(
        pool,
        payload.instance_id,
        &handle.marketplace_instance_id,
        None,
    )
    .await?;
    onrup_db::instances::set_state(pool, payload.instance_id, "Bid").await?;
    emit_run(
        pool,
        s3,
        payload.run_id,
        Progress::new(OperationState::Running, "Provisioning")
            .message("instance requested from the provider; waiting for it to boot"),
    )
    .await;
    tracing::info!(
        instance_id = %payload.instance_id,
        marketplace = payload.marketplace_id,
        marketplace_instance_id = handle.marketplace_instance_id,
        "instance provisioned"
    );
    Ok(())
}

// ---------- heartbeat watcher ----------

async fn watcher_loop(
    pool: PgPool,
    s3: Arc<S3Client>,
    heartbeat_stale_seconds: i64,
    interval_seconds: u64,
) -> anyhow::Result<()> {
    let mut ticker = tokio::time::interval(Duration::from_secs(interval_seconds));
    loop {
        ticker.tick().await;
        match onrup_db::instances::stale_live(&pool, heartbeat_stale_seconds).await {
            Ok(rows) => {
                for row in rows {
                    if let Err(err) = onrup_db::instances::set_state(&pool, row.id, "Lost").await {
                        tracing::error!(?err, instance_id = %row.id, "mark Lost failed");
                    } else {
                        // A lost instance is terminal for the run: the box went
                        // silent and nothing else will report on it.
                        emit_for_instance(
                            &pool,
                            &s3,
                            row.id,
                            Progress::new(OperationState::Failed, "Lost")
                                .message("the training instance stopped sending heartbeats"),
                        )
                        .await;
                        tracing::warn!(
                            instance_id = %row.id,
                            marketplace = row.marketplace_id,
                            "heartbeat gap exceeded; marked Lost"
                        );
                    }
                }
            }
            Err(err) => tracing::error!(?err, "stale_live query failed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use onrup_marketplaces::types::Offer;
    use time::OffsetDateTime;

    fn offer(marketplace: &str, host: &str, dph: u32, reliability: f32, dlperf: f32) -> Offer {
        Offer {
            marketplace: marketplace.into(),
            offer_id: format!("{marketplace}-{host}"),
            host_id: host.into(),
            gpu_class: "rtx-4090-24g".into(),
            region: "us".into(),
            dph_cents: dph,
            reliability,
            dlperf,
            inet_down_mbps: 1500,
            inet_up_mbps: 300,
            pcie_bw_gbps: 16.0,
            cuda_vers: "12.4".into(),
            disk_space_gb: 100,
            rented: false,
            interruptible: false,
            static_ip: true,
            observed_at: OffsetDateTime::now_utc(),
        }
    }

    #[test]
    fn pick_offer_chooses_cheapest_acceptable() {
        let offers = vec![
            offer("mock", "h1", 50, 0.99, 35.0),
            offer("mock", "h2", 30, 0.99, 35.0),
            offer("mock", "h3", 25, 0.99, 35.0),
        ];
        let chosen = pick_offer(&offers, &[]).unwrap();
        assert_eq!(chosen.host_id, "h3");
        assert_eq!(chosen.dph_cents, 25);
    }

    #[test]
    fn pick_offer_skips_blacklisted_host() {
        let offers = vec![
            offer("mock", "h1", 25, 0.99, 35.0),
            offer("mock", "h2", 30, 0.99, 35.0),
        ];
        let bl = vec![BlacklistEntry {
            marketplace: "mock".into(),
            host_id: "h1".into(),
        }];
        let chosen = pick_offer(&offers, &bl).unwrap();
        assert_eq!(chosen.host_id, "h2");
    }

    #[test]
    fn pick_offer_rejects_low_reliability() {
        let offers = vec![offer("mock", "h1", 25, 0.5, 35.0)];
        assert!(pick_offer(&offers, &[]).is_err());
    }

    #[test]
    fn pick_offer_rejects_low_dlperf() {
        let offers = vec![offer("mock", "h1", 25, 0.99, 5.0)];
        assert!(pick_offer(&offers, &[]).is_err());
    }

    #[test]
    fn pick_offer_empty_input_errors() {
        assert!(pick_offer(&[], &[]).is_err());
    }
}
