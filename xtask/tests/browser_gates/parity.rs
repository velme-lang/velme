//! RFC 0008 §5. Only the build runs outside the bounded parity process.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

use super::{BROWSER, TEST_PROVIDER, cargo, output, projection::project};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};
use wasmparser::{Operator, Parser, Payload, ValType};

const STACK_BYTES: i32 = 2 * 1024 * 1024;
const MAX_MEMORY_BYTES: u64 = 128 * 1024 * 1024;

pub(super) fn check_release_memory(bytes: &[u8]) {
    let mut maximum = None;
    let mut stack = None;
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.expect("release WASM") {
            Payload::MemorySection(memories) => {
                assert_eq!(memories.count(), 1, "one release memory");
                let memory = memories.into_iter().next().expect("memory").expect("memory type");
                assert!(!memory.memory64 && memory.page_size_log2.is_none(), "wasm32 memory");
                maximum = memory.maximum;
            }
            Payload::GlobalSection(globals) => {
                // The stack-first wasm32 linker initializes __stack_pointer to the stack size.
                assert_eq!(globals.count(), 1, "expected only the linker stack pointer");
                let global = globals.into_iter().next().expect("stack pointer").expect("global");
                assert!(
                    global.ty.mutable && global.ty.content_type == ValType::I32,
                    "mutable i32 stack pointer"
                );
                let mut init = global.init_expr.get_operators_reader();
                if let Operator::I32Const { value } = init.read().expect("stack initializer") {
                    stack = Some(value);
                }
                assert!(matches!(init.read(), Ok(Operator::End)));
            }
            _ => {}
        }
    }
    assert_eq!(
        maximum,
        Some(MAX_MEMORY_BYTES / 65536),
        "release memory maximum (pages)"
    );
    assert_eq!(stack, Some(STACK_BYTES), "release stack size (bytes)");
}

pub(super) fn artifact(command: &mut Command, name: &str) -> Value {
    output(command.arg("--message-format=json"))
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == name)
        .expect("built artifact")
}

fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".cargo"))
        })
}

fn wasm_rustflags(root: &Path, home: Option<&Path>) -> String {
    let mut args = vec![
        "-C".to_owned(),
        format!("link-arg=-zstack-size={STACK_BYTES}"),
        "-C".to_owned(),
        format!("link-arg=--max-memory={MAX_MEMORY_BYTES}"),
    ];
    let mut push_remap = |path: &Path, target: &str| {
        let raw = path.display().to_string();
        args.push(format!("--remap-path-prefix={raw}={target}"));
        if let Ok(canon) = fs::canonicalize(path) {
            let canon_str = canon.display().to_string();
            if canon_str != raw {
                args.push(format!("--remap-path-prefix={canon_str}={target}"));
            }
        }
    };
    push_remap(root, "velme");
    if let Some(cargo) = home {
        push_remap(cargo, "cargo");
    }
    let encoded = serde_json::to_string(&args).expect("rustflags JSON");
    format!("target.{BROWSER}.rustflags={encoded}")
}

fn build(root: &Path, dir: &Path, release: bool) -> PathBuf {
    // Cargo releases its build lock before bindgen opens the cdylib.
    let target = if release {
        "target/browser-production"
    } else {
        "target/browser-parity"
    };
    let mut command = cargo(root);
    if !release {
        command.args(["build", "--features", "parity"]);
    } else {
        command.arg("build");
    }
    let home = cargo_home();
    let flags = wasm_rustflags(root, home.as_deref());
    let wasm = artifact(
        command
            .args(["--locked", "--release", "--target", BROWSER, "-p", "velme-web"])
            .args(["--config", &flags])
            .args([
                "--config",
                r#"profile.release.opt-level="s""#,
                "--config",
                r#"profile.release.strip="symbols""#,
                "--config",
                "profile.release.codegen-units=1",
                "--target-dir",
            ])
            .arg(root.join(target)),
        "velme_web",
    );
    let binary = wasm["filenames"]
        .as_array()
        .expect("outputs")
        .iter()
        .filter_map(Value::as_str)
        .find(|name| name.ends_with(".wasm"))
        .expect("Worker WASM");
    let local = root
        .join("target/browser-tools/bin")
        .join(format!("wasm-bindgen{}", std::env::consts::EXE_SUFFIX));
    let tool = if local.is_file() {
        local
    } else {
        PathBuf::from("wasm-bindgen")
    };
    assert_eq!(
        output(Command::new(&tool).arg("--version")).trim(),
        "wasm-bindgen 0.2.114"
    );
    output(
        Command::new(tool)
            .args([
                "--target",
                "web",
                "--remove-name-section",
                "--remove-producers-section",
                "--out-dir",
            ])
            .arg(dir)
            .arg(binary),
    );

    native_driver(root)
}

