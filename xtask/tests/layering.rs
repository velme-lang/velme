//! Layering check tests (AC-REL-01, AC-REL-02, AC-CMP-01, AC-CMP-09).

mod common;

use xtask::layering::{self, ALLOWED, XTASK};
use xtask::workspace_root;

/// Writes a two-crate workspace where `velme-syntax` depends on `dependency` and returns its violations.
fn violations_for_syntax_depending_on(test: &str, dependency: &str, dev: bool) -> anyhow::Result<Vec<String>> {
    let dir = common::fresh_dir(test)?;
    common::write(
        &dir,
        "Cargo.toml",
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\"]\n",
    )?;
    let section = if dev { "dev-dependencies" } else { "dependencies" };
    common::write(
        &dir,
        "crates/velme-syntax/Cargo.toml",
        &format!(
            "[package]\nname = \"velme-syntax\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[{section}]\n{dependency} = {{ path = \"../{dependency}\" }}\n"
        ),
    )?;
    common::write(&dir, "crates/velme-syntax/src/lib.rs", "")?;
    common::write(
        &dir,
        &format!("crates/{dependency}/Cargo.toml"),
        &format!("[package]\nname = \"{dependency}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
    )?;
    common::write(&dir, &format!("crates/{dependency}/src/lib.rs"), "")?;
    layering::check_manifest(&dir.join("Cargo.toml"))
}

// Also covers AC-CMP-01.
#[test]
fn ac_rel_02_layering_fails_on_syntax_to_runtime() {
    let violations = violations_for_syntax_depending_on("layering_syntax_runtime", "velme-runtime", false)
        .expect("fixture workspace");
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert!(
        violations[0].contains("`velme-syntax` -> `velme-runtime`"),
        "{violations:?}"
    );
}

#[test]
fn ac_rel_02_layering_accepts_syntax_to_diagnostics() {
    let violations = violations_for_syntax_depending_on("layering_syntax_diagnostics", "velme-diagnostics", false)
        .expect("fixture workspace");
    assert!(violations.is_empty(), "{violations:?}");
}

#[test]
fn ac_rel_02_layering_allows_test_support_only_as_dev_dependency() {
    let dev = violations_for_syntax_depending_on("layering_test_support_dev", "velme-test-support", true)
        .expect("fixture workspace");
    assert!(dev.is_empty(), "{dev:?}");
    let normal = violations_for_syntax_depending_on("layering_test_support_normal", "velme-test-support", false)
        .expect("fixture workspace");
    assert_eq!(normal.len(), 1, "{normal:?}");
}

#[test]
fn ac_rel_02_layering_rejects_http_client_outside_synth_and_runtime() {
    let json = r#"{"packages":[
        {"name":"velme-sema","dependencies":[{"name":"reqwest","kind":null}]},
        {"name":"xtask","dependencies":[{"name":"ureq","kind":null}]},
        {"name":"velme-synth","dependencies":[{"name":"reqwest","kind":null}]},
        {"name":"velme-runtime","dependencies":[{"name":"ureq","kind":null}]}]}"#;
    let violations = layering::check(&layering::packages_from_metadata(json).expect("valid metadata"));
    assert_eq!(violations.len(), 2, "{violations:?}");
    assert!(
        violations[0].contains("`velme-sema` depends on HTTP client `reqwest`"),
        "{violations:?}"
    );
}

#[test]
fn ac_rel_01_workspace_has_exactly_the_d15_crates_and_xtask() {
    let root = workspace_root().expect("workspace root");
    let mut expected: Vec<&str> = ALLOWED.iter().map(|(name, _)| *name).collect();
    expected.push(XTASK);
    expected.sort_unstable();
    let json = layering::metadata_json(&root.join("Cargo.toml")).expect("cargo metadata succeeds");
    let mut actual: Vec<String> = layering::packages_from_metadata(&json)
        .expect("valid metadata")
        .into_iter()
        .map(|p| p.name)
        .collect();
    actual.sort_unstable();
    assert_eq!(actual, expected);
    let toolchain = std::fs::read_to_string(root.join("rust-toolchain.toml")).expect("rust-toolchain.toml exists");
    assert!(
        toolchain.contains("channel = \"1."),
        "toolchain must be pinned: {toolchain}"
    );
}

#[test]
fn ac_cmp_01_the_real_workspace_passes_the_layering_check() {
    let root = workspace_root().expect("workspace root");
    let violations = layering::check_workspace(&root).expect("workspace check");
    assert!(violations.is_empty(), "{violations:?}");
}

