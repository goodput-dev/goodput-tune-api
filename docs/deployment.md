# Deployment

The Onrup API runs on Kubernetes. GPU training and inference do not run in the
control-plane cluster; provider adapters lease them on demand from Vast.ai and
compatible providers.

## Footprint

`deploy/k8s/base` defines:

- the API Deployment and Service;
- the commerce worker (Stripe meter delivery + webhook projection);
- the static console behind nginx;
- a version-matched migration Job;
- Traefik IngressRoutes with ACME TLS;
- default-deny NetworkPolicies;
- an ExternalSecret for every credential.

Managed PostgreSQL and S3-compatible object storage sit outside the cluster.
`deploy/k8s/overlays/prod` adds a second API replica, PodDisruptionBudgets, an
HPA, and topology spread.

```bash
docker build -t ghcr.io/goodput-dev/onrup:<sha> .   # or let CI do it
kubectl kustomize deploy/k8s/overlays/prod
kubectl apply -k deploy/k8s/overlays/prod
```

Do not deploy the checked-in image placeholder — CI fails the build if
`replace-with-digest` survives into the prod overlay. Secrets are materialized
by External Secrets, never committed.

## Database roles

Two roles, created once by `deploy/sql/roles.sql`:

| Role             | Owns schema | Used by                    |
|------------------|-------------|----------------------------|
| `onrup_migrator` | yes         | migration Job, workers     |
| `onrup_api`      | no          | API replicas               |

This split is load-bearing rather than hygiene. A table's owner bypasses its own
row-level security, so an API connecting as the owner would leave every
tenant-isolation policy in migration 12 completely inert while still reading as
a control in review. `onrup api` calls `onrup_db::pool::role_posture` at startup
and refuses to serve production traffic as a role that is superuser, has
`BYPASSRLS`, or owns an RLS-protected table.

Migration 15 grants DML to `onrup_api` if that role exists, and is a no-op where
it does not — local-dev and CI keep working unchanged.

## Migrations

Migrations run as a one-shot, version-matched Job before the API rollout, using
the migrator role. API replicas do not migrate at startup: during a rollout they
would race the same DDL.

```bash
kubectl apply -k deploy/k8s/overlays/prod
kubectl wait --for=condition=complete job/onrup-migrate -n onrup --timeout=10m
kubectl rollout status deployment/onrup-api -n onrup
```

`/readyz` compares the applied migration count against the count compiled into
the binary, so a replica that starts against an un-migrated database stays out
of the Service endpoints. That is a backstop, not the plan.

The prototype migrations still include workload tables. They remain for
local smoke-test compatibility and must be replaced by identity-and-commerce-only
migrations before production data exists.

## Required configuration

The API fails fast rather than degrading quietly. Outside `ONRUP_ENV=local` it
refuses to start without:

- `DATABASE_URL` pointing at a role that RLS actually constrains;
- `JWT_SIGNING_KEY`;
- `S3_ENDPOINT` / `S3_REGION` / `S3_ACCESS_KEY` / `S3_SECRET_KEY` — no fallback
  to the local MinIO defaults;
- `STRIPE_SECRET_KEY` **and** `STRIPE_WEBHOOK_SECRET` — one without the other is
  refused, since a key with no webhook secret means the webhook endpoint accepts
  unsigned payloads;
- SMTP settings — the console email transport writes login codes to stderr and
  is refused in production;
- `ONRUP_CORS_ALLOWED_ORIGINS` — an exact origin, never `*` and never plaintext
  http. Browsers reject a wildcard on credentialed requests, which is how the
  console calls the API.

## Scaling

Pre-traffic:

- one API replica;
- one commerce worker;
- smallest viable general-purpose node pool;
- suspended periodic jobs;
- demand-created automation Jobs;
- provider GPU leases with hard deadlines and independent janitor cleanup.

The prod overlay moves the API to two replicas with an HPA (CPU 70%, memory 80%,
2–6 replicas) and a PDB. The API is stateless. The commerce worker stays at one
replica with `strategy: Recreate` and no PDB — it drains a queue, so more
replicas add outbox contention without shortening it, and a single-replica PDB
would block every node drain.

## Automation jobs

`deploy/k8s/examples/automation-job.yaml` is suspended and consumes no compute.
The controller renders a unique Job only after it validates entitlement and
takes a cost authorization. Jobs have no Kubernetes API token, no
database/Stripe/provider secret, a hard deadline, no retry by default, and a
short post-completion TTL. The `onrup-automation` NetworkPolicy limits them to
outbound TLS and explicitly blocks the cloud metadata service and all RFC1918
ranges — they run model-authored code over untrusted input.

The production automation image must pin Claude Code and Ollama CLI versions by
digest. It contains the automation skills (not included in this archive; see
[automation.md](automation.md)), the restricted inference helper,
and the headless launcher. Ollama credentials are scoped to that Job.

## Health and rollout

- `/livez` — liveness. Event loop only. A dependency outage must not fail it, or
  one Postgres blip restarts every pod simultaneously.
- `/readyz` — readiness. Postgres reachable and schema compatible. Object
  storage is deliberately *not* checked: a provider blip would pull every
  replica out of service at once, turning a partial outage into a total one.
- `/healthz` — unauthenticated always-200 alias, retained for the smoke scripts.

Rolling updates use `maxUnavailable: 0`. The API installs a SIGTERM handler and
drains in-flight requests via `with_graceful_shutdown`, with a 45s termination
grace period — without that, every deploy severed live requests.

## Verification

For each release:

1. render manifests with `kubectl kustomize` (CI does this, and fails on a
   surviving image placeholder);
2. scan and sign images (CI: Trivy + cosign keyless);
3. run Rust unit/integration tests;
4. run Stripe test-mode webhook and meter-event tests;
5. run a MinIO multipart upload round trip;
6. run a manually authorized Vast.ai smoke with a strict cost/TTL ceiling;
7. prove the provider instance and temporary evaluation endpoints are gone.
