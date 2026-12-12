# GPU intelligence

The "slow path." Continuous monitoring of **every configured GPU rental marketplace** plus a forecasting model that turns cross-marketplace volatility into actionable user guidance.

This is admin-only data — except for the forecast outputs, which surface to tenants as wait-window suggestions. Marketplaces themselves stay invisible to tenants ([marketplaces.md](marketplaces.md)).

## Three jobs

1. **Snapshot every marketplace 24/7.** Know what was available, where, and at what price, on which marketplace, at any past timestamp.
2. **Roll snapshots into features.** Median price, supply, churn per `(marketplace, GPU class, region, hour-of-week)`.
3. **Forecast price + availability.** Per-marketplace forecasts for admin dashboards; **cross-marketplace blended forecasts** for tenants — *"cheapest 4090 in the next 24 h is ~$0.27/h at 03:00 UTC, save 12 % vs starting now."*

## Snapshotting (`onrup marketplace-poller`)

Runs continuously, **one tokio task per configured marketplace** ([marketplaces.md](marketplaces.md)). Each marketplace has its own poll cadence in `marketplaces.yml` (Vast.ai 60 s; SaladCloud 90 s; TensorDock 120 s; …). On each tick the per-marketplace task:

1. Queries that marketplace's adapter for the full offer set across the GPU classes in the catalog.
2. Receives a normalised `Offer` row (same shape regardless of marketplace) with:
   ```
   marketplace, offer_id, host_id, gpu_class, region,
   dph_cents, dlperf, reliability,
   inet_down, inet_up, cuda_vers, pcie_bw,
   disk_space, rented, observed_at
   ```
3. Appends to the current hour's Parquet shard at `s3://onrup/admin/gpu-snapshots/<marketplace>/<yyyy>/<mm>/<dd>/<hh>.parquet`.
4. The recompactor folds these into per-marketplace daily and weekly rollups (see [object-storage.md](object-storage.md)).

Per-marketplace pollers are **stateless** between ticks and **independent of each other** — a Vast.ai outage doesn't affect RunPod community polling. Postgres holds nothing about progress; restart-safe. Per-marketplace split-brain is dedupable by `(marketplace, offer_id, observed_at)`.

## Feature rolling (`onrup recompactor`, GPU prefix)

Hourly: produce `s3://onrup/admin/gpu-features/<marketplace>/hour/<gpu_class>.parquet` rows of:

```
marketplace, gpu_class, region, hour_bucket,
median_dph, p10_dph, p90_dph,
supply_count, churn_in, churn_out,
median_reliability, median_dlperf,
median_inet_down
```

Daily and weekly: same schema, different bucket sizes. **Plus** a cross-marketplace blended rollup at `s3://onrup/admin/gpu-features/_blended/<window>/<gpu_class>.parquet` that takes the per-(class, hour-bucket) `min(dph)` across marketplaces, the `sum(supply_count)` across marketplaces meeting hard floors, and weighted-mean reliability.

These features are what the forecaster consumes. Raw snapshots are too big and too noisy for direct fitting.

## Forecasting (`onrup forecaster`)

Runs on a schedule (default: hourly fit, daily full re-train). Two passes:

### Per-marketplace forecasts (admin-facing)
For each `(marketplace, gpu_class, region)`:

1. Load the last 60 days of `gpu-features/<marketplace>/hour/`.
2. Fit two simple models:
   - **Price**: seasonal-naive (same hour-of-week) + linear trend on top.
   - **Availability**: logistic regression over `(hour-of-week, supply_count_last_24h)`.
3. Generate predictions for the next 48 h at hourly resolution.
4. Write `s3://onrup/admin/forecasts/<marketplace>/<run_at>/<gpu_class>.parquet`.

### Cross-marketplace blended forecasts (tenant-facing)
For each `gpu_class`:

1. Load the last 60 days of `gpu-features/_blended/hour/`.
2. Fit the same model shape on the blended series (`min(dph)`, `sum(supply_count)`).
3. Write `s3://onrup/admin/forecasts/_blended/<run_at>/<gpu_class>.parquet`.

Tenants get *the best of every marketplace* without ever knowing which marketplace fulfils each forecast point. Admin shell pages show the per-marketplace breakdown for debugging.

