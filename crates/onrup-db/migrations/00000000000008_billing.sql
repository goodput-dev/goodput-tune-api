-- Credit ledger + billing periods. See docs/data-model.md §1, docs/billing.md.

CREATE TABLE credit_transactions (
    id                          uuid PRIMARY KEY,
    tenant_id                   uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    state                       text NOT NULL CHECK (state IN ('Pending','Posted','Voided')),
    amount_cents                bigint NOT NULL,
    kind                        text NOT NULL CHECK (kind IN ('topup','run_reservation','pod_hour','void','adjustment')),
    run_id                      uuid REFERENCES runs(id),
    pod_id                      uuid REFERENCES pods(id),
    stripe_payment_intent_id    text,
    created_at                  timestamptz NOT NULL DEFAULT now(),
    posted_at                   timestamptz,
    voided_at                   timestamptz
);

CREATE INDEX credit_transactions_tenant_id_idx ON credit_transactions(tenant_id);
CREATE INDEX credit_transactions_state_idx ON credit_transactions(state);
CREATE INDEX credit_transactions_run_id_idx ON credit_transactions(run_id);

ALTER TABLE runs ADD CONSTRAINT runs_credit_reservation_fkey
    FOREIGN KEY (credit_reservation_id) REFERENCES credit_transactions(id) ON DELETE SET NULL;

CREATE TABLE billing_periods (
    date            date PRIMARY KEY,
    state           text NOT NULL CHECK (state IN ('Open','Reconciling','Closed')),
    s3_report_key   text,
    updated_at      timestamptz NOT NULL DEFAULT now()
);
