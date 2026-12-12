# v0.1 catalog

What onrup ships out of the box: GPU classes, models, training and inference templates, with concrete numbers from the seed YAML in `templates/seed/`. This document is the human-readable view of the same data the system loads at boot — `onrup catalog regen` (v0.2) emits this from the YAML so it never drifts.

For *why* these were picked, see [stack-selection.md](stack-selection.md). For per-template author rationale, read each template's `selection_rationale` field.

## At-a-glance

| | Count |
|--|--|
| GPU classes | 13 |
| Model families | 13 |
| Models | 43 |
| Training templates | 40 (36 stable, 4 experimental) |
| Inference templates | 8 |
| Onstart variants | 4 (`unsloth-sft`, `axolotl-sft`, `axolotl-qlora`, `trl-preference`) |
| Format adapters | 5 |

## Model families and tiers

| Family | Source | Sizes (B params) | License |
|--------|--------|------------------|---------|
| **SmolLM** | HuggingFace | 1.7, 3 | apache-2.0 |
| **Qwen3** | Alibaba | 0.6, 1.7, 4, 8, 14, 32; 30B-A3B (MoE) | apache-2.0 |
| **Llama** | Meta | 1, 3, 8, 70; Llama 4 Scout 109B (MoE) | llama 3.1/3.2/3.3/4 |
| **Mistral** | Mistral AI | 7, Nemo 12, Small 3 24 | apache-2.0 |
| **Phi** | Microsoft | mini (3.8), 14 | mit |
| **Gemma** | Google | 1, 4, 12, 27 | gemma |
| **DeepSeek** | DeepSeek (R1 distills) | Qwen-7, Llama-8 | apache-2.0 / llama 3.1 |
| **LFM2** | Liquid AI | 0.35, 0.7, 1.2, 2.6, 8 (MoE), 24 (MoE) | lfm-open |
| **Granite** | IBM | 3.0-2, 3.0-8, 4.1-8 | apache-2.0 |
| **gpt-oss** | OpenAI | 20 (MoE), 120 (MoE) | apache-2.0 |
| **Falcon** | TII | 1, 3, 7, 10 | tii-falcon-llm |
| **OLMo** | Allen Institute | 2-7, 3-7, 3-32 | apache-2.0 |

13 families × 6 size tiers (tiny / small / mid / mid-large / large / xl). Full per-model VRAM and runtime support in `templates/seed/models.yml`.

## GPU class catalog

GPU classes are **marketplace-agnostic** — a 4090 is a 4090 regardless of which marketplace fulfilled the offer. Live prices fluctuate; what's in the seed is the *typical* cheapest-marketplace price for ETA/cost previews. The matcher reads the actual offer dph from every configured marketplace at selection time and picks the cheapest acceptable. See [marketplaces.md](marketplaces.md) for the abstraction; hard-floor scoring is in [gpu-availability.md](gpu-availability.md).

| Class | VRAM | Typical $/h | Best for |
|-------|------|-------------|----------|
| `rtx-3080-12g` | 12 | 0.07 | Tiny SFT (≤2 B), tiny serving |
| `rtx-4000-ada-20g` | 20 | 0.07 | Tiny inference, low-power |
| `l4-24g` | 24 | 0.13 | Inference-tuned 24 GB |
| `rtx-3090-24g` | 24 | 0.17 | **Budget QLoRA workhorse**, 7-8 B QLoRA |
| `rtx-4090-24g` | 24 | 0.29 | **Mainstream sweet spot**, 4-8 B LoRA, multi-LoRA serving |
| `a40-48g` | 48 | 0.32 | Mid-tier 12-14 B LoRA, DPO with reference |
| `rtx-6000-ada-48g` | 48 | 0.47 | High-end Ada workstation, 24 B QLoRA |
| `l40s-48g` | 48 | 0.60 | Newer 48 GB datacenter, multi-LoRA serving |
| `a6000-48g` | 48 | 0.50 | Plentiful 48 GB datacenter |
| `a100-40g` | 40 | 0.90 | Datacenter staple, no fp8 |
| `a100-80g` | 80 | 1.29 | **70 B QLoRA**, 32 B LoRA |
| `h100-80g` | 80 | 1.99 | Premium training/serving, fp8 |
| `h200-141g` | 141 | 3.50 | MoE, very long context |

## Training templates (40 total)

All templates carry a mandatory `selection_rationale` ≥ 50 chars explaining why this runtime + GPU pair was chosen ([stack-selection.md](stack-selection.md)).

### SFT LoRA fast (12 templates) — the mainstream tier

Runtime: unsloth. fp16 base + LoRA adapter. Single GPU.

