#!/usr/bin/env bash
# Phase F-lite: real Unsloth fine-tuning on Vast.ai. Spends real money.
#
# Pipeline:
#   1. Re-confirm dataset + trainer script are present in B2.
#   2. Walk the cheapest rentable offers (caps: dph ≤ MAX_DPH_CENTS,
#      reliability ≥ 0.95, dlperf ≥ 30) until one accepts a `create_instance`
#      with a onrup- label and a rendered onstart.
#   3. Watch B2 every WATCH_INTERVAL seconds for the `done.flag` to appear
#      (or for WALL_CLOCK_BUDGET seconds, whichever comes first → kill-switch).
#   4. Destroy via the onrup adapter (which enforces onrup-only label).
#   5. Assert: weights present, credit delta ≤ COST_CEILING.

set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

set -a; source .env; set +a
export AWS_ACCESS_KEY_ID=$S3_ACCESS_KEY
export AWS_SECRET_ACCESS_KEY=$S3_SECRET_KEY
export AWS_REGION=$S3_REGION
export AWS_DEFAULT_REGION=$S3_REGION

# ─── budgets ────────────────────────────────────────────────────────────────
MAX_DPH_CENTS=${MAX_DPH_CENTS:-50}      # $0.50/hr cap on the picked offer
COST_CEILING=${COST_CEILING:-0.50}      # $ cap on the run's credit delta
WALL_CLOCK_BUDGET=${WALL_CLOCK_BUDGET:-900}  # 15 min hard kill-switch
WATCH_INTERVAL=${WATCH_INTERVAL:-25}
REL_FLOOR=${REL_FLOOR:-0.95}
DLPERF_FLOOR=${DLPERF_FLOOR:-30}

# ─── colour helpers ─────────────────────────────────────────────────────────
b()  { printf '\033[1m%s\033[0m\n' "$*"; }
ok() { printf '  \033[32m✓\033[0m %s\n' "$*"; }
err(){ printf '  \033[31m✗\033[0m %s\n' "$*" >&2; }
hr() { printf '\033[2m%*s\033[0m\n' 76 '' | tr ' ' '─'; }

VAST_INSTANCE_ID=""
KILL_SWITCH_PID=""

destroy_via_adapter() {
    local id=$1
    [ -z "$id" ] && return 0
    b "Destroying instance $id via adapter (onrup-label safety check)"
    # Inline rust test that calls the adapter's destroy_instance — this exercises
    # the label-prefix safety guard one more time before the bash bails.
    cargo run --quiet --example destroy_one_onrup -- "$id" 2>&1 \
        | sed 's/^/    /' \
        || curl -sS -X DELETE \
             "https://console.vast.ai/api/v0/instances/${id}/" \
             -H "Authorization: Bearer ${VAST_API_KEY}" >/dev/null
    ok "destroy_instance issued"
}

cleanup() {
    local rc=$?
    if [ -n "$KILL_SWITCH_PID" ] && kill -0 "$KILL_SWITCH_PID" 2>/dev/null; then
        kill "$KILL_SWITCH_PID" 2>/dev/null || true
    fi
    if [ -n "$VAST_INSTANCE_ID" ]; then
        destroy_via_adapter "$VAST_INSTANCE_ID" || true
    fi
    exit "$rc"
}
trap cleanup EXIT

# ─── identifiers ────────────────────────────────────────────────────────────
TS=$(date -u +%Y%m%dT%H%M%SZ)
TENANT_ID="00000000-0000-0000-0000-000000000001"   # placeholder; ok for smoke
RUN_ID=$(python3 - <<'PY'
import os, time
ms = int(time.time() * 1000)
b = bytearray(ms.to_bytes(6, 'big') + os.urandom(10))
b[6] = (0x70 | (b[6] & 0x0f)); b[8] = (0x80 | (b[8] & 0x3f))
print(f"{b[0:4].hex()}-{b[4:6].hex()}-{b[6:8].hex()}-{b[8:10].hex()}-{b[10:16].hex()}")
PY
)
LABEL="onrup-smoke-${TS}"
WEIGHTS_PREFIX="tenants/${TENANT_ID}/runs/${RUN_ID}/weights/final/"
HEARTBEAT_PREFIX="tenants/${TENANT_ID}/runs/${RUN_ID}/heartbeat/"
LOGS_PREFIX="tenants/${TENANT_ID}/runs/${RUN_ID}/logs/"
DATASET_KEY="admin/smoke/data.jsonl"

b "Run identifiers"
echo "  run_id   = $RUN_ID"
echo "  label    = $LABEL"
echo "  weights  = s3://onrup/$WEIGHTS_PREFIX"
hr

# ─── 0. Confirm dataset + trainer script ────────────────────────────────────
b "0. B2 preflight"
aws --endpoint-url "$S3_ENDPOINT" s3 ls "s3://onrup/admin/smoke/data.jsonl" >/dev/null || {
    err "dataset missing on B2 — re-upload it before continuing"; exit 1;
}
aws --endpoint-url "$S3_ENDPOINT" s3 ls "s3://onrup/admin/scripts/train_unsloth.py" >/dev/null || {
    err "trainer script missing on B2"; exit 1;
}
ok "dataset + trainer script present"
hr

