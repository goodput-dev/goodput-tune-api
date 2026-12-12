-- Magic-link codes. One-time, hashed.
--
-- The plaintext code is generated at /v1/auth/magic-link and emailed; only
-- its blake3 hash is stored. The user POSTs the plaintext to /v1/auth/exchange
-- which hashes-and-looks-up.
--
-- Used codes stay in the table (with `used_at` set) for audit before being
-- swept by the daily reconcile job.

CREATE TABLE magic_link_codes (
    code_hash   text PRIMARY KEY,
    email       citext NOT NULL,
    expires_at  timestamptz NOT NULL,
    used_at     timestamptz,
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX magic_link_codes_email_idx ON magic_link_codes(email);
CREATE INDEX magic_link_codes_expires_idx ON magic_link_codes(expires_at);
