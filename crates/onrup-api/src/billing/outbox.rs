//! Usage recording and the Stripe meter-event outbox.
//!
//! The ordering here is the whole point:
//!
//! 1. Raw usage is written to tenant-scoped object storage with a globally
//!    unique event id. This is the durable record and the reconciliation
//!    source of truth.
//! 2. A row goes into `meter_event_outbox` referencing that object.
//! 3. A worker delivers the meter event to Stripe, using the event id as both
//!    Stripe's dedup `identifier` and the HTTP idempotency key.
//!
//! Billing Stripe first and persisting after would produce charges with no
//! evidence behind them. Doing it in this order, a crash at any point leaves
//! either an undelivered-but-recorded event (the worker retries) or a recorded
//! event Stripe already saw (Stripe deduplicates). Neither double-bills.

use aws_sdk_s3::primitives::ByteStream;
use time::OffsetDateTime;

use onrup_core::ids::TenantId;
use onrup_storage::{paths, tenant::TenantClient, Client as S3Client};

use crate::billing::stripe::StripeClient;

/// Attempts before an event stops retrying and is left for reconciliation.
const MAX_DELIVERY_ATTEMPTS: i32 = 12;

/// A billable unit of work, ready to be recorded.
#[derive(Debug, Clone)]
pub struct UsageEvent {
    pub tenant_id: TenantId,
    /// e.g. `gpu_seconds`, `tokens_in`, `tokens_out`.
    pub metric: String,
    pub quantity: i64,
    pub occurred_at: OffsetDateTime,
    /// Free-form pointer to the workload that produced it.
    pub workload_ref: Option<String>,
}

/// Record usage durably, then enqueue its Stripe meter event.
///
/// # Errors
/// Returns an error if the object write or the outbox insert fails. A failure
/// here must propagate: silently dropping usage is unbilled revenue.
pub async fn record_usage(
    conn: &mut sqlx::PgConnection,
    s3: &S3Client,
    stripe_event_name: &str,
    event: &UsageEvent,
) -> anyhow::Result<String> {
    let event_id = uuid::Uuid::now_v7().to_string();
    let tenant = TenantClient::new(s3.clone(), event.tenant_id);

    let key = format!(
        "{}usage/{}/{}.json",
        paths::tenant_prefix(&event.tenant_id),
        event.occurred_at.date(),
        event_id
    );
    let key = tenant.scoped_key(&key)?.to_string();

    let body = serde_json::json!({
        "event_id": event_id,
        "tenant_id": event.tenant_id.to_string(),
        "metric": event.metric,
        "quantity": event.quantity,
        "occurred_at": event.occurred_at.unix_timestamp(),
        "workload_ref": event.workload_ref,
    });

    // Step 1: durable record first.
    s3.inner()
        .put_object()
        .bucket(tenant.bucket())
        .key(&key)
        .content_type("application/json")
        .body(ByteStream::from(serde_json::to_vec(&body)?))
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("s3 put usage event: {e}"))?;

    // Step 2: outbox row. A tenant with no Stripe customer yet (free plan,
    // never subscribed) has nothing to meter against; the object write above
    // still stands, so the usage is not lost and reconciliation can find it.
    let entitlement = onrup_db::billing::entitlement(&mut *conn, event.tenant_id).await?;
    let Some(stripe_customer_id) = entitlement.stripe_customer_id else {
        tracing::debug!(
            tenant_id = %event.tenant_id,
            event_id = %event_id,
            "usage recorded without a Stripe customer; not metered"
        );
        return Ok(event_id);
    };

    onrup_db::billing::enqueue_meter_event(
        &mut *conn,
        &event_id,
        event.tenant_id,
        stripe_event_name,
        event.quantity,
        &stripe_customer_id,
        event.occurred_at,
        &key,
    )
    .await?;

    Ok(event_id)
}

/// Deliver one batch of pending meter events.
///
/// Returns the number delivered. Safe to run concurrently: the claim uses
/// `FOR UPDATE SKIP LOCKED`.
///
/// # Errors
/// Returns an error only if claiming the batch fails. Individual delivery
/// failures are recorded and retried, not propagated — one bad event must not
/// stall the queue behind it.
pub async fn deliver_batch(
    conn: &mut sqlx::PgConnection,
    stripe: &StripeClient,
    limit: i64,
) -> anyhow::Result<usize> {
    let claimed = onrup_db::billing::claim_pending_meter_events(&mut *conn, limit).await?;
    let mut delivered = 0;

    for row in claimed {
        let result = stripe
            .send_meter_event(
                &row.stripe_event_name,
                &row.stripe_customer_id,
                row.quantity,
                &row.event_id,
                row.occurred_at.unix_timestamp(),
            )
            .await;

        match result {
            Ok(()) => {
                onrup_db::billing::mark_meter_event_delivered(&mut *conn, &row.event_id).await?;
                delivered += 1;
            }
            Err(e) => {
                tracing::warn!(
                    event_id = %row.event_id,
                    attempts = row.attempts,
                    error = %e,
                    "meter event delivery failed"
                );
                onrup_db::billing::mark_meter_event_failed(
                    &mut *conn,
                    &row.event_id,
                    &e.to_string(),
                    MAX_DELIVERY_ATTEMPTS,
                )
                .await?;
            }
        }
    }

    Ok(delivered)
}

