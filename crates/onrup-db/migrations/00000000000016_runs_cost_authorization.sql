-- Link runs to the cost authorization that funded them.
--
-- `runs.credit_reservation_id` points at `credit_transactions`, the prototype
-- credit ledger. Commerce now runs through `cost_authorizations` (migration 14)
-- because that is what enforces the Stripe-backed spend limit before compute is
-- leased. The old column stays for the existing worker code; new work uses this
-- one, and the two are reconciled rather than silently merged.
ALTER TABLE runs ADD COLUMN cost_authorization_id uuid REFERENCES cost_authorizations(id);

CREATE INDEX runs_cost_authorization_idx
    ON runs(cost_authorization_id) WHERE cost_authorization_id IS NOT NULL;

-- Migration 5 already indexes runs(state) in full. This partial index covers
-- the hot lookup instead: sweeping runs that are still in flight, which is a
-- small slice of the table once history accumulates.
CREATE INDEX runs_active_state_idx
    ON runs(state) WHERE state NOT IN ('Succeeded','Failed','Cancelled');
