# Roadmap

Five releases. Each one ships an end-to-end story; nothing partially-implemented.

Ordering reflects the project's priority hierarchy: **cost > reliability > speed**. Cost is best controlled by getting GPU intelligence and cleanup right at v0.1. Speed (the serving plane) waits until v0.2 — there's no point optimising inference latency before you can reliably produce a model.

## Build progress

v0.1 is broken into 12 implementation milestones. M0–M5 are shipped (plus a DX pass after M5); M6–M11 remain. M6 is split into two sub-milestones (M6a mock end-to-end, M6b real-GPU smoke) so the mock half can land without GPU spend and unblocks M7/M9 work in parallel.

| #    | Milestone                                                  | Status | What it landed (or will)                                                                                                                     |
|------|------------------------------------------------------------|--------|----------------------------------------------------------------------------------------------------------------------------------------------|
| M0   | Workspace + scaffolding                                    | ✓     | Cargo workspace (6 crates), docker-compose (Postgres + MinIO), justfile, GitHub Actions CI, all subcommands stubbed.                          |
| M1   | `onrup-core` (FSMs) + `onrup-templates` (validator)      | ✓     | 9 plain-enum state machines with exhaustive transition tests. YAML loader + cross-ref + VRAM-fit + selection-rationale validators. `onrup templates check` validates 58 shipped files. |
| M2   | `onrup-storage` + `onrup-db` (migrations + RLS + seed)   | ✓     | aws-sdk-s3 wrapper with tenant-scoped client. 13 SQLx migrations, RLS policies. `onrup db migrate / seed` idempotent. Catalog seeded.        |
| M3   | Marketplace abstraction + Mock + Vast.ai + Parquet shards  | ✓     | `Marketplace` trait, normalised `Offer`, pure `score_offer`. `MockMarketplace` (deterministic, 52 offers across 13 classes) + `VastMarketplace` (real HTTP client). `marketplace-poller` writes real Parquet shards to MinIO. |
| M4   | Auth + minimal API                                         | ✓     | `onrup-api` crate (axum). Hand-rolled Ed25519 JWTs, magic-link → exchange → refresh → logout, dev-login, API keys with revocation. `GET /v1/me` works with both session JWT and API-key JWT. |
| M5   | Dataset upload pipeline                                    | ✓     | `POST /v1/datasets` multipart → S3, inline LLM-judge stub, sharegpt → ChatML adapter (pure Rust). Tenant buckets auto-created. End-to-end smoke writes raw + report + converted file to MinIO. |
| DX   | Local-run wrapper                                          | ✓     | `just bootstrap → just api → just demo` flow. `scripts/demo.sh` exercises every M3–M5 surface end-to-end. [docs/QUICKSTART.md](QUICKSTART.md) the 30-second tour. Idempotent `just ensure-jwt`. Clean checkout to working API in three commands. |
| M6a  | Run lifecycle — mock end-to-end                            | ◯     | `onrup train-orchestrator` driving Run + Instance FSMs against `MockMarketplace`. Onstart Tera materialisation. `onrup janitor` (5-min orphan sweep, list-then-join-then-destroy). Run API endpoints (`POST /v1/runs`, `/submit`, `/cancel`, detail, `/logs`, `/metrics`, `/weights` signed URL, SSE `/stream`). Mock smoke goes Draft → Succeeded without spending a cent. Unblocks M7 + M9. |
| M6b  | Run lifecycle — real-GPU smoke                             | ◯     | `onrup-agent` static `x86_64-unknown-linux-musl` binary (heartbeats every 30s, log/metric Parquet shards, checkpoint sync every N min, `vastai destroy` self-destruct). Onstart wiring on the real Vast.ai side. ~$0.10 manual-gated smoke: Qwen-2.5-0.5B SFT-LoRA on 50 rows → weights in S3 → instance destroyed → ledger correct. |
| M7   | Billing                                                    | ◯     | Credit-ledger flows on top of M2's `credit_transactions` table. Stripe top-up + webhook. Daily reconciliation against marketplace invoices. Can begin in parallel with M6b once M6a lands.   |
| M8   | GPU intelligence v1                                        | ◯     | `marketplace-poller` running 24/7 (the binary exists from M3; this milestone wires the cron and adds the recompactor for `gpu-snapshots/`).   |
| M9   | Tenant + admin UI                                          | ◯     | Astro + Vue islands shells. Tenant: Datasets, Models, Runs, Run detail, Billing, Settings. Admin: GPU Inventory, Price History, Reconciliation. Can begin in parallel with M6b once M6a lands. |
| M10  | HF publishing                                              | ◯     | `Publication` FSM + `q_hf_publish` worker + auto-generated model card + Run-detail Publish modal. Needs M6b weights to exist.                |
| M11  | v0.1 polish                                                | ◯     | VRAM-fit visualisation in launcher, pre-upload cost calculator, end-to-end CI smoke against the v0.1 "definition of done."                   |

