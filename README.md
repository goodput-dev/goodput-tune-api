<div align="center">

# goodput-tune-api

**Fine-tune, evaluate and serve open models on ephemeral GPUs, with object storage as the source of truth.**

[![CI](https://github.com/goodput-dev/goodput-tune-api/actions/workflows/ci.yml/badge.svg)](https://github.com/goodput-dev/goodput-tune-api/actions/workflows/ci.yml)
[![Licence: Apache-2.0](https://img.shields.io/badge/licence-Apache--2.0-blue)](LICENSE)

[Website](https://goodput.dev) · [Docs](docs/architecture.md) · [Quickstart](#quickstart-in-60-seconds) · [Part of Goodput](https://github.com/goodput-dev)

</div>

> **goodput-tune-api is an earlier Goodput project.** Its datasets, uploads, fine-tuning runs and operations APIs are being carried into the Goodput API ([api-goodput-dev](https://github.com/goodput-dev/api-goodput-dev)); this repository is kept as an archive. Its siblings are [goodput-tune-console](https://github.com/goodput-dev/goodput-tune-console) and [goodput-tune-www](https://github.com/goodput-dev/goodput-tune-www).
>
> The repository is archived and not under active development. The code keeps the project's working name, **Onrup**: the `onrup*` crates, the `onrup` binary and the `ONRUP_*` environment variables are left as they are, because the code is being ported into api-goodput-dev rather than developed further here. Domains in the docs and manifests (`onrup.com`) describe the original design and are not live Goodput endpoints.

goodput-tune-api (working name Onrup) is the API and control plane for fine-tuning, automated evaluation and blended or custom inference on short-lived GPU compute: datasets and uploads, fine-tuning runs, and an append-only operation log streamed over SSE.

## Why goodput-tune-api

- **Pay for GPUs only while work exists.** Vast.ai and compatible marketplaces supply GPUs per run; Kubernetes runs only the stateless API and short-lived control jobs.
- **Keep the record in object storage.** Datasets, manifests, checkpoints, weights, logs, evaluations and workload events live in S3-compatible storage; PostgreSQL holds only identity and commerce projections.
- **Watch a run without polling.** Operations append events to the object store and replay them from a cursor, so `/v1/operations/:id/stream` resumes cleanly after a disconnect.
- **Choose the training runtime per template.** Unsloth, Axolotl and TRL are all first-class, behind declarative, validated YAML templates.

## Quickstart in 60 seconds

You need a stable Rust toolchain (1.91.1 or newer; `rust-toolchain.toml` selects stable) and, for the integration tests, Docker.

```bash
git clone https://github.com/goodput-dev/goodput-tune-api && cd goodput-tune-api
cargo run --quiet -p onrup -- templates check    # validate every shipped template
cargo run --quiet -p onrup -- templates list     # show the training + inference catalogue
cargo test --workspace --all-targets             # unit and offline tests, no services needed
```

`templates check` prints:

```text
onrup templates check
  ✓ seeds/         6 files OK   (gpu_classes, models, scoring, pricing, format_adapters, marketplaces)
  ✓ training/     40 templates  (36 stable, 4 experimental)
  ✓ inference/     8 templates
  ✓ onstart/       4 variants
  ✓ cross-references all resolve
  ✓ VRAM-fit sanity: every template's min_vram fits its gpu_class
  ✓ selection_rationale: every template ≥ 50 chars
All 58 files OK.
```

To run the API itself against local Postgres and MinIO, follow [docs/QUICKSTART.md](docs/QUICKSTART.md) (it uses [`just`](https://github.com/casey/just) recipes from the `justfile`, starting with `just bootstrap` and `just api`).

## Features

| Area | What exists today | Where |
|---|---|---|
| API | Axum service under `/v1` (auth, keys, datasets, uploads, runs, operations, billing), `/internal` for instance agents, `/webhooks/stripe` | `crates/onrup-api` |
| Control plane | Role-based binary: `api`, migrations and seeding, marketplace poller, janitors, storage probe, templates | `crates/onrup` |
| GPU agent | Provider-side agent: heartbeats, trainer output parsing, run progress | `crates/onrup-agent` |
| Storage | S3 path layout, conditional writes, multipart reclaim, append-only event log | `crates/onrup-storage` |
| Logs and analytics | msgpack + zstd log shipping, Parquet rollups, DataFusion queries | `crates/onrup-logpipe`, `crates/onrup-query` |
| Marketplaces | Vast.ai adapter, offer scoring, GPU-class mapping | `crates/onrup-marketplaces` |
| Templates | Training, inference and automation contracts with a checker | `crates/onrup-templates`, `templates/` |
| Identity and commerce | Postgres schema (tenants, API keys, Stripe projections) via SQLx migrations | `crates/onrup-db` |
| Automation | Declarative, validated job contracts for dataset generation and fine-tune evaluation (`templates/automation/`); the skill prompts are not part of this archive | [docs/automation.md](docs/automation.md) |

This is pre-MVP software. Some legacy prototype paths still violate the target PostgreSQL boundary; they are kept only so the current smoke tests run while workload state moves to object storage.

### Roadmap

The CLI design in [docs/cli.md](docs/cli.md) is not implemented here. After the port it is expected to fold into the `goodput` CLI rather than ship as a separate `onrup-cli`.

## How it fits

This project's APIs are being carried into the Goodput API. The open-source Goodput tools:

| tool | what it does |
|---|---|
| **[ultrallm](https://github.com/goodput-dev/ultrallm)** | Run every LLM provider behind one gateway your security team will approve. |
| **[LMStore](https://github.com/goodput-dev/lmstore)** | Store every trace over OTLP and query it with **LMQL**. |
| **[simllm](https://github.com/goodput-dev/simllm)** | Test your LLM stack without paying for tokens. |
| **[lmdistill](https://github.com/goodput-dev/lmdistill)** | Find workloads worth distilling, train a student and check it before it ships. |
| **[route-switch](https://github.com/goodput-dev/route-switch)** | Route across providers with prompt optimisation and per-route analytics. |
| **[goodput](https://github.com/goodput-dev/goodput)** | Drive Goodput from your terminal or scripts. |

This project's fine-tuning and serving runs are the hosting side of the distillation flow that lmdistill researches; once ported, they become api-goodput-dev's training and hosting orchestration.

## Development

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
cargo run --quiet -p onrup -- templates check
```

The storage integration tests are `#[ignore]`d by default and need MinIO; the CI workflow (`.github/workflows/ci.yml`) shows how to start it and run them, along with the Postgres-backed smoke scripts in `scripts/`. See [docs/testing.md](docs/testing.md).

## Docs

- [docs/architecture.md](docs/architecture.md): architecture and the PostgreSQL / object-storage boundary
- [docs/api.md](docs/api.md): API contract; [docs/cli.md](docs/cli.md): CLI design
- [docs/local-dev.md](docs/local-dev.md), [docs/deployment.md](docs/deployment.md), [deploy/k8s/README.md](deploy/k8s/README.md)

## Contributing, security, licence

This repository is an archive, so new features go into api-goodput-dev rather than here. Report security issues privately to the Goodput team, not in a public issue.

Apache-2.0. © Goodput. See [LICENSE](LICENSE).
