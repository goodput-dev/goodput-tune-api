//! Loads every shipped YAML file under `templates/` and runs the full
//! validator. Fails the build if any new file breaks a cross-reference or
//! drops below the rationale threshold.

use std::path::PathBuf;

use onrup_templates::Catalog;

fn templates_root() -> PathBuf {
    // CARGO_MANIFEST_DIR points at crates/onrup-templates; templates/ is at workspace root.
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // crates/
    p.pop(); // workspace root
    p.push("templates");
    p
}

#[test]
fn full_catalog_loads_and_validates() {
    let root = templates_root();
    assert!(
        root.exists(),
        "templates/ directory missing at {}",
        root.display()
    );

    let catalog = Catalog::load_from(&root).expect("load catalog");
    let report = catalog.validate();

    if !report.is_ok() {
        for issue in &report.issues {
            eprintln!("[{:?}] {}: {}", issue.kind, issue.source, issue.message);
        }
        panic!(
            "catalog validation failed: {} issue(s)",
            report.issues.len()
        );
    }

    // Spot-check key counts against catalog.md.
    assert_eq!(catalog.gpu_classes.classes.len(), 13, "gpu_classes count");
    assert_eq!(catalog.training.len(), 40, "training template count");
    assert_eq!(catalog.inference.len(), 8, "inference template count");
    assert_eq!(
        catalog.marketplaces.marketplaces.len(),
        8,
        "marketplaces count"
    );
}
