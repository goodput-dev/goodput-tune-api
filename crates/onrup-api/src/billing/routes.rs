//! Billing HTTP surface: the Stripe webhook plus tenant-facing reads.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde::Serialize;
use time::OffsetDateTime;

use crate::billing::stripe::{self, StripeError};
use crate::billing::Committed;
use crate::error::{ApiError, ApiResult};
use crate::middleware::db::TenantDb;
use crate::state::AppState;

// ---- POST /webhooks/stripe ----

/// Receive a Stripe webhook.
///
/// Takes the raw body, not `Json<T>`: the signature is computed over the exact
/// bytes Stripe sent, and any deserialize/re-serialize round trip changes key
/// order and whitespace enough to break verification.
///
/// The handler verifies, deduplicates, persists, and returns. Processing runs
/// asynchronously — Stripe treats a slow response as a failure and retries,
/// so doing the projection work inline would turn a slow database into a
/// retry storm.
pub async fn stripe_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let Some(stripe_client) = state.stripe.as_ref() else {
        // Endpoint is mounted unconditionally so the route table does not vary
        // by configuration, but nothing can be verified without a secret.
        tracing::warn!("stripe webhook received but stripe is not configured");
        return Err(ApiError::not_found("billing.stripe_not_configured"));
    };

    let signature = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::unauthorized("billing.missing_signature"))?;

    stripe::verify_signature(
        &stripe_client.config().webhook_secret,
        signature,
        &body,
        OffsetDateTime::now_utc().unix_timestamp(),
    )
    .map_err(|e| match e {
        StripeError::StaleSignature => ApiError::unauthorized("billing.stale_signature"),
        StripeError::MalformedSignature => ApiError::unauthorized("billing.malformed_signature"),
        _ => ApiError::unauthorized("billing.bad_signature"),
    })?;

    let event: stripe::StripeEvent = serde_json::from_slice(&body)
        .map_err(|e| ApiError::bad_request("billing.malformed_event", e.to_string()))?;

    let payload: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| ApiError::bad_request("billing.malformed_event", e.to_string()))?;

    let mut conn = state.auth_conn().await?;
    let is_new =
        onrup_db::billing::record_stripe_event(&mut *conn, &event.id, &event.event_type, &payload)
            .await?;

    if !is_new {
        // Stripe delivers at-least-once and retries for days. Acknowledge the
        // duplicate without reprocessing.
        tracing::debug!(stripe_event_id = %event.id, "duplicate stripe event ignored");
        return Ok(StatusCode::OK);
    }

    tracing::info!(
        stripe_event_id = %event.id,
        event_type = %event.event_type,
        "accepted stripe event"
    );
    Ok(StatusCode::OK)
}

// ---- GET /v1/billing/entitlement ----

#[derive(Debug, Serialize)]
pub struct EntitlementResponse {
    pub plan_id: String,
    pub plan_name: String,
    pub subscription_status: Option<String>,
    pub allows_compute: bool,
    pub spend_limit_cents: i64,
    pub reserved_cents: i64,
    pub settled_cents: i64,
    pub available_cents: i64,
}

pub async fn entitlement(mut db: TenantDb) -> ApiResult<Json<EntitlementResponse>> {
    let tenant_id = db.auth.tenant_id;
    let conn = db.conn();

    let entitlement = onrup_db::billing::entitlement(&mut *conn, tenant_id).await?;
    let reserved_cents = onrup_db::billing::reserved_cents(&mut *conn, tenant_id).await?;
    let settled_cents = onrup_db::billing::settled_cents_since(
        &mut *conn,
        tenant_id,
        OffsetDateTime::now_utc() - time::Duration::days(30),
    )
    .await?;

    let committed = Committed {
        reserved_cents,
        settled_cents,
    };

    Ok(Json(EntitlementResponse {
        plan_id: entitlement.plan_id,
        plan_name: entitlement.plan_name,
        subscription_status: entitlement.subscription_status,
        allows_compute: entitlement.allows_compute,
        spend_limit_cents: entitlement.spend_limit_cents,
        reserved_cents,
        settled_cents,
        available_cents: (entitlement.spend_limit_cents - committed.total()).max(0),
    }))
}

// ---- GET /v1/billing/usage ----

#[derive(Debug, Serialize)]
pub struct UsageResponse {
    pub period_start: String,
    pub period_end: String,
    pub settled_cents: i64,
    pub reserved_cents: i64,
    /// Meter events written but not yet accepted by Stripe. Surfaced so the
    /// console can show that a figure is still settling rather than implying
    /// the number is final.
    pub pending_meter_events: i64,
}

pub async fn usage(mut db: TenantDb) -> ApiResult<Json<UsageResponse>> {
    let tenant_id = db.auth.tenant_id;
    let now = OffsetDateTime::now_utc();
    let period_start = now - time::Duration::days(30);
    let conn = db.conn();

    let settled_cents =
        onrup_db::billing::settled_cents_since(&mut *conn, tenant_id, period_start).await?;
    let reserved_cents = onrup_db::billing::reserved_cents(&mut *conn, tenant_id).await?;

    let pending_meter_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM meter_event_outbox
         WHERE tenant_id = $1 AND delivery_state = 'Pending'",
    )
    .bind(tenant_id.as_uuid())
    .fetch_one(&mut *conn)
    .await?;

    Ok(Json(UsageResponse {
        period_start: rfc3339(period_start),
        period_end: rfc3339(now),
        settled_cents,
        reserved_cents,
        pending_meter_events,
    }))
}

fn rfc3339(t: OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| t.unix_timestamp().to_string())
}
