# Templates

The "add a new technique" runbook. Templates are how onrup exposes finetuning and serving without leaking the underlying libraries to users.

Two kinds:
- **Training templates** — `templates/training/*.yml` — wrap axolotl, unsloth, TRL.
- **Inference templates** — `templates/inference/*.yml` — wrap vLLM, SGLang.

Both ship versioned with the code. Both seed Postgres (`training_templates`, `inference_templates` tables) at startup and on `onrup templates reload`. Both are validated by `onrup templates check`.

## Why templates exist

Three reasons, in order:

1. **Tenants don't want to choose a library.** They want a result. "Fast SFT · LoRA · 1×24GB" is a useful choice; "axolotl vs unsloth" is not.
2. **Adding capabilities shouldn't require a release.** A new technique = a new YAML file = `onrup templates reload`. No rebuild, no migration, no downtime.
3. **Reproducibility is non-negotiable.** Pinning `template_id@version` on a Run means re-running it months later produces the same artifact, even after the template has been updated.

The corollary: **template authors must justify their stack choice in writing.** The `selection_rationale` field is mandatory. The matrix template authors choose against is [stack-selection.md](stack-selection.md). The system also accumulates per-template operational data over time ([learning-loop.md](learning-loop.md)) so that "this template was a good idea" becomes empirically verifiable.

## Training template schema

```yaml
id: qwen-7b-sft-lora-fast
version: 1
label: "Qwen 2.5 7B · Instruction tuning · LoRA · 1×24GB · fast"
description: "Fast SFT with unsloth + Liger. Best for instruction datasets up to ~50k rows."
status: stable                      # stable | experimental | deprecated

applies_to_models: ["qwen-2.5-7b", "qwen-2.5-7b-instruct"]
objective: sft                      # sft | dpo | grpo

runtime: unsloth                    # internal: axolotl | unsloth | trl
selection_rationale: |              # required, ≥ 50 chars; see stack-selection.md
  Single-GPU SFT on Qwen-2.5-7B (in unsloth's supported list).
  Picked unsloth over axolotl for ~2× throughput on 24GB GPUs.
  Falls back to qwen-7b-sft-lora-flex (axolotl) for multi-GPU.
adapter: lora                       # lora | qlora | full
gpu_class: rtx-4090-24g             # must exist in gpu_classes table
expected_minutes_per_1k_rows: 4     # author-declared; learning loop refines (see learning-loop.md)

input_format: sft-chatml            # must exist as a target_format in format_adapters
onstart_variant: unsloth-sft        # filename in templates/onstart/

hyperparameters:
  learning_rate: 2e-4
  num_epochs: 3
  per_device_batch_size: 4
  gradient_accumulation_steps: 4
  max_seq_length: 4096
  lora_r: 16
  lora_alpha: 32
  lora_target_modules: [q_proj, k_proj, v_proj, o_proj]

overridable:
  - learning_rate
  - num_epochs
  - per_device_batch_size
  - gradient_accumulation_steps
```

Every field is enforced by `onrup templates check`:
- `id`, `version` together unique.
- `applies_to_models[*]` exist in `models`.
- `gpu_class` exists in `gpu_classes`.
- `input_format` is a known target format ([datasets.md](datasets.md)).
- `onstart_variant.tera` exists in `templates/onstart/`.
- Every key in `overridable` exists in `hyperparameters`.
- **`selection_rationale` is non-empty and ≥ 50 chars.** Authors must say *why* this template uses the runtime it does — the matrix in [stack-selection.md](stack-selection.md) is the authoring reference. This is the doc-as-code commitment that prevents stack choice from becoming folk knowledge.

## Inference template schema

