-- Publications (HF Hub). See docs/data-model.md §1, docs/publishing.md.

CREATE TABLE publications (
    id                       uuid PRIMARY KEY,
    tenant_id                uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    source_run_id            uuid NOT NULL REFERENCES runs(id) ON DELETE RESTRICT,
    state                    text NOT NULL,                                  -- Publication FSM state
    target_kind              text NOT NULL DEFAULT 'huggingface',
    hf_namespace             text NOT NULL,
    hf_repo_name             text NOT NULL,
    hf_visibility            text NOT NULL CHECK (hf_visibility IN ('public','private')),
    hf_license               text NOT NULL,
    model_card_s3_key        text NOT NULL,
    include_checkpoints      boolean NOT NULL DEFAULT false,
    include_metrics          boolean NOT NULL DEFAULT false,
    hf_repo_url              text,
    started_at               timestamptz,
    ended_at                 timestamptz,
    failure_code             text,
    failure_detail           text,
    created_at               timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX publications_tenant_id_idx ON publications(tenant_id);
CREATE INDEX publications_source_run_id_idx ON publications(source_run_id);
CREATE INDEX publications_state_idx ON publications(state);
