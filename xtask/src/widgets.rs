//! `cargo xtask widgets`: keeps the interface on the suite's design system, with the suite's own checker
//! (craft-design-lint).
//!
//! `clippy.toml` must carry the suite's list of stock egui widgets, stock tooltips and raw colour constructors, which
//! `cargo clippy` then refuses. The sources named in `design-lint.toml` are read for literal sizes, named colour
//! constants, style changes and stock tooltips, and each file's count per rule is held at its count in
//! `design-lint.baseline.toml`. A count may fall and never rise.

use std::path::Path;

use craft_design_lint::{Baseline, Config, check, check_clippy};

/// The findings the interface had when the check was added, per file and rule.
const BASELINE: &str = "design-lint.baseline.toml";

pub fn run(root: &Path, option: Option<&str>) -> Result<(), String> {
    let config = Config::load(&root.join("design-lint.toml")).map_err(|e| e.to_string())?;
    let report = check(&config, root).map_err(|e| e.to_string())?;
    let baseline = root.join(BASELINE);
    match option {
        // After removing findings, never to admit one.
        Some("--write") => {
            std::fs::write(&baseline, Baseline::from_report(&report).to_toml()).map_err(|e| format!("{}: {e}", baseline.display()))?;
            println!("wrote {BASELINE}: {}", report.summary_line());
            Ok(())
        }
        Some("--list") => {
            print!("{}", report.render_with_table());
            Ok(())
        }
        Some(other) => Err(format!("unknown option `{other}`; usage: cargo xtask widgets [--list|--write]")),
        None => {
            check_clippy(root).map_err(|e| e.to_string())?;
            let result = Baseline::load(&baseline).map_err(|e| e.to_string())?.check(&report);
            print!("{}", result.render());
            if result.exit_code() == 0 {
                Ok(())
            } else {
                Err("design-system findings above the baseline (cargo xtask widgets --list prints them)".into())
            }
        }
    }
}
