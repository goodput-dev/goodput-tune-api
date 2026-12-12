//! `VastMarketplace` — Vast.ai HTTP API client.
//!
//! Documented surface: `bundles/` (offers), `asks/` (create), `instances/`
//! (list owned, destroy), and the daily charges report (invoice).
//!
//! Auth: `VAST_API_KEY` passed as a Bearer token. Construction is fallible
//! when the key is missing — local-dev should fall back to MockMarketplace.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::Deserialize;
use time::OffsetDateTime;

use crate::adapter::Marketplace;
use crate::types::{
    InstanceSpec, Invoice, InvoiceLine, MarketplaceInstanceHandle, Offer, OfferFilter,
};

const DEFAULT_BASE_URL: &str = "https://console.vast.ai/api/v0";

#[derive(Debug, Clone)]
pub struct VastConfig {
    pub api_key: String,
    pub base_url: String,
}

impl VastConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        let api_key = std::env::var("VAST_API_KEY").map_err(|_| {
            anyhow::anyhow!("VAST_API_KEY not set; cannot use the Vast.ai marketplace")
        })?;
        let base_url =
            std::env::var("VAST_API_BASE_URL").unwrap_or_else(|_| DEFAULT_BASE_URL.to_string());
        Ok(Self { api_key, base_url })
    }
}

pub struct VastMarketplace {
    cfg: VastConfig,
    http: reqwest::Client,
}

impl VastMarketplace {
    pub fn new(cfg: VastConfig) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()?;
        Ok(Self { cfg, http })
    }

    fn auth_header(&self) -> String {
        format!("Bearer {}", self.cfg.api_key)
    }

    fn url(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.cfg.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }
}

// --- Wire types we deserialize from the Vast.ai API. The actual API has
//     many more fields; we only map the ones we score on. ---

#[allow(dead_code)] // some fields surface in M6/M7 (machine_id for ssh, direct_port_count for direct mode)
#[derive(Debug, Deserialize)]
struct VastOffer {
    id: u64,
    machine_id: u64,
    gpu_name: String,
    geolocation: Option<String>,
    dph_total: f32, // dollars per hour
    reliability2: Option<f32>,
    dlperf: Option<f32>,
    inet_down: Option<f32>, // Mbps
    inet_up: Option<f32>,   // Mbps
    pcie_bw: Option<f32>,   // GB/s
    cuda_max_good: Option<f32>,
    disk_space: Option<f32>, // GB
    rented: Option<bool>,
    bundle_type: Option<String>, // "interruptible" | …
    direct_port_count: Option<u32>,
    static_ip: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct VastBundlesResp {
    offers: Vec<VastOffer>,
}

#[allow(dead_code)] // machine_id surfaces in M6 once we cross-reference instances ↔ blacklist.
#[derive(Debug, Deserialize)]
struct VastInstance {
    id: u64,
    machine_id: u64,
    #[serde(default)]
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
struct VastInstancesResp {
    instances: Vec<VastInstance>,
}

/// Hard prefix every onrup-managed Vast instance carries in its label. The
/// adapter refuses to destroy any instance whose label does not start with
/// this prefix — a safety net for shared accounts where non-onrup work is
/// running in parallel.
pub const ONRUP_LABEL_PREFIX: &str = "onrup";

/// Pure helper. `Some(&label)` if it identifies a onrup-managed instance;
/// `None` otherwise. Exported so callers can ask the same question without
/// touching the API.
pub fn is_onrup_label(label: Option<&str>) -> bool {
    label.is_some_and(|label| label.starts_with(ONRUP_LABEL_PREFIX))
}

/// Map a Vast `gpu_name` like `"RTX 4090"` to one of our canonical
/// `gpu_classes.yml` ids. Unrecognised mappings return None — the offer is
/// dropped.
fn canonical_gpu_class(name: &str) -> Option<&'static str> {
    let n = name.trim().to_uppercase();
    let n = n.as_str();
    let mapped = match n {
        "RTX 3080" | "RTX 3080 TI" => "rtx-3080-12g",
        "RTX 4000 ADA" => "rtx-4000-ada-20g",
        "L4" => "l4-24g",
        "RTX 3090" | "RTX 3090 TI" => "rtx-3090-24g",
        "RTX 4090" => "rtx-4090-24g",
        "A40" => "a40-48g",
        "RTX 6000ADA" | "RTX 6000 ADA" | "RTX A6000ADA" => "rtx-6000-ada-48g",
        "L40S" => "l40s-48g",
        "A6000" | "RTX A6000" => "a6000-48g",
        "A100 PCIE" | "A100 SXM" if false => "a100-40g", // unreachable; placeholder
        "A100 PCIE" | "A100 SXM" => "a100-80g",          // default A100 → 80g
        "H100 SXM" | "H100 PCIE" | "H100 NVL" => "h100-80g",
        "H200" | "H200 SXM" => "h200-141g",
        // Legacy + Ada variants that show up in the cheap tier.
        "TESLA V100" | "TESLA V100-SXM2-16GB" => "v100-16g",
        "TESLA V100-SXM2-32GB" => "v100-32g",
        "RTX 5090" => "rtx-5090-32g",
        "RTX PRO 6000 WS" => "rtx-pro-6000-ws-96g",
        _ => return None,
    };
    Some(mapped)
}

#[async_trait]
impl Marketplace for VastMarketplace {
    fn id(&self) -> &'static str {
        "vast"
    }

