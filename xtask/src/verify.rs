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

impl Step {
    fn is_website(&self) -> bool {
        matches!(self.name, "website-test" | "website-build" | "website-smoke")
    }

    /// Construct the command in its working directory without running it.
    pub fn command(&self, root: &Path) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .envs(self.envs.iter().copied())
            .current_dir(root);
        if self.is_website() {
            command.current_dir(root.join("website"));
        }
        command
    }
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
        steps.push(Step {
            name: "pages-test",
            program: "bash".into(),
            args: vec![".github/release/pages-test.sh".into()],
            envs: Vec::new(),
            one_test: false,
        });
        for (name, args) in [
            ("website-test", &["test"][..]),
            ("website-build", &["run", "build"][..]),
            ("website-smoke", &["run", "smoke"][..]),
        ] {
            steps.push(Step {
                name,
                program: if cfg!(windows) { "npm.cmd" } else { "npm" }.into(),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                envs: Vec::new(),
                one_test: false,
            });
        }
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
    let record = root.join("target/browser-release/manifest.json");
    let mut gated_record = None;
    for step in steps {
        println!("==> {}", step.name);
        let mut command = step.command(root);
        if step.name == "test" && !root.join("playground/node_modules/typescript/bin/tsc").is_file() {
            eprintln!("TypeScript missing for bindings tests: run npm ci in playground");
            failed.push(step.name);
            continue;
        }
        if matches!(step.name, "check-runtime-core" | "test")
            && !root.join("apps/workshop/node_modules/vite/bin/vite.js").is_file()
        {
            eprintln!("Workshop dependencies missing: run npm ci in apps/workshop");
            failed.push(step.name);
            continue;
        }
        if step.is_website() && !root.join("website/node_modules").is_dir() {
            eprintln!("Website dependencies missing: run npm ci in website");
            failed.push(step.name);
            continue;
        }
        if step.name == "website-smoke" && !root.join("tests/browser/node_modules/playwright-core").is_dir() {
            eprintln!("Playwright missing: run npm ci in tests/browser");
            failed.push(step.name);
            continue;
        }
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
        if passed && step.args.iter().any(|arg| arg == "browser_gates") {
            // Keep the original record outside the tree later steps can write (R-REL-20).
            match std::fs::read(&record) {
                Ok(bytes) => gated_record = Some(bytes),
                Err(error) => {
                    eprintln!("browser publication record: {error}");
                    failed.push(step.name);
                }
            }
            match browser_size_table(root) {
                Ok(table) => println!("{table}"),
                Err(error) => {
                    eprintln!("browser size report: {error:#}");
                    failed.push(step.name);
                }
            }
        }
        if !passed {
            failed.push(step.name);
        }
    }
    if let Some(bytes) = gated_record
        && std::fs::read(record).ok().as_ref() != Some(&bytes)
    {
        eprintln!("browser publication record changed after the release gate");
        failed.push("browser-publication");
    }
    failed
}

fn browser_size_table(root: &Path) -> Result<String> {
    let path = root.join("target/browser-release/size.json");
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).with_context(|| path.display().to_string())?)?;
    let sizes = report
        .get("gzip_bytes")
        .and_then(|v| v.as_object())
        .context("missing gzip sizes")?;
    let mut table = String::from("full-runtime size, budget 1750000 (gzip -n -9, bytes)");
    let mut total = 0_u64;
    // The D-299 total includes both pinned state lanes (D-305, D-327); the binding is inside the
    // controller, `typescript_adapter` (D-309).
    for name in [
        "velme_web_bg.wasm",
        "velme_web.js",
        "worker.mjs",
        "state-worker.mjs",
        "state-table.json",
        "shell-worker.mjs",
        "shell-table.json",
        "typescript_adapter",
    ] {
        let size = sizes
            .get(name)
            .and_then(|v| v.as_u64())
            .with_context(|| format!("missing {name} size"))?;
        total = total.checked_add(size).context("size overflow")?;
        table.push_str(&format!("\n{name} {size}"));
    }
    anyhow::ensure!(
        report.get("total").and_then(|v| v.as_u64()) == Some(total),
        "wrong gzip total"
    );
    Ok(format!("{table}\ntotal {total}"))
}

#[test]
fn browser_size_table_survives_test_capture() -> Result<()> {
    let root = tempfile::tempdir()?;
    assert!(browser_size_table(root.path()).is_err());
    let dir = root.path().join("target/browser-release");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("size.json"),
        br#"{"gzip_bytes":{"velme_web_bg.wasm":3,"velme_web.js":2,"worker.mjs":1,"typescript_adapter":4},"total":10}"#,
    )?;
    // P7p4a review finding 1: the release total counts the state Worker, state table and binding, so a report
    // without them, or a total that leaves them out, is refused.
    assert!(browser_size_table(root.path()).is_err());
    // D-309: the state binding ships inside the controller, so `typescript_adapter` already counts it.
    let rows = r#""velme_web_bg.wasm":3,"velme_web.js":2,"worker.mjs":1,"state-worker.mjs":5,"state-table.json":6,"shell-worker.mjs":7,"shell-table.json":8,"typescript_adapter":4"#;
    std::fs::write(
        dir.join("size.json"),
        format!(r#"{{"gzip_bytes":{{{rows}}},"total":10}}"#),
    )?;
    assert!(browser_size_table(root.path()).is_err());
    std::fs::write(
        dir.join("size.json"),
        format!(r#"{{"gzip_bytes":{{{rows}}},"total":36}}"#),
    )?;
    assert_eq!(
        browser_size_table(root.path())?,
        "full-runtime size, budget 1750000 (gzip -n -9, bytes)\nvelme_web_bg.wasm 3\nvelme_web.js 2\nworker.mjs 1\n\
         state-worker.mjs 5\nstate-table.json 6\nshell-worker.mjs 7\nshell-table.json 8\ntypescript_adapter 4\ntotal 36"
    );
    Ok(())
}

// P9d2 review finding 3: fail before launching an otherwise successful command.
#[test]
fn missing_bindings_compiler_fails_preflight() -> Result<()> {
    let root = tempfile::tempdir()?;
    assert_eq!(run_steps(root.path(), &[cargo_step("test", &["--version"])]), ["test"]);
    Ok(())
}
