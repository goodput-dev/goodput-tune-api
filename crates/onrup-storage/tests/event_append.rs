//! Append-only operation event log against a real S3-compatible store.
//!
//! `#[ignore]`d like the other MinIO integration tests; CI runs them with
//! `--ignored`. Requires MinIO and `ONRUP_TEST_S3=1`.
//!
//! The property under test is the one the whole design rests on: concurrent
//! writers — the API, the orchestrator, and the on-box agent all append to the
//! same operation — must never lose an event or reuse a sequence number. That
//! is guaranteed by the conditional write, not by a lock, so it can only be
//! checked against a store that actually enforces `If-None-Match`.

use std::collections::HashSet;
use std::sync::Arc;

use onrup_core::ids::TenantId;
use onrup_core::operations::{OperationEvent, OperationState};
use onrup_storage::client::Config;
use onrup_storage::events::{append, last_seq, read_after};
use onrup_storage::{paths, Client};

fn enabled() -> bool {
    std::env::var("ONRUP_TEST_S3").as_deref() == Ok("1")
}

async fn client() -> Client {
    Client::new(Config::from_env().expect("S3 config from env"))
        .await
        .expect("build S3 client")
}

fn event(label: &str) -> OperationEvent {
    OperationEvent {
        seq: 0,
        state: OperationState::Running,
        stage: label.into(),
        completed_units: 0,
        total_units: None,
        checkpoint: None,
        message: None,
        at: "2026-01-01T00:00:00Z".into(),
    }
}

#[tokio::test]
#[ignore = "requires MinIO; run with --ignored"]
async fn appends_are_sequential_and_readable() {
    if !enabled() {
        return;
    }
    let client = client().await;
    let _ = client
        .inner()
        .create_bucket()
        .bucket(paths::BUCKET)
        .send()
        .await;
    let tenant = TenantId::new();
    let op = "sequential-test";

    assert_eq!(last_seq(&client, &tenant, "runs", op).await.unwrap(), 0);

    for i in 1..=5u64 {
        let seq = append(&client, &tenant, "runs", op, event(&format!("s{i}")))
            .await
            .expect("append");
        assert_eq!(seq, i, "sequence numbers must start at 1 and increment");
    }

    let all = read_after(&client, &tenant, "runs", op, 0, 100)
        .await
        .expect("read");
    assert_eq!(all.len(), 5);
    assert_eq!(
        all.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5],
        "events must come back in ascending order"
    );

    // Cursor semantics: strictly greater than `after`.
    let tail = read_after(&client, &tenant, "runs", op, 3, 100)
        .await
        .expect("read tail");
    assert_eq!(tail.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![4, 5]);

    let none = read_after(&client, &tenant, "runs", op, 5, 100)
        .await
        .expect("read past head");
    assert!(none.is_empty(), "a cursor at the head returns nothing");
}

#[tokio::test]
#[ignore = "requires MinIO; run with --ignored"]
async fn concurrent_appends_lose_nothing() {
    if !enabled() {
        return;
    }
    let client = Arc::new(client().await);
    let _ = client
        .inner()
        .create_bucket()
        .bucket(paths::BUCKET)
        .send()
        .await;
    let tenant = TenantId::new();
    let op = "concurrent-test";

    // Eight writers racing, which is well past the real contention (API +
    // orchestrator + agent) and enough to make a lost-update bug show up.
    const WRITERS: usize = 8;
    let mut handles = Vec::with_capacity(WRITERS);
    for i in 0..WRITERS {
        let client = Arc::clone(&client);
        handles.push(tokio::spawn(async move {
            append(&client, &tenant, "runs", op, event(&format!("w{i}")))
                .await
                .expect("concurrent append")
        }));
    }

    let mut assigned = Vec::with_capacity(WRITERS);
    for h in handles {
        assigned.push(h.await.expect("writer task"));
    }

    // No two writers may be handed the same sequence number — that is exactly
    // the overwrite the conditional write exists to prevent.
    let unique: HashSet<u64> = assigned.iter().copied().collect();
    assert_eq!(
        unique.len(),
        WRITERS,
        "sequence numbers were reused: {assigned:?}"
    );

    // And every event must actually be present afterwards.
    let stored = read_after(&client, &tenant, "runs", op, 0, 100)
        .await
        .expect("read all");
    assert_eq!(
        stored.len(),
        WRITERS,
        "expected {WRITERS} stored events, found {}",
        stored.len()
    );

    let stored_stages: HashSet<String> = stored.iter().map(|e| e.stage.clone()).collect();
    assert_eq!(
        stored_stages.len(),
        WRITERS,
        "an event was overwritten by another writer"
    );
}

#[tokio::test]
#[ignore = "requires MinIO; run with --ignored"]
async fn operations_are_isolated_by_tenant_prefix() {
    if !enabled() {
        return;
    }
    let client = client().await;
    let _ = client
        .inner()
        .create_bucket()
        .bucket(paths::BUCKET)
        .send()
        .await;

    // Same operation id under two tenants must not collide: the key is
    // prefixed by tenant, so one tenant's events are invisible to the other.
    let a = TenantId::new();
    let b = TenantId::new();
    let op = "shared-id";

    append(&client, &a, "runs", op, event("a-only"))
        .await
        .unwrap();

    assert_eq!(last_seq(&client, &b, "runs", op).await.unwrap(), 0);
    let b_events = read_after(&client, &b, "runs", op, 0, 10).await.unwrap();
    assert!(b_events.is_empty(), "tenant B saw tenant A's events");

    let a_events = read_after(&client, &a, "runs", op, 0, 10).await.unwrap();
    assert_eq!(a_events.len(), 1);
    assert_eq!(a_events[0].stage, "a-only");
}