    async fn list_offers(&self, filter: OfferFilter) -> anyhow::Result<Vec<Offer>> {
        // Vast.ai `bundles/` accepts a JSON-encoded query in the `q` param.
        // Restrict to offers that are actually `rentable:true` — the response
        // also contains `rented:false` rows whose `rentable` is false (host
        // disabled, machine unverified, etc.) and PUT /asks/{id}/ on those
        // returns `no_such_ask` 400s. We learned this the hard way during the
        // Phase D smoke against the live API.
        let mut q = serde_json::json!({
            "rented": {"eq": false},
            "rentable": {"eq": true},
            "verified": {},
            "external": {},
            "type": "on-demand",
        });
        if filter.on_demand_only {
            q["type"] = serde_json::Value::String("on-demand".into());
        }
        let url = self.url("bundles/");
        let resp = self
            .http
            .get(&url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header())
            .query(&[("q", q.to_string())])
            .send()
            .await?
            .error_for_status()?;
        let body: VastBundlesResp = resp.json().await?;
        let now = OffsetDateTime::now_utc();
        let want: Option<Vec<String>> = if filter.gpu_classes.is_empty() {
            None
        } else {
            Some(filter.gpu_classes.iter().map(|c| c.0.clone()).collect())
        };

        let offers = body
            .offers
            .into_iter()
            .filter_map(|o| {
                let gpu_class = canonical_gpu_class(&o.gpu_name)?;
                if let Some(w) = &want {
                    if !w.iter().any(|c| c == gpu_class) {
                        return None;
                    }
                }
                let dph_cents = (o.dph_total * 100.0).round().clamp(1.0, 100_000.0) as u32;
                Some(Offer {
                    marketplace: "vast".into(),
                    offer_id: o.id.to_string(),
                    host_id: o.machine_id.to_string(),
                    gpu_class: gpu_class.to_string(),
                    region: o.geolocation.unwrap_or_default(),
                    dph_cents,
                    reliability: o.reliability2.unwrap_or(0.0),
                    dlperf: o.dlperf.unwrap_or(0.0),
                    inet_down_mbps: o.inet_down.map_or(0, |v| v as u32),
                    inet_up_mbps: o.inet_up.map_or(0, |v| v as u32),
                    pcie_bw_gbps: o.pcie_bw.unwrap_or(0.0),
                    cuda_vers: o
                        .cuda_max_good
                        .map(|v| format!("{v:.1}"))
                        .unwrap_or_default(),
                    disk_space_gb: o.disk_space.map_or(0, |v| v as u32),
                    rented: o.rented.unwrap_or(false),
                    interruptible: matches!(o.bundle_type.as_deref(), Some("interruptible")),
                    static_ip: o.static_ip.unwrap_or(false),
                    observed_at: now,
                })
            })
            .collect();
        Ok(offers)
    }

