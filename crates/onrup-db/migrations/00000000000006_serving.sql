-- Pods + deployments + pod_attachments. See docs/data-model.md §1.

CREATE TABLE pods (
    id                          uuid PRIMARY KEY,
    tenant_id                   uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    state                       text NOT NULL,                            -- ServingPod FSM state
    base_model_id               text NOT NULL REFERENCES models(id),
    inference_template_id       text NOT NULL,
    inference_template_version  integer NOT NULL,
    instance_id                 uuid,                                     -- FK added in instances migration
    max_loras                   integer NOT NULL,
    created_at                  timestamptz NOT NULL DEFAULT now(),
    retired_at                  timestamptz,
    FOREIGN KEY (inference_template_id, inference_template_version) REFERENCES inference_templates(id, version)
);

CREATE INDEX pods_tenant_id_idx ON pods(tenant_id);
CREATE INDEX pods_state_idx ON pods(state);

CREATE TABLE deployments (
    id                          uuid PRIMARY KEY,
    slug                        text NOT NULL,
    tenant_id                   uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    state                       text NOT NULL,                            -- ServingDeployment FSM state
    inference_template_id       text NOT NULL,
    inference_template_version  integer NOT NULL,
    source_run_id               uuid NOT NULL REFERENCES runs(id),
    weights_s3_prefix           text NOT NULL,
    min_replicas                integer NOT NULL DEFAULT 0,
    max_queue_depth             integer NOT NULL DEFAULT 100,
    max_wait_seconds            integer NOT NULL DEFAULT 30,
    cooldown_seconds            integer NOT NULL DEFAULT 600,
    pod_id                      uuid REFERENCES pods(id),
    created_at                  timestamptz NOT NULL DEFAULT now(),
    retired_at                  timestamptz,
    UNIQUE (tenant_id, slug),
    FOREIGN KEY (inference_template_id, inference_template_version) REFERENCES inference_templates(id, version)
);

CREATE INDEX deployments_tenant_id_idx ON deployments(tenant_id);
CREATE INDEX deployments_state_idx ON deployments(state);

-- Pod attachments. Constraint enforced at orchestrator-time: pods.tenant_id =
-- deployments.tenant_id. Schema enforces uniqueness only.
CREATE TABLE pod_attachments (
    pod_id          uuid NOT NULL REFERENCES pods(id) ON DELETE CASCADE,
    deployment_id   uuid NOT NULL UNIQUE REFERENCES deployments(id) ON DELETE CASCADE,
    attached_at     timestamptz NOT NULL DEFAULT now(),
    detached_at     timestamptz,
    PRIMARY KEY (pod_id, deployment_id)
);
