//! `cargo xtask <verify [--quick] | gate | layering | features | ac-audit [--strict] [--list] | render-prompt ...>`.

use std::process::{Command, ExitCode};

use anyhow::{Result, bail};
use xtask::{ac_audit, cargo_program, features, gate, layering, verify, workspace_root};

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("xtask: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = workspace_root()?;
    let flag = |name: &str| args.iter().skip(1).any(|a| a == name);
    match args.first().map(String::as_str) {
        Some("verify") => {
            let quick = flag("--quick");
            let failed = verify::run_steps(&root, &verify::steps(quick)?);
            if failed.is_empty() {
                println!("verify: all steps passed");
                Ok(ExitCode::SUCCESS)
            } else {
                println!("verify: FAILED: {}", failed.join(", "));
                Ok(ExitCode::FAILURE)
            }
        }
        Some("gate") => {
            let mut failed = verify::run_steps(&root, &gate::perf_steps());
            // An error in the `ac_rdm` step is its failure, never one that hides the perf results.
            match gate::rdm(&root) {
                Ok(true) => {}
                Ok(false) => failed.push("ac_rdm"),
                Err(error) => {
                    eprintln!("ac_rdm: {error:#}");
                    failed.push("ac_rdm");
                }
            }
            if failed.is_empty() {
                println!("gate: all steps passed");
                Ok(ExitCode::SUCCESS)
            } else {
                println!("gate: FAILED: {}", failed.join(", "));
                Ok(ExitCode::FAILURE)
            }
        }
        Some("layering") => {
            let violations = layering::check_manifest(&root.join("Cargo.toml"))?;
            for violation in &violations {
                println!("layering: {violation}");
            }
            Ok(if violations.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        Some("features") => {
            let offending = features::check(&root)?;
            for line in &offending {
                println!(
                    "features: velme-cli's normal dependencies enable a test-only feature ({}): {line}",
                    features::TEST_ONLY.join(", ")
                );
            }
            Ok(if offending.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        Some("ac-audit") => {
            let report = ac_audit::audit(&root)?;
            let uncovered = report.uncovered();
            println!(
                "ac-audit: {} of {} criteria have a test",
                report.covered.len(),
                report.defined.len()
            );
            for id in &report.unknown {
                println!("ac-audit: a test cites unknown criterion {id}");
            }
            for id in &report.cites_retired {
                println!("ac-audit: a test cites retired {id}");
            }
            for id in &report.pending_covered {
                println!("ac-audit: pending {id} has a test now: remove it from xtask/ac-pending.txt");
            }
            for id in &report.pending_unknown {
                println!("ac-audit: xtask/ac-pending.txt lists {id}, which no spec table defines");
            }
            if !report.pending.is_empty() {
                println!(
                    "ac-audit: {} criteria pending (xtask/ac-pending.txt)",
                    report.pending.len()
                );
            }
            for (file, test) in &report.ignored {
                println!(
                    "ac-audit: {} ignores {test}, which no gate runs (only a perf file's may be ignored)",
                    file.display()
                );
            }
            if flag("--list") || flag("--strict") {
                let shown = if flag("--list") {
                    uncovered
                } else {
                    report.uncovered_not_pending()
                };
                for id in &shown {
                    println!("ac-audit: no test for {id}");
                }
            }
            Ok(if report.passes(flag("--strict")) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        // Dev tooling (P0c): the providers' own request builders run from an example of `velme-synth`, which already
        // depends on the compiler crates, so xtask itself keeps its two dependencies (INV-9).
        Some("render-prompt") => {
            let status = Command::new(cargo_program())
                .args(["run", "--quiet", "--manifest-path"])
                .arg(root.join("Cargo.toml"))
                .args(["-p", "velme-synth", "--example", "render_prompt", "--"])
                .args(args.iter().skip(1))
                .status()?;
            Ok(if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        _ => bail!(
            "usage: cargo xtask <verify [--quick] | gate | layering | features | ac-audit [--strict] [--list] | render-prompt <file> <Goal> [options]>"
        ),
    }
}
