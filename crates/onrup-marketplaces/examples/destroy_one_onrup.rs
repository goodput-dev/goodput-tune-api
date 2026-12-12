//! Destroy a single Vast instance via the onrup adapter (which enforces the
//! `onrup-` label-prefix safety check). Used by the live smoke driver so the
//! teardown path exercises the same guard that orchestrator/janitor use.

use onrup_marketplaces::{
    types::MarketplaceInstanceHandle,
    vast::{VastConfig, VastMarketplace},
    Marketplace,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let id = std::env::args()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("usage: destroy_one_onrup <instance_id>"))?;
    let cfg = VastConfig::from_env()?;
    let mp = VastMarketplace::new(cfg)?;
    let handle = MarketplaceInstanceHandle {
        marketplace: "vast".into(),
        marketplace_instance_id: id.clone(),
    };
    match mp.destroy_instance(&handle).await {
        Ok(()) => {
            println!("destroyed (adapter safety check passed) instance_id={id}");
            Ok(())
        }
        Err(err) => {
            eprintln!("adapter refused or failed: {err}");
            Err(err)
        }
    }
}
