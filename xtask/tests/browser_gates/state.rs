//! Stage 1 state release (RFC 0008 §7 S5, D-305): the state table, the role-fixed state Worker entry, the release
//! revalidation of the pinned demos and the native/browser state parity with its go/no-go measurements.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

use super::{digest, hash, read};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::{fs, path::Path, process::Command, time::Duration};

pub(super) const PIN: &str = "tests/browser/state.json";
pub(super) const TABLE: &str = "state-table.json";
pub(super) const WORKER: &str = "state-worker.mjs";
/// D-305: the state Worker entry and the in-tree binding, summed with `gzip -n -9`.
pub(super) const STAGE1_BUDGET: usize = 15_000;
const STEP_FUEL: u64 = 200_000;
const STATE_BYTES: u64 = 65_536;
const LIST_ITEMS: u64 = 1_000;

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
    let pin = read(&root.join(PIN));
    let files = pin["sha256"].as_object().expect("state pin digests");
    assert!(!files.is_empty(), "empty state pin");
    for (path, hash) in files {
        assert_eq!(*hash, digest(&root.join(path)), "state pin {path}");
    }
    pin
}

/// The generated table carries exactly the pinned bytes: no file the pin lacks, none it omits.
/// The sorted artifact ids the lock lists for `file`.
fn lock_artifacts(lock: &str, file: &str) -> Vec<String> {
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

pub(super) fn check_table(pin: &Value, bytes: &[u8], release: &str) {
    let table: Value = serde_json::from_slice(bytes).expect("state table JSON");
    assert_eq!(table["format"], "velme-state-table/1");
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
            .args(["--exact", "browser_adapter::state::state_table"]),
        Duration::from_secs(60),
    )
    .expect("state table generation");
    check_table(&pin, &fs::read(&table).expect("state table"), release);
    fs::write(dir.join(WORKER), worker_source(root, dir)).expect("stamp state Worker");
}

pub(super) fn worker_source(root: &Path, dir: &Path) -> String {
    let glue = digest(&dir.join("velme_web.js"));
    let path = root.join("crates/velme-web").join(WORKER);
    let template = fs::read_to_string(&path).expect("state Worker");
    template
        .replace("__VELME_WORKER__", &hash(&path, template.as_bytes()))
        .replace("__VELME_RELEASE__", &digest(&dir.join("velme_web_bg.wasm")))
        .replace("__VELME_STATE_TABLE__", &digest(&dir.join(TABLE)))
        .replace("./velme_web.js", &format!("./velme_web-{glue}.js"))
}

/// S5: with synthesis disabled, `velme check --locked` and `velme test --locked` pass on exactly the staged bytes.
pub(crate) fn revalidate(root: &Path, stage: &Path) {
    let table = read(&stage.join(TABLE));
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
    let table = |locks: [&str; 2], owners: [&str; 2]| {
        let demos: Vec<Value> = ["cart.velme", "form.velme"]
            .iter()
            .zip(locks.iter().zip(owners))
            .map(|(file, (lock, owner))| {
                json!({"file": file, "source": text(file), "lock": lock, "artifacts": artifacts(owner)})
            })
            .collect();
        serde_json::to_vec(&json!({"format": "velme-state-table/1", "release": "r", "demos": demos})).expect("table")
    };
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
}
