# Cost tracking

Two costs travel through the system in parallel and meet at reconciliation:

- **Real cost** — what onrup pays the GPU rental marketplace per second.
- **Tenant-facing cost** — what we charge a tenant: real cost × markup, rounded.

Keeping these separate lets us tune pricing without touching reconciliation, and lets reconciliation catch mistakes in either column.

## Three meters

### 1. In-instance meter (real cost)

The agent ([in-instance-agent.md](in-instance-agent.md)) tracks elapsed time since the instance started Live and computes:

```
elapsed_dph_cents = elapsed_seconds * dph_cents / 3600
```

`dph_cents` is what the rental marketplace is charging us for this instance — known at creation, fixed for the instance lifetime. The agent reports `elapsed_dph_cents` on every heartbeat. This is the **real cost** column.

### 2. Tenant-facing meter (charged cost)

The control plane computes, on every heartbeat:

```
tenant_dph_cents      = dph_cents + pricing.base_markup_cents_per_hour            (training)
                      = dph_cents + pricing.serving_markup_cents_per_hour         (serving)
tenant_elapsed_cents  = elapsed_seconds * tenant_dph_cents / 3600
```

Both columns get stored on the live `runs` / `pods` row's `meter` JSON for fast UI reads. The Run/Deployment detail screen renders `tenant_elapsed_cents`.

### 3. Ledger entries (final, posted)

When a unit of work terminates (Run done, pod-hour boundary, deployment retires), a ledger entry transitions from `Pending` to `Posted` with the final `tenant_elapsed_cents`. This is the column that reconciles against the rental invoice.

The ledger is the source of truth for "how much did this tenant owe?". The on-row `meter` is best-effort live state; reconciliation never trusts it.

## Co-residency cost split (serving, intra-tenant)

A pod is owned by one tenant and hosts ≤N of that tenant's deployments ([serving.md](serving.md), [multi-tenancy.md](multi-tenancy.md)). Cost split per pod-hour applies **only between that tenant's own deployments**:

```
deployment_share = α * (request_seconds_in_window / total_request_seconds_in_window)
                 + β * (adapter_resident_bytes_hours / total_adapter_bytes_hours)
```

where the denominator sums **only over the same tenant's deployments**, defaults α = 0.8, β = 0.2.

Cross-tenant cost-split (the v0.5 Shared Tier) reuses the same arithmetic but with the denominator widened to all attached deployments on a `tenant_0` pod. The schema and code path are designed so the change is a denominator scope, not a refactor.

Implementation:
1. Every hour boundary, the gateway emits a per-deployment usage roll-up to `serving/<id>/access-logs/_hourly.parquet`.
2. The orchestrator reads, for each Live pod, all attached deployments' rolled-up usage.
3. Computes shares; emits one `Pending → Posted` ledger entry per deployment.
4. Sum of posted shares for that hour ≡ pod's `tenant_dph_cents`. Reconciliation invariant.

Edge cases:
- A deployment attached for less than the full hour is pro-rated by `attached_seconds / 3600`.
- A deployment with zero requests in the window still has β share if its adapter was resident. Once fully Cold (adapter evicted), no share.

## Reservation, void, post

The `CreditTransaction` FSM ([state-machines.md](state-machines.md) §7) drives this. Three lifecycle paths:

### Run reservation
1. **Submit**: reserve `expected_minutes_per_1k_rows × dataset_size × tenant_dph_cents` as `Pending`. Worst-case sizing — we don't underprovision the reservation.
2. **Succeed**: replace with a `Posted` debit for `actual_tenant_elapsed_cents`. Reservation becomes `Voided`.
3. **Cancel/Fail**: `Voided` for the unspent portion; `Posted` for the spent portion (capped at last heartbeat).

Net effect: tenant pays for what we delivered, never more.

### Pod-hour billing (serving)
- Reservation is implicit: the running balance must cover the next hour or the orchestrator drains the deployment (gracefully, with a notice). MVP keeps this simple — no per-hour reservations, just a check at hour boundaries.

### Top-up
Stripe Payment Intent → on `succeeded` webhook, insert a `Posted` credit. No `Pending` state for top-ups; the money arrived or it didn't.

## Reconciliation (`onrup billing` daily, multi-marketplace)

The `BillingPeriod` FSM ([state-machines.md](state-machines.md) §8) closes one period per day at 00:05 UTC for the previous calendar day. **For every configured marketplace** ([marketplaces.md](marketplaces.md)) the job runs an independent reconciliation:

```
For each configured marketplace:
  1. Fetch that marketplace's invoice for date D via marketplace.fetch_invoice(D).
  2. SUM agent's last-reported elapsed_dph_cents per instance_id, scoped to that marketplace.
  3. Diff: (marketplace invoice) - (agent meter sum). Should be zero or trivially close.
  4. Diff: (sum of ledger Posted entries scoped to this marketplace's instances) - (invoice × markup).
  5. Append rows to s3://onrup/admin/reconciliation/<date>.parquet with marketplace as a column.
  6. Tolerance check per marketplace:
     - If both diffs within tolerance → that marketplace's portion is Closed.
     - Otherwise → alert admin (with marketplace identity), do not auto-correct.
The BillingPeriod row stays Reconciling until every configured marketplace's portion closes.
```

Tolerance is intentionally tight (cents). We want to know about discrepancies, not absorb them silently. **Marketplace identity is always in the alert** — operators need to know whether to call Vast.ai, RunPod, or someone else.

Common causes of non-zero diff:
- Instance died before the agent could send its last heartbeat. The meter under-reports; the invoice is right. Reconciler increments the appropriate ledger entries.
- A marketplace re-bills (host disputes a charge). Manual review against that marketplace.
- Markup config drift between when a Run started and ended. Pin markup at reservation time to avoid this — already specified in the Run row.
- A marketplace's invoice is delayed or partial. Reconciler waits for completeness rather than closing prematurely.

## Markup config

Lives in `pricing` ([data-model.md](data-model.md) §2):

| col | meaning |
|-----|---------|
| `gpu_class` | which class this row applies to |
| `base_markup_cents_per_hour` | added on top of `dph_cents` for training |
| `serving_markup_cents_per_hour` | added on top of `dph_cents` for serving (usually higher) |
| `min_billable_seconds` | sub-minute training rounded up |

Plus a global multiplier in `system_config` for emergency price knobs (incident response).

Edits flow through admin shell → `pricing` table. Existing reservations are unaffected (markup pinned at creation). New reservations pick up the new value. We don't retroactively re-price.

## What the tenant sees

Three columns, from cheap to deep:

1. **Top-bar balance** — current credit balance. Refreshed on each route change and on ledger SSE events.
2. **Per-Run/Deployment cost** — live during, final after termination. Shown in lists and in detail.
3. **Billing screen** — full ledger with date range, transaction-kind filters, monthly statement download.

We do **not** show:
- The real (pre-markup) cost. We're not a marketplace; charging x means charging x.
- The marketplace's instance ID or host ID.
- The rental account's invoice numbers.

## What to build first

1. The agent's heartbeat carries `elapsed_dph_cents`.
2. The orchestrator's `meter` updater on every heartbeat.
3. Reservation + void + post in `onrup-billing-core` (used by `train-orchestrator` and the daily `onrup billing` role).
4. The daily reconciliation job. Simple at MVP — list rental instances, sum, diff, write the report. Alerting via console log + email, fancy alerting in v0.3.

The whole cost-tracking subsystem should be ~1k lines of Rust. The discipline isn't complexity; it's making sure both columns always agree.