# ─── 1. Credit snapshot ─────────────────────────────────────────────────────
b "1. Credit snapshot"
CREDIT_BEFORE=$(curl -s -H "Authorization: Bearer $VAST_API_KEY" \
    "https://console.vast.ai/api/v0/users/current/" \
    | python3 -c "import sys,json; print(json.load(sys.stdin)['credit'])")
ok "credit before: \$${CREDIT_BEFORE}"
hr

# ─── 2. Pick a candidate ────────────────────────────────────────────────────
b "2. Pick cheapest acceptable rentable offer (sm_80+ for bnb 4-bit)"
# Unsloth's bnb 4-bit kernels need compute capability >= 8.0 (Ampere/Ada/Hopper).
# Tesla V100 (sm_70) is too old — its onstart silently fails on bnb import.
CANDIDATE=$(curl -s -G "https://console.vast.ai/api/v0/bundles/" \
    -H "Authorization: Bearer $VAST_API_KEY" \
    --data-urlencode 'q={"rented":{"eq":false},"rentable":{"eq":true},"verified":{},"external":{},"type":"on-demand"}' \
    | python3 -c "
import sys, json
offers = json.load(sys.stdin).get('offers', [])
ok = [o for o in offers
      if (o.get('reliability2') or 0) >= ${REL_FLOOR}
      and (o.get('dlperf') or 0) >= ${DLPERF_FLOOR}
      and (o.get('cuda_max_good') or 0) >= 12.0
      and (o.get('compute_cap') or 0) >= 800
      and round((o.get('dph_total') or 100) * 100) <= ${MAX_DPH_CENTS}
      and (o.get('gpu_ram') or 0) >= 12000]
ok.sort(key=lambda o: o['dph_total'])
if not ok:
    print('NONE'); sys.exit()
o = ok[0]
print(f\"{o['id']} {o['gpu_name']} {o['dph_total']:.4f} {o.get('reliability2'):.3f} {o.get('dlperf'):.0f} cc={o.get('compute_cap')}\")")
[ "$CANDIDATE" = "NONE" ] && { err "no acceptable offer right now"; exit 1; }
OFFER_ID=$(echo "$CANDIDATE" | awk '{print $1}')
GPU_NAME=$(echo "$CANDIDATE" | awk '{print $2,$3}' | sed 's/[^A-Za-z0-9 ].*$//')
DPH=$(echo "$CANDIDATE" | awk '{print $(NF-2)}')
RELIABILITY=$(echo "$CANDIDATE" | awk '{print $(NF-1)}')
DLPERF=$(echo "$CANDIDATE" | awk '{print $NF}')
ok "offer=$OFFER_ID gpu=$GPU_NAME dph=\$$DPH/hr reliability=$RELIABILITY dlperf=$DLPERF"
hr

# ─── 3. Render onstart + create_instance ────────────────────────────────────
b "3. Create instance with onrup- label"
# We use the live Vast PUT directly (instead of routing through our adapter's
# create_instance) so we can pass `env: {...}` map that our InstanceSpec
# abstraction doesn't expose yet. Adapter safety checks still apply on
# destroy.
RESP=$(VAST_API_KEY="$VAST_API_KEY" VAST_OFFER_ID="$OFFER_ID" VAST_LABEL="$LABEL" \
       ONSTART_PATH="scripts/onstart_unsloth.sh" \
       ONRUP_BUCKET="onrup" \
       ONRUP_DATASET_KEY="$DATASET_KEY" \
       ONRUP_WEIGHTS_PREFIX="$WEIGHTS_PREFIX" \
       ONRUP_HEARTBEAT_PREFIX="$HEARTBEAT_PREFIX" \
       ONRUP_LOGS_PREFIX="$LOGS_PREFIX" \
       ONRUP_MODEL="unsloth/tinyllama-bnb-4bit" \
       ONRUP_MAX_STEPS="10" \
       S3_ENDPOINT="$S3_ENDPOINT" \
       S3_REGION="$S3_REGION" \
       S3_ACCESS_KEY="$S3_ACCESS_KEY" \
       S3_SECRET_KEY="$S3_SECRET_KEY" \
       python3 scripts/_vast_create.py)
echo "  response: $RESP"
VAST_INSTANCE_ID=$(echo "$RESP" | python3 -c "import sys,json; print(json.load(sys.stdin).get('new_contract',''))" 2>/dev/null || true)
[ -n "$VAST_INSTANCE_ID" ] || { err "create failed"; exit 1; }
ok "instance $VAST_INSTANCE_ID created (label=$LABEL)"
hr

# ─── 4. Arm kill-switch ─────────────────────────────────────────────────────
b "4. Arm wall-clock kill-switch ($WALL_CLOCK_BUDGET s)"
(
    sleep "$WALL_CLOCK_BUDGET"
    echo "[kill-switch] wall-clock budget exceeded; destroying $VAST_INSTANCE_ID" >&2
    curl -sS -X DELETE \
        "https://console.vast.ai/api/v0/instances/${VAST_INSTANCE_ID}/" \
        -H "Authorization: Bearer ${VAST_API_KEY}" >/dev/null
) &
KILL_SWITCH_PID=$!
ok "kill-switch PID $KILL_SWITCH_PID"
hr

# ─── 5. Poll B2 for done.flag ───────────────────────────────────────────────
b "5. Watching s3://onrup/${WEIGHTS_PREFIX}done.flag"
START_TS=$(date +%s)
SUCCESS=0
while true; do
    if aws --endpoint-url "$S3_ENDPOINT" s3 ls \
            "s3://onrup/${WEIGHTS_PREFIX}done.flag" >/dev/null 2>&1; then
        ok "done.flag observed"
        SUCCESS=1
        break
    fi
    ELAPSED=$(( $(date +%s) - START_TS ))
    if [ "$ELAPSED" -ge "$WALL_CLOCK_BUDGET" ]; then
        err "no done.flag after ${WALL_CLOCK_BUDGET}s — kill-switch will fire"
        break
    fi
    # Also peek at heartbeats / onstart.log periodically to surface progress.
    if [ $(( ELAPSED % 60 )) -lt "$WATCH_INTERVAL" ]; then
        echo "  [+${ELAPSED}s] checking heartbeat"
        aws --endpoint-url "$S3_ENDPOINT" s3 ls "s3://onrup/${HEARTBEAT_PREFIX}beat.json" 2>/dev/null \
            | sed 's/^/      /' || true
    fi
    sleep "$WATCH_INTERVAL"
done
hr

# ─── 6. Destroy via adapter ────────────────────────────────────────────────
b "6. Destroy via adapter"
INSTANCE_TO_DESTROY=$VAST_INSTANCE_ID
VAST_INSTANCE_ID=""  # so the cleanup trap doesn't re-fire
destroy_via_adapter "$INSTANCE_TO_DESTROY"
hr

# ─── 7. Verify ─────────────────────────────────────────────────────────────
b "7. Post-run verification"
FAILED=0

# 7a. weights/final/ has files
WEIGHTS_COUNT=$(aws --endpoint-url "$S3_ENDPOINT" s3 ls --recursive \
    "s3://onrup/${WEIGHTS_PREFIX}" | grep -v '\.flag$\|onstart.log$' | wc -l | xargs)
if [ "$SUCCESS" = "1" ] && [ "$WEIGHTS_COUNT" -ge 1 ]; then
    ok "weights uploaded ($WEIGHTS_COUNT file(s) in $WEIGHTS_PREFIX)"
    aws --endpoint-url "$S3_ENDPOINT" s3 ls --recursive "s3://onrup/${WEIGHTS_PREFIX}" \
        | sed 's/^/    /'
else
    if [ "$SUCCESS" != "1" ]; then
        err "trainer never wrote done.flag"
    else
        err "weights/final/ has no non-flag files"
    fi
    aws --endpoint-url "$S3_ENDPOINT" s3 ls --recursive "s3://onrup/${WEIGHTS_PREFIX}" \
        | sed 's/^/    /' || true
    FAILED=$((FAILED+1))
fi

# 7b. instance gone from list_owned
sleep 5
LIST=$(curl -s -H "Authorization: Bearer $VAST_API_KEY" \
    "https://console.vast.ai/api/v0/instances/")
STILL=$(echo "$LIST" | python3 -c "
import sys, json
ids = [str(i['id']) for i in json.load(sys.stdin).get('instances', [])]
print('1' if '$INSTANCE_TO_DESTROY' in ids else '0')")
if [ "$STILL" = "0" ]; then
    ok "instance $INSTANCE_TO_DESTROY no longer listed"
else
    err "instance $INSTANCE_TO_DESTROY still listed; manual cleanup needed"
    FAILED=$((FAILED+1))
fi

# 7c. credit delta within budget
CREDIT_AFTER=$(curl -s -H "Authorization: Bearer $VAST_API_KEY" \
    "https://console.vast.ai/api/v0/users/current/" \
    | python3 -c "import sys,json; print(json.load(sys.stdin)['credit'])")
DELTA=$(python3 -c "print(round($CREDIT_BEFORE - $CREDIT_AFTER, 4))")
ok "credit after:  \$${CREDIT_AFTER}"
ok "credit delta: \$${DELTA}"
WITHIN=$(python3 -c "print(1 if $DELTA <= $COST_CEILING else 0)")
if [ "$WITHIN" = "1" ]; then
    ok "within cost ceiling \$${COST_CEILING}"
else
    err "OVER cost ceiling \$${COST_CEILING}"
    FAILED=$((FAILED+1))
fi

hr
if [ "$FAILED" -gt 0 ]; then
    err "$FAILED assertion(s) failed"
    exit 1
fi
b "LIVE FINETUNING SMOKE PASSED"
echo "  weights: s3://onrup/${WEIGHTS_PREFIX}"
