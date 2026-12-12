//! Pure offer-scoring function. Hard-floor reject, weighted score for survivors.
//! See `docs/gpu-availability.md` and `docs/marketplaces.md`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::types::Offer;

/// Hard-floor thresholds. Any field below floor → reject offer outright.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Floors {
    pub reliability: Option<f32>,
    pub dlperf: Option<f32>,
    pub inet_down_mbps: Option<u32>,
    pub inet_up_mbps: Option<u32>,
    pub pcie_bw_gbps: Option<f32>,
    pub cuda_vers: Option<String>,
    pub disk_space_gb: Option<u32>,
    pub rented: Option<bool>,
    pub interruptible: Option<bool>,
}

/// Scoring policy. Two floor sets (training is laxer than serving) plus weights.
#[derive(Debug, Clone, Default)]
pub struct ScoringConfig {
    pub training_floors: Floors,
    pub serving_floors: Floors,
    pub weights: BTreeMap<String, f32>,
}

/// Per-host blacklist. Keyed by `(marketplace, host_id)`.
#[derive(Debug, Clone, Default)]
pub struct Blacklist {
    pub entries: Vec<BlacklistEntry>,
}

#[derive(Debug, Clone)]
pub struct BlacklistEntry {
    pub marketplace: String,
    pub host_id: String,
    pub expires_at: Option<OffsetDateTime>,
}