pub(super) fn native_driver(root: &Path) -> PathBuf {
    let native = artifact(
        cargo(root).args([
            "test",
            "--locked",
            "--no-run",
            "-p",
            "velme-cli",
            "--features",
            TEST_PROVIDER,
            "--test",
            "locked",
        ]),
        "locked",
    );
    PathBuf::from(native["executable"].as_str().expect("native test executable"))
}

fn gallery(name: &str, bytes: &str) {
    if matches!(name, "gallery" | "gallery-trace") {
        let value: Value = serde_json::from_str(bytes).expect("gallery JSON");
        let result = &value["results"][0];
        assert_eq!(result["goal"], "Main");
        assert_eq!(result["result"], 9);
        let calls = &result["calls"];
        assert_eq!(calls.as_array().expect("calls").len(), 2);
        for (i, (goal, input)) in [("Double", 4), ("AddOne", 8)].into_iter().enumerate() {
            assert_eq!(calls[i]["goal"], goal);
            if name == "gallery-trace" {
                let call = &result["trace"]["goal"]["calls"][i];
                assert_eq!(call["goal"], goal);
                assert_eq!(call["args"][0]["value"], input);
            }
        }
    }
}

const RUNTIME_CASES: &[&str] = &[
    "cap",
    "cap-reverse",
    "rollback",
    "forward-import",
    "reverse-import",
    "preview",
    "list-file",
    "list-missing",
    "list-below-file",
    "list-name-limit",
    "read-limit",
    "read-directory",
    "read-root",
];

