# Marketplaces

The supply layer. onrup doesn't have GPUs of its own; it consumes GPUs from third-party rental marketplaces. The marketplace is the *only* part of the architecture that touches a vendor's API; everything above it (orchestrators, FSMs, pricing, billing, UI) is marketplace-agnostic.

This doc covers the abstraction itself: the trait every marketplace implementation must satisfy, the marketplaces onrup supports today and plans to add, how cross-marketplace scoring/forecasting/cleanup work, and the tenant-facing abstraction guarantee.

## Why marketplaces are abstracted

Three reasons, in priority order:

1. **De-risk onrup against any single vendor.** A single-vendor outage, terms change, or pricing manoeuvre would otherwise be existential. With multiple marketplaces under the same scoring policy, a failed Vast.ai region cleanly fails over to RunPod community or SaladCloud.
2. **Widen the addressable supply pool.** Vast.ai claims 20 000+ GPUs ([gpu-availability.md](gpu-availability.md)); RunPod community and SaladCloud add comparable scale. Pooling 3–4 marketplaces gives onrup a 50–100k-GPU addressable pool — well beyond what any single tenant could exhaust at peak.
3. **Better price discovery.** A 4090 on Vast.ai at 11 PM UTC and a 4090 on RunPod community at 11 PM UTC are routinely 15–25 % apart. Customers don't care which marketplace fulfils their Run; they care that we find the cheapest acceptable offer.

The tenant-facing surface — the API, the UI, the model card, the receipts — never mentions which marketplace fulfilled a given Run. That's the abstraction guarantee.

## The marketplace adapter trait

A marketplace implementation provides exactly the surface below. New marketplaces ship as a new Rust impl of this trait + a row in `templates/seed/marketplaces.yml` + onstart variants if the marketplace's image-launching shape differs materially from the others.

```rust
trait Marketplace: Send + Sync {
    /// Stable identifier ("vast", "runpod-community", "saladcloud", ...).
    fn id(&self) -> &'static str;

    /// List currently-available offers matching a class filter.
    /// Used by the poller (every 60s) and the matcher (per Run/Pod).
    async fn list_offers(&self, filter: OfferFilter) -> Result<Vec<Offer>>;

    /// Provision an instance from a chosen offer.
    /// Returns a marketplace-issued instance handle that
    /// destroy_instance() can target later.
    async fn create_instance(&self, offer: OfferId, spec: InstanceSpec)
        -> Result<MarketplaceInstanceHandle>;

    /// Destroy a previously-created instance. Idempotent — calling
    /// twice on an already-destroyed instance is a no-op success.
    async fn destroy_instance(&self, h: MarketplaceInstanceHandle)
        -> Result<()>;

    /// List every instance currently owned by onrup on this marketplace.
    /// Used by the janitor (every 5 min) for orphan detection.
    async fn list_owned_instances(&self) -> Result<Vec<MarketplaceInstanceHandle>>;

    /// Pull the marketplace's invoice / billing report for a date.
    /// Used by the daily reconciliation job.
    async fn fetch_invoice(&self, date: NaiveDate) -> Result<Invoice>;
}
```

`Offer` is the normalised type — same fields regardless of which marketplace it came from:

```rust
struct Offer {
    marketplace: String,        // "vast" | "runpod-community" | …
    offer_id: String,           // marketplace-specific
    host_id: String,            // for blacklisting
    gpu_class: GpuClassId,      // canonical, see gpu_classes.yml
    region: String,             // marketplace-specific tag
    dph_cents: u32,             // normalised to USD cents/hour
    reliability: f32,
    dlperf: f32,
    inet_down_mbps: u32,
    inet_up_mbps: u32,
    pcie_bw_gbps: f32,
    cuda_vers: String,
    disk_space_gb: u32,
    rented: bool,
    interruptible: bool,
    static_ip: bool,
    observed_at: DateTime<Utc>,
}
```

