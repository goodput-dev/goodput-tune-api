# State machines

Nine FSMs cover every long-lived entity in onrup. State names here are authoritative — the API, DB enums, and UI must use the same strings (verification test #3 in the plan).

State machine implementation: [`statig`](https://crates.io/crates/statig) on the server (hierarchical, async), [XState](https://xstate.js.org/) on the client. The two are kept in sync by hand; a future `onrup-codegen` pass could derive XState from `statig`.

Convention in the tables below:
- **From → To** — the only allowed transitions.
- **Trigger** — the event that fires the transition.
- **Side effect** — what the orchestrator must also do (DB write, S3 op, GPU API call, ledger entry).

If a transition isn't in the table, it isn't allowed. No silent fallthroughs.

---

## 1. Run

`objective ∈ {sft, dpo, grpo}` is a row attribute, not a state. GRPO Runs add the sub-state `RewardModelLoading` between `Provisioning` and `Training`.

States: `Draft`, `Validating`, `Queued`, `Matching`, `Provisioning`, `RewardModelLoading?`, `Training`, `Checkpointing`, `Uploading`, `Succeeded`, `Failed`, `Cancelled`.

| From | To | Trigger | Side effect |
|------|----|---------|-------------|
| Draft | Validating | `POST /runs/{id}/submit` | enqueue dataset format check |
| Validating | Queued | dataset matches template's `input_format` | reserve credits (`CreditTransaction=Pending`) |
| Validating | Failed | dataset rejected by judge or schema | void reservation |
| Queued | Matching | orchestrator pulls from queue | — |
| Matching | Provisioning | scored offer accepted | `vastai create` issued |
| Matching | Failed | no offers pass hard floors after N retries | void reservation, alert admin |
| Provisioning | Training | first agent heartbeat received | mark `Instance=Live` |
| Provisioning | Matching | provisioning failed, retry budget left | blacklist host with TTL |
| Provisioning | Failed | retry budget exhausted | void reservation, destroy instance |
| Provisioning | RewardModelLoading | objective=grpo | — |
| RewardModelLoading | Training | reward model loaded | — |
| Training | Checkpointing | step % checkpoint_every == 0 | sync to S3 in background, training continues |
| Training | Uploading | training script exits 0 | — |
| Training | Failed | non-recoverable error in agent log | destroy instance, void unfinished portion |
| Training | Matching | `Instance=Lost` (heartbeat or janitor) | resume from last checkpoint on fresh instance |
| Uploading | Succeeded | weights/final/ verified in S3 | post ledger, agent self-destructs |
| Uploading | Failed | upload retries exhausted | destroy instance, void |
| any active | Cancelled | `POST /runs/{id}/cancel` | destroy instance, void unfinished portion |

Failure-mode pointers: see [reliability.md](reliability.md) for cleanup paths from `Failed`/`Cancelled`/`Lost`.

---

## 2. Dataset

One FSM per (dataset, target-format) pair. A single uploaded JSONL becomes ChatML-for-SFT and DPO-pairs as two parallel FSMs if both formats are needed.

States: `Uploading`, `Validating`, `ValidationFailed`, `Ready`, `Augmenting`, `Formatted`.

| From | To | Trigger | Side effect |
|------|----|---------|-------------|
| Uploading | Validating | multipart upload completes | enqueue LLM-judge job |
| Validating | Ready | judge passes | report at `validated/_report.json` |
| Validating | ValidationFailed | judge flags fatal issues | report at `validated/_report.json`, surface in UI |
| Ready | Augmenting | tenant requests an augmentation recipe | enqueue augmentation worker |
| Augmenting | Ready | augmentation done | augmented/<recipe_id>/ written |
| Ready | Formatted | format adapter run completes | validated/<format>/ written |
| Formatted | Formatted | another format requested | parallel FSM, not a re-entry |
| ValidationFailed | Validating | tenant submits replacement dataset | new FSM, old one is terminal |

Datasets are immutable once `Formatted`. Editing means a new dataset version.

---

## 3. Instance (training and serving share this FSM)

Internal-only. Never shown to the user.

States: `Requested`, `Bid`, `Live`, `Draining`, `Destroyed`, `Lost`, `Orphaned`.

| From | To | Trigger | Side effect |
|------|----|---------|-------------|
| Requested | Bid | offer matched | GPU rental API `create` issued |
| Bid | Live | first heartbeat | mark instance row, start cost meter |
| Bid | Lost | bid expired or rejected | retry on a different offer |
| Live | Draining | parent FSM (Run/Pod) entered terminal state | tell agent to flush + self-destruct |
| Draining | Destroyed | agent reports clean exit OR janitor confirms | post or void ledger |
| Live | Lost | `N` missed heartbeats | mark Lost, fire `vastai destroy`, parent FSM resumes from checkpoint |
| Live | Orphaned | janitor finds it without a live FSM | fire `vastai destroy`, write `s3://onrup/admin/reconciliation/...` |
| Lost | Destroyed | janitor confirms destruction | — |
| any | Destroyed | TTL backstop expires | — |

`Orphaned` exists specifically so that the janitor's destroy action is observable in the audit log — you can grep how many orphans we've cleaned up over time. This is the "no orphan storage charges" guarantee in motion.

---

## 4. ServingDeployment

Parameterised by `min_replicas`. Two paths through the same FSM.

States: `Pending`, `Warming`, `Live`, `ScalingDown`, `Cold`, `Retiring`, `Failed`.

### Always-warm path (`min_replicas ≥ 1`)

| From | To | Trigger | Side effect |
|------|----|---------|-------------|
| Pending | Warming | `POST /deployments` accepted | attach to or spin up a Pod |
| Warming | Live | first replica ready | gateway can route traffic |
| Live | Retiring | `DELETE /deployments/{id}` | drain queue, detach from pod |
| Retiring | (terminal) | last in-flight request done | destroy pod if last attached deployment |

Never enters `Cold`.

### Scale-to-zero path (`min_replicas = 0`)

| From | To | Trigger | Side effect |
|------|----|---------|-------------|
| Pending | Warming | first request OR explicit warm | provision pod |
| Warming | Live | replica ready | dispatch queued requests |
| Live | ScalingDown | idle for `cooldown_seconds` | stop accepting new replicas |
| ScalingDown | Cold | last replica drained | pod retains adapter weights cache |
| Cold | Warming | request arrives at gateway | enqueue at gateway, warm a replica |
| Cold | Retiring | `DELETE /deployments/{id}` | release pod attachment |
| Live | Retiring | `DELETE /deployments/{id}` | drain queue, detach |

### Failures

| From | To | Trigger | Side effect |
|------|----|---------|-------------|
| any active | Failed | retry budget exhausted | destroy any owned pod replicas, void pending ledger |
| Failed | (terminal) | — | tenant must re-create |

---

## 5. ServingPod

A Pod is one GPU instance running one base model **owned by exactly one tenant**, with ≤N of that tenant's attached deployments. It outlives any single deployment. Cross-tenant pods are deferred to v0.5's Shared Tier ([roadmap.md](roadmap.md)) and are out of scope for this FSM at MVP.

States: `Pending`, `Warming`, `Live`, `Draining`, `Destroyed`, `Lost`.

| From | To | Trigger | Side effect |
|------|----|---------|-------------|
| Pending | Warming | offer matched, `vastai create` | base-model download starts |
| Warming | Live | first replica reports healthy | gateway can route |
| Live | Live | another deployment attaches | adapter loaded into running engine |
| Live | Live | a deployment detaches, others remain | adapter unloaded |
| Live | Draining | last deployment detaches OR idle past `cooldown_seconds` | tell agent to flush + self-destruct |
| Draining | Destroyed | agent reports clean exit | mark instance Destroyed |
| Live | Lost | heartbeat lost (`N` misses) | gateway routes around it, orchestrator warms a fresh pod, attached deployments enter `Warming` |
| Lost | Destroyed | janitor confirms destruction | — |

A Pod's `min_replicas` floor is `max(deployment.min_replicas)` across attached deployments belonging to its owning tenant. Intra-tenant co-residency reduces idle cost: one always-warm pod can satisfy `min_replicas ≥ 1` for several of the same tenant's deployments at once.

---

## 6. ServingRequestQueue

Per-deployment, runtime-only FSM inside `onrup serve-gateway`. **Not persisted** — request handling state lives in memory; Postgres is too slow for the hot path.

States: `Idle`, `Queued`, `Dispatched`, `Rejected`, `TimedOut`.

| From | To | Trigger | Response to client |
|------|----|---------|-----|
| Idle | Dispatched | warm replica available, slot free | proxied response |
| Idle | Queued | no warm replica OR all slots busy | hold connection |
| Queued | Dispatched | replica becomes available within `max_wait_seconds` | proxied response |
| Queued | Rejected | queue depth would exceed `max_queue_depth` (admission control) | `429 Too Many Requests` + `Retry-After` |
| Queued | TimedOut | wait exceeded `max_wait_seconds` | `504 Gateway Timeout` |
| Dispatched | (terminal) | upstream returned | passthrough |

Both `max_queue_depth` and `max_wait_seconds` are per-deployment template config, plus tenant override. Defaults are conservative.

Every transition is recorded in the gateway access log shard (`access-logs/<shard>.parquet`) for billing and admin visibility.

---

## 7. CreditTransaction

Append-only ledger. The cleanup path that protects tenants from being charged for unfinished work runs through here.

States: `Pending`, `Posted`, `Voided`.

| From | To | Trigger |
|------|----|---------|
| (new) | Pending | reservation at Run/Deployment creation, or hourly tick for live serving |
| Pending | Posted | unit of work succeeded (Run done, hour elapsed cleanly) |
| Pending | Voided | unit of work cancelled, failed, or orphaned |

Posted and Voided are terminal. Co-residency is represented as a vector of ledger entries per pod-hour, one per attached deployment, weighted by `(request-seconds × tenant share) + (adapter-VRAM-bytes-hours × storage rate)`.

---

## 8. BillingPeriod

States: `Open`, `Reconciling`, `Closed`.

| From | To | Trigger | Side effect |
|------|----|---------|-------------|
| Open | Reconciling | daily cron (00:05 UTC for previous day) | fetch GPU rental invoice, diff against ledger Posted entries |
| Reconciling | Closed | diff acceptable (within tolerance) | write `s3://onrup/admin/reconciliation/<date>.parquet` |
| Reconciling | Open | diff exceeds tolerance | alert admin; period stays open until manually closed |

Reconciliation never auto-corrects — discrepancies always require operator review. The cost of an undetected billing mismatch is much higher than the cost of a manual look.

---

## 9. Publication

One Publication = one attempt to push a Run's `weights/final/` to an external hub (Hugging Face at MVP). A Run can have many Publications. Detail in [publishing.md](publishing.md).

States: `Pending`, `Validating`, `Uploading`, `Succeeded`, `Failed`, `Cancelled`.

| From | To | Trigger | Side effect |
|------|----|---------|-------------|
| (new) | Pending | `POST /v1/runs/{id}/publications` | enqueue `q_hf_publish`; materialise the model card to S3 |
| Pending | Validating | hf-publisher worker claims | — |
| Validating | Uploading | HF token valid + namespace permissions OK + repo state OK + license set | start streaming files |
| Validating | Failed | precondition failed (typed `failure_code`) | row marked, error surfaced via API + UI |
| Uploading | Succeeded | every file acknowledged by HF | write `hf_repo_url` onto row |
| Uploading | Failed | retry budget exhausted | partial upload may persist on HF; tenant chooses to retry |
| Pending | Cancelled | `POST /v1/publications/{id}/cancel` | dequeue |
| Validating/Uploading | Cancelled | same | best-effort abort of in-flight upload |

Publication state **never feeds back** into the Run FSM. A Run can be `Succeeded` regardless of whether it's ever been published. Cancelling a Publication doesn't retract the source Run; deleting a Run doesn't delete a successfully published HF repo.

---

## Cross-FSM invariants

These must hold across the system; checked in tests.

1. **No instance lives without a parent FSM.** A live `Instance` is always attached to a `Run`, a `ServingPod`, or `Orphaned` (transient, brief). Orphaned-for-more-than-N-minutes is a bug.
2. **Every voided reservation has a matching cleanup transition.** Cancelled/Failed Runs, Failed Deployments, Lost or Orphaned Instances must each emit a `CreditTransaction: Pending → Voided`.
3. **Terminal states are terminal.** Once a Run is `Succeeded`, there is no transition back. New work starts a new Run.
4. **Pod retirement waits for last deployment.** `ServingPod.Draining` only fires when the attached-deployments set is empty (or all are themselves Retiring).
5. **Reservation precedes provisioning.** No `vastai create` call happens without a `Pending` ledger entry already in place.

## What to build first

`onrup-core` exports the FSMs as `statig`-derived types with no I/O. Tests assert the transition tables above by enumerating every (from, trigger) pair. Once that compiles, the orchestrators are mostly glue between the FSMs and the `onrup-vast` / `onrup-storage` crates.
