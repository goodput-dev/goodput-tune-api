# Training

The training plane only. Serving is in [serving.md](serving.md). They share nothing in this codebase except object storage.

The user-facing surface is **Training Templates**. The internal training stack (axolotl, unsloth, Liger Kernel, FlashAttention, TRL) is wrapped behind templates and never appears in the API or UI. This isn't bookkeeping — it's the whole product. New techniques ship as new template versions, not code rewrites.

The *why* behind a given template's stack choice is recorded in its mandatory `selection_rationale` field; the system-wide reasoning matrix template authors choose against is in [stack-selection.md](stack-selection.md). Once Runs accumulate, the [learning-loop.md](learning-loop.md) feeds observed success rates and ETA drift back into how templates are recommended and surfaced — author-asserted quality becomes empirically verified.

The shipped v0.1 catalog is **40 training templates across 13 model families** — see [catalog.md](catalog.md) for the full per-template list with target GPU classes and ETAs.

## What a Run is

A Run is one `(model, training template, dataset, hyperparameter overrides)` tuple, carried through the Run FSM ([state-machines.md](state-machines.md) §1) on one ephemeral GPU instance.

Inputs (from Postgres):
- `model_id` — pin from the model catalog.
- `template_id@version` — pinned at creation, never floats.
- `dataset_format_id` — already adapted to the template's `input_format`.
- `hyperparameter_overrides` — only fields in the template's `overridable` array.

Output (to object storage):
- `runs/<run_id>/weights/final/` — the deliverable.
- `runs/<run_id>/checkpoints/<step>/` — for resume on instance loss.
- `runs/<run_id>/logs/`, `metrics/` — for the live dashboard.
- (later, on tenant request) `runs/<run_id>/publications/<pub_id>/README.md` — the model card pushed to Hugging Face. See [publishing.md](publishing.md).

Side effects (during Run):
- Credit reservation `Pending` at submit, `Posted` on success / `Voided` on cancel/fail.
- Audit log entries for every state transition.

## Run lifecycle (the happy path)

```
POST /runs (Draft)
       │
       ▼
Validating ── dataset format conversion if needed
       │
       ▼
Queued ── credit reservation Pending
       │
       ▼
Matching ── score live offers (top-K), pick first
       │
       ▼
Provisioning ── vastai create with onstart embedded
       │       (host download base model, agent starts)
       ▼
Training ── agent streams logs/metrics/checkpoints
       │   periodic checkpoint sync to S3 every N min
       │
       ▼
Uploading ── final weights flushed
       │
       ▼
Succeeded ── ledger Posted, agent self-destructs, instance Destroyed
```

Failure modes (instance lost, OOM, dataset rejected mid-run, retry budget exhausted) are explicit transitions in the FSM table. Cleanup is described in [reliability.md](reliability.md).

## The onstart contract

When the orchestrator provisions an instance, it generates one `onstart.sh` from:
- The template's `onstart_variant` (a Tera template living in the codebase).
- The merged hyperparameters (template defaults ∪ user overrides).
- Run-specific env: `RUN_ID`, S3 credentials (scoped, short-lived), HF token, `MAX_LIFETIME_SECONDS`.

The onstart script:
1. Installs `onrup-agent` (single static Rust binary, fetched from `s3://onrup/admin/agent/<version>/`).
2. Schedules an `at` job for `MAX_LIFETIME_SECONDS` from now to `vastai destroy` regardless of state — the TTL backstop from [reliability.md](reliability.md).
3. Pulls the dataset, base model, training config from object storage.
4. Starts the agent in supervisor mode.
5. The agent execs the trainer (axolotl / unsloth / TRL — chosen by `runtime` in the template) with the materialised config.
6. On trainer exit, agent flushes, uploads `weights/final/`, then calls `vastai destroy` on itself.

A representative onstart (full version in `templates/onstart/unsloth-sft.sh`) is in [specs.md](../specs.md). The template repository owns the variants; the orchestrator just merges.

## The `onrup-agent` (in-instance)

