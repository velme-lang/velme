//! Stage 1 state release (RFC 0008 §7 S5, D-305): the state table, the role-fixed state Worker entry, the release
//! revalidation of the pinned demos and the native/browser state parity with its go/no-go measurements.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

use super::{digest, hash, read};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::{fs, path::Path, process::Command, time::Duration};

pub(super) const PIN: &str = "tests/browser/state.json";
const SHELL_PIN: &str = "tests/browser/shell.json";
pub(super) const SHELL_TABLE: &str = "shell-table.json";
pub(super) const SHELL_WORKER: &str = "shell-worker.mjs";
pub(super) const TABLE: &str = "state-table.json";
pub(super) const WORKER: &str = "state-worker.mjs";
/// D-305: the state Worker entry and the in-tree binding, summed with `gzip -n -9`.
pub(super) const STAGE1_BUDGET: usize = 15_000;
/// D-330, D-363, D-365, D-367, D-369: binding, shell entry and pinned program data (12,585 gzip bytes plus 12).
pub(super) const SHELL_BUDGET: usize = 12_597;
const STEP_FUEL: u64 = 200_000;
const STATE_BYTES: u64 = 65_536;
const LIST_ITEMS: u64 = 1_000;
/// Q17 and D-130: nearest-rank per-event limits in milliseconds, enforced only on the reference machine.
const LATENCY_P95_MS: f64 = 4.0;
const LATENCY_P99_MS: f64 = 8.0;
const LATENCY_WARMUP: u64 = 100;

pub(super) fn check_shell_budget(binding: usize, total: usize, ceiling: usize) {
    assert!(
        binding > 0 && total > binding && ceiling > 0 && total <= ceiling,
        "shell incremental {total}, budget {ceiling}"
    );
}

pub(super) fn check_stage1_budget(total: usize) {
    assert!(
        total <= STAGE1_BUDGET,
        "Stage 1 incremental gzip total {total} B exceeds the {STAGE1_BUDGET} B budget (D-305)"
    );
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The checked-in pin matches the tree: every pinned file exists with its digest (R-WEB-01, D-305).
pub(super) fn check_pin(root: &Path) -> Value {
    check_program_pin(root, SHELL_PIN);
    check_program_pin(root, PIN)
}

fn check_program_pin(root: &Path, path: &str) -> Value {
    let pin = read(&root.join(path));
    let files = pin["sha256"].as_object().expect("state pin digests");
    assert!(!files.is_empty(), "empty state pin");
    for (path, hash) in files {
        assert_eq!(*hash, digest(&root.join(path)), "state pin {path}");
    }
    pin
}

/// The generated table carries exactly the pinned bytes: no file the pin lacks, none it omits.
/// The sorted artifact ids the lock lists for `file`.
pub(super) fn lock_artifacts(lock: &str, file: &str) -> Vec<String> {
    let value = |line: &str, key: &str| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == key).then(|| value.trim().trim_matches('"').to_owned())
    };
    let mut current = None;
    let mut ids = Vec::new();
    for line in lock.lines() {
        if line.trim() == "[[goal]]" {
            current = None;
        } else if let Some(entry) = value(line, "file") {
            current = Some(entry);
        } else if let Some(id) = value(line, "artifact")
            && current.as_deref() == Some(file)
        {
            ids.push(id);
        }
    }
    ids.sort();
    ids
}

/// The demo-id grammar of `velme-state-table/1` (D-307), the one the page's Stage 0 reducer accepts.
pub(super) fn demo_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && id.len() <= 32
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(super) fn check_table(pin: &Value, bytes: &[u8], release: &str) {
    check_program_table(pin, bytes, release, "velme-state-table/1");
}

