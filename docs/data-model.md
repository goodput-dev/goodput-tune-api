# Data model

Postgres holds metadata only. Everything else lives in object storage; rows hold S3 keys, never blobs.

Three sections:
1. **Operational tables** — mutable rows tied to FSMs.
2. **Declarative (data-driven) tables** — the seven small tables the system's behaviour is configured by.
3. **Multi-tenancy & RLS** — how tenants are isolated.

Postgres 16. `sqlx` for queries. All timestamps `timestamptz`. All money is integer cents (`bigint`); never floats.

---

## 1. Operational tables

### `tenants`
| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| email | text uniq | |
| display_name | text | |
| role | text | `tenant` \| `admin` |
| created_at | timestamptz | |
| stripe_customer_id | text nullable | |
| credit_balance_cents | bigint default 0 | denormalised — authoritative is the ledger sum |

### `api_keys`
| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| tenant_id | uuid fk → tenants | |
| label | text | shown in Settings |
| jwt_kid | text uniq | key id embedded in the issued JWT |
| scopes | text[] | e.g. `["runs:write","deployments:read"]` |
| created_at | timestamptz | |
| revoked_at | timestamptz nullable | |

### `datasets`
| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| tenant_id | uuid fk | |
| name | text | |
| state | text | Dataset FSM state |
| source_format | text | as uploaded |
| s3_raw_prefix | text | `datasets/<id>/raw/` |
| validation_report_key | text nullable | `datasets/<id>/validated/_report.json` |
| created_at | timestamptz | |

### `dataset_formats`
One row per (dataset, target-format) FSM. Multiple format adapters can run on the same source.

| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| dataset_id | uuid fk | |
| target_format | text | `sft-chatml`, `dpo-pairs`, `grpo-prompts`, ... |
| state | text | from Dataset FSM |
| s3_prefix | text | `datasets/<id>/validated/<format>/` |

### `runs`
| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| tenant_id | uuid fk | |
| objective | text | `sft` \| `dpo` \| `grpo` |
| state | text | Run FSM state |
| model_id | text fk → models | |
| template_id | text | pinned at creation |
| template_version | int | pinned at creation |
| dataset_format_id | uuid fk | |
| hyperparameter_overrides | jsonb | only fields in template's `overridable` |
| s3_run_prefix | text | `runs/<id>/` |
| instance_id | uuid fk nullable | current instance, if Live |
| credit_reservation_id | uuid fk → credit_transactions | |
| created_at, started_at, ended_at | timestamptz | |
| failure_reason | text nullable | for Failed |

### `deployments`
| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| slug | text uniq within tenant | URL component |
| tenant_id | uuid fk | |
| state | text | ServingDeployment FSM state |
| inference_template_id | text | |
| inference_template_version | int | |
| source_run_id | uuid fk → runs | |
| weights_s3_prefix | text | `serving/<id>/weights/` (frozen copy) |
| min_replicas | int default 0 | the scaling-mode knob |
| max_queue_depth | int default 100 | |
| max_wait_seconds | int default 30 | |
| cooldown_seconds | int default 600 | |
| pod_id | uuid fk nullable | currently-attached pod |

### `pods`
| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| tenant_id | uuid fk → tenants | **NOT NULL at v0.2.** Pods are tenant-scoped; cross-tenant co-residency is deferred to v0.5. |
| state | text | ServingPod FSM state |
| base_model_id | text fk → models | |
| inference_template_id | text | |
| inference_template_version | int | |
| instance_id | uuid fk → instances | |
| max_loras | int | from inference template |
| created_at, retired_at | timestamptz | |

A v0.5 Shared Tier ([roadmap.md](roadmap.md)) introduces a `tenant_0` sentinel and a `pod_attachments.tenant_id` field; the schema is forward-compatible.

### `pod_attachments`
Many-to-one between deployments and pods, **constrained to one tenant**.

| col | type | notes |
|-----|------|-------|
| pod_id | uuid fk | |
| deployment_id | uuid fk uniq | a deployment is on one pod at a time |
| attached_at | timestamptz | |
| detached_at | timestamptz nullable | |

A `CHECK` constraint enforces `pods.tenant_id = (SELECT tenant_id FROM deployments WHERE id = pod_attachments.deployment_id)`. The orchestrator's "attach to existing pod with capacity" lookup filters by the same tenant.

### `publications`
One row per attempt to publish a Run's weights to an external hub (Hugging Face at MVP). A Run can have many publications.

| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| tenant_id | uuid fk → tenants | |
| source_run_id | uuid fk → runs | the Run whose `weights/final/` we're publishing |
| state | text | Publication FSM state |
| target_kind | text | `huggingface` (only target at MVP) |
| hf_namespace | text | tenant-supplied at publish time |
| hf_repo_name | text | tenant-supplied at publish time |
| hf_visibility | text | `public` \| `private` |
| hf_license | text | HF license code |
| model_card_s3_key | text | `s3://onrup/tenants/<tenant>/runs/<run_id>/publications/<id>/README.md` |
| include_checkpoints | bool default false | |
| include_metrics | bool default false | |
| hf_repo_url | text nullable | filled on Succeeded |
| started_at, ended_at | timestamptz | |
| failure_code | text nullable | typed error code |
| failure_detail | text nullable | human-readable message |

Publications are **independent** of the source Run's lifecycle: cancelling a publication doesn't retract the Run; deleting a Run doesn't delete the published HF repo (tenant property at that point). See [publishing.md](publishing.md).

### `instances`
| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| state | text | Instance FSM state |
| marketplace_id | text fk → marketplaces | which marketplace fulfilled this instance ([marketplaces.md](marketplaces.md)) |
| marketplace_instance_id | text | marketplace-specific handle (was `vast_instance_id`) |
| marketplace_host_id | text | for blacklisting; keyed by `(marketplace_id, marketplace_host_id)` |
| gpu_class | text | |
| dph_cents | int | what *we* pay this marketplace |
| max_lifetime_seconds | int | TTL backstop |
| parent_kind | text | `run` \| `pod` |
| parent_id | uuid | |
| created_at, last_heartbeat_at, destroyed_at | timestamptz | |

### `credit_transactions`
Append-only.

| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| tenant_id | uuid fk | |
| state | text | CreditTransaction FSM |
| amount_cents | bigint | negative for debits, positive for top-ups |
| kind | text | `topup` \| `run_reservation` \| `pod_hour` \| `void` \| `adjustment` |
| run_id | uuid nullable fk | |
| pod_id | uuid nullable fk | |
| stripe_payment_intent_id | text nullable | for topups |
| created_at, posted_at, voided_at | timestamptz | |

The denormalised `tenants.credit_balance_cents` is rebuilt by a daily job from this table. Never trust the cached value for spending decisions — query the sum.

### `billing_periods`
| col | type | notes |
|-----|------|-------|
| date | date pk | |
| state | text | BillingPeriod FSM |
| s3_report_key | text nullable | `reconciliation/<date>.parquet` |

### `audit_log`
Append-only.

| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| tenant_id | uuid nullable | null for admin actions |
| actor | text | `tenant:<id>` \| `admin:<id>` \| `system:<role>` |
| action | text | `run.cancel`, `deployment.create`, `instance.destroy`, ... |
| target_kind | text | |
| target_id | text | |
| detail | jsonb | |
| at | timestamptz | |

### `host_blacklist` (mirror of `s3://onrup/admin/blacklist/hosts.json`)
| col | type | notes |
|-----|------|-------|
| marketplace_id | text fk → marketplaces | part of the composite key |
| host_id | text | marketplace-specific host identifier |
| reason | text | controlled vocabulary, see [gpu-availability.md](gpu-availability.md) |
| added_at | timestamptz | |
| expires_at | timestamptz | TTL'd entries |

Primary key is `(marketplace_id, host_id)`. The S3 file is canonical for the matcher; the DB row exists so admin UI can list and edit without a bucket roundtrip.

### `marketplaces`
Seeded from `templates/seed/marketplaces.yml`. The supply-side catalog ([marketplaces.md](marketplaces.md)).

| col | type | notes |
|-----|------|-------|
| id | text pk | matches the Rust adapter's `id()` |
| display | text | admin-shell label, never tenant-facing |
| status | text | `live` \| `planned` \| `retired` |
| poll_interval_seconds | int | per-marketplace cadence |
| pricing_tier_bias | text | `cheap` \| `balanced` \| `premium`, heuristic only |
| reliability_bias | text | `lower` \| `comparable` \| `higher`, heuristic only |
| destroy_api | text | for operator reference |
| notes | text | operator-only context |

### Queue tables
Postgres-backed using `SELECT ... FOR UPDATE SKIP LOCKED` to avoid a Redis dependency. One table per queue.

- `q_validate_dataset`
- `q_format_adapt`
- `q_match_run`
- `q_provision_instance`
- `q_warm_pod`
- `q_recompact`
- `q_reconcile`
- `q_hf_publish`

Each row: `id`, `payload jsonb`, `not_before timestamptz`, `attempts int`, `last_error text`, `claimed_by text`, `claimed_at`. Workers atomically claim, process, and delete (or update on retry).

---

## 2. Declarative (data-driven) tables

These seven tables are the system's "facts." Adding capabilities = inserting/updating rows. No code changes.

### `models`
Seeded from `templates/seed/models.yml`. v0.1 ships ~48 entries across 13 families (see [catalog.md](catalog.md)).

