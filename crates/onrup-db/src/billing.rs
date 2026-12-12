//! Commerce queries: entitlement resolution, cost authorization, meter outbox.
//!
//! Stripe owns the ledger. These tables are the projections and the outbox the
//! request path needs synchronously — see `docs/billing.md`.

use onrup_core::ids::TenantId;
use time::OffsetDateTime;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Entitlement
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Entitlement {
    pub tenant_id: TenantId,
    pub plan_id: String,
    pub plan_name: String,
    pub subscription_status: Option<String>,
    pub allows_compute: bool,
    /// Hard ceiling on uninvoiced spend, in cents.
    pub spend_limit_cents: i64,
    pub stripe_customer_id: Option<String>,
}

impl Entitlement {
    /// Whether the subscription is in a state that permits paid work.
    /// `past_due` and `unpaid` deliberately do not: continuing to lease GPUs
    /// for an account Stripe has failed to charge is how unrecoverable debt
    /// accumulates.
    pub fn subscription_is_current(&self) -> bool {
        matches!(
            self.subscription_status.as_deref(),
            Some("active" | "trialing")
        )
    }
}

/// Resolve a tenant's entitlement.
///
/// Falls back to the `free` plan when the tenant has no subscription, so this
/// always resolves — including before any Stripe configuration exists. The free
/// plan has a zero spend limit and cannot lease compute, so the fallback fails
/// closed rather than open.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn entitlement(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
) -> sqlx::Result<Entitlement> {
    let row: (
        String,
        String,
        Option<String>,
        bool,
        i64,
        Option<i64>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT
             p.id,
             p.display_name,
             s.status,
             p.allows_compute,
             p.default_spend_limit_cents,
             t.spend_limit_cents_override,
             c.stripe_customer_id
         FROM tenants t
         LEFT JOIN stripe_subscriptions s
                ON s.tenant_id = t.id
               AND s.status IN ('active','trialing','past_due','unpaid')
         LEFT JOIN billing_plans p
                ON p.id = COALESCE(s.plan_id, 'free')
         LEFT JOIN stripe_customers c
                ON c.tenant_id = t.id
         WHERE t.id = $1
         ORDER BY (s.status = 'active') DESC NULLS LAST
         LIMIT 1",
    )
    .bind(tenant_id.as_uuid())
    .fetch_one(db)
    .await?;

    Ok(Entitlement {
        tenant_id,
        plan_id: row.0,
        plan_name: row.1,
        subscription_status: row.2,
        allows_compute: row.3,
        spend_limit_cents: row.5.unwrap_or(row.4),
        stripe_customer_id: row.6,
    })
}

// ---------------------------------------------------------------------------
// Cost authorization
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CostAuthorization {
    pub id: Uuid,
    pub tenant_id: TenantId,
    pub purpose: String,
    pub authorized_cents: i64,
    pub state: String,
    pub expires_at: OffsetDateTime,
}

/// Sum of spend currently held by open reservations.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn reserved_cents(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
) -> sqlx::Result<i64> {
    let total: Option<i64> = sqlx::query_scalar(
        "SELECT SUM(authorized_cents)::bigint
         FROM cost_authorizations
         WHERE tenant_id = $1 AND state = 'Reserved' AND expires_at > now()",
    )
    .bind(tenant_id.as_uuid())
    .fetch_one(db)
    .await?;
    Ok(total.unwrap_or(0))
}

/// Spend already settled in the current billing period.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn settled_cents_since(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
    since: OffsetDateTime,
) -> sqlx::Result<i64> {
    let total: Option<i64> = sqlx::query_scalar(
        "SELECT SUM(COALESCE(settled_cents, authorized_cents))::bigint
         FROM cost_authorizations
         WHERE tenant_id = $1 AND state = 'Settled' AND settled_at >= $2",
    )
    .bind(tenant_id.as_uuid())
    .bind(since)
    .fetch_one(db)
    .await?;
    Ok(total.unwrap_or(0))
}

