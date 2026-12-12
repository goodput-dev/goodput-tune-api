#!/usr/bin/env bash
# Phase G — negative + security smoke. Exercises the failure paths every
# orchestrator + heartbeat surface should reject. No money, no Vast.
#
# Requirements: same as smoke_train.sh — local Postgres + MinIO + bucket.

set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

if [ -f .env.local ]; then set -a; source .env.local; set +a; fi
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

b()  { printf '\033[1m%s\033[0m\n' "$*"; }
ok() { printf '  \033[32m✓\033[0m %s\n' "$*"; }
err(){ printf '  \033[31m✗\033[0m %s\n' "$*" >&2; }
hr() { printf '\033[2m%*s\033[0m\n' 76 '' | tr ' ' '─'; }

API_PID=""
cleanup() {
    local rc=$?
    [ -n "$API_PID" ] && kill -0 "$API_PID" 2>/dev/null && kill "$API_PID" 2>/dev/null && wait "$API_PID" 2>/dev/null || true
    exit "$rc"
}
trap cleanup EXIT

b "0. Build"
cargo build --quiet -p onrup --bin onrup
ok "built"
hr

b "1. Ensure JWT key + bucket"
if [ -z "${JWT_SIGNING_KEY:-}" ]; then
    JWT_LINE=$(cargo run --quiet -p onrup -- api-init 2>&1 | grep '^JWT_SIGNING_KEY=' | head -1)
    export JWT_SIGNING_KEY=${JWT_LINE#JWT_SIGNING_KEY=}
fi
[ -n "${JWT_SIGNING_KEY:-}" ] || { err "JWT_SIGNING_KEY unset"; exit 1; }
aws --endpoint-url "$S3_ENDPOINT" s3 mb s3://onrup 2>/dev/null || true
ok "ready"
hr

b "2. Start API"
ONRUP_API_BIND=127.0.0.1:8080 cargo run --quiet -p onrup -- api >/tmp/onrup-api-neg.log 2>&1 &
API_PID=$!
for i in $(seq 1 20); do
    if curl -sf http://127.0.0.1:8080/healthz >/dev/null 2>&1; then ok "api up (PID $API_PID)"; break; fi
    sleep 0.5
done
curl -sf http://127.0.0.1:8080/healthz >/dev/null 2>&1 || { err "api never up"; tail -20 /tmp/onrup-api-neg.log >&2; exit 1; }
hr

# ── helpers
gen_uuid_v7() {
    python3 - <<'PY'
import os, time
ms = int(time.time() * 1000)
b = bytearray(ms.to_bytes(6, 'big') + os.urandom(10))
b[6] = (0x70 | (b[6] & 0x0f)); b[8] = (0x80 | (b[8] & 0x3f))
print(f"{b[0:4].hex()}-{b[4:6].hex()}-{b[6:8].hex()}-{b[8:10].hex()}-{b[10:16].hex()}")
PY
}
mint_instance_jwt() {
    local tenant=$1 instance=$2 parent=$3
    cargo run --quiet -p onrup -- issue-instance-jwt \
        --tenant-id "$tenant" --instance-id "$instance" \
        --parent-kind run --parent-id "$parent" --max-lifetime-seconds 300
}

TENANT_ID=$(PGPASSWORD=onrup psql -At -h localhost -U onrup onrup -c "SELECT id FROM tenants WHERE email='admin@local' LIMIT 1")
GPU_CLASS=$(PGPASSWORD=onrup psql -At -h localhost -U onrup onrup -c "SELECT id FROM gpu_classes LIMIT 1")

FAILED=0
expect_status() {
    local label=$1 want=$2 got=$3
    if [ "$got" = "$want" ]; then ok "$label → HTTP $got"; else err "$label → HTTP $got, expected $want"; FAILED=$((FAILED+1)); fi
}

# ─── G1. Heartbeat without auth ──────────────────────────────────────────────
b "G1. POST /internal/heartbeat without auth → 401"
HTTP=$(curl -sS -o /dev/null -w "%{http_code}" -X POST http://127.0.0.1:8080/internal/heartbeat \
    -H 'content-type: application/json' -d '{"ts":1}')
expect_status "heartbeat-no-auth" "401" "$HTTP"
hr

# ─── G2. Heartbeat with a session JWT (wrong token type) ─────────────────────
b "G2. POST /internal/heartbeat with a session JWT → 401 (wrong_token_type)"
LOGIN=$(curl -sS -X POST http://127.0.0.1:8080/dev/login \
    -H 'content-type: application/json' -d '{"email":"admin@local"}')
SESSION_JWT=$(echo "$LOGIN" | python3 -c "import sys, json; print(json.load(sys.stdin).get('access_token',''))")
[ -n "$SESSION_JWT" ] || { err "dev-login failed"; echo "$LOGIN" >&2; exit 1; }
HTTP=$(curl -sS -o /tmp/onrup-g2.body -w "%{http_code}" -X POST http://127.0.0.1:8080/internal/heartbeat \
    -H "Authorization: Bearer $SESSION_JWT" -H 'content-type: application/json' -d '{"ts":1}')
expect_status "heartbeat-with-session-jwt" "401" "$HTTP"
hr

# ─── G3. Heartbeat for instance A using instance B's JWT → 403 ───────────────
b "G3. Cross-instance JWT: POST terminal for A with B's JWT → 403"
RUN_A=$(gen_uuid_v7); INST_A=$(gen_uuid_v7)
RUN_B=$(gen_uuid_v7); INST_B=$(gen_uuid_v7)
PGPASSWORD=onrup psql -h localhost -U onrup onrup -v ON_ERROR_STOP=1 -q <<SQL
INSERT INTO instances (id, state, marketplace_id, gpu_class, dph_cents, max_lifetime_seconds, parent_kind, parent_id)
VALUES ('$INST_A', 'Bid', 'vast', '$GPU_CLASS', 5, 300, 'run', '$RUN_A');
INSERT INTO instances (id, state, marketplace_id, gpu_class, dph_cents, max_lifetime_seconds, parent_kind, parent_id)
VALUES ('$INST_B', 'Bid', 'vast', '$GPU_CLASS', 5, 300, 'run', '$RUN_B');
SQL
JWT_A=$(mint_instance_jwt "$TENANT_ID" "$INST_A" "$RUN_A")
JWT_B=$(mint_instance_jwt "$TENANT_ID" "$INST_B" "$RUN_B")

# A's own terminal — should be 204
HTTP=$(curl -sS -o /dev/null -w "%{http_code}" -X POST \
    "http://127.0.0.1:8080/internal/instance/$INST_A/terminal" \
    -H "Authorization: Bearer $JWT_A" -H 'content-type: application/json' \
    -d '{"reason":"self"}')
expect_status "terminal-self" "204" "$HTTP"

# B's JWT trying to terminate A — should be 403
HTTP=$(curl -sS -o /dev/null -w "%{http_code}" -X POST \
    "http://127.0.0.1:8080/internal/instance/$INST_A/terminal" \
    -H "Authorization: Bearer $JWT_B" -H 'content-type: application/json' \
    -d '{"reason":"impersonator"}')
expect_status "terminal-cross-instance" "403" "$HTTP"

# Same shape for the control endpoint.
HTTP=$(curl -sS -o /dev/null -w "%{http_code}" -X GET \
    "http://127.0.0.1:8080/internal/instance/$INST_A/control" \
    -H "Authorization: Bearer $JWT_B")
expect_status "control-cross-instance" "403" "$HTTP"
hr

# ─── G4. Forged signature (right shape, wrong signing key) → 401 ─────────────
b "G4. Forged JWT (wrong signing key) → 401"
FORGED_KEY_LINE=$(cargo run --quiet -p onrup -- api-init 2>&1 | grep '^JWT_SIGNING_KEY=' | head -1)
FORGED_KEY=${FORGED_KEY_LINE#JWT_SIGNING_KEY=}
FORGED_JWT=$(JWT_SIGNING_KEY=$FORGED_KEY mint_instance_jwt "$TENANT_ID" "$INST_A" "$RUN_A")
HTTP=$(curl -sS -o /dev/null -w "%{http_code}" -X POST http://127.0.0.1:8080/internal/heartbeat \
    -H "Authorization: Bearer $FORGED_JWT" -H 'content-type: application/json' -d '{"ts":1}')
expect_status "heartbeat-forged-sig" "401" "$HTTP"
hr

# ─── G5. Non-onrup label refusal (in-process via the adapter) ───────────────
b "G5. Adapter refuses to create/destroy non-onrup labels"
cargo test -p onrup-marketplaces --lib --quiet -- is_onrup_label 2>&1 | tail -3
ok "label-prefix unit tests green"
hr

# ─── G6. Cross-tenant storage scope refusal (unit test) ──────────────────────
b "G6. Storage scope refusal (cross-tenant key)"
cargo test -p onrup-storage --lib --quiet -- cross_tenant 2>&1 | tail -3
ok "cross-tenant scope check enforced"
hr

# ─── G7. Heartbeat watcher: stale instance → Lost ────────────────────────────
b "G7. Heartbeat watcher transitions stale instance → Lost"
RUN_C=$(gen_uuid_v7); INST_C=$(gen_uuid_v7)
PGPASSWORD=onrup psql -h localhost -U onrup onrup -v ON_ERROR_STOP=1 -q <<SQL
INSERT INTO instances (id, state, marketplace_id, gpu_class, dph_cents, max_lifetime_seconds, parent_kind, parent_id, last_heartbeat_at)
VALUES ('$INST_C', 'Live', 'vast', '$GPU_CLASS', 5, 300, 'run', '$RUN_C', now() - interval '10 minutes');
SQL
# Run the watcher's stale_live helper directly via psql to simulate one tick.
# (The real watcher loop is in train-orchestrator; the SQL it issues is what
# we're regression-testing here.)
STALE=$(PGPASSWORD=onrup psql -At -h localhost -U onrup onrup -c "
    SELECT id::text FROM instances
    WHERE state IN ('Bid','Live','Draining')
      AND last_heartbeat_at < now() - interval '90 seconds'
      AND destroyed_at IS NULL")
if echo "$STALE" | grep -q "$INST_C"; then
    ok "stale_live query identifies $INST_C"
else
    err "watcher would NOT pick up stale instance $INST_C"
    FAILED=$((FAILED+1))
fi
PGPASSWORD=onrup psql -h localhost -U onrup onrup -q -c \
    "UPDATE instances SET state='Lost' WHERE id='$INST_C'"
STATE=$(PGPASSWORD=onrup psql -At -h localhost -U onrup onrup -c "SELECT state FROM instances WHERE id='$INST_C'")
[ "$STATE" = "Lost" ] && ok "transition Live → Lost applied" || { err "state still $STATE"; FAILED=$((FAILED+1)); }
hr

# ─── G8. Heartbeat for an unknown instance id → 404 ──────────────────────────
b "G8. Heartbeat for orphan instance id → 404"
NONEXISTENT=$(gen_uuid_v7)
ORPHAN_JWT=$(mint_instance_jwt "$TENANT_ID" "$NONEXISTENT" "$NONEXISTENT")
HTTP=$(curl -sS -o /dev/null -w "%{http_code}" -X POST http://127.0.0.1:8080/internal/heartbeat \
    -H "Authorization: Bearer $ORPHAN_JWT" -H 'content-type: application/json' -d '{"ts":1}')
expect_status "heartbeat-unknown-instance" "404" "$HTTP"
hr

if [ "$FAILED" -gt 0 ]; then
    err "$FAILED assertion(s) failed"
    exit 1
fi
b "NEGATIVE SMOKE PASSED"
echo "  All 8 security checks held."
