//! Live-Vast.ai instance lifecycle smoke. Costs real money — gated on both
//! `ONRUP_TEST_VAST=1` and `ONRUP_TEST_VAST_SPEND=1`. Opt in only when you
//! want to spend ~$0.001-$0.005 to confirm the create/destroy path against
//! the real API.
//!
//! Safety:
//!   - Refuses to proceed unless an acceptable offer is available under
//!     `MAX_DPH_CENTS`.
//!   - The onrup-only safety filter in `VastMarketplace::create_instance`
//!     enforces the `onrup-` label prefix.
//!   - On any failure path the test still tries `destroy_instance` to avoid
//!     leaking a billable instance.

use std::collections::BTreeMap;
use std::time::Duration;

use onrup_marketplaces::{
    types::{InstanceSpec, OfferFilter},
    vast::{VastConfig, VastMarketplace},
    Marketplace,
};

const MAX_DPH_CENTS: u32 = 20; // hard cap: $0.20/hr.
const REL_FLOOR: f32 = 0.95;
const DLPERF_FLOOR: f32 = 10.0;
const LIST_POLL_INTERVAL: Duration = Duration::from_secs(5);
const LIST_POLL_TIMEOUT: Duration = Duration::from_secs(90);

fn spend_enabled() -> bool {
    std::env::var("ONRUP_TEST_VAST").as_deref() == Ok("1")
        && std::env::var("ONRUP_TEST_VAST_SPEND").as_deref() == Ok("1")
}

fn build_client() -> VastMarketplace {
    let cfg = VastConfig::from_env().expect("VAST_API_KEY");
    VastMarketplace::new(cfg).expect("VastMarketplace::new")
}

