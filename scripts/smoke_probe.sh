#!/usr/bin/env bash
# Minimal onstart-execution probe. Picks the absolute cheapest rentable sm_80+
# instance, runs a 30-line onstart that uploads `hello.flag` to B2, then
# destroys. Validates that Vast actually executes our onstart for this image.

set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
set -a; source .env; set +a
export AWS_ACCESS_KEY_ID=$S3_ACCESS_KEY
export AWS_SECRET_ACCESS_KEY=$S3_SECRET_KEY
export AWS_REGION=$S3_REGION

b()  { printf '\033[1m%s\033[0m\n' "$*"; }
ok() { printf '  \033[32m✓\033[0m %s\n' "$*"; }
err(){ printf '  \033[31m✗\033[0m %s\n' "$*" >&2; }
hr() { printf '\033[2m%*s\033[0m\n' 60 '' | tr ' ' '─'; }

VAST_ID=""
trap 'rc=$?; [ -n "$VAST_ID" ] && curl -sS -X DELETE \
    -H "Authorization: Bearer $VAST_API_KEY" \
    "https://console.vast.ai/api/v0/instances/$VAST_ID/" >/dev/null; exit $rc' EXIT

TS=$(date -u +%Y%m%dT%H%M%SZ)
RUN_ID=$(python3 -c "
import os,time
ms=int(time.time()*1000)
b=bytearray(ms.to_bytes(6,'big')+os.urandom(10))
b[6]=(0x70|(b[6]&0x0f)); b[8]=(0x80|(b[8]&0x3f))
print(f'{b[0:4].hex()}-{b[4:6].hex()}-{b[6:8].hex()}-{b[8:10].hex()}-{b[10:16].hex()}')")
LABEL="onrup-probe-$TS"
PREFIX="tenants/00000000-0000-0000-0000-000000000001/runs/$RUN_ID/weights/final/"

b "1. Pick cheapest sm_80+ rentable"
CAND=$(curl -s -G "https://console.vast.ai/api/v0/bundles/" \
  -H "Authorization: Bearer $VAST_API_KEY" \
  --data-urlencode 'q={"rented":{"eq":false},"rentable":{"eq":true},"verified":{},"external":{},"type":"on-demand"}' \
  | python3 -c "
import sys, json
o = [o for o in json.load(sys.stdin).get('offers',[])
     if (o.get('reliability2') or 0) >= 0.95
     and (o.get('compute_cap') or 0) >= 800
     and (o.get('cuda_max_good') or 0) >= 12.0
     and (o.get('gpu_ram') or 0) >= 12000
     and round((o.get('dph_total') or 100)*100) <= 50]
o.sort(key=lambda x: x['dph_total'])
if not o: print('NONE'); sys.exit()
x=o[0]
print(f\"{x['id']} {x['gpu_name']!r} {x['dph_total']:.4f} cc={x.get('compute_cap')}\")")
[ "$CAND" = "NONE" ] && { err "no candidates"; exit 1; }
OFFER=$(echo "$CAND" | awk '{print $1}')
ok "offer=$CAND"
hr

b "2. Create instance with probe onstart"
RESP=$(VAST_API_KEY="$VAST_API_KEY" VAST_OFFER_ID="$OFFER" VAST_LABEL="$LABEL" \
  ONSTART_PATH="scripts/onstart_probe.sh" \
  ONRUP_BUCKET=onrup ONRUP_DATASET_KEY="admin/smoke/data.jsonl" \
  ONRUP_WEIGHTS_PREFIX="$PREFIX" ONRUP_HEARTBEAT_PREFIX="$PREFIX" \
  ONRUP_LOGS_PREFIX="$PREFIX" ONRUP_MODEL=x ONRUP_MAX_STEPS=1 \
  S3_ENDPOINT="$S3_ENDPOINT" S3_REGION="$S3_REGION" \
  S3_ACCESS_KEY="$S3_ACCESS_KEY" S3_SECRET_KEY="$S3_SECRET_KEY" \
  VAST_DISK="8" python3 scripts/_vast_create.py)
echo "  response: $RESP"
VAST_ID=$(echo "$RESP" | python3 -c "import sys,json; print(json.load(sys.stdin).get('new_contract',''))" 2>/dev/null || true)
[ -n "$VAST_ID" ] || { err "create failed: $RESP"; exit 1; }
ok "instance $VAST_ID"
hr

b "3. Wait up to 6 min for hello.flag"
START_TS=$(date +%s)
DEADLINE=$((START_TS + 360))
SUCCESS=0
while [ "$(date +%s)" -lt "$DEADLINE" ]; do
    if aws --endpoint-url "$S3_ENDPOINT" s3 ls "s3://onrup/${PREFIX}hello.flag" >/dev/null 2>&1; then
        SUCCESS=1
        ok "hello.flag observed at $((($(date +%s) - START_TS))) s"
        break
    fi
    sleep 15
    echo "  [+$(($(date +%s) - START_TS))s] still waiting..."
done

if [ "$SUCCESS" = "1" ]; then
    echo ""
    aws --endpoint-url "$S3_ENDPOINT" s3 cp "s3://onrup/${PREFIX}hello.flag" - 2>/dev/null
    aws --endpoint-url "$S3_ENDPOINT" s3 ls --recursive "s3://onrup/$PREFIX" | sed 's/^/    /'
else
    err "hello.flag NEVER appeared in 6 min — Vast did not execute our onstart"
fi
hr
exit 0