Numbers as of the DX pass: 7 crates · 13 migrations · ~5 000 lines of Rust · 52 tests passing · 11 API endpoints · 15 binary subcommands · 58 catalog YAML files validated · 9 `just` recipes wrapping the local-dev loop · one curl+jq tour that runs in <10 s.

## v0.1 — training plane + GPU intelligence v1 + reliability discipline

The whole training story, end-to-end, on real rented GPUs. Solo tenants only.

**Ships:**
- Magic-link auth + JWT + admin/tenant roles. Default-admin seed for local.
- Dataset upload → LLM-judge validation → format conversion (SFT and RL formats).
- Curated training-template library: **40 templates across 13 model families** (35 stable, 5 experimental). Coverage: SmolLM, Qwen3, Llama 3/4, Phi, Gemma, Mistral, DeepSeek-R1-distills, LFM2, Granite, gpt-oss, Falcon 3, OLMo. SFT (LoRA + QLoRA + Full), DPO, and GRPO objectives. Full lineup in [catalog.md](catalog.md).
- `onrup train-orchestrator` driving the Run FSM through to weights in object storage.
- `onrup-agent` on every training instance: heartbeats, log/metric/checkpoint streaming, self-destruct.
- `onrup vast-poller` running 24/7 from day one. The time-series it collects becomes the v0.2 forecast training data.
- `onrup janitor` running 24/7 from day one. Orphan cleanup is non-negotiable, even at MVP — a single leak can be a costly storage bill.
- Rigorous offer scoring with hard floors. Host blacklist with TTL.
- Admin shell: GPU Inventory, Price History, Host Blacklist, Reconciliation.
- Tenant shell: Datasets, Models, Runs, Run detail (live logs/metrics/cost), Billing, Settings.
- Stripe top-ups. Credit ledger with `Pending → Posted | Voided`. Daily reconciliation.
- `onrup templates check` and `onrup templates reload` toolchain.
- **Hugging Face Hub publishing** ([publishing.md](docs/publishing.md)): tenant-initiated push of `Succeeded` Run weights to public or private HF repos, with an auto-generated editable model card. Tenant configures HF token + default namespace + default visibility in Settings. Pure I/O — no new infra beyond the `hf-publisher` queue worker.
- **Pre-launch VRAM-fit visualisation + pre-upload cost calculator**. The Run launcher shows projected peak VRAM vs the chosen GPU class before submit; `/v1/forecast/cost` accepts an `expected_row_count` so customers can estimate before uploading. Both are small lifts on existing data.
- **Marketplace abstraction in place from day one** ([marketplaces.md](marketplaces.md)). The `Marketplace` trait + Vast.ai impl + per-marketplace storage paths + `(marketplace, host_id)`-keyed blacklist all ship in v0.1 even though only Vast.ai is live at launch. The seam is where it needs to be so v0.2 adds RunPod and SaladCloud as new files, not as a refactor.

**Defers:** forecasting, serving plane, dataset augmentation, orgs, CLI, multi-region.

