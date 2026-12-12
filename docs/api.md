# API

REST + Server-Sent Events. Single ingress at `https://api.onrup.com` (production) or `http://localhost:8080/api` (local dev).

The API is the contract. The UI is a client of it. The CLI ([cli.md](cli.md)) is a client of it. There is nothing the UI can do that the API cannot.

Versioning: URL prefix `/v1/`. Breaking changes ship as `/v2/` with a parallel implementation; we never silently break a path.

## Auth

`Authorization: Bearer <jwt>`. One JWT verification path covers both:

- **UI sessions** — short-lived (15 min), refreshed via HttpOnly refresh-token cookie.
- **API keys** — long-lived JWTs issued via `POST /v1/keys`, scoped to a subset of operations.

Issuance and the magic-link flow are in [auth.md](auth.md).

`401 Unauthorized` on missing/invalid token. `403 Forbidden` on a valid token whose scopes don't cover the requested operation. Never silently 404 to mask permission failures.

## Error envelope

Every non-2xx response is JSON:

```json
{
  "error": {
    "code": "run.dataset_format_mismatch",
    "message": "Dataset format 'jsonl-pref' does not match template's required input 'sft-chatml'.",
    "detail": {
      "dataset_format_id": "uuid",
      "expected_input_format": "sft-chatml"
    }
  }
}
```

`code` is a stable string (never a Postgres SQLSTATE). `message` is human-readable; the UI may show it directly. `detail` is structured context for the client. Never leak internal stack traces.

Codes are namespaced: `auth.*`, `run.*`, `dataset.*`, `deployment.*`, `billing.*`, `quota.*`. Adding a new error code is a doc change in this file plus a constant in `onrup-core::errors`.

## Idempotency

Mutating endpoints accept `Idempotency-Key: <uuid>`. The server stores `(tenant_id, key)` → `(status_code, body_hash)` for 24 h. Repeat requests within that window return the original response. Unset key = retries are at the client's risk.

## Pagination

Cursor-based. List responses include:

```json
{
  "items": [...],
  "next_cursor": "opaque-string-or-null"
}
```

Page size is per-endpoint, capped at 100. Cursors expire after 24 h.

## Endpoints (v0.1 surface)

### Auth

```
POST   /v1/auth/magic-link          # request a login email
POST   /v1/auth/exchange            # exchange a magic-link code → JWT + refresh
POST   /v1/auth/refresh             # refresh-token → new short-lived JWT
POST   /v1/auth/logout              # invalidate refresh token

POST   /v1/keys                     # create an API key (returns the key once)
GET    /v1/keys                     # list the tenant's keys (without secrets)
DELETE /v1/keys/{id}                # revoke
```

### Account

```
GET    /v1/me                       # tenant info + role + balance + quota
PATCH  /v1/me                       # display_name only at MVP
```

### Data assets and resumable uploads

```
POST   /v1/data-assets/uploads      # start multipart upload
GET    /v1/data-assets/uploads/{id} # reconcile parts/bytes after reconnect
POST   /v1/data-assets/uploads/{id}/parts
                                    # renew scoped URLs for missing parts
POST   /v1/data-assets/uploads/{id}/complete
DELETE /v1/data-assets/uploads/{id} # abort unsealed upload

GET    /v1/data-assets              # training/eval, full/seed, paginated
GET    /v1/data-assets/{id}         # immutable manifest + validation summary
GET    /v1/data-assets/{id}/report  # validation report
POST   /v1/data-assets/{id}/generate
                                    # seed -> draft full derivative
DELETE /v1/data-assets/{id}         # hide; pinned content remains addressable
```

`kind` is one of `training_full`, `training_seed`, `evaluation_full`, or
`evaluation_seed`. Complete user-authored assets do not require generation.

### Models & templates

```
GET    /v1/models                   # the model catalog
GET    /v1/templates/training       # filtered by ?model=
GET    /v1/templates/inference      # v0.2+
```

Tenants see only `status: stable` templates by default; `?include=experimental` opts into the rest.

### Runs

```
POST   /v1/runs                     # create (returns Draft)
POST   /v1/runs/{id}/submit         # Draft → Validating
POST   /v1/runs/{id}/cancel         # any active → Cancelled
GET    /v1/runs                     # list, filter by status, model, dates
GET    /v1/runs/{id}                # detail incl. current state + metrics summary
GET    /v1/runs/{id}/logs           # paginated log lines
GET    /v1/runs/{id}/metrics        # paginated structured metrics
GET    /v1/runs/{id}/weights        # signed download URL for weights/final/

GET    /v1/runs/{id}/stream         # SSE: state changes + new log/metric shards
POST   /v1/runs/{id}/resume         # idempotent resume from sealed checkpoint
```

### Durable operations

```
GET    /v1/operations/{id}          # current progress projection   [implemented]
GET    /v1/operations/{id}/events?after=<seq>                        [implemented]
GET    /v1/operations/{id}/stream   # SSE; supports Last-Event-ID    [implemented]
POST   /v1/operations/{id}/resume                                    [not implemented]
POST   /v1/operations/{id}/cancel                                    [not implemented]
POST   /v1/operations/{id}/retry-from-checkpoint                     [not implemented]
```

The cursor is a monotonic integer `seq`, not an opaque id, so `after=` and SSE
`Last-Event-ID` are the same value. Sequence numbers are monotonic but **not
dense**: a writer that loses a race advances rather than retrying, so gaps are
expected and readers must not assume `seq + 1`.