```yaml
id: qwen-7b-vllm-multi-lora
version: 1
label: "vLLM · 1×24GB · up to 8 LoRAs"
description: "Multi-LoRA serving on a single 24GB GPU. Fits 8 LoRAs of rank 16 alongside Qwen-2.5-7B base."
status: stable

applies_to_models: ["qwen-2.5-7b", "qwen-2.5-7b-instruct"]
runtime: vllm                       # internal: vllm | sglang
selection_rationale: |              # required, ≥ 50 chars; see stack-selection.md
  Default open-ended chat workload on Qwen-2.5-7B. Picked vLLM over
  SGLang because the multi-LoRA-per-pod path is more mature on vLLM
  at this version, and we don't need RadixAttention or constrained
  decoding. SGLang variant qwen-7b-sglang-structured exists for
  workloads that do.
gpu_class: rtx-4090-24g             # serving-tuned class

engine_config:
  max_model_len: 8192
  kv_cache_dtype: fp8
  quantization: null
  tensor_parallel_size: 1
  enable_lora: true
  max_loras: 8
  max_lora_rank: 32

# Intra-tenant co-residency policy. Pods are tenant-scoped (see serving.md);
# this caps how many of one tenant's LoRA deployments can share a pod.
max_loras_per_pod: 8
base_vram_budget_mb: 14000
per_lora_vram_budget_mb: 800
```

Validation includes: VRAM budgets sum (base + max_loras × per_lora) ≤ `gpu_classes.vram_gb` × 1024 with 10% headroom. Engine config keys must be valid for the declared runtime.

## Versioning rules

- **Bump `version`** for any change that affects training/serving outcome (new hyperparameter, library upgrade, onstart variant change).
- **Don't bump for status changes** (stable → deprecated keeps the same version).
- Existing Runs/Deployments pin `(id, version)`; old versions stay loadable indefinitely. We never delete a `(id, version)` row.
- Set `status: deprecated` to hide from the picker without breaking pinned references.

## Adding a new template

The standard flow:

1. **Create the YAML.** Copy a similar existing template, adjust.
2. **Run `onrup templates check`** locally. It validates schema and cross-references; can also run a smoke train/serve against a fixture dataset on a tiny model — opt-in via `--smoke`.
3. **Open a PR** with a smoke-test fixture (a 50-row dataset that the CI pipeline can train against in <5 min on a small GPU).
4. **CI runs `onrup templates check --smoke`** against the new template.
5. **Merge** → CI deploys → operator runs `onrup templates reload` (or it auto-runs on hot-redeploy in v0.3+).

The whole flow is template YAML + smoke fixture. No Rust changes. No Postgres migration. No restart.

## Hot-reload (`onrup templates reload`)

Reload semantics:
- Reads `templates/training/*.yml` and `templates/inference/*.yml` from disk.
- Diffs against the DB rows.
- Inserts new templates and bumped versions.
- **Does not delete or modify existing rows** (existing Runs may still reference them).
- Sends a `SIGHUP` to all running orchestrators; they pick up the new state on their next iteration.

Pinned templates are unaffected. New Runs/Deployments see the new templates immediately.

## Template lifecycle examples

### Adding a new RL technique
1. New onstart variant `templates/onstart/trl-grpo-multi-step.sh.tera`.
2. New template `templates/training/qwen-7b-grpo-multi-step.yml` referencing it.
3. PR + smoke test + merge + reload.

Total code change: zero Rust. Zero Python except the new variant if needed.

### Upgrading unsloth across all SFT templates
1. Bump the unsloth pin in `templates/onstart/unsloth-sft.sh.tera` (or in the base Docker image).
2. For each affected template, write a new `version: 2`.
3. Mark the v1 templates `status: deprecated` so they vanish from the picker but old Runs remain reproducible.

### Deprecating a technique that turned out worse
1. Edit the template to `status: deprecated`.
2. Reload.
3. Existing pinned Runs/Deployments unaffected; nobody new picks it up.

## What goes in `templates/onstart/`

Tera template files, one per `onstart_variant`. They're the actual shell scripts that run on the rented box. Inputs: hyperparameters, env vars (`RUN_ID`, S3 creds, etc.), `MAX_LIFETIME_SECONDS`. Outputs: a script that pulls data, trains, pushes weights, self-destructs.

Reference example: [specs.md](../specs.md) at the repo root has the canonical onstart pattern. New variants are evolutions of it — keep the structure (download → train → upload → destroy) and the TTL backstop, change the `accelerate launch` invocation.

## What to build first

1. `onrup-templates` crate: schema types + YAML loader + validator.
2. `onrup templates check` subcommand calling the validator.
3. `onrup templates reload` subcommand: load → diff → insert → SIGHUP.
4. The seed templates for v0.1 — about 12 training templates covering the v0.1 model list.

Inference templates ship at v0.2 alongside the serving plane. Don't pre-build them; the schema will sharpen with the serving code.
