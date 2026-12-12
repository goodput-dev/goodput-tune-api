-- Grants for the non-owner API role.
--
-- Row-level security does not apply to a table's owner. If the API connects as
-- the schema owner, every policy in migration 12 is inert while still looking
-- like a control in review. Production therefore runs the API as `onrup_api`,
-- a role that owns nothing and holds DML rights only.
--
-- The role itself is created out of band (it needs a password, which does not
-- belong in a migration) — see `deploy/sql/roles.sql`. This migration only
-- grants, and is a no-op where the role does not exist, so local-dev and CI
-- keep working unchanged.
--
-- `onrup api` verifies this at startup via pg_roles/pg_class and refuses to
-- serve production traffic as a role that bypasses RLS.

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'onrup_api') THEN
        RAISE NOTICE 'role onrup_api does not exist; skipping grants (expected in local-dev)';
        RETURN;
    END IF;

    EXECUTE 'GRANT USAGE ON SCHEMA public TO onrup_api';
    EXECUTE 'GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO onrup_api';
    EXECUTE 'GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO onrup_api';

    -- Tables created by later migrations must be reachable too, without
    -- needing a fresh GRANT migration each time.
    EXECUTE 'ALTER DEFAULT PRIVILEGES IN SCHEMA public
             GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO onrup_api';
    EXECUTE 'ALTER DEFAULT PRIVILEGES IN SCHEMA public
             GRANT USAGE, SELECT ON SEQUENCES TO onrup_api';

    -- The API must never alter schema; that is the migration Job's job.
    EXECUTE 'REVOKE CREATE ON SCHEMA public FROM onrup_api';

    -- `_sqlx_migrations` is how /readyz decides whether the schema matches the
    -- running binary. Read-only: the API must not be able to forge progress.
    EXECUTE 'GRANT SELECT ON _sqlx_migrations TO onrup_api';
    EXECUTE 'REVOKE INSERT, UPDATE, DELETE ON _sqlx_migrations FROM onrup_api';
END $$;
