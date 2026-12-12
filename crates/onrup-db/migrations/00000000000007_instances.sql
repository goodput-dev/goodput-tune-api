-- Instances. Marketplace-keyed. See docs/data-model.md §1, docs/marketplaces.md.

CREATE TABLE instances (
    id                          uuid PRIMARY KEY,
    state                       text NOT NULL,                                   -- Instance FSM state
    marketplace_id              text NOT NULL REFERENCES marketplaces(id),
    marketplace_instance_id     text,                                            -- nullable until provisioned
    marketplace_host_id         text,                                            -- for blacklisting
    gpu_class                   text NOT NULL REFERENCES gpu_classes(id),
    dph_cents                   integer NOT NULL,                                -- what we pay this marketplace
    max_lifetime_seconds        integer NOT NULL,
    parent_kind                 text NOT NULL CHECK (parent_kind IN ('run','pod')),
    parent_id                   uuid NOT NULL,
    created_at                  timestamptz NOT NULL DEFAULT now(),
    last_heartbeat_at           timestamptz,
    destroyed_at                timestamptz,
    UNIQUE (marketplace_id, marketplace_instance_id)
);

CREATE INDEX instances_state_idx ON instances(state);
CREATE INDEX instances_parent_idx ON instances(parent_kind, parent_id);
CREATE INDEX instances_heartbeat_idx ON instances(last_heartbeat_at)
    WHERE state IN ('Bid','Live','Draining');

-- Now we can wire the back-references that were declared without FKs earlier.
ALTER TABLE runs ADD CONSTRAINT runs_instance_id_fkey
    FOREIGN KEY (instance_id) REFERENCES instances(id) ON DELETE SET NULL;
ALTER TABLE pods ADD CONSTRAINT pods_instance_id_fkey
    FOREIGN KEY (instance_id) REFERENCES instances(id) ON DELETE SET NULL;
