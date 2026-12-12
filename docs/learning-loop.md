# Learning loop

The system gets smarter as Runs and Deployments accumulate. Per-`(template_id, version)` operational data lives in object storage; the API and UI read it back as data-driven ETAs, success-rate badges, and failure-mode warnings.

This is the second half of the "data-driven" promise: the first half is that adding capability is a YAML change ([templates.md](templates.md)); the second half is that the *quality* of capabilities is empirically tracked, not author-asserted.

Same shape as [gpu-intelligence.md](gpu-intelligence.md): collect → roll up → surface. Different signals, different consumers.

## What we accumulate

Per Run terminal event, the orchestrator emits a row to `s3://onrup/admin/template-stats/runs/<yyyy>/<mm>/<dd>/<hh>.parquet`:

```
template_id, template_version, model_id, gpu_class, dataset_format,
dataset_row_count, requested_overrides_hash,
outcome,                       # Succeeded | Failed | Cancelled
failure_kind,                  # null | oom | host_lost | dataset_runtime_error |
                               #   provisioning_exhausted | trainer_crashed | …
elapsed_seconds, cost_cents,
restart_count,                 # number of Lost-and-resume cycles
final_loss, final_throughput,
recorded_at
```

Per Pod hour boundary, the serve-orchestrator emits a parallel row to `s3://onrup/admin/template-stats/serving/<yyyy>/<mm>/<dd>/<hh>.parquet`:

```
inference_template_id, inference_template_version, model_id, gpu_class,
attached_deployment_count, peak_loras,
hourly_request_count, hourly_p50_latency_ms, hourly_p95_latency_ms,
hourly_429_rate, hourly_504_rate,
cold_starts, mean_cold_start_seconds,
recorded_at
```

Both prefixes are admin-bucket only. They contain no tenant prompts, no dataset content, no inference responses — only operational metadata. Storage discipline is the same as gpu-snapshots ([gpu-intelligence.md](gpu-intelligence.md)).

## Roll-ups

Recompactor (the same role that handles run logs and gpu snapshots, with a new prefix-specific config) folds raw rows into `template-stats/agg/<window>/<template_id>/<version>.parquet`:

```
template_id, version, window,        # window ∈ {day, week, month}
runs_started, runs_succeeded, runs_failed, runs_cancelled,
success_rate,
failure_kind_counts,                 # JSON map: {oom: 12, host_lost: 4, ...}
mean_minutes_per_1k_rows,            # data-driven ETA replacement
p50_minutes_per_1k_rows, p90_minutes_per_1k_rows,
mean_cost_cents_per_1k_rows,
restart_rate,
last_updated
```

A 1-row-per-(template, version, window) aggregate, queryable cheaply.

## Where it surfaces

### 1. Data-driven ETA in the Run launcher

The cost forecast endpoint ([gpu-intelligence.md](gpu-intelligence.md)) blends:
- The template author's `expected_minutes_per_1k_rows` (prior).
- The learning-loop's `p50_minutes_per_1k_rows` (likelihood).

Result: ETAs that drift toward observed reality. A template that authoring estimated 4 min/1k rows but actually averages 6 produces 6-min ETAs after enough runs.

Cold-start (no aggregate data yet) falls back to the author's prior. Smooth handover.

### 2. Failure-mode warnings

When a Run is being created, the launcher checks the aggregate for the chosen template at the proposed dataset size. If a failure kind is over a threshold, surface a warning in the UI:

> ⚠ This template has a 14% OOM rate on datasets over 50k rows. Consider the `qwen-7b-sft-qlora` template (3% OOM rate at the same size), or reduce `per_device_batch_size` to 2.

The warning is data-driven from `failure_kind_counts`. It's specific (which kind, which threshold, which suggested alternative) so it's actionable, not panicky. The "suggested alternative" comes from a small lookup we maintain in `templates/recommendations.yml` — when failure-kind X spikes for template A, suggest template B. Authoring discipline, not magic.

