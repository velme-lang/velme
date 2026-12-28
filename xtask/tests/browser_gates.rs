//! AC-CMP-12: test the portable production graph separately from its test harness.

use std::path::Path;
use std::process::Command;

use serde_json::Value;
use xtask::layering::{Package, packages_from_metadata};
use xtask::verify::TEST_PROVIDER;
use xtask::workspace_root;

const PORTABLE_ROOTS: &[&str] = &["velme-runtime-core", "velme-web"];
const DEV_EXCEPTIONS: &[(&str, &str)] = &[("velme-runtime-core", "velme-test-support")];
const BROWSER: &str = "wasm32-unknown-unknown";

#[allow(clippy::expect_used, clippy::panic)]
fn output(command: &mut Command) -> String {
    let output = command.output().unwrap_or_else(|error| panic!("{command:?}: {error}"));
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 command output")
}

/// `npm` and `npx` are batch shims on Windows (`npm.cmd`), which `Command` does not find by bare name.
pub(crate) fn node_tool(name: &str) -> Command {
    Command::new(if cfg!(windows) {
        format!("{name}.cmd")
    } else {
        name.to_owned()
    })
}

fn cargo(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO"));
    command
        .current_dir(root)
        .env_remove("VELME_PROVIDER_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY");
    for (key, _) in std::env::vars_os() {
        let upper = key.to_string_lossy().to_ascii_uppercase();
        if upper.ends_with("_API_KEY") || upper.starts_with("VELME_SECRET_") {
            command.env_remove(key);
        }
    }
    command
}

fn has_built_library(messages: &str, package: &str) -> bool {
    let target = package.replace('-', "_");
    messages.lines().any(|line| {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        message.get("reason").and_then(Value::as_str) == Some("compiler-artifact")
            && message
                .get("target")
                .and_then(|target| target.get("name"))
                .and_then(Value::as_str)
                == Some(target.as_str())
            && message
                .get("filenames")
                .and_then(Value::as_array)
                .is_some_and(|filenames| {
                    filenames.iter().filter_map(Value::as_str).any(|filename| {
                        matches!(
                            Path::new(filename).extension().and_then(|extension| extension.to_str()),
                            Some("rlib" | "wasm" | "so" | "dylib" | "dll")
                        )
                    })
                })
    })
}

