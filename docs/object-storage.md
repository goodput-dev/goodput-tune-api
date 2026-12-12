# Object storage

The source of truth for everything that isn't metadata. Postgres rows hold S3 keys; the bytes live here.

**One bucket, two top-level prefixes.** Hetzner Object Storage in prod
(`*.your-objectstorage.com`), MinIO in dev. The S3 API is the abstraction; same
`aws-sdk-s3` code path either way.

(This page previously said "two buckets", and §Credentials below still refers to
a bucket per tenant. Both are stale. `onrup_storage::paths::BUCKET` is a single
`onrup` bucket and the scoped clients enforce prefixes inside it — that is what
ships. Per-tenant buckets would also collide with the provider's per-account
bucket count, so the prefix model is the intended design, not a shortcut.)

- `s3://onrup/tenants/<tenant>/` — per-tenant data. Datasets, weights, run artefacts, deployment artefacts.
- `s3://onrup/admin/` — operator data. GPU snapshots, forecasts, reconciliation, blacklist.

Cross-tenant reads are forbidden in code, not just by ACL. The `onrup-storage` crate's `client_for_tenant(tenant_id)` returns a wrapper hard-coded to that tenant's bucket prefix. There is no `client_any()` for tenant data.

## Capacity: two hard ceilings

Hetzner Object Storage caps **each bucket** at:

| Limit        | Hard ceiling | Plan | Provision | Cut over |
|--------------|-------------:|-----:|----------:|---------:|
| Objects      |   50,000,000 |  80% |       85% |      90% |
| Stored bytes |       100 TB |  80% |       85% |      90% |

They are independent, and whichever binds first is the one that matters. At the
limits the implied average object is 2 MB (`100 TB / 50M`).

The consequence that catches people out: **a workload whose objects are much
smaller than 2 MB exhausts the object count long before the byte capacity, and
compression makes that worse rather than better** — it reduces bytes while
leaving object count untouched. Packing small records into larger objects is the
only remedy that moves the binding constraint.

onrup's log pipeline is exactly that shape: msgpack hot shards flush every 30
seconds per stream and can be a few hundred bytes each. What keeps it bounded is
that they are transient — `log-rollup` deletes consumed shards after writing the
hourly Parquet, and `recompactor` deletes those after the daily roll-up. Steady
state is therefore set by *retained artefacts*, not by run duration.

Two things are not bounded by that:

1. **Incomplete multipart uploads.** An abandoned browser upload leaves stored
   parts that `ListObjects` does not return. They are invisible to every other
   accounting path yet still billed and still counted against the account.
   `onrup storage-janitor` (daily CronJob) aborts uploads older than 48h. The
   24h session TTL in `/v1/data-assets/uploads` is only meaningful because that
   job runs.
2. **Any new object class without a reclamation path.** It becomes a permanent
   floor under the object count. Every new class must ship with one.

`onrup storage-janitor` also reports objects, bytes, mean object size, and which
ceiling is binding. Treat those numbers as the **lower bound** they are: a LIST
scan cannot see versions, delete markers, or the incomplete uploads above.
Provider account totals remain the authority, and the 10% reserve stays.

### When a bucket fills

onrup is single-bucket today and there is no rollover implementation. Before the
first bucket reaches the plan threshold, one is needed, and the design is not
free: all configured buckets have to form one logical keyspace, or existing
manifests holding logical keys break. The shape that works —
ordered bucket set, writes to the newest, reads falling back newest-first,
create-if-absent checked across all buckets, deletes applied to all so an older
copy cannot resurface — is documented in the sibling `newsapi-alt` project,
which runs it in production against the same provider. Adopt that rather than
inventing a second answer.

## Provider capability differences

S3-compatible does not mean interchangeable. Verify with `onrup storage-probe`
before pointing any environment at a new endpoint:

