-- Audit log + per-marketplace host blacklist. See docs/data-model.md, docs/security.md.

CREATE TABLE audit_log (
    id          uuid PRIMARY KEY,
    tenant_id   uuid REFERENCES tenants(id) ON DELETE SET NULL,
    actor       text NOT NULL,
    action      text NOT NULL,
    target_kind text NOT NULL,
    target_id   text NOT NULL,
    detail      jsonb NOT NULL DEFAULT '{}'::jsonb,
    at          timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX audit_log_tenant_id_idx ON audit_log(tenant_id, at DESC);
CREATE INDEX audit_log_action_idx ON audit_log(action);
CREATE INDEX audit_log_at_idx ON audit_log(at DESC);

CREATE TABLE host_blacklist (
    marketplace_id  text NOT NULL REFERENCES marketplaces(id) ON DELETE CASCADE,
    host_id         text NOT NULL,
    reason          text NOT NULL,
    added_at        timestamptz NOT NULL DEFAULT now(),
    expires_at      timestamptz,
    PRIMARY KEY (marketplace_id, host_id)
);

CREATE INDEX host_blacklist_expires_idx ON host_blacklist(expires_at);