**Definition of done:** a tenant can sign up via magic link, top up $20, upload a JSONL, pick *Qwen-2.5-3B · Fast SFT · LoRA*, hit start, watch logs stream, get weights to download — and one click later, push those weights to a private Hugging Face repo with a useful auto-generated model card. A botched mid-run cancellation voids the unspent credit; a host that crashes mid-training is replaced from the last checkpoint without tenant intervention. A janitor sweep destroys any orphan rented instance within five minutes.

## v0.2 — forecasting + serving plane (per-tenant pods + intra-tenant co-residency)

Speed-tier features now that v0.1 is producing reliable weights.

**Ships:**
- `onrup forecaster` trained on the gpu-snapshots collected since v0.1 launch. Per-`(GPU class, region)` price + availability models. Start with seasonal-naive + linear regression on time-of-day/day-of-week; add Prophet/ARIMA only if simple is insufficient.
- Cost-and-wait-window guidance in the Run launcher: *"Start now $X, ETA Y min — or wait 6h for ~Z% off."*
- Inference templates mirroring training templates, carrying intra-tenant co-residency policy.
- `onrup serve-orchestrator` driving Deployment + Pod FSMs.
- `onrup serve-gateway`: per-deployment bounded queue, cold-start dispatch, 429 + `Retry-After` on overflow, 504 on wait timeout.
- **Per-tenant Serving Pods.** A pod is owned by one tenant; only that tenant's LoRA deployments attach to it. A new deployment first tries to attach to one of *its own tenant's* compatible pods with capacity; only spins up a fresh pod if none fits. **Cross-tenant co-residency is deferred to v0.5's Shared Tier** — the schema is forward-compatible.
- Both scaling modes shipped together — `min_replicas ≥ 1` (always-warm) **and** `min_replicas = 0` (scale-to-zero with queue + cold-start). Shipping only one would miss the point.
- Per-deployment metering with intra-tenant co-residency cost-split per pod-hour.
- Tenant shell additions: Deployments, Deployment detail (throughput, queue depth, replicas, attached siblings, cost).
- Admin shell additions: Forecast Accuracy, Pod Inventory.
- **Learning loop v1**: per-`(template_id, version)` outcome aggregation in `s3://onrup/admin/template-stats/` ([learning-loop.md](learning-loop.md)). Used for data-driven ETA refinement and failure-mode warnings in the Run launcher.
- **Customer-pain closures.** Bundled v0.2 work: per-Run cost cap with auto-cancel, per-deployment budget alarms, OOM auto-recovery (halve batch + retry once), "what to try next" failure-action hints, predictive pre-warm scheduling, pinned base images, stable-template smoke-test CI enforcement, per-tenant reliability report, reproducibility bundle export. Mostly small lifts on existing FSMs and storage.
- **Second + third marketplace adapters** ([marketplaces.md](marketplaces.md)): RunPod community + SaladCloud. With both live, the matcher's top-K is genuinely cross-marketplace, the forecaster ships **cross-marketplace blended** wait-window guidance to tenants, and the admin shell gains a marketplace-mix dashboard. Direct sales-side win: customers who'd otherwise need RunPod or Vast.ai accounts get all of them under one bill.

**Defers:** orgs, augmentation, CLI, cross-tenant Shared Tier.

**Definition of done:** a tenant can take a v0.1 Run's weights, click *Deploy*, choose between Always-Warm and Scale-to-Zero, and start hitting `https://serve.onrup.com/<tenant>/<slug>/v1/chat/completions`. A tenant deploying two LoRAs of the same base model gets them on the same pod, and the two deployments' bills reflect their request shares of one pod-hour.

## v0.3 — orgs, augmentation, CLI

The collaboration release.

