//! Janitor — periodic orphan + stale + TTL sweep across every configured
//! marketplace.
//!
//! For each marketplace:
//!   live-in-DB = SELECT instances WHERE marketplace = m AND destroyed_at IS NULL
//!   live-remote = adapter.list_owned_instances()
//!
//!   orphan  (remote but not in DB) → destroy_instance
//!   lost    (DB row marked Lost)   → destroy_instance + set_destroyed
//!   ttl     (created > max_life)   → destroy_instance + set_destroyed

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use clap::Args as ClapArgs;
use onrup_db::pool::connect;
use onrup_marketplaces::registry::{build_registry, Registry};
use onrup_marketplaces::types::MarketplaceInstanceHandle;
use sqlx::PgPool;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Sweep interval (seconds).
    #[arg(long, default_value_t = 60)]
    pub interval_seconds: u64,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let pool = connect(&std::env::var("DATABASE_URL")?).await?;
    let registry = Arc::new(build_registry(&[])?);

    let mut ticker = tokio::time::interval(Duration::from_secs(a.interval_seconds));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        if let Err(err) = sweep(&pool, &registry).await {
            tracing::error!(?err, "janitor sweep failed");
        }
    }
}

async fn sweep(pool: &PgPool, registry: &Registry) -> anyhow::Result<()> {
    for (id, mp) in registry {
        let local = match onrup_db::instances::live_on_marketplace(pool, id).await {
            Ok(rows) => rows,
            Err(err) => {
                tracing::error!(marketplace = id, ?err, "live_on_marketplace failed");
                continue;
            }
        };
        let remote = match mp.list_owned_instances().await {
            Ok(rs) => rs,
            Err(err) => {
                tracing::warn!(marketplace = id, ?err, "list_owned_instances failed");
                continue;
            }
        };
        let actions = reconcile(&local, &remote);
        for action in actions {
            apply_action(pool, mp.as_ref(), action).await;
        }
    }
    Ok(())
}

/// Pure decision function — no I/O. Exposed for unit tests.
pub fn reconcile(
    local: &[onrup_db::instances::InstanceRow],
    remote: &[MarketplaceInstanceHandle],
) -> Vec<Action> {
    let local_remote_ids: HashSet<&str> = local
        .iter()
        .filter_map(|r| r.marketplace_instance_id.as_deref())
        .collect();
    let remote_ids: HashSet<&str> = remote
        .iter()
        .map(|h| h.marketplace_instance_id.as_str())
        .collect();
    let mut out = Vec::new();

    // 1. Orphans: in remote, not in local. Destroy on the marketplace.
    for h in remote {
        if !local_remote_ids.contains(h.marketplace_instance_id.as_str()) {
            out.push(Action::Orphan(h.clone()));
        }
    }

    // 2. Lost or TTL-expired: in local, marketplace handle known. Destroy.
    let now = time::OffsetDateTime::now_utc();
    for row in local {
        let Some(handle) = row.marketplace_instance_id.as_deref() else {
            continue;
        };
        if !remote_ids.contains(handle) {
            // Local row says alive but remote has no record — counts as Lost.
            out.push(Action::Lost(
                row.id,
                row.marketplace_id.clone(),
                handle.to_string(),
            ));
            continue;
        }
        if row.state == "Lost" {
            out.push(Action::Lost(
                row.id,
                row.marketplace_id.clone(),
                handle.to_string(),
            ));
            continue;
        }
        let age = (now - row.created_at).whole_seconds();
        if age > i64::from(row.max_lifetime_seconds) {
            out.push(Action::Ttl(
                row.id,
                row.marketplace_id.clone(),
                handle.to_string(),
            ));
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Orphan(MarketplaceInstanceHandle),
    Lost(uuid::Uuid, String, String),
    Ttl(uuid::Uuid, String, String),
}

async fn apply_action(
    pool: &PgPool,
    mp: &dyn onrup_marketplaces::adapter::Marketplace,
    action: Action,
) {
    match action {
        Action::Orphan(handle) => {
            if let Err(err) = mp.destroy_instance(&handle).await {
                tracing::warn!(?err, ?handle, "destroy orphan failed");
            } else {
                tracing::info!(?handle, "destroyed orphan");
            }
        }
        Action::Lost(id, marketplace, handle_id) => {
            let h = MarketplaceInstanceHandle {
                marketplace,
                marketplace_instance_id: handle_id,
            };
            if let Err(err) = mp.destroy_instance(&h).await {
                tracing::warn!(?err, instance_id = %id, "destroy lost failed");
            }
            let _ = onrup_db::instances::set_destroyed(pool, id, "Destroyed").await;
        }
        Action::Ttl(id, marketplace, handle_id) => {
            let h = MarketplaceInstanceHandle {
                marketplace,
                marketplace_instance_id: handle_id,
            };
            if let Err(err) = mp.destroy_instance(&h).await {
                tracing::warn!(?err, instance_id = %id, "destroy ttl failed");
            }
            let _ = onrup_db::instances::set_destroyed(pool, id, "Destroyed").await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use onrup_db::instances::InstanceRow;
    use time::OffsetDateTime;
    use uuid::Uuid;

    fn row(handle: Option<&str>, state: &str, age_seconds: i64) -> InstanceRow {
        InstanceRow {
            id: Uuid::now_v7(),
            state: state.into(),
            marketplace_id: "mock".into(),
            marketplace_instance_id: handle.map(str::to_string),
            marketplace_host_id: None,
            gpu_class: "rtx-4090-24g".into(),
            dph_cents: 25,
            max_lifetime_seconds: 900,
            parent_kind: "run".into(),
            parent_id: Uuid::now_v7(),
            created_at: OffsetDateTime::now_utc() - time::Duration::seconds(age_seconds),
            last_heartbeat_at: None,
            destroyed_at: None,
        }
    }

    fn handle(id: &str) -> MarketplaceInstanceHandle {
        MarketplaceInstanceHandle {
            marketplace: "mock".into(),
            marketplace_instance_id: id.into(),
        }
    }

    #[test]
    fn orphan_detected() {
        let local: Vec<InstanceRow> = vec![];
        let remote = vec![handle("a"), handle("b")];
        let actions = reconcile(&local, &remote);
        assert_eq!(actions.len(), 2);
        assert!(matches!(actions[0], Action::Orphan(_)));
    }

    #[test]
    fn lost_destroyed() {
        let local = vec![row(Some("a"), "Lost", 100)];
        let remote = vec![handle("a")];
        let actions = reconcile(&local, &remote);
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], Action::Lost(_, _, _)));
    }

    #[test]
    fn ttl_expired_destroyed() {
        let local = vec![row(Some("a"), "Live", 10_000)];
        let remote = vec![handle("a")];
        let actions = reconcile(&local, &remote);
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], Action::Ttl(_, _, _)));
    }

    #[test]
    fn live_within_ttl_left_alone() {
        let local = vec![row(Some("a"), "Live", 100)];
        let remote = vec![handle("a")];
        assert!(reconcile(&local, &remote).is_empty());
    }
}
