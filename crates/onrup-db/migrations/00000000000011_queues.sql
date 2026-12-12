-- Postgres-backed work queues. SELECT ... FOR UPDATE SKIP LOCKED.
-- One table per queue keeps observability and migrations simpler than a
-- generic single table.

CREATE TABLE q_validate_dataset (
    id           uuid PRIMARY KEY,
    payload      jsonb NOT NULL,
    not_before   timestamptz NOT NULL DEFAULT now(),
    attempts     integer NOT NULL DEFAULT 0,
    last_error   text,
    claimed_by   text,
    claimed_at   timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX q_validate_dataset_ready_idx ON q_validate_dataset(not_before) WHERE claimed_by IS NULL;

CREATE TABLE q_format_adapt (
    id           uuid PRIMARY KEY,
    payload      jsonb NOT NULL,
    not_before   timestamptz NOT NULL DEFAULT now(),
    attempts     integer NOT NULL DEFAULT 0,
    last_error   text,
    claimed_by   text,
    claimed_at   timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX q_format_adapt_ready_idx ON q_format_adapt(not_before) WHERE claimed_by IS NULL;

CREATE TABLE q_match_run (
    id           uuid PRIMARY KEY,
    payload      jsonb NOT NULL,
    not_before   timestamptz NOT NULL DEFAULT now(),
    attempts     integer NOT NULL DEFAULT 0,
    last_error   text,
    claimed_by   text,
    claimed_at   timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX q_match_run_ready_idx ON q_match_run(not_before) WHERE claimed_by IS NULL;

CREATE TABLE q_provision_instance (
    id           uuid PRIMARY KEY,
    payload      jsonb NOT NULL,
    not_before   timestamptz NOT NULL DEFAULT now(),
    attempts     integer NOT NULL DEFAULT 0,
    last_error   text,
    claimed_by   text,
    claimed_at   timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX q_provision_instance_ready_idx ON q_provision_instance(not_before) WHERE claimed_by IS NULL;

CREATE TABLE q_warm_pod (
    id           uuid PRIMARY KEY,
    payload      jsonb NOT NULL,
    not_before   timestamptz NOT NULL DEFAULT now(),
    attempts     integer NOT NULL DEFAULT 0,
    last_error   text,
    claimed_by   text,
    claimed_at   timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX q_warm_pod_ready_idx ON q_warm_pod(not_before) WHERE claimed_by IS NULL;

CREATE TABLE q_recompact (
    id           uuid PRIMARY KEY,
    payload      jsonb NOT NULL,
    not_before   timestamptz NOT NULL DEFAULT now(),
    attempts     integer NOT NULL DEFAULT 0,
    last_error   text,
    claimed_by   text,
    claimed_at   timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX q_recompact_ready_idx ON q_recompact(not_before) WHERE claimed_by IS NULL;

CREATE TABLE q_reconcile (
    id           uuid PRIMARY KEY,
    payload      jsonb NOT NULL,
    not_before   timestamptz NOT NULL DEFAULT now(),
    attempts     integer NOT NULL DEFAULT 0,
    last_error   text,
    claimed_by   text,
    claimed_at   timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX q_reconcile_ready_idx ON q_reconcile(not_before) WHERE claimed_by IS NULL;

CREATE TABLE q_hf_publish (
    id           uuid PRIMARY KEY,
    payload      jsonb NOT NULL,
    not_before   timestamptz NOT NULL DEFAULT now(),
    attempts     integer NOT NULL DEFAULT 0,
    last_error   text,
    claimed_by   text,
    claimed_at   timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX q_hf_publish_ready_idx ON q_hf_publish(not_before) WHERE claimed_by IS NULL;