**Ships:**
- Orgs + members + roles (`org_admin`, `org_member`). Tenants = orgs from this release on; a "solo account" becomes an org-of-one.
- Permissions: who can launch runs, who can deploy, who can top up, who can revoke API keys.
- Dataset augmentation pipelines: prompt rewriting, back-translation, judge-pruned synthetic data.
- Recompactor for hot logs/metrics shards.
- `onrup` CLI built on the stabilised public API. Commands mirror the UI: `onrup runs create`, `onrup deployments list`, etc.
- Audit log surfaced in the admin shell.
- **Lineage visualisation** in the Run detail UI: graph of base model → dataset → template → Run → published HF repo → deployments. The data already exists; the UI is new.
- **External-weights migration import** — accept a weights upload from another platform as a Deployment input, no re-train required.
- **SDK with built-in 429 retry** in the same crate as the CLI — most customers should never write the backoff loop themselves.

**Defers:** multi-region, advanced RL, invoiced billing.

**Definition of done:** a team of three can share an org, see each other's runs, and run augmentation recipes against a shared dataset before training. The CLI can do everything the UI can.

## v0.4 — scale and sophistication

The "we have customers and they want more" release.

**Ships:**
- Multi-region object storage (Hetzner FSN + HEL or Hetzner + R2 mirror). Run/Deployment can target a region.
- Advanced RL: PPO, multi-turn rollouts, per-tenant custom reward models hosted as side-pods.
- Invoiced billing for larger customers (post-pay, NET-30 terms). Stripe Billing + manual invoicing.
- Smarter forecast models if back-test accuracy from v0.2 is below target. Prophet/ARIMA, possibly a small transformer.
- Quotas + rate limits at the org level surfaced in the admin shell.
- **Datacenter-tier marketplaces** ([marketplaces.md](marketplaces.md)) — TensorDock, Hyperbolic, Crusoe (sustainability angle), FluidStack (enterprise), Lambda Cloud / CoreWeave (premium fallback). The trait-conforming impls are simple; the value is supply diversity for premium tiers (H100/H200) where community-marketplace supply is genuinely thin.
- **Native eval datasets and runner** (MMLU, GSM8K, AlpacaEval, MT-Bench, HumanEval). Run them automatically post-training; surface scores on Run detail and the published HF model card.
- **Failed-Run auto-debugger** — classify failures using the learning-loop's `failure_kind` data, surface the most-likely root cause and one-click "retry with this fix."

**Definition of done:** an enterprise customer with a Stripe-issued NET-30 invoice can run multi-region serving with a custom reward model, and our admin can prove monthly accuracy of forecasts against actuals.

## v0.5 — Shared Tier (`tenant_0` opt-in cross-tenant pods)

The cost-tier release. Until now every serving pod has been per-tenant; this release introduces a community pool for tenants who explicitly trade isolation for lower cost.

**Ships:**
- A `tenant_0` sentinel that owns a pool of cross-tenant pods.
- A per-deployment opt-in flag `shared_tier: true` in the inference template config; default stays `false`.
- Pod-fit logic for shared-tier deployments: pack densely on `tenant_0` pods, with the same intra-pod fairness rules but a wider denominator.
- Co-residency cost split formula stays identical; the denominator widens to all attached deployments on the shared pod.
- Idle-time scratch capacity: a tenant's Cold deployment can elect to warm on a `tenant_0` pod transiently when their dedicated pod isn't strictly required, picking up a per-request "shared-pod" rate.
- UI: the Deployment creator gains a third card (Shared Tier) alongside Always-warm and Scale-to-zero, with the trade-off ("cheaper, shares a GPU with other tenants' adapters") spelled out.
- Admin: `tenant_0` capacity dashboards, per-shared-pod tenant-mix metrics, isolation incident reporting.

**Definition of done:** two tenants who both opt into the Shared Tier with compatible Qwen-2.5-7B LoRAs end up on the same `tenant_0` pod, with their bills reflecting their request shares — and the v0.2 default-isolation tenants on the same platform are completely unaffected.

## What never ships in this roadmap

- Mocked or "fake" GPU mode. Local dev uses MinIO, but training always hits a real rental account. The pattern is the product.
- A Web UI for non-finetuning tasks (full pre-training, embeddings, reranking, etc.). onrup is for SLM finetuning + serving. Stay focused.
- Custom-tier pricing without an admin price-table change. All pricing flows through the `pricing` table.
