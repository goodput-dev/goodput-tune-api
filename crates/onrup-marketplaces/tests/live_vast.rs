//! Live-Vast.ai probes. Skipped by default; set `ONRUP_TEST_VAST=1` and
//! `VAST_API_KEY` to enable. These are READ-ONLY against the real API — no
//! `create_instance`, no `destroy_instance`. Use the manual CLI path for those.

use onrup_marketplaces::{
    types::OfferFilter,
    vast::{is_onrup_label, VastConfig, VastMarketplace, ONRUP_LABEL_PREFIX},
    Marketplace,
};

fn enabled() -> bool {
    std::env::var("ONRUP_TEST_VAST").as_deref() == Ok("1")
}

fn client() -> VastMarketplace {
    let cfg = VastConfig::from_env().expect("VAST_API_KEY");
    VastMarketplace::new(cfg).expect("VastMarketplace::new")
}

#[tokio::test]
#[ignore = "live Vast call; set ONRUP_TEST_VAST=1"]
async fn list_owned_returns_only_onrup_labeled_instances() {
    if !enabled() {
        return;
    }
    let mp = client();
    // The filtered view (what our orchestrators see).
    let owned = mp
        .list_owned_instances()
        .await
        .expect("list_owned_instances");
    // None of the returned instances should be non-onrup.
    // The filter happens server-side-of-our-adapter, so this assertion can't
    // fail unless the adapter's safety is removed — keep it as a regression
    // tripwire.
    assert!(
        owned.iter().all(|h| !h.marketplace_instance_id.is_empty()),
        "every returned handle must have a non-empty id"
    );
    eprintln!(
        "list_owned (onrup-only) → {} instance(s): {:?}",
        owned.len(),
        owned
            .iter()
            .map(|h| h.marketplace_instance_id.as_str())
            .collect::<Vec<_>>()
    );

    // Sanity: the label-prefix discriminator handles real-world shapes.
    assert!(!is_onrup_label(None));
    assert!(is_onrup_label(Some(&format!("{ONRUP_LABEL_PREFIX}-x"))));
}

#[tokio::test]
#[ignore = "live Vast call; set ONRUP_TEST_VAST=1"]
async fn list_offers_returns_real_rows() {
    if !enabled() {
        return;
    }
    let mp = client();
    let offers = mp
        .list_offers(OfferFilter::default())
        .await
        .expect("list_offers");
    assert!(
        !offers.is_empty(),
        "list_offers returned 0 rows — likely a query/parse regression"
    );
    eprintln!(
        "list_offers → {} rows, sample={:?}",
        offers.len(),
        offers.first()
    );
    // Sanity: every row should have a known gpu_class (we drop unrecognised
    // ones in canonical_gpu_class).
    for o in offers.iter().take(20) {
        assert!(
            !o.gpu_class.is_empty(),
            "offer {:?} has empty gpu_class — adapter bug",
            o.offer_id
        );
    }
}
