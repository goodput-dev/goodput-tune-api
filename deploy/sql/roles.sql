-- One-time database role provisioning. Run as the database superuser/admin
-- against a fresh production database, before the first migration Job.
--
-- Two roles, because a table's owner bypasses its own row-level security:
--
--   onrup_migrator — owns the schema, runs DDL. Used only by the migration Job.
--   onrup_api      — owns nothing, DML only, so migration 12's tenant-isolation
--                    policies actually constrain it.
--
-- Running the API as the owner would leave every RLS policy inert while still
-- appearing to be a control. `onrup api` checks this at startup and refuses to
-- serve production traffic as a role that can bypass RLS.
--
-- Replace the passwords below, or create the roles with an IAM/managed-identity
-- auth method if the provider supports one. Do not commit real passwords.

\set migrator_password 'REPLACE_ME'
\set api_password      'REPLACE_ME'

-- Schema owner. NOT a superuser and explicitly NOBYPASSRLS: it bypasses RLS by
-- virtue of ownership, which is scoped and auditable, rather than by a global
-- attribute that would also cover future tables it does not own.
CREATE ROLE onrup_migrator LOGIN PASSWORD :'migrator_password' NOBYPASSRLS NOSUPERUSER;

-- API role. Owns nothing, creates nothing.
CREATE ROLE onrup_api LOGIN PASSWORD :'api_password' NOBYPASSRLS NOSUPERUSER NOCREATEDB NOCREATEROLE;

-- The database itself should be owned by the migrator.
--   CREATE DATABASE onrup OWNER onrup_migrator;
-- (run separately; CREATE DATABASE cannot run inside a transaction block)

\connect onrup

ALTER SCHEMA public OWNER TO onrup_migrator;

-- Nobody gets schema-creation rights by default. `public` is world-creatable on
-- PostgreSQL < 15 and that is how an unprivileged role ends up owning a table.
REVOKE ALL ON SCHEMA public FROM PUBLIC;
GRANT ALL ON SCHEMA public TO onrup_migrator;
GRANT USAGE ON SCHEMA public TO onrup_api;

GRANT CONNECT ON DATABASE onrup TO onrup_api;

-- Table-level grants for onrup_api are applied by migration
-- 00000000000015_api_role_grants.sql, which also sets default privileges so
-- tables from later migrations are covered automatically.

-- Verify afterwards. `enforces_rls` in the API expects both to be false:
--
--   SELECT rolname, rolsuper, rolbypassrls FROM pg_roles
--    WHERE rolname IN ('onrup_api','onrup_migrator');
--
--   SELECT c.relname, pg_get_userbyid(c.relowner) AS owner
--     FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
--    WHERE n.nspname = 'public' AND c.relrowsecurity;
--
-- Every RLS-protected table must be owned by onrup_migrator, never onrup_api.
