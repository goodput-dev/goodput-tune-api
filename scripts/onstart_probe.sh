#!/usr/bin/env bash
# Minimal Vast onstart probe: write "i ran" to B2 and exit. Confirms whether
# Vast actually executes onstart for our runtype + image. ~30 s end-to-end.

set -u
mkdir -p /workspace
exec > >(tee /workspace/probe.log) 2>&1
echo "[$(date)] probe up; uname=$(uname -a)"

: "${ONRUP_BUCKET:?ONRUP_BUCKET required}"
: "${S3_ENDPOINT:?S3_ENDPOINT required}"
: "${S3_ACCESS_KEY:?S3_ACCESS_KEY required}"
: "${S3_SECRET_KEY:?S3_SECRET_KEY required}"
: "${ONRUP_WEIGHTS_PREFIX:?ONRUP_WEIGHTS_PREFIX required}"

# Install awscli the fast way and use it for the marker.
apt-get update -qq || true
apt-get install -y -qq curl unzip || true
curl -sS "https://awscli.amazonaws.com/awscli-exe-linux-x86_64.zip" -o /tmp/aws.zip || true
( cd /tmp && unzip -q aws.zip && ./aws/install >/dev/null ) || true

mkdir -p /root/.aws
cat > /root/.aws/config <<CFG
[default]
region = ${S3_REGION:-us-west-000}
CFG
cat > /root/.aws/credentials <<CRD
[default]
aws_access_key_id = ${S3_ACCESS_KEY}
aws_secret_access_key = ${S3_SECRET_KEY}
CRD

echo "ran=$(date -u +%FT%TZ) hostname=$(hostname)" > /tmp/hello.flag
aws --endpoint-url "$S3_ENDPOINT" s3 cp /tmp/hello.flag \
    "s3://${ONRUP_BUCKET}/${ONRUP_WEIGHTS_PREFIX}hello.flag"
aws --endpoint-url "$S3_ENDPOINT" s3 cp /workspace/probe.log \
    "s3://${ONRUP_BUCKET}/${ONRUP_WEIGHTS_PREFIX}probe.log" || true
echo "[$(date)] probe done"
sleep 60
exit 0