Marketplaces with bespoke fields (e.g., RunPod's "secure cloud" vs "community" tag) embed those into the `region` string with a stable convention; the scoring policy doesn't see them but the admin debugger can.

## Supported marketplaces

| ID | Status | Why include / when |
|---|---|---|
| `vast` | **v0.1 (live)** | Largest decentralized marketplace — 20k+ GPUs, 1 400+ providers. The supply baseline. |
| `runpod-community` | **v0.2** | Second-largest decentralized pool. Adds ~50 % more 4090/3090 supply at typically 10–20 % higher prices. Different host base, useful for diversity. |
| `saladcloud` | **v0.2** | Distributed-consumer GPU floor (cheapest segment). Especially strong on RTX 3090, 4090. Reliability is the lowest of the three; our hard floors filter aggressively. |
| `tensordock` | **v0.3** | Datacenter-class supply. Better reliability than community marketplaces, fewer offers. Good fit for serving (latency-sensitive). |
| `hyperbolic` | **v0.3** | Newer entrant; competitive on H100 / H200. Worth supporting once they have track record. |
| `fluidstack` | **v0.4** | Managed clusters; targeted at enterprise reservation use cases. |
| `crusoe` | **v0.4** | Flare-gas-powered datacenters; sustainability angle for ESG-conscious tenants. |
| `lambda` / `coreweave` | **v0.4** (read-only?) | Premium-tier datacenter pools. Inclusion makes onrup viable for customers willing to pay datacenter prices for stability — also useful as a "fallback when community supply is tight" tier. |

Adding a new marketplace = a Rust impl of the trait + a row in `marketplaces.yml` + at-most one new onstart variant if the marketplace's image-launch primitive is materially different. **No FSM changes, no orchestrator changes, no UI changes.**

## Scoring uniformity

The same `scoring.yml` ([gpu-availability.md](gpu-availability.md)) applies to offers from every marketplace. A 4090 from Vast.ai and a 4090 from RunPod community both face the same hard floors and the same weighted score. The matcher's top-K is global — it can return a Vast.ai offer at #1 and a RunPod offer at #2 if their scores warrant.

Specifics:

- **Hard floors are marketplace-agnostic.** `reliability ≥ 0.98` means the same thing on every marketplace; if a marketplace reports reliability differently (or not at all), the adapter normalises to a comparable scalar before returning the `Offer` struct.
- **Host blacklist is keyed by `(marketplace, host_id)`.** A bad host on Vast.ai shouldn't penalise an unrelated host on RunPod. The blacklist file at `s3://onrup/admin/blacklist/hosts.json` carries marketplace as a first-class field.
- **Failure penalty is keyed by `(marketplace, host_id)`** for the same reason.
- **Per-marketplace floor overrides exist** (in `scoring.yml`) for cases where one marketplace's reliability scores aren't directly comparable. Today this is unused; the trait normalises before scoring.

## Cross-marketplace forecasting

The `vast-poller` role generalises to a `marketplace-poller` that runs **one tokio task per configured marketplace**, each writing snapshots to its own object-storage prefix:

```
s3://onrup/admin/gpu-snapshots/<marketplace>/<yyyy>/<mm>/<dd>/<hh>.parquet
```

The recompactor folds these into per-marketplace per-class rollups:

```
s3://onrup/admin/gpu-features/<marketplace>/<window>/<gpu_class>.parquet
```

The forecaster fits **two kinds of models** ([gpu-intelligence.md](gpu-intelligence.md)):

1. **Per-marketplace forecasts** — *"Vast.ai 4090 supply will rise 15 % at 02:00 UTC."* For admin dashboards.
2. **Cross-marketplace blended forecasts** — *"Across all marketplaces, cheapest 4090 in the next 24 h is ~$0.27/h at 03:00 UTC on Vast.ai or ~$0.31/h at 02:00 UTC on RunPod community. Aggregate cheapest 4090 capacity peaks at 04:00 UTC at ~3 200 onrup-eligible offers."* For tenant-facing wait-window guidance.

The blended forecast is what the Run launcher and Deployment creator surface to the tenant. Tenants always see *the best of all marketplaces*, never *Vast.ai's view*.

## Cleanup discipline (multi-marketplace)

The three-layer cleanup from [reliability.md](reliability.md) generalises trivially:

- **Layer 1 — heartbeat-driven** — agent calls `MarketplaceInstanceHandle::destroy()`; the handle dispatches to the right marketplace's destroy API.
- **Layer 2 — janitor sweep** — `onrup janitor` iterates over **every configured marketplace**, calls each one's `list_owned_instances()`, joins against Postgres, destroys orphans + stale + TTL-expired.
- **Layer 3 — TTL backstop** — same `at`-scheduled `destroy` call as before; the destroy script is rendered with the right marketplace's CLI by the onstart Tera template.

This means a marketplace going down (its API is unreachable) doesn't leak storage on **other** marketplaces — the janitor still sweeps the reachable ones at the normal cadence. We surface unreachable marketplaces in admin alerts.

## Reconciliation across marketplaces

The daily `onrup billing` reconciliation ([cost-tracking.md](cost-tracking.md)) fetches each marketplace's invoice for the previous day, sums per `(marketplace, instance_id)`, and diffs against the ledger. Each invoice is reconciled independently. A mismatch on Vast.ai surfaces as an alert against `marketplace=vast`; a mismatch on RunPod is its own alert. Both write to `s3://onrup/admin/reconciliation/<date>.parquet` with marketplace as a column.

## Tenant-facing abstraction (the hard line)

Things tenants **see**:
- The GPU class their Run targets (in `recommended_gpu_classes` of the picked template).
- The estimated cost-now and ETA from the forecaster.
- Wait-window suggestions.

Things tenants **do not see**:
- Which marketplace the Run is provisioned on.
- The marketplace-specific offer ID, host ID, region tag.
- Whether onrup re-bid mid-failure across marketplaces.

If a Run hits `Lost` mid-train and the matcher resumes on a *different* marketplace's host (perfectly legal — the Run's checkpoint is in object storage, not on any marketplace), the tenant sees one continuous Run with one resume event. They never know the marketplace boundary was crossed.