/// Process webhook events that the HTTP handler accepted and persisted.
///
/// Runs out of band so a slow projection cannot make Stripe time out and retry.
///
/// # Errors
/// Returns an error if claiming events fails.
pub async fn process_webhook_events(
    conn: &mut sqlx::PgConnection,
    limit: i64,
) -> anyhow::Result<usize> {
    let events = onrup_db::billing::claim_unprocessed_stripe_events(&mut *conn, limit).await?;
    let mut processed = 0;

    for (event_id, event_type, payload) in events {
        let outcome = apply_event(&mut *conn, &event_type, &payload).await;
        match outcome {
            Ok(()) => {
                onrup_db::billing::mark_stripe_event_processed(&mut *conn, &event_id, None).await?;
                processed += 1;
            }
            Err(e) => {
                tracing::error!(
                    stripe_event_id = %event_id,
                    event_type = %event_type,
                    error = %e,
                    "failed to apply stripe event"
                );
                onrup_db::billing::mark_stripe_event_processed(
                    &mut *conn,
                    &event_id,
                    Some(&e.to_string()),
                )
                .await?;
            }
        }
    }

    Ok(processed)
}

async fn apply_event(
    conn: &mut sqlx::PgConnection,
    event_type: &str,
    payload: &serde_json::Value,
) -> anyhow::Result<()> {
    let object = payload
        .get("data")
        .and_then(|d| d.get("object"))
        .ok_or_else(|| anyhow::anyhow!("event has no data.object"))?;

    match event_type {
        "customer.subscription.created"
        | "customer.subscription.updated"
        | "customer.subscription.deleted" => apply_subscription(conn, object).await,
        "invoice.paid" | "invoice.payment_failed" | "invoice.finalized" => {
            apply_invoice(conn, object).await
        }
        other => {
            // Not an error: Stripe sends far more event types than we act on.
            tracing::debug!(event_type = %other, "stripe event type not handled");
            Ok(())
        }
    }
}

async fn apply_subscription(
    conn: &mut sqlx::PgConnection,
    object: &serde_json::Value,
) -> anyhow::Result<()> {
    let subscription_id = str_field(object, "id")?;
    let customer_id = str_field(object, "customer")?;
    let status = str_field(object, "status")?;

    let tenant_id = onrup_db::billing::tenant_for_stripe_customer(&mut *conn, &customer_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no tenant is linked to stripe customer `{customer_id}`"))?;

    // Resolve the plan from the price on the first subscription item. The API
    // never trusts a price id supplied by the console; this one came from
    // Stripe over a signature-verified channel.
    let price_id = object
        .get("items")
        .and_then(|i| i.get("data"))
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .and_then(|item| item.get("price"))
        .and_then(|p| p.get("id"))
        .and_then(|v| v.as_str());

    let plan_id = match price_id {
        Some(price) => onrup_db::billing::plan_for_price(&mut *conn, price).await?,
        None => None,
    };
    if price_id.is_some() && plan_id.is_none() {
        // Fail loudly: an unmapped price silently downgrades the tenant to the
        // free plan's zero spend limit and blocks all their compute.
        anyhow::bail!(
            "stripe price `{}` has no billing_plans mapping",
            price_id.unwrap_or_default()
        );
    }

    let current_period_end = object
        .get("current_period_end")
        .and_then(serde_json::Value::as_i64)
        .and_then(|ts| OffsetDateTime::from_unix_timestamp(ts).ok());
    let cancel_at_period_end = object
        .get("cancel_at_period_end")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    onrup_db::billing::upsert_subscription(
        &mut *conn,
        &subscription_id,
        tenant_id,
        plan_id.as_deref(),
        &status,
        current_period_end,
        cancel_at_period_end,
    )
    .await?;

    Ok(())
}

async fn apply_invoice(
    conn: &mut sqlx::PgConnection,
    object: &serde_json::Value,
) -> anyhow::Result<()> {
    let invoice_id = str_field(object, "id")?;
    let customer_id = str_field(object, "customer")?;
    let status = str_field(object, "status")?;

    let tenant_id = onrup_db::billing::tenant_for_stripe_customer(&mut *conn, &customer_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no tenant is linked to stripe customer `{customer_id}`"))?;

    let amount_due = object
        .get("amount_due")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let amount_paid = object
        .get("amount_paid")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let period_start = object
        .get("period_start")
        .and_then(serde_json::Value::as_i64)
        .and_then(|ts| OffsetDateTime::from_unix_timestamp(ts).ok());
    let period_end = object
        .get("period_end")
        .and_then(serde_json::Value::as_i64)
        .and_then(|ts| OffsetDateTime::from_unix_timestamp(ts).ok());

    onrup_db::billing::upsert_invoice(
        &mut *conn,
        &invoice_id,
        tenant_id,
        &status,
        amount_due,
        amount_paid,
        period_start,
        period_end,
    )
    .await?;

    Ok(())
}

fn str_field(object: &serde_json::Value, field: &str) -> anyhow::Result<String> {
    object
        .get(field)
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("stripe object is missing string field `{field}`"))
}
