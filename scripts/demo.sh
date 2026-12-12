#!/usr/bin/env bash
#
# End-to-end API tour against the locally running onrup API.
#
# Walks through every milestone shipped so far (M3-M5):
#   - dev-login as admin@local
#   - GET /v1/me
#   - POST /v1/keys, list, revoke
#   - POST /v1/datasets (multipart, sharegpt → ChatML)
#   - GET /v1/datasets, detail, /report
#   - one tick of the mock marketplace poller
#
# Requires the API to be running (e.g. via `just api` in another terminal).

set -euo pipefail

API="${ONRUP_API:-http://127.0.0.1:8080}"

# ─── pretty colour helpers ────────────────────────────────────────────────────
b()  { printf '\033[1m%s\033[0m\n' "$*"; }
ok() { printf '  \033[32m✓\033[0m %s\n' "$*"; }
err(){ printf '  \033[31m✗\033[0m %s\n' "$*" >&2; }
hr() { printf '\033[2m%*s\033[0m\n' 76 '' | tr ' ' '─'; }

need() {
  command -v "$1" >/dev/null 2>&1 || { err "need '$1' on PATH"; exit 1; }
}
need curl; need jq

b "0. Health"
curl -sS "$API/healthz" >/dev/null && ok "$API/healthz"
hr

b "1. Dev-login as admin@local (M4)"
LOGIN_RESP=$(curl -sS -X POST "$API/dev/login" \
  -H 'content-type: application/json' \
  -d '{"email":"admin@local"}')
TOKEN=$(echo "$LOGIN_RESP" | jq -r .access_token)
TENANT_ID=$(echo "$LOGIN_RESP" | jq -r .tenant_id)
ok "tenant_id  $TENANT_ID"
ok "session JWT (${#TOKEN} chars)"
hr

b "2. GET /v1/me with session JWT (M4)"
curl -sS "$API/v1/me" -H "Authorization: Bearer $TOKEN" | jq
hr

b "3. Mint an API key (M4)"
KEY_RESP=$(curl -sS -X POST "$API/v1/keys" \
  -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"label":"demo-cli","scopes":["*"]}')
API_KEY=$(echo "$KEY_RESP" | jq -r .key)
KEY_ID=$(echo "$KEY_RESP" | jq -r .id)
ok "key id $KEY_ID"
ok "JWT (${#API_KEY} chars)"
hr

b "4. GET /v1/me using the API key (different auth path)"
curl -sS "$API/v1/me" -H "Authorization: Bearer $API_KEY" | jq
hr

b "5. Revoke the API key, verify it now fails (M4)"
curl -sS -o /dev/null -w "  DELETE /v1/keys/$KEY_ID → %{http_code}\n" \
  -X DELETE "$API/v1/keys/$KEY_ID" -H "Authorization: Bearer $TOKEN"
curl -sS -o /dev/null -w "  GET /v1/me w/ revoked key → %{http_code}\n" \
  "$API/v1/me" -H "Authorization: Bearer $API_KEY"
hr

b "6. Upload a sharegpt JSONL → ChatML conversion (M5)"
SAMPLE=$(mktemp -t onrup-sample.XXXXXX.jsonl)
cat > "$SAMPLE" <<'EOF'
{"conversations":[{"from":"human","value":"hi"},{"from":"gpt","value":"hello"}]}
{"conversations":[{"from":"human","value":"what is 2+2?"},{"from":"gpt","value":"4"}]}
{"conversations":[{"from":"system","value":"be concise"},{"from":"human","value":"ping"},{"from":"gpt","value":"pong"}]}
EOF

UPLOAD_RESP=$(curl -sS -X POST "$API/v1/datasets" \
  -H "Authorization: Bearer $TOKEN" \
  -F "name=demo-$(date +%s)" \
  -F 'source_format=jsonl-sharegpt' \
  -F 'target_formats=sft-chatml' \
  -F "file=@$SAMPLE")
echo "$UPLOAD_RESP" | jq
if ! echo "$UPLOAD_RESP" | jq -e '.id != null and .error == null' >/dev/null; then
  rm -f "$SAMPLE"
  err "dataset upload failed"
  exit 1
fi
DSET_ID=$(echo "$UPLOAD_RESP" | jq -r .id)
rm -f "$SAMPLE"
ok "dataset id $DSET_ID"
hr

b "7. GET /v1/datasets/$DSET_ID/report"
curl -fsS "$API/v1/datasets/$DSET_ID/report" -H "Authorization: Bearer $TOKEN" | jq
hr

b "8. Marketplace poller — one mock tick (M3)"
cargo run --quiet -p onrup -- marketplace-poller --marketplace mock --once
hr

b "9. Object storage contents (admin + tenant prefixes)"
docker run --rm --network host --entrypoint sh minio/mc:latest -c "
  mc alias set local http://localhost:9000 onrup onruplocal >/dev/null
  echo 'admin/ prefix:'
  mc ls --recursive local/onrup/admin/ 2>/dev/null || echo '(empty)'
  echo
  echo 'tenants/${TENANT_ID}/ prefix:'
  mc ls --recursive local/onrup/tenants/${TENANT_ID}/ 2>/dev/null || echo '(empty)'
"
hr

b "Done."
echo "  Tenant:    $TENANT_ID"
echo "  Dataset:   $DSET_ID"
echo
echo "Inspect more:"
echo "  just psql           # poke the DB"
echo "  just minio-ls       # list all object storage"
echo "  just list-templates # see the v0.1 catalog"