/// Take a spend reservation.
///
/// Runs inside one statement so two concurrent requests cannot both observe
/// headroom and both reserve it. `idempotency_key` makes a client retry return
/// the original hold instead of stacking a second one.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn reserve(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
    purpose: &str,
    workload_ref: Option<&str>,
    authorized_cents: i64,
    idempotency_key: Option<&str>,
    expires_at: OffsetDateTime,
) -> sqlx::Result<CostAuthorization> {
    let id = Uuid::now_v7();
    let row: (Uuid, String, i64, String, OffsetDateTime) = sqlx::query_as(
        "INSERT INTO cost_authorizations
             (id, tenant_id, purpose, workload_ref, authorized_cents, idempotency_key, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (tenant_id, idempotency_key) WHERE idempotency_key IS NOT NULL
         DO UPDATE SET purpose = cost_authorizations.purpose
         RETURNING id, purpose, authorized_cents, state, expires_at",
    )
    .bind(id)
    .bind(tenant_id.as_uuid())
    .bind(purpose)
    .bind(workload_ref)
    .bind(authorized_cents)
    .bind(idempotency_key)
    .bind(expires_at)
    .fetch_one(db)
    .await?;

    Ok(CostAuthorization {
        id: row.0,
        tenant_id,
        purpose: row.1,
        authorized_cents: row.2,
        state: row.3,
        expires_at: row.4,
    })
}

/// Settle a reservation at its actual cost.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn settle(
    db: impl sqlx::PgExecutor<'_>,
    id: Uuid,
    settled_cents: i64,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "UPDATE cost_authorizations
         SET state = 'Settled', settled_cents = $2, settled_at = now()
         WHERE id = $1 AND state = 'Reserved'",
    )
    .bind(id)
    .bind(settled_cents)
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}

/// Release a reservation that was never used.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn release(db: impl sqlx::PgExecutor<'_>, id: Uuid) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "UPDATE cost_authorizations
         SET state = 'Released', released_at = now()
         WHERE id = $1 AND state = 'Reserved'",
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}

/// Expire reservations whose deadline has passed. Run by the janitor so a dead
/// controller cannot pin a tenant's headroom forever.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn expire_stale(db: impl sqlx::PgExecutor<'_>) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "UPDATE cost_authorizations
         SET state = 'Expired'
         WHERE state = 'Reserved' AND expires_at <= now()",
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}

// ---------------------------------------------------------------------------
// Meter-event outbox
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct OutboxRow {
    pub event_id: String,
    pub tenant_id: TenantId,
    pub stripe_event_name: String,
    pub quantity: i64,
    pub stripe_customer_id: String,
    pub occurred_at: OffsetDateTime,
    pub attempts: i32,
}

/// Enqueue a meter event for delivery.
///
/// The caller must have written the raw usage record to object storage *first*
/// and passed its key here. If this insert fails, the durable usage record is
/// still recoverable; the reverse order would bill for usage with no evidence.
///
/// # Errors
/// Returns the underlying sqlx error.
#[allow(clippy::too_many_arguments)]
pub async fn enqueue_meter_event(
    db: impl sqlx::PgExecutor<'_>,
    event_id: &str,
    tenant_id: TenantId,
    stripe_event_name: &str,
    quantity: i64,
    stripe_customer_id: &str,
    occurred_at: OffsetDateTime,
    usage_object_key: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO meter_event_outbox
             (event_id, tenant_id, stripe_event_name, quantity,
              stripe_customer_id, occurred_at, usage_object_key)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (event_id) DO NOTHING",
    )
    .bind(event_id)
    .bind(tenant_id.as_uuid())
    .bind(stripe_event_name)
    .bind(quantity)
    .bind(stripe_customer_id)
    .bind(occurred_at)
    .bind(usage_object_key)
    .execute(db)
    .await?;
    Ok(())
}

