# Reliability & cleanup

The most safety-critical path in the system. GPU rental marketplaces keep charging for **storage** even when an instance is **stopped**. A leaked instance is a real, recurring bill.

The platform's promise — "press go and we handle it; you never see the rental marketplaces" — depends on never leaking, on any marketplace onrup consumes from. Three independent layers enforce this. Belt + suspenders + airbag.

## Layer 1 — Heartbeat (in-band, fast)

The in-instance agent ([in-instance-agent.md](in-instance-agent.md)) heartbeats the control plane every 30 s. The control plane tracks `last_heartbeat_at` on the `instances` row.

```
N consecutive misses  →  orchestrator: Instance.Live → Lost
                         ├── fire vastai destroy
                         ├── void pending CreditTransaction
                         └── parent FSM (Run or Pod) handles resume
```

`N` defaults to 3 (≈ 90 s of no contact). Tighter than that produces false-positive Losts during transient network blips; looser leaves money on the table.

**Resume on Lost (training):**
- The Run FSM transitions back to `Matching`.
- The next instance's onstart pulls from `checkpoints/<latest_step>/`. Loss-window is bounded by `checkpoint_every_minutes`.

**Resume on Lost (serving):**
- The Pod FSM transitions to `Lost`.
- The orchestrator warms a fresh Pod for every attached deployment.
- The gateway routes around the dead pod immediately; attached deployments enter `Warming` until the new pod reports Live. Gateway buffers requests during this window the same way it does cold-start.

This layer catches the common case (host crashed, network unreachable, agent killed by OOM-killer). It fails when:
- The control plane itself is down (split-brain — agent fine, can't reach us).
- The agent is alive but the instance shouldn't be (cancellation that didn't propagate).
- The heartbeat code has a bug.

For all of those: layer 2.

## Layer 2 — Janitor sweep (out-of-band, paranoid, multi-marketplace)

`onrup janitor` runs every 5 minutes. Its loop iterates over **every configured marketplace** ([marketplaces.md](marketplaces.md)):

```
For each configured marketplace:
  1. Call marketplace.list_owned_instances()  — every onrup-owned instance there.
  2. SELECT * FROM instances WHERE marketplace_id = <m> AND state IN ('Bid','Live','Draining','Lost').
  3. JOIN by (marketplace_id, marketplace_instance_id).
```

Three classifications produce three actions, applied per-marketplace:

| Classification | Definition | Action |
|----------------|------------|--------|
| **Orphan** | Live on the marketplace side, no matching live FSM | `marketplace.destroy_instance()` immediately. Write to `s3://onrup/admin/reconciliation/<date>.parquet` with `(marketplace, kind=orphan)`. Alert if frequent. |
| **Stale** | Live on the marketplace side, FSM in a terminal state (`Succeeded`, `Failed`, `Cancelled`, `Lost`, `Destroyed`) | `marketplace.destroy_instance()`. Alert: heartbeat path failed to propagate. |
| **TTL-expired** | `created_at + max_lifetime_seconds < now`, regardless of FSM state | `marketplace.destroy_instance()`. High-severity alert if FSM is still `Live` — runaway training. |

The janitor doesn't know about Runs or Pods at the level of "should I let this finish?" — it only knows whether the parent FSM permits the instance to exist *now*. If it doesn't, the box dies.

**Why an out-of-band sweep:** layer 1 fails when the heartbeat path fails; layer 2 explicitly does not depend on heartbeats. It uses each marketplace's own list-instances API as ground truth.

**Marketplace isolation in failure**: a marketplace going unreachable doesn't leak instances on other marketplaces. The janitor's loop catches the unreachable marketplace's failure, alerts admin, and continues with the reachable ones. The unreachable marketplace gets re-tried on the next sweep.

The janitor is itself a critical piece: if it's down, the system is one heartbeat-failure away from a leak across **every** marketplace. It runs as a tokio task in `onrup all-in-one` for local; in prod each control-plane host runs one and they coordinate via a Postgres advisory lock so only one sweep is in flight at a time.

## Layer 3 — TTL backstop (in-image, unconditional)

At boot, the onstart script schedules an `at` job for `MAX_LIFETIME_SECONDS` from now to call **the right marketplace's destroy command** with the marketplace-issued API key (e.g., `vastai destroy …`, `runpodctl remove pod …`). The Tera template renders the correct primitive based on which marketplace fulfilled the offer. This runs on the box itself — independent of the control plane, independent of network reachability.

