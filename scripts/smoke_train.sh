#!/usr/bin/env bash
# Phase E smoke: exercise the full agent + heartbeat + msgpack-shard +
# self-destruct cycle against local Postgres + local MinIO. Substitutes a
# Python "fake trainer" that emits axolotl-shaped metric lines so the agent's
# regex parser catches them. No GPU, no Vast, no money.
#
# Pre-reqs (one-time):
#   brew install postgresql@16 minio/stable/minio
#   brew services start postgresql@16
#   minio server /tmp/onrup-minio --address :9000 &     # in another terminal
#   createuser onrup && createdb -O onrup onrup
#   psql -d postgres -c "ALTER USER onrup WITH PASSWORD 'onrup';"
#
# Usage:
#   ./scripts/smoke_train.sh
#
# Exits 0 on full success, non-zero on the first failed assertion.

set -euo pipefail

# Overridable so the suite runs on a machine with something already on 8080.
API_ADDR="${ONRUP_SMOKE_API_ADDR:-127.0.0.1:8080}"
API_URL="http://$API_ADDR"

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

# Source .env.local (local MinIO, no Vast). Falls back to defaults if missing.
if [ -f .env.local ]; then
    set -a; source .env.local; set +a
fi
export DATABASE_URL=${DATABASE_URL:-postgres://onrup:onrup@localhost:5432/onrup}
export S3_ENDPOINT=${S3_ENDPOINT:-http://localhost:9000}
export S3_REGION=${S3_REGION:-us-east-1}
export S3_ACCESS_KEY=${S3_ACCESS_KEY:-onrup}
export S3_SECRET_KEY=${S3_SECRET_KEY:-onruplocal}
export S3_FORCE_PATH_STYLE=${S3_FORCE_PATH_STYLE:-true}
export ONRUP_ENV=local
export AWS_ACCESS_KEY_ID=$S3_ACCESS_KEY
export AWS_SECRET_ACCESS_KEY=$S3_SECRET_KEY
export AWS_REGION=$S3_REGION

# ─── colour helpers ──────────────────────────────────────────────────────────
b()  { printf '\033[1m%s\033[0m\n' "$*"; }
ok() { printf '  \033[32m✓\033[0m %s\n' "$*"; }
err(){ printf '  \033[31m✗\033[0m %s\n' "$*" >&2; }
hr() { printf '\033[2m%*s\033[0m\n' 76 '' | tr ' ' '─'; }

API_PID=""
AGENT_PID=""

cleanup() {
    local rc=$?
    if [ -n "$AGENT_PID" ] && kill -0 "$AGENT_PID" 2>/dev/null; then
        kill "$AGENT_PID" 2>/dev/null || true
        wait "$AGENT_PID" 2>/dev/null || true
    fi
    if [ -n "$API_PID" ] && kill -0 "$API_PID" 2>/dev/null; then
        kill "$API_PID" 2>/dev/null || true
        wait "$API_PID" 2>/dev/null || true
    fi
    exit "$rc"
}
trap cleanup EXIT

# ─── 0. Build ────────────────────────────────────────────────────────────────
b "0. Build onrup + onrup-agent"
cargo build --quiet -p onrup --bin onrup
cargo build --quiet -p onrup-agent --bin onrup-agent
ok "binaries built"
hr

# ─── 1. JWT key + bucket ─────────────────────────────────────────────────────
b "1. Ensure JWT key + onrup bucket"
if [ -z "${JWT_SIGNING_KEY:-}" ]; then
    JWT_LINE=$(cargo run --quiet -p onrup -- api-init 2>&1 | grep '^JWT_SIGNING_KEY=' | head -1)
    export JWT_SIGNING_KEY=${JWT_LINE#JWT_SIGNING_KEY=}
fi
[ -n "${JWT_SIGNING_KEY:-}" ] || { err "JWT_SIGNING_KEY unset"; exit 1; }
ok "JWT key ($(echo -n "$JWT_SIGNING_KEY" | wc -c | xargs) chars)"
aws --endpoint-url "$S3_ENDPOINT" s3 mb s3://onrup 2>/dev/null || ok "bucket already exists"
hr

# ─── 2. Start API server in background ───────────────────────────────────────
b "2. Start onrup api on $API_ADDR"
ONRUP_API_BIND="$API_ADDR" cargo run --quiet -p onrup -- api >/tmp/onrup-api.log 2>&1 &
API_PID=$!
for i in $(seq 1 20); do
    if curl -sf "$API_URL/healthz" >/dev/null 2>&1; then
        ok "api up (PID $API_PID)"
        break
    fi
    sleep 0.5
done
curl -sf "$API_URL/healthz" >/dev/null 2>&1 || { err "api never came up; see /tmp/onrup-api.log"; tail -20 /tmp/onrup-api.log; exit 1; }
hr

# ─── 3. Reserve identifiers ──────────────────────────────────────────────────
b "3. Synthesize tenant/run/instance ids"
TENANT_ID=$(PGPASSWORD=onrup psql -At -h localhost -U onrup onrup -c "SELECT id FROM tenants WHERE email='admin@local' LIMIT 1")
[ -n "$TENANT_ID" ] || { err "admin@local tenant missing; run \`onrup db seed\`"; exit 1; }
ok "tenant_id $TENANT_ID"

# UUIDv7 via Python so the smoke is portable.
gen_uuid_v7() {
    python3 - <<'PY'
import os, time
ms = int(time.time() * 1000)
hi = ms.to_bytes(6, 'big')
rand = os.urandom(10)
# Set version (7) + variant (RFC4122) bits
b = bytearray(hi + rand)
b[6] = (0x70 | (b[6] & 0x0f))
b[8] = (0x80 | (b[8] & 0x3f))
print('{}-{}-{}-{}-{}'.format(
    b[0:4].hex(), b[4:6].hex(), b[6:8].hex(), b[8:10].hex(), b[10:16].hex(),
))
PY
}
RUN_ID=$(gen_uuid_v7)
INSTANCE_ID=$(gen_uuid_v7)
ok "run_id $RUN_ID"
ok "instance_id $INSTANCE_ID"
hr

# ─── 4. Insert Run + Instance ────────────────────────────────────────────────
b "4. Insert Run + Instance rows (state=Training, vast marketplace synth)"
TEMPLATE_ID=$(PGPASSWORD=onrup psql -At -h localhost -U onrup onrup -c "SELECT id FROM training_templates LIMIT 1")
MODEL_ID=$(PGPASSWORD=onrup psql -At -h localhost -U onrup onrup -c "SELECT id FROM models LIMIT 1")
GPU_CLASS=$(PGPASSWORD=onrup psql -At -h localhost -U onrup onrup -c "SELECT id FROM gpu_classes LIMIT 1")
ok "template=$TEMPLATE_ID model=$MODEL_ID gpu=$GPU_CLASS"
# `vast` is the only seeded marketplace with status='live'; we use it as the FK
# target for this smoke row even though no real Vast API calls happen. The
# agent's behavior is identical regardless of marketplace.
PGPASSWORD=onrup psql -h localhost -U onrup onrup -v ON_ERROR_STOP=1 -q <<SQL
INSERT INTO instances (id, state, marketplace_id, gpu_class, dph_cents, max_lifetime_seconds, parent_kind, parent_id)
VALUES ('$INSTANCE_ID', 'Bid', 'vast', '$GPU_CLASS', 5, 600, 'run', '$RUN_ID');
INSERT INTO runs (id, tenant_id, objective, state, model_id, template_id, template_version, s3_run_prefix, instance_id, created_at)
VALUES ('$RUN_ID', '$TENANT_ID', 'sft', 'Training', '$MODEL_ID', '$TEMPLATE_ID', 1,
        'tenants/$TENANT_ID/runs/$RUN_ID/', '$INSTANCE_ID', now());
SQL
ok "rows inserted"
hr

# ─── 5. Mint instance JWT ────────────────────────────────────────────────────
b "5. Mint instance JWT"
INSTANCE_JWT=$(cargo run --quiet -p onrup -- issue-instance-jwt \
    --tenant-id "$TENANT_ID" --instance-id "$INSTANCE_ID" \
    --parent-kind run --parent-id "$RUN_ID" \
    --max-lifetime-seconds 300)
ok "JWT minted (${#INSTANCE_JWT} chars)"
hr

# ─── 6. Fake trainer script ──────────────────────────────────────────────────
b "6. Write fake trainer (emits axolotl-shaped lines + dummy weights)"
TRAINER_OUTPUT_DIR=$(mktemp -d)
TRAINER_SCRIPT=$(mktemp -t onrup-trainer.XXXXXX.py)
cat > "$TRAINER_SCRIPT" <<PY
import os, sys, time, pathlib
out = pathlib.Path("$TRAINER_OUTPUT_DIR")
out.mkdir(parents=True, exist_ok=True)
# Announce the planned total the way a real trainer does, so the agent can
# parse it and progress events carry total_units.
print("smoke trainer up; max_steps=10", flush=True)
for i in range(10):
    print(f"step={i+1}: loss={1.0/(i+1):.4f} lr=1e-4 throughput={120+i*5}", flush=True)
    time.sleep(0.1)
# Write a few fake weights / config files so the upload step is non-trivial.
(out / "config.json").write_text('{"model_type":"smoke"}')
(out / "pytorch_model.bin").write_bytes(b"PYTORCH-WEIGHTS-FAKE-1024-" + b"A" * 1024)
(out / "tokenizer.json").write_text('{"version":"1.0","vocab":{}}')
print("trainer done", flush=True)
PY
ok "trainer at $TRAINER_SCRIPT, output at $TRAINER_OUTPUT_DIR"
hr

# ─── 7. Run onrup-agent ─────────────────────────────────────────────────────
b "7. Run onrup-agent (real binary, real heartbeats, real msgpack shards)"
LOG_FILE=$(mktemp -t onrup-agent.XXXXXX.log)
ONRUP_RUN_ID="$RUN_ID" \
ONRUP_TENANT_ID="$TENANT_ID" \
ONRUP_INSTANCE_ID="$INSTANCE_ID" \
ONRUP_HEARTBEAT_URL="$API_URL/internal/heartbeat" \
ONRUP_INSTANCE_JWT="$INSTANCE_JWT" \
ONRUP_BUCKET="onrup" \
ONRUP_MAX_LIFETIME_SECONDS=120 \
cargo run --quiet -p onrup-agent -- run \
    --mode train \
    --trainer-cmd "python3 $TRAINER_SCRIPT" \
    --max-lifetime-seconds 120 >"$LOG_FILE" 2>&1 &
AGENT_PID=$!
ok "agent PID $AGENT_PID"

# Wait up to 60 s for the agent to exit.
for i in $(seq 1 60); do
    if ! kill -0 "$AGENT_PID" 2>/dev/null; then
        break
    fi
    sleep 1
done
if kill -0 "$AGENT_PID" 2>/dev/null; then
    err "agent still running after 60s; killing"
    kill "$AGENT_PID" 2>/dev/null || true
    wait "$AGENT_PID" 2>/dev/null || true
    tail -20 "$LOG_FILE" >&2 || true
    exit 1
fi
AGENT_PID=""
ok "agent exited"
hr

# ─── 8. Assertions ───────────────────────────────────────────────────────────
b "8. Assertions"

# 8a. heartbeat landed
LAST_HB=$(PGPASSWORD=onrup psql -At -h localhost -U onrup onrup \
    -c "SELECT last_heartbeat_at FROM instances WHERE id='$INSTANCE_ID'")
if [ -n "$LAST_HB" ]; then
    ok "instances.last_heartbeat_at set to $LAST_HB"
else
    err "instances.last_heartbeat_at still NULL — heartbeat never received"
    exit 1
fi

# 8b. msgpack log shard present
LOG_PREFIX="tenants/$TENANT_ID/runs/$RUN_ID/logs/_msgpack/"
LOG_KEYS=$(aws --endpoint-url "$S3_ENDPOINT" s3 ls --recursive "s3://onrup/$LOG_PREFIX" 2>/dev/null | grep -c '.mp.zst$' || true)
if [ "$LOG_KEYS" -ge 1 ]; then
    ok "found $LOG_KEYS msgpack log shard(s) under $LOG_PREFIX"
else
    err "no msgpack log shards under $LOG_PREFIX"
    aws --endpoint-url "$S3_ENDPOINT" s3 ls --recursive "s3://onrup/$LOG_PREFIX" || true
    exit 1
fi

# 8c. metric shard present (we emitted 10 metric lines)
METRIC_PREFIX="tenants/$TENANT_ID/runs/$RUN_ID/metrics/_msgpack/"
METRIC_KEYS=$(aws --endpoint-url "$S3_ENDPOINT" s3 ls --recursive "s3://onrup/$METRIC_PREFIX" 2>/dev/null | grep -c '.mp.zst$' || true)
if [ "$METRIC_KEYS" -ge 1 ]; then
    ok "found $METRIC_KEYS msgpack metric shard(s) under $METRIC_PREFIX"
else
    err "no msgpack metric shards under $METRIC_PREFIX — regex parser may be stuck"
    exit 1
fi

# 8d. terminal heartbeat → instances.state = 'Drained'
INSTANCE_STATE=$(PGPASSWORD=onrup psql -At -h localhost -U onrup onrup \
    -c "SELECT state FROM instances WHERE id='$INSTANCE_ID'")
if [ "$INSTANCE_STATE" = "Drained" ]; then
    ok "instances.state transitioned to Drained"
else
    err "instances.state is '$INSTANCE_STATE', expected Drained"
    exit 1
fi

# 8e. DataFusion query over the rolled-up logs (only if rollup ran)
HOUR=$(date -u +"%Y/%m/%d/%H")
ROLLUP_OUTPUT="tenants/$TENANT_ID/runs/$RUN_ID/logs/_rollup_smoke/"
cargo run --quiet -p onrup -- log-rollup \
    --prefix "tenants/$TENANT_ID/runs/$RUN_ID/logs/" \
    --family logs --once --lag-hours 0 >/tmp/onrup-rollup.log 2>&1 || true
ROLLUP_KEY="tenants/$TENANT_ID/runs/$RUN_ID/logs/$HOUR.parquet"
if aws --endpoint-url "$S3_ENDPOINT" s3 ls "s3://onrup/$ROLLUP_KEY" >/dev/null 2>&1; then
    ok "log rollup produced $ROLLUP_KEY"
    ROW_COUNT=$(RUST_LOG=error cargo run --quiet -p onrup -- query \
        --register "smoke=tenants/$TENANT_ID/runs/$RUN_ID/logs/" \
        --sql "SELECT COUNT(*) AS n FROM smoke" 2>/dev/null | tr -d '|' | awk '/^[[:space:]]*[0-9]+/ {print $1; exit}')
    if [[ "$ROW_COUNT" =~ ^[0-9]+$ ]] && [ "$ROW_COUNT" -gt 0 ]; then
        ok "DataFusion COUNT(*) over rolled-up logs = $ROW_COUNT"
    else
        err "DataFusion COUNT(*) did not return a positive integer (got '$ROW_COUNT')"
        exit 1
    fi
else
    err "log rollup did not produce $ROLLUP_KEY"
    cat /tmp/onrup-rollup.log | tail -10 >&2 || true
    exit 1
fi

hr
b "SMOKE-TRAIN PASSED"
echo "  tenant:   $TENANT_ID"
echo "  run:      $RUN_ID"
echo "  instance: $INSTANCE_ID"
echo "  logs:     s3://onrup/$LOG_PREFIX"
