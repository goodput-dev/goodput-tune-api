-- Marketplace catalog. Seeded from templates/seed/marketplaces.yml.
-- See docs/marketplaces.md.
--
-- Lives FIRST because instances and host_blacklist FK to it.

CREATE TABLE marketplaces (
    id                       text PRIMARY KEY,
    display                  text NOT NULL,
    status                   text NOT NULL,                  -- live | planned | retired
    integration_target       text NOT NULL,
    poll_interval_seconds    integer NOT NULL DEFAULT 60,
    pricing_tier_bias        text NOT NULL,
    reliability_bias         text NOT NULL,
    destroy_api              text NOT NULL,
    notes                    text,
    typical_supply_floor     jsonb NOT NULL DEFAULT '{}'::jsonb,
    updated_at               timestamptz NOT NULL DEFAULT now()
);
