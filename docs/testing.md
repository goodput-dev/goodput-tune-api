# Testing

onrup's test suite is split into three families by cost + isolation. All families share the same code paths the production system uses; nothing is mocked at the integration boundary that matters.

| Family | What it covers | Money | When it runs |
|---|---|---|---|
| **Unit** | pure-logic decisions (scoring, FSM transitions, regex parsers, label safety, scope checks, codec round-trips) | $0 | every `cargo test --workspace`, every CI push |
| **Local integration** | full agent + msgpack + Parquet rollup + DataFusion query against local Postgres + MinIO; 8 negative + security checks against a real `onrup api` server | $0 | `scripts/smoke_*.sh` locally; new `smoke-local` CI job |
| **Live (paid)** | real Vast.ai API + real Backblaze B2 — `list_offers` / `create_instance` / `destroy_instance` / round-trip Parquet | metered (cents) | only when you opt in via env gate |

## Quick recipes

### Unit tests — `cargo test`

```bash
cargo test --workspace --lib --bins
```

103 tests across 7 crates. Run on every push. Highlights:

- `crates/onrup-marketplaces` — offer scoring, `is_onrup_label`, GPU-class mapping
- `crates/onrup-storage` — every path builder starts with the right prefix, `scoped_key` rejects out-of-scope keys
- `crates/onrup-logpipe` — msgpack/zstd round-trip, hour/path layout
- `crates/onrup-api` — Ed25519 JWT round-trips for Session / ApiKey / Instance token types
- `crates/onrup` — `pick_offer`, janitor `reconcile`, billing diff, smoothing math, agent metric regex

### Local integration smokes — `./scripts/smoke_*.sh`

Pre-reqs (one-time):

```bash
brew install postgresql@16 minio/stable/minio
brew services start postgresql@16
createuser onrup && createdb -O onrup onrup
psql -d postgres -c "ALTER USER onrup WITH PASSWORD 'onrup';"
mkdir -p /tmp/onrup-minio
MINIO_ROOT_USER=onrup MINIO_ROOT_PASSWORD=onruplocal \
  minio server /tmp/onrup-minio --address :9000 &
```

Then:

```bash
./scripts/smoke_train.sh      # 60 s — full agent → MinIO → DataFusion cycle
./scripts/smoke_negative.sh   # 30 s — 8/8 negative + security checks
```

What `smoke_train.sh` proves end-to-end:
1. The `onrup-agent` Rust binary runs against a real heartbeat endpoint, ships msgpack-encoded log + metric shards to MinIO, transitions `instances.state` to `Drained` via terminal heartbeat.
2. `onrup log-rollup` consumes msgpack and produces hourly Parquet.
3. `onrup query` runs DataFusion against the rolled-up Parquet and returns the expected row count.

What `smoke_negative.sh` proves:
- G1 heartbeat without auth → 401
- G2 heartbeat with a session JWT → 401 (`wrong_token_type`)
- G3 cross-instance JWT (terminal + control) → 403
- G4 forged signature (wrong key) → 401
- G5 label-prefix unit (adapter refuses non-`onrup` create/destroy)
- G6 cross-tenant storage scope refusal
- G7 watcher stale-Live SQL finds the row + transitions to Lost
- G8 heartbeat for unknown instance id → 404

### Live (paid) — env-gated

The live tests live next to their non-live siblings under `#[ignore]` so a routine `cargo test` never spends money. Opt in with env vars:

```bash
# B2 + DataFusion (free read, very small writes — pennies)
ONRUP_TEST_S3=1 cargo test -p onrup-storage --test object_round_trip -- --ignored --nocapture
ONRUP_TEST_S3=1 cargo test -p onrup-logpipe --test rollup_e2e   -- --ignored --nocapture

# Vast.ai read-only probes (free)
ONRUP_TEST_VAST=1 cargo test -p onrup-marketplaces --test live_vast -- --ignored --nocapture

# Vast.ai full lifecycle (creates a real billable instance; ~$0.001/run)
ONRUP_TEST_VAST=1 ONRUP_TEST_VAST_SPEND=1 \
  cargo test -p onrup-marketplaces --test live_vast_smoke -- --ignored --nocapture
```

These read `S3_ENDPOINT` / `VAST_API_KEY` from your `.env`; no test-specific config.

### Live Unsloth fine-tuning end-to-end

`scripts/smoke_train_live.sh` orchestrates: pick the cheapest sm_80+ rentable offer → create instance with a `onrup-<ts>` label → poll B2 for `done.flag` (kill-switch at 15 min) → destroy via the adapter → verify weights present + credit delta within budget.

Pre-req (one-time): a built + pushed trainer image so the on-box doesn't pip-install Unsloth on every boot.

```bash
# Build + push the pinned image (Apple Silicon → linux/amd64 via buildx, ~20 min)
DOCKER_CONFIG=/tmp/onrup-docker-config \
  ./scripts/build_trainer_image.sh

# Run the smoke
WALL_CLOCK_BUDGET=900 ./scripts/smoke_train_live.sh
```