Why simple models first: they're cheap to fit, easy to back-test, and the failure modes are obvious. **Prophet/ARIMA-class models only if back-tests in v0.4 say simple isn't carrying the weight.** Don't add complexity blindly.

### Back-testing

Every forecast generation also writes a `_backtest.json` blob under the same `<run_at>/`: how the previous generation predicted vs what actually happened. The Admin shell's "Forecast Accuracy" page reads this to show MAPE / coverage by GPU class over time. If MAPE crosses a threshold for a class, alert.

## Surfacing forecasts as user guidance

The tenant-facing API endpoint:

```
GET /forecast/cost?model=qwen-2.5-7b&template=qwen-7b-sft-lora-fast&dataset_size=12000
```

Response:

```json
{
  "now": {
    "estimated_cost_cents": 420,
    "estimated_eta_minutes": 18,
    "gpu_class": "rtx-4090-24g"
  },
  "wait_windows": [
    {
      "label": "Wait 6h",
      "starts_at": "2026-04-30T20:00:00Z",
      "estimated_cost_cents": 370,
      "savings_pct": 12,
      "eta_change_minutes": 0
    },
    {
      "label": "Tomorrow 02:00 UTC",
      "starts_at": "2026-05-01T02:00:00Z",
      "estimated_cost_cents": 340,
      "savings_pct": 19,
      "eta_change_minutes": 5
    }
  ]
}
```

The API caches this for 5 minutes per `(model, template, dataset_size)` bucket — forecasts don't move that fast. The UI renders it as the *only* place a tenant ever has to think about GPU markets.

Constraints on the surface:
- **No more than three wait-windows shown.** Choice paralysis kills conversion.
- **Savings shown only if ≥ 5%.** Otherwise the wait isn't worth a tenant's attention.
- **ETA delta surfaced honestly.** A "wait" that means a longer Run is worth knowing.

When a tenant chooses a wait-window, the Run is created with `not_before = window.starts_at` on its match queue row. The matcher honours it.

## Admin dashboards

The `/admin` shell (gated to admin role only) exposes:

- **GPU Inventory** — live offers from the latest snapshot, filterable by **marketplace** / class / region / host.
- **Marketplace Mix** — % of Runs by marketplace this week, per GPU class. Shows where supply is actually coming from.
- **Price History** — per-marketplace and blended cross-marketplace price charts over 7/30/90 days.
- **Forecast Accuracy** — back-test charts, per marketplace and blended.
- **Host Blacklist** — read/write the blacklist (the only direct edit surface), keyed by `(marketplace, host_id)`.
- **Reconciliation** — daily diffs between **each marketplace's invoice** and our ledger Posted entries.
- **Failover events** — Runs/Pods that crossed marketplaces during their lifecycle.
- **Tenants** — basic CRUD (impersonate, suspend, top-up adjust).

None of these leak into the tenant UI shell. The `/admin` URL space is a separate Astro layout.

## Why this matters

Without continuous data, our matcher is blind to time-of-day patterns and our cost story is fluffy. With it:
- Tenants get *honest, specific* guidance instead of fortune-cookie estimates.
- Admins see when the rental market is thin (and can pre-buy capacity if v0.4 needs that).
- The forecaster's accuracy is itself a quality signal we can put numbers on.

Every model in the system is replaceable; the time-series isn't. **Start collecting at v0.1, even before the forecaster exists** — the fact that you can't replay the past is the reason this needs to be on day-one infrastructure.

## What to build first

In `onrup-vast` and a new `onrup-forecast`:

1. `vast-poller` role: tokio loop, single function `tick()` that calls the offer API and writes a shard. Tests against a recorded fixture of offer responses.
2. `recompactor` GPU prefix: extend the same recompactor that handles run logs to also handle `gpu-snapshots/`. Different rollup logic, same writer.
3. `forecaster` role: feature load → seasonal-naive fit → write Parquet. Standalone enough to back-test offline against historical data.
4. The `GET /forecast/cost` endpoint with the 5-minute response cache.

The poller and recompactor ship at v0.1 (start collecting before you need it). The forecaster and `/forecast/cost` ship at v0.2 once we have enough history to fit on.
