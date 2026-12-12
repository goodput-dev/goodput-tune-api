# Security

Threat-modelled around the things that actually go wrong in this kind of system: leaked credentials, compromised rented hosts, malicious tenant payloads, and orphaned billing.

We are not building a security product. The goal is "no obvious mistakes" — not "defence-grade hardening." Specific, auditable design choices over vague best-practice claims.

## Trust boundaries

```
┌────────────── highly trusted ───────────────────┐
│  control plane processes (api, orchestrators,   │
│  janitor, billing) — hold master credentials    │
│                                                 │
│  Postgres — secrets table content + master key  │
│  reachable only from control plane              │
└─────────────────┬───────────────────────────────┘
                  │ scoped, short-lived credentials
                  │ at instance-create time
                  ▼
        ┌──────────────────────────┐
        │  on-instance agent        │
        │  rental host runs this    │
        │  treat the host as hostile│
        └─────────────┬─────────────┘
                      │ scoped writes
                      ▼
              object storage (Hetzner / MinIO)

        tenants — untrusted by default; isolated by RLS
        admin — trusted to operate; impersonation audited
```

The rental host is **untrusted**. Anything sent to it leaks; anything stored there can be tampered with. The agent's job is to push outputs off the host as fast as possible (object storage), not to defend the host.

## Secrets

### What we hold

- **Master JWT signing key** (Ed25519). Env-loaded; never on disk in plaintext outside the env-loaded location.
- **Master S3 credentials**. Env-loaded.
- **Rental marketplace API key**. Env-loaded.
- **Stripe secret key + webhook signing secret**. Env-loaded.
- **Per-tenant secrets** (HF tokens, judge keys, Stripe customer IDs): in `tenant_secrets` table, encrypted with a per-tenant data key. Master KMS key in env.

### Where they go

- Env vars at process startup. We do not read from a file mid-process.
- Production: env loaded from a secret manager (per-host or via systemd `EnvironmentFile=`).
- Local dev: `.env` file, gitignored, mode 0600.
- **Never logged.** Tracing config strips known secret paths.

### Rotation

- JWT signing key: rotate yearly or on suspected compromise. New key bumps `kid`; old `kid` valid until all sessions expire (≤ 5 years for API keys, but new ones use the new key from rotation forward).
- S3 master credentials: rotated by the operator on Hetzner side; we re-deploy with new env.
- Per-tenant secrets: tenant-initiated via Settings; we just store what they paste.
- Rental marketplace key: see operator runbook (separate doc, not in this repo).

## Per-instance credentials (the most important section)

The on-instance agent gets credentials embedded in the onstart script env. **All scoped to the smallest plausible blast radius.**

| Credential | Scope | Lifetime |
|-----------|-------|----------|
| S3 access key (writes) | `runs/<run_id>/*` only (or `serving/<deployment_id>/*`) | instance lifetime |
| S3 access key (reads) | `models/base/<hf_id>/*` from admin bucket | instance lifetime |
| Rental API key | only the right to destroy `<this_container_id>` | instance lifetime |
| HF token | tenant's HF token (whatever scope they configured). v0.2 splits into read-only-on-instance vs write-only-in-control-plane. | instance lifetime |

**Compromise of an instance → loss of:**
- The data already in `runs/<id>/` (which we wanted to expose anyway).
- The right to destroy this one rental instance (which we wanted to do anyway).
- Tenant's HF token (**real cost** if it carries write scope for [publishing](publishing.md)). At v0.1 there's a single HF-token field per tenant; if they granted write scope, the in-instance agent has it too. v0.2 splits the field into two slots — a read-only token for base-model pulls passed to the agent, and a separate write-scoped token used only by the `hf-publisher` inside the control plane. Until then, we (a) surface token rotation prominently in Settings, (b) recommend a separate read-only token in the docs, and (c) document this as a known limitation rather than silently absorbing it.

**Out of reach from a compromised instance:**
- Other Runs / other tenants.
- Master S3 credentials.
- The control plane.
- Other instances.

