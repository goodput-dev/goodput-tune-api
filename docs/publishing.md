# Publishing

After a Run reaches `Succeeded`, a tenant can publish the resulting weights to **Hugging Face Hub** as a public or private model repository. Publication is its own entity — a Run can be published zero, one, or many times (public + private, re-publish after a model card edit, etc.).

This is the doc covering what goes up, how it gets there, who's allowed to push, and what fails.

## Why publish from onrup

Three reasons:

1. **The weights already live in object storage.** A push is pure I/O — no GPU, no instance, cheap.
2. **The model card writes itself.** We know the base model, the dataset, the template, the hyperparameters, and the training metrics. Auto-generating a useful README from that is straightforward; tenants edit, don't compose.
3. **It closes the loop.** "Train it" → "ship it" should be one flow. Without publishing, every tenant rolls their own upload script, which is error-prone (token scopes, file layouts, forgotten metadata) and a barrier to adoption.

Ships in **v0.1** ([roadmap.md](roadmap.md)). Pure I/O — no new infrastructure beyond a queue worker.

## What gets pushed

For an SFT or RL Run with LoRA adapter:

```
<repo>/
├── README.md                   # auto-generated model card (editable before submit)
├── adapter_config.json         # LoRA config from training
├── adapter_model.safetensors   # the LoRA weights
├── tokenizer.json              # if the trainer wrote one
├── tokenizer_config.json
├── special_tokens_map.json
└── training_summary.json       # onrup-specific: template, dataset ref, metrics
```

For a full finetune:

```
<repo>/
├── README.md
├── config.json
├── model.safetensors           # or model-00001-of-N.safetensors shards
├── tokenizer.json + ...
└── training_summary.json
```

What we **don't** push by default:
- Intermediate checkpoints (only `weights/final/`).
- Raw training logs (linked from the model card if the tenant opts in).
- The dataset itself.

What's optional (per-publication flag):
- `include_checkpoints: true` pushes the latest checkpoint alongside the final weights, useful for resumable workflows on someone else's machine.
- `include_metrics: true` attaches the metrics Parquet shards as a `metrics/` directory.

## Tenant configuration

In Settings ([ui.md](ui.md), [auth.md](auth.md)):

| Setting | Required | Scope | Why |
|---------|----------|-------|-----|
| HF token | Yes (for publishing) | `write` to the namespace they intend to publish to | Without write scope, push fails. |
| Default namespace | Yes (for publishing) | HF user (`yourname`) or org (`acme-research`) | The namespace pushes target. |
| Default visibility | Yes | `public` or `private` | Per-publication can override. |
| Default license tag | No (defaults to `other`) | Standard HF license codes | HF requires a license; we surface it. |

The HF token in v0.1 is a single string field. v0.2 splits it into two slots — read-only (for base-model pulls) and write (for publishing) — so tenants can principle-of-least-privilege. At MVP we document the scope requirement and trust the tenant.

## Per-publication choices

When a tenant clicks **Publish to Hugging Face** on a `Succeeded` Run:

1. **Target repo** — autocompleted from `<namespace>/<run-derived-name>`. Tenant edits.
2. **Visibility** — public / private; defaults to tenant setting.
3. **License** — defaults to setting; can override.
4. **Model card** — pre-rendered from the Run's metadata. Tenant edits in a Markdown editor before submit.
5. **Optional flags** — `include_checkpoints`, `include_metrics`.

Submit creates a `Publication` row in `Pending`. The push happens asynchronously; the UI streams state via SSE.

## The auto-generated model card

The default README looks like:

