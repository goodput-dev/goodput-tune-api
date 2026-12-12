#!/usr/bin/env python3
"""Unsloth fine-tuning trainer for onrup live smoke tests.

Behaviour mirrors the Rust `onrup-agent`'s responsibilities, in Python:
  - Heartbeat → write a tiny JSON to B2 every N steps (so the dev box can
    poll for liveness without needing a public onrup API URL).
  - Logs/metrics → write a single Parquet-friendly JSONL shard to B2 at the
    end (rollup-able to the standard prefix).
  - Weights → upload LoRA adapter + tokenizer files to
    `tenants/<id>/runs/<run-id>/weights/final/`.
  - Done flag → write a `done.flag` so the watcher can stop polling without
    waiting for an HTTP 404 on the destroyed box.

Env input:
  ONRUP_BUCKET, ONRUP_DATASET_KEY, ONRUP_WEIGHTS_PREFIX,
  ONRUP_HEARTBEAT_PREFIX, ONRUP_LOGS_PREFIX,
  S3_ENDPOINT, S3_REGION, S3_ACCESS_KEY, S3_SECRET_KEY,
  ONRUP_MODEL (defaults to a small ungated 1B base),
  ONRUP_MAX_STEPS (defaults to 10).
"""

import json
import os
import pathlib
import sys
import time

import boto3
from botocore.config import Config as BotoConfig

BUCKET = os.environ["ONRUP_BUCKET"]
DATASET_KEY = os.environ["ONRUP_DATASET_KEY"]
WEIGHTS_PREFIX = os.environ["ONRUP_WEIGHTS_PREFIX"]
HEARTBEAT_PREFIX = os.environ.get("ONRUP_HEARTBEAT_PREFIX", "")
LOGS_PREFIX = os.environ.get("ONRUP_LOGS_PREFIX", "")
MODEL_NAME = os.environ.get("ONRUP_MODEL", "unsloth/tinyllama-bnb-4bit")
MAX_STEPS = int(os.environ.get("ONRUP_MAX_STEPS", "10"))

s3 = boto3.client(
    "s3",
    endpoint_url=os.environ["S3_ENDPOINT"],
    region_name=os.environ["S3_REGION"],
    aws_access_key_id=os.environ["S3_ACCESS_KEY"],
    aws_secret_access_key=os.environ["S3_SECRET_KEY"],
    # Backblaze B2's S3 endpoint expects virtual-hosted addressing.
    config=BotoConfig(s3={"addressing_style": "virtual"}),
)

WORKSPACE = pathlib.Path("/workspace")
WORKSPACE.mkdir(parents=True, exist_ok=True)
OUTPUT = WORKSPACE / "output"
OUTPUT.mkdir(parents=True, exist_ok=True)
LOG_LINES = []


def log(msg):
    line = f"[{time.strftime('%FT%TZ', time.gmtime())}] {msg}"
    print(line, flush=True)
    LOG_LINES.append(line)


def heartbeat(step, loss, lr):
    if not HEARTBEAT_PREFIX:
        return
    body = json.dumps(
        {
            "ts": int(time.time()),
            "step": step,
            "loss": loss if loss is not None else None,
            "lr": lr if lr is not None else None,
            "instance": os.environ.get("VAST_CONTAINER_ID", "unknown"),
        }
    ).encode()
    try:
        s3.put_object(Bucket=BUCKET, Key=HEARTBEAT_PREFIX + "beat.json", Body=body)
    except Exception as e:
        log(f"heartbeat error: {e}")