    async fn create_instance(
        &self,
        offer_id: &str,
        spec: &InstanceSpec,
    ) -> anyhow::Result<MarketplaceInstanceHandle> {
        // Safety: every Vast instance onrup creates must carry the onrup
        // label prefix. The destroy path relies on this label to tell our
        // instances apart from anything else running on the account.
        if !spec.label.starts_with(ONRUP_LABEL_PREFIX) {
            anyhow::bail!(
                "refusing to create vast instance whose label does not start with `{ONRUP_LABEL_PREFIX}` \
                 (got `{}`)",
                spec.label
            );
        }
        // Vast: PUT /asks/{id}/ with a JSON payload.
        let url = self.url(&format!("asks/{offer_id}/"));
        let env_pairs: BTreeMap<&str, &str> = spec
            .env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let payload = serde_json::json!({
            "client_id": "me",
            "image": spec.image,
            "disk": spec.disk_gb,
            "label": spec.label,
            "onstart": spec.onstart,
            "env": env_pairs,
            "use_jupyter_lab": false,
            // "ssh" (not "ssh_direc") is the Vast runtype that wraps the
            // container CMD with our onstart. Empirically "ssh_direc" causes
            // onstart to be skipped on the pytorch/pytorch base image.
            "runtype": "ssh",
        });
        let resp = self
            .http
            .put(&url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header())
            .json(&payload)
            .send()
            .await?
            .error_for_status()?;
        #[derive(Deserialize)]
        struct CreateResp {
            new_contract: u64,
        }
        let body: CreateResp = resp.json().await?;
        Ok(MarketplaceInstanceHandle {
            marketplace: "vast".into(),
            marketplace_instance_id: body.new_contract.to_string(),
        })
    }

