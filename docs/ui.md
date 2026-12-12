# UI

Astro 4 + Vue 3 islands + Tailwind. TanStack Query for server state. XState for any non-trivial client flow (upload wizard, run launcher, deployment creator). The server-side FSMs from [state-machines.md](state-machines.md) are mirrored as XState machines on the client so the two stay in lockstep.

The UI is a client of the [API](api.md). It does nothing the API doesn't expose. CLI users get the same product.

## Two shells, one origin

- **Tenant shell** — the product. Datasets, Models, Runs, Deployments, Billing, Settings.
- **Admin shell** — operator-only. GPU Inventory, Price History, Forecast Accuracy, Host Blacklist, Reconciliation, Tenants. Mounted at `/admin`. Routes 403 if the JWT role isn't `admin`.

They share an Astro layout root for chrome (top bar, auth state) but the navs are entirely separate. Admin pages are not reachable from the tenant nav.

## Design principles

The product's promise is "press go and we handle it." The UI's job is to make that feel obviously true.

1. **The GPU rental marketplace is invisible.** No "instance," no "offer," no "host," no marketplace name in the nav, copy, or tooltips. The user picks a model, a template, a dataset; we show estimated cost and estimated time.

2. **The training/serving stack is invisible.** No library names in tenant-facing copy. The user picks a Template by its plain-English label (*"Fast SFT · LoRA · 1×24GB"*). The runtime, hyperparameters, and onstart variant are template-internal.

3. **Credit balance is in the top bar, always.** Every screen shows it. Out-of-balance states are surfaced before the action — never as a 402 surprise after submit.

4. **Per-action cost preview, not just for runs.** The Run launcher and Deployment creator both show estimated cost up front, sourced from `/v1/forecast/cost`. The user hits "go" with their eyes open.

5. **Never block on long ops.** Every action is async + state-machine-backed. Submit creates a record in `Draft` or `Pending`; the UI subscribes to the SSE stream for the entity and renders state transitions live. There are no spinners that own the screen for >2 seconds.

6. **Train and serve are visibly separate.** The left nav splits into a **Training** section (Datasets, Models, Runs) and a **Serving** section (Deployments). Same vocabulary in copy and code.

7. **Forecasted savings shown only when meaningful.** Wait-window suggestions render only if savings ≥ 5%, max three windows. Choice paralysis kills conversion.

## Eight tenant screens

### 1. Datasets
List with state, source format, available adapted formats, validation summary, last-used date.
Detail: validation report card (verdict, top issues), formats list, "Use in Run" CTA, replace/delete actions.

### 2. Models
The model catalog as cards. Each card shows: name, params, suggested use cases, available templates count.
Click → model detail with the curated template picker (filtered by `applies_to_models`). Templates are grouped by objective (SFT / DPO / GRPO).

