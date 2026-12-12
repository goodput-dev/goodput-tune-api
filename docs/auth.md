# Auth

Magic-link login for users. Long-lived JWTs as API keys for programmatic access. **One JWT verification path** covers both — the API doesn't care which kind of token a request is using, only whether it's valid and what scopes it carries.

## Trust roots

- **Master signing key** for JWTs. Asymmetric (Ed25519 private key) so only the API process needs the secret half; verification can be distributed cheaply if we ever split the API into multiple processes.
- **Email transport** for magic-link delivery. Local: `lettre` writes to console. Prod: SES or Postmark.
- **Postgres** is the authoritative store of users, sessions, refresh tokens, and API key records.
- **Local dev** seeds a default admin (`admin@local`) so the magic-link round-trip is skippable while developing.

## Two surfaces, one verifier

```
                      ┌─────────────────────────┐
   web UI  ──────────▶│  POST /v1/auth/         │
                      │       magic-link        │
                      └────────────┬────────────┘
                                   │ email link
                                   ▼
                      ┌─────────────────────────┐
                      │  POST /v1/auth/exchange │
                      │  (returns JWT + cookie) │
                      └─────────────────────────┘

   CI / scripts  ─────▶  POST /v1/keys (with active session)
                         response: long-lived JWT  ◄── store as ONRUP_API_KEY
                                   │
                                   ▼
   any request   ─────▶  Authorization: Bearer <jwt>  ──┐
                                                       │
                      ┌─────────────────────────┐      │
                      │  Verifier:              │ ◄────┘
                      │   verify_signature(jwt)│
                      │   read claims         │
                      │   set tenant_id+role on│
                      │     this Postgres conn │
                      └─────────────────────────┘
```

The two are different in **issuance**, identical in **verification**.

## Magic-link login

1. **`POST /v1/auth/magic-link`** with `{ "email": "..." }`. Always returns 204 (no enumeration of registered emails). If the email matches a tenant, send an email with a single-use code valid for 10 minutes.
2. **`POST /v1/auth/exchange`** with `{ "email": "...", "code": "..." }`. Validates, then returns:
   - `access_token` (JWT, 15 minute lifetime, returned in body — UI keeps it in memory).
   - A `refresh_token` set as `HttpOnly; Secure; SameSite=Strict` cookie, server-side stored in `refresh_tokens` (hash-only, never plaintext).
3. **`POST /v1/auth/refresh`** rotates the refresh token (single-use), returns a new access token. If a previously-used refresh token is replayed, **all sessions for that user are revoked** — refresh-token reuse is a strong compromise indicator.
4. **`POST /v1/auth/logout`** revokes the refresh token row.

Email content for the magic link:
```
Subject: Sign in to onrup

Click to log in: https://app.onrup.com/auth/exchange?email=...&code=...

If you didn't request this, ignore this email.
The link expires in 10 minutes.
```

We do not include sender's IP, machine info, or anything that helps a phisher. Plain.

## API keys (long-lived JWTs)

Any authenticated tenant can create an API key:

```
POST /v1/keys
Body: { "label": "ci-deploy", "scopes": ["runs:write", "datasets:read"] }
Response (one time only):
{
  "id": "ak_...",
  "label": "ci-deploy",
  "key": "eyJhbGciOi...",   // the JWT itself; never returned again
  "scopes": [...],
  "created_at": "..."
}
```

Internally the JWT carries:

```
{
  "iss": "onrup",
  "sub": "<tenant_id>",
  "aud": "api",
  "kid": "<api_key_row.id>",   // for revocation
  "scopes": ["runs:write","datasets:read"],
  "iat": <now>,
  "exp": <now + 5y>            // very long; revoke is the lifecycle, not expiry
}
```

The `kid` claim points at `api_keys.id`. Verification checks the row exists and `revoked_at IS NULL`. Revoking an API key is a UPDATE on one row; verification picks it up immediately.

API keys are the **only** way to authenticate non-browser requests. There is no `--username/--password` flag anywhere.

## Scopes

Coarse-grained at MVP. Each scope is `<resource>:<verb>`.

| Scope | Allows |
|-------|--------|
| `runs:read` | List, get, log/metric streams |
| `runs:write` | Create, submit, cancel |
| `datasets:read` | List, get, report |
| `datasets:write` | Create, delete |
| `deployments:read` | List, get |
| `deployments:write` | Create, retire |
| `billing:read` | Balance, transactions |
| `billing:write` | Topup |
| `keys:read` | — |
| `keys:write` | Create, revoke |
| `*` | All of the above |