This is the same discipline as hiding the GPU rental marketplace behind training and inference templates — the abstraction doesn't leak, ever, because leakage is precisely what hands customers a vendor-lock-in talking point.

## What gets visible to admins

Admin shell ([ui.md](ui.md)) surfaces:

- **Marketplace mix dashboard** — % of Runs by marketplace this week, per GPU class.
- **Per-marketplace inventory** — the same view as the existing GPU Inventory page, filterable by marketplace.
- **Per-marketplace reconciliation** — separate diff reports per source.
- **Failover events** — Runs/Pods that crossed marketplaces during their lifecycle (with reasons).

Operators need to see the supply mix because pricing arbitrage decisions, marketplace-relations problems, and reliability incidents are all keyed on marketplace identity — even though the tenant view is collapsed.

## What to build first

In the v0.1 lift:
1. The `Marketplace` trait in `onrup-marketplaces` (or rename `onrup-vast` → `onrup-marketplaces` and make Vast.ai one of N impls).
2. The Vast.ai impl conforming to the trait (existing logic, repackaged behind the interface).
3. Snapshot storage path includes the marketplace dimension from day one.
4. Blacklist / failure-penalty schema includes marketplace from day one.

In v0.2:
5. RunPod community impl + SaladCloud impl.
6. Cross-marketplace blended forecasts in the forecaster.
7. Admin shell additions: marketplace mix dashboard, per-marketplace reconciliation.

In v0.3+: every additional marketplace is a new Rust file + a new YAML row.

The point of doing the abstraction at v0.1 (even with one marketplace) is that **it costs almost nothing now and saves a refactor later**. The single-marketplace branch never gets baked into FSMs, orchestrators, or UI — the seam is in the right place from day one.
