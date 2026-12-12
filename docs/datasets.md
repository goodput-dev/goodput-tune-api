# User data assets

User-owned data is the primary path into Onrup. Automation can expand a seed, but
it is optional and never replaces the user's original upload.

## Asset kinds

Every upload declares one immutable purpose:

| kind | direct use | optional derivative |
|---|---|---|
| `training_full` | fine-tune after validation | cleaned/formatted version |
| `training_seed` | no | generated full training dataset |
| `evaluation_full` | candidate gate after validation | normalized suite |
| `evaluation_seed` | no | generated full evaluation suite |

Full training and evaluation sets can be entirely user-authored. Seed assets are
small examples, rubrics, source documents, or task definitions from which the
user explicitly asks Onrup to generate a versioned derivative. The UI always
shows provenance and requires the generated derivative to pass validation before
use.

Training data and evaluation data have separate object prefixes and access grants.
An evaluation suite is never automatically fed into dataset generation or
fine-tuning. Held-out evaluation leakage is treated as a failed validation.

## Resumable upload protocol

The API never buffers a large upload. It creates an object-store multipart upload
and gives the console scoped, short-lived part URLs.

```text
POST /v1/data-assets/uploads
  -> upload_id, asset_id, part_size, expires_at

PUT each part directly to object storage

GET /v1/data-assets/uploads/<upload_id>
  -> accepted part numbers, ETags, received bytes, next part

POST /v1/data-assets/uploads/<upload_id>/complete
  -> verifies part list, byte count, full SHA-256, then seals the asset
```

The console persists only `upload_id`, non-secret file metadata, completed part
numbers, and ETags in IndexedDB. On refresh it reconciles with the server and
continues missing parts. Expired URLs are renewed without restarting the upload.
Abort removes uncommitted parts. Completing the same upload twice is idempotent.

Files may be JSONL, CSV, Parquet, or a manifest referencing a supported remote
source. Archives are expanded in a sandbox with decompressed-size and file-count
limits. Client checksums improve feedback; the server independently verifies the
sealed object.

## Immutable manifest

After completion, the API writes:

```text
tenants/<tenant>/data-assets/<asset-id>/manifest.json
tenants/<tenant>/data-assets/<asset-id>/source/...
tenants/<tenant>/data-assets/<asset-id>/events/<event-id>.json
tenants/<tenant>/data-assets/<asset-id>/validation/report.json
tenants/<tenant>/data-assets/<asset-id>/derivatives/<derivative-id>/...
```

The manifest records purpose, media/record format, object versions, byte count,
row count when known, SHA-256, schema revision, uploader, provenance, and creation
time. Editing creates a new asset/version. Runs and gates pin content hashes.

## Validation

Deterministic checks run first: decoding, schema, roles/labels, empty records,
duplicate IDs, split integrity, PII/secrets, archive safety, and size limits. A
bounded model review may then inspect a stratified sample for quality.

Evaluation validation additionally checks stable case IDs, rubrics, deterministic
metrics, critical/safety labels, and leakage against training-source hashes.
Training validation checks the selected trainer's required format and whether a
test split should be removed from the training material.

Reports are structured artifacts. A failed asset remains downloadable and can be
replaced by a new version; it is never silently mutated.

## Progress and resume

Upload, validation, generation, evaluation, training, publishing, and inference
warm-up all implement the same durable operation contract:

- append-only events with sortable event IDs;
- a disposable progress snapshot containing stage, completed/total units, state,
  latest checkpoint, and whether resume is possible;
- SSE with `Last-Event-ID` for live updates;
- `GET /v1/operations/<id>?after=<event-id>` as the polling/replay fallback;
- idempotent `resume`, `cancel`, and `retry-from-checkpoint` intents.

Percentages are display projections, not state. Stages expose meaningful units:
uploaded bytes/parts, validated rows, generated accepted examples, evaluated
cases, training steps/epochs, uploaded checkpoint bytes, or warmed replicas.

A provider interruption pauses a resumable training job only after the latest
checkpoint is durably visible. Resume pins the original inputs and template,
selects fresh compute if necessary, verifies the checkpoint hash, and continues.
Non-resumable failures say why and offer a clean retry instead of presenting a
false Resume button.

## Seed generation

The user chooses a seed asset, target count, coverage requirements, budget, and
generator model. The headless automation Job produces a new draft full asset plus
provenance. It cannot publish, train, or overwrite the seed. Users can inspect,
download, reject, or approve the derivative.
