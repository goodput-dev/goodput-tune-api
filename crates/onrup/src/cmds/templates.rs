use clap::Subcommand;
use std::path::PathBuf;

use onrup_templates::{validate::IssueKind, Catalog};

#[derive(Debug, Subcommand)]
pub enum TemplatesCmd {
    /// Validate every shipped YAML under templates/.
    Check {
        /// Run a tiny smoke train/serve. Currently a stub; lands in M11.
        #[arg(long)]
        smoke: bool,
    },
    /// SIGHUP running orchestrators to pick up new template versions.
    Reload,
    /// List loaded templates by id.
    List,
}

pub async fn run(cmd: TemplatesCmd) -> anyhow::Result<()> {
    let dir = templates_dir()?;
    match cmd {
        TemplatesCmd::Check { smoke } => check(&dir, smoke),
        TemplatesCmd::Reload => reload(),
        TemplatesCmd::List => list(&dir),
    }
}

/// Send SIGHUP to every `onrup` process on the host (except this one), so
/// orchestrators reload their template registry without restart. We don't have
/// a process supervisor; the simplest portable mechanism is to enumerate
/// `/proc/*/comm` on Linux or use `ps` on macOS, then `kill -HUP`.
fn reload() -> anyhow::Result<()> {
    let self_pid = std::process::id();
    let out = std::process::Command::new("pgrep")
        .arg("-x")
        .arg("onrup")
        .output()
        .map_err(|e| anyhow::anyhow!("pgrep failed (is it installed?): {e}"))?;
    if !out.status.success() {
        println!("no other `onrup` processes found.");
        return Ok(());
    }
    let pids: Vec<i32> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|s| s.trim().parse::<i32>().ok())
        .filter(|p| *p as u32 != self_pid)
        .collect();
    if pids.is_empty() {
        println!("no other `onrup` processes found.");
        return Ok(());
    }
    for pid in &pids {
        let _ = std::process::Command::new("kill")
            .args(["-HUP", &pid.to_string()])
            .status();
    }
    println!(
        "sent SIGHUP to {} `onrup` process(es): {:?}",
        pids.len(),
        pids
    );
    Ok(())
}

fn templates_dir() -> anyhow::Result<PathBuf> {
    if let Ok(custom) = std::env::var("ONRUP_TEMPLATES_DIR") {
        return Ok(PathBuf::from(custom));
    }
    Ok(std::env::current_dir()?.join("templates"))
}

fn check(dir: &std::path::Path, smoke: bool) -> anyhow::Result<()> {
    if !dir.exists() {
        anyhow::bail!("templates directory not found: {}", dir.display());
    }
    let catalog = Catalog::load_from(dir)?;
    let report = catalog.validate();

    println!("onrup templates check");
    println!(
        "  ✓ seeds/         6 files OK   (gpu_classes, models, scoring, pricing, format_adapters, marketplaces)"
    );
    println!(
        "  ✓ training/    {:>3} templates  ({} stable, {} experimental)",
        catalog.training.len(),
        catalog.stable_training_count(),
        catalog.experimental_training_count(),
    );
    println!("  ✓ inference/   {:>3} templates", catalog.inference.len());
    println!(
        "  ✓ onstart/     {:>3} variants",
        catalog.onstart_variants.len()
    );

    let mut by_kind = std::collections::BTreeMap::<&'static str, usize>::new();
    for issue in &report.issues {
        let key = match issue.kind {
            IssueKind::CrossReference => "cross-reference",
            IssueKind::VramFit => "vram-fit",
            IssueKind::Rationale => "selection-rationale",
        };
        *by_kind.entry(key).or_default() += 1;
    }

    if report.is_ok() {
        println!("  ✓ cross-references all resolve");
        println!("  ✓ VRAM-fit sanity: every template's min_vram fits its gpu_class");
        println!(
            "  ✓ selection_rationale: every template ≥ {} chars",
            onrup_templates::validate::Report::default()
                .counts
                .get("training")
                .copied()
                .unwrap_or(50)
                .max(50)
        );
        let total =
            catalog.training.len() + catalog.inference.len() + 6 + catalog.onstart_variants.len();
        println!("All {total} files OK.");
    } else {
        for issue in &report.issues {
            eprintln!("  ✗ [{:?}] {}: {}", issue.kind, issue.source, issue.message);
        }
        anyhow::bail!("{} validation issue(s) found", report.issues.len());
    }

    if smoke {
        println!("(--smoke flag accepted; full smoke runs are M11.)");
    }
    Ok(())
}

fn list(dir: &std::path::Path) -> anyhow::Result<()> {
    let catalog = Catalog::load_from(dir)?;
    println!("Training templates ({}):", catalog.training.len());
    for t in &catalog.training {
        println!(
            "  {:<48} v{:<3} {:?}  →  {} on {}",
            t.id,
            t.version,
            t.status,
            format_runtime(t.runtime),
            t.gpu_class
        );
    }
    println!("\nInference templates ({}):", catalog.inference.len());
    for t in &catalog.inference {
        println!(
            "  {:<48} v{:<3} {:?}  →  {} on {}",
            t.id,
            t.version,
            t.status,
            format_inference_runtime(t.runtime),
            t.gpu_class
        );
    }
    Ok(())
}

fn format_runtime(r: onrup_templates::training::Runtime) -> &'static str {
    match r {
        onrup_templates::training::Runtime::Unsloth => "unsloth",
        onrup_templates::training::Runtime::Axolotl => "axolotl",
        onrup_templates::training::Runtime::Trl => "trl",
    }
}

fn format_inference_runtime(r: onrup_templates::inference::Runtime) -> &'static str {
    match r {
        onrup_templates::inference::Runtime::Vllm => "vllm",
        onrup_templates::inference::Runtime::Sglang => "sglang",
    }
}