The tenant-shell session (issued via magic-link) carries `*`. The admin-shell session carries `*` plus `admin:*`. Admin scopes are not assignable to API keys at MVP — `admin` access is browser-session-only, partly by design (auditability).

## Sessions vs keys at the verifier

The verifier doesn't distinguish. Both are JWTs with `sub = tenant_id`. The only differences:

- **Lifetime**: sessions short, keys long.
- **Revocation**: sessions via refresh-token rotation (stops new access tokens being issued); keys via `api_keys.revoked_at`. The verifier looks up `kid` for keys, doesn't for sessions (sessions have no `kid`).
- **Refresh**: sessions have a refresh-token flow; keys do not.

A request comes in → parse `Authorization: Bearer <jwt>` → verify signature → read claims → if `kid` is present, check `api_keys.revoked_at IS NULL`. Done.

## Local-dev default admin

On `onrup all-in-one` boot, if `tenants` is empty:

1. Insert `tenants(email='admin@local', role='admin', display_name='Local Admin')`.
2. Print to console:
   ```
   Default admin created: admin@local
   To log in:
     onrup-cli auth use-key --key <prints a freshly-generated API key>
   Or visit http://localhost:8080/dev/login (DEV ONLY)
   ```
3. The `/dev/login` endpoint exists only when `ONRUP_ENV=local`. It accepts the email and returns a session JWT directly without sending a magic link. **Refuses to start in any other environment**, enforced at startup, not at request time.

This makes local dev frictionless without weakening prod auth — the dev-login path simply does not exist outside local.

## First-time prod boot

Operator-driven, one-shot. A `onrup api init` subcommand:

```
$ onrup api init
Email of the first admin user: ops@your-company.com
Sending magic link...
Sent. Check that inbox; the link is valid for 10 minutes.
```

The very first `magic-link` flow inserts the admin tenant (email match → role `admin` if `tenants` was empty pre-call). Subsequent admin promotions go through the admin shell.

## What we deliberately defer

- **OAuth / SSO** (Google, GitHub, SAML). Magic-link is enough for v0.1; OAuth is a v0.4 if customers require it.
- **MFA / TOTP / WebAuthn**. v0.4. Magic-link's "email + per-attempt one-time code" is already two-factor in spirit (something you have access to + a fresh code).
- **Per-key IP allowlists**. Defer until requested.
- **Audit-log search by JWT `kid`**. The audit_log writes the actor; cross-referencing to specific keys is admin-shell work, not auth-layer.

## Third-party tokens (Hugging Face)

Separate from onrup-issued auth: tenants store a Hugging Face token in Settings to enable base-model pulls and (optionally) publishing. **The token must carry `write` scope to enable [publishing](publishing.md)**; pull-only is sufficient if the tenant doesn't intend to publish. The UI surfaces the requirement explicitly when they enable publishing for the first time.

Tokens are encrypted at rest in `tenant_secrets` ([data-model.md](data-model.md), [security.md](security.md)) and decrypted server-side only when needed. v0.2 splits the field into two slots (read-only vs write-scoped) so a compromised in-instance agent can't push to HF on the tenant's behalf — see the v0.2 line in [security.md](security.md).

## What to build first

1. JWT signing + verification (`onrup-core::auth`). Ed25519, single key file.
2. `magic-link` + `exchange` + `refresh` endpoints + the `refresh_tokens` table.
3. Per-Postgres-connection `app.tenant_id` / `app.role` setting from claims.
4. `onrup api init` for first-boot admin.
5. The `/dev/login` endpoint, gated to `ONRUP_ENV=local`.
6. `POST /v1/keys` and revocation.

The whole thing should be ~500 lines of Rust + 4 SQL tables. Don't over-engineer; the surface area is small and the failure modes are well-known.


## Console token storage

`/v1/auth/exchange` returns `access_token` and `refresh_token` in the response
body, so the browser holds them and sends `Authorization: Bearer`. The console
stores them in `localStorage`, which any script achieving XSS on that origin can
read.

That is a real weakness, accepted for now because the console is a static
multi-page build: an in-memory-only token would be destroyed by every
navigation. What limits the blast radius today:

- access tokens live 15 minutes;
- refresh tokens are single-use with server-side reuse detection — a stolen
  refresh token used after the legitimate client revokes every token for the
  tenant;
- the console serves a restrictive header set and never interpolates
  user-supplied strings as markup.

The fix is httpOnly, `SameSite=Strict` cookies issued by `/v1/auth/exchange`,
which removes script access entirely. It requires an API change (set-cookie on
exchange/refresh, CSRF protection on state-changing routes) and is not done.
