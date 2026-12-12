use clap::Subcommand;
use tracing::info;

#[derive(Debug, Subcommand)]
pub enum DbCmd {
    /// Apply pending sqlx migrations.
    Migrate,
    /// Load templates/seed/*.yml into the catalog tables. Idempotent.
    Seed,
}

pub async fn run(cmd: DbCmd) -> anyhow::Result<()> {
    let database_url =
        std::env::var("DATABASE_URL").map_err(|_| anyhow::anyhow!("DATABASE_URL is required"))?;

    match cmd {
        DbCmd::Migrate => {
            info!("connecting to database");
            let pool = onrup_db::pool::connect(&database_url).await?;
            info!("running migrations");
            onrup_db::migrate(&pool).await?;
            info!("✓ migrations applied");
        }
        DbCmd::Seed => {
            info!("connecting to database");
            let pool = onrup_db::pool::connect(&database_url).await?;
            let templates_dir = templates_dir()?;
            info!(?templates_dir, "running seed");
            let summary = onrup_db::seed::run(&pool, &templates_dir).await?;
            info!(
                marketplaces = summary.marketplaces,
                gpu_classes = summary.gpu_classes,
                models = summary.models,
                training = summary.training_templates,
                inference = summary.inference_templates,
                "✓ seed complete"
            );
        }
    }
    Ok(())
}

fn templates_dir() -> anyhow::Result<std::path::PathBuf> {
    if let Ok(custom) = std::env::var("ONRUP_TEMPLATES_DIR") {
        return Ok(std::path::PathBuf::from(custom));
    }
    Ok(std::env::current_dir()?.join("templates"))
}