| Capability | Hetzner | MinIO | Backblaze B2 |
|---|---|---|---|
| Addressing | **path-style** | path-style | virtual-hosted |
| `If-None-Match: *` conditional create | yes | yes | **no** |
| `ListMultipartUploads` | yes | yes | yes |

`S3_FORCE_PATH_STYLE` must be `true` for Hetzner and MinIO, `false` for
Backblaze B2 and AWS. It travels in the same secret as `S3_ENDPOINT` because the
two must agree; a mismatch either fails every request or resolves to the wrong
host.

Conditional-create support is the load-bearing one. `architecture.md` has
controllers claim intents with a conditional write; a provider that *silently
ignores* the header lets two controllers both believe they won the claim and both
lease a GPU — duplicated paid work. `onrup_storage::conditional` implements the
primitive and distinguishes "enforced" from "ignored" from "inconclusive"; only
the first is safe to fence on.

## Layout

### Tenant bucket

```
s3://onrup/tenants/<tenant>/
  datasets/<dataset_id>/
    raw/                                # as uploaded
    validated/_report.json              # LLM judge findings
    validated/<format>/                 # sft-chatml / dpo-pairs / grpo-prompts
    augmented/<recipe_id>/              # v0.3+

  models/base/<hf_id>/                  # cached HF mirror, shared via signed URLs
                                        # actually written to s3://onrup/admin/models/base/...
                                        # symlinked here per tenant via metadata only

  runs/<run_id>/
    config/train.yml                    # materialised onstart config
    config/onstart.sh                   # the script that runs on the box
    checkpoints/<step>/                 # rolling, written by agent every N minutes
    logs/<shard>.parquet                # streamed stdout/stderr, line-batched
    metrics/<shard>.parquet             # parsed training metrics (loss, lr, throughput)
    weights/final/                      # the deliverable
    _compacted/logs.parquet             # post-training, written by recompactor
    _compacted/metrics.parquet
    publications/<pub_id>/README.md     # materialised model card per publication

                                        # (see publishing.md). Retained even after the HF
                                        # repo is published so the source of truth for the
                                        # card content stays on onrup.

  serving/<deployment_id>/
    weights/                            # frozen snapshot from runs/<src_run_id>/weights/final/
                                        # never re-pulled from training prefix
    replica-logs/<replica_id>/<shard>.parquet
    access-logs/<shard>.parquet         # streamed by gateway: req, latency, queue-time, 429s
    _compacted/access-logs.parquet
```

### Admin bucket

```
s3://onrup/admin/
  models/base/<hf_id>/                  # the actual base-model cache; tenant buckets reference it
  gpu-snapshots/<marketplace>/<yyyy>/<mm>/<dd>/<hh>.parquet
                                        # raw offer dumps per marketplace; one shard per hour
                                        # written by marketplace-poller (one tokio task per marketplace)
  gpu-features/<marketplace>/<window>/<gpu_class>.parquet
                                        # per-marketplace rolled-up features
                                        # window ∈ {hour, day, week}, written by recompactor
  gpu-features/_blended/<window>/<gpu_class>.parquet
                                        # cross-marketplace blended rollups
                                        # min(dph), sum(supply), weighted reliability
  forecasts/<marketplace>/<run_at>/<gpu_class>.parquet
                                        # per-marketplace forecasts (admin-facing)
  forecasts/_blended/<run_at>/<gpu_class>.parquet
                                        # cross-marketplace blended forecasts (tenant-facing)
                                        # this is what /v1/forecast/cost serves
  reconciliation/<yyyy>-<mm>-<dd>.parquet
                                        # daily diff per marketplace's invoice vs ledger Posted entries
                                        # one row per (marketplace, instance_id)
  blacklist/hosts.json                  # offending (marketplace, host_id) pairs with reasons + expiry
  audit/<yyyy>/<mm>/<dd>.parquet        # mirror of audit_log table for long-term retention
```

## Streaming writes

