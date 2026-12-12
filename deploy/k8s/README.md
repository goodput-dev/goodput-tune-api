# Kubernetes deployment

`base/` is the full pre-traffic footprint: one API replica, the commerce
worker, the static console, Traefik routing, network policies, and a
version-matched migration Job. `overlays/prod/` adds a second API replica,
PodDisruptionBudgets, an HPA, and topology spread.

```bash
kubectl kustomize deploy/k8s/base
kubectl kustomize deploy/k8s/overlays/prod
```

## First-time setup

1. **Database roles** — run `deploy/sql/roles.sql` as the database admin. This
   creates `onrup_migrator` (owns the schema) and `onrup_api` (DML only).
   The split is load-bearing: a table's owner bypasses its own row-level
   security, so an API running as the owner would leave every tenant-isolation
   policy inert. `onrup api` verifies this at startup and refuses to serve
   production traffic as a role that bypasses RLS.

2. **Secrets** — `base/external-secret.yaml` expects an External Secrets
   `ClusterSecretStore` named `onrup`. Nothing is committed. The API refuses to
   start without object-storage credentials, Stripe keys, and SMTP settings; it
   will not silently fall back to the local MinIO defaults or print login codes
   into the pod log.

3. **Traefik** — the IngressRoutes reference `certResolver: letsencrypt`, which
   must be configured on the Traefik install's static config, not here.

4. **Images** — build via the `Image` workflow, then pin digests:

   ```bash
   cd deploy/k8s/overlays/prod
   kustomize edit set image ghcr.io/goodput-dev/onrup=ghcr.io/goodput-dev/onrup@sha256:...
   kustomize edit set image ghcr.io/goodput-dev/onrup-console=ghcr.io/goodput-dev/onrup-console@sha256:...
   ```

   Never deploy the checked-in `replace-with-digest` placeholder. CI fails the
   `manifests` job if it survives into the prod overlay.

## Release order

The migration Job must complete before the API rollout. `/readyz` reports the
applied migration count against the count compiled into the binary, so a replica
that starts against an un-migrated database stays out of the Service endpoints
rather than serving errors — but that is a backstop, not the plan.

```bash
kubectl apply -k deploy/k8s/overlays/prod
kubectl wait --for=condition=complete job/onrup-migrate -n onrup --timeout=10m
kubectl rollout status deployment/onrup-api -n onrup
```

The Job's `onrup.com/release` annotation must change per release; CI sets it to
the image digest so re-applying the same release is a no-op rather than an
error against an immutable Job spec.

## Health endpoints

- `/livez` — event loop only. A database outage must not fail liveness, or one
  Postgres blip restarts every pod at once.
- `/readyz` — Postgres reachable and schema compatible. Object storage is
  deliberately *not* checked: a provider blip would pull every replica out of
  service simultaneously, turning a partial outage into a total one. Storage
  failures surface as request errors instead.
- `/healthz` — unauthenticated always-200 alias, kept for the smoke scripts.

## Automation jobs

`examples/automation-job.yaml` is suspended and consumes no compute. The
controller renders a unique Job only after it validates entitlement and takes a
cost authorization. Jobs get no Kubernetes API token, no database/Stripe
credential, a hard deadline, no retry, and a short TTL. The `onrup-automation`
NetworkPolicy restricts them to outbound TLS and blocks the cloud metadata
service and all RFC1918 ranges — they run model-authored code over untrusted
input.

## What is not autoscaled

The commerce worker runs one replica with `strategy: Recreate` and no PDB or
HPA. It drains a queue; more replicas add contention on the outbox without
shortening it, and a single-replica PDB with `minAvailable: 1` would block every
node drain rather than protect availability.

## Verification

For each release:

1. render manifests with `kubectl kustomize` (CI does this);
2. scan and sign images (CI does this via Trivy and cosign);
3. run Rust unit/integration tests;
4. run Stripe test-mode webhook and meter-event tests;
5. run a MinIO multipart upload round trip;
6. run a manually authorized Vast.ai smoke with a strict cost/TTL ceiling;
7. prove the provider instance and temporary evaluation endpoints are gone.