| Template | Model | GPU class | min/1k rows |
|----------|-------|-----------|-------------|
| `smollm2-1.7b-sft-lora-tiny` | SmolLM2 1.7B | RTX 3090 24 GB | 1.5 |
| `qwen3-0.6b-sft-lora-tiny` | Qwen3 0.6B | RTX 3080 12 GB | 1 |
| `qwen3-1.7b-sft-lora-tiny` | Qwen3 1.7B | RTX 3090 24 GB | 1.5 |
| `qwen3-4b-sft-lora-fast` | Qwen3 4B | RTX 4090 24 GB | 2.5 |
| `qwen3-8b-sft-lora-fast` | Qwen3 8B | RTX 4090 24 GB | 4 |
| `qwen3-14b-sft-lora-mid` | Qwen3 14B | A40 48 GB | 7 |
| `llama-3.2-3b-sft-lora-fast` | Llama 3.2 3B | RTX 4090 24 GB | 2 |
| `llama-3.1-8b-sft-lora-fast` | Llama 3.1 8B | RTX 4090 24 GB | 4 |
| `mistral-7b-sft-lora-fast` | Mistral 7B | RTX 4090 24 GB | 4 |
| `phi-4-14b-sft-lora-mid` | Phi-4 14B | A40 48 GB | 7 |
| `gemma-3-4b-sft-lora-fast` | Gemma 3 4B | RTX 4090 24 GB | 2.5 |
| `gemma-3-12b-sft-lora-mid` | Gemma 3 12B | A40 48 GB | 6 |

### SFT QLoRA cheap (7 templates) — bigger models, smaller GPU

Runtime: unsloth. 4-bit base + LoRA adapter.

| Template | Model | GPU class | min/1k rows |
|----------|-------|-----------|-------------|
| `llama-3.1-8b-sft-qlora-cheap` | Llama 3.1 8B | RTX 3090 24 GB | 6 |
| `mistral-7b-sft-qlora-cheap` | Mistral 7B | RTX 3090 24 GB | 6 |
| `phi-4-14b-sft-qlora-cheap` | Phi-4 14B | RTX 3090 24 GB | 11 |
| `mistral-nemo-12b-sft-qlora-cheap` | Mistral Nemo 12B | RTX 3090 24 GB | 9 |
| `mistral-small-3-24b-sft-qlora-mid` | Mistral Small 3 24B | RTX 6000 Ada 48 GB | 14 |
| `gemma-3-27b-sft-qlora-large` | Gemma 3 27B | A100 80 GB | 16 |
| `qwen3-32b-sft-qlora-large` | Qwen3 32B | A100 80 GB | 18 |

### SFT Full (3 templates) — research / adapter-free

Runtime: axolotl + Liger. Full-weight finetuning.

| Template | Model | GPU class | min/1k rows |
|----------|-------|-----------|-------------|
| `smollm2-1.7b-sft-full` | SmolLM2 1.7B | RTX 4090 24 GB | 6 |
| `qwen3-1.7b-sft-full` | Qwen3 1.7B | RTX 4090 24 GB | 6 |
| `llama-3.2-3b-sft-full` | Llama 3.2 3B | A40 48 GB | 12 |

### DPO LoRA (3 templates) — preference tuning

Runtime: TRL. Policy + reference both in VRAM.

| Template | Model | GPU class | min/1k pairs |
|----------|-------|-----------|--------------|
| `qwen3-8b-dpo-lora` | Qwen3 8B | A40 48 GB | 12 |
| `llama-3.1-8b-dpo-lora` | Llama 3.1 8B | A40 48 GB | 12 |
| `mistral-7b-dpo-lora` | Mistral 7B | A40 48 GB | 12 |

### GRPO LoRA (2 templates) — reasoning RL

Runtime: TRL via unsloth's accelerated GRPO path (~80% less VRAM than HF baseline).

| Template | Model | GPU class | min/1k prompts |
|----------|-------|-----------|----------------|
| `qwen3-8b-grpo-reasoning` | Qwen3 8B | RTX 4090 24 GB | 30 |
| `llama-3.1-8b-grpo-reasoning` | Llama 3.1 8B | RTX 4090 24 GB | 30 |

### Locked-in additions (5 templates)

The aspirational tier and reasoning distills.

| Template | Model | GPU class | Status |
|----------|-------|-----------|--------|
| `llama-3.3-70b-sft-qlora-xl` | Llama 3.3 70B | A100 80 GB | stable |
| `deepseek-r1-distill-qwen-7b-sft-lora-fast` | DeepSeek-R1-Distill-Qwen 7B | RTX 4090 24 GB | stable |
| `deepseek-r1-distill-llama-8b-sft-lora-fast` | DeepSeek-R1-Distill-Llama 8B | RTX 4090 24 GB | stable |
| `qwen3-30b-a3b-sft-qlora-experimental` | Qwen3 30B-A3B (MoE) | RTX 6000 Ada 48 GB | **experimental** |
| `llama-4-scout-sft-qlora-experimental` | Llama 4 Scout 109B (MoE) | A100 80 GB | **experimental** (axolotl) |

### Family-expansion additions (8 templates)

The newer / less-mainstream families.

