-- Datasets, dataset_formats, runs. See docs/data-model.md §1.

CREATE TABLE datasets (
    id                      uuid PRIMARY KEY,
    tenant_id               uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    name                    text NOT NULL,
    state                   text NOT NULL,                            -- Dataset FSM state
    source_format           text NOT NULL,
    s3_raw_prefix           text NOT NULL,
    validation_report_key   text,
    created_at              timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX datasets_tenant_id_idx ON datasets(tenant_id);

CREATE TABLE dataset_formats (
    id              uuid PRIMARY KEY,
    dataset_id      uuid NOT NULL REFERENCES datasets(id) ON DELETE CASCADE,
    target_format   text NOT NULL,                                    -- 'sft-chatml', 'dpo-pairs', ...
    state           text NOT NULL,
    s3_prefix       text NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    UNIQUE (dataset_id, target_format)
);

CREATE INDEX dataset_formats_dataset_id_idx ON dataset_formats(dataset_id);

CREATE TABLE runs (
    id                              uuid PRIMARY KEY,
    tenant_id                       uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    objective                       text NOT NULL CHECK (objective IN ('sft','dpo','grpo')),
    state                           text NOT NULL,                    -- Run FSM state
    model_id                        text NOT NULL REFERENCES models(id),
    template_id                     text NOT NULL,
    template_version                integer NOT NULL,
    dataset_format_id               uuid REFERENCES dataset_formats(id),
    hyperparameter_overrides        jsonb NOT NULL DEFAULT '{}'::jsonb,
    s3_run_prefix                   text NOT NULL,
    instance_id                     uuid,                             -- references instances; FK added in later migration
    credit_reservation_id           uuid,                             -- references credit_transactions; FK added in later migration
    created_at                      timestamptz NOT NULL DEFAULT now(),
    started_at                      timestamptz,
    ended_at                        timestamptz,
    failure_reason                  text,
    FOREIGN KEY (template_id, template_version) REFERENCES training_templates(id, version)
);

CREATE INDEX runs_tenant_id_idx ON runs(tenant_id);
CREATE INDEX runs_state_idx ON runs(state);
CREATE INDEX runs_created_at_idx ON runs(created_at DESC);
