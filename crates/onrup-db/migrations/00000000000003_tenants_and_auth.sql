-- Tenants + auth tables.
-- See docs/data-model.md, docs/multi-tenancy.md, docs/auth.md.

CREATE TABLE tenants (
    id                    uuid PRIMARY KEY,
    email                 citext UNIQUE NOT NULL,
    display_name          text NOT NULL DEFAULT '',
    role                  text NOT NULL CHECK (role IN ('tenant','admin')),
    created_at            timestamptz NOT NULL DEFAULT now(),
    stripe_customer_id    text,
    credit_balance_cents  bigint NOT NULL DEFAULT 0
);

CREATE INDEX tenants_role_idx ON tenants(role);

CREATE TABLE api_keys (
    id          uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    label       text NOT NULL,
    jwt_kid     text UNIQUE NOT NULL,
    scopes      text[] NOT NULL DEFAULT '{}',
    created_at  timestamptz NOT NULL DEFAULT now(),
    revoked_at  timestamptz
);

CREATE INDEX api_keys_tenant_id_idx ON api_keys(tenant_id);

-- Refresh tokens. Hashes only — never plaintext. Single-use rotation.
CREATE TABLE refresh_tokens (
    id          uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    token_hash  text UNIQUE NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    expires_at  timestamptz NOT NULL,
    revoked_at  timestamptz,
    used_at     timestamptz
);

-- Per-tenant secret store (HF tokens, judge keys, etc.). Encrypted at app layer;
-- column type is bytea for the ciphertext + iv.
CREATE TABLE tenant_secrets (
    tenant_id   uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    name        text NOT NULL,                                -- 'hf_token', 'judge_api_key', ...
    ciphertext  bytea NOT NULL,
    iv          bytea NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, name)
);
