# Stack selection

*Why* a template uses unsloth and not axolotl. *Why* an inference template picks vLLM and not SGLang. *How* the system decides which template to recommend when several apply.

This is the doc that prevents stack choice from being folk knowledge. Every template author writes a `selection_rationale` field; this doc gives them the matrix to author against. Operators reading the catalog should be able to answer "why does the v0.2 catalog look like this?" without rummaging through PR history.

The user never reads this. The runtime names live entirely inside templates ([templates.md](templates.md)).

## The two questions

1. **At template-authoring time**: given a model + objective + GPU class, *which runtime do I pick*?
2. **At Run-creation time**: when several templates apply, *which one do we default to*?

Different problems, different answers.

## Authoring: training-runtime trade-off matrix

The four training runtimes we support. New runtimes added by editing this matrix and shipping a template that uses them.

| | **axolotl** | **unsloth** | **TRL** |
|--|------------|-------------|---------|
| **Strength** | Most flexible config. Wide model coverage. Reference-style codebase. | Fastest SFT for one GPU. Memory-efficient. Liger Kernel integration. | Canonical RLHF: DPO, GRPO, PPO. Rich preference-data tooling. |
| **Best for** | Arbitrary architectures, multi-GPU, full finetuning, anything off the beaten path. | Single-GPU LoRA / QLoRA SFT on common families (Llama, Qwen, Mistral, Phi). | Any RL objective. Can do SFT but not as fast as unsloth. |
| **GPU class fit** | 1× to N× | 1× (intentionally) | 1× to N× |
| **Quirk** | Heavier image, slower cold-start on the box. | Narrow model coverage; if it doesn't list your model, fall back to axolotl. | Different config style than the other two; templates author once, override little. |
| **Use it when** | Multi-GPU training, full finetune, model unsupported by unsloth, weird adapter strategy. | Single-GPU LoRA SFT on a supported model. **Default for the v0.1 SFT catalog.** | Any DPO / GRPO / PPO objective. **Default for v0.1 RL catalog.** |

`Liger Kernel` and `FlashAttention` are not separate runtimes — they're optimisations the unsloth and axolotl onstart variants enable when applicable. We don't expose a "Liger template"; we say "fast SFT" and let the variant pick.

### Quick decision tree

```
objective?
├── sft
│   ├── single GPU + model in unsloth's coverage  → unsloth   (fastest, cheapest)
│   ├── multi GPU                                  → axolotl
│   ├── full finetune (no LoRA)                    → axolotl
│   └── model not in unsloth's coverage            → axolotl   (fallback)
├── dpo                                            → TRL
├── grpo                                           → TRL
└── ppo (v0.4+)                                    → TRL
```

Templates that pick a runtime against this matrix should restate the choice in `selection_rationale`. The decision tree is the operator-side reasoning; the rationale is the per-template artefact future-you reads when re-authoring.

## Authoring: serving-runtime trade-off matrix

Two serving runtimes. v0.2 catalog leans heavily on vLLM; SGLang is there for the cases it's better at.

| | **vLLM** | **SGLang** |
|--|---------|------------|
| **Strength** | Throughput. Mature multi-LoRA serving (v0.4+). Wide adoption, fast updates. | Structured-generation features (constrained decoding, JSON mode). RadixAttention for repeated-prefix workloads. |
| **Best for** | Open-ended chat/completion. Multi-LoRA pods. **Default.** | Workloads with heavy structured output (JSON schema, regex-constrained), agent-style with many shared-prefix calls. |
| **Quirk** | Cold-start dominated by KV cache warm-up. | Smaller community than vLLM; sharp edges on bleeding-edge model families. |
| **Use it when** | Anything that doesn't have a strong reason to use SGLang. | A tenant explicitly needs structured generation or repeated-prefix optimisation. |

We don't expose runtime choice to tenants. The Inference Template picks. SGLang templates exist for the structured-generation case; vLLM is the default for everything else.

## Authoring: the `selection_rationale` field

Every template in `templates/training/` and `templates/inference/` carries this field. Example:

```yaml
id: qwen-7b-sft-lora-fast
runtime: unsloth
selection_rationale: |
  Single-GPU SFT on Qwen-2.5-7B (which is in unsloth's supported list).
  Picked unsloth over axolotl for ~2× throughput on 24GB GPUs and lower
  memory headroom. Liger Kernel enabled by the onstart variant.
  Falls back to axolotl-equivalent template `qwen-7b-sft-lora-flex` for
  multi-GPU runs.
```

Validation (`onrup templates check`) requires the field to be non-empty and at least 50 characters. Catches drive-by template additions that don't justify themselves.

The rationale is **not** shown to tenants. It's for template authors and operators reviewing the catalog.

## Selection at Run-creation time

Multiple templates can apply to a `(model, objective)` pair: one fast/single-GPU, one flexible/multi-GPU, one experimental. The UI's Models screen shows them all; the Run launcher picks a default.

The default is the one that maximises this score:

```
score = base_score(template)
      + status_bonus            // stable=+10, experimental=-5, deprecated=-100
      + recency_bonus           // newer template version slightly preferred
      + learning_loop_bonus     // see learning-loop.md
```

`learning_loop_bonus` is the data-driven part: per-`(template_id, version)`, the system tracks success rate, OOM rate, and ETA accuracy, and bumps the score up or down accordingly. A template with a 99% success rate and tight ETA outranks one with 85% even if both are `stable`. Detail in [learning-loop.md](learning-loop.md).

Tenants always see all `stable` templates ranked by score. The top one is pre-selected; the others are one click away. `experimental` is hidden behind an "Advanced" toggle.

## Shipping a new runtime

When (not if) we want to add e.g. a new training library:

1. Update this doc's matrix with the new runtime's strengths/quirks.
2. Add an `onstart_variant` template under `templates/onstart/`.
3. Author at least one `templates/training/*.yml` that uses it, with a strong `selection_rationale` justifying the addition.
4. Register the runtime string in `onrup-core::runtime_kind` so `onrup templates check` accepts it.
5. Smoke test in CI on a known-good fixture.

That's it — no orchestrator code change, no FSM change. The runtime is an opaque label inside the template; the orchestrator materialises the right onstart variant based on it. Adding capabilities without code is the whole point.

## What we deliberately do not do

- **Auto-pick runtimes server-side per-Run.** The template-author's choice is fixed at template-author time. We don't dynamically swap unsloth for axolotl mid-Run based on observed load — too many ways for that to silently change outcomes.
- **Expose runtime knobs in the API.** The closest thing is the `overridable` array within a template, which is a curated set of hyperparameters per template — not a free-form runtime config.
- **Allow tenant-authored templates at MVP.** Templates ship with the platform; tenants can override fields in `overridable`. v0.4+ might consider a tenant-template extension, gated.

## What to build first

1. The `selection_rationale` field validation in `onrup templates check`.
2. The default-template selection logic in the Run launcher (calls `learning_loop_bonus` once that's online; `0` until then).
3. This doc as the operator-facing reference. Keep it terse and updated when runtimes change.