fn compare(dir: &Path, release: bool) {
    let cases: Vec<Value> =
        serde_json::from_slice(&fs::read(dir.join("cases.json")).expect("native cases")).expect("dossier");
    let mut actual = BTreeMap::new();
    for case in &cases {
        let name = case["name"].as_str().expect("case name");
        let raw = fs::read_to_string(dir.join(format!("{name}.actual"))).expect("Worker response");
        let adapter = case["adapter"].as_str().expect("serial adapter report");
        gallery(name, &raw);
        gallery(name, adapter);
        // The injected clocks are identical. Compare even the raw timing fields
        // and cap keys for the same schedule, before projecting across schedules.
        assert_eq!(raw, adapter, "{name}");
        // p7b_g8_9_native_scheduler: both native schedules must match the actual Worker.
        if RUNTIME_CASES.contains(&name) {
            let reports = case["runtime"].as_array().expect("native runtime reports");
            assert_eq!(reports.len(), 2, "{name}: production jobs and --jobs 1");
            for report in reports {
                assert_eq!(
                    project(report.as_str().expect("native report")),
                    project(&raw),
                    "{name}"
                );
            }
        }
        if name == "timeout" {
            let projected = project(&raw);
            assert!(projected.contains("\"VL0603\""));
            assert_eq!(projected, project(adapter));
        }
        let cli = case["cli"].as_array().expect("CLI reports");
        if matches!(
            name,
            "gallery"
                | "gallery-trace"
                | "loop"
                | "fail"
                | "fail-reverse"
                | "decimal"
                | "membership"
                | "membership-invalid"
                | "replay"
        ) {
            assert_eq!(cli.len(), 2, "{name}: production jobs and --jobs 1");
        }
        for text in cli {
            let bytes = text.as_str().expect("CLI output");
            gallery(name, bytes);
            if name == "gallery" {
                assert_eq!(bytes, raw);
            } else {
                assert_eq!(project(bytes), project(&raw), "{name}");
            }
        }
        assert!(actual.insert(name, raw).is_none());
    }
    assert!(actual.contains_key("gallery") && actual.contains_key("gallery-trace"));
    if release {
        assert_eq!(actual.len(), 2);
        return;
    }
    for name in [
        "loop",
        "decimal",
        "eve",
        "midnight",
        "hit",
        "miss",
        "timeout",
        "seed",
        "wide",
        "rollback",
        "preview",
        "replay",
        "base",
        "tiny-live",
        "tiny-decode",
        "tiny-merge",
    ] {
        assert!(actual.contains_key(name), "missing case {name}");
    }
    // Findings 1, 2, 5–9: keep each regression in the browser run.
    let required = [
        "snapshot",
        "read-back",
        "fixture-headers",
        "membership",
        "membership-cap",
        "membership-at",
        "membership-invalid",
        "ordered-effects",
        "depth-127",
        "depth-128",
        "depth-129",
        "reverse-import",
        "gate-condition-small",
        "gate-condition-repeated",
        "gate-condition-fitting",
    ];
    let missing = required
        .into_iter()
        .filter(|name| !actual.contains_key(name))
        .collect::<Vec<_>>();
    assert!(missing.is_empty(), "missing regressions {missing:?}");
    let size = actual["base"].len();
    for (prefix, limits) in [
        ("merge", &[0, 1, 2][..]),
        ("files", &[998, 999, 1000]),
        ("stack", &[0, 1, 2, 3]),
        ("trace", &[0, 3, 4, 5]),
        ("retained", &[0, 1, 2, 3]),
        ("decode", &[127, 128, 129]),
        ("report", &[0, size - 1, size, size + 1]),
    ] {
        for limit in limits {
            let name = format!("{prefix}-{limit}");
            assert!(actual.contains_key(name.as_str()), "missing case {name}");
        }
    }
    for &name in RUNTIME_CASES {
        assert!(actual.contains_key(name), "missing native reference case {name}");
    }
    let cap = |name: &str| {
        let value: Value = serde_json::from_str(&actual[name]).expect("stopped trace");
        value["results"][0]["trace"]["stopped_by"].clone()
    };
    assert_ne!(cap("cap"), cap("cap-reverse"));
    for name in ["cap", "fail"] {
        assert_eq!(
            project(&actual[name]),
            project(&actual[format!("{name}-reverse").as_str()])
        );
    }
}

pub(super) fn check(root: &Path, release: bool) {
    let _binary = super::velme_binary();
    if release {
        // AC-WEB-01, AC-WEB-02, AC-WEB-03, AC-WEB-05, AC-SEC-21, AC-SEC-22 and the Stage 1 state parity share one verified release
        // run per test binary.
        static RELEASE: std::sync::Once = std::sync::Once::new();
        RELEASE.call_once(|| {
            let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("browser scratch");
            super::release::publish(&root.join("target"), |generation| {
                run(root, scratch.path(), Some(generation));
            });
        });
    } else {
        let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("browser scratch");
        run(root, scratch.path(), None);
    }
}

