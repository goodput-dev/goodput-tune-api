# In-instance agent

A single Rust binary that runs on every rented GPU instance. It's the only onrup process on the box, and its behaviour is deliberately small.

## Two responsibilities

1. **Egress the box** — push everything important off-instance, into object storage and the control plane, in real time.
2. **Self-destruct on done** — when training finishes, when serving idles, or when the TTL backstop fires — the box always dies.

That's it. The agent does not orchestrate, does not receive commands inbound, does not make decisions about what to train or serve. It's a streaming I/O daemon with a kill switch.

## Why this shape

Dependent on the platform's reliability story:
- The box can be killed by the host at any moment.
- The control plane can be unreachable for arbitrary windows.
- We must never lose more than one checkpoint-interval of training work.
- We must never leave a box paying storage costs after the work is done.

Pushing everything outbound + an unconditional kill switch is the only architecture that survives all of these.

## Inbound surface: zero

The agent does not run any inbound listeners. No SSH service it can hand out. No HTTP server. No RPC. The control plane communicates intent via a polled S3 sentinel:

- `runs/<run_id>/control/stop.flag` (training)
- `serving/<deployment_id>/control/drain.flag` (serving — applied per replica via key)

The agent polls these every 30 s. If present, drain and self-destruct. This is intentionally one-way: the agent's outbound credentials don't grant inbound access to the box.

## Outbound surface

Three streams, all to object storage; one heartbeat to the control plane.

### 1. Logs (line-batched Parquet)

stdout/stderr from the trainer or inference engine, captured via PTY, batched into rows of `(ts, level, line)`, flushed to `runs/<run_id>/logs/<shard>.parquet` (training) or `serving/<deployment_id>/replica-logs/<replica_id>/<shard>.parquet` (serving) every 30 s or 10k rows.

### 2. Metrics (parsed Parquet)

Trainer-specific parsers extract structured metrics:
- axolotl/unsloth: regex over output lines (`{step}: loss={x} lr={y} throughput={z}`).
- TRL: same approach, different patterns.
- vLLM/SGLang: scrape Prometheus-format metrics endpoint locally and convert.

Output: `runs/<run_id>/metrics/<shard>.parquet` (training), `serving/<deployment_id>/access-logs/<shard>.parquet` (serving — gateway also writes here for cross-cutting view).

### 3. Checkpoints (training only)

Every `checkpoint_every_minutes` (template setting), the agent runs an `aws-sdk-s3`-driven sync of the trainer's output directory to `runs/<run_id>/checkpoints/<step>/`. Background task; trainer continues.

Retention: keep last 5 checkpoints on S3, delete older. Lifecycle rule (object-storage.md) deletes the entire `checkpoints/` prefix 30 days post-Run.

### 4. Heartbeat + cost meter (control plane)

Every 30 s, `POST /internal/heartbeat` with:

```json
{
  "instance_id": "uuid",
  "parent_kind": "run" | "pod",
  "parent_id": "uuid",
  "step": 1234,
  "loss": 0.42,
  "throughput_tps": 950,
  "uptime_seconds": 8400,
  "elapsed_dph_cents": 117
}
```

The control plane tracks last-heartbeat-at on the instance row. `N` (default 3) consecutive misses → orchestrator marks the Instance `Lost`. See [reliability.md](reliability.md).

## Self-destruct

Three triggers, any one suffices:

1. **Trainer/server exits cleanly** (training done, or pod retired).
2. **TTL backstop** (`max_lifetime_seconds` from creation, scheduled at boot via `at`).
3. **Control flag observed** (S3 sentinel, polled).

The destroy sequence:

```
1. SIGTERM the trainer/server, wait up to 60s for clean exit.
2. Final flush: log shards, metric shards, checkpoint sync (training).
3. Upload final weights (training only) to runs/<run_id>/weights/final/.
4. Mark heartbeat with terminal=true and reason.
5. Exec: vastai destroy <CONTAINER_ID> --api-key $VAST_API_KEY
```

Step 5 destroys the box. The agent doesn't try to verify destruction succeeded; if it didn't, the janitor catches it within 5 minutes. **Belt + suspenders is the design.**

## Credentials

At boot, the agent receives:
- **Scoped, short-lived S3 credentials** for `runs/<run_id>/*` (or `serving/<deployment_id>/*`) only. Read on the base-models cache.
- **The rental API key** (so it can self-destruct).
- **HF token** (read-only, scoped to the tenant — for pulling base models if not yet cached).

It does **not** receive:
- The master S3 credentials.
- Other tenants' identifiers, budgets, or run details.
- The control plane's database credentials.

Compromise of an agent compromises one Run / one replica's S3 prefix and the right to self-destruct one rental instance. Blast radius is bounded, by design. See [security.md](security.md).

## What the agent does NOT do

- **Does not auth tenants on the inference path.** That's the gateway's job. The agent receives requests already authenticated.
- **Does not download other Runs' weights.** Strictly its own prefix.
- **Does not make business decisions.** Training hyperparameters come from the materialised onstart config; the agent doesn't know what they mean.
- **Does not patch its own binary.** Same agent version through a Run/replica's life. Updates come via new instances using the new version, baked into the base image.

## Building the agent

It's a small Rust crate. The dependency list is intentionally short:

- `tokio` — async runtime.
- `aws-sdk-s3` — S3 I/O. Same crate as the control plane's `onrup-storage` for code reuse.
- `arrow` + `parquet` — for shard writing.
- `reqwest` — heartbeat POSTs.
- `pty-process` — capturing trainer/server stdout/stderr.

Build target: `x86_64-unknown-linux-musl` for a fully static binary. The build artefact lives at `s3://onrup/admin/agent/<version>/onrup-agent` and is fetched by the onstart script on every boot. Versioning is per-release; an instance's agent is whatever version was current when it booted.

## What to build first

1. The heartbeat client (just `reqwest::post` + a 30 s tokio interval).
2. The Parquet shard writer (reusable for logs, metrics, access logs — same shape, different schemas).
3. The PTY capture for stdout/stderr.
4. The trainer-output regex parser (start with axolotl; add unsloth/TRL as templates require).
5. The S3 sentinel poller for the stop flag.
6. The self-destruct executor.

End-to-end smoke: launch a real instance with a `sleep 60 && exit 0` "trainer," verify logs/metrics/heartbeats land, verify the box destroys itself.
