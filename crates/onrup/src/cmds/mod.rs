//! Subcommand implementations. Each module exports `Args` + `async fn run`.

pub mod all_in_one;
pub mod api;
pub mod api_init;
pub mod billing;
pub mod billing_plans;
pub mod commerce_worker;
pub mod db;
pub mod forecaster;
pub mod hf_publisher;
pub mod issue_instance_jwt;
pub mod janitor;
pub mod log_rollup;
pub mod marketplace_poller;
pub mod parquet_dump;
pub mod progress;
pub mod query;
pub mod recompactor;
pub mod serve_gateway;
pub mod serve_orchestrator;
pub mod storage_janitor;
pub mod storage_probe;
pub mod templates;
pub mod train_orchestrator;
