//! Verify gate tests (AC-QA-01).

use xtask::verify::{self, Step};
use xtask::workspace_root;

#[test]
fn ac_qa_01_verify_runs_every_gate_step() {
    let names: Vec<&str> = verify::steps(false).expect("steps").iter().map(|s| s.name).collect();
    assert_eq!(
        names,
        [
            "fmt",
            "clippy",
            "clippy-cli",
            "check-runtime-core",
            "test",
            "doc",
            "deny",
            "layering",
            "features",
            "ac-audit",
            "pages-test",
            "website-test",
            "website-build",
            "website-smoke"
        ]
    );
}

#[test]
fn full_verify_reaches_pages_deployment_controls() {
    // P8e review 7. The two JS controls are reached through existing gate steps.
    let steps = verify::steps(false).expect("full steps");
    let pages = steps.iter().find(|s| s.name == "pages-test").expect("Pages mock");
    assert_eq!(pages.program, "bash");
    assert_eq!(pages.args, [".github/release/pages-test.sh"]);
    assert!(include_str!("browser_gates.rs").contains(".args([\"tests/browser/live.test.mjs\"])"));
    assert!(include_str!("../../website/package.json").contains("node --test scripts/*.test.mjs"));
    assert!(
        workspace_root()
            .unwrap()
            .join("website/scripts/deploy.test.mjs")
            .is_file()
    );
}

#[test]
fn portable_graph_is_reached_from_verify() {
    let steps = verify::steps(false).expect("steps");
    let check = steps
        .iter()
        .find(|s| s.name == "check-runtime-core")
        .expect("a standalone runtime core check");
    assert_eq!(
        check.args,
        ["test", "--locked", "-p", "xtask", "--test", "browser_gates"]
    );
}

/// From M8's exit the audit fails on a criterion with no test (D-139).
#[test]
fn ac_qa_03_verify_runs_the_audit_strict() {
    let steps = verify::steps(false).expect("steps");
    let audit = steps.iter().find(|s| s.name == "ac-audit").expect("an ac-audit step");
    assert_eq!(audit.args, ["ac-audit", "--strict"]);
}

#[test]
fn ac_qa_01_quick_verify_skips_the_slow_steps() {
    let names: Vec<&str> = verify::steps(true).expect("steps").iter().map(|s| s.name).collect();
    assert_eq!(names, ["fmt", "clippy", "clippy-cli", "check-runtime-core", "test"]);
}

#[test]
fn ac_qa_01_verify_reports_a_failing_step_and_still_runs_the_rest() {
    let cargo = xtask::cargo_program();
    let step = |name, arg: &str| Step {
        name,
        program: cargo.clone(),
        args: vec![arg.to_owned()],
        envs: Vec::new(),
        one_test: false,
    };
    let steps = [step("bad", "--no-such-flag"), step("good", "--version")];
    let failed = verify::run_steps(&workspace_root().expect("root"), &steps);
    assert_eq!(failed, ["bad"]);
}

// P8e round 2 finding 10. Rewriting the record must not authorize changed public files.
#[test]
fn later_steps_cannot_replace_the_browser_publication_record() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("target/browser-release");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("manifest.json"), "{}").unwrap();
    std::fs::write(dir.join("size.json"), r#"{"gzip_bytes":{"velme_web_bg.wasm":3,"velme_web.js":2,"worker.mjs":1,"state-worker.mjs":5,"state-table.json":6,"shell-worker.mjs":7,"shell-table.json":8,"typescript_adapter":4},"total":36}"#).unwrap();
    let step = |name, args: &[&str]| Step {
        name,
        program: "node".into(),
        args: args.iter().map(|s| (*s).into()).collect(),
        envs: Vec::new(),
        one_test: false,
    };
    let gate = || step("gate", &["-e", "", "browser_gates"]);
    assert!(verify::run_steps(root.path(), &[gate()]).is_empty());
    let mutate = step(
        "later",
        &[
            "-e",
            "require('fs').writeFileSync('target/browser-release/manifest.json', 'changed')",
        ],
    );
    assert_eq!(
        verify::run_steps(root.path(), &[gate(), mutate]),
        ["browser-publication"]
    );
}