```markdown
---
license: <tenant_license>
base_model: <models.hf_id>
tags:
  - onrup
  - <objective>            # sft | dpo | grpo
  - <adapter>              # lora | qlora | full
library_name: peft         # or transformers for full finetunes
---

# <Run name>

LoRA finetune of [<base_model>](https://huggingface.co/<base_model>) trained on
[<dataset_name_or_ref>](#dataset).

Trained with **<Template label>** on onrup.

## Training details

- **Objective:** <sft|dpo|grpo>
- **Adapter:** <lora rank N, alpha M>  (or "Full finetune")
- **Epochs:** <num_epochs>
- **Effective batch size:** <per_device_batch * grad_accum * num_gpus>
- **Learning rate:** <learning_rate>
- **GPU class:** <class>
- **Wall time:** <elapsed>

## Final metrics

- **Final loss:** <final_loss>
- **Throughput:** <throughput_tps> tokens/sec

## Dataset

<reference to source dataset, with HF link if applicable;
 otherwise a row count + format summary; never the dataset content itself>

## Reproducibility

- onrup template: `<template_id>@v<version>`
- onrup Run ID: `<run_id>` (private — only useful inside onrup)
- Hyperparameter overrides applied: `<diff or "none">`

## License

<rendered license summary>
```

The tenant can edit any of this before submit. We don't post unedited cards on their behalf — every push is a deliberate "yes" on the content.

## The publication flow

```
tenant clicks Publish
    │
    ▼  POST /v1/runs/<id>/publications  { ... }
publications row inserted, FSM = Pending
    │
    ▼  q_hf_publish queue
hf-publisher worker pulls
    │
    ▼  Validating
checks: HF token still valid (test call), repo doesn't already exist OR
        explicitly an update, license is set, namespace permissions
    │
    ├── failure → Failed (typed error)
    │
    ▼  Uploading
streams from s3://onrup/tenants/<tenant>/runs/<run_id>/weights/final/ to HF Hub
   via huggingface_hub Python API (resumable, multipart)
    │
    ├── network failure → backoff, retry within budget
    ├── retry budget exhausted → Failed
    │
    ▼  Succeeded
write public URL onto the publications row, surface in UI
```

The worker is a small Python+Rust composite: Rust for queue + S3 reads + state transitions; Python (`huggingface_hub`) for the actual upload. It's the one place in the platform where we shell out to a Python lib at the control-plane level — `huggingface_hub` is sharper than rolling our own multipart-resumable client against the HF API.

The worker process is **not** the in-instance agent. The training instance was destroyed when the Run hit `Succeeded`. The hf-publisher reads from durable object storage.

## State machine

`Publication` FSM, 5 states:

| From | To | Trigger | Side effect |
|------|----|---------|-------------|
| (new) | Pending | `POST /v1/runs/{id}/publications` | enqueue `q_hf_publish` |
| Pending | Validating | worker claims | — |
| Validating | Uploading | token + repo + license OK | begin streaming |
| Validating | Failed | precondition failed (typed reason) | row marked, error surfaced in UI |
| Uploading | Succeeded | all files acknowledged by HF | write `hf_repo_url` onto row |
| Uploading | Failed | retry budget exhausted | partial upload survives on HF side; tenant decides whether to retry |
| Pending/Validating/Uploading | Cancelled | `POST /v1/publications/{id}/cancel` | best-effort abort of in-flight upload |

Publications are independent of the source Run's lifecycle: cancelling a publication does not retract the Run; deleting the source Run does not delete the published HF repo (it's the tenant's now). We log the link forever for audit.

Detail of the FSM is in [state-machines.md](state-machines.md) §9.

## Re-publishing

A second publication targeting the same repo creates a new `Publication` row. It goes through the same flow; on `Uploading` it pushes a new revision to the existing repo. HF's git semantics handle the diff.

There is **no** "republish" button — it's just another Publication, possibly with the same target. Keeps the data model clean.

If the tenant wants to publish to a *different* namespace (e.g., from personal to org), they create another Publication.

## Failure modes (the ones that matter)

