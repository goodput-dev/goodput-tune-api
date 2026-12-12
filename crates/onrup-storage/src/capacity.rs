//! Bucket capacity accounting.
//!
//! Hetzner Object Storage — onrup's production object store per
//! `docs/object-storage.md` — imposes **two independent hard ceilings** per
//! bucket:
//!
//! | Limit         | Hard ceiling | Plan | Provision | Cut over |
//! |---------------|-------------:|-----:|----------:|---------:|
//! | Objects       |   50,000,000 |  80% |       85% |      90% |
//! | Stored bytes  |       100 TB |  80% |       85% |      90% |
//!
//! At those limits the implied average object is exactly 2 MB
//! (`100e12 / 50e6`). Bytes are decimal TB — see [`MAX_BYTES_PER_BUCKET`]. The
//! consequence is the part that catches people out: **a workload whose objects
//! are materially smaller than 2 MB exhausts the object count long before the
//! byte capacity.** Compression makes that *worse*, not better, because it
//! reduces bytes while leaving object count untouched.
//!
//! onrup's log pipeline is exactly that shape — msgpack hot shards flush every
//! 30 seconds per stream, and a shard can be a few hundred bytes. What saves it
//! is that the shards are transient: `log-rollup` deletes consumed shards after
//! writing the hourly Parquet, and `recompactor` deletes those after the daily
//! roll-up. Steady-state object count is therefore bounded by retained
//! artefacts, not by run duration.
//!
//! Two things are *not* bounded and are what this module exists to surface:
//!
//! 1. **Incomplete multipart uploads.** An abandoned browser upload leaves
//!    stored parts that a normal object LIST does not return, yet they are
//!    billed and count against the account. `onrup storage-janitor` aborts them.
//! 2. **Anything with no reclamation path.** Every new object class must arrive
//!    with one, or it becomes a permanent floor under the object count.
//!
//! A LIST-based scan cannot see versions, delete markers, or incomplete
//! multipart uploads. Provider account totals remain the authority; treat these
//! numbers as the lower bound they are, and keep the 10% reserve.

/// Hard ceiling on objects in one Hetzner bucket.
pub const MAX_OBJECTS_PER_BUCKET: u64 = 50_000_000;

/// Hard ceiling on stored bytes in one Hetzner bucket (100 TB).
///
/// **Decimal** TB, not binary TiB. Two reasons: storage vendors quote decimal,
/// and it is the reading that makes the implied average come out at exactly
/// 2 MB (`100e12 / 50e6`), which is what the ceilings are designed around. It
/// is also ~10% smaller than the binary reading, so if the vendor did mean TiB
/// this errs toward alerting early — the correct direction for a hard ceiling.
pub const MAX_BYTES_PER_BUCKET: u64 = 100_000_000_000_000;

/// Fraction at which to start planning the next bucket.
pub const PLAN_THRESHOLD: f64 = 0.80;
/// Fraction at which the next bucket should be provisioned.
pub const PROVISION_THRESHOLD: f64 = 0.85;
/// Fraction at which to cut over writes.
pub const CUTOVER_THRESHOLD: f64 = 0.90;

/// What action the current utilisation calls for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CapacityAction {
    /// Below every threshold.
    Ok,
    /// Start planning the next bucket.
    Plan,
    /// Create the next bucket and grant it least-privilege access.
    Provision,
    /// Move writes to the next bucket now.
    CutOver,
}

/// An observed bucket measurement and what it implies.
#[derive(Debug, Clone, Copy)]
pub struct Utilisation {
    pub objects: u64,
    pub bytes: u64,
}

impl Utilisation {
    pub fn object_fraction(&self) -> f64 {
        self.objects as f64 / MAX_OBJECTS_PER_BUCKET as f64
    }

    pub fn byte_fraction(&self) -> f64 {
        self.bytes as f64 / MAX_BYTES_PER_BUCKET as f64
    }

    /// Mean object size, or `None` for an empty bucket.
    ///
    /// Compare against 2 MB: materially below it means object count is the
    /// binding constraint, and packing — not compression — is the remedy.
    pub fn mean_object_bytes(&self) -> Option<u64> {
        (self.objects > 0).then(|| self.bytes / self.objects)
    }

    /// Whether object count will be exhausted before byte capacity.
    pub fn object_count_is_binding(&self) -> bool {
        self.object_fraction() > self.byte_fraction()
    }

    /// The action implied by whichever ceiling is closer.
    ///
    /// Deliberately driven by the *worse* of the two: a bucket at 91% of its
    /// object ceiling needs cutting over regardless of how much byte headroom
    /// remains.
    pub fn action(&self) -> CapacityAction {
        let worst = self.object_fraction().max(self.byte_fraction());
        if worst >= CUTOVER_THRESHOLD {
            CapacityAction::CutOver
        } else if worst >= PROVISION_THRESHOLD {
            CapacityAction::Provision
        } else if worst >= PLAN_THRESHOLD {
            CapacityAction::Plan
        } else {
            CapacityAction::Ok
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_bucket_needs_nothing() {
        let u = Utilisation {
            objects: 0,
            bytes: 0,
        };
        assert_eq!(u.action(), CapacityAction::Ok);
        assert_eq!(u.mean_object_bytes(), None);
    }

    #[test]
    fn object_ceiling_triggers_cutover_despite_byte_headroom() {
        // The pathology this module exists for: 46M tiny objects is only 0.5%
        // of the byte ceiling but 92% of the object ceiling. Anything keyed on
        // bytes alone would report a healthy bucket about to hard-fail.
        let u = Utilisation {
            objects: 46_000_000,
            bytes: 512_000_000_000,
        };
        assert_eq!(u.action(), CapacityAction::CutOver);
        assert!(u.object_count_is_binding());
        assert!(u.byte_fraction() < 0.01);
    }

    #[test]
    fn byte_ceiling_triggers_cutover_despite_object_headroom() {
        // The mirror case: few large objects.
        let u = Utilisation {
            objects: 400_000,
            bytes: 95_000_000_000_000,
        };
        assert_eq!(u.action(), CapacityAction::CutOver);
        assert!(!u.object_count_is_binding());
    }

    #[test]
    fn thresholds_escalate_in_order() {
        let at = |fraction: f64| Utilisation {
            objects: (MAX_OBJECTS_PER_BUCKET as f64 * fraction) as u64,
            bytes: 0,
        };
        assert_eq!(at(0.79).action(), CapacityAction::Ok);
        assert_eq!(at(0.81).action(), CapacityAction::Plan);
        assert_eq!(at(0.86).action(), CapacityAction::Provision);
        assert_eq!(at(0.91).action(), CapacityAction::CutOver);
    }

    #[test]
    fn mean_object_size_reveals_the_packing_problem() {
        // 300-byte objects: ~7000x below the 2 MB the ceilings imply.
        let u = Utilisation {
            objects: 1_000_000,
            bytes: 300 * 1_000_000,
        };
        assert_eq!(u.mean_object_bytes(), Some(300));
        assert!(u.object_count_is_binding());
    }

    #[test]
    fn implied_average_at_the_ceilings_is_2mb() {
        // The two ceilings are designed around a 2 MB average object. This
        // coming out exact is what confirms the byte ceiling is decimal TB
        // rather than binary TiB; the binary reading yields 2,199,023.
        let implied = MAX_BYTES_PER_BUCKET / MAX_OBJECTS_PER_BUCKET;
        assert_eq!(implied, 2_000_000);
    }
}
