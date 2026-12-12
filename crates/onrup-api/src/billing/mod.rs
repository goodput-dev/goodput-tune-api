//! Commerce: entitlement, spend authorization, metering, Stripe webhooks.
//!
//! Stripe sits in the request path rather than behind an end-of-month export:
//! authorization resolves a Stripe-backed entitlement, paid work takes a cost
//! reservation *before* compute is leased, raw usage is written durably to
//! object storage, and an outbox delivers idempotent meter events. See
//! `docs/billing.md`.

pub mod outbox;
pub mod routes;
pub mod stripe;

use time::OffsetDateTime;

use onrup_core::ids::TenantId;
use onrup_db::billing::Entitlement;

use crate::error::ApiError;

/// How long a reservation holds headroom before the janitor expires it. Long
/// enough to cover a slow provider boot, short enough that a dead controller
/// does not strand a tenant's budget for a billing period.
pub const RESERVATION_TTL_MINUTES: i64 = 90;

/// Why a request for paid work was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpendDenial {
    /// Plan does not include compute at all.
    ComputeNotEntitled { plan_id: String },
    /// Subscription exists but is not in a payable state.
    SubscriptionNotCurrent { status: String },
    /// The reservation would cross the tenant's limit.
    LimitExceeded {
        limit_cents: i64,
        committed_cents: i64,
        requested_cents: i64,
    },
}

impl From<SpendDenial> for ApiError {
    fn from(denial: SpendDenial) -> Self {
        match denial {
            SpendDenial::ComputeNotEntitled { plan_id } => Self::BadRequest {
                code: "billing.compute_not_entitled".into(),
                message: "this plan does not include compute".into(),
                detail: serde_json::json!({"plan": plan_id}),
            },
            SpendDenial::SubscriptionNotCurrent { status } => Self::BadRequest {
                code: "billing.subscription_not_current".into(),
                message: "the subscription is not in a payable state".into(),
                detail: serde_json::json!({"status": status}),
            },
            SpendDenial::LimitExceeded {
                limit_cents,
                committed_cents,
                requested_cents,
            } => Self::BadRequest {
                code: "billing.spend_limit_exceeded".into(),
                message: "this would exceed the account spend limit".into(),
                detail: serde_json::json!({
                    "limit_cents": limit_cents,
                    "committed_cents": committed_cents,
                    "requested_cents": requested_cents,
                }),
            },
        }
    }
}

/// What a tenant has committed against its limit right now.
#[derive(Debug, Clone, Copy)]
pub struct Committed {
    pub reserved_cents: i64,
    pub settled_cents: i64,
}

impl Committed {
    pub fn total(self) -> i64 {
        self.reserved_cents.saturating_add(self.settled_cents)
    }
}

/// Decide whether `requested_cents` of new spend is permitted.
///
/// Open reservations count against the limit alongside settled spend. Counting
/// only settled spend would let a tenant start an unbounded number of
/// concurrent jobs — each individually under the limit, collectively far over
/// it — because nothing has been billed yet at the moment each one is checked.
pub fn authorize_spend(
    entitlement: &Entitlement,
    committed: Committed,
    requested_cents: i64,
) -> Result<(), SpendDenial> {
    if !entitlement.allows_compute {
        return Err(SpendDenial::ComputeNotEntitled {
            plan_id: entitlement.plan_id.clone(),
        });
    }
    if let Some(status) = entitlement.subscription_status.as_deref() {
        if !entitlement.subscription_is_current() {
            return Err(SpendDenial::SubscriptionNotCurrent {
                status: status.to_string(),
            });
        }
    }
    if committed.total().saturating_add(requested_cents) > entitlement.spend_limit_cents {
        return Err(SpendDenial::LimitExceeded {
            limit_cents: entitlement.spend_limit_cents,
            committed_cents: committed.total(),
            requested_cents,
        });
    }
    Ok(())
}