fn run(root: &Path, dir: &Path, generation: Option<&Path>) {
    let native = build(root, dir, generation.is_some());
    let stage = dir.join("stage");
    let (id, reports) = if generation.is_some() {
        let (id, reports) = super::release::stage_release(root, dir, &stage);
        (id, Some(reports))
    } else {
        super::release::copy_worker(root, dir);
        fs::copy(root.join("tests/browser/worker.mjs"), dir.join("parity-worker.mjs")).expect("parity driver");
        (super::release::digest(&dir.join("velme_web_bg.wasm")), None)
    };
    let mut node = Command::new("node");
    node.env("VELME_BROWSER_RELEASE", &id)
        .env_remove("VELME_GALLERY_ONLY")
        .current_dir(root)
        .arg("tests/browser/parity.mjs")
        .arg(dir)
        .arg(&native);
    if let Some(output) = generation {
        node.arg(&stage).arg(output);
    }
    run_harness(&mut node, Duration::from_secs(180)).expect("Node browser harness");
    compare(dir, generation.is_some());
    if let Some((mut reports, output)) = reports.zip(generation) {
        let corpus = super::output(cargo(root).args([
            "test",
            "--locked",
            "-p",
            "velme-web",
            "--lib",
            "pure::tests::ac_emb_03_native_embedding_corpus",
            "--",
            "--exact",
        ]));
        assert!(corpus.contains("1 passed"), "missing native embedding corpus");
        let cli = artifact(
            cargo(root).args(["build", "--locked", "-p", "velme-cli", "--bin", "velme"]),
            "velme",
        );
        run_harness(
            Command::new("node")
                .current_dir(root)
                .arg("tests/browser/embed.mjs")
                .arg(dir)
                .arg(&stage)
                .arg(cli["executable"].as_str().expect("bindings CLI")),
            Duration::from_secs(180),
        )
        .expect("Node and Chromium embedding parity");
        super::release::workshop::check(root, dir, &stage, cli["executable"].as_str().expect("bindings CLI"));
        super::release::check_gallery(&stage, dir);
        super::release::state::revalidate(root, &stage);
        let measured = super::release::state::parity(root, &stage, &stage.join("site"), dir);
        reports.record_stage1(&stage, measured);
        reports.record_latency(&stage, super::release::state::latency(root, &stage.join("site"), dir));
        reports.record_shell(&stage, run_provider_gate(root, dir, &stage.join("site")));
        reports.finish(&stage, output);
        super::release::p7b_g8_3_production_worker(root, output);
        run_harness(
            Command::new("node")
                .current_dir(root)
                .arg("tests/browser/confinement.mjs")
                .arg(output.join("site"))
                .arg(dir)
                .arg(native),
            Duration::from_secs(250),
        )
        .expect("production confinement");
        run_harness(
            Command::new("node")
                .current_dir(root)
                .arg("tests/browser/shell.mjs")
                .arg(output.join("site")),
            Duration::from_secs(125),
        )
        .expect("locked gallery shell");
        run_harness(
            Command::new("node")
                .current_dir(root)
                .arg("tests/browser/selection.mjs")
                .arg(output.join("site")),
            Duration::from_secs(125),
        )
        .expect("selected problem");
        run_harness(
            Command::new("node")
                .current_dir(root)
                .arg("tests/browser/form.mjs")
                .arg(output.join("site")),
            Duration::from_secs(125),
        )
        .expect("AC-WEB-16 run form");
        run_harness(
            Command::new("node")
                .current_dir(root)
                .arg("tests/browser/share.mjs")
                .arg(output.join("site")),
            Duration::from_secs(95),
        )
        .expect("AC-WEB-18 shares that run");
        run_harness(
            Command::new("node")
                .current_dir(root)
                .arg("tests/browser/app.mjs")
                .arg(output.join("site")),
            Duration::from_secs(95),
        )
        .expect("AC-WEB-17 app view");
        run_harness(
            Command::new("node")
                .current_dir(root)
                .arg("tests/browser/draft.mjs")
                .arg(output.join("site")),
            Duration::from_secs(95),
        )
        .expect("AC-WEB-19 draft confirmation");
        run_harness(
            Command::new("node")
                .current_dir(root)
                .arg("tests/browser/describe.mjs")
                .arg(output.join("site")),
            Duration::from_secs(95),
        )
        .expect("AC-WEB-20 draft page");
        run_harness(
            Command::new("node")
                .current_dir(root)
                .arg("tests/browser/questions.mjs")
                .arg(output.join("site")),
            Duration::from_secs(95),
        )
        .expect("AC-WEB-22 questions after a build");
        run_harness(
            Command::new("node")
                .current_dir(root)
                .arg("tests/browser/demo.mjs")
                .arg(output.join("site")),
            Duration::from_secs(175),
        )
        .expect("AC-WEB-05 locked preview state gate");
        reports.verify(&stage, output);
    }
}