def main():
    log(f"unsloth smoke trainer up; model={MODEL_NAME}; max_steps={MAX_STEPS}")

    log(f"downloading dataset s3://{BUCKET}/{DATASET_KEY}")
    s3.download_file(BUCKET, DATASET_KEY, str(WORKSPACE / "data.jsonl"))

    with open(WORKSPACE / "data.jsonl") as fh:
        rows = [json.loads(line) for line in fh if line.strip()]
    log(f"loaded {len(rows)} examples")

    # Accept either ChatML (`messages: [{role, content}, ...]`) or plain `text`.
    texts = []
    for r in rows:
        msgs = r.get("messages")
        if msgs:
            texts.append(
                "\n".join(f"<|{m['role']}|>\n{m['content']}" for m in msgs)
                + "\n<|end|>"
            )
        else:
            texts.append(r.get("text", json.dumps(r)))

    # IMPORTANT: import unsloth FIRST so its monkey-patches land before
    # transformers/trl/peft are imported. Out-of-order imports leave Unsloth's
    # optimizations no-op'd and (in newer versions) trigger an
    # "Unsloth cannot find any torch accelerator" error.
    from unsloth import FastLanguageModel  # noqa: F401  (must come first)
    from datasets import Dataset
    from transformers import TrainingArguments, TrainerCallback
    from trl import SFTTrainer

    ds = Dataset.from_dict({"text": texts})

    log("loading model (this is the slow step)")
    model, tokenizer = FastLanguageModel.from_pretrained(
        model_name=MODEL_NAME,
        max_seq_length=512,
        load_in_4bit=True,
        dtype=None,
    )
    model = FastLanguageModel.get_peft_model(
        model,
        r=16,
        lora_alpha=32,
        target_modules=["q_proj", "k_proj", "v_proj", "o_proj"],
        use_gradient_checkpointing="unsloth",
    )

    args = TrainingArguments(
        per_device_train_batch_size=1,
        gradient_accumulation_steps=1,
        max_steps=MAX_STEPS,
        learning_rate=2e-4,
        logging_steps=1,
        output_dir=str(OUTPUT),
        optim="adamw_torch",
        save_strategy="no",
        report_to="none",
        fp16=True,
        warmup_steps=1,
    )

    class HBCallback(TrainerCallback):
        def on_log(self, args, state, control, logs=None, **kwargs):
            if not logs:
                return
            step = state.global_step
            loss = logs.get("loss")
            lr = logs.get("learning_rate")
            # axolotl-shape so the existing onrup-agent regex would parse this.
            log(
                f"step={step}: loss={loss:.4f} lr={lr:.2e} throughput=0"
                if loss is not None and lr is not None
                else f"step={step}: {logs}"
            )
            heartbeat(step, loss, lr)

    log("starting training")
    trainer = SFTTrainer(
        model=model,
        tokenizer=tokenizer,
        train_dataset=ds,
        dataset_text_field="text",
        max_seq_length=512,
        args=args,
        callbacks=[HBCallback()],
    )
    result = trainer.train()
    log(f"training done: {result}")

    log("saving + uploading adapter")
    trainer.save_model(str(OUTPUT))
    for p in OUTPUT.rglob("*"):
        if not p.is_file():
            continue
        key = WEIGHTS_PREFIX + str(p.relative_to(OUTPUT))
        s3.upload_file(str(p), BUCKET, key)
        log(f"uploaded {key} ({p.stat().st_size} bytes)")

    # Final log shard.
    if LOGS_PREFIX:
        log_key = LOGS_PREFIX + "final.jsonl"
        body = "\n".join(LOG_LINES).encode()
        s3.put_object(Bucket=BUCKET, Key=log_key, Body=body)
        log(f"uploaded {log_key}")

    # Done flag — last write so the watcher only sees this after weights land.
    done_key = WEIGHTS_PREFIX + "done.flag"
    s3.put_object(Bucket=BUCKET, Key=done_key, Body=b"ok\n")
    log(f"wrote {done_key}")
    log("FINETUNE COMPLETE")


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        log(f"FINETUNE FAILED: {exc!r}")
        # Always write done flag so the watcher stops polling. The body carries
        # the failure reason for diagnosis.
        try:
            s3.put_object(
                Bucket=BUCKET,
                Key=WEIGHTS_PREFIX + "done.flag",
                Body=f"err={exc!r}\n".encode(),
            )
        except Exception:
            pass
        sys.exit(1)
