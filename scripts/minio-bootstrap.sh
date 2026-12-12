#!/usr/bin/env bash
# Bootstrap MinIO for local-dev. Creates a single `onrup` bucket.
# Idempotent: safe to re-run.
#
# Requires: mc (https://min.io/docs/minio/linux/reference/minio-mc.html).
#
# Reads S3_ENDPOINT / S3_ACCESS_KEY / S3_SECRET_KEY from .env if present.

set -euo pipefail

ENDPOINT="${S3_ENDPOINT:-http://localhost:9000}"
ACCESS_KEY="${S3_ACCESS_KEY:-onrup}"
SECRET_KEY="${S3_SECRET_KEY:-onruplocal}"

if ! command -v mc >/dev/null; then
    echo "error: mc (MinIO client) not installed."
    echo "  brew install minio/stable/mc"
    echo "  or: https://min.io/docs/minio/linux/reference/minio-mc.html"
    exit 1
fi

echo "→ alias onrup-local..."
mc alias set onrup-local "$ENDPOINT" "$ACCESS_KEY" "$SECRET_KEY" >/dev/null

echo "→ bucket onrup..."
mc mb -p onrup-local/onrup >/dev/null 2>&1 || true
mc anonymous set none onrup-local/onrup >/dev/null

echo "✓ MinIO bootstrap done. All data lives under s3://onrup/ with"
echo "  admin/ and tenants/<tenant_id>/ as the two top-level prefixes."
