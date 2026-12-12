-- Stripe commerce projections, meter-event outbox, and spend authorization.
-- See docs/billing.md and docs/architecture.md §"Stripe and metering".
--
-- Stripe owns the commercial ledger. Everything here is either (a) a
-- projection of Stripe state we need synchronously in the request path, or
-- (b) an outbox guaranteeing at-least-once idempotent delivery *to* Stripe.
-- Nothing here is the source of truth for money.

-- ---------------------------------------------------------------------------
-- Stripe customer <-> tenant mapping.
-- ---------------------------------------------------------------------------
CREATE TABLE stripe_customers (
    tenant_id           uuid PRIMARY KEY REFERENCES tenants(id) ON DELETE CASCADE,
    stripe_customer_id  text NOT NULL UNIQUE,
    created_at          timestamptz NOT NULL DEFAULT now(),
    updated_at          timestamptz NOT NULL DEFAULT now()
);

-- ---------------------------------------------------------------------------
-- Plan catalogue. Price IDs are configuration, not user input: the API never
-- trusts a price or customer id supplied by the console.
-- ---------------------------------------------------------------------------
CREATE TABLE billing_plans (
    id                      text PRIMARY KEY,
    display_name            text NOT NULL,
    stripe_price_id         text UNIQUE,
    -- Hard ceiling on uninvoiced spend for tenants on this plan, in cents.
    default_spend_limit_cents bigint NOT NULL,
    -- Whether this plan may lease GPU compute at all.
    allows_compute          boolean NOT NULL DEFAULT true,
    active                  boolean NOT NULL DEFAULT true,
    created_at              timestamptz NOT NULL DEFAULT now()
);

-- The free plan exists so an entitlement lookup always resolves, including
-- before any Stripe configuration is in place. It cannot lease compute.
INSERT INTO billing_plans (id, display_name, stripe_price_id, default_spend_limit_cents, allows_compute)
VALUES ('free', 'Free', NULL, 0, false);