| Symptom | Cause | What we tell the tenant |
|---------|-------|-------------------------|
| `Validating → Failed: token_invalid` | Token revoked or wrong scope | "Your Hugging Face token is missing write scope. Update it in Settings." |
| `Validating → Failed: repo_exists_no_overwrite` | Target repo exists, tenant didn't tick "update existing" | "`acme/qwen-7b-finetune` already exists. Pick a different name or tick 'update existing repo'." |
| `Validating → Failed: namespace_forbidden` | Token doesn't have access to the namespace | "Your token can't write to `acme-research`. Use a token with that org's permissions, or pick a different namespace." |
| `Uploading → Failed: rate_limited` | HF rate limits exceeded | (auto retry with backoff; user-facing only after budget exhausted) |
| `Uploading → Failed: file_too_large` | Single file > HF limit | "One of the files exceeds Hugging Face's 50GB single-file limit. Contact support." (rare) |
| `Cancelled mid-upload` | User clicked cancel | "Publication cancelled. The HF repo may have partial content; you can retry to overwrite." |

Errors are typed (`code` field, [api.md](api.md) error envelope) so the UI can render specific guidance with deep links to Settings.

## Multi-tenancy + security

- The HF token is encrypted at rest in `tenant_secrets` ([multi-tenancy.md](multi-tenancy.md), [security.md](security.md)).
- The hf-publisher decrypts the token only for the duration of one publication, in-memory.
- The worker reads only `s3://onrup/tenants/<tenant>/runs/<source_run_id>/...`. Cross-tenant publication is impossible by construction (source-run lookup is scoped by `tenant_id`).
- Audit log captures every publication: who, what Run, what target, when, succeed/fail.

A compromised HF token leaks the tenant's HF namespace's write permission. The tenant can rotate at any time in Settings; existing in-flight publications would fail at `Validating` on the next attempt.

## What we deliberately do not do

- **Auto-publish on success.** Always tenant-initiated. Surprise pushes are bad. The Run detail page surfaces a "Publish" CTA but never auto-clicks.
- **Cross-platform pushes** (e.g., Replicate, Modelscope). HF only at MVP. The publication abstraction is generic enough that adding another target later is a new `kind` field + a new worker.
- **Push the dataset.** Datasets stay on onrup unless the tenant explicitly publishes them separately (a future Dataset Publication feature, not in v0.1).
- **Pull from HF mid-publication.** We never copy back from HF after pushing — the source of truth is onrup's object storage.
- **Charge for publishing.** It's an I/O operation and we'd rather have tenants ship their work than nickel-and-dime a 200MB upload.

## Database — `publications` table

| col | type | notes |
|-----|------|-------|
| id | uuid pk | |
| tenant_id | uuid fk → tenants | |
| source_run_id | uuid fk → runs | the Run that produced the weights |
| state | text | Publication FSM |
| hf_namespace | text | from form |
| hf_repo_name | text | from form |
| hf_visibility | text | `public` \| `private` |
| hf_license | text | HF license code |
| model_card_s3_key | text | the materialised README, in `s3://onrup/tenants/<tenant>/runs/<run_id>/publications/<id>/README.md` |
| include_checkpoints | bool default false | |
| include_metrics | bool default false | |
| hf_repo_url | text nullable | filled on Succeeded |
| started_at, ended_at | timestamptz | |
| failure_code | text nullable | typed error |
| failure_detail | text nullable | human message |

The model card lives in object storage so it's auditable + retainable independent of HF (the tenant might later delete the HF repo). The bytes pushed to HF are reproducible from the onrup-side artefacts — important for compliance use cases.

## What to build first (v0.1)

1. The `publications` table + Publication FSM in `onrup-core`.
2. The `q_hf_publish` queue + the hf-publisher role: a small Rust binary that shells to Python `huggingface_hub` via subprocess (or the `hf-hub` Rust crate if it grows write capability).
3. The model card auto-generator: a Tera template that takes a Run row + computed metrics and produces Markdown.
4. `POST /v1/runs/{id}/publications`, `GET /v1/publications/{id}`, `GET /v1/publications/{id}/stream` (SSE).
5. Run detail page CTA + the publication modal in [ui.md](ui.md).
6. Settings page: HF token write-scope guidance, default namespace, default visibility, default license.

End-to-end test: from a Succeeded Run on a tiny model, publish to a private test repo on the onrup-test HF org. Verify model card renders right, files are present, public URL surfaces in the UI.
