//! `cargo xtask <verify [--quick] [--skip-website-smoke] | gate | layering | features | ac-audit [--strict] [--list] | site-reference <outdir> | render-prompt ...>`.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};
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
            let mut steps = verify::steps(quick)?;
            if flag("--skip-website-smoke") {
                steps.retain(|step| step.name != "website-smoke");
            }
            let failed = verify::run_steps(&root, &steps);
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
        Some("site-reference") => {
            let [_, out] = args.as_slice() else {
                bail!("usage: cargo xtask site-reference <outdir>");
            };
            xtask::site_reference::generate(&root, Path::new(out))?;
            Ok(ExitCode::SUCCESS)
        }
        Some("layering") => {
            let violations = layering::check_workspace(&root)?;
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
        Some("collect-provider-evidence") => {
            let mut tuple = None;
            let mut out = None;
            let mut iter = args.iter().skip(1);
            while let Some(arg) = iter.next() {
                match arg.as_str() {
                    "--tuple" => tuple = iter.next().cloned(),
                    "--out" => out = iter.next().cloned(),
                    other => bail!("unknown argument `{other}`"),
                }
            }
            let tuple = tuple.ok_or_else(|| anyhow::anyhow!("missing `--tuple <tuple-id>`"))?;
            let out = out.ok_or_else(|| anyhow::anyhow!("missing `--out <evidence.json>`"))?;
            let key = std::env::var("VELME_PROVIDER_KEY")
                .ok()
                .filter(|v| !v.is_empty())
                .or_else(|| {
                    let fallback = if tuple.starts_with("anthropic-") {
                        "ANTHROPIC_API_KEY"
                    } else if tuple.starts_with("openai-") {
                        "OPENAI_API_KEY"
                    } else {
                        return None;
                    };
                    std::env::var(fallback).ok().filter(|v| !v.is_empty())
                })
                .ok_or_else(|| {
                    anyhow::anyhow!("set VELME_PROVIDER_KEY (or ANTHROPIC_API_KEY / OPENAI_API_KEY) in the environment")
                })?;
            // C4: compile the test binary first without the provider key in the environment, then
            // run the compiled binary directly with only VELME_PROVIDER_KEY.
            let build_out = collect_evidence_build_command(&cargo_program()).output()?;
            if !build_out.status.success() {
                eprint!("{}", String::from_utf8_lossy(&build_out.stderr));
                return Ok(ExitCode::FAILURE);
            }
            let stdout = String::from_utf8(build_out.stdout).context("cargo build JSON stdout")?;
            let binary = browser_gates_executable(&stdout)?;
            let status = collect_evidence_run_command(&binary, &tuple, &out, &key).status()?;
            Ok(if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        _ => bail!(
            "usage: cargo xtask <verify [--quick] [--skip-website-smoke] | gate | layering | features | ac-audit [--strict] [--list] | site-reference <outdir> | render-prompt <file> <Goal> [options] | collect-provider-evidence --tuple <id> --out <file>>"
        ),
    }
}

fn scrub_provider_keys(cmd: &mut Command) {
    cmd.env_remove("VELME_PROVIDER_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY");
    for (key, _) in std::env::vars_os() {
        let upper = key.to_string_lossy().to_ascii_uppercase();
        if upper.ends_with("_API_KEY") || upper.starts_with("VELME_SECRET_") {
            cmd.env_remove(key);
        }
    }
}

fn collect_evidence_build_command(cargo: &str) -> Command {
    let mut cmd = Command::new(cargo);
    scrub_provider_keys(&mut cmd);
    cmd.args([
        "test",
        "--locked",
        "--no-run",
        "--message-format=json",
        "-p",
        "xtask",
        "--test",
        "browser_gates",
    ]);
    cmd
}

fn browser_gates_executable(cargo_json: &str) -> Result<PathBuf> {
    cargo_json
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|m| {
            m.get("reason").and_then(serde_json::Value::as_str) == Some("compiler-artifact")
                && m.get("target")
                    .and_then(|t| t.get("name"))
                    .and_then(serde_json::Value::as_str)
                    == Some("browser_gates")
        })
        .and_then(|m| {
            m.get("executable")
                .and_then(serde_json::Value::as_str)
                .map(PathBuf::from)
        })
        .context("missing compiled browser_gates test executable in cargo --no-run output")
}

fn collect_evidence_run_command(binary: &Path, tuple: &str, out: &str, key: &str) -> Command {
    let mut cmd = Command::new(binary);
    scrub_provider_keys(&mut cmd);
    cmd.args(["--ignored", "--exact", "collect_provider_evidence", "--nocapture"])
        .env("VELME_COLLECT_TUPLE", tuple)
        .env("VELME_EVIDENCE_OUT", out)
        .env("VELME_PROVIDER_KEY", key);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn p7p2a_c4_collect_evidence_build_omits_key_and_run_targets_binary() {
        let build = collect_evidence_build_command("cargo");
        let build_args: Vec<&OsStr> = build.get_args().collect();
        assert!(build_args.contains(&OsStr::new("--no-run")), "{build_args:?}");
        assert!(
            build_args.contains(&OsStr::new("--message-format=json")),
            "{build_args:?}"
        );
        let build_envs: Vec<(&OsStr, Option<&OsStr>)> = build.get_envs().collect();
        for forbidden in ["VELME_PROVIDER_KEY", "ANTHROPIC_API_KEY", "OPENAI_API_KEY"] {
            assert!(
                build_envs.contains(&(OsStr::new(forbidden), None)),
                "build command must explicitly remove {forbidden}"
            );
        }

        let sample =
            r#"{"reason":"compiler-artifact","target":{"name":"browser_gates"},"executable":"/tmp/browser_gates-123"}"#;
        let binary = browser_gates_executable(sample).expect("parse test executable");
        assert_eq!(binary, PathBuf::from("/tmp/browser_gates-123"));

        let run = collect_evidence_run_command(&binary, "anthropic-messages-haiku-5-5", "/tmp/ev.json", "sk-test");
        assert_eq!(run.get_program(), OsStr::new("/tmp/browser_gates-123"));
        let run_envs: Vec<(&OsStr, Option<&OsStr>)> = run.get_envs().collect();
        assert!(run_envs.contains(&(OsStr::new("VELME_PROVIDER_KEY"), Some(OsStr::new("sk-test")))));
        assert!(run_envs.contains(&(OsStr::new("ANTHROPIC_API_KEY"), None)));
        assert!(run_envs.contains(&(OsStr::new("OPENAI_API_KEY"), None)));
    }
}
