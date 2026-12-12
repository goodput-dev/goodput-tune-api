# Multi-tenancy

onrup is multi-tenant from day one, even though MVP exposes only solo accounts. The scaffolding (tenant rows, RLS, scoped credentials) is in place at v0.1 so v0.3's orgs feature is a UI/permission expansion, not a re-architecture.

## What "tenant" means here

A **tenant** is the unit of:
- **Data isolation** — datasets, runs, deployments belong to exactly one tenant.
- **Billing** — credits and charges live on the tenant.
- **Auth** — JWTs and API keys are issued to one tenant.

In v0.1, one user = one tenant. In v0.3, a tenant is an org and users are members with roles. Code that reads `tenant_id` keeps working unchanged across the transition.

## The two roles at MVP

`tenants.role` is `tenant` or `admin`:

- **`tenant`** — sees only its own data. Most users.
- **`admin`** — operator. Sees GPU intelligence dashboards, all tenants' summaries (for support), reconciliation reports, the host blacklist.

Admin is **not** "super tenant." Admins do not run training jobs or hold credit balances. The intent is clean separation between operating the platform and using it.

## Isolation: Postgres Row-Level Security

Every tenant-scoped table has `tenant_id uuid NOT NULL`. RLS policies block cross-tenant reads at the database layer:

```sql
ALTER TABLE runs ENABLE ROW LEVEL SECURITY;

CREATE POLICY runs_tenant_isolation ON runs
  FOR ALL
  USING (tenant_id = current_setting('app.tenant_id')::uuid);

CREATE POLICY runs_admin_all ON runs
  FOR ALL
  USING (current_setting('app.role') = 'admin');
```

The `onrup api` process sets `app.tenant_id` and `app.role` per Postgres connection, derived from the JWT, before issuing any query. A buggy handler that forgets to filter by tenant still cannot read other tenants' rows — RLS blocks it at query time.

Background workers (orchestrators, janitor, etc.) connect as a privileged `service` role that bypasses RLS. Their queries scope explicitly by `tenant_id` in the WHERE clause; the RLS bypass is a tradeoff for being able to operate on rows from many tenants in a single sweep.

## Isolation: serving instances (per-tenant pods)

From v0.2 onward, **a serving Pod is owned by one tenant** and hosts only that tenant's LoRA deployments ([serving.md](serving.md)). `pods.tenant_id NOT NULL`. The serve-orchestrator's pod-fit logic explicitly filters `WHERE tenant_id = $current_tenant`. The inference engine's KV cache is therefore confined to a single tenant's traffic — no cross-tenant side-channel surface.

Cross-tenant co-residency exists only as a v0.5 opt-in **Shared Tier** ([roadmap.md](roadmap.md)) where tenants explicitly trade isolation for cheaper inference. The schema is forward-compatible (a future `tenant_0` sentinel + `pod_attachments.tenant_id`) so adding the tier doesn't disturb v0.2 deployments.

Training instances were always per-Run (one Run = one instance) and that hasn't changed.

## Isolation: object storage

One bucket per tenant: `s3://onrup/tenants/<tenant_id>/`. `onrup-storage::Client::tenant(id)` returns a wrapper hard-coded to that bucket. There is no `Client::any()` that can cross tenants. Cross-tenant reads happen only at one place — the admin bucket — and only from admin-owned code paths.

In production (Hetzner), object storage credentials are master-scoped (the control plane holds them). In v0.3 we'll switch to per-tenant short-lived credentials; for MVP, code-level isolation + audit logging is the boundary, with master credentials as the trust root. See [security.md](security.md).

## Isolation: secrets

Each tenant's HF token, judge API key (if BYO), and Stripe customer ID are stored in a `tenant_secrets` table encrypted with a per-tenant data key. Master KMS key in env. Decryption only happens server-side, scoped to the tenant making the request.

Agent boot credentials (S3 scoped + rental API key + HF token) are issued just-in-time and embedded in the onstart script env. Never written to disk in plaintext.

## Quotas (planned for v0.2+)

Per-tenant quotas live in a `tenant_quotas` table:

| col | type |
|-----|------|
| tenant_id | uuid pk |
| max_concurrent_runs | int default 3 |
| max_concurrent_deployments | int default 5 |
| max_dataset_bytes | bigint default 50 GB |
| max_monthly_spend_cents | bigint nullable |

Quotas are checked at the API edge before the FSM transitions out of `Draft`. Out-of-quota returns `409 Conflict` with a structured error code.

MVP defaults are generous (the v0.1 UI doesn't surface them). Expose in v0.2.

## Audit log

`audit_log` records every tenant- and admin-initiated state change. The schema is in [data-model.md](data-model.md). The two main consumers:
- **Tenant** sees their own actions only (visible at `/audit` in the tenant shell, optional v0.3).
- **Admin** sees everything via `/admin/audit`. Cross-tenant filtering is supported.

Audit rows are mirrored daily to `s3://onrup/admin/audit/<yyyy>/<mm>/<dd>.parquet` for long-term retention.

## v0.3 — orgs and members

When orgs ship:

- `tenants` becomes `orgs` (renamed in migration).
- New `users` and `org_members` tables. A user belongs to ≥1 org with one role per membership: `org_admin`, `org_member`, `billing_only`.
- JWT carries both `user_id` and `org_id`; API keys are org-scoped.
- RLS policies update to use `app.org_id` (rename only — semantics unchanged).
- The "solo account" of v0.1 becomes a one-member org behind the scenes; existing JWTs are migrated transparently.

This is intentionally a small, mechanical change. Nothing in the orchestrators, billing, or storage paths needs to know.

## What to build first

1. The `tenants` table + RLS scaffolding from day one.
2. Per-Postgres-connection tenant context setting in `onrup api`.
3. `onrup-storage::tenant()` and the no-cross-tenant-method invariant.
4. Audit log writes on every state transition.

Quotas, secrets encryption, and orgs come in v0.2/v0.3. The v0.1 system is "single shared bucket key, encryption-deferred, no quotas" — but with all the joints in place to layer those on without rewrites.
