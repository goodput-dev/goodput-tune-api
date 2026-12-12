#!/usr/bin/env python3
"""Restricted OpenAI-compatible inference client for evaluation jobs."""

from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.request


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--alias", choices=("a", "b"), required=True)
    parser.add_argument("--request", required=True)
    parser.add_argument("--output", required=True)
    args = parser.parse_args()

    base_url = os.environ[f"ONRUP_EVAL_ENDPOINT_{args.alias.upper()}"]
    token = os.environ["ONRUP_EVAL_TOKEN"]
    with open(args.request, "rb") as request_file:
        payload = request_file.read()

    request = urllib.request.Request(
        f"{base_url.rstrip('/')}/v1/chat/completions",
        data=payload,
        headers={
            "Authorization": f"Bearer {token}",
            "Content-Type": "application/json",
            "User-Agent": "onrup-evaluation-harness/1",
        },
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=120) as response:
            body = response.read()
    except urllib.error.HTTPError as error:
        sys.stderr.write(f"inference endpoint returned HTTP {error.code}\n")
        return 1

    parsed = json.loads(body)
    with open(args.output, "w", encoding="utf-8") as output_file:
        json.dump(parsed, output_file, separators=(",", ":"))
        output_file.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
