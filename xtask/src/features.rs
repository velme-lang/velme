//! Release-feature check (`tooling/41` R-SEC-07 area, `compiler/22` R-SYNTH-44, D-98): the test-only Cargo features never
//! reach `velme-cli`'s normal dependencies, so no release build carries a test endpoint or an unmetered entry point.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// The feature that lets a provider talk to a mock endpoint (`velme-synth`, R-SYNTH-44). `velme-test-support` turns it on;
/// nothing in `velme-cli`'s normal dependencies may.
pub const TEST_ENDPOINT: &str = "test-endpoint";

/// The feature that exposes `velme-runtime`'s and `velme-wasm`'s unmetered entry points to tests (P4 gate F4).
/// `velme-test-support` and dev-dependencies turn it on; nothing in `velme-cli`'s normal dependencies may.
pub const TEST_HOOKS: &str = "test-hooks";
/// Native whole-run limit injection for the CLI parity dossier (AC-RUN-67).
pub const TEST_SCHEDULER_LIMITS: &str = "test-scheduler-limits";

/// The test-only features, which no release build may enable.
pub const TEST_ONLY: [&str; 3] = [TEST_ENDPOINT, TEST_HOOKS, TEST_SCHEDULER_LIMITS];

/// The lines of a `cargo tree -e features` listing that name a feature of [`TEST_ONLY`].
pub fn offending_lines(tree: &str) -> Vec<&str> {
    tree.lines()
        .filter(|line| TEST_ONLY.iter().any(|feature| line.contains(feature)))
        .collect()
}

/// Runs `cargo tree -e features,normal -p velme-cli` in `root` and returns the lines that enable a feature of
/// [`TEST_ONLY`].
pub fn check(root: &Path) -> Result<Vec<String>> {
    let output = Command::new(crate::cargo_program())
        .args(["tree", "-e", "features,normal", "-p", "velme-cli", "--locked"])
        .current_dir(root)
        .output()
        .context("running `cargo tree`")?;
    if !output.status.success() {
        bail!(
            "`cargo tree` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let tree = String::from_utf8_lossy(&output.stdout);
    Ok(offending_lines(&tree).into_iter().map(str::to_owned).collect())
}
