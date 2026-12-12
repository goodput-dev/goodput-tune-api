# Local dev

Run the entire control plane on your laptop, point it at a real GPU rental account, and finetune a small model end-to-end.

The pattern is the product, so local dev *does* hit a real GPU rental marketplace. The only thing we mock is object storage (MinIO instead of Hetzner). Postgres is real. Stripe runs in test mode.

## Prerequisites

- **Rust** ≥ 1.75 (we use stable). `rustup default stable`.
- **Docker** + **docker-compose** (Postgres, MinIO).
- **Node** ≥ 20 (for the UI dev server).
- **A real GPU rental account** with API key. Local dev runs against the live marketplace; offers cost a few cents to validate the flow.
- **HF token** with read scope (for pulling base model weights).
- **Stripe account** in test mode (top-up flow).

## One-time setup

```bash
git clone https://github.com/goodput-dev/goodput-tune-api && cd goodput-tune-api

# Secrets in .env (gitignored)
cp .env.example .env
$EDITOR .env
# Fill: VAST_API_KEY, HF_TOKEN, STRIPE_SECRET_KEY (test), STRIPE_WEBHOOK_SECRET (test)

# Bring up Postgres + MinIO
docker compose up -d

# Bootstrap MinIO buckets and policies
./scripts/minio-bootstrap.sh
# creates: single `onrup` bucket with admin/ + tenants/<tenant_id>/ prefixes

# Run migrations
cargo run --bin onrup -- db migrate

# Seed catalogs (models, gpu_classes, format_adapters, pricing, scoring)
cargo run --bin onrup -- db seed

# Validate templates
cargo run --bin onrup -- templates check
```

`.env.example` should make every required key obvious; missing-env-var failures at startup name the variable.

## Run it

Two processes is enough:

```bash
# Terminal 1: control plane (all roles in one process via tokio tasks)
cargo run --release --bin onrup -- all-in-one

# Terminal 2: UI dev server with HMR
cd web && pnpm dev
```

`http://localhost:8080` — UI.
`http://localhost:8080/api/v1/...` — API (proxied through the UI dev server).

A third terminal for Stripe webhooks if you're testing top-ups:
```bash
stripe listen --forward-to localhost:8080/v1/internal/stripe/webhook
```

## Default admin login

On first boot, `all-in-one` seeds an admin tenant `admin@local`. The startup log prints:

```
─────── Default admin created ───────
Email:   admin@local
Quick log-in URL: http://localhost:8080/dev/login (DEV ONLY)
─────────────────────────────────────
```

Visit the dev-login URL, type `admin@local`, get logged in. No magic-link round-trip needed locally.

The `/dev/login` endpoint exists only when `ONRUP_ENV=local` and refuses to register routes in any other environment.

## A first finetune end-to-end

Goal: a 100-row Qwen-2.5-0.5B SFT smoke run against the real GPU rental marketplace. Should cost ~$0.05 and take ~5 minutes.

1. **Top up $5 in test mode.**
   Billing screen → Top up → Stripe test card `4242 4242 4242 4242`, any future date, any CVC. Balance goes to $5.

2. **Upload a tiny dataset.**
   Datasets → Upload. Pick `examples/datasets/tiny-sft.jsonl` from the repo (already in ShareGPT format). Validation runs (judge passes), formats become `sft-chatml`.

3. **Launch a Run.**
   Models → Qwen-2.5-0.5B → "Quick SFT · LoRA · 1×8GB · cheap" template. Pick the dataset. Cost preview: ~$0.05, ETA ~4 min. Submit.

4. **Watch it.**
   Run detail screen. State progresses Validating → Queued → Matching → Provisioning → Training. Logs stream live. Loss chart populates. Cost meter ticks.

5. **Succeeded.**
   Weights download link appears. Verify the file at `s3://onrup/tenants/<tenant>/runs/<id>/weights/final/` via `mc ls localhost-minio/onrup-<tenant>/runs/<id>/weights/final/`.

If this works once, the rest of the system is iteration. If it fails, the failure mode (which state, which heartbeat, which destroy path) is the most important debugging session of the project.

## Common breakage and what to do

### "No offers passed hard floors"
The marketplace's available offers don't satisfy `scoring.yml`'s floors at this moment. Check `onrup templates check --strict` — the floors might be unrealistic for the dataset's hour. Loosen `scoring.yml` temporarily for development; tighten before prod.

### "Janitor destroyed my instance"
You stopped the control plane mid-Run. The instance went orphan; the janitor noticed in 5 minutes and destroyed it. This is **correct behaviour** — verify the rental marketplace instance is gone. The ledger reservation should be voided; check the audit log.

### "Stripe webhook not arriving"
Ensure `stripe listen` is running in a third terminal and the printed webhook signing secret matches `.env`'s `STRIPE_WEBHOOK_SECRET`. The webhook handler logs at info on receive.

### "Heartbeat lost but agent is fine"
Likely the docker-compose Postgres restarted while the agent was running. The control plane's `last_heartbeat_at` updates require a live DB. Check Postgres uptime; the agent will resume reporting once the API is back.

## Daily-loop knobs

- `ONRUP_LOG=debug,sqlx=warn,hyper=warn` for verbose without database query noise.
- `ONRUP_VAST_POLLER_INTERVAL=300` to slow the poller in dev (default 60s adds rental API noise to your log).
- `ONRUP_JANITOR_INTERVAL=60` to test cleanup paths faster.
- `ONRUP_MAX_LIFETIME_SECONDS_DEFAULT=900` to keep accidental runaway training cheap (15 min instead of 24 h).

## Resetting state

```bash
docker compose down -v        # Postgres + MinIO data wiped
docker compose up -d
./scripts/minio-bootstrap.sh
cargo run --bin onrup -- db migrate
cargo run --bin onrup -- db seed
```

Any rented instances during the corrupted dev session — the janitor on next startup will list them and destroy any orphans (the instances row is gone from DB, so they're orphans by definition).

## What's not covered locally

- **Multi-region object storage** (v0.4) — single MinIO instance is fine.
- **Email delivery** — magic-link emails console-print rather than send.
- **PDF statement generation** — JSON only locally unless you run `weasyprint`'s container.
- **Production-scale poller cadence** — the default is fine for one developer; production runs faster.

## What to build first

If you're touching local dev itself:

1. The `minio-bootstrap.sh` script + `db migrate/seed` subcommands are the smallest piece that has to exist for a clean checkout to work.
2. The `examples/datasets/tiny-sft.jsonl` fixture (small enough to pass the LLM judge, big enough to actually train).
3. A `templates/training/qwen-0.5b-sft-lora-cheap.yml` aimed at the cheapest GPU class — local-dev loops should be cents, not dollars.
4. Documentation for "what to look at when it breaks" — debugging local is most of the value, since cloud is hard to reproduce.
