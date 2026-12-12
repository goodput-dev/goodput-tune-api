# Stripe billing and metering

Stripe is Onrup's commercial source of truth. PostgreSQL keeps identity-linked
commerce projections and a delivery outbox; raw workload usage remains in object
storage. The console never handles a Stripe secret or computes a price.

## Products

Stripe models:

- recurring platform plans and their entitlements;
- usage-based training compute;
- usage-based inference tokens or compute seconds;
- evaluation and dataset-generation agent usage;
- credits, discounts, tax, invoices, and enterprise payment terms.

Every price and meter has a stable internal key. API requests resolve that key
server-side to the active Stripe Price/Meter ID. Stripe IDs are configuration,
never accepted from the browser.

## Request-time entitlement and spend control

Before Onrup creates paid work, the API:

1. resolves the organisation's active Stripe Customer and Subscription projection;
2. verifies feature entitlement, account standing, and configured spend limit;
3. computes a conservative maximum cost from the immutable workload intent;
4. creates an idempotent cost authorization with an expiry;
5. writes the authorized amount and pricing revision into the intent.

No provider lease is created without that authorization. On completion the actual
usage captures the authorization; unused capacity is released. If a subscription
becomes delinquent, new paid work is blocked and existing inference follows the
documented grace/drain policy rather than being killed mid-request.

## Meter-event pipeline

Agents and gateways append raw usage events to object storage:

```json
{
  "event_id": "01J...",
  "tenant_id": "019...",
  "kind": "inference_tokens",
  "quantity": 1842,
  "occurred_at": "2026-07-29T12:34:56Z",
  "workload_id": "01J...",
  "pricing_revision": "pricebook-2026-07-01",
  "source_hash": "sha256:..."
}
```

A commerce ingester validates tenant scope, source signature, monotonic counters,
and duplicates. It creates a PostgreSQL outbox row in the same transaction as the
commerce projection update. An outbox worker delivers Stripe meter events with
`event_id` as the idempotency key and records the Stripe acknowledgement.

At-least-once delivery is safe because event identity is stable end to end.
Retries use exponential backoff and a dead-letter state with an operator alert.
The API exposes delivery lag; it does not pretend undelivered usage was billed.

## Webhooks

`POST /v1/webhooks/stripe`:

- reads the untouched raw request body;
- verifies the `Stripe-Signature` timestamp and signature;
- inserts the Stripe event ID into a unique inbox;
- returns `2xx` after durable receipt;
- processes the event asynchronously.

Handlers are order-independent and fetch current Stripe state when event ordering
matters. Supported event families include Customer/Subscription lifecycle,
Invoice lifecycle, payment failure/recovery, credit balance, disputes, and
entitlement changes. Replayed or concurrently delivered events are no-ops.

The webhook endpoint has a separate rate limit, payload cap, audit trail, and
secret-rotation procedure.

## PostgreSQL commerce boundary

Allowed tables:

- `stripe_customers`
- `stripe_subscriptions`
- `stripe_prices`
- `stripe_entitlements`
- `cost_authorizations`
- `meter_event_outbox`
- `stripe_event_inbox`
- `invoice_projections`
- `commerce_reconciliation`

These tables contain money, identity links, idempotency, and delivery state. They
do not become a workload database. Detailed job/token/provider usage remains in
the immutable object-store event stream and is referenced by hash.

Amounts use integer minor currency units or micros; never floating point. Currency,
tax behaviour, pricing revision, and rounding rules are explicit.

## Reconciliation

Daily and at invoice finalization, Onrup compares:

1. provider invoices and leased-compute telemetry;
2. signed raw usage events;
3. accepted commerce ingester records;
4. delivered Stripe meter events;
5. draft/final Stripe invoice line items.

Differences are immutable reconciliation records with severity and ownership.
Finalization-blocking discrepancies page an operator. Corrections are new
adjustment events, never mutation of historical usage.

## Testing

Tests cover:

- Stripe test clocks for subscription renewal and delinquency;
- webhook signature rejection, duplicates, reordering, and replay;
- outbox crash/retry/idempotency behaviour;
- usage-counter reset and duplicate agent events;
- pricing revision changes during a workload;
- invoice reconciliation and credit adjustments;
- hard spend limits under concurrent requests.

Local tests use Stripe test mode and the Stripe CLI. No live secret is committed.


## Known gaps

**Spend window is not aligned to the Stripe billing period.** `authorize_spend`
counts settled spend over a trailing 30-day window (`current_period_start` in
`onrup-api/src/billing/mod.rs`). A calendar month was rejected deliberately — it
hands a limit-exhausted account a full fresh budget at midnight on the 1st,
which is exactly when that account is least trustworthy — but the trailing
window is still not the tenant's actual billing period. Correcting it needs
`current_period_start` projected onto `stripe_subscriptions` from the
subscription webhook, then used in place of the fixed 30 days.

**Reservation sizing is derived, but from the template not the offer.**
`POST /v1/runs/{id}/submit` computes the estimate server-side from the
template's `expected_minutes_per_1k_rows` and the GPU class's
`typical_dph_cents`, with a 1.5x safety factor — see `estimate_cost` in
`onrup-api/src/routes/runs.rs`. It is deliberately not accepted from the
request: a client-supplied estimate is a number the tenant controls, sitting on
the input side of the limit meant to constrain them.

What it still does not use is the *actual* offer the matcher accepts. A run
placed on a pricier instance than the class typical can overshoot its
authorization. The settle step records real cost so this surfaces in
reconciliation, but the reservation should be re-sized once the offer is known.

`estimated_rows` is a client hint that only scales the estimate upward from a
conservative default; it cannot be used to reserve less than the default.

**No proration or plan-change handling.** A mid-period plan change updates the
projection and therefore the spend limit immediately. Stripe handles the money;
the limit change is not prorated on our side.