/// Resolve entitlement, check the limit, and take a reservation in one step.
///
/// Every path that leases paid compute must go through this. Returns the
/// reservation whose id the caller records on the workload intent, so the
/// settle/release step can find it again.
///
/// # Errors
/// Returns a `billing.*` [`ApiError`] when the spend is not authorized, or an
/// internal error if the database is unreachable.
pub async fn reserve_for_workload(
    conn: &mut sqlx::PgConnection,
    tenant_id: TenantId,
    purpose: &str,
    workload_ref: Option<&str>,
    estimated_cents: i64,
    idempotency_key: Option<&str>,
) -> Result<onrup_db::billing::CostAuthorization, ApiError> {
    if estimated_cents < 0 {
        return Err(ApiError::bad_request(
            "billing.invalid_estimate",
            "estimated cost must not be negative",
        ));
    }

    let entitlement = onrup_db::billing::entitlement(&mut *conn, tenant_id).await?;
    let period_start = current_period_start();
    let committed = Committed {
        reserved_cents: onrup_db::billing::reserved_cents(&mut *conn, tenant_id).await?,
        settled_cents: onrup_db::billing::settled_cents_since(&mut *conn, tenant_id, period_start)
            .await?,
    };

    authorize_spend(&entitlement, committed, estimated_cents)?;

    let expires_at = OffsetDateTime::now_utc() + time::Duration::minutes(RESERVATION_TTL_MINUTES);
    let authorization = onrup_db::billing::reserve(
        &mut *conn,
        tenant_id,
        purpose,
        workload_ref,
        estimated_cents,
        idempotency_key,
        expires_at,
    )
    .await?;

    Ok(authorization)
}

/// Start of the window settled spend is counted over.
///
/// A trailing 30-day window rather than a calendar month: a fixed month
/// boundary hands a limit-exhausted account a full fresh budget at midnight on
/// the 1st, which is exactly when an account that just burned through its limit
/// is least trustworthy. Aligning this to each tenant's Stripe billing period
/// is the right long-term answer and needs `current_period_start` projected
/// from the subscription — see the TODO in `docs/billing.md`.
fn current_period_start() -> OffsetDateTime {
    OffsetDateTime::now_utc() - time::Duration::days(30)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entitlement(limit: i64, allows_compute: bool, status: Option<&str>) -> Entitlement {
        Entitlement {
            tenant_id: TenantId::new(),
            plan_id: "pro".into(),
            plan_name: "Pro".into(),
            subscription_status: status.map(str::to_string),
            allows_compute,
            spend_limit_cents: limit,
            stripe_customer_id: Some("cus_test".into()),
        }
    }

    fn committed(reserved: i64, settled: i64) -> Committed {
        Committed {
            reserved_cents: reserved,
            settled_cents: settled,
        }
    }

    #[test]
    fn allows_spend_inside_the_limit() {
        let e = entitlement(10_000, true, Some("active"));
        assert!(authorize_spend(&e, committed(1_000, 2_000), 5_000).is_ok());
    }

    #[test]
    fn open_reservations_count_against_the_limit() {
        // Settled spend alone is under the limit; with the open reservation it
        // is not. Concurrent jobs must not each see the same headroom.
        let e = entitlement(10_000, true, Some("active"));
        let denial = authorize_spend(&e, committed(6_000, 2_000), 3_000).unwrap_err();
        assert!(matches!(denial, SpendDenial::LimitExceeded { .. }));
    }

    #[test]
    fn exactly_reaching_the_limit_is_allowed() {
        let e = entitlement(10_000, true, Some("active"));
        assert!(authorize_spend(&e, committed(4_000, 4_000), 2_000).is_ok());
        assert!(authorize_spend(&e, committed(4_000, 4_000), 2_001).is_err());
    }

    #[test]
    fn free_plan_cannot_lease_compute() {
        let mut e = entitlement(0, false, None);
        e.plan_id = "free".into();
        assert!(matches!(
            authorize_spend(&e, committed(0, 0), 1).unwrap_err(),
            SpendDenial::ComputeNotEntitled { .. }
        ));
    }

    #[test]
    fn past_due_subscriptions_cannot_start_new_work() {
        let e = entitlement(100_000, true, Some("past_due"));
        assert!(matches!(
            authorize_spend(&e, committed(0, 0), 1).unwrap_err(),
            SpendDenial::SubscriptionNotCurrent { .. }
        ));
    }

    #[test]
    fn trialing_subscriptions_may_spend() {
        let e = entitlement(100_000, true, Some("trialing"));
        assert!(authorize_spend(&e, committed(0, 0), 1).is_ok());
    }

    #[test]
    fn overflow_saturates_instead_of_wrapping_into_approval() {
        // Wrapping addition would turn an enormous committed total negative,
        // which compares below the limit and silently authorizes the spend.
        let e = entitlement(10_000, true, Some("active"));
        assert!(authorize_spend(&e, committed(i64::MAX, i64::MAX), i64::MAX).is_err());
        assert_eq!(committed(i64::MAX, i64::MAX).total(), i64::MAX);
    }
}