fn check_program_table(pin: &Value, bytes: &[u8], release: &str, format: &str) {
    let table: Value = serde_json::from_slice(bytes).expect("state table JSON");
    assert_eq!(table["format"], format);
    assert_eq!(table["release"], release, "state table release");
    let dir = pin["dir"].as_str().expect("state dir");
    // P7p4a review finding 5: every demo's own bytes are checked; a path two demos share (the lock) must carry the
    // same digest in each, so one demo's user lock cannot hide behind another's pinned one.
    let mut seen = BTreeMap::new();
    let mut add = |path: String, digest: String| {
        let earlier = seen.insert(path.clone(), digest.clone());
        assert!(
            earlier.is_none_or(|earlier| earlier == digest),
            "state table demos disagree on {path} (a user lock confers no provenance)"
        );
    };
    for demo in table["demos"].as_array().expect("demos") {
        let id = demo["id"].as_str().expect("demo id");
        assert!(
            demo_id(id),
            "state table demo id {id:?} is not ^[a-z][a-z0-9-]{{0,31}}$ (D-307)"
        );
        let file = demo["file"].as_str().expect("file");
        let lock = demo["lock"].as_str().expect("lock");
        add(
            format!("{dir}/{file}"),
            sha(demo["source"].as_str().expect("source").as_bytes()),
        );
        add(format!("{dir}/velme.lock"), sha(lock.as_bytes()));
        let mut ids = Vec::new();
        for artifact in demo["artifacts"].as_array().expect("artifacts") {
            let id = artifact["id"].as_str().expect("artifact id");
            ids.push(id.to_owned());
            let name = id.replace(':', "-");
            add(
                format!("{dir}/.velme/artifacts/{name}.json"),
                sha(artifact["text"].as_str().expect("artifact").as_bytes()),
            );
        }
        ids.sort();
        assert_eq!(
            ids,
            lock_artifacts(lock, file),
            "state table artifacts of {file} are not its lock entries"
        );
    }
    let pinned: BTreeMap<String, String> = pin["sha256"]
        .as_object()
        .expect("pin")
        .iter()
        .map(|(path, hash)| (path.clone(), hash.as_str().expect("digest").to_owned()))
        .collect();
    assert_eq!(
        seen, pinned,
        "state table is not the pinned closure (a user lock confers no provenance)"
    );
}

/// Generate the table for `release` with the native driver, check it against the pin and stamp the state Worker.
pub(super) fn stage(root: &Path, dir: &Path, release: &str) {
    let pin = check_pin(root);
    let table = dir.join(TABLE);
    super::super::parity::run_harness(
        Command::new(super::super::parity::native_driver(root))
            .env("VELME_BROWSER_RELEASE", release)
            .env("VELME_STATE_TABLE", &table)
            .env("VELME_SHELL_TABLE", dir.join(SHELL_TABLE))
            .env("VELME_SHELL_EFFECT", dir.join("shell-effect.json"))
            .args(["--exact", "browser_adapter::state::state_table"]),
        Duration::from_secs(60),
    )
    .expect("state table generation");
    check_table(&pin, &fs::read(&table).expect("state table"), release);
    check_program_table(
        &read(&root.join(SHELL_PIN)),
        &fs::read(dir.join(SHELL_TABLE)).expect("shell table"),
        release,
        "velme-shell-table/1",
    );
    for (entry, table) in [(WORKER, TABLE), (SHELL_WORKER, SHELL_TABLE)] {
        fs::write(dir.join(entry), worker_source(root, dir, table)).expect("stamp Worker");
    }
}