| col | type |
|-----|------|
| id | text pk (`qwen-2.5-7b`) |
| family | text |
| hf_id | text |
| params_b | numeric |
| min_vram_gb | int |
| supported_adapters | text[] |
| supported_objectives | text[] | `sft` / `dpo` / `grpo` |
| supported_runtimes | text[] | for advanced template authoring |
| recommended_gpu_classes | text[] |

### `training_templates`
Seeded from `templates/training/*.yml`.

| col | type |
|-----|------|
| id | text pk (`qwen-7b-sft-lora-fast`) |
| version | int pk |
| label | text |
| description | text |
| applies_to_models | text[] |
| objective | text |
| runtime | text | internal: `axolotl` / `unsloth` / `trl` |
| adapter | text |
| gpu_class | text |
| input_format | text |
| onstart_variant | text |
| hyperparameters | jsonb |
| overridable | text[] |
| status | text | `stable` \| `experimental` \| `deprecated` |

`(id, version)` together so old runs reproduce.

### `inference_templates`
Seeded from `templates/inference/*.yml`. Same shape, plus co-residency policy.

| col | type |
|-----|------|
| id | text pk |
| version | int pk |
| label | text |
| applies_to_models | text[] |
| runtime | text | internal: `vllm` / `sglang` |
| engine_config | jsonb |
| gpu_class | text |
| max_loras_per_pod | int |
| base_vram_budget_mb | int |
| per_lora_vram_budget_mb | int |
| status | text |

### `gpu_classes`
Seeded from `templates/seed/gpu_classes.yml`. v0.1 ships 13 classes from RTX 3080 12 GB through H200 141 GB.

| col | type |
|-----|------|
| id | text pk (`rtx-4090-24g`) |
| display | text | shown in admin UI only |
| vram_gb | int |
| dlperf_floor | numeric |
| suggested_batch_sizes | jsonb |

### `format_adapters`
| col | type |
|-----|------|
| id | text pk |
| from_format | text |
| to_format | text |
| python_module | text | the converter implementation |

### `pricing`
| col | type |
|-----|------|
| gpu_class | text fk |
| region | text | `*` for any |
| base_markup_cents_per_hour | int |
| serving_markup_cents_per_hour | int | usually higher than training |
| min_billable_seconds | int default 60 |

A global multiplier sits in a `system_config` k/v row.

### `scoring_config`
Mirror of `scoring.yml`. Only one row at a time.

| col | type |
|-----|------|
| id | int pk default 1 (singleton) |
| floors | jsonb | `{reliability:0.98, dlperf:..., inet_down_mbps:500, ...}` |
| weights | jsonb | per-axis weight in the final score |
| serving_floors | jsonb | tighter floors for serving |
| updated_at | timestamptz |

---

## 3. Multi-tenancy & RLS

Single Postgres, single schema. Every tenant-scoped table has `tenant_id uuid not null`. Postgres Row-Level Security enforces isolation:

```sql
ALTER TABLE runs ENABLE ROW LEVEL SECURITY;
CREATE POLICY runs_tenant_isolation ON runs
  USING (tenant_id = current_setting('app.tenant_id')::uuid);
CREATE POLICY runs_admin_all ON runs
  USING (current_setting('app.role') = 'admin');
```

The `onrup api` process sets `app.tenant_id` and `app.role` per connection at request time, derived from the JWT. Background workers (`train-orchestrator`, `serve-orchestrator`, `janitor`) connect as a `service` role that bypasses RLS — they're trusted, but their queries are still scoped by explicit `tenant_id` filters.

`pods` are **tenant-scoped from v0.2** (`tenant_id NOT NULL`); the cross-tenant Shared Tier deferred to v0.5 will introduce a `tenant_0` sentinel without changing the schema. `instances` and the admin tables are not tenant-scoped — authorisation for those happens through the joined `pods`/`runs` row, which carries `tenant_id`.

The default-admin seed (local dev) inserts:
```sql
INSERT INTO tenants (id, email, role) VALUES (..., 'admin@local', 'admin');
```
First-time prod boot has the operator complete a one-shot create-admin flow.

## Migrations

`sqlx migrate` with timestamped files in `migrations/`. Order:
1. `00000000000001_extensions.sql` — `pgcrypto`, `citext`.
2. `00000000000002_tenants_and_auth.sql`.
3. `00000000000003_declarative_tables.sql` — the seven from §2.
4. `00000000000004_runs_and_datasets.sql`.
5. `00000000000005_serving.sql` — pods, deployments, attachments.
6. `00000000000006_billing.sql` — credit_transactions, billing_periods.
7. `00000000000007_queues.sql`.
8. `00000000000008_rls_policies.sql`.

## What to build first

The seven declarative tables. They're the contract every other piece of the system reads from. Then `tenants` + `api_keys` + RLS, then `runs` + queues. The serving tables can wait until v0.2.