| Template | Model | GPU class | Status |
|----------|-------|-----------|--------|
| `lfm2-1.2b-sft-lora-tiny` | LFM2 1.2B | RTX 3080 12 GB | stable (axolotl) |
| `lfm2-2.6b-sft-lora-fast` | LFM2 2.6B | RTX 4090 24 GB | stable (axolotl) |
| `lfm2-8b-moe-sft-qlora-experimental` | LFM2 8B-A1B (MoE) | RTX 4090 24 GB | **experimental** |
| `granite-3.0-2b-sft-lora-tiny` | Granite 3.0 2B | RTX 3090 24 GB | stable |
| `granite-3.0-8b-sft-lora-fast` | Granite 3.0 8B | RTX 4090 24 GB | stable |
| `gpt-oss-20b-sft-qlora-experimental` | gpt-oss 20B (MoE) | RTX 6000 Ada 48 GB | **experimental** |
| `falcon-3-7b-sft-lora-fast` | Falcon 3 7B | RTX 4090 24 GB | stable |
| `olmo-3-7b-sft-lora-fast` | OLMo 3 7B | RTX 4090 24 GB | stable |

## Inference templates (8 total)

Designed at v0.1; the orchestrator that uses them ships in v0.2 ([roadmap.md](roadmap.md)).

| Template | Base | GPU class | Max LoRAs |
|----------|------|-----------|-----------|
| `qwen3-8b-vllm-single-lora` | Qwen3 8B | RTX 4090 24 GB | 1 |
| `llama-3.1-8b-vllm-single-lora` | Llama 3.1 8B | RTX 4090 24 GB | 1 |
| `mistral-7b-vllm-single-lora` | Mistral 7B | RTX 4090 24 GB | 1 |
| `phi-4-14b-vllm-single-lora` | Phi-4 14B | A40 48 GB | 1 |
| `qwen3-8b-vllm-multi-lora-24g` | Qwen3 8B | RTX 4090 24 GB | **8** |
| `qwen3-8b-vllm-multi-lora-48g` | Qwen3 8B | L40S 48 GB | **16** |
| `mistral-small-3-24b-vllm-large` | Mistral Small 3 24B | A100 80 GB | 4 |
| `qwen3-8b-sglang-structured` | Qwen3 8B | RTX 4090 24 GB | 1 (structured-output specialist) |

Multi-LoRA pods are tenant-scoped at v0.2 ([serving.md](serving.md)) — multiple of *the same tenant's* deployments share a pod for cost savings; cross-tenant Shared Tier deferred to v0.5.

## What's not in v0.1

Cleanly deferred:

- **Multimodal** (Gemma 3 4B+ vision, Mistral Small 3.1, Llama 4 native): different dataset format, different training stack. v0.4 ([roadmap.md](roadmap.md)).
- **Cross-tenant Shared Tier** (`tenant_0` opt-in serving pool): v0.5.
- **PPO + custom reward models**: v0.4 (the GRPO entries cover the simpler case).
- **Code-specialist templates**: tenants finetune Qwen3 / DeepSeek-distills on code datasets and it works — no template-level speciality needed.
- **Unsloth runtime for LFM2**: pending unsloth's hybrid-architecture support landing. Templates v2 will swap runtime when verified.

## Sources

The templates' hyperparameters and VRAM math come from:

- [Unsloth model catalog](https://unsloth.ai/docs/get-started/unsloth-model-catalog) — current supported list.
- [Unsloth Phi-4](https://unsloth.ai/blog/phi4), [Unsloth Gemma 3](https://unsloth.ai/blog/gemma3), [Unsloth Mistral Small 3.1](https://www.unsloth.ai/blog/mistral-small-3.1), [Unsloth R1 reasoning (GRPO)](https://unsloth.ai/blog/r1-reasoning).
- [Qwen3 release](https://qwenlm.github.io/blog/qwen3/), [Llama 4 release](https://huggingface.co/blog/llama4-release), [Phi-4](https://www.microsoft.com/en-us/research/articles/phi-reasoning-once-again-redefining-what-is-possible-with-small-and-efficient-ai/), [Gemma 3](https://huggingface.co/blog/gemma3).
- [Mistral Small 3](https://mistral.ai/news/mistral-small-3), [Mistral NeMo](https://mistral.ai/news/mistral-nemo).
- [DeepSeek-R1](https://huggingface.co/deepseek-ai/DeepSeek-R1), [SmolLM repo](https://github.com/huggingface/smollm).
- [LFM2 (Liquid AI)](https://www.liquid.ai/blog/liquid-foundation-models-v2-our-second-series-of-generative-ai-models), [LFM2 technical report](https://arxiv.org/abs/2511.23404).
- [IBM Granite 3.0](https://www.ibm.com/new/announcements/ibm-granite-3-0-open-state-of-the-art-enterprise-models), [Granite 4.1](https://research.ibm.com/blog/granite-4-1-ai-foundation-models).
- [OpenAI gpt-oss](https://openai.com/index/introducing-gpt-oss/).
- [Falcon 3](https://falcon-lm.github.io/blog/falcon-3/), [OLMo 3](https://allenai.org/blog/olmo3).
- [vLLM LoRA docs](https://docs.vllm.ai/en/latest/features/lora/), [Vast.ai pricing](https://vast.ai/pricing).
