//! Append-only operation event log in object storage.
//!
//! Layout, per `docs/architecture.md`:
//!
//! ```text
//! tenants/<tenant>/<kind>/<operation_id>/events/<seq:012>.json
//! ```
//!
//! ## Why one object per event, given the object ceiling
//!
//! `capacity.rs` warns that objects far below 2 MB exhaust a bucket's 50M
//! object count before its byte capacity, and that "one object per node or
//! edge" is the shape to avoid. Progress events are small, so this deserves an
//! explicit justification rather than a shrug.
//!
//! Control-plane operations emit tens of events, not millions — a training run
//! produces on the order of 20. At that rate a bucket holds millions of runs
//! before object count binds, and `storage-janitor` reports the trend. The
//! alternative, appending into one object per operation, cannot be made safe:
//! read-modify-write from the API, the orchestrator, and the on-box agent
//! concurrently would lose events.
//!
//! What makes the per-event object *correct* is the conditional write. Each
//! writer claims `<seq>.json` with `If-None-Match: *`; the loser of a race
//! re-reads and retries at the next sequence number. Ordering therefore comes
//! from the object store rather than a lock, which is exactly what
//! `conditional.rs` exists for — and why that module refuses to run against a
//! provider that ignores the header.
//!
//! If event volume ever grows past this assumption, the fix is packing sealed
//! ranges into a single object and leaving a manifest behind, the same shape
//! the log pipeline already uses. Do not switch to a per-event database table:
//! `architecture.md` reserves Postgres for identity and commerce.
//!
//! ## Sequence numbers are monotonic, not dense
//!
//! A writer that loses a race — or whose conditional write fails ambiguously
//! and is resolved as lost — advances to the next number rather than retrying
//! the same one. Gaps are therefore expected and harmless: readers sort by
//! `seq` and cursors are `> after`, neither of which assumes density. Do not
//! add gap-filling; closing a gap means writing at a sequence number another
//! writer may still be using.

use onrup_core::ids::TenantId;
use onrup_core::operations::OperationEvent;

use crate::client::Client;
use crate::conditional::{claim, Claim};
use crate::paths;

/// How many times to retry when another writer wins the sequence number.
///
/// Contention is between a handful of writers, so a small bound is plenty; an
/// unbounded retry would let a misbehaving writer spin forever.
const MAX_SEQ_CONTENTION_RETRIES: u32 = 16;

/// Prefix holding one operation's events.
pub fn events_prefix(tenant_id: &TenantId, kind: &str, operation_id: &str) -> String {
    format!(
        "{}{kind}/{operation_id}/events/",
        paths::tenant_prefix(tenant_id)
    )
}

/// Zero-padded so lexicographic listing is chronological. Object stores return
/// keys in lexicographic order, and `10.json` sorts before `9.json`.
fn event_key(tenant_id: &TenantId, kind: &str, operation_id: &str, seq: u64) -> String {
    format!(
        "{}{seq:012}.json",
        events_prefix(tenant_id, kind, operation_id)
    )
}

/// Append an event, assigning it the next free sequence number.
///
/// Returns the assigned sequence. The `seq` field of `event` is overwritten —
/// the store decides ordering, not the caller.
///
/// # Errors
/// Returns an error if the store is unreachable, or if the sequence number
/// stays contended past the retry bound.
pub async fn append(
    client: &Client,
    tenant_id: &TenantId,
    kind: &str,
    operation_id: &str,
    mut event: OperationEvent,
) -> anyhow::Result<u64> {
    let mut next = last_seq(client, tenant_id, kind, operation_id).await? + 1;

    for _ in 0..MAX_SEQ_CONTENTION_RETRIES {
        event.seq = next;
        let key = event_key(tenant_id, kind, operation_id, next);
        let body = serde_json::to_vec(&event)?;

        match claim(client, paths::BUCKET, &key, body, "application/json").await? {
            Claim::Won => return Ok(next),
            // Another writer took this sequence number. Advance and retry
            // rather than overwrite — overwriting would destroy their event.
            Claim::Lost => next += 1,
        }
    }

    anyhow::bail!(
        "could not append an event for {kind}/{operation_id}: sequence number contended \
         {MAX_SEQ_CONTENTION_RETRIES} times"
    )
}