`/stream` emits standard SSE but is authenticated by the `Authorization` header
like every other route. `EventSource` cannot set headers, so a browser client
must read it with `fetch()` + `ReadableStream` — see `goodput-tune-console`'s
`src/lib/progress.ts`. Putting the token in the query string would write
credentials into every access log, so it is not supported.

`percent` is derived at read time from `completed_units / total_units` and is
absent when the total is unknown. Nothing stores a percentage.

The same contract covers uploads, validation, generation, evaluation, training,
publishing, and endpoint warm-up. A progress response includes stage,
completed/total units, latest event ID, checkpoint, and `resumable`.

### Publications (Hugging Face Hub uploads)

```
POST   /v1/runs/{id}/publications   # publish this Run's weights to HF (returns Publication)
GET    /v1/runs/{id}/publications   # list publications for this Run
GET    /v1/publications/{id}        # detail incl. live state and (when ready) hf_repo_url
GET    /v1/publications/{id}/stream # SSE: state changes
POST   /v1/publications/{id}/cancel # any non-terminal → Cancelled

GET    /v1/runs/{id}/model-card?format=md|json
                                    # preview the auto-generated model card before publishing
```

`POST /v1/runs/{id}/publications` body:

```json
{
  "hf_namespace": "acme-research",
  "hf_repo_name": "qwen-7b-support-tuned",
  "hf_visibility": "private",
  "hf_license": "apache-2.0",
  "model_card": "<full markdown; pre-fetched from /model-card and edited by the user>",
  "include_checkpoints": false,
  "include_metrics": false
}
```

Detail in [publishing.md](publishing.md).

### Forecast

```
GET    /v1/forecast/cost?model=...&template=...&dataset_size=...
                                    # estimated cost-now, ETA, wait windows
```

Cached server-side for 5 min. See [gpu-intelligence.md](gpu-intelligence.md).

### Deployments (v0.2+)

```
POST   /v1/deployments              # create
POST   /v1/deployments/{id}/warm    # explicit warm (scale-to-zero deployments)
POST   /v1/deployments/{id}/retire  # → Retiring
POST   /v1/deployments/{id}/resume  # rebuild from pinned intent after interruption
GET    /v1/deployments
GET    /v1/deployments/{id}         # incl. live throughput/queue/cost share
GET    /v1/deployments/{id}/stream  # SSE
```

### Billing

```
GET    /v1/billing/subscription     # Stripe-backed plan and account standing
GET    /v1/billing/entitlements     # feature/limit projection
GET    /v1/billing/usage            # raw-vs-delivered metering summary
GET    /v1/billing/invoices         # Stripe invoice projections
POST   /v1/billing/portal-session   # short-lived Stripe Billing Portal URL
```

### Inference (tenant-facing endpoint, separate origin)

`https://serve.onrup.com/<tenant>/<deployment-slug>/v1/chat/completions` — OpenAI-compatible chat completions surface, served by `onrup serve-gateway`. Auth via the same JWT or API key, in `Authorization: Bearer ...`.

This is the only path that hits the gateway; everything else above goes through `onrup api`.

## Admin endpoints (role: admin only)

Mounted under `/v1/admin/`:

```
GET    /v1/admin/tenants
GET    /v1/admin/tenants/{id}
POST   /v1/admin/tenants/{id}/credit_adjustment
GET    /v1/admin/gpu/inventory
GET    /v1/admin/gpu/price-history
GET    /v1/admin/gpu/forecast-accuracy
GET    /v1/admin/blacklist
POST   /v1/admin/blacklist
DELETE /v1/admin/blacklist/{host_id}
GET    /v1/admin/reconciliation
GET    /v1/admin/audit
```

Returning `403` to a tenant calling admin paths is correct.

## SSE streams and replay

State changes (Run, Deployment) and new log/metric shards push as `event:` typed messages:

```
event: state
data: {"id":"run-123","state":"Training","at":"2026-04-30T12:34:56Z"}

event: log
data: {"shard_key":"runs/.../logs/abc.parquet","row_count":340}

event: metric
data: {"step":1500,"loss":0.32,"throughput_tps":880}
```

The client opens one SSE per active operation. Reconnection uses
`Last-Event-ID`; the server replays from that point. The console persists the
cursor and falls back to the events endpoint when a browser or proxy cannot keep
SSE open.

## Rate limits

- Unauthenticated: 60 req/min per IP.
- Authenticated: 10 req/sec per tenant on read paths; 1 req/sec on write paths.
- Inference path: governed by the deployment's queue config, not by API rate limits.

`429 Too Many Requests` includes `Retry-After`.

## What we deliberately keep out

- **GraphQL.** REST + SSE is enough. Adds complexity, weakens caching, fragments tooling.
- **Customer-configured outbound webhooks.** SSE covers console progress. Stripe
  inbound webhooks are mandatory commerce infrastructure and are not optional.
- **Long-poll.** SSE strictly better.

## What to build first

1. Auth endpoints + JWT verification middleware.
2. Datasets POST + GET + report endpoint.
3. Runs CRUD + submit + cancel + SSE stream.
4. The admin endpoints needed for the GPU Inventory + Reconciliation screens.

Deployment endpoints ship at v0.2. The forecast endpoint also at v0.2 — it's empty before the forecaster has data.