pub(super) fn template(root: &Path, table: &str) -> String {
    let source = fs::read_to_string(root.join("crates/velme-web").join(WORKER)).expect("state Worker");
    if table == SHELL_TABLE {
        source.replace(r#"const role = "state""#, r#"const role = "shell""#)
    } else {
        source
    }
}

pub(super) fn worker_source(root: &Path, dir: &Path, table: &str) -> String {
    let glue = digest(&dir.join("velme_web.js"));
    let path = root.join("crates/velme-web").join(WORKER);
    let template = template(root, table);
    template
        .replace("__VELME_WORKER__", &hash(&path, template.as_bytes()))
        .replace("__VELME_RELEASE__", &digest(&dir.join("velme_web_bg.wasm")))
        .replace("__VELME_STATE_TABLE__", &digest(&dir.join(table)))
        .replace("./velme_web.js", &format!("./velme_web-{glue}.js"))
}

/// S5: with synthesis disabled, `velme check --locked` and `velme test --locked` pass on exactly the staged bytes.
pub(crate) fn revalidate(root: &Path, stage: &Path) {
    for name in [TABLE, SHELL_TABLE] {
        revalidate_table(root, stage, name);
    }
}

fn revalidate_table(root: &Path, stage: &Path, name: &str) {
    let table = read(&stage.join(name));
    let project = tempfile::tempdir_in(stage.parent().expect("scratch")).expect("state project");
    let store = project.path().join(".velme/artifacts");
    fs::create_dir_all(&store).expect("state store");
    let mut files = Vec::new();
    for demo in table["demos"].as_array().expect("demos") {
        let file = demo["file"].as_str().expect("file");
        fs::write(project.path().join(file), demo["source"].as_str().expect("source")).expect("source");
        fs::write(project.path().join("velme.lock"), demo["lock"].as_str().expect("lock")).expect("lock");
        for artifact in demo["artifacts"].as_array().expect("artifacts") {
            let name = artifact["id"].as_str().expect("id").replace(':', "-");
            fs::write(
                store.join(format!("{name}.json")),
                artifact["text"].as_str().expect("text"),
            )
            .expect("artifact");
        }
        files.push(file.to_owned());
    }
    let cli = super::super::parity::artifact(
        super::super::cargo(root).args(["build", "--locked", "-p", "velme-cli", "--bin", "velme"]),
        "velme",
    );
    let velme = cli["executable"].as_str().expect("velme executable");
    for file in &files {
        for command in ["check", "test"] {
            let mut run = Command::new(velme);
            run.current_dir(project.path())
                .args([command, file.as_str(), "--locked"]);
            for (key, _) in std::env::vars_os() {
                let upper = key.to_string_lossy().to_ascii_uppercase();
                if upper.ends_with("_API_KEY") || upper.starts_with("VELME_") {
                    run.env_remove(key);
                }
            }
            let result = super::super::parity::run_harness(&mut run, Duration::from_secs(120));
            assert!(
                result.is_ok(),
                "state demo revalidation: velme {command} {file} --locked: {result:?}"
            );
        }
    }
}

/// p7p4a_state_parity: the browser state Worker reproduces the native dossier byte for byte. Returns the measured
/// go/no-go figures, each already held to its RFC 0008 §7 ceiling.
pub(crate) fn parity(root: &Path, stage: &Path, site: &Path, scratch: &Path) -> Value {
    let dir = scratch.join("state");
    fs::create_dir(&dir).expect("state dossier");
    let manifest = read(&stage.join("manifest.json"));
    super::super::parity::run_harness(
        Command::new(super::super::parity::native_driver(root))
            .env(
                "VELME_BROWSER_RELEASE",
                manifest["release_id"].as_str().expect("release"),
            )
            .env("VELME_STATE_TABLE", stage.join(TABLE))
            .env("VELME_STATE_DOSSIER", &dir)
            .args(["--exact", "browser_adapter::state::state_dossier"]),
        Duration::from_secs(120),
    )
    .expect("native state dossier");
    super::super::parity::run_harness(
        Command::new("node")
            .current_dir(root)
            .arg("tests/browser/state.mjs")
            .arg(site)
            .arg(&dir),
        Duration::from_secs(125),
    )
    .expect("browser state parity");
    let expected = read(&dir.join("state-cases.json"));
    let actual = read(&dir.join("state-actual.json"));
    compare(&expected, &actual);
    let measured = read(&dir.join("state-measure.json"));
    check_measured(&measured);
    measured
}

/// P7p4b: measure the production binding over the seeded dossier in a dedicated headless Chromium and return the
/// report, held to the limits only when `VELME_LATENCY_REFERENCE=1` names this machine the reference.
pub(crate) fn latency(root: &Path, site: &Path, scratch: &Path) -> Value {
    let dir = scratch.join("state");
    super::super::parity::run_harness(
        Command::new("node")
            .current_dir(root)
            .arg("tests/browser/latency.mjs")
            .arg(site)
            .arg(&dir),
        Duration::from_secs(155),
    )
    .expect("browser latency");
    check_latency(
        &read(&dir.join("latency-measure.json")),
        std::env::var_os("VELME_LATENCY_REFERENCE").is_some_and(|value| value == "1"),
    )
}

/// Every measured number is checked for sense; the limits fail the run only when `enforced`, else the report says
/// they are information only.
pub(super) fn check_latency(measured: &Value, enforced: bool) -> Value {
    check_record_latency(measured, enforced, &["cart", "form"])
}

pub(crate) fn check_record_latency(measured: &Value, enforced: bool, records: &[&str]) -> Value {
    // Gate finding F9: the published report names the machine only by CPU model, OS family, arch and Chromium.
    let mut keys: Vec<&str> = measured
        .as_object()
        .expect("latency report")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["arch", "chromium", "cpu", "demos", "label", "os"],
        "latency report machine fields"
    );
    for field in ["cpu", "os", "arch", "chromium"] {
        assert!(
            measured[field].as_str().is_some_and(|s| !s.trim().is_empty()),
            "missing latency machine field {field}"
        );
    }
    for &demo in records {
        let figures = &measured["demos"][demo];
        assert_eq!(figures["events"], 1000, "{demo} latency events");
        assert_eq!(figures["warmup"], LATENCY_WARMUP, "{demo} latency warm-up");
        let at = |field: &str| figures[field].as_f64().expect("latency figure");
        let (p50, p95, p99, max) = (at("p50"), at("p95"), at("p99"), at("max"));
        assert!(
            // Chromium coarsens `performance.now()` to 100 µs without cross-origin isolation, so a fast median can read 0.
            p50 >= 0.0 && max > 0.0 && p50 <= p95 && p95 <= p99 && p99 <= max,
            "{demo} latency figures out of order"
        );
        // D-308: the first step after each fresh start is reported, never enforced.
        let first = &figures["first_after_start"];
        assert_eq!(
            first["enforced"], false,
            "{demo} first step after start is information only"
        );
        assert!(
            first["starts"] == 10 && first["max"].as_f64().is_some_and(|ms| ms >= 0.0),
            "{demo} first step after start figure"
        );
        if demo == "settings" {
            for field in ["download", "shell_readiness", "queue_wait", "paint"] {
                assert!(
                    figures["informational"][field].as_f64().is_some_and(|ms| ms >= 0.0),
                    "Settings {field} timing"
                );
            }
        }
        if enforced {
            assert!(p95 <= LATENCY_P95_MS, "{demo} p95 {p95} ms exceeds {LATENCY_P95_MS} ms");
            assert!(p99 <= LATENCY_P99_MS, "{demo} p99 {p99} ms exceeds {LATENCY_P99_MS} ms");
        }
    }
    let mut report = measured.clone();
    report["limits_ms"] = json!({"p95": LATENCY_P95_MS, "p99": LATENCY_P99_MS});
    report["enforced"] = json!(enforced);
    report["status"] = json!(if enforced {
        "enforced on the reference machine"
    } else {
        "information only: set VELME_LATENCY_REFERENCE=1 on the reference machine to enforce the limits"
    });
    report
}

