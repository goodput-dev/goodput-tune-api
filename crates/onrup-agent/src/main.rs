//! `onrup-agent` — on-box agent. Wraps the trainer/server, streams
//! logs+metrics+checkpoints to object storage, heartbeats the control plane,
//! and self-destructs on terminal triggers.
//!
//! Runs from the rented instance. Its only inbound surface is S3 sentinel
//! polling; intent flows one-way via PUT on `runs/<id>/control/stop.flag`.

use clap::{Parser, Subcommand, ValueEnum};

mod config;
mod control;
mod heartbeat;
mod logs;
mod metrics;
mod progress;
mod runner;
mod selfdestruct;

use crate::config::AgentConfig;

#[derive(Debug, Parser)]
#[command(name = "onrup-agent", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Run the agent loop. Wraps the trainer/server command.
    Run(RunArgs),
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Mode {
    Train,
    Serve,
}

#[derive(Debug, clap::Args)]
pub struct RunArgs {
    #[arg(long, value_enum)]
    pub mode: Mode,
    /// Shell command line to execute and supervise.
    #[arg(long)]
    pub trainer_cmd: String,
    /// Optional explicit max lifetime (seconds). Defaults to the value of
    /// `ONRUP_MAX_LIFETIME_SECONDS` env (orchestrator-supplied).
    #[arg(long)]
    pub max_lifetime_seconds: Option<u64>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Run(args) => {
            let cfg = AgentConfig::from_env(&args)?;
            runner::run(cfg).await
        }
    }
}

fn init_tracing() {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,aws_smithy_runtime=warn"));
    fmt().with_env_filter(filter).init();
}
