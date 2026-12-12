-- The seven declarative seed tables. See docs/data-model.md §2.

CREATE TABLE gpu_classes (
    id                       text PRIMARY KEY,
    display                  text NOT NULL,
    vram_gb                  integer NOT NULL,
    pcie_bw_gbps_floor       real,
    dlperf_floor             real,
    typical_dph_cents        integer NOT NULL,
    suggested_batch_sizes    jsonb NOT NULL DEFAULT '{}'::jsonb,
    use_cases                jsonb NOT NULL DEFAULT '[]'::jsonb,
    updated_at               timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE models (
    id                          text PRIMARY KEY,
    family                      text NOT NULL,
    hf_id                       text NOT NULL,
    params_b                    real NOT NULL,
    active_params_b             real,
    architecture                text NOT NULL CHECK (architecture IN ('dense','moe','hybrid')),
    min_vram_gb                 integer NOT NULL,
    min_vram_qlora_gb           integer NOT NULL,
    min_vram_serve_gb           integer NOT NULL,
    supported_objectives        text[] NOT NULL DEFAULT '{}',
    supported_runtimes          text[] NOT NULL DEFAULT '{}',
    recommended_gpu_classes     text[] NOT NULL DEFAULT '{}',
    tier                        text NOT NULL,
    license                     text NOT NULL,
    notes                       text,
    updated_at                  timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX models_family_idx ON models(family);
CREATE INDEX models_tier_idx ON models(tier);

CREATE TABLE training_templates (
    id                              text NOT NULL,
    version                         integer NOT NULL,
    label                           text NOT NULL,
    description                     text NOT NULL,
    status                          text NOT NULL CHECK (status IN ('stable','experimental','deprecated')),
    applies_to_models               text[] NOT NULL,
    objective                       text NOT NULL CHECK (objective IN ('sft','dpo','grpo')),
    runtime                         text NOT NULL,
    selection_rationale             text NOT NULL,
    adapter                         text NOT NULL CHECK (adapter IN ('lora','qlora','full')),
    gpu_class                       text NOT NULL REFERENCES gpu_classes(id),
    expected_minutes_per_1k_rows    real NOT NULL,
    input_format                    text NOT NULL,
    onstart_variant                 text NOT NULL,
    hyperparameters                 jsonb NOT NULL,
    overridable                     text[] NOT NULL DEFAULT '{}',
    updated_at                      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (id, version)
);

CREATE INDEX training_templates_status_idx ON training_templates(status);

CREATE TABLE inference_templates (
    id                       text NOT NULL,
    version                  integer NOT NULL,
    label                    text NOT NULL,
    description              text NOT NULL,
    status                   text NOT NULL CHECK (status IN ('stable','experimental','deprecated')),
    applies_to_models        text[] NOT NULL,
    runtime                  text NOT NULL,
    selection_rationale      text NOT NULL DEFAULT '',
    gpu_class                text NOT NULL REFERENCES gpu_classes(id),
    engine_config            jsonb NOT NULL,
    max_loras_per_pod        integer NOT NULL,
    base_vram_budget_mb      integer NOT NULL,
    per_lora_vram_budget_mb  integer NOT NULL,
    updated_at               timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (id, version)
);

CREATE TABLE format_adapters (
    id              text PRIMARY KEY,
    from_format     text NOT NULL,
    to_format       text NOT NULL,
    python_module   text NOT NULL,
    description     text,
    updated_at      timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX format_adapters_to_format_idx ON format_adapters(to_format);

CREATE TABLE pricing (
    gpu_class                       text NOT NULL REFERENCES gpu_classes(id),
    region                          text NOT NULL DEFAULT '*',
    base_markup_cents_per_hour      integer NOT NULL,
    serving_markup_cents_per_hour   integer NOT NULL,
    updated_at                      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (gpu_class, region)
);

-- Singleton scoring config.
CREATE TABLE scoring_config (
    id                                  integer PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    training_floors                     jsonb NOT NULL,
    serving_floors                      jsonb NOT NULL,
    weights                             jsonb NOT NULL,
    recent_failure_window_hours         integer NOT NULL DEFAULT 24,
    hard_blacklist_after_failures       integer NOT NULL DEFAULT 3,
    top_k                               integer NOT NULL DEFAULT 5,
    matching_retry_budget               integer NOT NULL DEFAULT 5,
    provisioning_retry_budget           integer NOT NULL DEFAULT 3,
    updated_at                          timestamptz NOT NULL DEFAULT now()
);

-- Global multiplier + min-billable lives in a small kv-style config table.
CREATE TABLE system_config (
    key         text PRIMARY KEY,
    value       jsonb NOT NULL,
    updated_at  timestamptz NOT NULL DEFAULT now()
);
