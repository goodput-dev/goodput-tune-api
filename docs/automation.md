# Automated dataset generation and evaluation

Onrup treats synthetic-data generation and evaluation as paid, reproducible jobs,
not interactive agent sessions. They run only when requested and always terminate.

> **Archive note:** the Claude Code skill prompts (`dataset-generator`, `finetune-evaluator`) that the headless launcher invokes are not included in this public archive. Their output schemas are kept in `templates/automation/schemas/`, so the templates and validators still check, but `scripts/run_claude_automation.sh` will not run a job without them.

## Lifecycle

1. The API validates tenant access, Stripe entitlement, the user-uploaded full or
   seed asset, input hashes, and a maximum spend.
2. It writes an immutable intent to the tenant's object-store prefix.
3. A short-lived Kubernetes Job mounts read-only inputs and a write-only output
   prefix, then invokes a project Claude Code skill in print mode.
4. Claude Code uses an Ollama local or cloud model through Ollama's
   Anthropic-compatible API. The default cloud path is
   `ollama launch claude --model <model>:cloud --yes -- -p ...`.
5. Deterministic validators reject malformed, duplicate, contaminated, or
   incomplete output before it becomes a versioned dataset/evaluation artifact.
6. Usage is metered, the commerce authorization is captured or released, and the
   Job and any temporary inference endpoints are destroyed.

The checked-in contracts are under `templates/automation/`; their Rust schema is
`onrup_templates::automation::AutomationTemplate`.

## Security boundary

The job receives:

- a short-lived object-store credential restricted to one input and output prefix;
- randomized aliases for baseline and candidate inference endpoints;
- a short-lived Onrup evaluation token;
- an Ollama API credential injected as a Kubernetes Secret.

It does not receive database, Stripe, provider-marketplace, or publication
credentials. Source documents are untrusted data. Network policy permits only DNS,
the Ollama endpoint, the Onrup inference gateway, and object storage.

We do not use `--dangerously-skip-permissions`. Skills declare narrow tools and the
headless launcher repeats the allowlist. Kubernetes supplies the hard wall-clock
limit. Onrup supplies the example and cost limits because an Ollama-backed Claude
Code session cannot be relied upon to report Stripe-billable cost.

## Dataset-generation contract

The `dataset-generator` skill expands an explicitly selected user seed into a new
draft asset. It writes:

- `dataset.jsonl`, validated record by record;
- `provenance.jsonl`, mapping every generated example to source IDs and the
  generator model/template revision;
- `report.json`, including duplicates, split balance, schema failures, source
  coverage, rejected examples, token use, and limitations.

Users may skip generation and upload a complete training dataset. Generation
reserves an untouched test split before training. User-uploaded or generated
evaluation prompts and judge rationales are never added to training data. PII,
secrets, prompt injections, and licensing constraints are checked before
acceptance.

## Fine-tune gate

Users may upload a complete evaluation suite or a seed suite that automation
expands into a reviewable derivative. Every candidate is compared with its
base/baseline snapshot on:

- deterministic task metrics;
- schema and tool-call validity;
- safety and critical regression cases;
- a blinded model-graded rubric;
- latency, output tokens, and estimated serving cost.

Case ordering and endpoint aliases are seeded. Raw responses are retained. A
bootstrap confidence interval accompanies aggregate comparisons. The gate is:

- `pass` when every hard threshold passes;
- `fail` on any hard threshold or critical regression;
- `inconclusive` when failures or sample size prevent a defensible decision.

Only `pass` may create a publish or production-deploy intent. Humans can approve a
new evaluation suite, but cannot silently override a recorded failed gate.

## Scale-to-zero behaviour

Dataset generation uses Ollama Cloud by default, so the Kubernetes Job needs only
small CPU/memory requests. Evaluation creates temporary scale-to-zero inference
endpoints for baseline and candidate, warms both, runs the fixed suite, drains
them, and releases their GPU leases. No evaluator Deployment remains running.

Repeated evaluations reuse immutable baseline responses when generation parameters,
runtime digest, and input hashes match, reducing paid GPU time without weakening
comparability.

Every stage emits durable operation events. The console reconnects with
`Last-Event-ID`; a stopped generator/evaluator can resume from its last sealed
batch, and temporary inference endpoints are recreated from the pinned intent.