#[tokio::test]
#[ignore = "creates a real billable instance; set ONRUP_TEST_VAST=1 + ONRUP_TEST_VAST_SPEND=1"]
async fn create_then_destroy_real_instance() {
    if !spend_enabled() {
        return;
    }
    let mp = build_client();

    // 1. Pick candidates: cheapest acceptable offers, sorted by price.
    //    Vast asks turn over in seconds; even "rentable:true" rows can vanish
    //    or be refused between the GET and the PUT. Re-list fresh on each
    //    attempt so we never use a stale id, and walk a small candidate set.
    let ts = time::OffsetDateTime::now_utc().unix_timestamp();
    let label = format!("onrup-smoke-{ts}");

    let mut last_err: Option<String> = None;
    let mut created: Option<onrup_marketplaces::types::MarketplaceInstanceHandle> = None;
    for attempt in 0..6 {
        let offers = mp
            .list_offers(OfferFilter::default())
            .await
            .expect("list_offers");
        let mut acceptable: Vec<_> = offers
            .iter()
            .filter(|o| !o.rented)
            .filter(|o| !o.interruptible)
            .filter(|o| o.reliability >= REL_FLOOR)
            .filter(|o| o.dlperf >= DLPERF_FLOOR)
            .filter(|o| o.dph_cents <= MAX_DPH_CENTS)
            .collect();
        acceptable.sort_by_key(|o| o.dph_cents);
        let Some(candidate) = acceptable.into_iter().nth(attempt) else {
            eprintln!("[smoke] no more candidates at rank {attempt}");
            break;
        };
        let spec = InstanceSpec {
            image: "ubuntu:24.04".into(),
            disk_gb: 8,
            onstart: "#!/bin/bash\necho onrup-smoke-up\nsleep 90\necho onrup-smoke-done\n".into(),
            env: BTreeMap::new(),
            label: label.clone(),
            max_lifetime_seconds: 600,
        };
        eprintln!(
            "[smoke] attempt {} trying offer id={} gpu_class={} dph_cents={} reliability={:.3}",
            attempt,
            candidate.offer_id,
            candidate.gpu_class,
            candidate.dph_cents,
            candidate.reliability
        );
        match mp.create_instance(&candidate.offer_id, &spec).await {
            Ok(h) => {
                eprintln!(
                    "[smoke] created instance: marketplace_instance_id={} label={label}",
                    h.marketplace_instance_id
                );
                created = Some(h);
                break;
            }
            Err(err) => {
                let err_s = err.to_string();
                eprintln!("[smoke] attempt {attempt} rejected: {err_s}");
                last_err = Some(err_s);
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
    let created = created.unwrap_or_else(|| {
        panic!(
            "[smoke] every candidate offer failed (likely transient inventory churn). \
             No instance created; nothing to clean up. Last error: {}",
            last_err.unwrap_or_else(|| "<no error>".into())
        )
    });

    // 3. Wait for the instance to appear in list_owned (it must, since our
    //    filter only returns onrup-labeled rows and we just made one).
    let appeared = poll_until(LIST_POLL_TIMEOUT, |elapsed| {
        let mp = &mp;
        let want = created.marketplace_instance_id.clone();
        async move {
            match mp.list_owned_instances().await {
                Ok(list) => {
                    let found = list.iter().any(|h| h.marketplace_instance_id == want);
                    eprintln!(
                        "[smoke] list_owned ({}s elapsed): {} onrup-labeled instance(s), {}",
                        elapsed.as_secs(),
                        list.len(),
                        if found { "FOUND" } else { "not yet" }
                    );
                    if found {
                        Ok(())
                    } else {
                        Err(())
                    }
                }
                Err(err) => {
                    eprintln!("[smoke] list_owned error (will retry): {err}");
                    Err(())
                }
            }
        }
    })
    .await;

    if appeared.is_err() {
        // Try to destroy anyway so we don't leak.
        eprintln!("[smoke] instance never appeared; attempting destroy anyway");
        let _ = mp.destroy_instance(&created).await;
        panic!(
            "[smoke] instance {} did not appear within timeout",
            created.marketplace_instance_id
        );
    }

    // 4. Destroy via adapter — exercises the onrup-label safety check on a
    //    real onrup-labeled instance.
    match mp.destroy_instance(&created).await {
        Ok(()) => eprintln!("[smoke] destroy_instance ok"),
        Err(err) => panic!("[smoke] destroy_instance failed: {err}"),
    }

    // 5. Wait for it to disappear from list_owned.
    let gone = poll_until(LIST_POLL_TIMEOUT, |elapsed| {
        let mp = &mp;
        let want = created.marketplace_instance_id.clone();
        async move {
            match mp.list_owned_instances().await {
                Ok(list) => {
                    let still = list
                        .iter()
                        .any(|h| h.marketplace_instance_id == want);
                    eprintln!(
                        "[smoke] list_owned ({}s elapsed): {} onrup-labeled instance(s), still present: {}",
                        elapsed.as_secs(),
                        list.len(),
                        still
                    );
                    if still {
                        Err(())
                    } else {
                        Ok(())
                    }
                }
                Err(err) => {
                    eprintln!("[smoke] list_owned error (will retry): {err}");
                    Err(())
                }
            }
        }
    })
    .await;
    assert!(
        gone.is_ok(),
        "instance {} still listed after destroy + {}s",
        created.marketplace_instance_id,
        LIST_POLL_TIMEOUT.as_secs()
    );

    eprintln!("[smoke] lifecycle complete; instance destroyed cleanly");
}

async fn poll_until<F, Fut>(timeout: Duration, mut probe: F) -> Result<(), ()>
where
    F: FnMut(Duration) -> Fut,
    Fut: std::future::Future<Output = Result<(), ()>>,
{
    let start = std::time::Instant::now();
    loop {
        let elapsed = start.elapsed();
        if probe(elapsed).await.is_ok() {
            return Ok(());
        }
        if elapsed >= timeout {
            return Err(());
        }
        tokio::time::sleep(LIST_POLL_INTERVAL).await;
    }
}
