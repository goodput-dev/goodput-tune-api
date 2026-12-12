# GPU availability

The "fast path." When a Run or Pod needs a GPU *now*, this is how we pick one — without ever picking a dud.

The slow path (continuous monitoring + forecasting) is in [gpu-intelligence.md](gpu-intelligence.md). The marketplace abstraction itself is in [marketplaces.md](marketplaces.md) — multiple rental marketplaces are pooled under a single scoring policy.

The user never sees any of this. The product surface is "model + template + dataset → cost + ETA → go." Everything below is onrup's plumbing.

## The bar: no dud machines

GPU rental marketplaces are heterogeneous. A "RTX 4090" host can be:
- A pristine 4090 on a 10 Gbps fibre, PCIe 4.0 x16, reliability 0.99 — what we want.
- A 4090 wedged into a PCIe 3.0 x4 slot on a 30 Mbps DSL line, hosted by someone whose machine reboots twice a day. Same `gpu_name`, very different result.

If we can't reliably eliminate the second kind, the platform's promise ("press go and it works") is dead. **Dud avoidance ranks higher than price minimisation** — this is the single most important policy choice in the matcher.

## Multi-axis scoring

Every offer **from every configured marketplace** gets two passes: **hard floors** (any miss → reject), then **weighted score** (rank survivors). The matcher's top-K is global across marketplaces — a Vast.ai offer at #1 and a RunPod offer at #2 is a normal outcome.

### Hard floors (training)

Sourced from `scoring_config.floors` (table in [data-model.md](data-model.md), seeded from `scoring.yml`).

| Axis | Floor | Why |
|------|-------|-----|
| `reliability` | ≥ 0.98 | The biggest single dud-avoidance lever. Below 0.98, hosts mid-train you. |
| `dlperf` | ≥ class-specific floor | Filters PCIe-throttled or mis-clocked GPUs that share a `gpu_name` with healthy ones. |
| `inet_down_mbps` | ≥ 500 | A 13B base model is ~25 GB. At 50 Mbps that's an hour just to download — mostly billed wall-clock. |
| `inet_up_mbps` | ≥ 100 | Checkpoint sync and final-weights upload bottleneck here. |
| `pcie_bw_gbps` | ≥ 12 | Below this, multi-GPU training stalls on bus traffic. Single-GPU runs less affected; we keep the floor anyway because it correlates with overall host quality. |
| `cuda_vers` | ≥ 12.4 | unsloth and recent FlashAttention require it. |
| `disk_space_gb` | ≥ 80 | Base model + dataset + checkpoints fit. |
| `rented` | == false | Obviously. |
| `host_id ∉ blacklist` | — | TTL'd from observed failures. |

### Hard floors (serving)

Tighter. Different `serving_floors` block in `scoring_config`.

| Axis | Floor | Why |
|------|-------|-----|
| `reliability` | ≥ 0.99 | A serving pod going down hits real users; tighten more than training. |
| `inet_down_mbps` | ≥ 1000 | Faster cold starts. |
| `pcie_bw_gbps` | ≥ 16 | Inference latency lives or dies on PCIe transfer time per request. |
| `interruptible` | == false | Never interruptible for serving. Period. |
| `static_ip` | == true (preferred, not floor) | For stable replica identity. |

### Weighted score

Survivors are ranked by:

```
score = w_reliability * reliability
      + w_dlperf       * dlperf / dlperf_max_seen
      + w_inet_down    * min(inet_down, 5000) / 5000
      + w_inet_up      * min(inet_up,   1000) / 1000
      + w_pcie_bw      * min(pcie_bw,    32)  / 32
      - w_dph          * dph_cents / dph_floor_cents
      - w_failure_pen  * recent_failure_count_for_host
```

Weights are in `scoring_config.weights`; tuneable as a config push, not a code change. The `recent_failure_count_for_host` term punishes hosts that just failed us — soft blacklisting before the hard one kicks in.

The matcher requests **top-K** (default K=5), tries them in order, and adds any provisioning failure to the blacklist with TTL. After K failures it returns the Run/Pod to `Matching` with a wait timer; persistent failures alert admin.

## Compatibility matrix (model ↔ GPU class)

The `models.recommended_gpu_classes` array filters offers before scoring. A Qwen-3-7B with `lora` won't be matched against a 12 GB GPU at all — the matcher doesn't even see those offers.

This is data-driven: adding a model is a row in `models`; tightening the model→GPU mapping is editing that row. The shipped v0.1 catalog has **13 GPU classes** ([catalog.md](catalog.md)) ranging from RTX 3080 (12 GB, $0.07/h) to H200 (141 GB, $3.50/h).

## Host blacklist (per-marketplace)

`s3://onrup/admin/blacklist/hosts.json` is the canonical store; the `host_blacklist` table mirrors it for fast lookups in the matcher. Both are updated atomically. Entries are keyed by **`(marketplace, host_id)`** — a bad host on one marketplace doesn't penalise an unrelated host on another.

Entries:

```json
{
  "marketplace": "vast",
  "host_id": "12345",
  "reason": "provisioning_timeout",
  "added_at": "2026-04-30T08:00:00Z",
  "expires_at": "2026-05-07T08:00:00Z"
}
```

Reasons (controlled vocabulary): `provisioning_timeout`, `agent_never_started`, `disk_check_failed`, `repeated_oom`, `ssh_unreachable`, `manual_admin`. Adding a new reason is a code change — the controlled vocabulary keeps reconciliation honest.

TTL defaults to 7 days for non-manual entries. `manual_admin` entries don't expire automatically.

## Why this is hidden from the user

Two reasons:
1. **Tenants don't know what `pcie_bw` means.** Surfacing it would only confuse without informing.
2. **The platform's value is curating these decisions.** If users had to pick offers, they'd pick wrong, blame us, and churn. Hiding the offer set forces us to be good at picking it.

The user-facing surface is exactly two things: estimated cost and estimated ETA. Both come from [gpu-intelligence.md](gpu-intelligence.md) — the forecaster, not the live offer set.

## What to build first

In `onrup-marketplaces`:

1. The `Marketplace` trait (see [marketplaces.md](marketplaces.md)).
2. The first impl (`vast`), conforming to the trait.
3. `score_offer(offer, config, blacklist) -> Option<f32>` — pure, marketplace-agnostic function operating on the normalised `Offer` struct. Returns `None` for hard-floor failures, `Some(score)` for survivors. Unit-testable end-to-end against fixture offers from any marketplace.
4. `match_run(run, config) -> Result<Vec<Offer>>` — top-K selection across **every configured marketplace's** live offers. No side effects. The orchestrator handles the actual `create_instance` call via the right marketplace adapter.
5. Blacklist read/write keyed by `(marketplace, host_id)` (DB + S3) with atomic write-then-update-table.

Tests should include fixture sets per marketplace (with PII scrubbed) exercising every floor and several weight tradeoffs. The "would this reject the worst RTX-4090 hosts on every marketplace today?" test is unit-testable against these fixtures.
