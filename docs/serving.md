# Serving

The serving plane only. Training is in [training.md](training.md). The two share nothing in this codebase except object storage.

The user-facing surface is **Inference Templates** + a single scaling knob (`min_replicas`). The internal stack (vLLM, SGLang) is wrapped behind templates and never appears in the API or UI.

## What a Deployment is

A Deployment hosts the frozen weights of a finished Run, behind a stable URL:

```
https://serve.onrup.com/<tenant>/<deployment-slug>/v1/chat/completions
```

Deployments are immutable in their reference: once created, they point at one weight snapshot. To deploy a newer Run, create a new Deployment (and retire the old one if you don't need it).

## Pods, not replicas-of-deployments

A `Run` produces one weight set. A `Deployment` is one tenant's intent to serve that weight set. A **Pod** is one rented GPU instance running an inference engine for **one base model**, owned by **exactly one tenant**, hosting **≤N of that tenant's LoRA deployments**.

**Pods are tenant-scoped.** A tenant's data, adapters, and request traffic never share a pod with another tenant's. This is a hard isolation boundary, not a soft policy. Cross-tenant co-residency (the "Shared Tier" / `tenant_0` opt-in pool) is deferred to v0.5 ([roadmap.md](roadmap.md)) and will require explicit opt-in by tenants who want to trade isolation for cheaper inference.

Within a tenant, multiple deployments **can** co-reside on the same pod — and should, when the inference template permits it. This is the cost lever:

```
                              Tenant A's Pod (rented instance)
                              base: qwen-2.5-7b
                              engine: vLLM
              ┌──────────────────────────────────────────────────┐
              │                                                  │
              │  base weights (in GPU memory)                    │
              │                                                  │
   tenant A ──┼──▶ deployment-slug-A1 ──▶ LoRA adapter A1        │
              │                                                  │
   tenant A ──┼──▶ deployment-slug-A2 ──▶ LoRA adapter A2        │
              │                                                  │
              │   (no other tenant lands here, by design)        │
              └──────────────────────────────────────────────────┘
                  one GPU, two of A's deployments,
                  costs split between A's deployments
```

The serving plane orchestrator's first action when creating a deployment: **try to attach to an existing pod owned by the same tenant with capacity**. Only spin up a fresh pod if none of *that tenant's* pods fit.

Why per-tenant by default:
- Inference traffic carries tenant-specific data (prompts, completions). Same-host co-tenancy is a real isolation boundary; we don't want to be the platform whose serving-side data co-mingles by default.
- The inference engine's KV cache is shared across requests on a pod. Cross-tenant KV cache is a side-channel risk we'd rather not engineer around.
- Pod-level cost share within a tenant is still a real saving for tenants with several LoRAs on the same base.

Why a future Shared Tier is interesting (but not now):
- Free / community / hobbyist tenants who explicitly choose lower cost over isolation can be packed densely on `tenant_0` pods.
- That pool can also serve as an idle-time scratch capacity (run a tenant's LoRA on a `tenant_0` pod when their dedicated pod isn't strictly required).
- Both are **opt-in and fully orthogonal** to the v0.2 product. We design the FSMs and tables so adding it later is a flag, not a refactor.

## The `min_replicas` knob

Every Deployment has `min_replicas`. It's the **only** scaling control a tenant sees. Its value picks one of two product-shaped paths:

### `min_replicas ≥ 1` — Always-warm

- At least one pod replica stays Live, always.
- Predictable latency: cold-start is taken once, at deployment creation.
- Higher idle cost: you pay the pod-hour even when there's no traffic (split with co-residents, but still).
- The right pick for production traffic with a real SLA.

### `min_replicas = 0` — Scale-to-zero

- After `cooldown_seconds` of idle, the pod retires.
- First request after cold time spins up a new replica (or re-attaches to one warming for another deployment).
- Cold-start lag visible to the client.
- Cheap: only pay for time you're actually serving.
- Bounded queue at the gateway: requests beyond `max_queue_depth` get **`429 Too Many Requests`**; requests waiting longer than `max_wait_seconds` get **`504 Gateway Timeout`**.

Both modes ship together in v0.2. Shipping only one would miss the point — the trade-off between them is what the platform exposes.

The deployment creation UI shows the trade-off as two cards, with `min_replicas` slider, expected idle cost, expected p50 latency, and 429 behaviour each spelled out. Detail in [ui.md](ui.md).

## The gateway (`onrup serve-gateway`)

Single ingress for all tenant inference traffic. Per-deployment in-memory state machine ([state-machines.md](state-machines.md) §6).

### Routing
1. Parse `<tenant>/<slug>` from the URL.
2. Look up the deployment row → pod attachment.
3. If the pod has a Live replica with a free slot → dispatch.
4. If the pod is `Cold` (`min_replicas = 0` and zero replicas live) → enqueue, trigger orchestrator to warm.
5. If the queue is full → 429.
6. If a queued request waits beyond `max_wait_seconds` → 504.

### Backpressure
- `max_queue_depth` (default 100) and `max_wait_seconds` (default 30) are per-deployment template defaults with tenant override.
- 429 responses include `Retry-After` derived from the forecaster's expected wait estimate.
- Every queue transition is logged to `serving/<deployment_id>/access-logs/<shard>.parquet`. The Deployment Detail screen shows queue depth, 429 rate, p50/p95 dispatch latency live.

### Fairness across co-resident deployments (intra-tenant)
A pod has finite request slots, all belonging to the same tenant. The gateway tracks per-deployment in-flight count and per-deployment rolling rate. When a slot frees, scheduling is **least-recent dispatch** across that tenant's deployments — prevents one of a tenant's chatty deployments from starving its siblings. There's no cross-tenant fairness concern at MVP because there's no cross-tenant co-residency.

## Pod scaling

- **Scale up** when `(queue_depth × current_throughput_target_seconds) > current_pod_capacity`.
- **Scale down** when no requests for `cooldown_seconds`.
- `min_replicas` is the floor *per deployment*, but co-resident deployments can share a single always-warm pod when their `min_replicas ≥ 1` is satisfied jointly. One always-warm pod hosting four deployments costs a quarter of four separate always-warm pods.

When a pod hits Lost (heartbeat missed), the gateway routes around it instantly, and the orchestrator warms a fresh pod for every attached deployment. Attached deployments enter `Warming` until the new pod is Live; the gateway buffers requests during this window the same way it does cold-start.

## Cost split for co-resident deployments (intra-tenant only)

A pod accrues replica-hours while any replica is `Live` or `Warming`. The cost is split **across that tenant's attached deployments**:

```
deployment_share = α * (request_seconds_in_window / total_request_seconds_in_window)
                 + β * (adapter_resident_bytes_hours / total_adapter_bytes_hours)
```

with α + β = 1 and α defaulting to 0.8 (most cost follows usage; the rest follows occupancy). Settings live in `pricing` ([data-model.md](data-model.md) §2). All deployments in the split denominator are owned by the same tenant — there is no cross-tenant blending.

A deployment with `min_replicas = 0` and zero traffic in a window contributes zero `request_seconds` but still has `adapter_bytes_hours > 0` if its adapter is resident in a co-resident pod's memory. We charge that small β share for storage. When the deployment is fully Cold and the adapter has been evicted, no debit.

## A worked example (intra-tenant)

Tenant A maintains two LoRA finetunes of Qwen-2.5-7B for two different downstream tasks, both deployed as `min_replicas = 1` always-warm.

- Without intra-tenant co-residency: 2 pods × 24 h × $0.50/h ≈ **$24/day**.
- With intra-tenant co-residency on the same pod: 1 pod × 24 h × $0.50/h = **$12/day total**, split between A's two deployments by request share.

A halves their inference budget for hosting two LoRAs on a base they were going to pay for anyway. **This is the serving-plane cost lever at v0.2** — meaningful saving for any tenant with more than one task on the same base model, with no isolation tradeoff because everything stays inside their own boundary.

The cross-tenant version of the same arithmetic (Tenant A and Tenant B sharing a pod) is the v0.5 Shared Tier pitch ([roadmap.md](roadmap.md)).

## What gets shown to the tenant

Deployment creation:
- Two cards: "Always warm" vs "Scale to zero" — the trade-off.
- Inference template picker (filtered by base model + GPU class fit).
- Estimated idle cost, p50 latency, queue/429 thresholds.

Deployment detail:
- Live throughput, queue depth, 429/504 rates.
- Cost meter with co-residency split visible ("you're sharing a pod with 2 other deployments; your share this hour: $0.18").
- Replica count (we say "replicas," not "pods" — close enough, simpler word).

What the tenant **does not** see:
- The pod's host_id, region, or rental marketplace details.
- The runtime (vLLM vs SGLang). Templates abstract this.

(There are no other tenants on a tenant's pod at v0.2. From v0.5's Shared Tier onward, co-tenant *identity* is still private; only the count would be shown to opted-in Shared Tier deployments.)

## What we deliberately do not do at MVP

- **Cross-pod migration of a live deployment.** If a pod dies, all attached deployments enter Warming on a fresh pod. We don't try to move a hot adapter mid-request.
- **GPU-fractional scheduling.** Co-residency operates at LoRA-adapter granularity, not at compute-share granularity. Multi-instance GPU (MIG, vGPU) is out of scope.
- **Custom inference servers.** Templates pin runtime to vLLM or SGLang. BYO server is not a v0.4 commitment.
- **Per-request priority tiers.** Fairness is least-recent-dispatch only. SLA tiers are deferred.

## What to build first

In order, all in v0.2:

1. `onrup-core::deployment_fsm` and `pod_fsm` as `statig` types.
2. `onrup serve-orchestrator` — pulls from `q_warm_pod`, drives Pod FSM, calls the rental API. Crucial: **attach-to-existing-pod logic** before spin-up logic.
3. `onrup serve-gateway` — axum app with the request queue FSM, routing by `<tenant>/<slug>`. Performance-test against synthetic load before declaring done.
4. Inference template loading (`onrup templates check` already covers the schema; add inference-template-specific cross-checks: VRAM budget sums).
5. Deployment + Deployment Detail UI screens.
6. Co-residency cost split in `onrup billing` reconciliation.

End-to-end test: two deployments of the same base model on the same pod, traffic both, verify the access logs split costs as expected.
