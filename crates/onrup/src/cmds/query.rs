//! `onrup query` — one-off DataFusion SQL against the onrup bucket.

use arrow::util::pretty::pretty_format_batches;
use clap::Args as ClapArgs;
use onrup_query::{build_context_from_env, query, tables};

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// SQL to execute. Built-in tables: `offers`, `forecasts`, `reconciliation`.
    /// Reference other prefixes ad-hoc via `--register <name>=<prefix>`.
    #[arg(long)]
    pub sql: String,

    /// Register additional Parquet directories as tables. Format:
    /// `--register name=tenants/<id>/runs/<r>/logs/`. Repeat as needed.
    #[arg(long = "register")]
    pub register: Vec<String>,
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let ctx = build_context_from_env().await?;
    tables::register_admin_defaults(&ctx).await?;
    for spec in &a.register {
        let (name, prefix) = spec
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("expected --register name=prefix, got `{spec}`"))?;
        tables::register_parquet_dir(&ctx, name, prefix).await?;
    }
    let batches = query(&ctx, &a.sql).await?;
    println!("{}", pretty_format_batches(&batches)?);
    Ok(())
}