// SHA-256 of ordered admissions, product terminal entries and resets (shadow.mjs).
const SHADOW_SCHEDULES: [(&str, &str); 8] = [
    (
        "settings",
        "022e9401260da56c10136d7f03d8f9badf7790383e17c82ef5ed29691fcd4328",
    ),
    (
        "appearance",
        "ca467af6786971afe0ab22553f8898d51739b4e2d9bce3ef08a23eab0527fd4a",
    ),
    (
        "recovery",
        "9c26a99784c871c46fa87ebf1cbcb1c3041ac60f695389c556ac51ad6b8c05b4",
    ),
    ("17", "e37f270b2922b6b67a2832a2ee95802cf04b1bda6a53e21d69bcdecd5c5ed70d"),
    (
        "239",
        "2bb0026e40b8ae0526732f937529b1f1ed164ddfbe5b3c043d7113aff608ee76",
    ),
    (
        "ordering",
        "4e8f61c26a2fbaaf8047669c3cc2d8d203ffceff8fb757942a99990d9417ef69",
    ),
    (
        "events",
        "fd43969771f3d32cdab92a949a47d2cda95edec2501606f217b4eaac735b4a36",
    ),
    (
        "bytes",
        "64c407114db0161f13689ddd43d4b0180e3be68860813549142565034e5f67dc",
    ),
];

// P10f finding 3: schedule evidence alone survives skipping every Worker byte comparison.
fn settings_parity_evidence() -> Value {
    serde_json::json!({
        "name": "settings-parity",
        "compared": 1048,
        "digest": "db9192efd746024b5edc19c6ad8887c6772f2802600405d7b1cbadbc1b70dde6"
    })
}

fn layout_parity_evidence() -> Value {
    serde_json::json!({"name":"layout-parity","compared":303,"digest":"ead2c109b0337422b765a805e5bdf9a0a8e143718842344e8c1445552240d405"})
}

fn panel_parity_evidence() -> Value {
    serde_json::json!({"name":"panel-parity","compared":36,"digest":"ebfb6dfdbbba17247f85fed64b7b4282ca70f3dfbf767e7c2733fe481cf69a48"})
}

fn selection_parity_evidence() -> Value {
    serde_json::json!({"name":"selection-parity","compared":64,"digest":"625773f7d463c6d0eab598cc0b789eb6ee227d9f7a84f760398f77980600497e","refused":24})
}

fn shadow_complete(path: &Path, manifest: &Value) -> std::io::Result<bool> {
    let evidence: Value = serde_json::from_slice(&fs::read(path)?)?;
    let mut expected: Vec<_> = SHADOW_SCHEDULES
        .into_iter()
        .map(|(name, schedule)| {
            serde_json::json!({
                "name": name, "schedule": schedule, "release": manifest["release_id"],
                "digest": manifest["sha256"]["shell-table.json"]
            })
        })
        .collect();
    expected.push(settings_parity_evidence());
    expected.push(layout_parity_evidence());
    expected.push(panel_parity_evidence());
    expected.push(selection_parity_evidence());
    Ok(evidence == Value::Array(expected))
}