### 3. Run launcher (under Models or as `/runs/new`)
Wizard:
1. Pick a model + template (if you didn't come from a model card).
2. Pick a dataset (filtered to those compatible with the template's `input_format`).
3. Optional: hyperparameter overrides (only fields in `template.overridable`).
4. Cost preview: now-cost + ETA + up to three wait-windows.
5. Submit.

The wizard runs an XState machine; submit is one API call.

### 4. Runs
List with state, model, template, dataset, started/elapsed, current cost, ETA. Filterable.
Bulk actions: cancel.

### 5. Run detail
The single page where most of the product happens. Live via SSE.

```
┌────────────────────────────────────────────────────────────┐
│  Qwen-2.5-7B · Fast SFT · LoRA       [State: Training]    │
│  $4.21 / ~$5.80 ETA   •   running 22m / ~31m              │
├──────────────┬─────────────────────────────────────────────┤
│ Loss chart   │  Logs (live, filterable)                    │
│ Throughput   │  ...                                        │
│ Cost meter   │                                             │
└──────────────┴─────────────────────────────────────────────┘
```

Actions when `Succeeded`: Download weights, **Publish to Hugging Face**, Deploy this Run (v0.2+).

The Publish action opens a modal:

```
┌────────────────────────────────────────────────────────────┐
│  Publish to Hugging Face                                   │
├────────────────────────────────────────────────────────────┤
│  Repo:      [acme-research      ] / [qwen-7b-support-tuned]│
│  Visibility: ( ) Public  (•) Private                       │
│  License:   [apache-2.0          ▾]                        │
│                                                            │
│  Model card (edit before publishing)                       │
│  ┌──────────────────────────────────────────────────────┐ │
│  │ # qwen-7b-support-tuned                              │ │
│  │                                                      │ │
│  │ LoRA finetune of Qwen 2.5 7B trained on ...          │ │
│  │ ...auto-generated; tenant edits in Markdown...       │ │
│  └──────────────────────────────────────────────────────┘ │
│                                                            │
│  [ ] Include checkpoints   [ ] Include metrics             │
│                                                            │
│              [ Cancel ]   [ Publish to HF ▶ ]              │
└────────────────────────────────────────────────────────────┘
```

After submit, the modal collapses into a status strip on the Run detail page that streams the Publication FSM live: Pending → Validating → Uploading → Succeeded (with link). The user can click into the Publication's own detail page to see the upload progress per-file.

A Run can have multiple Publications (e.g., one private, one public). They list under "Publications" on the Run detail page. Detail in [publishing.md](publishing.md).

### 6. Deployments (v0.2+)
List with state, base model, scaling mode (Always-warm / Scale-to-zero), live throughput, current cost share, attached pod siblings count.

### 7. Deployment detail (v0.2+)
The "scale-trade-off in motion" screen.
- Live throughput + queue depth + 429 / 504 rates.
- Cost meter with co-residency split visible (*"sharing a pod with 2 others; your share this hour: $0.18"*).
- Replica count.
- Re-deploy this version, retire actions.

Deployment creation has its own modal with two big cards (Always-warm vs Scale-to-zero) showing the trade-off explicitly:

```
┌─────────────────────────┐  ┌─────────────────────────┐
│ Always warm             │  │ Scale to zero           │
│                         │  │                         │
│ p50 latency: ~400ms     │  │ p50 latency: ~400ms     │
│ Cold start: never       │  │ Cold start: ~25s        │
│ Idle cost: $0.18/h      │  │ Idle cost: $0.00        │
│                         │  │ Queue: up to 100 reqs   │
│ Min replicas:  [1] [+]  │  │ Wait timeout: 30s       │
│                         │  │ Beyond: 429 + Retry-    │
│                         │  │ After header            │
└─────────────────────────┘  └─────────────────────────┘
```

### 8. Billing
Balance + top-up button → Stripe Payment Element.
Transaction list (chronological): top-ups, debits per Run/pod-hour, voids on cleanup.
Monthly statement download.

### 9. Settings
- **API keys** — create with scopes, revoke.
- **Hugging Face integration**:
  - HF token (write scope required for publishing; we say so explicitly).
  - Default namespace (user or org).
  - Default visibility (public / private).
  - Default license tag.
- **Email + display name**.

## Six admin screens (role: admin)

1. **GPU Inventory** — live offer table (GPU class, region, host, dph, dlperf, reliability, blacklist status), filterable.
2. **Price History** — line charts of median dph by GPU class over 7d/30d/90d.
3. **Forecast Accuracy** — back-test charts, MAPE per class.
4. **Host Blacklist** — table CRUD; reason + TTL fields.
5. **Reconciliation** — daily diff between rental invoice and ledger Posted entries; mismatch alerts.
6. **Tenants** — basic CRUD: impersonate (with audit log), suspend, credit adjustment.

The admin shell is intentionally not pretty. Functional > polished.

## Tech specifics

- **Astro 4** — static-by-default, islands for the live bits.
- **Vue 3 islands** — for stateful pieces (live charts, log streaming, wizard steps).
- **Tailwind** — utility-first; design tokens in `tailwind.config.ts`.
- **TanStack Query** — fetch + cache server state; mutate via API.
- **XState** — wizard/state machines that mirror server FSMs.
- **EventSource** — SSE consumption with reconnect using `Last-Event-ID`.
- **No global state library** beyond TanStack Query + XState. Pinia/Vuex unnecessary at this scope.

Bundle target: under 200 KB JS for the tenant landing page on first load. Run detail page allowed bigger because it's where users live.

## What to build first

1. Auth flow (magic-link request → JWT exchange → store refresh in HttpOnly cookie).
2. Datasets list + detail + upload (the simplest write path; warms up the wizard pattern).
3. Run launcher wizard + Run detail with SSE.
4. Billing top-up + transaction list.
5. Settings.
6. Admin GPU Inventory + Reconciliation (so operators can run the v0.1 system).

Everything serving-related is v0.2.