Detail in [in-instance-agent.md](in-instance-agent.md). Summary for training:

- **Heartbeat** every 30 s with `(run_id, step, loss, throughput, cost_meter_cents)`.
- **Stream stdout/stderr** in line-batched Parquet shards to `runs/<run_id>/logs/`.
- **Parse training output** into structured metrics, write to `runs/<run_id>/metrics/`.
- **Sync checkpoints** every `checkpoint_every_minutes` (default 10) to `runs/<run_id>/checkpoints/<step>/`.
- **Self-destruct** on success, on TTL, on receipt of a control-plane "stop" signal (delivered via S3 sentinel file the agent polls — keeps the agent push-only).

The agent is intentionally not RPC'd into. The control plane writes `runs/<run_id>/control/stop.flag` to request termination; the agent polls every 30 s. This keeps the trust boundary simple — the agent's outbound credentials don't need to grant anyone inbound access to the box.

## Checkpointing

- **Frequency**: every `checkpoint_every_minutes` (template setting; default 10 for fast SFT, 30 for long RL runs).
- **Format**: trainer-native (axolotl writes `pytorch_model.bin` shards; unsloth same; TRL same). We don't repackage.
- **Retention on S3**: keep last 5 checkpoints, delete older. Lifecycle rule in [object-storage.md](object-storage.md) deletes the entire `checkpoints/` prefix 30 days post-Run.
- **Resume on instance loss**: the new instance's onstart calls `rclone copy s3:.../checkpoints/<latest_step>/ ./out/` first. Trainer resumes from there. Loss-window is bounded by `checkpoint_every_minutes`.

Tradeoff: more frequent checkpoints = lower loss on instance death, higher S3 traffic + small training stalls. Defaults are conservative. Template authors can tune per technique.

## RL specifics (DPO, GRPO)

Both ship at v0.1 ([roadmap.md](roadmap.md)).

### DPO
Same FSM as SFT, different `objective` and `runtime`. Dataset must already be in `dpo-pairs` format (preference triples: prompt, chosen, rejected). Templates point `runtime: trl`, `onstart_variant: trl-dpo`.

### GRPO
Adds the `RewardModelLoading` sub-state between `Provisioning` and `Training`. The reward model can be:
- A frozen open-weights judge (pulled from HF Hub like the base model).
- A previously-trained onrup model (pulled from `s3://onrup/tenants/<tenant>/runs/<src>/weights/final/`).

The GRPO template carries the reward-model reference. Custom reward models served as side-pods are v0.4 ([roadmap.md](roadmap.md)).

Reward-model VRAM is added to the GPU class fit calculation in the matcher — a 7B base + 7B reward won't fit on a 24 GB card.

## What we deliberately do not do

- **Mix multiple Runs on one instance.** Training is bursty; serving is multiplexed. Mixing kills cleanup discipline.
- **Stream training data from elsewhere.** Datasets are pre-staged to the instance's local disk before training starts. Streaming over a flaky connection mid-train is a reliability rathole.
- **Auto-tune hyperparameters.** Templates are curated defaults; explicit overrides are surfaced. We don't run silent grid searches on the tenant's dime. Sweep tooling can be a v0.4 feature once we have request volume.

## What to build first

In order:

1. `onrup-core::run_fsm` — the Run FSM as `statig` types, no I/O.
2. `onrup templates check` — load `templates/training/*.yml`, validate against the schema, cross-check `applies_to_models`/`gpu_class`/`onstart_variant` references.
3. The Tera onstart variants, starting with `unsloth-sft.sh.tera` and `trl-dpo.sh.tera`.
4. `onrup train-orchestrator` — pulls from `q_match_run` and `q_provision_instance`, drives the FSM, calls the rental API.
5. The `onrup-agent` binary — heartbeat + log/metric stream + checkpoint sync. See [in-instance-agent.md](in-instance-agent.md).
6. End-to-end test: real local `onrup all-in-one` + a real GPU rental + a 100-row Qwen-2.5-0.5B SFT smoke run. If this works once, the rest is iteration.