impl Blacklist {
    pub fn contains(&self, marketplace: &str, host_id: &str, now: OffsetDateTime) -> bool {
        self.entries.iter().any(|e| {
            e.marketplace == marketplace
                && e.host_id == host_id
                && e.expires_at.is_none_or(|exp| exp > now)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoreMode {
    Training,
    Serving,
}

/// Score an offer. Returns `None` if any hard floor fails. `Some(score)`
/// for survivors — higher is better.
///
/// The function is pure: same inputs always yield the same output.
pub fn score_offer(
    offer: &Offer,
    config: &ScoringConfig,
    blacklist: &Blacklist,
    mode: ScoreMode,
) -> Option<f32> {
    if blacklist.contains(&offer.marketplace, &offer.host_id, offer.observed_at) {
        return None;
    }

    let floors = match mode {
        ScoreMode::Training => &config.training_floors,
        ScoreMode::Serving => &config.serving_floors,
    };

    if !passes_floors(offer, floors) {
        return None;
    }

    Some(weighted_score(offer, &config.weights))
}

fn passes_floors(o: &Offer, f: &Floors) -> bool {
    if let Some(min) = f.reliability {
        if o.reliability < min {
            return false;
        }
    }
    if let Some(min) = f.dlperf {
        if o.dlperf < min {
            return false;
        }
    }
    if let Some(min) = f.inet_down_mbps {
        if o.inet_down_mbps < min {
            return false;
        }
    }
    if let Some(min) = f.inet_up_mbps {
        if o.inet_up_mbps < min {
            return false;
        }
    }
    if let Some(min) = f.pcie_bw_gbps {
        if o.pcie_bw_gbps < min {
            return false;
        }
    }
    if let Some(req) = &f.cuda_vers {
        if !cuda_at_least(&o.cuda_vers, req) {
            return false;
        }
    }
    if let Some(min) = f.disk_space_gb {
        if o.disk_space_gb < min {
            return false;
        }
    }
    if let Some(want) = f.rented {
        if o.rented != want {
            return false;
        }
    }
    if let Some(want) = f.interruptible {
        if o.interruptible != want {
            return false;
        }
    }
    true
}

/// Compute the weighted score for survivors. Higher is better.
///
/// Weights follow `docs/gpu-availability.md`:
/// - Positive weights: reliability (0..1), normalised dlperf, normalised
///   inet_down/up, normalised pcie_bw.
/// - Negative weight on dph (cheaper is better).
/// - Negative recent_failure_penalty is applied externally; pure scoring
///   doesn't see the failure history.
fn weighted_score(o: &Offer, w: &BTreeMap<String, f32>) -> f32 {
    let pull = |k: &str| -> f32 { w.get(k).copied().unwrap_or(0.0) };

    let reliability = pull("reliability") * o.reliability;
    let dlperf = pull("dlperf") * (o.dlperf / 100.0).clamp(0.0, 1.0);
    let inet_down = pull("inet_down") * f32_from_u32(o.inet_down_mbps.min(5000)) / 5000.0;
    let inet_up = pull("inet_up") * f32_from_u32(o.inet_up_mbps.min(1000)) / 1000.0;
    let pcie = pull("pcie_bw") * (o.pcie_bw_gbps.min(32.0) / 32.0);

    // Price preference. Use a soft floor of 50¢/h to avoid divide-by-zero;
    // matchmaking shouldn't *prefer* sub-cent offers, so cap below.
    let dph_floor = 50.0_f32;
    let dph_ratio = f32_from_u32(o.dph_cents) / dph_floor;
    let dph_term = pull("dph") * dph_ratio;

    reliability + dlperf + inet_down + inet_up + pcie + dph_term
}

fn f32_from_u32(n: u32) -> f32 {
    // Acceptable precision loss for our magnitudes; values cap at 5000 above.
    n as f32
}

/// Compare CUDA versions by major.minor numeric ordering.
/// "12.4" >= "12.4" → true. "12.3" >= "12.4" → false.
fn cuda_at_least(have: &str, need: &str) -> bool {
    fn parse(s: &str) -> (u32, u32) {
        let mut parts = s.split('.');
        let major: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
        let minor: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
        (major, minor)
    }
    parse(have) >= parse(need)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baseline_offer() -> Offer {
        Offer {
            marketplace: "vast".into(),
            offer_id: "o-1".into(),
            host_id: "h-1".into(),
            gpu_class: "rtx-4090-24g".into(),
            region: "us-east".into(),
            dph_cents: 29,
            reliability: 0.99,
            dlperf: 35.0,
            inet_down_mbps: 1000,
            inet_up_mbps: 200,
            pcie_bw_gbps: 16.0,
            cuda_vers: "12.4".into(),
            disk_space_gb: 100,
            rented: false,
            interruptible: false,
            static_ip: true,
            observed_at: OffsetDateTime::now_utc(),
        }
    }

    fn training_config() -> ScoringConfig {
        let mut w = BTreeMap::new();
        w.insert("reliability".into(), 0.20);
        w.insert("dlperf".into(), 0.25);
        w.insert("inet_down".into(), 0.15);
        w.insert("inet_up".into(), 0.05);
        w.insert("pcie_bw".into(), 0.15);
        w.insert("dph".into(), -0.30);
        ScoringConfig {
            training_floors: Floors {
                reliability: Some(0.98),
                dlperf: Some(0.0),
                inet_down_mbps: Some(500),
                inet_up_mbps: Some(100),
                pcie_bw_gbps: Some(12.0),
                cuda_vers: Some("12.4".into()),
                disk_space_gb: Some(80),
                rented: Some(false),
                interruptible: None,
            },
            serving_floors: Floors {
                reliability: Some(0.99),
                inet_down_mbps: Some(1000),
                pcie_bw_gbps: Some(16.0),
                interruptible: Some(false),
                ..Default::default()
            },
            weights: w,
        }
    }

    #[test]
    fn good_offer_scores_positive() {
        let cfg = training_config();
        let o = baseline_offer();
        let score = score_offer(&o, &cfg, &Blacklist::default(), ScoreMode::Training);
        assert!(score.is_some(), "good offer should pass floors");
        assert!(score.unwrap() > 0.0);
    }

    #[test]
    fn rejects_below_reliability_floor() {
        let cfg = training_config();
        let mut o = baseline_offer();
        o.reliability = 0.95;
        assert!(score_offer(&o, &cfg, &Blacklist::default(), ScoreMode::Training).is_none());
    }

    #[test]
    fn rejects_slow_inet() {
        let cfg = training_config();
        let mut o = baseline_offer();
        o.inet_down_mbps = 100;
        assert!(score_offer(&o, &cfg, &Blacklist::default(), ScoreMode::Training).is_none());
    }

    #[test]
    fn rejects_old_cuda() {
        let cfg = training_config();
        let mut o = baseline_offer();
        o.cuda_vers = "12.0".into();
        assert!(score_offer(&o, &cfg, &Blacklist::default(), ScoreMode::Training).is_none());
    }

    #[test]
    fn rejects_rented() {
        let cfg = training_config();
        let mut o = baseline_offer();
        o.rented = true;
        assert!(score_offer(&o, &cfg, &Blacklist::default(), ScoreMode::Training).is_none());
    }

    #[test]
    fn serving_rejects_interruptible() {
        let cfg = training_config();
        let mut o = baseline_offer();
        o.interruptible = true;
        // Training is unrestricted on interruptible…
        assert!(score_offer(&o, &cfg, &Blacklist::default(), ScoreMode::Training).is_some());
        // …but serving rejects.
        assert!(score_offer(&o, &cfg, &Blacklist::default(), ScoreMode::Serving).is_none());
    }

    #[test]
    fn blacklist_excludes() {
        let cfg = training_config();
        let o = baseline_offer();
        let bl = Blacklist {
            entries: vec![BlacklistEntry {
                marketplace: "vast".into(),
                host_id: "h-1".into(),
                expires_at: None,
            }],
        };
        assert!(score_offer(&o, &cfg, &bl, ScoreMode::Training).is_none());
    }

    #[test]
    fn cheaper_offer_scores_higher() {
        let cfg = training_config();
        let mut a = baseline_offer();
        let mut b = baseline_offer();
        a.dph_cents = 17;
        a.host_id = "a".into();
        b.dph_cents = 50;
        b.host_id = "b".into();
        let sa = score_offer(&a, &cfg, &Blacklist::default(), ScoreMode::Training).unwrap();
        let sb = score_offer(&b, &cfg, &Blacklist::default(), ScoreMode::Training).unwrap();
        assert!(sa > sb, "cheaper offer should score higher: {sa} vs {sb}");
    }
}