The instance can write to its own prefix and destroy itself. That's it.

For MVP, "scoped S3 credentials" is approximated by per-tenant bucket + master key (since Hetzner Object Storage doesn't issue STS-style time-bound credentials directly). v0.3 ships per-instance STS-equivalent issuance via a small onrup-side issuer.

## Inbound to the rental host

Zero. The agent runs no inbound listener. No SSH service. No HTTP server. Control intent is communicated via S3 sentinel files the agent polls. Detail in [in-instance-agent.md](in-instance-agent.md).

This is unusually strict. We choose it because:
- Inbound on rented hosts is a target; reducing the attack surface to "the agent's outbound calls" is much smaller.
- The control plane never needs the host to do anything fast; polling at 30 s is fine for stop signals.

## Tenant-input attack surface

Tenants upload datasets and pick templates. Both are vectors.

### Datasets
- File parsing happens in the validator before training. Use libraries that don't `eval` (rust json/csv/parquet).
- The judge sees a sample of dataset rows. We strip control characters and cap row length before passing to the judge — prompt injection against the judge produces a misleading verdict, not a system compromise.
- Files are written to S3 under the tenant's prefix. No path-traversal vector.

### Template overrides
- Tenants can override fields listed in `template.overridable`. Each field has a typed schema (range-checked numbers, enum strings). Arbitrary Python isn't pluggable.
- The materialised onstart is rendered server-side from a Tera template. The tenant doesn't get to inject shell.

### Inference traffic
- Standard OpenAI-compatible chat completions surface, served by the gateway. Tenant prompts go to the model; nothing about the host or other tenants is reachable.
- Rate limiting (per the deployment's queue config) protects co-residents from one tenant's burst.

## Cross-tenant isolation

[multi-tenancy.md](multi-tenancy.md) details. Summary:

- Postgres RLS blocks cross-tenant reads at the DB layer, even with bugged handlers.
- `onrup-storage::Client::tenant(id)` is the only way to construct a storage client for tenant data; no `Client::any()`.
- Pods host multiple tenants' adapters but the gateway enforces routing by deployment slug; no API ever returns cross-tenant adapter content.

A bug that adds the wrong handler is bounded by RLS to "denial of access," not "cross-tenant leak."

## Audit

Every privileged action is in `audit_log`:
- Tenant-initiated state changes (Run create/cancel, Deployment create/retire, key create/revoke, top-up).
- Admin-initiated actions (impersonate, suspend, credit adjustment, blacklist edit, pricing edit).
- Cleanup actions (orphan destroyed, void issued).

Audit rows mirror to `s3://onrup/admin/audit/<yyyy>/<mm>/<dd>.parquet` for long-term retention. Postgres holds the recent ~90 days for fast queries.

Admin impersonation appends an entry that includes both the admin and the target tenant; no silent "act as user X" possible.

## Logging hygiene

- Tracing strips known secret paths (configured at startup).
- Request logs do not include `Authorization` headers, tenant secrets, or webhook payloads.
- Structured log fields are explicitly listed; we don't dump entire request bodies.

## Reporting issues

`security@onrup.com` (placeholder) — replace with real address before launch. PGP key published. SLA: acknowledge within 48 h.

We do not publicly expose security audit logs or treat security findings as ordinary issues. PRs that fix security issues land in private branches first.

## What we deliberately defer

- **SOC2 / ISO 27001** — nice-to-have once we have enterprise customers (v0.4-ish). Not gating MVP.
- **Bug bounty program** — defer until the surface is stable.
- **Per-tenant KMS keys** — v0.4 if customers require it.
- **Network egress filtering on rental hosts** — assume the host is hostile; egress filter on a hostile host is theatre.

## What to build first

1. RLS scaffolding from day one.
2. Tracing config that strips secrets — verify in tests.
3. Audit log writes on every state transition; verify in integration tests.
4. The "no inbound listener on agent" property — assert it in the agent's binary tests.
5. Scoped S3 credentials issuance for the agent — even if MVP uses approximations, the seam should be there for v0.3 to fill in.