Defaults:
- Training instances: **24 h** (override per-template if a Run is expected to be longer; templates declare `expected_minutes_per_1k_rows` × dataset size, and the orchestrator picks `max(default, 1.5 × expected)`).
- Serving replicas: **7 days**. Long-lived but not eternal — long pod lifetimes accrue subtle drift (dirty page cache, leaked file handles, kernel issues). Serving cycles every week minimum.

If layers 1 and 2 both fail (control plane down + janitor stuck for hours + agent broken), the box still dies on its own at TTL.

**Belt + suspenders + airbag.** Nothing's perfect; redundancy is.

## Cleanup is also financial

Every cleanup path **voids the matching `CreditTransaction`** for the unfinished portion. Tenants do not pay for time we couldn't deliver.

Specifically:

| Path | Ledger action |
|------|---------------|
| Run completes successfully | Reservation `Pending → Posted` |
| Run cancelled mid-train | Reservation `Pending → Voided`; the spent portion becomes a new `Posted` debit |
| Run failed (technical, our fault) | Reservation `Pending → Voided`; admin reviews whether a courtesy credit applies |
| Run failed (template/data fault, tenant's input) | Reservation `Pending → Voided`; the spent portion becomes a `Posted` debit |
| Instance Lost mid-train | No ledger action on the Lost — it's transparent to the tenant; the Run continues on a fresh instance |
| Instance Orphaned (janitor cleanup) | The associated reservation (if any) is `Voided`; alert raised |
| Pod cycled at TTL | All hours up to TTL `Posted` per attached deployment's split share |

The **"spent portion"** is computed from the in-instance cost meter, capped at the heartbeat we last received. If the box died and we never got the final meter, we use the heartbeat right before the death — never speculate upward.

## Failure-mode catalogue

Verification test #8 in the plan: every failure mode ends with both `vastai destroy` invoked and the matching `CreditTransaction` voided.

| Failure | Detected by | Cleanup |
|---------|-------------|---------|
| Heartbeat lost (host crash) | Layer 1 (orchestrator after `N` misses) | destroy + void unfinished |
| Agent crashed (binary bug) | Layer 1 (no heartbeats) | destroy + void unfinished |
| Control plane crashed | Layer 2 on recovery, Layer 3 if extended | destroy on resume; void unfinished |
| Network partition | Layer 2 (janitor uses rental API directly) | destroy, void unfinished |
| Host disappeared from rental side | Layer 1 (no heartbeats); Layer 2 confirms gone | mark Lost, resume from checkpoint, void only the irrecoverable portion |
| Tenant cancels mid-run | Run FSM `Cancelled` → cleanup task | destroy + void unfinished |
| Run failed (OOM, bad config) | Trainer non-zero exit → agent reports | destroy + void unfinished |
| Pod dies (serving) | Layer 1 (Pod heartbeats) | warm fresh pod for attached deployments; cost split closes at the heartbeat |
| Janitor itself down | Layer 3 still applies; alert when it doesn't run for >2 sweep intervals | TTL kills any orphan eventually |

## Retry budgets

To avoid pathological retry loops (a bad template that fails on every host):

- `Matching` retry budget: 5 attempts, then `Failed`. Resets if the orchestrator gets a fresh template version.
- `Provisioning` retry budget: 3 attempts. Each failure adds the host to the blacklist with TTL.
- Instance `Lost` → resume retry budget: 2 attempts. After this, the Run is `Failed` rather than thrashing checkpoints.

These are constants in `scoring_config` adjacent settings, tunable.

## Checkpoint-resume contract

When the orchestrator handles a `Lost`, it issues a new instance whose onstart runs:

```bash
rclone copy s3:.../runs/$RUN_ID/checkpoints/ ./out --transfers=8
```

If the prefix is empty (Lost before first checkpoint), the trainer starts fresh. The Run row tracks `restart_count`; retry budget exhaustion fires `Failed`.

The trainer's resume path (axolotl, unsloth, TRL) is library-managed: they detect existing weight files in the output dir and resume optimiser state. No onrup-side merging.

## What to build first

In order:

1. `onrup-core::cleanup` — the cleanup helper that destroys an instance + voids a reservation atomically. Used by every layer.
2. `onrup janitor` — the out-of-band sweep. Single tokio task; advisory-locked across hosts. Ship at v0.1.
3. The TTL backstop in onstart (literally one `at` line). Ship at v0.1.
4. Heartbeat tracking and Lost detection in `onrup train-orchestrator`. Ship at v0.1.

Test it adversarially: kill the agent, kill the control plane, make the rental API unreachable — verify each layer triggers within its expected window.
