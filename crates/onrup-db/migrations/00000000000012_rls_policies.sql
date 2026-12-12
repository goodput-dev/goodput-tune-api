-- Row-Level Security policies. See docs/multi-tenancy.md.
--
-- Each tenant-scoped table gets two policies:
--   *_tenant_isolation — tenant_id = current_setting('app.tenant_id')
--   *_admin_all        — current_setting('app.role') = 'admin' bypasses isolation
--
-- The onrup api process calls onrup_db::rls::set_tenant_context() at the
-- start of each request to set the per-connection settings. Background
-- workers connect as a privileged role that bypasses RLS via grants.

-- Helper: stable boolean returning whether the current setting is admin.
CREATE OR REPLACE FUNCTION app_role_is_admin() RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT current_setting('app.role', true) = 'admin'
$$;

-- Helper: returns the current tenant_id setting as uuid (NULL if unset).
CREATE OR REPLACE FUNCTION app_tenant_id() RETURNS uuid
LANGUAGE plpgsql STABLE AS $$
DECLARE v text;
BEGIN
    v := current_setting('app.tenant_id', true);
    IF v IS NULL OR v = '' THEN RETURN NULL; END IF;
    RETURN v::uuid;
EXCEPTION WHEN OTHERS THEN
    RETURN NULL;
END
$$;

-- Tenant-scoped tables:
DO $$
DECLARE
    tbl text;
    tenant_tables text[] := ARRAY[
        'tenants',
        'api_keys',
        'refresh_tokens',
        'tenant_secrets',
        'datasets',
        'dataset_formats',
        'runs',
        'pods',
        'deployments',
        'credit_transactions',
        'publications'
    ];
BEGIN
    FOREACH tbl IN ARRAY tenant_tables LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', tbl);
        EXECUTE format(
            'CREATE POLICY %I_admin_all ON %I FOR ALL USING (app_role_is_admin())',
            tbl, tbl
        );
    END LOOP;
END $$;

-- Per-table tenant-scope policies. `tenants` is special — it's keyed by id, not tenant_id.
CREATE POLICY tenants_self_isolation ON tenants
    FOR ALL
    USING (id = app_tenant_id());

CREATE POLICY api_keys_tenant_isolation ON api_keys
    FOR ALL USING (tenant_id = app_tenant_id());

CREATE POLICY refresh_tokens_tenant_isolation ON refresh_tokens
    FOR ALL USING (tenant_id = app_tenant_id());

CREATE POLICY tenant_secrets_tenant_isolation ON tenant_secrets
    FOR ALL USING (tenant_id = app_tenant_id());

CREATE POLICY datasets_tenant_isolation ON datasets
    FOR ALL USING (tenant_id = app_tenant_id());

CREATE POLICY dataset_formats_tenant_isolation ON dataset_formats
    FOR ALL USING (
        EXISTS (SELECT 1 FROM datasets d WHERE d.id = dataset_id AND d.tenant_id = app_tenant_id())
    );

CREATE POLICY runs_tenant_isolation ON runs
    FOR ALL USING (tenant_id = app_tenant_id());

CREATE POLICY pods_tenant_isolation ON pods
    FOR ALL USING (tenant_id = app_tenant_id());

CREATE POLICY deployments_tenant_isolation ON deployments
    FOR ALL USING (tenant_id = app_tenant_id());

CREATE POLICY credit_transactions_tenant_isolation ON credit_transactions
    FOR ALL USING (tenant_id = app_tenant_id());

CREATE POLICY publications_tenant_isolation ON publications
    FOR ALL USING (tenant_id = app_tenant_id());

-- Catalog tables (gpu_classes, models, marketplaces, etc.) are NOT
-- tenant-scoped — readable by all roles. Writes happen via the seed loader
-- under a privileged connection.