-- ---------------------------------------------------------------------------
-- Subscription projection, rebuilt from webhooks.
-- ---------------------------------------------------------------------------
CREATE TABLE stripe_subscriptions (
    stripe_subscription_id  text PRIMARY KEY,
    tenant_id               uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    plan_id                 text REFERENCES billing_plans(id),
    status                  text NOT NULL,
    current_period_end      timestamptz,
    cancel_at_period_end    boolean NOT NULL DEFAULT false,
    updated_at              timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX stripe_subscriptions_tenant_idx ON stripe_subscriptions(tenant_id);

-- Per-tenant override of the plan default. NULL means "use the plan default".
ALTER TABLE tenants ADD COLUMN spend_limit_cents_override bigint;

-- ---------------------------------------------------------------------------
-- Webhook event dedup. Stripe delivers at-least-once and retries for days;
-- a replayed `invoice.paid` must not double-apply.
-- ---------------------------------------------------------------------------
CREATE TABLE stripe_events (
    stripe_event_id text PRIMARY KEY,
    event_type      text NOT NULL,
    payload         jsonb NOT NULL,
    received_at     timestamptz NOT NULL DEFAULT now(),
    processed_at    timestamptz,
    process_error   text
);
CREATE INDEX stripe_events_unprocessed_idx
    ON stripe_events(received_at) WHERE processed_at IS NULL;

-- ---------------------------------------------------------------------------
-- Meter-event outbox. Raw usage is durable in object storage first; this table
-- only tracks delivery of the corresponding Stripe meter event.
--
-- `event_id` is the globally unique usage event id from object storage and is
-- sent to Stripe as the idempotency key, so a redelivery after an ambiguous
-- failure cannot bill twice.
-- ---------------------------------------------------------------------------
CREATE TABLE meter_event_outbox (
    event_id            text PRIMARY KEY,
    tenant_id           uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    stripe_event_name   text NOT NULL,
    quantity            bigint NOT NULL CHECK (quantity >= 0),
    -- Denormalised so the delivery worker never has to resolve it late.
    stripe_customer_id  text NOT NULL,
    occurred_at         timestamptz NOT NULL,
    usage_object_key    text NOT NULL,
    delivery_state      text NOT NULL DEFAULT 'Pending'
                        CHECK (delivery_state IN ('Pending','Delivered','Failed')),
    attempts            int NOT NULL DEFAULT 0,
    last_error          text,
    next_attempt_at     timestamptz NOT NULL DEFAULT now(),
    delivered_at        timestamptz,
    created_at          timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX meter_event_outbox_pending_idx
    ON meter_event_outbox(next_attempt_at)
    WHERE delivery_state = 'Pending';
CREATE INDEX meter_event_outbox_tenant_idx ON meter_event_outbox(tenant_id);

-- ---------------------------------------------------------------------------
-- Cost authorizations. A reservation taken *before* compute is leased, so a
-- runaway job cannot outrun the spend limit. Released or settled afterwards.
-- ---------------------------------------------------------------------------
CREATE TABLE cost_authorizations (
    id                  uuid PRIMARY KEY,
    tenant_id           uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    -- What the spend was authorized for, e.g. 'training', 'evaluation'.
    purpose             text NOT NULL,
    -- Free-form reference to the workload in object storage (intent job id).
    workload_ref        text,
    authorized_cents    bigint NOT NULL CHECK (authorized_cents >= 0),
    settled_cents       bigint,
    state               text NOT NULL DEFAULT 'Reserved'
                        CHECK (state IN ('Reserved','Settled','Released','Expired')),
    idempotency_key     text,
    expires_at          timestamptz NOT NULL,
    created_at          timestamptz NOT NULL DEFAULT now(),
    settled_at          timestamptz,
    released_at         timestamptz
);
CREATE INDEX cost_authorizations_tenant_open_idx
    ON cost_authorizations(tenant_id) WHERE state = 'Reserved';
-- Retrying a create with the same key must return the original reservation
-- rather than stacking a second hold on the same work.
CREATE UNIQUE INDEX cost_authorizations_idempotency_idx
    ON cost_authorizations(tenant_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

-- ---------------------------------------------------------------------------
-- Invoice projection, for reconciliation against raw usage.
-- ---------------------------------------------------------------------------
CREATE TABLE stripe_invoices (
    stripe_invoice_id   text PRIMARY KEY,
    tenant_id           uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    status              text NOT NULL,
    amount_due_cents    bigint NOT NULL DEFAULT 0,
    amount_paid_cents   bigint NOT NULL DEFAULT 0,
    period_start        timestamptz,
    period_end          timestamptz,
    updated_at          timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX stripe_invoices_tenant_idx ON stripe_invoices(tenant_id);

-- ---------------------------------------------------------------------------
-- RLS. These are tenant-scoped commerce tables and belong under the same
-- isolation as the rest of the tenant surface.
--
-- `stripe_events` is deliberately excluded: it holds raw provider payloads
-- keyed by Stripe's event id with no tenant column, is written by the webhook
-- path before any tenant is resolved, and is never read by tenant traffic.
-- ---------------------------------------------------------------------------
DO $$
DECLARE
    tbl text;
    tenant_tables text[] := ARRAY[
        'stripe_customers',
        'stripe_subscriptions',
        'meter_event_outbox',
        'cost_authorizations',
        'stripe_invoices'
    ];
BEGIN
    FOREACH tbl IN ARRAY tenant_tables LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', tbl);
        EXECUTE format(
            'CREATE POLICY %I_admin_all ON %I FOR ALL USING (app_role_is_admin())',
            tbl, tbl
        );
        EXECUTE format(
            'CREATE POLICY %I_tenant_isolation ON %I FOR ALL USING (tenant_id = app_tenant_id())',
            tbl, tbl
        );
    END LOOP;
END $$;