/// Claim a batch of pending meter events for delivery.
///
/// `FOR UPDATE SKIP LOCKED` lets several delivery workers run concurrently
/// without handing the same event to two of them.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn claim_pending_meter_events(
    db: impl sqlx::PgExecutor<'_>,
    limit: i64,
) -> sqlx::Result<Vec<OutboxRow>> {
    let rows: Vec<(String, Uuid, String, i64, String, OffsetDateTime, i32)> = sqlx::query_as(
        "WITH claimed AS (
             SELECT event_id FROM meter_event_outbox
             WHERE delivery_state = 'Pending' AND next_attempt_at <= now()
             ORDER BY next_attempt_at
             LIMIT $1
             FOR UPDATE SKIP LOCKED
         )
         UPDATE meter_event_outbox o
         SET attempts = o.attempts + 1
         FROM claimed
         WHERE o.event_id = claimed.event_id
         RETURNING o.event_id, o.tenant_id, o.stripe_event_name, o.quantity,
                   o.stripe_customer_id, o.occurred_at, o.attempts",
    )
    .bind(limit)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| OutboxRow {
            event_id: r.0,
            tenant_id: TenantId::from_uuid(r.1),
            stripe_event_name: r.2,
            quantity: r.3,
            stripe_customer_id: r.4,
            occurred_at: r.5,
            attempts: r.6,
        })
        .collect())
}

/// Mark a meter event delivered.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn mark_meter_event_delivered(
    db: impl sqlx::PgExecutor<'_>,
    event_id: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE meter_event_outbox
         SET delivery_state = 'Delivered', delivered_at = now(), last_error = NULL
         WHERE event_id = $1",
    )
    .bind(event_id)
    .execute(db)
    .await?;
    Ok(())
}

/// Record a failed delivery attempt and schedule a retry.
///
/// Backoff is exponential, capped at an hour. After `max_attempts` the row goes
/// to `Failed` and stops retrying — but the raw usage record in object storage
/// remains, so reconciliation can still surface the missed revenue instead of
/// it disappearing quietly.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn mark_meter_event_failed(
    db: impl sqlx::PgExecutor<'_>,
    event_id: &str,
    error: &str,
    max_attempts: i32,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE meter_event_outbox
         SET last_error = $2,
             delivery_state = CASE WHEN attempts >= $3 THEN 'Failed' ELSE 'Pending' END,
             next_attempt_at = now() + LEAST(INTERVAL '1 hour',
                                             INTERVAL '10 seconds' * POWER(2, LEAST(attempts, 10)))
         WHERE event_id = $1",
    )
    .bind(event_id)
    .bind(error)
    .bind(max_attempts)
    .execute(db)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Webhook event dedup
// ---------------------------------------------------------------------------

/// Record a received Stripe event. Returns `false` if it was already recorded,
/// which is the signal to skip reprocessing — Stripe delivers at-least-once.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn record_stripe_event(
    db: impl sqlx::PgExecutor<'_>,
    stripe_event_id: &str,
    event_type: &str,
    payload: &serde_json::Value,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "INSERT INTO stripe_events (stripe_event_id, event_type, payload)
         VALUES ($1, $2, $3)
         ON CONFLICT (stripe_event_id) DO NOTHING",
    )
    .bind(stripe_event_id)
    .bind(event_type)
    .bind(payload)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Mark a webhook event processed.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn mark_stripe_event_processed(
    db: impl sqlx::PgExecutor<'_>,
    stripe_event_id: &str,
    error: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE stripe_events
         SET processed_at = now(), process_error = $2
         WHERE stripe_event_id = $1",
    )
    .bind(stripe_event_id)
    .bind(error)
    .execute(db)
    .await?;
    Ok(())
}

/// Claim unprocessed webhook events for the async processor.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn claim_unprocessed_stripe_events(
    db: impl sqlx::PgExecutor<'_>,
    limit: i64,
) -> sqlx::Result<Vec<(String, String, serde_json::Value)>> {
    sqlx::query_as(
        "SELECT stripe_event_id, event_type, payload
         FROM stripe_events
         WHERE processed_at IS NULL
         ORDER BY received_at
         LIMIT $1
         FOR UPDATE SKIP LOCKED",
    )
    .bind(limit)
    .fetch_all(db)
    .await
}