### 3. Default-template ranking (`learning_loop_bonus`)

[stack-selection.md](stack-selection.md) describes how the launcher picks a default template among compatible options. The score includes a learning-loop bonus computed from:

```
learning_loop_bonus(template, version) =
    success_rate_bonus(success_rate)        # +5 at 99%, 0 at 90%, -10 at 80%
  + recency_bonus(last_updated)             # zero if updated <30d ago, slight decay otherwise
  - eta_drift_penalty(author_eta, p50_eta)  # bigger drift from author's claim, bigger penalty
```

A template earns its default-pick status by being good in the field, not just at authoring.

### 4. Admin shell

`/admin/templates/<id>/<version>` page surfaces the aggregate: success-rate over time, failure-kind breakdown, ETA drift. Operators reading this can spot a degrading template (a base-image upgrade silently raised OOM rate, say) and demote it to `experimental` until fixed. Visibility makes ownership possible.

## The loop, end-to-end

```
Run/Deployment terminates
    │
    ▼  orchestrator emits a row
template-stats/runs/<yyyy>/<mm>/<dd>/<hh>.parquet
    │
    ▼  recompactor (hourly/daily)
template-stats/agg/<window>/<template_id>/<version>.parquet
    │
    ▼  read at decision time
┌────────────────────┬───────────────────┬───────────────────┐
│  /forecast/cost    │  Run launcher UI  │  default-template │
│  ETA blending      │  failure warnings │  ranking          │
└────────────────────┴───────────────────┴───────────────────┘
                                                     │
                                                     ▼
                                          new Runs use the same template
                                          (or a better one) → more data
```

It's the same prior-→-likelihood-→-decision loop the GPU forecaster runs, applied to template quality. Same crate (`onrup-forecast`) probably hosts both, with different feature sets.

## Cold-start (no data yet)

For a template that has never run:
- ETAs use the author's `expected_minutes_per_1k_rows` straight.
- Failure warnings: none.
- Default-template ranking: `learning_loop_bonus = 0`, so author-declared `status` and `recency_bonus` decide.

Cold-start lasts until ~30 Runs accumulate (configurable). Below that, statistics are too noisy to trust.

## What we never collect

- **Tenant prompts** during inference, or tenant dataset rows during training. We collect the operational metadata of the Run (counts, durations, outcomes, failure *kinds*). Not the content.
- **Tenant identifiers** in the rolled-up aggregates. Per-Run rows carry `tenant_id` for debugging, but the aggregate strips it.

The learning loop is about *templates*, not tenants. We never use a tenant's data to improve another tenant's outcome implicitly — only the platform-level fact "this template OOMs at this size" is shared.

## What we deliberately defer

- **Active recommendations during a Run.** The system warns at creation time but doesn't pause an in-progress Run because the aggregate just shifted. Mid-Run intervention is too high a blast radius for a young system.
- **A/B template variants.** Versions exist for reproducibility, not silent experimentation. We don't randomly route Runs across versions.
- **Tenant-private learning loops.** A future enterprise feature could give an org's runs a private aggregate that biases its own recommendations. Not at MVP.

## What to build first (in v0.2 alongside the serving plane)

1. The orchestrator's terminal-event emitter for both Run and Deployment paths.
2. The recompactor extension for the `template-stats/` prefix.
3. The aggregate-read in `/forecast/cost` (blends with the GPU forecaster output).
4. The Run launcher's failure-mode warning surface — this is mostly UI work after the aggregate exists.
5. The `learning_loop_bonus` integration into [stack-selection.md](stack-selection.md)'s default ranking.
6. The admin template-stats page.

The collection itself starts at v0.2 because that's when the failure modes get diverse enough to be interesting — v0.1 has one objective (training), one happy path, and the data is mostly "did the GPU come up and finish" rather than "is this template a good idea." Don't pre-build a learning loop without enough variety to learn from.
