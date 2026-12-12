//! Seed loader. Reads `templates/seed/*.yml` via `onrup-templates` and UPSERTs
//! into the catalog tables. Idempotent — safe to re-run.
//!
//! Also seeds the default admin tenant (`admin@local`) when:
//!   - ONRUP_ENV=local
//!   - the tenants table is empty

use std::path::Path;

use onrup_core::ids::TenantId;
use onrup_templates::Catalog;
use sqlx::PgPool;

#[derive(Debug, Default)]
pub struct SeedSummary {
    pub marketplaces: usize,
    pub gpu_classes: usize,
    pub models: usize,
    pub training_templates: usize,
    pub inference_templates: usize,
    pub format_adapters: usize,
    pub pricing_rows: usize,
    pub admin_tenant_seeded: bool,
}

/// Run the full seed flow. Idempotent.
pub async fn run(pool: &PgPool, templates_dir: &Path) -> anyhow::Result<SeedSummary> {
    let catalog = Catalog::load_from(templates_dir)?;

    // Validate catalog before touching the DB.
    let report = catalog.validate();
    if !report.is_ok() {
        for issue in &report.issues {
            tracing::error!(?issue.kind, source = %issue.source, message = %issue.message);
        }
        anyhow::bail!(
            "catalog validation failed: {} issue(s)",
            report.issues.len()
        );
    }

    let mut summary = SeedSummary::default();

    let mut tx = pool.begin().await?;

    // -- marketplaces --
    for mp in &catalog.marketplaces.marketplaces {
        let status = match mp.status {
            onrup_templates::seeds::marketplaces::Status::Live => "live",
            onrup_templates::seeds::marketplaces::Status::Planned => "planned",
            onrup_templates::seeds::marketplaces::Status::Retired => "retired",
        };
        let typical_supply = serde_json::to_value(&mp.typical_supply_floor)?;
        sqlx::query(
            r"INSERT INTO marketplaces
              (id, display, status, integration_target, poll_interval_seconds,
               pricing_tier_bias, reliability_bias, destroy_api, notes,
               typical_supply_floor, updated_at)
              VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, now())
              ON CONFLICT (id) DO UPDATE SET
                display = EXCLUDED.display,
                status = EXCLUDED.status,
                integration_target = EXCLUDED.integration_target,
                poll_interval_seconds = EXCLUDED.poll_interval_seconds,
                pricing_tier_bias = EXCLUDED.pricing_tier_bias,
                reliability_bias = EXCLUDED.reliability_bias,
                destroy_api = EXCLUDED.destroy_api,
                notes = EXCLUDED.notes,
                typical_supply_floor = EXCLUDED.typical_supply_floor,
                updated_at = now()",
        )
        .bind(&mp.id)
        .bind(&mp.display)
        .bind(status)
        .bind(&mp.integration_target)
        .bind(i32::try_from(mp.poll_interval_seconds).unwrap_or(60))
        .bind(&mp.pricing_tier_bias)
        .bind(&mp.reliability_bias)
        .bind(&mp.destroy_api)
        .bind(&mp.notes)
        .bind(&typical_supply)
        .execute(&mut *tx)
        .await?;
        summary.marketplaces += 1;
    }

    // -- gpu_classes --
    for gc in &catalog.gpu_classes.classes {
        let suggested = serde_json::to_value(&gc.suggested_batch_sizes)?;
        let use_cases = serde_json::to_value(&gc.use_cases)?;
        sqlx::query(
            r"INSERT INTO gpu_classes
              (id, display, vram_gb, pcie_bw_gbps_floor, dlperf_floor,
               typical_dph_cents, suggested_batch_sizes, use_cases, updated_at)
              VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now())
              ON CONFLICT (id) DO UPDATE SET
                display = EXCLUDED.display,
                vram_gb = EXCLUDED.vram_gb,
                pcie_bw_gbps_floor = EXCLUDED.pcie_bw_gbps_floor,
                dlperf_floor = EXCLUDED.dlperf_floor,
                typical_dph_cents = EXCLUDED.typical_dph_cents,
                suggested_batch_sizes = EXCLUDED.suggested_batch_sizes,
                use_cases = EXCLUDED.use_cases,
                updated_at = now()",
        )
        .bind(&gc.id)
        .bind(&gc.display)
        .bind(i32::try_from(gc.vram_gb).unwrap_or(0))
        .bind(gc.pcie_bw_gbps_floor)
        .bind(gc.dlperf_floor)
        .bind(i32::try_from(gc.typical_dph_cents).unwrap_or(0))
        .bind(&suggested)
        .bind(&use_cases)
        .execute(&mut *tx)
        .await?;
        summary.gpu_classes += 1;
    }

    // -- models --
    for m in &catalog.models.models {
        let arch = match m.architecture {
            onrup_templates::seeds::models::Architecture::Dense => "dense",
            onrup_templates::seeds::models::Architecture::Moe => "moe",
            onrup_templates::seeds::models::Architecture::Hybrid => "hybrid",
        };
        sqlx::query(
            r"INSERT INTO models
              (id, family, hf_id, params_b, active_params_b, architecture,
               min_vram_gb, min_vram_qlora_gb, min_vram_serve_gb,
               supported_objectives, supported_runtimes, recommended_gpu_classes,
               tier, license, notes, updated_at)
              VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15, now())
              ON CONFLICT (id) DO UPDATE SET
                family = EXCLUDED.family,
                hf_id = EXCLUDED.hf_id,
                params_b = EXCLUDED.params_b,
                active_params_b = EXCLUDED.active_params_b,
                architecture = EXCLUDED.architecture,
                min_vram_gb = EXCLUDED.min_vram_gb,
                min_vram_qlora_gb = EXCLUDED.min_vram_qlora_gb,
                min_vram_serve_gb = EXCLUDED.min_vram_serve_gb,
                supported_objectives = EXCLUDED.supported_objectives,
                supported_runtimes = EXCLUDED.supported_runtimes,
                recommended_gpu_classes = EXCLUDED.recommended_gpu_classes,
                tier = EXCLUDED.tier,
                license = EXCLUDED.license,
                notes = EXCLUDED.notes,
                updated_at = now()",
        )
        .bind(&m.id)
        .bind(&m.family)
        .bind(&m.hf_id)
        .bind(m.params_b)
        .bind(m.active_params_b)
        .bind(arch)
        .bind(i32::try_from(m.min_vram_gb).unwrap_or(0))
        .bind(i32::try_from(m.min_vram_qlora_gb).unwrap_or(0))
        .bind(i32::try_from(m.min_vram_serve_gb).unwrap_or(0))
        .bind(&m.supported_objectives)
        .bind(&m.supported_runtimes)
        .bind(&m.recommended_gpu_classes)
        .bind(&m.tier)
        .bind(&m.license)
        .bind(&m.notes)
        .execute(&mut *tx)
        .await?;
        summary.models += 1;
    }

    // -- training_templates --
    for t in &catalog.training {
        let status = template_status_str(t.status);
        let runtime = match t.runtime {
            onrup_templates::training::Runtime::Unsloth => "unsloth",
            onrup_templates::training::Runtime::Axolotl => "axolotl",
            onrup_templates::training::Runtime::Trl => "trl",
        };
        let objective = match t.objective {
            onrup_templates::training::Objective::Sft => "sft",
            onrup_templates::training::Objective::Dpo => "dpo",
            onrup_templates::training::Objective::Grpo => "grpo",
        };
        let adapter = match t.adapter {
            onrup_templates::training::Adapter::Lora => "lora",
            onrup_templates::training::Adapter::Qlora => "qlora",
            onrup_templates::training::Adapter::Full => "full",
        };
        let hyperparams = serde_json::to_value(&t.hyperparameters)?;
        sqlx::query(
            r"INSERT INTO training_templates
              (id, version, label, description, status, applies_to_models,
               objective, runtime, selection_rationale, adapter, gpu_class,
               expected_minutes_per_1k_rows, input_format, onstart_variant,
               hyperparameters, overridable, updated_at)
              VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16, now())
              ON CONFLICT (id, version) DO UPDATE SET
                label = EXCLUDED.label,
                description = EXCLUDED.description,
                status = EXCLUDED.status,
                applies_to_models = EXCLUDED.applies_to_models,
                objective = EXCLUDED.objective,
                runtime = EXCLUDED.runtime,
                selection_rationale = EXCLUDED.selection_rationale,
                adapter = EXCLUDED.adapter,
                gpu_class = EXCLUDED.gpu_class,
                expected_minutes_per_1k_rows = EXCLUDED.expected_minutes_per_1k_rows,
                input_format = EXCLUDED.input_format,
                onstart_variant = EXCLUDED.onstart_variant,
                hyperparameters = EXCLUDED.hyperparameters,
                overridable = EXCLUDED.overridable,
                updated_at = now()",
        )
        .bind(&t.id)
        .bind(i32::try_from(t.version).unwrap_or(1))
        .bind(&t.label)
        .bind(&t.description)
        .bind(status)
        .bind(&t.applies_to_models)
        .bind(objective)
        .bind(runtime)
        .bind(&t.selection_rationale)
        .bind(adapter)
        .bind(&t.gpu_class)
        .bind(t.expected_minutes_per_1k_rows)
        .bind(&t.input_format)
        .bind(&t.onstart_variant)
        .bind(&hyperparams)
        .bind(&t.overridable)
        .execute(&mut *tx)
        .await?;
        summary.training_templates += 1;
    }

    // -- inference_templates --
    for t in &catalog.inference {
        let status = match t.status {
            onrup_templates::inference::Status::Stable => "stable",
            onrup_templates::inference::Status::Experimental => "experimental",
            onrup_templates::inference::Status::Deprecated => "deprecated",
        };
        let runtime = match t.runtime {
            onrup_templates::inference::Runtime::Vllm => "vllm",
            onrup_templates::inference::Runtime::Sglang => "sglang",
        };
        let engine_config = serde_json::to_value(&t.engine_config)?;
        sqlx::query(
            r"INSERT INTO inference_templates
              (id, version, label, description, status, applies_to_models,
               runtime, selection_rationale, gpu_class, engine_config,
               max_loras_per_pod, base_vram_budget_mb, per_lora_vram_budget_mb,
               updated_at)
              VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13, now())
              ON CONFLICT (id, version) DO UPDATE SET
                label = EXCLUDED.label,
                description = EXCLUDED.description,
                status = EXCLUDED.status,
                applies_to_models = EXCLUDED.applies_to_models,
                runtime = EXCLUDED.runtime,
                selection_rationale = EXCLUDED.selection_rationale,
                gpu_class = EXCLUDED.gpu_class,
                engine_config = EXCLUDED.engine_config,
                max_loras_per_pod = EXCLUDED.max_loras_per_pod,
                base_vram_budget_mb = EXCLUDED.base_vram_budget_mb,
                per_lora_vram_budget_mb = EXCLUDED.per_lora_vram_budget_mb,
                updated_at = now()",
        )
        .bind(&t.id)
        .bind(i32::try_from(t.version).unwrap_or(1))
        .bind(&t.label)
        .bind(&t.description)
        .bind(status)
        .bind(&t.applies_to_models)
        .bind(runtime)
        .bind(&t.selection_rationale)
        .bind(&t.gpu_class)
        .bind(&engine_config)
        .bind(i32::try_from(t.max_loras_per_pod).unwrap_or(1))
        .bind(i32::try_from(t.base_vram_budget_mb).unwrap_or(0))
        .bind(i32::try_from(t.per_lora_vram_budget_mb).unwrap_or(0))
        .execute(&mut *tx)
        .await?;
        summary.inference_templates += 1;
    }

    // -- format_adapters --
    for a in &catalog.format_adapters.adapters {
        sqlx::query(
            r"INSERT INTO format_adapters (id, from_format, to_format, python_module, description, updated_at)
              VALUES ($1,$2,$3,$4,$5, now())
              ON CONFLICT (id) DO UPDATE SET
                from_format = EXCLUDED.from_format,
                to_format = EXCLUDED.to_format,
                python_module = EXCLUDED.python_module,
                description = EXCLUDED.description,
                updated_at = now()",
        )
        .bind(&a.id)
        .bind(&a.from_format)
        .bind(&a.to_format)
        .bind(&a.python_module)
        .bind(&a.description)
        .execute(&mut *tx)
        .await?;
        summary.format_adapters += 1;
    }

    // -- pricing --
    for p in &catalog.pricing.rows {
        sqlx::query(
            r"INSERT INTO pricing
              (gpu_class, region, base_markup_cents_per_hour, serving_markup_cents_per_hour, updated_at)
              VALUES ($1, $2, $3, $4, now())
              ON CONFLICT (gpu_class, region) DO UPDATE SET
                base_markup_cents_per_hour = EXCLUDED.base_markup_cents_per_hour,
                serving_markup_cents_per_hour = EXCLUDED.serving_markup_cents_per_hour,
                updated_at = now()",
        )
        .bind(&p.gpu_class)
        .bind(&p.region)
        .bind(i32::try_from(p.base_markup_cents_per_hour).unwrap_or(0))
        .bind(i32::try_from(p.serving_markup_cents_per_hour).unwrap_or(0))
        .execute(&mut *tx)
        .await?;
        summary.pricing_rows += 1;
    }

    // global_multiplier + min_billable into system_config.
    sqlx::query(
        r"INSERT INTO system_config (key, value, updated_at) VALUES
          ('pricing.global_multiplier', $1::jsonb, now()),
          ('pricing.min_billable_seconds', $2::jsonb, now())
          ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
    )
    .bind(serde_json::Value::from(f64::from(
        catalog.pricing.global_multiplier,
    )))
    .bind(serde_json::Value::from(
        catalog.pricing.min_billable_seconds,
    ))
    .execute(&mut *tx)
    .await?;

    // -- scoring_config (singleton) --
    let weights_json = serde_json::to_value(&catalog.scoring.weights)?;
    let train_floors = serde_json::to_value(&catalog.scoring.training_floors)?;
    let serve_floors = serde_json::to_value(&catalog.scoring.serving_floors)?;
    sqlx::query(
        r"INSERT INTO scoring_config
          (id, training_floors, serving_floors, weights,
           recent_failure_window_hours, hard_blacklist_after_failures,
           top_k, matching_retry_budget, provisioning_retry_budget, updated_at)
          VALUES (1, $1, $2, $3, $4, $5, $6, $7, $8, now())
          ON CONFLICT (id) DO UPDATE SET
            training_floors = EXCLUDED.training_floors,
            serving_floors = EXCLUDED.serving_floors,
            weights = EXCLUDED.weights,
            recent_failure_window_hours = EXCLUDED.recent_failure_window_hours,
            hard_blacklist_after_failures = EXCLUDED.hard_blacklist_after_failures,
            top_k = EXCLUDED.top_k,
            matching_retry_budget = EXCLUDED.matching_retry_budget,
            provisioning_retry_budget = EXCLUDED.provisioning_retry_budget,
            updated_at = now()",
    )
    .bind(&train_floors)
    .bind(&serve_floors)
    .bind(&weights_json)
    .bind(i32::try_from(catalog.scoring.recent_failure_window_hours).unwrap_or(24))
    .bind(i32::try_from(catalog.scoring.hard_blacklist_after_failures).unwrap_or(3))
    .bind(i32::try_from(catalog.scoring.top_k).unwrap_or(5))
    .bind(i32::try_from(catalog.scoring.matching_retry_budget).unwrap_or(5))
    .bind(i32::try_from(catalog.scoring.provisioning_retry_budget).unwrap_or(3))
    .execute(&mut *tx)
    .await?;

    // -- admin tenant (ONRUP_ENV=local + empty tenants table only) --
    let env = std::env::var("ONRUP_ENV").unwrap_or_default();
    if env == "local" {
        let count: (i64,) = sqlx::query_as("SELECT count(*)::bigint FROM tenants")
            .fetch_one(&mut *tx)
            .await?;
        if count.0 == 0 {
            let admin_id = TenantId::new();
            sqlx::query(
                r"INSERT INTO tenants (id, email, display_name, role)
                  VALUES ($1, $2, 'Local Admin', 'admin')",
            )
            .bind(admin_id.as_uuid())
            .bind("admin@local")
            .execute(&mut *tx)
            .await?;
            summary.admin_tenant_seeded = true;
            tracing::info!(tenant_id = %admin_id, "✓ default admin tenant seeded (admin@local)");
        }
    }

    tx.commit().await?;
    Ok(summary)
}

fn template_status_str(s: onrup_templates::training::Status) -> &'static str {
    match s {
        onrup_templates::training::Status::Stable => "stable",
        onrup_templates::training::Status::Experimental => "experimental",
        onrup_templates::training::Status::Deprecated => "deprecated",
    }
}
