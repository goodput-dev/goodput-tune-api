#!/usr/bin/env bash
# Build + push the onrup Unsloth trainer image to Docker Hub.
#
# Why this is a script instead of inline in CI / the smoke runner:
# - Buildx cross-build on Apple Silicon → linux/amd64 takes 15–25 min
#   (qemu emulation of pip install).
# - Push is to an external registry (Docker Hub), which the onrup harness
#   shouldn't authenticate to on its own — wallet-pattern decisions stay
#   with the operator.
#
# Pre-reqs:
#   - OrbStack (or Docker Desktop) running with buildx available
#   - `docker login -u <user>` succeeded against Docker Hub already, OR
#     a config at $DOCKER_CONFIG holds an auth blob for index.docker.io.
#   - The trainer code at scripts/train_unsloth.py is up-to-date.
#
# Usage:
#   ./scripts/build_trainer_image.sh                    # 0.1.0 + latest tags
#   IMAGE_TAG=dev ./scripts/build_trainer_image.sh      # custom tag
#
# After the push completes, the live smoke (scripts/smoke_train_live.sh +
# scripts/onstart_unsloth.sh) can switch to a 5-line onstart that just
# `docker run`s this image instead of pip-installing on every boot.

set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

IMAGE_REPO=${IMAGE_REPO:-doom2quake/onrup-trainer-unsloth}
IMAGE_TAG=${IMAGE_TAG:-0.1.0}
PLATFORM=${PLATFORM:-linux/amd64}

echo "Building $IMAGE_REPO:$IMAGE_TAG (and :latest) for $PLATFORM"
echo "Dockerfile: $ROOT/Dockerfile.trainer"
echo

docker buildx build \
    --platform "$PLATFORM" \
    --progress=plain \
    -t "$IMAGE_REPO:$IMAGE_TAG" \
    -t "$IMAGE_REPO:latest" \
    -f Dockerfile.trainer \
    --push \
    "$ROOT"

echo
echo "✓ Pushed $IMAGE_REPO:$IMAGE_TAG and $IMAGE_REPO:latest"
echo
echo "Next: bring up the lean onstart that uses this image:"
echo "  ./scripts/smoke_train_live.sh           # uses scripts/onstart_unsloth.sh"