/// AC-CMP-09 (D4 runtime, D5 probe): membership is evaluated in `velme-check` and its walk invoked only by
/// `velme-runtime-core`; no body backend has an edge to `velme-check` and `velme-check` none to `velme-synth` (the real
/// `cargo metadata`); no other crate's source calls the walk; and the draws and the probe live in `velme-synth`, which
/// `velme check` calls during analysis, before any provider exists (`compiler/22` R-SYNTH-65, D-164).
#[test]
fn ac_cmp_09_membership_stays_in_velme_check_and_no_backend_reaches_it() {
    let root = workspace_root().expect("workspace root");
    let json = layering::metadata_json(&root.join("Cargo.toml")).expect("cargo metadata succeeds");
    let packages = layering::packages_from_metadata(&json).expect("valid metadata");
    let deps = |name: &str| {
        &packages
            .iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("{name} is in the workspace"))
            .deps
    };
    assert!(
        deps("velme-runtime-core")
            .iter()
            .any(|d| d.name == "velme-check" && !d.dev),
        "velme-runtime-core must depend on velme-check"
    );
    for backend in ["velme-interp", "velme-wasm"] {
        assert!(
            deps(backend).iter().all(|d| d.name != "velme-check"),
            "{backend} has an edge to velme-check"
        );
    }
    assert!(
        deps("velme-check").iter().all(|d| d.name != "velme-synth"),
        "velme-check has an edge to velme-synth"
    );
    let source = |path: &str| std::fs::read_to_string(root.join(path)).expect("a source file");
    let probe = source("crates/velme-synth/src/probe.rs");
    assert!(
        probe.contains("pub fn probe(")
            && probe.contains("pub fn domain_passes(")
            && probe.contains("generator.admitted("),
        "the probe lives in velme-synth and evaluates predicates through velme-check"
    );
    assert!(
        source("crates/velme-synth/src/generate.rs").contains("membership.member_within"),
        "generated values are held to their domains by velme-check's predicate"
    );
    // The CLI probes while it analyzes, which constructs no provider; the providers come later, in `synth.rs`.
    let analyze = source("crates/velme-cli/src/main.rs");
    let analyze = analyze
        .split("fn analyze_with_config(")
        .nth(1)
        .and_then(|rest| rest.split("\nfn ").next())
        .expect("velme-cli has `analyze_with_config`");
    assert!(
        analyze.contains("velme_synth::domain_passes("),
        "`velme check` runs the domain passes (literals, then the probe) during analysis"
    );
    assert!(!analyze.contains("provider"), "analysis constructs no provider");
}

/// A complete workspace so each negative case trips only its intended guard.
fn membership_workspace() -> anyhow::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    common::write(
        root,
        "Cargo.toml",
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\"]\n",
    )?;
    for name in ALLOWED.iter().map(|(name, _)| *name).chain([XTASK]) {
        common::write(
            root,
            &format!("crates/{name}/Cargo.toml"),
            &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\npublish = false\n"),
        )?;
        let source = match name {
            "velme-check" => "fn check() { m.member(id, v); }",
            "velme-synth" => "fn probe() { Membership::new(p, s).member_within(id, v, limit); }",
            "velme-runtime-core" => "fn run() { Membership::new(p, s).inputs(goal, inputs, fuel); }",
            _ => "",
        };
        common::write(root, &format!("crates/{name}/src/lib.rs"), source)?;
    }
    assert_eq!(layering::check_workspace(root)?, Vec::<String>::new());
    Ok(dir)
}

#[test]
fn ac_rel_01_p7b_g8_10_missing_inventory_member() -> anyhow::Result<()> {
    let dir = membership_workspace()?;
    common::write(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\"]\nexclude = [\"crates/velme-web\"]\n",
    )?;
    assert_eq!(
        layering::check_workspace(dir.path())?,
        ["missing workspace member `velme-web` (D-15)"]
    );
    Ok(())
}

#[test]
fn ac_rel_01_p7b_g8_10_publishable_web() -> anyhow::Result<()> {
    let dir = membership_workspace()?;
    common::write(
        dir.path(),
        "crates/velme-web/Cargo.toml",
        "[package]\nname = \"velme-web\"\nversion = \"0.1.0\"\n",
    )?;
    assert_eq!(
        layering::check_workspace(dir.path())?,
        ["`velme-web` must set publish = false (D-15)"]
    );
    Ok(())
}

#[test]
fn p7b_g8_r5_split_module_alias() -> anyhow::Result<()> {
    let dir = membership_workspace()?;
    let root = dir.path();
    common::write(
        root,
        "crates/velme-web/src/lib.rs",
        "use velme_check::Membership as Walk; mod child;",
    )?;
    common::write(
        root,
        "crates/velme-web/src/child.rs",
        "fn f(m: &super::Walk) {\n    m.inputs(g, &values, b);\n    m.output(g, v, b);\n    super::Walk::output(m, g, v, b);\n}",
    )?;
    assert_eq!(
        layering::check_workspace(root)?,
        [2, 3, 4].map(|line| format!("crates/velme-web/src/child.rs:{line}: forbidden membership Walk (AC-CMP-09)"))
    );
    Ok(())
}

#[test]
fn ac_cmp_09_p7b_g8_10_only_core_invokes_membership() -> anyhow::Result<()> {
    let dir = membership_workspace()?;
    for (name, call) in [
        ("velme-runtime", "fn f(m: &Membership) { m.inputs(g, v, b); }"),
        ("velme-check", "fn f() { Membership::output(m, g, v, b); }"),
        ("velme-web", "fn f(m: &Membership) { m.output(g, v, b); }"),
        ("velme-synth", "fn f() { Membership::inputs(m, g, v, b); }"),
    ] {
        common::write(dir.path(), &format!("crates/{name}/src/walk.rs"), call)?;
    }
    common::write(
        dir.path(),
        "crates/velme-runtime/src/new.rs",
        "fn f() { Membership::new(p, s); }",
    )?;
    let violations = layering::check_workspace(dir.path())?;
    assert_eq!(violations.len(), 5, "{violations:?}");
    for name in ["velme-runtime", "velme-check", "velme-web", "velme-synth"] {
        assert!(violations.contains(&format!(
            "crates/{name}/src/walk.rs:1: forbidden membership Walk (AC-CMP-09)"
        )));
    }
    assert!(violations.contains(&"crates/velme-runtime/src/new.rs:1: forbidden membership New (AC-CMP-09)".to_owned()));
    Ok(())
}
