# onrup dev shortcuts. Run `just` to list.
# Requires: cargo, docker, just (https://github.com/casey/just).

set dotenv-load := true

# Default: list available recipes.
default:
    @just --list

# ─── Container lifecycle ──────────────────────────────────────────────────────

# Bring up Postgres + MinIO.
up:
    docker compose up -d

# Stop containers (keep volumes).
down:
    docker compose down

# Wipe everything (including volumes) and start fresh.
nuke:
    docker compose down -v

# ─── Build / test ────────────────────────────────────────────────────────────

build:
    cargo build --workspace

build-release:
    cargo build --workspace --release

test:
    cargo test --workspace --all-targets

# Tests + offline tests; CI runs this.
test-all:
    cargo test --workspace --all-targets --all-features

lint:
    cargo clippy --workspace --all-targets -- -D warnings
    cargo fmt --all --check

fix:
    cargo clippy --workspace --all-targets --fix --allow-dirty --allow-staged
    cargo fmt --all

# ─── Templates ────────────────────────────────────────────────────────────────

check-templates:
    cargo run --quiet -p onrup -- templates check

list-templates:
    cargo run --quiet -p onrup -- templates list

# ─── DB lifecycle ─────────────────────────────────────────────────────────────

db-migrate:
    cargo run --quiet -p onrup -- db migrate

db-seed:
    cargo run --quiet -p onrup -- db seed

# Drop into psql against the local DB.
psql:
    PGPASSWORD=onrup psql -h localhost -p 5433 -U onrup onrup

# ─── MinIO + bucket lifecycle ─────────────────────────────────────────────────

# Create the single `onrup` bucket. Idempotent.
minio-bootstrap:
    @docker run --rm --network host --entrypoint sh minio/mc:latest -c '\
        mc alias set local http://localhost:9000 onrup onruplocal >/dev/null && \
        mc mb -p local/onrup >/dev/null && \
        mc anonymous set none local/onrup >/dev/null && \
        echo "✓ MinIO bucket `onrup` ready (admin/ + tenants/<id>/ prefixes)"\
    '

# List everything currently in MinIO.
minio-ls:
    @docker run --rm --network host --entrypoint sh minio/mc:latest -c '\
        mc alias set local http://localhost:9000 onrup onruplocal >/dev/null && \
        echo "═══ s3://onrup/ ═══" && \
        mc ls --recursive local/onrup/ 2>/dev/null || echo "(empty)"\
    '

# ─── Auth helpers ─────────────────────────────────────────────────────────────

# Generate a new JWT signing key and append to .env if missing.
# Idempotent: if .env already has a non-empty JWT_SIGNING_KEY, this is a no-op.
ensure-jwt:
    @bash -c '\
        if [ -f .env ] && grep -q "^JWT_SIGNING_KEY=." .env; then \
            echo "✓ JWT_SIGNING_KEY already in .env"; \
            exit 0; \
        fi; \
        if [ ! -f .env ]; then cp .env.example .env; echo "Created .env from .env.example"; fi; \
        KEY=$(cargo run --quiet -p onrup -- api-init 2>&1 | grep "^JWT_SIGNING_KEY=" | head -1); \
        if [ -z "$KEY" ]; then echo "ERROR: api-init did not produce a key"; exit 1; fi; \
        sed -i.bak "/^JWT_SIGNING_KEY=/d" .env && rm -f .env.bak; \
        echo "$KEY" >> .env; \
        echo "✓ Wrote JWT_SIGNING_KEY to .env"\
    '

# ─── Composite recipes ────────────────────────────────────────────────────────

# Full local-dev bring-up: containers, migrations, seed, MinIO bucket, JWT key.
# After this completes you can `just api` and start hitting the API.
bootstrap: up
    @echo "Waiting for postgres + minio to come up..."
    @sleep 4
    @just db-migrate
    @just db-seed
    @just minio-bootstrap
    @just ensure-jwt
    @echo
    @echo "✓ onrup ready. Next:"
    @echo "    just api      # in one terminal"
    @echo "    just demo     # in another (after API is up)"

# Reset everything (data + JWT key) and re-bootstrap from scratch.
reset: nuke
    @rm -f .env
    @just bootstrap

# Run the API server (foreground). Reads env from .env via dotenv-load.
api:
    @if [ -z "$JWT_SIGNING_KEY" ]; then \
        echo "JWT_SIGNING_KEY missing — run 'just ensure-jwt' first"; exit 1; \
    fi
    cargo run --quiet -p onrup -- api

# One tick of the marketplace poller (mock). Writes a real Parquet shard.
poll-mock:
    cargo run --quiet -p onrup -- marketplace-poller --marketplace mock --once

# End-to-end API tour. Hits the locally running API and prints a short report.
demo:
    @bash scripts/demo.sh

# ─── Aliases for legacy / shorter typing ─────────────────────────────────────

# Older alias from M0; kept for muscle memory.
dev: bootstrap

# CI-equivalent local check.
ci:
    just lint
    just test-all
    just check-templates