pub(super) fn compare(expected: &Value, actual: &Value) {
    let expected = expected.as_array().expect("native cases");
    let actual = actual.as_array().expect("browser cases");
    assert_eq!(expected.len(), actual.len(), "state case count");
    assert!(expected.len() >= 2000, "state dossier too short");
    for (i, (native, browser)) in expected.iter().zip(actual).enumerate() {
        for field in ["status", "code", "next_state", "intents"] {
            assert_eq!(native[field], browser[field], "state case {i} {field}: {native}");
        }
    }
}

pub(crate) fn check_shell_resources(figures: &Value) {
    check_record_resources(figures, 1000);
    check_record_resources(&figures["layout"], 303);
    check_record_resources(&figures["panel"], 36);
    check_record_resources(&figures["selection"], 64);
}

fn check_record_resources(figures: &Value, events: usize) {
    assert_eq!(figures["events"], events);
    for (field, limit) in [
        ("max_fuel", STEP_FUEL),
        ("max_next_state_bytes", STATE_BYTES),
        ("max_list_items", LIST_ITEMS),
    ] {
        let value = figures[field].as_u64().expect("shell measurement");
        assert!(
            value <= limit && (value > 0 || field == "max_list_items"),
            "shell {field} {value}"
        );
    }
}

pub(super) fn check_measured(measured: &Value) {
    for demo in ["cart", "form"] {
        let figures = &measured[demo];
        assert_eq!(figures["events"], 1000, "{demo} events");
        for (field, limit) in [
            ("max_fuel", STEP_FUEL),
            ("max_next_state_bytes", STATE_BYTES),
            ("max_list_items", LIST_ITEMS),
        ] {
            let value = figures[field].as_u64().expect("measured figure");
            assert!(value > 0 && value <= limit, "{demo} {field} {value} exceeds {limit}");
        }
    }
}