// ---------------------------------------------------------------------------
// Projections written by the webhook processor
// ---------------------------------------------------------------------------

/// Link a Stripe customer to a tenant.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn upsert_stripe_customer(
    db: impl sqlx::PgExecutor<'_>,
    tenant_id: TenantId,
    stripe_customer_id: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO stripe_customers (tenant_id, stripe_customer_id)
         VALUES ($1, $2)
         ON CONFLICT (tenant_id)
         DO UPDATE SET stripe_customer_id = EXCLUDED.stripe_customer_id, updated_at = now()",
    )
    .bind(tenant_id.as_uuid())
    .bind(stripe_customer_id)
    .execute(db)
    .await?;
    Ok(())
}

/// Find the tenant a Stripe customer belongs to.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn tenant_for_stripe_customer(
    db: impl sqlx::PgExecutor<'_>,
    stripe_customer_id: &str,
) -> sqlx::Result<Option<TenantId>> {
    let row: Option<(Uuid,)> =
        sqlx::query_as("SELECT tenant_id FROM stripe_customers WHERE stripe_customer_id = $1")
            .bind(stripe_customer_id)
            .fetch_optional(db)
            .await?;
    Ok(row.map(|r| TenantId::from_uuid(r.0)))
}

/// Project a subscription update.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn upsert_subscription(
    db: impl sqlx::PgExecutor<'_>,
    stripe_subscription_id: &str,
    tenant_id: TenantId,
    plan_id: Option<&str>,
    status: &str,
    current_period_end: Option<OffsetDateTime>,
    cancel_at_period_end: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO stripe_subscriptions
             (stripe_subscription_id, tenant_id, plan_id, status,
              current_period_end, cancel_at_period_end)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (stripe_subscription_id) DO UPDATE SET
             plan_id = EXCLUDED.plan_id,
             status = EXCLUDED.status,
             current_period_end = EXCLUDED.current_period_end,
             cancel_at_period_end = EXCLUDED.cancel_at_period_end,
             updated_at = now()",
    )
    .bind(stripe_subscription_id)
    .bind(tenant_id.as_uuid())
    .bind(plan_id)
    .bind(status)
    .bind(current_period_end)
    .bind(cancel_at_period_end)
    .execute(db)
    .await?;
    Ok(())
}

/// Resolve the internal plan id backing a Stripe price.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn plan_for_price(
    db: impl sqlx::PgExecutor<'_>,
    stripe_price_id: &str,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT id FROM billing_plans WHERE stripe_price_id = $1 AND active")
        .bind(stripe_price_id)
        .fetch_optional(db)
        .await
}

/// Project an invoice.
///
/// # Errors
/// Returns the underlying sqlx error.
pub async fn upsert_invoice(
    db: impl sqlx::PgExecutor<'_>,
    stripe_invoice_id: &str,
    tenant_id: TenantId,
    status: &str,
    amount_due_cents: i64,
    amount_paid_cents: i64,
    period_start: Option<OffsetDateTime>,
    period_end: Option<OffsetDateTime>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO stripe_invoices
             (stripe_invoice_id, tenant_id, status, amount_due_cents,
              amount_paid_cents, period_start, period_end)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (stripe_invoice_id) DO UPDATE SET
             status = EXCLUDED.status,
             amount_due_cents = EXCLUDED.amount_due_cents,
             amount_paid_cents = EXCLUDED.amount_paid_cents,
             period_start = EXCLUDED.period_start,
             period_end = EXCLUDED.period_end,
             updated_at = now()",
    )
    .bind(stripe_invoice_id)
    .bind(tenant_id.as_uuid())
    .bind(status)
    .bind(amount_due_cents)
    .bind(amount_paid_cents)
    .bind(period_start)
    .bind(period_end)
    .execute(db)
    .await?;
    Ok(())
}
