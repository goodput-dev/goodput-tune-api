//! Canonical path builders. Mirror `docs/object-storage.md`.
//!
//! All onrup object storage lives in one bucket (`onrup`) with two top-level
//! prefixes:
//! - `admin/` — operator data (GPU snapshots, forecasts, reconciliation, blacklist).
//! - `tenants/<tenant_id>/` — per-tenant data (datasets, runs, deployments).
//!
//! Path builders return keys that already include the appropriate prefix.

use onrup_core::ids::{DatasetId, DeploymentId, RunId, TenantId};
use time::OffsetDateTime;

/// The single bucket that holds all onrup object storage.
pub const BUCKET: &str = "onrup";

/// Top-level prefix for operator data.
pub const ADMIN_PREFIX: &str = "admin/";

/// Compute the top-level prefix for a tenant's data.
pub fn tenant_prefix(tenant_id: &TenantId) -> String {
    format!("tenants/{tenant_id}/")
}

// --- tenant prefixes ---

pub fn dataset_raw_prefix(t: &TenantId, d: &DatasetId) -> String {
    format!("{}datasets/{d}/raw/", tenant_prefix(t))
}
pub fn dataset_validated_prefix(t: &TenantId, d: &DatasetId, format: &str) -> String {
    format!("{}datasets/{d}/validated/{format}/", tenant_prefix(t))
}
pub fn dataset_validation_report(t: &TenantId, d: &DatasetId) -> String {
    format!("{}datasets/{d}/validated/_report.json", tenant_prefix(t))
}

// --- data assets (browser-uploaded training / evaluation bundles) ---

pub fn data_asset_prefix(t: &TenantId, d: &DatasetId) -> String {
    format!("{}data-assets/{d}/", tenant_prefix(t))
}
/// Upload session manifest. Holds the S3 multipart upload id and the declared
/// asset metadata so any API replica can serve a resume or completion for an
/// upload another replica started.
pub fn data_asset_upload_manifest(t: &TenantId, d: &DatasetId) -> String {
    format!("{}upload.json", data_asset_prefix(t, d))
}
/// Final object the browser's parts are assembled into.
pub fn data_asset_object(t: &TenantId, d: &DatasetId, file_name: &str) -> String {
    format!("{}source/{file_name}", data_asset_prefix(t, d))
}
/// Signed intent manifest written once the upload completes.
pub fn data_asset_intent(t: &TenantId, d: &DatasetId) -> String {
    format!("{}intent.json", data_asset_prefix(t, d))
}

pub fn run_config_prefix(t: &TenantId, r: &RunId) -> String {
    format!("{}runs/{r}/config/", tenant_prefix(t))
}
pub fn run_checkpoints_prefix(t: &TenantId, r: &RunId) -> String {
    format!("{}runs/{r}/checkpoints/", tenant_prefix(t))
}
pub fn run_logs_prefix(t: &TenantId, r: &RunId) -> String {
    format!("{}runs/{r}/logs/", tenant_prefix(t))
}
pub fn run_metrics_prefix(t: &TenantId, r: &RunId) -> String {
    format!("{}runs/{r}/metrics/", tenant_prefix(t))
}
pub fn run_weights_final_prefix(t: &TenantId, r: &RunId) -> String {
    format!("{}runs/{r}/weights/final/", tenant_prefix(t))
}
pub fn run_publication_card(t: &TenantId, r: &RunId, p: &onrup_core::ids::PublicationId) -> String {
    format!("{}runs/{r}/publications/{p}/README.md", tenant_prefix(t))
}
pub fn run_control_stop_flag(t: &TenantId, r: &RunId) -> String {
    format!("{}runs/{r}/control/stop.flag", tenant_prefix(t))
}

pub fn deployment_weights_prefix(t: &TenantId, d: &DeploymentId) -> String {
    format!("{}serving/{d}/weights/", tenant_prefix(t))
}
pub fn deployment_replica_logs_prefix(t: &TenantId, d: &DeploymentId, replica_id: &str) -> String {
    format!("{}serving/{d}/replica-logs/{replica_id}/", tenant_prefix(t))
}
pub fn deployment_access_logs_prefix(t: &TenantId, d: &DeploymentId) -> String {
    format!("{}serving/{d}/access-logs/", tenant_prefix(t))
}

// --- admin prefixes ---