/// The go/no-go report written beside `size.json`.
pub(super) fn report(sizes: &Value, measured: &Value) -> Value {
    json!({
        "label": format!("Stage 1 go/no-go (D-305), incremental budget {STAGE1_BUDGET}"),
        "incremental_gzip_bytes": sizes,
        "budget": STAGE1_BUDGET,
        "ceilings": {"fuel_per_event": STEP_FUEL, "next_state_bytes": STATE_BYTES, "list_items": LIST_ITEMS},
        "measured": measured,
    })
}

#[test]
fn p7p4b_latency_fails_past_its_limits_only_when_enforced() {
    let report = |p95: f64, p99: f64| {
        let demo = json!({"warmup": 100, "events": 1000, "p50": 0.1, "p95": p95, "p99": p99, "max": 9.0,
            "first_after_start": {"starts": 10, "max": 0.5, "enforced": false}});
        json!({"label": "latency", "chromium": "156", "cpu": "cpu", "os": "darwin", "arch": "arm64",
            "demos": {"cart": demo.clone(), "form": demo}})
    };
    let reported = check_latency(&report(4.5, 8.5), false);
    assert_eq!(reported["enforced"], false);
    assert!(
        reported["status"]
            .as_str()
            .expect("status")
            .contains("information only")
    );
    assert_eq!(check_latency(&report(4.0, 8.0), true)["enforced"], true);
    for bad in [report(4.001, 8.0), report(1.0, 8.001)] {
        assert!(std::panic::catch_unwind(|| check_latency(&bad, true)).is_err());
    }
    // Nothing measured, a short run, a missing warm-up or figures out of order fail even where nothing is enforced.
    let mut short = report(1.0, 2.0);
    short["demos"]["form"]["events"] = json!(999);
    let mut cold = report(1.0, 2.0);
    cold["demos"]["cart"]["warmup"] = json!(0);
    let mut empty = report(1.0, 2.0);
    empty["demos"]["cart"]["max"] = json!(0.0);
    empty["demos"]["cart"]["p95"] = json!(0.0);
    empty["demos"]["cart"]["p99"] = json!(0.0);
    // Finding 8: a zero median is a coarse clock, not a failure; only a run that measured nothing fails.
    let mut coarse = report(1.0, 2.0);
    coarse["demos"]["form"]["p50"] = json!(0.0);
    check_latency(&coarse, false);
    // Arch F1 (D-308): the first step after a start is reported as information only, never missing or enforced.
    let mut unmeasured = report(1.0, 2.0);
    unmeasured["demos"]["cart"]
        .as_object_mut()
        .expect("demo")
        .remove("first_after_start");
    let mut enforced = report(1.0, 2.0);
    enforced["demos"]["form"]["first_after_start"]["enforced"] = json!(true);
    let mut none = report(1.0, 2.0);
    none["demos"]["form"]["first_after_start"]["starts"] = json!(0);
    // Gate finding F9: a host-specific release or core count in the published report fails.
    let mut leaky = report(1.0, 2.0);
    leaky["cores"] = json!(12);
    let mut slow = report(1.0, 2.0);
    slow["demos"]["cart"]["first_after_start"]["max"] = json!(500.0);
    check_latency(&slow, true);
    for bad in [
        short,
        cold,
        empty,
        report(2.0, 1.0),
        json!({"demos": {}}),
        unmeasured,
        leaky,
        enforced,
        none,
    ] {
        assert!(std::panic::catch_unwind(|| check_latency(&bad, false)).is_err());
    }
}