    async fn destroy_instance(&self, h: &MarketplaceInstanceHandle) -> anyhow::Result<()> {
        // Safety: GET the instance first, refuse if its label doesn't carry
        // the onrup prefix. This is the last line of defence against
        // mass-destruction bugs on shared accounts; the orchestrator + janitor
        // also filter by label upstream, but it's worth re-checking here.
        let list_url = self.url("instances/");
        let resp = self
            .http
            .get(&list_url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header())
            .send()
            .await?
            .error_for_status()?;
        let body: VastInstancesResp = resp.json().await?;
        let found = body
            .instances
            .iter()
            .find(|i| i.id.to_string() == h.marketplace_instance_id);
        let Some(found) = found else {
            // Either already destroyed or never existed; treat as success — the
            // janitor will reconcile.
            tracing::info!(
                instance_id = h.marketplace_instance_id,
                "destroy_instance: not found on Vast (already gone?)"
            );
            return Ok(());
        };
        if !is_onrup_label(found.label.as_deref()) {
            anyhow::bail!(
                "refusing to destroy vast instance {} whose label `{}` does not start with `{ONRUP_LABEL_PREFIX}`",
                found.id,
                found.label.as_deref().unwrap_or("<none>")
            );
        }
        let url = self.url(&format!("instances/{}/", h.marketplace_instance_id));
        self.http
            .delete(&url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header())
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    async fn list_owned_instances(&self) -> anyhow::Result<Vec<MarketplaceInstanceHandle>> {
        let url = self.url("instances/");
        let resp = self
            .http
            .get(&url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header())
            .send()
            .await?
            .error_for_status()?;
        let body: VastInstancesResp = resp.json().await?;
        // Only return instances whose label carries the onrup prefix. Any
        // non-onrup instance on the account stays invisible to the janitor +
        // billing + orchestrators, so we cannot accidentally act on it.
        Ok(body
            .instances
            .into_iter()
            .filter(|i| is_onrup_label(i.label.as_deref()))
            .map(|i| MarketplaceInstanceHandle {
                marketplace: "vast".into(),
                marketplace_instance_id: i.id.to_string(),
            })
            .collect())
    }

    async fn fetch_invoice(&self, date: time::Date) -> anyhow::Result<Invoice> {
        // Vast.ai's billing endpoint returns recent charges; we filter to the
        // requested date and map to our normalized shape. The exact response
        // shape varies by account; we accept any rows whose `timestamp` falls
        // within the requested date and ignore anything we can't parse.
        let url = self.url("users/current/invoices/");
        let resp = self
            .http
            .get(&url)
            .header(reqwest::header::AUTHORIZATION, self.auth_header())
            .send()
            .await?
            .error_for_status()?;
        #[derive(Deserialize)]
        struct VastInvoiceRow {
            #[serde(default)]
            instance_id: Option<u64>,
            #[serde(default)]
            host_id: Option<u64>,
            #[serde(default)]
            timestamp: Option<f64>,
            #[serde(default)]
            seconds: Option<f64>,
            #[serde(default)]
            amount: Option<f64>,
        }
        #[derive(Deserialize)]
        struct VastInvoiceResp {
            #[serde(default)]
            invoices: Vec<VastInvoiceRow>,
        }
        let body: VastInvoiceResp = resp
            .json()
            .await
            .unwrap_or(VastInvoiceResp { invoices: vec![] });

        let day_start = date
            .with_time(time::Time::MIDNIGHT)
            .assume_utc()
            .unix_timestamp() as f64;
        let day_end = day_start + 86_400.0;
        let lines = body
            .invoices
            .into_iter()
            .filter(|r| {
                r.timestamp
                    .is_some_and(|timestamp| timestamp >= day_start && timestamp < day_end)
            })
            .filter_map(|r| {
                let instance_id = r.instance_id?;
                let host_id = r.host_id.unwrap_or(0);
                let seconds = r.seconds.unwrap_or(0.0).max(0.0) as u64;
                let charge_cents = (r.amount.unwrap_or(0.0) * 100.0).round().max(0.0) as u32;
                Some(InvoiceLine {
                    marketplace_instance_id: instance_id.to_string(),
                    host_id: host_id.to_string(),
                    seconds_billed: seconds,
                    charge_cents,
                })
            })
            .collect();
        Ok(Invoice {
            marketplace: "vast".into(),
            date,
            lines,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_class_mapping() {
        assert_eq!(canonical_gpu_class("RTX 4090"), Some("rtx-4090-24g"));
        assert_eq!(canonical_gpu_class("h100 sxm"), Some("h100-80g"));
        assert_eq!(canonical_gpu_class("Tesla V100"), Some("v100-16g"));
        assert_eq!(canonical_gpu_class("RTX 5090"), Some("rtx-5090-32g"));
        assert_eq!(canonical_gpu_class("Tesla K80"), None);
    }

    #[test]
    fn url_join_handles_slashes() {
        let cfg = VastConfig {
            api_key: "k".into(),
            base_url: "https://console.vast.ai/api/v0/".into(),
        };
        let mp = VastMarketplace::new(cfg).unwrap();
        assert_eq!(
            mp.url("bundles/"),
            "https://console.vast.ai/api/v0/bundles/"
        );
        assert_eq!(
            mp.url("/instances/"),
            "https://console.vast.ai/api/v0/instances/"
        );
    }

    #[test]
    fn is_onrup_label_accepts_onrup_prefix() {
        assert!(is_onrup_label(Some("onrup")));
        assert!(is_onrup_label(Some("onrup-smoke-1234")));
        assert!(is_onrup_label(Some("onrup-run-abc")));
    }

    #[test]
    fn is_onrup_label_rejects_other_labels() {
        assert!(!is_onrup_label(None));
        assert!(!is_onrup_label(Some("")));
        assert!(!is_onrup_label(Some("rullur-builder:1781105558")));
        assert!(!is_onrup_label(Some("ONRUP-uppercase")));
        assert!(!is_onrup_label(Some("not-onrup")));
    }
}