/// Highest sequence number currently present, or 0 when there are none.
///
/// # Errors
/// Returns an error if listing fails.
pub async fn last_seq(
    client: &Client,
    tenant_id: &TenantId,
    kind: &str,
    operation_id: &str,
) -> anyhow::Result<u64> {
    let prefix = events_prefix(tenant_id, kind, operation_id);
    let mut highest = 0u64;
    let mut continuation: Option<String> = None;

    loop {
        let mut request = client
            .inner()
            .list_objects_v2()
            .bucket(paths::BUCKET)
            .prefix(&prefix);
        if let Some(token) = &continuation {
            request = request.continuation_token(token);
        }
        let page = request
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("list events {prefix}: {e}"))?;

        for object in page.contents() {
            if let Some(seq) = object.key().and_then(seq_from_key) {
                highest = highest.max(seq);
            }
        }

        if page.is_truncated().unwrap_or(false) {
            continuation = page.next_continuation_token().map(str::to_string);
            if continuation.is_none() {
                break;
            }
        } else {
            break;
        }
    }
    Ok(highest)
}

fn seq_from_key(key: &str) -> Option<u64> {
    key.rsplit('/')
        .next()?
        .strip_suffix(".json")?
        .parse::<u64>()
        .ok()
}

/// Read events with `seq > after`, oldest first, capped at `limit`.
///
/// `after = 0` returns from the beginning, which is what a client with no
/// cursor sends.
///
/// # Errors
/// Returns an error if listing or reading fails. A single unreadable event is
/// skipped rather than failing the batch — one corrupt object must not make an
/// operation permanently unwatchable.
pub async fn read_after(
    client: &Client,
    tenant_id: &TenantId,
    kind: &str,
    operation_id: &str,
    after: u64,
    limit: usize,
) -> anyhow::Result<Vec<OperationEvent>> {
    let prefix = events_prefix(tenant_id, kind, operation_id);

    // `start_after` is a server-side skip, so replaying from a late cursor does
    // not page through everything before it.
    let start_after = format!("{prefix}{after:012}.json");

    let page = client
        .inner()
        .list_objects_v2()
        .bucket(paths::BUCKET)
        .prefix(&prefix)
        .start_after(start_after)
        .max_keys(i32::try_from(limit).unwrap_or(i32::MAX))
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("list events {prefix}: {e}"))?;

    let mut keys: Vec<(u64, String)> = page
        .contents()
        .iter()
        .filter_map(|o| {
            let key = o.key()?;
            let seq = seq_from_key(key)?;
            (seq > after).then(|| (seq, key.to_string()))
        })
        .collect();
    keys.sort_by_key(|(seq, _)| *seq);

    let mut out = Vec::with_capacity(keys.len());
    for (seq, key) in keys {
        let response = client
            .inner()
            .get_object()
            .bucket(paths::BUCKET)
            .key(&key)
            .send()
            .await;
        let Ok(response) = response else {
            tracing::warn!(key, "operation event disappeared between list and read");
            continue;
        };
        let Ok(collected) = response.body.collect().await else {
            tracing::warn!(key, "could not read operation event body");
            continue;
        };
        match serde_json::from_slice::<OperationEvent>(&collected.into_bytes()) {
            Ok(event) => out.push(event),
            Err(e) => tracing::warn!(key, seq, error = %e, "skipping undecodable operation event"),
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_sort_chronologically() {
        // The reason for zero padding: without it "10" sorts before "9" and a
        // listing-order read returns events out of order.
        let t = TenantId::new();
        let a = event_key(&t, "runs", "op", 9);
        let b = event_key(&t, "runs", "op", 10);
        assert!(a < b, "{a} should sort before {b}");
    }

    #[test]
    fn seq_round_trips_through_the_key() {
        let t = TenantId::new();
        let key = event_key(&t, "runs", "op", 42);
        assert_eq!(seq_from_key(&key), Some(42));
    }

    #[test]
    fn non_event_keys_are_ignored() {
        assert_eq!(seq_from_key("tenants/x/runs/op/events/"), None);
        assert_eq!(seq_from_key("tenants/x/runs/op/intent.json"), None);
        assert_eq!(seq_from_key("tenants/x/runs/op/events/abc.json"), None);
    }

    #[test]
    fn events_live_under_the_tenant_prefix() {
        let t = TenantId::new();
        let key = event_key(&t, "runs", "op", 1);
        assert!(key.starts_with(&paths::tenant_prefix(&t)));
    }
}