#[test]
fn d_305_stage1_budget_is_inclusive() {
    check_stage1_budget(STAGE1_BUDGET);
    assert!(std::panic::catch_unwind(|| check_stage1_budget(STAGE1_BUDGET + 1)).is_err());
}

#[test]
fn p7p4a_measured_figures_fail_past_their_ceilings() {
    let good = json!({
        "cart": {"events": 1000, "max_fuel": 472, "max_next_state_bytes": 1172, "max_list_items": 20},
        "form": {"events": 1000, "max_fuel": 353, "max_next_state_bytes": 474, "max_list_items": 6},
    });
    check_measured(&good);
    for (demo, field, value) in [
        ("cart", "max_fuel", STEP_FUEL + 1),
        ("form", "max_next_state_bytes", STATE_BYTES + 1),
        ("cart", "max_list_items", LIST_ITEMS + 1),
        ("form", "events", 999),
        ("cart", "max_fuel", 0),
    ] {
        let mut bad = good.clone();
        bad[demo][field] = json!(value);
        assert!(
            std::panic::catch_unwind(|| check_measured(&bad)).is_err(),
            "{demo} {field}"
        );
    }
}

#[test]
fn p7p4a_state_compare_refuses_any_difference() {
    let case = json!({"status": "ok", "next_state": "{}", "intents": "[]"});
    let expected = json!(vec![case.clone(); 2000]);
    compare(&expected, &expected);
    for (field, value) in [
        ("next_state", json!("{ }")),
        ("intents", json!("[{}]")),
        ("status", json!("refused")),
    ] {
        let mut actual = expected.clone();
        actual[1999][field] = value;
        assert!(
            std::panic::catch_unwind(|| compare(&expected, &actual)).is_err(),
            "{field}"
        );
    }
    let short = json!(vec![case; 1999]);
    assert!(std::panic::catch_unwind(|| compare(&short, &short)).is_err());
}