The image bakes a known-good dep set (`transformers==4.45.2 + trl==0.11.4 + accelerate==0.34.2 + peft==0.13.2 + datasets==3.0.1 + bitsandbytes==0.43.3 + unsloth==2024.10.7`). Skipping the bake-step and `pip install`-ing on every boot is what blocked seven earlier iterations; the `Dockerfile.trainer` comments capture the lessons.

Expected per run: ~3 minutes wall-clock, ~$0.005 spend on a $0.10/hr GPU.

## Cost ceilings

- **Single live run** ≤ $0.05 (kill-switch at 15 min wall-clock).
- **Cumulative across the suite** ≤ $0.50 per session (operator discipline; the script polls credit before/after).
- **Adapter-side hard limits** that hold even if a script bug fires `destroy_instance` on the wrong id:
  - `VastMarketplace::list_owned_instances` filters server-side responses to handles whose label starts with `onrup`. Non-onrup instances on the same account are invisible to every onrup role.
  - `VastMarketplace::destroy_instance` GETs the target's label first and refuses with `anyhow::bail!` if not `onrup`-prefixed.
  - `VastMarketplace::create_instance` refuses to create an instance whose `spec.label` doesn't start with `onrup`.
- **B2-side**: `onrup-storage::paths::BUCKET` is hard-coded to `"onrup"`. Cross-bucket access is structurally impossible from any binary in this workspace.

These guards have unit tests (`vast::tests::is_onrup_label_*`, `tenant::tests::cross_tenant_keys_dont_match`, `admin::tests::admin_prefix_*`) and are exercised in real conditions by the live smoke.

## Trainer image — known-good vs known-blocked

| Combination | Outcome | Notes |
|---|---|---|
| `pytorch/pytorch:2.4.0-cuda12.4-cudnn9-devel` + pip on boot, `trl<0.10` pinned | ❌ | `SFTTrainer` import fails on modern transformers |
| Same base + unsloth-only pip on boot | ❌ | `TrainingArguments` lazy import fails (likely accelerate missing) |
| Same base + `pip --force-reinstall` of transformers/trl/accelerate/peft | ❌ | torch wheel rebuild breaks CUDA bindings; "Unsloth cannot find any torch accelerator" |
| Same base + no force-reinstall + `import unsloth` AFTER transformers | ❌ | Unsloth monkey-patches no-op; same accelerator error |
| **Pre-baked image with pinned deps + unsloth-first import** | ✅ | What `Dockerfile.trainer` ships |
| Tesla V100 (sm_70) regardless of image | ❌ | bnb 4-bit kernels need sm_80+; filter via `compute_cap >= 800` |
| Vast `runtype: "ssh_direc"` regardless of image | ❌ | Vast silently skips onstart; use `"ssh"` |

## CI coverage

```
.github/workflows/ci.yml
├── build              — cargo build --workspace --all-targets
├── test               — cargo test --workspace --all-targets
├── lint               — fmt --check + clippy -D warnings
├── templates          — onrup templates check (validates seed YAML)
├── storage-integration — MinIO sidecar + the two B2-shaped --ignored tests
└── smoke-local        — Postgres + MinIO sidecars + the two smoke_*.sh
```

Live (paid) tests don't run in CI. Run them manually before tagging a release.

## How to add a new test

- **Pure logic** → unit test next to the code it exercises. No extra plumbing.
- **Object-storage round-trip** → drop a `#[tokio::test] #[ignore] async fn` into the relevant crate's `tests/` directory. Gate body with `if std::env::var("ONRUP_TEST_S3").as_deref() != Ok("1") { return; }`.
- **Vast read-only** → same as above, gate on `ONRUP_TEST_VAST=1`.
- **Vast paid** → additionally gate on `ONRUP_TEST_VAST_SPEND=1`; add a kill-switch via `tokio::spawn` that calls `destroy_instance` after a hard wall-clock; **always** label the created instance with the `onrup-` prefix.
- **Full FSM** → add a script under `scripts/smoke_*.sh` and wire it into the `smoke-local` CI job.

## Files that own the test surface

| Concern | Path |
|---|---|
| Local agent smoke | `scripts/smoke_train.sh` |
| Negative + security smoke | `scripts/smoke_negative.sh` |
| Live Vast Unsloth smoke | `scripts/smoke_train_live.sh` + `scripts/onstart_unsloth.sh` + `scripts/train_unsloth.py` + `scripts/_vast_create.py` |
| Vast probe (onstart sanity) | `scripts/smoke_probe.sh` + `scripts/onstart_probe.sh` |
| Pinned trainer image | `Dockerfile.trainer` + `scripts/build_trainer_image.sh` |
| Live Vast tests | `crates/onrup-marketplaces/tests/live_vast.rs` + `live_vast_smoke.rs` |
| Live B2 tests | `crates/onrup-storage/tests/object_round_trip.rs` + `crates/onrup-logpipe/tests/rollup_e2e.rs` |
| CI | `.github/workflows/ci.yml` |
