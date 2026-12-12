# Onrup architecture

This is the canonical target architecture. The current Rust prototype predates
this boundary; code that still persists workload state in PostgreSQL is legacy
and must not be extended.

## The boundary

Onrup is a Kubernetes-hosted control plane for fine-tuning, evaluation, and
inference on external, ephemeral GPU providers.

PostgreSQL stores only:

- users, organisations, memberships, sessions, API-key metadata, and audit actors;
- Stripe customers, subscriptions, prices, entitlements, meter-event outbox rows,
  invoices, credits, and immutable commerce reconciliation records.

PostgreSQL does **not** store runs, datasets, checkpoints, deployments, provider
offers, logs, evaluation cases, queues, or GPU-instance state. Those are immutable
manifests and append-only events in object storage. Kubernetes owns short-lived
control-plane execution state. Stripe owns the commercial ledger.

## Components

```text
console.onrup.com
        |
        v
api.onrup.com  ───────────────> PostgreSQL
  Kubernetes                   identity + commerce only
        |
        +──> Stripe API / webhooks / meter-event outbox
        |
        +──> tenant-scoped object storage
        |      manifests, datasets, weights, logs, evals, usage events
        |
        +──> short-lived Kubernetes Jobs (CPU)
        |      validation, dataset generation, evaluation, reconciliation
        |
        +──> provider adapters
               Vast.ai first; other compatible GPU providers later
                       |
                       v
               ephemeral GPU workers
               Unsloth / Axolotl / TRL training
               vLLM / SGLang / custom inference
```

The API is stateless. It validates authorization and entitlement, coordinates
resumable multipart uploads directly to object storage, writes a signed intent
manifest, and returns its stable ID. Controllers
claim intents with object-store conditional writes, create provider resources,
and append events. Materialized views are disposable caches rebuilt from those
events.

## Kubernetes control plane

The initial production footprint is deliberately small:

- one API replica while pre-traffic, with a rollout surge only during deploys;
- no resident GPU workload;
- no permanently running evaluation or dataset-generation worker;
- one lightweight controller only when asynchronous work is queued;
- suspended CronJobs for periodic reconciliation until enabled;
- object storage and managed PostgreSQL outside the cluster;
- Cluster Autoscaler/Karpenter allowed to reduce worker capacity to the smallest
  viable node pool.

At sustained traffic, the API can move to two replicas with a PodDisruptionBudget.
GPU compute remains outside the control-plane cluster and is created only after
an authorized job has demand and a cost reservation.

Every Job uses `activeDeadlineSeconds`, `backoffLimit`, a cost ceiling, scoped
credentials, and `ttlSecondsAfterFinished`. Provider instances have an independent
lease and janitor deadline so a dead controller cannot leave compute running.

## Workload protocol

Each operation has an immutable intent:

```text
tenants/<tenant_id>/<kind>/<job_id>/intent.json
tenants/<tenant_id>/<kind>/<job_id>/events/<ulid>.json
tenants/<tenant_id>/<kind>/<job_id>/artifacts/...
tenants/<tenant_id>/<kind>/<job_id>/result.json
```

An intent includes its tenant, input content hashes, template revision, cost
authorization, deadline, idempotency key, and desired output. Events are
append-only. `result.json` is written conditionally once. Retrying a controller
therefore resumes or converges instead of duplicating paid work.

## Training

The scheduler selects the cheapest offer satisfying a template's measured
requirements; it does not assume a particular provider. The provider boot script
starts the pinned Onrup agent, which:

1. verifies the signed intent;
2. downloads immutable inputs;
3. launches the selected stack (Unsloth is first-class, not exclusive);
4. streams logs, metrics, and checkpoints to object storage;
5. records billable usage events;
6. uploads final artifacts and destroys the provider instance.

Training images are built per CUDA/runtime family and pinned by digest. Vast.ai
on-start parameters are rendered from the same contract consumed by the agent.

## Inference

Inference offers three products behind one OpenAI-compatible API:

- shared/blended inference: requests are placed on compatible pooled capacity;
- dedicated inference: tenant-isolated warm or scale-to-zero replicas;
- custom inference: user-selected runtime, quantization, adapter, and provider
  constraints under a validated template.

The gateway authenticates, checks entitlements, applies rate and spend limits,
and emits usage before routing. A cold endpoint gets a bounded queue and explicit
retry contract; it never silently keeps a GPU warm. Blended capacity is filled
first, then burst capacity is leased only while request pressure justifies it.

## Automated data and evaluation

Users can upload complete or seed training datasets and complete or seed
evaluation suites. Dataset generation and fine-tune evaluation are short-lived automation Jobs.
See [automation.md](automation.md). Headless Claude Code loads project skills (not included in this archive),
uses Ollama Cloud through its official compatibility layer, and writes structured
artifacts. The agent cannot approve cost or publish a model.

A fine-tune is publishable only when the deterministic checks and blinded
candidate-versus-baseline gate pass. A gate can be `pass`, `fail`, or
`inconclusive`; only `pass` enables deployment or publishing.

Every long operation emits append-only progress events. SSE resumes with
`Last-Event-ID`, polling can replay from an event cursor, and checkpoint-aware
operations accept idempotent resume intents. UI percentages are projections of
durable units, never the source of truth.

Three writers append to a run's log — the API for tenant-driven steps, the
orchestrator for matching and provisioning, and the on-box agent for training
itself. Ordering comes from object-store conditional writes rather than a lock,
so `seq` is monotonic but not dense; a writer that loses a race advances.

`total_units` comes from the trainer's own output, parsed by the agent — it is
not computed. The real total depends on how the trainer resolved dataset size,
batching, gradient accumulation, and its own rounding, so anything derived from
template hyperparameters would be a guess that jumps when the truth arrives.
Until the trainer announces it, events carry no total and `percent` is absent
rather than invented.

Event cadence is a capacity decision, not a fidelity one. Each event is an
object, and `onrup_storage::capacity` makes physical object count a first-class
cost, so the agent reports training progress every five minutes rather than at
heartbeat rate. That is roughly 126 objects for a ten-hour run — about 400k such
runs per bucket. Fine-grained step data goes to the metrics shards, which are
packed and rolled up. Emission is best-effort everywhere: `runs.state` is the
system of record, and a worker must never abandon real work because it could not
narrate it.

## Stripe and metering

Stripe is part of the request path, not an after-the-fact invoice export:

1. API authorization resolves a Stripe-backed entitlement and spend limit.
2. Paid work creates a local cost authorization before compute is leased.
3. Raw usage is written durably to object storage with a globally unique event ID.
4. A commerce outbox delivers idempotent Stripe meter events.
5. Stripe webhooks update subscription and invoice projections.
6. Reconciliation compares provider invoices, raw usage, outbox delivery, and
   Stripe invoice line items.

Webhook handlers verify signatures against the raw request body, deduplicate
Stripe event IDs, and return quickly. Processing happens asynchronously. API
requests never trust prices or customer IDs supplied by the console.

See [billing.md](billing.md) for the commerce contract.

## Repository split

- `goodput-tune-api` (this repository; crates still named `onrup`): Rust API, controllers, provider agents, contracts,
  Kubernetes manifests, and automation skills.
- `goodput-tune-console`: static-first Astro/Vue console consuming only the public
  Onrup API. It has no database access and no Stripe secret.

The API and console deploy independently. The console may be served from an edge
platform; Kubernetes is not required for static assets.
