//! `onrup` — single-binary control plane. Role chosen at startup.

use clap::{Parser, Subcommand};

mod cmds;

/// onrup — train and serve SLMs across rental marketplaces.
#[derive(Debug, Parser)]
#[command(name = "onrup", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Run every role as tokio tasks in one process. Local-dev shorthand.
    AllInOne(cmds::all_in_one::Args),
    /// Run the HTTP API server.
    Api(cmds::api::Args),
    /// Train-side orchestrator: drives Run + Instance FSMs.
    TrainOrchestrator(cmds::train_orchestrator::Args),
    /// Serving-side orchestrator: drives Deployment + Pod FSMs.
    ServeOrchestrator(cmds::serve_orchestrator::Args),
    /// Inference gateway with bounded queue + cold-start dispatch.
    ServeGateway(cmds::serve_gateway::Args),
    /// Recompactor: folds small Parquet shards into bigger ones.
    Recompactor(cmds::recompactor::Args),
    /// Marketplace inventory poller. One task per configured marketplace.
    MarketplacePoller(cmds::marketplace_poller::Args),
    /// Forecaster: per-marketplace + cross-marketplace blended forecasts.
    Forecaster(cmds::forecaster::Args),
    /// Janitor: orphan + stale + TTL-expired sweep across all marketplaces.
    Janitor(cmds::janitor::Args),
    /// Storage janitor: abort abandoned multipart uploads, report capacity.
    StorageJanitor(cmds::storage_janitor::Args),
    /// Verify an object-storage provider satisfies onrup's storage contract.
    StorageProbe(cmds::storage_probe::Args),
    /// Billing reconciliation worker.
    Billing(cmds::billing::Args),
    /// Commerce worker: Stripe meter-event delivery + webhook projection.
    CommerceWorker(cmds::commerce_worker::Args),
    /// Plan catalogue: seed plans and attach tenants to them.
    #[command(subcommand)]
    BillingPlans(cmds::billing_plans::PlansCmd),
    /// HF Hub publication worker.
    HfPublisher(cmds::hf_publisher::Args),

    /// Template + catalog lifecycle.
    #[command(subcommand)]
    Templates(cmds::templates::TemplatesCmd),

    /// Database lifecycle.
    #[command(subcommand)]
    Db(cmds::db::DbCmd),

    /// One-shot: create the operator admin tenant.
    ApiInit(cmds::api_init::Args),

    /// Dev utility: dump a Parquet shard's schema + row count from S3.
    ParquetDump(cmds::parquet_dump::Args),

    /// Mint an instance JWT (used by smoke tests + ops).
    IssueInstanceJwt(cmds::issue_instance_jwt::Args),

    /// Roll up msgpack hot shards into hourly Parquet files.
    LogRollup(cmds::log_rollup::Args),

    /// One-off DataFusion SQL query against the onrup bucket.
    Query(cmds::query::Args),
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();

    let cli = Cli::parse();
    match cli.command {
        Cmd::AllInOne(a) => cmds::all_in_one::run(a).await,
        Cmd::Api(a) => cmds::api::run(a).await,
        // Boxed: the orchestrator's three concurrent loops make for a large
        // future, and leaving it inline bloats every other match arm's frame.
        Cmd::TrainOrchestrator(a) => Box::pin(cmds::train_orchestrator::run(a)).await,
        Cmd::ServeOrchestrator(a) => cmds::serve_orchestrator::run(a).await,
        Cmd::ServeGateway(a) => cmds::serve_gateway::run(a).await,
        Cmd::Recompactor(a) => cmds::recompactor::run(a).await,
        Cmd::MarketplacePoller(a) => cmds::marketplace_poller::run(a).await,
        Cmd::Forecaster(a) => cmds::forecaster::run(a).await,
        Cmd::Janitor(a) => cmds::janitor::run(a).await,
        Cmd::StorageJanitor(a) => cmds::storage_janitor::run(a).await,
        Cmd::StorageProbe(a) => cmds::storage_probe::run(a).await,
        Cmd::Billing(a) => cmds::billing::run(a).await,
        Cmd::CommerceWorker(a) => cmds::commerce_worker::run(a).await,
        Cmd::BillingPlans(c) => cmds::billing_plans::run(c).await,
        Cmd::HfPublisher(a) => cmds::hf_publisher::run(a).await,
        Cmd::Templates(c) => cmds::templates::run(c).await,
        Cmd::Db(c) => cmds::db::run(c).await,
        Cmd::ApiInit(a) => cmds::api_init::run(a).await,
        Cmd::ParquetDump(a) => cmds::parquet_dump::run(a).await,
        Cmd::IssueInstanceJwt(a) => cmds::issue_instance_jwt::run(a).await,
        Cmd::LogRollup(a) => cmds::log_rollup::run(a).await,
        Cmd::Query(a) => cmds::query::run(a).await,
    }
}

fn init_tracing() {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,hyper=warn,aws_smithy_runtime=warn"));
    fmt().with_env_filter(filter).init();
}