#[test]
fn shadow_missing_or_stale_evidence_fails() {
    let scratch = tempfile::tempdir().expect("shadow scratch");
    let path = scratch.path().join("shadow.json");
    let manifest = serde_json::json!({"release_id":"r","sha256":{"shell-table.json":"t"}});
    assert!(shadow_complete(&path, &manifest).is_err());
    fs::write(&path, "[]").expect("omitted cases");
    assert!(!shadow_complete(&path, &manifest).expect("read evidence"));
    let mut cases: Vec<_> = SHADOW_SCHEDULES
        .into_iter()
        .map(|(name, schedule)| serde_json::json!({"name":name,"schedule":schedule,"release":"r","digest":"t"}))
        .collect();
    // Omit settingsParity entirely, then corrupt only the count or only the digest.
    fs::write(&path, serde_json::to_vec(&cases).expect("schedules")).expect("skipped parity");
    assert!(!shadow_complete(&path, &manifest).expect("read evidence"));
    for (key, value) in [
        ("compared", serde_json::json!(1047)),
        ("digest", serde_json::json!("stale")),
    ] {
        let mut entry = settings_parity_evidence();
        entry[key] = value;
        let mut partial = cases.clone();
        partial.push(entry);
        partial.push(layout_parity_evidence());
        partial.push(panel_parity_evidence());
        partial.push(selection_parity_evidence());
        fs::write(&path, Value::Array(partial).to_string()).expect("stale parity");
        assert!(!shadow_complete(&path, &manifest).expect("read evidence"));
    }
    cases.push(settings_parity_evidence());
    fs::write(&path, serde_json::to_vec(&cases).expect("settings only")).expect("missing layout");
    assert!(!shadow_complete(&path, &manifest).expect("read evidence"));
    cases.push(layout_parity_evidence());
    fs::write(&path, serde_json::to_vec(&cases).expect("two records")).expect("missing panel");
    assert!(!shadow_complete(&path, &manifest).expect("read evidence"));
    cases.push(panel_parity_evidence());
    fs::write(&path, serde_json::to_vec(&cases).expect("three records")).expect("missing selection");
    assert!(!shadow_complete(&path, &manifest).expect("read evidence"));
    cases.push(selection_parity_evidence());
    fs::write(&path, Value::Array(cases.clone()).to_string()).expect("complete cases");
    assert!(shadow_complete(&path, &manifest).expect("read evidence"));
    fs::write(&path, serde_json::to_vec(&cases[1..]).expect("without settings")).expect("partial cases");
    assert!(!shadow_complete(&path, &manifest).expect("read evidence"));
    cases[2]["schedule"] = cases[1]["schedule"].clone();
    fs::write(&path, Value::Array(cases).to_string()).expect("skipped recovery");
    assert!(!shadow_complete(&path, &manifest).expect("read evidence"));
}