fn forbidden(name: &str) -> bool {
    matches!(
        name,
        "tokio"
            | "cap-std"
            | "cap-fs-ext"
            | "cap-primitives"
            | "velme-wasm"
            | "wasmtime"
            | "ureq"
            | "ureq-proto"
            | "rustls"
            | "ring"
            | "getrandom"
            | "velme-cli"
            | "velme-runtime"
            | "velme-test-support"
    ) || ["tokio-", "wasmtime-", "rustls-"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

fn declared_violations(package: &Package) -> Vec<String> {
    package
        .deps
        .iter()
        .filter_map(|dep| {
            let exception = DEV_EXCEPTIONS.contains(&(package.name.as_str(), dep.name.as_str()));
            let invalid = if dep.dev {
                !exception && forbidden(&dep.name)
            } else {
                forbidden(&dep.name)
            };
            invalid.then(|| {
                format!(
                    "{} -> {} ({})",
                    package.name,
                    dep.name,
                    if dep.dev { "dev" } else { "production" }
                )
            })
        })
        .collect()
}

#[allow(clippy::expect_used)]
fn resolved_violations(tree: &str) -> Vec<String> {
    tree.lines()
        .filter_map(|line| {
            let (package, features) = line.split_once('|').expect("cargo tree package and unified features");
            let name = package.split_whitespace().next().expect("package name");
            let native_feature = features.split(',').any(|feature| {
                feature == xtask::features::TEST_SCHEDULER_LIMITS
                    || (name == "velme-synth" && (feature.starts_with("provider-") || feature == "test-endpoint"))
            });
            (forbidden(name) || native_feature).then(|| line.to_owned())
        })
        .collect()
}

#[test]
fn ac_cmp_12_portable_graph() {
    let root = workspace_root().expect("workspace");
    let metadata = output(cargo(&root).args(["metadata", "--locked", "--no-deps", "--format-version", "1"]));
    let packages = packages_from_metadata(&metadata).expect("workspace metadata");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let version = output(Command::new(rustc).arg("-vV"));
    let native = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .expect("native host triple");
    for name in PORTABLE_ROOTS {
        let package = packages
            .iter()
            .find(|package| package.name == *name)
            .expect("portable root is a workspace member");
        let violations = declared_violations(package);
        assert!(violations.is_empty(), "declared edges: {violations:?}");

        for target in [BROWSER, native] {
            let args = ["--locked", "-p", name, "--no-default-features", "--target", target];
            let production = output(cargo(&root).arg("tree").args(args).args([
                "-e",
                "normal,build",
                "--prefix",
                "none",
                "--format",
                "{p}|{f}",
            ]));
            assert!(
                production.lines().any(|line| line.starts_with(&format!("{name} "))),
                "{name} was not resolved"
            );
            if *name == "velme-web" {
                // Seam 2: the ordinary build must exclude the harness even if defaults change.
                let defaults = output(cargo(&root).args([
                    "tree",
                    "--locked",
                    "-p",
                    name,
                    "--target",
                    target,
                    "-e",
                    "normal,build",
                    "--depth",
                    "0",
                    "--prefix",
                    "none",
                    "--format",
                    "{p}|{f}",
                ]));
                assert!(defaults.starts_with("velme-web "), "missing default web root");
                for line in [defaults.as_str(), production.lines().next().expect("web root")] {
                    let (_, features) = line.trim().split_once('|').expect("resolved web features");
                    assert!(
                        !features.split(',').any(|f| f == "parity"),
                        "test probes leaked into {target}: {line}"
                    );
                }
            }
            let violations = resolved_violations(&production);
            assert!(violations.is_empty(), "{target} production graph: {violations:?}");

            // Dev dependencies unify features only for test builds. Test-support is permitted on its named direct edge
            // and its native test-server graph is outside the portable build.
            let dev = output(
                cargo(&root)
                    .arg("tree")
                    .args(args)
                    .args(["-e", "dev", "--depth", "1", "--prefix", "depth", "--format", "{p}"]),
            );
            assert!(
                dev.lines().any(|line| line.starts_with(&format!("0{name} "))),
                "{target} dev graph did not resolve {name}"
            );
            for line in dev.lines().filter_map(|line| line.strip_prefix('1')) {
                let dependency = line.split_whitespace().next().expect("dev package name");
                assert!(
                    !forbidden(dependency) || DEV_EXCEPTIONS.contains(&(*name, dependency)),
                    "{target} forbidden dev edge: {name} -> {dependency}"
                );
            }
            let mut build = cargo(&root);
            build.arg("build").args(args).arg("--message-format=json");
            if target == BROWSER {
                build.arg("--target-dir").arg(root.join("target/browser-portable"));
                if *name == "velme-web" {
                    build.arg("--release");
                }
            }
            let build = output(&mut build);
            // A successful cargo check reports only metadata, even when a prior build left an rlib on disk.
            assert!(
                has_built_library(&build, name),
                "{target} did not build a library for {name}"
            );
        }
    }
}

#[test]
fn ac_cmp_12_p7b_g8_9_scheduler_limits_are_test_only() {
    let cli = "velme-runtime feature \"test-scheduler-limits\"";
    let portable = "velme-runtime-core v0.4|default,test-scheduler-limits";
    assert_eq!(xtask::features::offending_lines(cli), [cli]);
    assert_eq!(resolved_violations(portable), [portable]);
}

#[test]
fn portable_graph_rejects_forbidden_edges_and_unified_features() {
    let fixture = |dependency, kind| {
        let metadata = format!(
            r#"{{"packages":[{{"name":"velme-runtime-core","dependencies":[{{"name":"{dependency}","kind":{kind}}}]}}]}}"#
        );
        packages_from_metadata(&metadata).expect("fixture").remove(0)
    };

    assert_eq!(
        declared_violations(&fixture("tokio", r#""build""#)),
        ["velme-runtime-core -> tokio (production)"]
    );
    assert!(declared_violations(&fixture("velme-test-support", r#""dev""#)).is_empty());
    assert_eq!(
        declared_violations(&fixture("velme-test-support", "null")),
        ["velme-runtime-core -> velme-test-support (production)"]
    );
    assert!(declared_violations(&fixture("portable-helper", "null")).is_empty());
    assert_eq!(
        resolved_violations("velme-runtime-core v0.4|\nportable-helper v0.4|\nvelme-synth v0.4|provider-external"),
        ["velme-synth v0.4|provider-external"]
    );
    assert_eq!(
        resolved_violations("velme-runtime-core v0.4|\ngetrandom v0.3|std"),
        ["getrandom v0.3|std"]
    );
}

/// Nested cargo runs build `velme` with different features, and each one replaces `target/debug/velme` while it links.
/// Hold this while building or launching the binary, so no other gate finds it missing. Not reentrant.
pub(crate) fn velme_binary() -> std::sync::MutexGuard<'static, ()> {
    static BINARY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    BINARY.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn locked_adapter_test_command(root: &Path) -> Command {
    let mut command = cargo(root);
    command.args([
        "test",
        "--locked",
        "-p",
        "velme-cli",
        "--features",
        TEST_PROVIDER,
        "--test",
        "locked",
        "browser_adapter::locked_adapter_reports",
        "--",
        "--exact",
    ]);
    command
}

#[test]
fn locked_adapter_cli_test_uses_verify_provider_feature() {
    let command = locked_adapter_test_command(Path::new("."));
    let args: Vec<_> = command.get_args().collect();
    assert!(args.windows(2).any(|pair| pair == ["--features", TEST_PROVIDER]));
}

#[test]
fn private_web_adapter_is_excluded_from_crate_publication() {
    let root = workspace_root().expect("workspace");
    let metadata = output(cargo(&root).args(["metadata", "--locked", "--no-deps", "--format-version", "1"]));
    let value: serde_json::Value = serde_json::from_str(&metadata).expect("workspace metadata");
    let web = value["packages"]
        .as_array()
        .expect("packages")
        .iter()
        .find(|package| package["name"] == "velme-web")
        .expect("web package");
    assert_eq!(web["publish"], serde_json::json!([]));
}

// The CLI integration harness supplies the native binary and exercises the same project through both hosts.
#[test]
fn ac_cmp_13_locked_adapter_reports() {
    let _binary = velme_binary();
    let root = workspace_root().expect("workspace");
    let result = output(&mut locked_adapter_test_command(&root));
    assert!(result.contains("1 passed"), "{result}");
    let result = output(cargo(&root).args(["test", "--locked", "-p", "velme-web", "--lib"]));
    assert!(
        result.contains("test result: ok.") && !result.contains("ok. 0 passed;"),
        "{result}"
    );
}

#[path = "browser_gates/parity.rs"]
mod parity;
#[path = "../../tests/browser/projection.rs"]
mod projection;
#[path = "browser_gates/release.rs"]
mod release;

#[test]
fn ac_run_67_browser_native_parity() {
    parity::check(&workspace_root().expect("workspace"), false);
}

#[test]
fn ac_emb_18_workshop_registration_parity() {
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
fn ac_web_01_browser_host_gate() {
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
fn ac_web_02_locked_gallery_shell() {
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
fn ac_web_03_paste_authoring() {
    parity::check(&workspace_root().expect("workspace"), true);
}

// AC-EMB-04 adds Worker lifetime probes to the native limit tests. AC-EMB-05
// joins state.rs refusal and wire tests to the seeded, CLI and restart gates.
#[test]
fn ac_emb_16_pure_embedding_and_stage_one_compatibility() {
    parity::check(&workspace_root().expect("workspace"), true);
}

// The Stage 1 live preview (D-306): lane, watchdog, selectors, intents and Stage 0 bookkeeping in the shipped site, with
// each check seen to fail on a variant of the shipped chunk that breaks its rule (P7p4b).
#[test]
fn ac_web_05_locked_preview_state() {
    parity::check(&workspace_root().expect("workspace"), true);
}

// The Stage 1 state Worker reproduces the native state adapter on 1,000 seeded events per demo, `velme run --locked
// --json` agrees on 100 of them, and the go/no-go figures stay within RFC 0008 §7 and D-305 (P7p4a).
#[test]
fn p7p4a_state_parity() {
    parity::check(&workspace_root().expect("workspace"), true);
}

// R-WEB-06, R-WEB-07, R-WEB-15 and D-368: the selected problem at 1440 and 390 px.
#[test]
fn r_web_06_selected_problem() {
    parity::check(&workspace_root().expect("workspace"), true);
}

// The run form made from the goal's signature (R-WEB-17, D-379) at 1440 and 390 px: form.mjs.
#[test]
fn ac_web_16_run_form() {
    parity::check(&workspace_root().expect("workspace"), true);
}

// Links that carry their artifacts, and app links (R-WEB-14, R-WEB-18, D-380) at 1440 and 390 px: share.mjs.
#[test]
fn ac_web_18_shares_that_run() {
    parity::check(&workspace_root().expect("workspace"), true);
}

// An app link's own view (R-WEB-18) at 1440 and 390 px: app.mjs.
#[test]
fn ac_web_17_app_view() {
    parity::check(&workspace_root().expect("workspace"), true);
}

// A draft whose parts enter the source only when they are confirmed (R-WEB-19): draft.mjs.
#[test]
fn ac_web_19_draft_confirmation() {
    parity::check(&workspace_root().expect("workspace"), true);
}

// The page that describes, drafts and confirms (R-WEB-20) at 1440 and 390 px: describe.mjs.
#[test]
fn ac_web_20_draft_page() {
    parity::check(&workspace_root().expect("workspace"), true);
}

// The questions, corrections and notices after a build (R-WEB-22) at 1440 and 390 px: questions.mjs.
#[test]
fn ac_web_22_questions_page() {
    parity::check(&workspace_root().expect("workspace"), true);
}

// The Rust, Node and Chromium cases of AC-WEB-14 share this gate's stage: both dossiers, selection.mjs and shell-worker.mjs.
#[test]
fn ac_web_14_selection_cutover() {
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
fn ac_web_13_panel_cutover() {
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
fn ac_web_12_layout_cutover() {
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
fn ac_web_11_settings_cutover() {
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
fn ac_web_06_independent_shell_worker() {
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
fn ac_web_08_locked_shadow_schedules() {
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
fn ac_web_09_settings_shadow() {
    parity::check(&workspace_root().expect("workspace"), true);
}

const STAGE_ZERO_TESTS: &[&str] = &[
    "r_web_15 the status line splits no visible character and no escape",
    "r_web_07 every build outcome shows its own status and problems",
    "r_web_07 a lock revert retires Check and Build rows",
    "r_web_03 a selector names one row of a current report",
    "r_web_07 a problem with no place in the open file gets no selector",
    "r_web_03 selectors retire with their report and never repeat",
    "r_web_03 a restart, a tab, an input edit and a tick keep the Check selection",
    "ac_web_04 the selected row survives reset, replay and eviction without diagnostic text",
    "r_web_03 the selected row decides no other state",
    "r_web_06 F8 walks its list and wraps around",
    "r_web_15 the status line starts with the host's words and stays short",
    "r_web_07 build problems leave with their build",
    "ac_web_14 a swapped, missing or listed Selection record, or an event without its catalog, never starts the Worker",
    "ac_web_14 mixed FIFO over four records with immutable row snapshots and one checkpoint",
    "ac_web_14 row admission and replay keep only the selector",
    "ac_web_14 a row retired while its step is in flight commits and counts no failure",
    "ac_web_14 an unsuccessful row leaves the waiting ones to commit",
    "ac_web_14 only a commit admitted after a failure clears its notice, for every record",
    "ac_web_14 choosing the stored row or tab drops only that record from the notice",
    "ac_web_14 a fault of settings names every change it stopped, once, before layout, panel, selection",
    "ac_web_14 a fault of settings names every change it stopped, once, before selection, panel, layout",
    "ac_web_14 a fault of layout names every change it stopped, once, before settings, panel, selection",
    "ac_web_14 a fault of layout names every change it stopped, once, before selection, panel, settings",
    "ac_web_14 a fault of panel names every change it stopped, once, before settings, layout, selection",
    "ac_web_14 a fault of panel names every change it stopped, once, before selection, layout, settings",
    "ac_web_14 a fault of selection names every change it stopped, once, before settings, layout, panel",
    "ac_web_14 a fault of selection names every change it stopped, once, before panel, layout, settings",
    "ac_web_14 startup fails with layout waiting",
    "ac_web_14 startup fails with panel waiting",
    "ac_web_14 startup fails with selection waiting",
    "ac_web_14 startup fails with panel, layout, settings waiting",
    "ac_web_14 startup fails with panel waiting, since replaced",
    "ac_web_14 startup fails with selection waiting, since replaced",
    "ac_web_14 startup fails with panel waiting and Settings disabled",
    "ac_web_14 startup fails with layout waiting and Settings disabled",
    "ac_web_14 startup fails with nothing waiting",
    "ac_web_14 a busy notice ended by commit never repeats the page's own failure after panel",
    "ac_web_14 a busy notice ended by cancel never repeats the page's own failure after panel",
    "ac_web_14 a busy notice ended by reset never repeats the page's own failure after panel",
    "ac_web_14 a busy notice ended by commit never repeats the page's own failure after selection",
    "ac_web_14 a busy notice ended by cancel never repeats the page's own failure after selection",
    "ac_web_14 a busy notice ended by reset never repeats the page's own failure after selection",
    "ac_web_14 a busy notice ended by commit never repeats the page's own failure after layout, panel",
    "ac_web_14 a busy notice ended by cancel never repeats the page's own failure after layout, panel",
    "ac_web_14 a busy notice ended by reset never repeats the page's own failure after layout, panel",
    "ac_web_14 a busy notice ended by commit never repeats the page's own failure after layout, selection",
    "ac_web_14 a busy notice ended by cancel never repeats the page's own failure after layout, selection",
    "ac_web_14 a busy notice ended by reset never repeats the page's own failure after layout, selection",
    "ac_web_14 three failures of selection leave the other records on Velme and fallback waits for a new action",
    "ac_web_14 a built-in change of selection ends its earlier failure notice",
    "ac_web_14 four records' recoveries keep the capped log within its limit",
    "ac_web_13 a swapped, missing or reordered Panel record never starts the Worker",
    "ac_web_13 mixed FIFO over three records with immutable panel snapshots and one checkpoint",
    "ac_web_13 a requirement outranks only earlier selections, fallback false",
    "ac_web_13 a requirement outranks only earlier selections, fallback true",
    "ac_web_13 three failures of settings leave the other records on Velme and fallback waits for a new action",
    "ac_web_13 three failures of layout leave the other records on Velme and fallback waits for a new action",
    "ac_web_13 three failures of panel leave the other records on Velme and fallback waits for a new action",
    "ac_web_13 the lane leaves panel outcomes to the page and a commit clears its notice",
    "ac_web_13 panel admission and replay keep only the tab and its requirement",
    "ac_web_13 a tab action cancels the queued Run move even when its selection fails",
    "ac_web_13 a fault that stops a step of settings and a waiting tab announces both",
    "ac_web_13 a fault that stops a step of layout and a waiting tab announces both",
    "ac_web_13 a fault that stops the start of settings and a waiting tab announces both",
    "ac_web_13 a built-in change of settings ends its earlier failure notice",
    "ac_web_13 a built-in change of layout ends its earlier failure notice",
    "ac_web_13 a built-in change of panel ends its earlier failure notice",
    "mixed FIFO, immutable layout snapshots and two-record checkpoint",
    "shell isolates three refusals and drains the other record in order true",
    "shell isolates three refusals and drains the other record in order false",
    "settings domain and reset in shadow",
    "shadow schedules and negative controls",
    "oversized checkpoint cannot interrupt Worker fault settlement",
    "duplicate terminal outcomes after out-of-order cancellation",
    "recordShell rejects projection without live dispatch",
    "unchanged fallback publishes once per dispatch",
    "logging failure cannot interrupt Worker fault settlement",
    "shadow detects missing commit refusal logging",
    "shadow startup attempts count once through adapter settlement",
    "shadow replay copies bounded identities and projections and keeps disablement until reload",
    "ac_web_04 lint rejects direct writes and aliased writable",
    "ac_web_04 finding_1 host writers stay private",
    "ac_web_04 finding_4 store references and Svelte bindings",
    "r_web_04 host moves preserve selection and a later tab wins",
    "r_web_04 automatic problems respect Code and Run moves once",
    "r_web_04 an automatic completion records whether the page showed Code through eviction and replay",
    "r_web_04 a later selection cancels only the queued Run panel move across eviction",
    "ac_web_04 closed panel events survive replay and eviction",
    "ac_web_04 exact records refuse malformed events and redact host data",
    "ac_web_04 serial edit discards stale completions before releasing the Check slot",
    "ac_web_04 duplicate discard and reset fence reused identities",
    "ac_web_04 oldest whole events advance checkpoint at both caps",
    "ac_web_04 finding_1 page receives read-only views",
    "ac_web_04_finding_2_redelivery",
    "ac_web_04 settings are pure and isolated from host transitions",
    "ac_web_04 finding_3 activation and reset preserve display and undo",
    "ac_web_04 finding_6 refused completion ends Build safely",
    "ac_web_06 warm-up precedes submissions on every start without consuming a sequence",
    "ac_web_06 warm-up survives synchronization with an empty queue",
    "ac_web_06 warm-up fails startup once on worker",
    "ac_web_06 warm-up fails startup once on malformed",
    "ac_web_06 warm-up fails startup once on wrong fence",
    "ac_web_06 warm-up fails startup once on wrong bytes",
    "ac_web_06 warm-up fails startup once on intents",
    "ac_web_06 warm-up fails startup once on refusal",
    "ac_web_06 warm-up fails startup once on deadline",
    "ac_web_06 warm-up during reset never counts a failure",
    "ac_web_06 warm-up during dispose never counts a failure",
    "ac_web_06 warm-up during cancel never counts a failure",
    "ac_web_06 holds startup, validates fields and commits the FIFO against the preceding bytes",
    "ac_web_06 waiting and active cancellation, reset and disposal retire timers and attempts",
    "ac_web_06 deadline and handshake failures count once even without events",
    "ac_web_06 timeout, fault, restart, successful commit and refused publication",
    "ac_web_06 a third refused host commit flushes all waiting work",
    "ac_web_06 even a matching digest cannot authorize a swapped binding",
    "ac_web_06 retiring startup aborts both pending asset requests",
    "ac_web_06 reset and cancellation clear only the overflow notice",
    "ac_web_06 deferred reset notice cannot strand later actions or submissions",
    "ac_web_06 manifest identity and all hashes precede Worker creation",
    "ac_web_07 fallback changes in one store delivery compose and replay",
    "ac_web_07 deferred boundary preserves later work on synchronize",
    "ac_web_07 deferred boundary preserves later work on two resets",
    "ac_web_07 failure survives waiting work and cancellation until commit",
    "ac_web_08 shadow rejects a dropped fallback font change",
    "ac_web_09 slow first evaluation warms up once before 1048 comparisons",
    "ac_web_07 ordered immutable publication including unchanged and reentrant changes",
    "ac_web_07 synchronous edit fences old completion while shell waits",
    "ac_web_07 waiting and active cancellation preserve one survivor",
    "ac_web_07 refusal and disposal never publish or forward intents",
    "ac_web_07 adapter writes and dispatch bypasses",
    "ac_emb_17 components cannot create ordered stores through aliases",
    "ac_web_07 finding_1 panel changes fence old work and preserve unrelated fields",
    "ac_web_07 finding_2 reentrant cancel reset and disposal during commit",
    "ac_web_07 finding_3 finding_7 throwing listeners cannot interrupt commit or drain",
    "ac_web_07 finding_8 status publication serializes nested submissions",
    "ac_web_07 finding_9 duplicate callback registrations unsubscribe independently",
    "ac_web_07 finding_4 finding_5 dispatch discriminants in script and markup",
    "ac_web_10 ordered intents and atomic refusal under panel and Settings policies",
    "p10g closed kinds and empty Settings policy",
    "p10g product sources and release bundle exclude the test panel",
    "p10g review 1 defer ownership changes during commit",
    "p10g review 1 defer ownership changes during focus",
    "p10g review 2 throwing owner refuses before commit and drains",
    "p10g review 2 throwing prepare refuses before commit and drains",
    "p10g review 2 throwing apply settles the commit and drains",
    "p10g review 2 no fallible ownership callbacks after acceptance",
    "p10g review 3 nested development imports cannot reach the test panel",
    "p10g re-review 1: last ownership lookup replaces an earlier binding",
    "p10g re-review 2: focus revokes body ownership through the registry",
    "p10g re-review 3: detect nested development imports with Windows separators",
];

fn named_tests_passed(tap: &str, required: &[&str]) -> bool {
    let ran = tap.lines().any(|line| {
        line.strip_prefix("# pass ")
            .and_then(|count| count.parse::<usize>().ok())
            .is_some_and(|count| count > 0)
    });
    ran && required.iter().all(|name| {
        tap.lines().any(|line| {
            line.strip_prefix("ok ")
                .and_then(|rest| rest.split_once(" - "))
                .is_some_and(|(number, title)| number.parse::<usize>().is_ok() && title == *name)
        })
    })
}

#[test]
fn ac_web_10_intent_policy() -> Result<(), Box<dyn std::error::Error>> {
    stage_zero_checks()
}

#[test]
fn ac_web_07_settings_adapter() -> Result<(), Box<dyn std::error::Error>> {
    stage_zero_checks()
}

#[test]
fn ac_web_04_reducer_replay() -> Result<(), Box<dyn std::error::Error>> {
    stage_zero_checks()
}

fn stage_zero_checks() -> Result<(), Box<dyn std::error::Error>> {
    node_tests("playground", STAGE_ZERO_TESTS)
}

#[test]
fn ac_emb_17_svelte_adapter() -> Result<(), Box<dyn std::error::Error>> {
    node_tests(
        "packages/svelte",
        &[
            "ac_emb_17 current and equal commits stay ordered under reentry",
            "ac_emb_17 subscriber errors and independent unsubscription during delivery",
            "ac_emb_17 only readable and cancellable typed submissions escape",
            "ac_emb_17 dispose once settles work and fences late commits and requests",
            "ac_emb_17 a throwing disconnect still disposes the port",
            "ac_emb_17 refuse synchronous commits and finish initial delivery before a later commit",
            "ac_emb_17 submission throws become rejected results and leave publication open",
            "ac_emb_17 the request promise and cancel return cannot expose the port",
            "ac_emb_17 cancel reaches only a live request once",
            "ac_emb_17 remove and add listeners during delivery",
            "ac_emb_17 ports and adapters cannot accept fewer kinds",
            "ac_emb_17 typed submit checks event kinds and payloads",
        ],
    )
}

#[test]
fn ac_emb_20_workshop_browser_gate() {
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
fn ac_emb_19_workshop_app() -> Result<(), Box<dyn std::error::Error>> {
    node_tests(
        "apps/workshop",
        &[
            "ac_emb_19 isolated drafts and code point boundaries",
            "ac_emb_19 route progress and applicable answers",
            "ac_emb_19 pending steps ignored and commits ordered",
            "ac_emb_19 start over during startup shares the load",
            "ac_emb_19 start over replaces a call and a restart and fences late replies",
            "ac_emb_19 cancel is request local and disposal settles calls and loads",
            "ac_emb_19 reject long answers before loading or calling",
            "ac_emb_19 reject bad pages and enforce encoded size inclusively",
            "ac_emb_19_reject_overlong_goal_answers",
            "ac_emb_19_nonempty_output",
            "ac_emb_19_locked_artifacts",
            "ac_emb_20_stale_stage_and_dist",
            "ac_emb_19 live failures keep the program and retirement never replays",
            "p15c review 1 settle before notifying subscribers",
            "p15c review 2 reentrant abort and disposal see final state",
            "p15c review 3 capture the admitted event before returning",
        ],
    )?;
    parity::check(&workspace_root()?, true);
    Ok(())
}

fn node_tests(dir: &str, required: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    let result = node_tool("npm")
        .arg("test")
        .current_dir(workspace_root()?.join(dir))
        .output()?;
    let tap = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success() && named_tests_passed(&tap, required),
        "{dir} checks failed or incomplete: {}\n{tap}\n{}",
        result.status,
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

#[test]
fn ac_web_06_review_missing_warmup_tap() {
    let mut tap = String::from("# pass 1\n");
    for name in STAGE_ZERO_TESTS {
        if !name.starts_with("ac_web_06 warm-up") {
            tap.push_str(&format!("ok 1 - {name}\n"));
        }
    }
    assert!(!named_tests_passed(&tap, STAGE_ZERO_TESTS), "missing warm-up cases");
}

#[test]
fn stage_zero_finding_5_missing_or_skipped_tests_fail() {
    let stage_zero_passed = |tap: &str| named_tests_passed(tap, STAGE_ZERO_TESTS);
    let mut tap = String::from("# pass 1\n");
    for name in STAGE_ZERO_TESTS {
        assert!(!stage_zero_passed(&tap));
        tap.push_str(&format!("ok 1 - {name}\n"));
    }
    assert!(stage_zero_passed(&tap));
    assert!(!stage_zero_passed(&tap.replace("# pass 1", "# pass 0")));
    assert!(!stage_zero_passed(&tap.replacen("ok 1", "not ok 1", 1)));
    assert!(!stage_zero_passed(&tap.replacen("writable", "writable # SKIP", 1)));
}

#[test]
fn d_302_site_budget_is_inclusive() {
    release::check_site_budget(release::SITE_BUDGET);
    assert!(std::panic::catch_unwind(|| release::check_site_budget(release::SITE_BUDGET + 1)).is_err());
}

// D-299: the G8 gzip budget is inclusive and a larger total fails before publication.
#[test]
fn ac_sec_22_browser_release_confinement() {
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
fn ac_sec_21_explicit_provider_build() {
    release::check_evidence_publication_guards(&workspace_root().expect("workspace"));
    parity::check(&workspace_root().expect("workspace"), true);
}

#[test]
#[ignore = "live provider evidence collection requires operator approval and API key"]
fn collect_provider_evidence() {
    let tuple = std::env::var("VELME_COLLECT_TUPLE").expect("VELME_COLLECT_TUPLE");
    let out = std::env::var("VELME_EVIDENCE_OUT").expect("VELME_EVIDENCE_OUT");
    parity::collect_live_evidence(&workspace_root().expect("workspace"), &tuple, Path::new(&out));
}

#[test]
fn d_299_gzip_budget_is_enforced() {
    release::check_gzip_budget(release::GZIP_BUDGET);
    assert!(std::panic::catch_unwind(|| release::check_gzip_budget(release::GZIP_BUDGET + 1)).is_err());
}

#[test]
fn p7p2a_c3_c4_collect_evidence_helpers() {
    let root = workspace_root().expect("workspace");
    let script = r#"
import assert from "node:assert/strict";
import { assertNoRoutesInstalled, browserLaunchEnv, derivePreflight } from "./tests/browser/collect-evidence.mjs";

// C4: Chromium launch env drops provider keys and secrets while keeping standard vars.
const clean = browserLaunchEnv({
  PATH: "/usr/bin",
  VELME_PROVIDER_KEY: "sk-1",
  ANTHROPIC_API_KEY: "sk-2",
  OPENAI_API_KEY: "sk-3",
  OTHER_API_KEY: "sk-4",
  VELME_SECRET_TOKEN: "sec-5",
});
assert.equal(clean.PATH, "/usr/bin");
for (const k of ["VELME_PROVIDER_KEY", "ANTHROPIC_API_KEY", "OPENAI_API_KEY", "OTHER_API_KEY", "VELME_SECRET_TOKEN"]) {
  assert.equal(Object.hasOwn(clean, k), false, k);
}

// C3: preflight.ok derived from cross-origin POST and records access-control-allow-origin.
assert.deepEqual(
  derivePreflight({
    resultOk: true,
    pageOrigin: "http://127.0.0.1:41234",
    targetOrigin: "https://api.anthropic.com",
    postCount: 1,
    postStatus: 200,
    postAllowOrigin: "*",
  }),
  { ok: true, status: 200, origin: "https://api.anthropic.com", access_control_allow_origin: "*" },
);
assert.deepEqual(
  derivePreflight({
    resultOk: true,
    pageOrigin: "http://127.0.0.1:41234",
    targetOrigin: "https://api.openai.com",
    postCount: 1,
    postStatus: 200,
    postAllowOrigin: "http://127.0.0.1:41234",
  }),
  { ok: true, status: 200, origin: "https://api.openai.com", access_control_allow_origin: "http://127.0.0.1:41234" },
);
for (const bad of [
  { resultOk: false, pageOrigin: "http://127.0.0.1:1", targetOrigin: "https://api.openai.com", postCount: 1, postStatus: 200, postAllowOrigin: "*" },
  { resultOk: true, pageOrigin: "http://127.0.0.1:1", targetOrigin: "https://api.openai.com", postCount: 0, postStatus: 200, postAllowOrigin: "*" },
  { resultOk: true, pageOrigin: "http://127.0.0.1:1", targetOrigin: "https://api.openai.com", postCount: 1, postStatus: 403, postAllowOrigin: "*" },
  { resultOk: true, pageOrigin: "http://127.0.0.1:1", targetOrigin: "https://api.openai.com", postCount: 1, postStatus: 200, postAllowOrigin: "" },
  { resultOk: true, pageOrigin: "http://127.0.0.1:1", targetOrigin: "https://api.openai.com", postCount: 1, postStatus: 200, postAllowOrigin: "https://other.invalid" },
  { resultOk: true, pageOrigin: "https://api.openai.com", targetOrigin: "https://api.openai.com", postCount: 1, postStatus: 200, postAllowOrigin: "*" },
]) {
  assert.throws(() => derivePreflight(bad));
}

// C3: route assertion passes with empty route tables and fails if either page or context has a route.
assertNoRoutesInstalled({ _routes: [], context: () => ({ _routes: [] }) });
assert.throws(() => assertNoRoutesInstalled({ _routes: [{}], context: () => ({ _routes: [] }) }));
assert.throws(() => assertNoRoutesInstalled({ _routes: [], context: () => ({ _routes: [{}] }) }));
"#;
    output(
        Command::new("node")
            .current_dir(&root)
            .args(["--input-type=module", "-e", script]),
    );
}

#[test]
fn evidence_and_headers_live_gate_offline_controls() {
    output(
        Command::new("node")
            .current_dir(workspace_root().expect("workspace"))
            .args(["tests/browser/live.test.mjs"]),
    );
}
