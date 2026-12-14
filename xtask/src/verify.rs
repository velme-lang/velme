//! `cargo xtask verify`: the one local gate (`delivery/51` §4, R-QA-07, AC-QA-01).

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

/// One gate step: a command run from the repository root.
pub struct Step {
    /// Name shown in the summary.
    pub name: &'static str,
    /// Program to run.
    pub program: String,
    /// Arguments.
    pub args: Vec<String>,
    /// Extra environment variables.
    pub envs: Vec<(&'static str, &'static str)>,
    /// Whether the step runs one test with `--exact`, which passes with none found, so it must also report one passed.
    pub one_test: bool,
}

/// The `velme-cli` feature that adds the `scripted` provider (`tooling/40` §5.2, D-94): on for the gate's tests, never for
/// a release build.
/// The CLI feature shared by verify and its nested test runs.
pub const TEST_PROVIDER: &str = "velme-cli/test-provider";

fn cargo_step(name: &'static str, args: &[&str]) -> Step {
    Step {
        name,
        program: crate::cargo_program(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        envs: Vec::new(),
        one_test: false,
    }
}

/// This binary re-run with a subcommand and its arguments, so in-process checks report like any other step.
fn self_step(name: &'static str, args: &[&str]) -> Result<Step> {
    let exe = std::env::current_exe().context("locating the xtask binary")?;
    Ok(Step {
        name,
        program: exe.to_string_lossy().into_owned(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        envs: Vec::new(),
        one_test: false,
    })
}

/// The gate steps in run order; `quick` is the inner loop (fmt, clippy, tests).
pub fn steps(quick: bool) -> Result<Vec<Step>> {
    let mut steps = vec![
        cargo_step("fmt", &["fmt", "--all", "--check"]),
        cargo_step(
            "clippy",
            &[
                "clippy",
                "--workspace",
                "--all-targets",
                "--features",
                TEST_PROVIDER,
                "--",
                "-D",
                "warnings",
            ],
        ),
        // What a user gets from `cargo clippy -p velme-cli`: the default features, where `test-provider` is off and code
        // behind `cfg(feature = "test-provider")` is not seen (D-94).
        cargo_step(
            "clippy-cli",
            &["clippy", "-p", "velme-cli", "--all-targets", "--", "-D", "warnings"],
        ),
        // Workspace feature unification can enable native providers that the portable core must build without.
        cargo_step(
            "check-runtime-core",
            &["test", "--locked", "-p", "xtask", "--test", "browser_gates"],
        ),
        cargo_step(
            "test",
            &["test", "--workspace", "--all-targets", "--features", TEST_PROVIDER],
        ),
    ];
    if !quick {
        let mut doc = cargo_step("doc", &["doc", "--workspace", "--no-deps"]);
        doc.envs.push(("RUSTDOCFLAGS", "-D warnings"));
        steps.push(doc);
        steps.push(cargo_step("deny", &["deny", "check"]));
        steps.push(self_step("layering", &["layering"])?);
        steps.push(self_step("features", &["features"])?);
        // Every criterion needs a test (D-139).
        steps.push(self_step("ac-audit", &["ac-audit", "--strict"])?);
    }
    Ok(steps)
}

// The provider settings no step sees (AC-QA-02), kept with the release-mode targets' copy in one file.
#[path = "../../crates/velme-test-support/src/scrub.rs"]
mod scrub;
pub use scrub::{scrub_provider_env, test_command};

/// Numbers the homes of [`in_fresh_home`].
static HOMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Runs `run` on `command` with the provider settings scrubbed and a fresh, empty home (AC-QA-02), removed afterwards.
pub fn in_fresh_home<T>(command: &mut Command, run: impl FnOnce(&mut Command) -> T) -> T {
    // Unique within the process too, so two runs at once (tests) never share one.
    let n = HOMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let home = std::env::temp_dir().join(format!("velme-gate-home-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::create_dir_all(&home);
    scrub_provider_env(command, &home);
    let done = run(command);
    let _ = std::fs::remove_dir_all(&home);
    done
}

/// Runs every step (a failure does not stop the rest) and returns the names of the steps that failed. Each step gets a
/// fresh, empty home of its own, so no step sees what an earlier one left in it.
pub fn run_steps(root: &Path, steps: &[Step]) -> Vec<&'static str> {
    let mut failed = Vec::new();
    for step in steps {
        println!("==> {}", step.name);
        let mut command = Command::new(&step.program);
        command
            .args(&step.args)
            .envs(step.envs.iter().copied())
            .current_dir(root);
        let passed = in_fresh_home(&mut command, |command| {
            if step.one_test {
                // Captured to count what ran, then shown as it would have been.
                command.output().is_ok_and(|out| {
                    print!("{}", String::from_utf8_lossy(&out.stdout));
                    eprint!("{}", String::from_utf8_lossy(&out.stderr));
                    out.status.success() && crate::gate::ran_one(&String::from_utf8_lossy(&out.stdout))
                })
            } else {
                command.status().is_ok_and(|s| s.success())
            }
        });
        if !passed {
            failed.push(step.name);
        }
    }
    failed
}
