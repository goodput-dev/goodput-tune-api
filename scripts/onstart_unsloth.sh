#!/usr/bin/env bash
# Vast onstart for the onrup Unsloth smoke — short version (post-image).
#
# Designed to run INSIDE doom2quake/onrup-trainer-unsloth, which already
# ships pinned python/torch/cuda/transformers/trl/accelerate/peft/datasets/
# bitsandbytes/unsloth + aws CLI v2 + the trainer at /workspace/train.py.
#
# So the entire onstart is:
#   1. set up AWS credentials for B2
#   2. exec /workspace/train.py
#   3. ship onstart.log + done.flag to B2 regardless of outcome
#
# Lessons baked from iter-1..iter-7 against Vast.ai live:
#   - awscli was deferred behind pip in earlier iterations; here it's in the
#     image so observability lands within seconds of boot
#   - `import unsloth` must come first (handled inside train.py)
#   - no `pip --force-reinstall` (would nuke the image's CUDA-matched torch)

set -u
mkdir -p /workspace
cd /workspace
exec > >(tee /workspace/onstart.log) 2>&1
echo "[$(date)] onrup onstart up; $(uname -a)"

: "${ONRUP_BUCKET:?ONRUP_BUCKET required}"
: "${S3_ENDPOINT:?S3_ENDPOINT required}"
: "${S3_ACCESS_KEY:?S3_ACCESS_KEY required}"
: "${S3_SECRET_KEY:?S3_SECRET_KEY required}"
: "${ONRUP_WEIGHTS_PREFIX:?ONRUP_WEIGHTS_PREFIX required}"
: "${ONRUP_DATASET_KEY:?ONRUP_DATASET_KEY required}"

# 1. AWS credentials for boto3 + aws cli.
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

# Sanity: confirm the image has what we expect.
echo "----- env -----"
nvidia-smi || true
python3 -c "import torch; print('torch', torch.__version__, 'cuda', torch.version.cuda, 'gpu_count', torch.cuda.device_count())" || true
python3 -c "import unsloth; print('unsloth', unsloth.__version__)" || true
echo "----- /env -----"

# 2. Boot marker — proves the image actually started.
echo "boot=$(date -u +%FT%TZ) hostname=$(hostname)" > /tmp/boot.flag
aws --endpoint-url "$S3_ENDPOINT" s3 cp /tmp/boot.flag \
    "s3://${ONRUP_BUCKET}/${ONRUP_WEIGHTS_PREFIX}boot.flag" || true
aws --endpoint-url "$S3_ENDPOINT" s3 cp /workspace/onstart.log \
    "s3://${ONRUP_BUCKET}/${ONRUP_WEIGHTS_PREFIX}onstart.log" || true

# Background log shipper so we can watch progress live during training.
(
    while true; do
        aws --endpoint-url "$S3_ENDPOINT" s3 cp /workspace/onstart.log \
            "s3://${ONRUP_BUCKET}/${ONRUP_WEIGHTS_PREFIX}onstart.log" 2>/dev/null || true
        sleep 15
    done
) &
LOG_SHIPPER=$!

# 3. Run the trainer (baked into the image at /workspace/train.py).
echo "[$(date)] running /workspace/train.py"
python3 -u /workspace/train.py
TRAINER_RC=$?
echo "[$(date)] trainer rc=$TRAINER_RC"

# 4. Final log + done.flag belt-and-braces.
aws --endpoint-url "$S3_ENDPOINT" s3 cp /workspace/onstart.log \
    "s3://${ONRUP_BUCKET}/${ONRUP_WEIGHTS_PREFIX}onstart.log" || true
kill "$LOG_SHIPPER" 2>/dev/null || true

if [ "$TRAINER_RC" -ne 0 ] && \
   ! aws --endpoint-url "$S3_ENDPOINT" s3 ls "s3://${ONRUP_BUCKET}/${ONRUP_WEIGHTS_PREFIX}done.flag" >/dev/null 2>&1; then
    echo "rc=$TRAINER_RC trainer failed without writing done.flag; backfilling" \
        | aws --endpoint-url "$S3_ENDPOINT" s3 cp - "s3://${ONRUP_BUCKET}/${ONRUP_WEIGHTS_PREFIX}done.flag" || true
fi

sleep 20
exit "$TRAINER_RC"