Training instances and serving replicas can't sit on growing files for hours. Every "stream" prefix above (`logs/`, `metrics/`, `replica-logs/`, `access-logs/`, `gpu-snapshots/`) is **append-only sharded Parquet**:

1. The producer accumulates rows in memory.
2. Every `flush_interval_seconds` (default 30) OR `flush_max_rows` (default 10k), it writes a new shard with a UUIDv7 name (sortable by time).
3. Old shards are immutable. Readers list and merge on demand.

Shards are small (often a few hundred KB). That's intentional — it caps loss on instance-death to whatever's in the in-memory buffer. The recompactor then folds them into bigger files for cheap reads.

## Recompaction

Small shards are fine to *write* but expensive to *read* (one S3 GET per shard, listing dominates). The `onrup recompactor` role merges them.

Trigger conditions per prefix (any one fires it):
- `file_count > 100`
- `oldest_file_age > 1h`
- `total_size > 256 MB`

Compaction algorithm:
1. List shards in the prefix.
2. Read all into a single Arrow record batch.
3. Write `_compacted/<shard>.parquet` (new name).
4. Update an index file `_compacted/_index.json` listing covered shards.
5. Delete the source shards only after the index is durable.

Hot shards remain readable during compaction — readers consult the index and read both compacted output + any newer-than-index shards. There is no "compaction in progress" state visible to readers.

## Lifecycle rules

Per-bucket S3 lifecycle policies, set at provisioning time:

| Prefix | Rule |
|--------|------|
| `runs/*/checkpoints/` | delete after 30 days; final weights are kept separately |
| `runs/*/logs/` (raw shards) | delete after recompaction confirmed |
| `runs/*/_compacted/` | retain 1 year |
| `serving/*/replica-logs/` | retain 90 days |
| `serving/*/access-logs/` | raw deleted after recompaction; compacted retained 1 year |
| `gpu-snapshots/<yyyy>/<mm>/...` | raw retained 90 days; daily/weekly rollups retained indefinitely |
| `forecasts/` | retain last 30 generations, delete older |
| `reconciliation/` | retain indefinitely |

Lifecycle deletion **never** crosses the `_compacted/` boundary by accident — separate path prefix, separate rule.

## Authentication & per-tenant isolation

- Hetzner Object Storage uses S3-compatible auth: access key + secret. onrup holds the *master* credentials and uses them only from within control-plane processes.
- The on-instance agent gets **scoped, short-lived credentials** at boot, embedded in the onstart env: read on `models/base/<hf_id>/` (public-ish), write on `runs/<run_id>/` (its own run only). No bucket-wide ListObjects.
- The agent never receives the master key.

In MinIO this maps to per-tenant policies; in Hetzner this requires running our own STS-equivalent (issuing time-bound credentials) — for MVP, accept slightly looser scoping (one bucket per tenant, master key for control plane, STS-like only for agents) and tighten in v0.3.

## Models cache

Base models live once at `s3://onrup/admin/models/base/<hf_id>/` and are referenced from tenant buckets via the agent's onstart script (it reads from admin bucket directly with a read-only key). Storing per-tenant copies would multiply our HF egress bill by tenant count.

Cache freshness: a daily job verifies the HF Hub revision against the cached one. New revisions become a new cache entry (`models/base/<hf_id>@<rev>/`); old runs pin the revision they used.

## What to build first

`onrup-storage` crate with three things:
1. `Client::new(endpoint, region, access_key, secret)` — wraps `aws-sdk-s3`.
2. `Client::tenant(tenant_id)` — returns a typed wrapper bound to that bucket.
3. `Stream::new(prefix, flush_interval, flush_max_rows)` — the append-only Parquet writer used by the agent and the gateway.

Test against MinIO. The MinIO setup script is in [local-dev.md](local-dev.md). The `onrup recompactor` role can be a thin wrapper around the same crate plus the trigger logic above.