/// Restage non-publishable fixture-evidenced copies of this exact generation and run AC-WEB-06 and AC-SEC-21.
fn run_provider_gate(root: &Path, scratch: &Path, source_site: &Path) -> Value {
    use super::release::evidence::{EvidenceInput, ReleaseDigests, TUPLES, fixture_document};
    use super::release::site;

    let manifest: Value = serde_json::from_slice(&fs::read(source_site.join("manifest.json")).expect("manifest"))
        .expect("valid manifest");
    let controller_name = manifest["controller"].as_str().expect("controller");
    let digests = ReleaseDigests {
        release_id: manifest["release_id"].as_str().expect("release_id"),
        glue: manifest["sha256"]["velme_web.js"].as_str().expect("glue"),
        worker: manifest["sha256"]["worker.mjs"].as_str().expect("worker"),
        controller: manifest["sha256"][controller_name].as_str().expect("controller digest"),
    };
    let all_ids: Vec<&str> = TUPLES.iter().map(|t| t.id).collect();
    let zero_evidence_site = scratch.join("provider-zero/site");
    site::restage_with_evidence(source_site, &zero_evidence_site, &EvidenceInput::None);
    let all_site = scratch.join("provider-all");
    let (_, publishable) = site::restage_with_evidence(
        source_site,
        &all_site,
        &EvidenceInput::Fixture(fixture_document(digests, &all_ids)),
    );
    assert!(!publishable, "fixture evidence must never be publishable");
    let resources = scratch.join("settings-resources.json");
    let memory = scratch.join("settings-memory.json");
    let latency = scratch.join("settings-latency.json");
    let dossier = scratch.join("settings.json");
    run_harness(
        Command::new(native_driver(root))
            .env("VELME_BROWSER_RELEASE", digests.release_id)
            .env("VELME_SHELL_RESOURCES", &resources)
            .env("VELME_SETTINGS_DOSSIER", &dossier)
            .args(["--exact", "browser_adapter::state::settings_dossier"]),
        Duration::from_secs(120),
    )
    .expect("native settings dossier");
    run_harness(
        Command::new("node")
            .current_dir(root)
            .env("VELME_SHELL_MEMORY", &memory)
            .env("VELME_SHELL_LATENCY", &latency)
            .env("VELME_SETTINGS_DOSSIER", dossier)
            .env("VELME_SHADOW_EVIDENCE", scratch.join("shadow.json"))
            .arg("--experimental-strip-types")
            .arg("tests/browser/shell-worker.mjs")
            .arg(&all_site)
            .arg(scratch.join("shell-effect.json")),
        Duration::from_secs(125),
    )
    .expect("AC-WEB-06 independent shell Worker");
    let evidence =
        |path| serde_json::from_slice::<Value>(&fs::read(path).expect("shell evidence")).expect("shell JSON");
    let samples = evidence(memory);
    let peak = super::release::aggregate_peak(&samples, MAX_MEMORY_BYTES);
    let figures = evidence(resources);
    super::release::state::check_shell_resources(&figures);
    let timing = super::release::state::check_record_latency(
        &evidence(latency),
        std::env::var_os("VELME_LATENCY_REFERENCE").is_some_and(|value| value == "1"),
        &["settings", "layout", "panel", "selection"],
    );
    println!("Settings resources {figures}, latency {timing}");

    assert!(
        shadow_complete(&scratch.join("shadow.json"), &manifest).expect("current shadow run"),
        "current locked shadow cases"
    );

    let subset_site = scratch.join("provider-haiku-only");
    let (subset_manifest, publishable) = site::restage_with_evidence(
        source_site,
        &subset_site,
        &EvidenceInput::Fixture(fixture_document(digests, &["anthropic-messages-haiku-5-5"])),
    );
    assert!(!publishable);
    assert_eq!(
        subset_manifest["providers"]["tuples"].as_array().expect("tuples").len(),
        1
    );

    let mut wrong_digests = digests;
    let fake_digest = "0".repeat(64);
    wrong_digests.controller = &fake_digest;
    let mismatch_site = scratch.join("provider-mismatch");
    let (mismatch_manifest, _) = site::restage_with_evidence(
        source_site,
        &mismatch_site,
        &EvidenceInput::Fixture(fixture_document(wrong_digests, &all_ids)),
    );
    assert!(
        mismatch_manifest["providers"]["tuples"]
            .as_array()
            .expect("tuples")
            .is_empty(),
        "mismatched digest evidence must hide every tuple"
    );

    run_harness(
        Command::new("node")
            .current_dir(root)
            .arg("tests/browser/provider.mjs")
            .arg(&zero_evidence_site)
            .arg(&all_site)
            .arg(&subset_site)
            .arg(&mismatch_site),
        Duration::from_secs(125),
    )
    .expect("AC-SEC-21 explicit provider build gate");

    run_harness(
        Command::new("node")
            .current_dir(root)
            .arg("tests/browser/paste.mjs")
            .arg(&zero_evidence_site)
            .arg(&all_site),
        Duration::from_secs(125),
    )
    .expect("AC-WEB-03 paste authoring gate");
    serde_json::json!({"measured": figures, "latency": timing, "watchdog_ms": 100,
        "memory_ceiling_bytes": MAX_MEMORY_BYTES, "worker_peaks_bytes": samples, "aggregate_peak_bytes": peak})
}

