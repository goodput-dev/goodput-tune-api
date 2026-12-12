#!/usr/bin/env python3
"""Tiny helper invoked by smoke_train_live.sh — PUT /asks/<id>/ with the
rendered onstart + env. Reads everything from env vars so the surrounding
bash doesn't have to escape JSON.

Required env:
  VAST_API_KEY, VAST_OFFER_ID, VAST_LABEL, ONSTART_PATH (file)
  ONRUP_BUCKET, ONRUP_DATASET_KEY, ONRUP_WEIGHTS_PREFIX,
  ONRUP_HEARTBEAT_PREFIX, ONRUP_LOGS_PREFIX, ONRUP_MODEL, ONRUP_MAX_STEPS,
  S3_ENDPOINT, S3_REGION, S3_ACCESS_KEY, S3_SECRET_KEY
Optional:
  VAST_IMAGE (default pytorch/pytorch:2.4.0-cuda12.4-cudnn9-devel)
  VAST_DISK (default 30)
"""
import json
import os
import ssl
import sys
import urllib.error
import urllib.request


def env(name, default=None):
    v = os.environ.get(name, default)
    if v is None:
        raise SystemExit(f"missing env: {name}")
    return v


def main():
    with open(env("ONSTART_PATH")) as fh:
        onstart = fh.read()
    payload = {
        "client_id": "me",
        # Default to the pre-built pinned image so the host doesn't have to
        # pip-install Unsloth on every boot. Override via VAST_IMAGE for ad-hoc
        # experiments.
        "image": env("VAST_IMAGE", "doom2quake/onrup-trainer-unsloth:latest"),
        "disk": int(env("VAST_DISK", "30")),
        "label": env("VAST_LABEL"),
        "onstart": onstart,
        "env": {
            "ONRUP_BUCKET": env("ONRUP_BUCKET"),
            "ONRUP_DATASET_KEY": env("ONRUP_DATASET_KEY"),
            "ONRUP_WEIGHTS_PREFIX": env("ONRUP_WEIGHTS_PREFIX"),
            "ONRUP_HEARTBEAT_PREFIX": env("ONRUP_HEARTBEAT_PREFIX"),
            "ONRUP_LOGS_PREFIX": env("ONRUP_LOGS_PREFIX"),
            "ONRUP_MODEL": env("ONRUP_MODEL"),
            "ONRUP_MAX_STEPS": env("ONRUP_MAX_STEPS"),
            "S3_ENDPOINT": env("S3_ENDPOINT"),
            "S3_REGION": env("S3_REGION"),
            "S3_ACCESS_KEY": env("S3_ACCESS_KEY"),
            "S3_SECRET_KEY": env("S3_SECRET_KEY"),
        },
        "use_jupyter_lab": False,
        # IMPORTANT: must be "ssh" (vast's SSH-with-onstart wrapper) for
        # onstart to actually execute on the pytorch/pytorch image. The string
        # "ssh_direc" was a transcription error from an old Vast example that
        # caused onstart to silently skip on every probe we tried; staying with
        # "ssh" matches the rullur-builder reference instance.
        "runtype": "ssh",
    }
    body = json.dumps(payload).encode()
    req = urllib.request.Request(
        f"https://console.vast.ai/api/v0/asks/{env('VAST_OFFER_ID')}/",
        data=body,
        method="PUT",
        headers={
            "Authorization": f"Bearer {env('VAST_API_KEY')}",
            "Content-Type": "application/json",
        },
    )
    try:
        with urllib.request.urlopen(req, context=ssl.create_default_context()) as r:
            sys.stdout.write(r.read().decode())
    except urllib.error.HTTPError as e:
        sys.stdout.write(e.read().decode())
        sys.exit(2)


if __name__ == "__main__":
    main()