/// The gate runs its steps with no key and no provider setting in the environment, and no live tests (AC-QA-02, D-13); the
/// tests themselves reach only servers on this machine.
#[test]
fn ac_qa_02_the_gate_removes_keys_and_provider_settings_from_every_step() {
    let mut command = std::process::Command::new("true");
    let home = std::env::temp_dir().join("velme-gate-test-home");
    verify::scrub_provider_env(&mut command, &home);
    let removed: Vec<String> = command
        .get_envs()
        .filter(|(_, value)| value.is_none())
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    for name in [
        "VELME_MODEL",
        "VELME_EXTERNAL_URL",
        "VELME_EXTERNAL_TOKEN",
        "VELME_SYNTH_RECORD",
        "VELME_SYNTH_SCRIPT",
        "VELME_LIVE_LLM",
    ] {
        assert!(removed.iter().any(|r| r == name), "{name} is left in the environment");
    }
    // The user-level config is an empty directory, not the developer's.
    let set: Vec<(String, Option<String>)> = command
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|v| v.to_string_lossy().into_owned()),
            )
        })
        .collect();
    for var in ["HOME", "XDG_CONFIG_HOME", "APPDATA"] {
        assert!(
            set.iter().any(|(k, v)| k == var && v.as_deref() == home.to_str()),
            "{var}"
        );
    }
    // Whichever `*_API_KEY` variable the user has set goes too.
    let has_key =
        std::env::vars_os().any(|(name, _)| name.to_string_lossy().to_ascii_uppercase().ends_with("_API_KEY"));
    let removed_keys = removed.iter().any(|r| r.to_ascii_uppercase().ends_with("_API_KEY"));
    assert_eq!(has_key, removed_keys);
}

/// The release-feature check finds the test endpoint in a `cargo tree` listing and nothing else, and passes on the
/// workspace as it is: `velme-cli`'s normal dependencies never enable it.
#[test]
fn ac_qa_01_the_features_check_flags_only_the_test_endpoint() {
    let tree = "velme-cli v0.1.0\n└── velme-synth feature \"provider-ollama\"\nvelme-synth feature \"test-endpoint\"\n";
    assert_eq!(
        xtask::features::offending_lines(tree),
        ["velme-synth feature \"test-endpoint\""]
    );
    assert!(xtask::features::offending_lines("velme-synth feature \"provider-ollama\"\n").is_empty());
    assert_eq!(
        xtask::features::check(&workspace_root().expect("root")).expect("cargo tree"),
        Vec::<String>::new()
    );
}

/// P4 gate F4: `test-hooks`, which exposes `velme-runtime`'s and `velme-wasm`'s unmetered entry points, is flagged like
/// the test endpoint, for either crate; other features are not.
#[test]
fn p4_gate_f4_the_features_check_also_flags_test_hooks() {
    let tree = "velme-cli v0.3.0\n├── velme-runtime feature \"fetch\"\n│   └── velme-runtime feature \"test-hooks\"\n\
                └── velme-wasm feature \"test-hooks\"\nvelme-wasm feature \"default\"\n";
    assert_eq!(
        xtask::features::offending_lines(tree),
        [
            "│   └── velme-runtime feature \"test-hooks\"",
            "└── velme-wasm feature \"test-hooks\""
        ]
    );
}

/// Each step gets a fresh empty home, which is gone afterwards: the second step finds nothing the first left in it
/// (AC-QA-02).
#[cfg(unix)]
#[test]
fn ac_qa_02_each_step_gets_a_fresh_empty_home_removed_afterwards() {
    let record = std::env::temp_dir().join(format!("velme-gate-home-record-{}", std::process::id()));
    let _ = std::fs::remove_file(&record);
    let script = format!(
        "test -z \"$(ls -A \"$HOME\")\" && touch \"$HOME/left-behind\" && echo \"$HOME\" >> {}",
        record.display()
    );
    let step = |name| Step {
        name,
        program: "sh".to_owned(),
        args: vec!["-c".to_owned(), script.clone()],
        envs: Vec::new(),
        one_test: false,
    };
    let failed = verify::run_steps(&workspace_root().expect("root"), &[step("one"), step("two")]);
    assert!(failed.is_empty(), "{failed:?}");
    let homes = std::fs::read_to_string(&record).expect("recorded");
    let homes: Vec<&str> = homes.lines().collect();
    assert_eq!(homes.len(), 2);
    assert_ne!(homes[0], homes[1]);
    assert!(homes.iter().all(|h| !std::path::Path::new(h).exists()), "{homes:?}");
    let _ = std::fs::remove_file(&record);
}

