//! Contracts shared between the API and the background workers.
//!
//! These payload shapes used to live inside `onrup/src/cmds/train_orchestrator.rs`.
//! A binary crate cannot be imported, so the API had no way to enqueue work the
//! orchestrator would understand — which is a large part of why no HTTP route
//! ever reached the training path. Keeping them here makes the queue contract a
//! compile-time agreement between producer and consumer instead of two
//! hand-copied structs that drift.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Payload of a `q_match_run` job. The matcher resolves it into an offer +
/// instance row + onward `q_provision_instance` job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchRunPayload {
    pub run_id: Uuid,
    pub tenant_id: Uuid,
    pub gpu_class: String,
    pub template_id: String,
    pub max_lifetime_seconds: u32,
}

/// Payload of a `q_provision_instance` job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvisionPayload {
    pub run_id: Uuid,
    pub instance_id: Uuid,
    pub marketplace_id: String,
    pub offer_id: String,
    pub dph_cents: u32,
    pub onstart: String,
    pub image: String,
    pub disk_gb: u32,
    pub label: String,
    pub max_lifetime_seconds: u32,
}