#[test]
fn p7p4a_state_table_must_be_the_pinned_closure() {
    let root = super::super::workspace_root().expect("workspace");
    let pin = check_pin(&root);
    let dir = pin["dir"].as_str().expect("dir").to_owned();
    let text = |path: &str| fs::read_to_string(root.join(format!("{dir}/{path}"))).expect("pinned file");
    let pinned = text("velme.lock");
    let artifacts = |file: &str| -> Vec<Value> {
        lock_artifacts(&pinned, file)
            .iter()
            .map(|id| json!({"id": id, "text": text(&format!(".velme/artifacts/{}.json", id.replace(':', "-")))}))
            .collect()
    };
    let named = |ids: [&str; 2], locks: [&str; 2], owners: [&str; 2]| {
        let demos: Vec<Value> = ["cart.velme", "form.velme"]
            .iter()
            .zip(ids)
            .zip(locks.iter().zip(owners))
            .map(|((file, id), (lock, owner))| {
                json!({"id": id, "file": file, "source": text(file), "lock": lock, "artifacts": artifacts(owner)})
            })
            .collect();
        serde_json::to_vec(&json!({"format": "velme-state-table/1", "release": "r", "demos": demos})).expect("table")
    };
    let table = |locks: [&str; 2], owners: [&str; 2]| named(["cart", "form"], locks, owners);
    let files = ["cart.velme", "form.velme"];
    check_table(&pin, &table([&pinned, &pinned], files), "r");
    assert!(std::panic::catch_unwind(|| check_table(&pin, &table([&pinned, &pinned], files), "other")).is_err());
    // A valid lock that is not the pinned one is refused, even with the same entries.
    let user = pinned.replace("# Generated", "#  Generated");
    assert!(std::panic::catch_unwind(|| check_table(&pin, &table([&user, &user], files), "r")).is_err());
    // P7p4a review finding 5: one demo carrying the user lock is refused even when the other carries the pinned one,
    // in either order, and so is a demo carrying another demo's artifacts.
    assert!(std::panic::catch_unwind(|| check_table(&pin, &table([&user, &pinned], files), "r")).is_err());
    assert!(std::panic::catch_unwind(|| check_table(&pin, &table([&pinned, &user], files), "r")).is_err());
    let swapped = ["form.velme", "cart.velme"];
    assert!(std::panic::catch_unwind(|| check_table(&pin, &table([&pinned, &pinned], swapped), "r")).is_err());
    // Arch F7: a demo id outside the page's Stage 0 grammar fails the release, not the page (D-307).
    for id in ["Cart2", "todo_list", "", "2cart", &format!("a{}", "b".repeat(32))] {
        let bytes = named([id, "form"], [&pinned, &pinned], files);
        assert!(
            std::panic::catch_unwind(|| check_table(&pin, &bytes, "r")).is_err(),
            "{id}"
        );
    }
    check_table(&pin, &named(["cart", "form-2"], [&pinned, &pinned], files), "r");
}

#[test]
fn ac_web_11_missing_and_excess_shell_evidence() {
    check_shell_budget(1, SHELL_BUDGET, SHELL_BUDGET);
    for (binding, total, limit) in [(0, 5, 6), (1, 5, 0), (1, SHELL_BUDGET + 1, SHELL_BUDGET)] {
        assert!(std::panic::catch_unwind(|| check_shell_budget(binding, total, limit)).is_err());
    }
    let valid = json!({"layout":{"events":303,"max_fuel":1,"max_next_state_bytes":1,"max_list_items":0},
        "panel":{"events":36,"max_fuel":1,"max_next_state_bytes":1,"max_list_items":0},
        "selection":{"events":64,"max_fuel":1,"max_next_state_bytes":1,"max_list_items":0},"events":1000, "max_fuel":STEP_FUEL, "max_next_state_bytes":STATE_BYTES, "max_list_items":LIST_ITEMS});
    check_shell_resources(&valid);
    for field in ["max_fuel", "max_next_state_bytes", "max_list_items"] {
        for value in [Value::Null, json!(valid[field].as_u64().unwrap() + 1)] {
            let mut bad = valid.clone();
            bad[field] = value;
            assert!(std::panic::catch_unwind(|| check_shell_resources(&bad)).is_err());
        }
    }
    let mut report = json!({"arch":"arm64","chromium":"156","cpu":"cpu","label":"latency","os":"darwin",
        "demos":{"settings":{"events":1000,"warmup":100,"p50":1,"p95":4,"p99":8,"max":10,
        "informational":{"download":30,"shell_readiness":40,"queue_wait":1,"paint":17},
        "first_after_start":{"enforced":false,"starts":10,"max":10}}}});
    let check = |report: &Value| check_record_latency(report, true, &["settings"]);
    check(&report);
    for (field, value) in [("p95", 5), ("p99", 9)] {
        let mut bad = report.clone();
        bad["demos"]["settings"][field] = json!(value);
        check_record_latency(&bad, false, &["settings"]);
        assert!(std::panic::catch_unwind(|| check(&bad)).is_err());
    }
    report["demos"] = Value::Null;
    assert!(std::panic::catch_unwind(|| check(&report)).is_err());
}