#[test]
fn ac_rel_09_full_verify_configures_website_tests_and_static_build() {
    let root = workspace_root().expect("root");
    let steps = verify::steps(false).expect("steps");
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    for (name, args) in [
        ("website-test", &["test"][..]),
        ("website-build", &["run", "build"][..]),
        ("website-smoke", &["run", "smoke"][..]),
    ] {
        let command = steps
            .iter()
            .find(|s| s.name == name)
            .expect("website step")
            .command(&root);
        assert_eq!(command.get_program(), npm);
        assert_eq!(command.get_args().collect::<Vec<_>>(), args);
        assert_eq!(command.get_current_dir(), Some(root.join("website").as_path()));
    }
    // Inspect the scripts only. Quick verification runs this Rust test without Node.
    let package: serde_json::Value = serde_json::from_str(include_str!("../../website/package.json")).unwrap();
    assert_eq!(package["scripts"]["test"], "node --test scripts/*.test.mjs");
    assert_eq!(
        package["scripts"]["build"],
        "svelte-kit sync && svelte-check && vite build && pagefind --site build && node scripts/check-links.mjs && node scripts/headers.mjs"
    );
}

#[test]
fn release_installs_website_dependencies_before_full_verification() {
    let workflow = include_str!("../../.github/workflows/release.yml");
    let (before, _) = workflow
        .split_once("- run: cargo xtask verify")
        .expect("release verification");
    assert!(before.contains("- run: npm ci\n        working-directory: website"));
}

#[test]
fn missing_website_dependencies_do_not_skip_independent_steps() {
    let root = tempfile::tempdir().unwrap();
    let site = verify::steps(false)
        .unwrap()
        .into_iter()
        .find(|s| s.name == "website-test")
        .unwrap();
    let later = Step {
        name: "later",
        program: xtask::cargo_program(),
        args: vec!["--no-such-flag".into()],
        envs: Vec::new(),
        one_test: false,
    };
    assert_eq!(
        verify::run_steps(root.path(), &[site, later]),
        ["website-test", "later"]
    );
}

#[test]
fn website_smoke_checks_built_pages_in_ci_and_requires_its_own_playwright() {
    let ci = include_str!("../../.github/workflows/ci.yml")
        .split_once("  verify:")
        .unwrap()
        .1;
    let before = ci.split_once("- run: cargo xtask verify\n").unwrap().0;
    assert!(before.contains("working-directory: tests/browser"));
    assert!(before.contains("install chromium-headless-shell"));
    assert!(include_str!("../../.github/workflows/release.yml").contains("cargo xtask verify --skip-website-smoke"));
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("website/node_modules")).unwrap();
    let mut smoke = verify::steps(false)
        .unwrap()
        .into_iter()
        .find(|s| s.name == "website-smoke")
        .unwrap();
    // A harmless command that succeeds if the missing dependency guard is removed.
    smoke.program = xtask::cargo_program();
    smoke.args = vec!["--version".into()];
    let later = Step {
        name: "later",
        program: xtask::cargo_program(),
        args: vec!["--version".into()],
        envs: Vec::new(),
        one_test: false,
    };
    assert_eq!(verify::run_steps(root.path(), &[smoke, later]), ["website-smoke"]);
}

#[test]
fn workshop_dependencies_precede_both_browser_gate_steps() {
    let root = tempfile::tempdir().unwrap();
    let mut steps = verify::steps(true).unwrap();
    steps.retain(|step| matches!(step.name, "check-runtime-core" | "test"));
    let playground = root.path().join("playground/node_modules/typescript/bin");
    std::fs::create_dir_all(&playground).unwrap();
    std::fs::write(playground.join("tsc"), "").unwrap();
    for step in &mut steps {
        step.program = "node".into();
        step.args = vec!["--version".into()];
    }
    assert_eq!(verify::run_steps(root.path(), &steps), ["check-runtime-core", "test"]);
    let vite = root.path().join("apps/workshop/node_modules/vite/bin");
    std::fs::create_dir_all(&vite).unwrap();
    std::fs::write(vite.join("vite.js"), "").unwrap();
    assert!(verify::run_steps(root.path(), &steps).is_empty());
}