pub(super) fn collect_live_evidence(root: &Path, tuple_id: &str, out_path: &Path) {
    use super::release::evidence::EvidenceInput;
    let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("collector scratch");
    let dir = scratch.path();
    let _ = build(root, dir, true);
    let stage = dir.join("probe-stage");
    let (_, _reports) =
        super::release::stage_release_with_evidence(root, dir, &stage, &EvidenceInput::CandidateProbe(tuple_id));
    run_harness(
        Command::new("node")
            .current_dir(root)
            .arg("tests/browser/collect-evidence.mjs")
            .arg(stage.join("site"))
            .arg(tuple_id)
            .arg(out_path),
        Duration::from_secs(120),
    )
    .expect("live provider evidence collection");
}

pub(super) fn run_harness(cmd: &mut Command, limit: Duration) -> std::io::Result<()> {
    // A pipe can fill while the parent polls the deadline. Keep only the tail in the failure.
    let mut stderr = tempfile::tempfile()?;
    cmd.stderr(stderr.try_clone()?);
    let error = match run_bounded(cmd, limit) {
        Ok(status) if status.success() => return Ok(()),
        Ok(status) => std::io::Error::other(format!("parity process: {status}")),
        Err(error) => error,
    };
    let offset = stderr.metadata()?.len().saturating_sub(8192);
    stderr.seek(SeekFrom::Start(offset))?;
    let mut tail = Vec::new();
    stderr.take(8192).read_to_end(&mut tail)?;
    Err(std::io::Error::new(
        error.kind(),
        format!("{error}\n{}", String::from_utf8_lossy(&tail)),
    ))
}

#[test]
fn failed_parity_process_reports_stderr_tail() {
    let error = run_harness(
        Command::new("node").args([
            "-e",
            "console.error('prefix' + 'x'.repeat(100000) + 'browser missing'); process.exitCode = 1",
        ]),
        Duration::from_secs(5),
    )
    .expect_err("nonzero exit");
    let message = error.to_string();
    assert!(message.contains("parity process") && message.contains("browser missing"));
    assert!(!message.contains("prefix"));
}

fn run_bounded(cmd: &mut Command, limit: Duration) -> std::io::Result<ExitStatus> {
    let start = Instant::now();
    let mut child = cmd.spawn()?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if start.elapsed() < limit => {
                std::thread::sleep(Duration::from_millis(20).min(limit.saturating_sub(start.elapsed())));
            }
            result => {
                let killed = child.kill();
                child.wait()?;
                result?;
                killed?;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "parity runner deadline",
                ));
            }
        }
    }
}

#[test]
fn p7p2a_c1_wasm_rustflags_remaps_workspace_and_cargo_home() {
    let flags = wasm_rustflags(Path::new("/Users/dev/velme"), Some(Path::new("/Users/dev/.cargo")));
    assert!(flags.contains("--remap-path-prefix=/Users/dev/velme=velme"), "{flags}");
    assert!(flags.contains("--remap-path-prefix=/Users/dev/.cargo=cargo"), "{flags}");
    assert!(
        flags.contains(&format!("link-arg=-zstack-size={STACK_BYTES}")),
        "{flags}"
    );
    assert!(
        flags.contains(&format!("link-arg=--max-memory={MAX_MEMORY_BYTES}")),
        "{flags}"
    );
}

// Finding 4: a paused runner cannot service its own JavaScript timer.
#[test]
fn parent_deadline_reaps_unresponsive_runner() {
    let start = Instant::now();
    let result = run_bounded(
        Command::new("node").args(["-e", "setTimeout(() => {}, 2000)"]),
        Duration::from_millis(150),
    );
    assert_eq!(result.expect_err("deadline").kind(), std::io::ErrorKind::TimedOut);
    assert!(start.elapsed() < Duration::from_secs(2));
}
