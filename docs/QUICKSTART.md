# Quickstart — running onrup locally

Three commands take you from a clean checkout to a working API + a demo tour.

## Prerequisites

```
rustc ≥ 1.85       # nightly not required
docker + docker compose
just               # https://github.com/casey/just
jq                 # for the demo script
```

## 30-second tour

In one terminal:

```bash
just bootstrap     # containers up, DB migrated + seeded, MinIO bucket, JWT key
just api           # starts the API on 127.0.0.1:8080 (foreground)
```

In another terminal:

```bash
just demo          # walks every API surface end-to-end, prints results
```

That's it. `just demo` exercises:

1. `GET /healthz`
2. `POST /dev/login` as `admin@local` (local-dev only)
3. `GET /v1/me` with the session JWT
4. `POST /v1/keys` to mint an API key
5. `GET /v1/me` using the API key (different auth path, same response)
6. `DELETE /v1/keys/:id` and verifies the key now fails
7. `POST /v1/datasets` — multipart upload of a sharegpt JSONL, inline LLM-judge stub, conversion to ChatML
8. `GET /v1/datasets/:id/report` — the validation report from S3
9. `marketplace-poller --marketplace mock --once` — writes a real Parquet shard
10. Lists everything in MinIO

## What `just bootstrap` actually does

Each step is also a standalone recipe:

| Step | Recipe |
|---|---|
| `docker compose up -d` (Postgres :5433, MinIO :9000) | `just up` |
| Apply 13 SQLx migrations | `just db-migrate` |
| Seed catalog (8 marketplaces, 13 GPU classes, 43 models, 48 templates, admin tenant) | `just db-seed` |
| Create the `onrup` bucket (`admin/` prefix) MinIO bucket | `just minio-bootstrap` |
| Generate Ed25519 JWT keypair, write to `.env` | `just ensure-jwt` |

## Useful operator recipes

```bash
just psql                # drop into psql against the local DB
just minio-ls            # tree-print all MinIO buckets and contents
just list-templates      # see the v0.1 catalog (40 training + 8 inference)
just check-templates     # validate every shipped YAML
just poll-mock           # one tick of the mock marketplace poller
```

## Reset

```bash
just down                # stop containers, keep volumes
just nuke                # wipe everything (containers + volumes)
just reset               # nuke + bootstrap from scratch
```

## What's actually in the API at this point (M5)

| Method | Path | Notes |
|---|---|---|
| GET | `/healthz` | always 200 |
| POST | `/dev/login` | `ONRUP_ENV=local` only |
| POST | `/v1/auth/magic-link` | console driver in dev — code prints to API stderr |
| POST | `/v1/auth/exchange` | code → access JWT + refresh token |
| POST | `/v1/auth/refresh` | rotate access JWT |
| POST | `/v1/auth/logout` | revoke a refresh token |
| GET | `/v1/me` | session JWT or API-key JWT both work |
| POST | `/v1/keys` | mint API key (returned exactly once) |
| GET | `/v1/keys` | list tenant's keys |
| DELETE | `/v1/keys/:id` | revoke |
| POST | `/v1/datasets` | multipart: name, source_format, target_formats, file |
| GET | `/v1/datasets` | list |
| GET | `/v1/datasets/:id` | detail |
| GET | `/v1/datasets/:id/report` | the validation report JSON |

What's *not* there yet (per [roadmap.md](roadmap.md)):

- `/v1/runs/*` — M6 (the headline feature, where onrup actually trains models)
- `/v1/billing/*` — M7
- `/v1/deployments/*` — v0.2
- `/v1/admin/*` — M9 (admin shell)

## Common issues

- **Port 5433 in use** — host already has Postgres there. Stop it, or remap the host port in `docker-compose.yml`.
- **`JWT_SIGNING_KEY missing`** — run `just ensure-jwt` (or `just bootstrap`).
- **`dev.disabled` from `/dev/login`** — your API was started without `ONRUP_ENV=local`. The justfile's `just api` recipe uses dotenv-load, so make sure `.env` has `ONRUP_ENV=local` (it does by default).
- **`MissingRegion` from S3** — `just api` reads `S3_*` from `.env`. If you removed those, copy from `.env.example`.

## Manual tour (if you want to drive without `just demo`)

The detailed step-by-step walkthrough lives in [local-dev.md](local-dev.md). The `just demo` script is a faithful translation of it — same calls, same order, same expectations.
