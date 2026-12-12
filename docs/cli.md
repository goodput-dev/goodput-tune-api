# CLI

The future `onrup-cli` is a thin client over the [API](api.md). No business logic, no state, no orchestration. If the API can't do it, the CLI can't either.

Ships in **v0.3** ([roadmap.md](roadmap.md)). Designing it now anchors the API surface — paths the CLI needs are paths the UI needs are paths customers' scripts need.

## Distribution

A single Rust binary, `onrup-cli`. Built from the same workspace as the control plane (shares types via `onrup-core`). Distribution:
- Homebrew on macOS.
- `apt` repository on Debian/Ubuntu.
- Static binary download from `https://onrup.com/cli/<version>/<arch>` for everything else.

`onrup-cli --version` prints the binary version + the latest API version it was built against. Mismatch with the server is non-fatal but warned.

## Auth

`onrup-cli auth login` opens a browser to the magic-link page; on completion the CLI receives a JWT + refresh token via a localhost callback. Token stored at `~/.config/onrup/credentials.json` (mode 0600).

For CI: `onrup-cli auth use-key --key $ONRUP_API_KEY` accepts an API key directly. Same auth header end-to-end.

## Command shape

GitHub-CLI style. `onrup <noun> <verb>`.

```
onrup datasets list
onrup datasets create  --name "support-corpus" --format jsonl-sharegpt --file ./data.jsonl
onrup datasets get <id>

onrup models list
onrup templates list  [--model qwen-2.5-7b] [--objective sft]

onrup runs create     --model qwen-2.5-7b --template qwen-7b-sft-lora-fast --dataset <id>
onrup runs submit     <id>
onrup runs list       [--state Training] [--since 24h]
onrup runs get        <id>
onrup runs logs       <id> [--follow]
onrup runs metrics    <id> [--since 1h] [--format csv|json]
onrup runs cancel     <id>
onrup runs download   <id> [--output ./weights]

onrup deployments create  --slug ... --from-run <id> --inference-template ... \
                           --min-replicas 0 --max-queue-depth 100
onrup deployments list
onrup deployments get      <slug>
onrup deployments retire   <slug>

onrup billing balance
onrup billing topup       <amount-cents>
onrup billing transactions [--since 7d]

onrup forecast cost       --model ... --template ... --dataset-size 12000

onrup keys create         --label ci-key --scopes runs:write,datasets:read
onrup keys list
onrup keys revoke         <id>
```

## Output formats

Default: human table for lists, formatted summary for detail. `--json` switches to raw API response (suitable for `jq`).

```
$ onrup runs list --state Training
ID       MODEL          TEMPLATE                   STATE     ELAPSED   COST
r-1a2b   qwen-2.5-7b    qwen-7b-sft-lora-fast      Training  22m       $4.21
r-3c4d   llama-3-3b     llama-3-3b-sft-lora-fast   Training   8m       $0.83
```

`--json` prints the same response the API returned, no transformation.

## Watch mode

For long-lived operations:

```
$ onrup runs submit <id> --watch
[Validating]    dataset format check passed
[Queued]        cost reserved $5.80
[Matching]      picking from 12 candidate offers
[Provisioning]  instance creating
[Training]      step 100/3000  loss=0.42  $0.21
...
[Succeeded]     weights at runs/<id>/weights/final/
```

`--watch` consumes the SSE stream and prints state transitions + a sampling of log/metric events.

## Configuration

`~/.config/onrup/config.toml` for tenant-wide preferences:

```toml
[default]
endpoint = "https://api.onrup.com"
output = "table"

[profiles.staging]
endpoint = "https://staging.onrup.com"
```

`onrup --profile staging runs list` switches.

## What we deliberately keep out

- **No local plan/preview commands.** Anything the CLI can show was computed by the API. Adding local preview duplicates server logic and rots.
- **No interactive TUI.** Watch mode is enough. The UI is for interactive.
- **No `onrup dev` or scaffolding helpers.** Templates ship in the platform repo; `onrup templates check` belongs to the platform binary, not the CLI. Different audience.

## Why v0.3

The CLI is a build-cost amplifier on the API: it's worth shipping once the API is stable, not before. Doing it at v0.1 risks freezing API decisions early; doing it at v0.3 means it inherits a real, exercised API.

## What to build first (when the time comes)

1. Auth + token storage (login + use-key).
2. The handful of commands needed for one common workflow: `runs create + submit + watch + download`.
3. JSON output mode (so CI users have it from day one).
4. Distribution (Homebrew formula, `apt` repo, raw binary URL).

Everything else hangs off this minimum.