pub fn gpu_snapshot_path(marketplace: &str, t: OffsetDateTime) -> String {
    format!(
        "{ADMIN_PREFIX}gpu-snapshots/{marketplace}/{:04}/{:02}/{:02}/{:02}.parquet",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour()
    )
}
pub fn gpu_snapshots_prefix(marketplace: &str) -> String {
    format!("{ADMIN_PREFIX}gpu-snapshots/{marketplace}/")
}
pub fn gpu_features_path(marketplace: &str, window: &str, gpu_class: &str) -> String {
    format!("{ADMIN_PREFIX}gpu-features/{marketplace}/{window}/{gpu_class}.parquet")
}
pub fn gpu_features_blended_path(window: &str, gpu_class: &str) -> String {
    format!("{ADMIN_PREFIX}gpu-features/_blended/{window}/{gpu_class}.parquet")
}
pub fn forecast_path(marketplace: &str, run_at: OffsetDateTime, gpu_class: &str) -> String {
    let stamp = run_at
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "unknown".into());
    format!("{ADMIN_PREFIX}forecasts/{marketplace}/{stamp}/{gpu_class}.parquet")
}
pub fn forecast_blended_path(run_at: OffsetDateTime, gpu_class: &str) -> String {
    let stamp = run_at
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "unknown".into());
    format!("{ADMIN_PREFIX}forecasts/_blended/{stamp}/{gpu_class}.parquet")
}
pub fn reconciliation_path(date: time::Date) -> String {
    format!("{ADMIN_PREFIX}reconciliation/{date}.parquet")
}
pub fn host_blacklist_json() -> String {
    format!("{ADMIN_PREFIX}blacklist/hosts.json")
}
pub fn agent_binary_prefix() -> String {
    format!("{ADMIN_PREFIX}agent/latest/")
}
pub fn template_stats_runs_path(t: OffsetDateTime) -> String {
    format!(
        "{ADMIN_PREFIX}template-stats/runs/{:04}/{:02}/{:02}/{:02}.parquet",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour()
    )
}
pub fn template_stats_serving_path(t: OffsetDateTime) -> String {
    format!(
        "{ADMIN_PREFIX}template-stats/serving/{:04}/{:02}/{:02}/{:02}.parquet",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour()
    )
}
pub fn audit_log_path(date: time::Date) -> String {
    format!(
        "{ADMIN_PREFIX}audit/{:04}/{:02}/{:02}.parquet",
        date.year(),
        u8::from(date.month()),
        date.day(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tenant() -> TenantId {
        TenantId::new()
    }

    #[test]
    fn admin_paths_start_with_admin_prefix() {
        let now = OffsetDateTime::now_utc();
        assert!(gpu_snapshot_path("vast", now).starts_with(ADMIN_PREFIX));
        assert!(gpu_snapshots_prefix("vast").starts_with(ADMIN_PREFIX));
        assert!(gpu_features_path("vast", "hour", "rtx-4090-24g").starts_with(ADMIN_PREFIX));
        assert!(forecast_path("vast", now, "rtx-4090-24g").starts_with(ADMIN_PREFIX));
        assert!(reconciliation_path(now.date()).starts_with(ADMIN_PREFIX));
        assert!(host_blacklist_json().starts_with(ADMIN_PREFIX));
        assert!(agent_binary_prefix().starts_with(ADMIN_PREFIX));
    }

    #[test]
    fn tenant_paths_start_with_tenant_prefix() {
        let t = sample_tenant();
        let d = DatasetId::new();
        let r = RunId::new();
        let dep = DeploymentId::new();
        let prefix = tenant_prefix(&t);

        assert!(dataset_raw_prefix(&t, &d).starts_with(&prefix));
        assert!(dataset_validated_prefix(&t, &d, "sft-chatml").starts_with(&prefix));
        assert!(dataset_validation_report(&t, &d).starts_with(&prefix));
        assert!(run_config_prefix(&t, &r).starts_with(&prefix));
        assert!(run_checkpoints_prefix(&t, &r).starts_with(&prefix));
        assert!(run_logs_prefix(&t, &r).starts_with(&prefix));
        assert!(run_weights_final_prefix(&t, &r).starts_with(&prefix));
        assert!(deployment_weights_prefix(&t, &dep).starts_with(&prefix));
        assert!(deployment_access_logs_prefix(&t, &dep).starts_with(&prefix));
    }

    #[test]
    fn paths_never_start_with_slash() {
        let t = sample_tenant();
        let d = DatasetId::new();
        let now = OffsetDateTime::now_utc();
        assert!(!dataset_raw_prefix(&t, &d).starts_with('/'));
        assert!(!gpu_snapshot_path("vast", now).starts_with('/'));
    }
}
