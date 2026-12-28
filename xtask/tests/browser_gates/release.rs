//! Release assets and the locked input consumed by both parity runners.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

#[path = "evidence.rs"]
pub(super) mod evidence;
#[path = "site.rs"]
pub(super) mod site;
#[path = "state.rs"]
pub(super) mod state;
#[path = "workshop.rs"]
pub(super) mod workshop;

use super::output;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const ASSETS: [&str; 7] = [
    "velme_web_bg.wasm",
    "velme_web.js",
    "worker.mjs",
    state::WORKER,
    state::TABLE,
    state::SHELL_WORKER,
    state::SHELL_TABLE,
];
const RUNTIME: [&str; 7] = [
    "generated.mjs",
    "generated.d.mts",
    "package.json",
    "index.mjs",
    "index.d.mts",
    "runtime.mjs",
    "pure-worker.mjs",
];

fn stage_runtime(root: &Path, release: &Path) -> [Vec<u8>; RUNTIME.len()] {
    RUNTIME.map(|name| {
        let bytes = fs::read(root.join("crates/velme-web").join(name)).expect("runtime source");
        check_no_local_paths(name, &bytes);
        fs::write(release.join(name), &bytes).expect("stage runtime");
        bytes
    })
}

const BEGINNER_SOURCE: &str = "double_then_add_one.velme";
const LABEL: &str = "full-runtime size, budget 1750000";
/// The Stage 1 go/no-go report beside `size.json` (D-305).
const STAGE1: &str = "stage1.json";
const LATENCY: &str = "latency.json";
/// G8 budget for the summed `gzip -n -9` bytes of WASM, glue, Worker and adapter (D-299).
pub(super) const GZIP_BUDGET: usize = 1_750_000;

/// Fails the gate, before anything is published, when the measured total exceeds the budget (D-299).
pub(super) fn check_gzip_budget(total: usize) {
    assert!(
        total <= GZIP_BUDGET,
        "full-runtime gzip total {total} B exceeds the {GZIP_BUDGET} B budget (D-299)"
    );
}

// D-302: controller bytes already count toward D-299.
pub(super) const SITE_BUDGET: usize = 108_500;

pub(super) fn check_site_budget(total: usize) {
    assert!(
        total <= SITE_BUDGET,
        "site gzip total {total} B exceeds the {SITE_BUDGET} B budget (D-302)"
    );
}

fn hash(path: &Path, bytes: &[u8]) -> String {
    assert!(!bytes.is_empty(), "empty {}", path.display());
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn digest(path: &Path) -> String {
    let bytes = fs::read(path).expect("release or gallery file");
    hash(path, &bytes)
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("read JSON")).expect("valid JSON")
}

fn write(path: &Path, value: &Value) {
    fs::write(path, serde_json::to_vec_pretty(value).expect("serialize")).expect("write JSON");
}

fn compiler_revision(root: &Path) -> String {
    if root.join(".git").exists() {
        let revision = output(Command::new("git").current_dir(root).args(["log", "-1", "--format=%H"]));
        assert!(!revision.trim().is_empty());
        return revision.trim().to_owned();
    }
    "unversioned".to_owned()
}

fn check_pin_paths(root: &Path, pin: &Value) {
    let source = pin["source"].as_str().expect("source");
    let (base, file) = source.rsplit_once('/').expect("gallery path");
    let lock = format!("{base}/velme.lock");
    let ids = state::lock_artifacts(&fs::read_to_string(root.join(&lock)).expect("gallery lock"), file);
    assert!(!ids.is_empty(), "no locked artifacts for {source}");
    let mut expected = vec![source.to_owned(), lock];
    for id in ids {
        expected.push(format!("{base}/.velme/artifacts/{}.json", id.replace(':', "-")));
    }
    expected.sort();
    let mut actual: Vec<_> = pin["sha256"]
        .as_object()
        .expect("pin digests")
        .keys()
        .cloned()
        .collect();
    actual.sort();
    assert_eq!(actual, expected, "gallery closure for {source}");
}

#[test]
#[should_panic(expected = "gallery closure for examples/professional/pricing.velme")]
fn gallery_rejects_extra_sibling_artifact_pin() {
    let root = super::workspace_root().expect("workspace");
    let gallery = read(&root.join("tests/browser/gallery.json"));
    let mut pricing = gallery[1].clone();
    let (path, hash) = gallery[2]["sha256"]
        .as_object()
        .expect("eligibility files")
        .iter()
        .find(|(path, _)| path.contains("/.velme/artifacts/"))
        .expect("eligibility artifact");
    assert_eq!(*hash, digest(&root.join(path)));
    pricing["sha256"][path] = hash.clone();
    check_pin_paths(&root, &pricing);
}

fn manifest(root: &Path, dir: &Path) -> Value {
    let gallery = read(&root.join("tests/browser/gallery.json"));
    let expected = [
        ("beginner", BEGINNER_SOURCE, "Main"),
        ("professional", "pricing.velme", "Pricing"),
        ("professional", "eligibility.velme", "Eligibility"),
        ("professional", "csv_report.velme", "CsvReport"),
    ];
    let cards = gallery.as_array().expect("gallery");
    assert_eq!(cards.len(), expected.len());
    for (pin, (folder, source, goal)) in cards.iter().zip(expected) {
        let base = format!("examples/{folder}");
        assert_eq!(pin["source"], format!("{base}/{source}"));
        assert_eq!(pin["lock"], format!("{base}/velme.lock"));
        assert_eq!(pin["goal"], goal);
        check_pin_paths(root, pin);
        for (path, hash) in pin["sha256"].as_object().expect("pin digests") {
            assert_eq!(*hash, digest(&root.join(path)), "{path}");
        }
    }
    assert_eq!(cards[0]["input"], json!({"x":4}));
    state::check_pin(root);
    let mut assets = json!({});
    for name in ASSETS {
        assets[name] = json!(digest(&dir.join(name)));
    }
    // The explicit Worker entry set: each role's entry script is fixed by the release (D-305). State and shell fix their
    // roles in the script; `worker.mjs` takes `build` or `execution` from its `init` message.
    let workers =
        json!({"build": ASSETS[2], "execution": ASSETS[2], "state": state::WORKER, "shell":state::SHELL_WORKER});
    json!({"release_id":assets[ASSETS[0]], "compiler_revision":compiler_revision(root),
           "sha256":assets,"gallery":gallery,"workers":workers,"state_table":state::TABLE,"shell_table":state::SHELL_TABLE})
}

fn verify(root: &Path, dir: &Path) -> bool {
    read(&dir.join("manifest.json")) == manifest(root, dir)
}

pub(super) fn publish(target: &Path, gate: impl FnOnce(&Path)) {
    publish_at(target, gate, || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_millis()
            .try_into()
            .expect("epoch ms")
    });
}

fn publish_at(target: &Path, gate: impl FnOnce(&Path), now_ms: impl FnOnce() -> i64) {
    let private = tempfile::tempdir_in(target).expect("private release");
    let generation = private.path().join("generation");
    fs::create_dir(&generation).expect("release generation");
    gate(&generation);
    let published = target.join("browser-release");
    let evidence = generation.join("site").join(evidence::FILE);
    if evidence.try_exists().expect("published evidence path") {
        let bytes = fs::read(evidence).expect("published evidence");
        let manifest = fs::read(generation.join("manifest.json")).expect("publication record");
        evidence::check_publication(&bytes, &serde_json::from_slice(&manifest).expect("manifest"), now_ms());
    }
    if !published.exists() {
        fs::rename(generation, published).expect("publish verified release");
        return;
    }
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, generation, CWD, published, RenameFlags::EXCHANGE).expect("swap verified release");
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    replace_by_rename(private, &generation, &published);
}

fn replace_by_rename(private: tempfile::TempDir, generation: &Path, published: &Path) {
    // Without directory exchange, retire the old tree only for the final rename.
    let previous = private.path().join("previous");
    fs::rename(published, &previous).expect("retire previous release");
    let result = fs::rename(generation, published);
    if result.is_err() && fs::rename(&previous, published).is_err() {
        let backup = private.keep();
        eprintln!("previous release retained in {}", backup.display());
    }
    result.expect("publish verified release");
}

pub(super) fn p7b_g8_3_production_worker(root: &Path, release: &Path) {
    let manifest = read(&release.join("manifest.json"));
    let source = worker_source(root, release);
    let production = hash(&release.join("worker.mjs"), source.as_bytes());
    assert_eq!(manifest["sha256"]["worker.mjs"], production);
    assert_eq!(digest(&release.join("worker.mjs")), production);
    assert!(!release.join("parity-worker.mjs").exists());
    assert_ne!(production, digest(&root.join("tests/browser/worker.mjs")));
    for (entry, table) in [(state::WORKER, state::TABLE), (state::SHELL_WORKER, state::SHELL_TABLE)] {
        let state = state::worker_source(root, release, table);
        let stamped = hash(&release.join(entry), state.as_bytes());
        assert_eq!(manifest["sha256"][entry], stamped);
        assert_eq!(digest(&release.join(entry)), stamped);
        assert!(!state.contains("__VELME_"), "unstamped state Worker");
    }
}

fn worker_source(root: &Path, dir: &Path) -> String {
    let glue = digest(&dir.join(ASSETS[1]));
    let path = root.join("crates/velme-web/worker.mjs");
    let template = fs::read_to_string(&path).expect("production Worker");
    template
        .replace("__VELME_WORKER__", &hash(&path, template.as_bytes()))
        .replace("__VELME_RELEASE__", &digest(&dir.join(ASSETS[0])))
        .replace("./velme_web.js", &format!("./velme_web-{glue}.js"))
}

pub(super) fn copy_worker(root: &Path, dir: &Path) -> String {
    use std::io::Write;
    let id = digest(&dir.join(ASSETS[0]));
    let source = digest(&dir.join(ASSETS[1]));
    let mut glue = fs::OpenOptions::new()
        .append(true)
        .open(dir.join(ASSETS[1]))
        .expect("bindgen glue");
    writeln!(glue, "\nexport const glueBuild = \"{id}\";").expect("stamp glue");
    writeln!(glue, "export const glueSource = \"{source}\";").expect("stamp glue source");
    fs::write(dir.join(ASSETS[2]), worker_source(root, dir)).expect("stamp Worker");
    source
}

pub(super) struct Reports {
    runtime: [Vec<u8>; RUNTIME.len()],
    manifest: Value,
    sizes: Value,
    stage1: Value,
    latency: Value,
    site: site::Tree,
    publishable: bool,
}

/// Maximum simultaneous sampled linear memory across the four Workers (R-WEB-03).
pub(super) fn aggregate_peak(samples: &Value, ceiling: u64) -> u64 {
    const PHASES: [&str; 6] = ["layout", "panel", "selection", "cart", "build", "execution"];
    const ROLES: [&str; 4] = ["build", "execution", "shell", "state"];
    assert_eq!(samples.as_object().expect("memory phases").len(), PHASES.len());
    PHASES
        .into_iter()
        .map(|phase| {
            let peaks = samples[phase].as_object().expect("phase peaks");
            assert_eq!(peaks.len(), ROLES.len());
            ROLES
                .into_iter()
                .map(|role| {
                    let bytes = peaks[role].as_u64().expect("Worker peak");
                    assert!(
                        (1..=ceiling).contains(&bytes) && bytes.is_multiple_of(65536),
                        "{phase} {role}"
                    );
                    bytes
                })
                .sum::<u64>()
        })
        .max()
        .expect("memory samples")
}

fn validate_shell(evidence: &Value) {
    state::check_shell_resources(&evidence["measured"]);
    assert_eq!(evidence["watchdog_ms"], 100);
    let ceiling = evidence["memory_ceiling_bytes"].as_u64().expect("shell memory ceiling");
    assert!((1..=128 * 1024 * 1024).contains(&ceiling));
    let peak = evidence["aggregate_peak_bytes"].as_u64().expect("aggregate peak");
    assert_eq!(peak, aggregate_peak(&evidence["worker_peaks_bytes"], ceiling));
    let mut raw = evidence["latency"].clone();
    for key in ["limits_ms", "enforced", "status"] {
        raw.as_object_mut().expect("shell latency").remove(key);
    }
    let enforced = std::env::var_os("VELME_LATENCY_REFERENCE").is_some_and(|v| v == "1");
    assert_eq!(
        state::check_record_latency(&raw, enforced, &["settings", "layout", "panel", "selection"]),
        evidence["latency"]
    );
}

impl Reports {
    /// Add the measured state parity figures to the go/no-go report beside `size.json` (D-305).
    pub(super) fn record_stage1(&mut self, stage: &Path, measured: Value) {
        self.stage1["measured"] = measured;
        write(&stage.join(STAGE1), &self.stage1);
    }

    /// Add the step latency report beside `size.json` (RFC 0008 §7).
    pub(super) fn record_latency(&mut self, stage: &Path, latency: Value) {
        self.latency = latency;
        write(&stage.join(LATENCY), &self.latency);
    }

    pub(super) fn record_shell(&mut self, stage: &Path, evidence: Value) {
        validate_shell(&evidence);
        self.stage1["shell"] = evidence;
        write(&stage.join(STAGE1), &self.stage1);
    }

    pub(super) fn finish(&self, stage: &Path, generation: &Path) {
        assert!(self.publishable, "refusing to publish fixture-evidenced release");
        validate_shell(self.stage1.get("shell").expect("missing shell evidence"));
        evidence::assert_publishable_manifest(&self.manifest);
        // The harness wrote its verified buffers. Check both trees against the
        // original manifest and the exact JSON bytes we staged.
        let reports = [
            ("manifest.json", &self.manifest),
            ("size.json", &self.sizes),
            (STAGE1, &self.stage1),
            (LATENCY, &self.latency),
        ];
        for (name, value) in reports {
            write(&generation.join(name), value);
        }
        for (name, bytes) in RUNTIME.into_iter().zip(&self.runtime) {
            fs::write(generation.join(name), bytes).expect("publish runtime");
        }
        site::copy(&self.site, generation);
        self.verify(stage, generation);
    }

    pub(super) fn verify(&self, stage: &Path, generation: &Path) {
        let reports = [
            ("manifest.json", &self.manifest),
            ("size.json", &self.sizes),
            (STAGE1, &self.stage1),
            (LATENCY, &self.latency),
        ];
        for dir in [stage, generation] {
            let entries = fs::read_dir(dir).expect("release files");
            assert_eq!(
                entries.count(),
                ASSETS.len() + RUNTIME.len() + reports.len() + 1,
                "release file count"
            );
            for (name, bytes) in RUNTIME.into_iter().zip(&self.runtime) {
                let path = dir.join(name);
                assert!(
                    path.symlink_metadata().expect("runtime").is_file(),
                    "expected regular asset: {name}"
                );
                assert!(
                    fs::read(path).expect("runtime") == *bytes,
                    "release digest mismatch: {name}"
                );
            }
            site::verify(&self.site, dir);
            for name in ASSETS {
                let path = dir.join(name);
                assert!(
                    path.symlink_metadata().expect("asset").is_file(),
                    "expected regular asset: {name}"
                );
                assert_eq!(
                    self.manifest["sha256"][name],
                    digest(&path),
                    "release digest mismatch: {name}"
                );
            }
            for (name, value) in reports {
                let path = dir.join(name);
                assert!(
                    path.symlink_metadata().expect("report").is_file(),
                    "expected regular report: {name}"
                );
                assert_eq!(
                    fs::read(path).expect("report"),
                    serde_json::to_vec_pretty(value).expect("JSON"),
                    "{name}"
                );
            }
        }
    }
}

/// Staging builds the native driver, which replaces `target/debug/velme`: the caller holds `velme_binary()`.
pub(super) fn stage_release(root: &Path, dir: &Path, release: &Path) -> (String, Reports) {
    let evidence_path = std::env::var_os("VELME_PROVIDER_EVIDENCE").map(std::path::PathBuf::from);
    let input = match &evidence_path {
        Some(path) => evidence::EvidenceInput::Publish(path),
        None => evidence::EvidenceInput::None,
    };
    stage_release_with_evidence(root, dir, release, &input)
}

/// Reject local absolute home paths embedded in released WASM, glue or Worker assets (C1).
pub(super) fn check_no_local_paths(name: &str, bytes: &[u8]) {
    for needle in [b"/Users/".as_slice(), b"/home/".as_slice()] {
        assert!(
            !bytes.windows(needle.len()).any(|w| w == needle),
            "released {name} embeds local absolute path ({})",
            String::from_utf8_lossy(needle)
        );
    }
}

pub(super) fn stage_release_with_evidence(
    root: &Path,
    dir: &Path,
    release: &Path,
    evidence_input: &evidence::EvidenceInput<'_>,
) -> (String, Reports) {
    let path = dir.join(ASSETS[0]);
    let wasm = fs::read(&path).expect("bindgen WASM");
    super::parity::check_release_memory(&wasm);
    let id = hash(&path, &wasm);
    fs::create_dir(release).expect("release stage");
    let glue_source = copy_worker(root, dir);
    state::stage(root, dir, &id);
    let mut value = manifest(root, dir);
    assert_eq!(value["release_id"], id);
    for name in ASSETS {
        let asset_bytes = fs::read(dir.join(name)).expect("release asset");
        check_no_local_paths(name, &asset_bytes);
        fs::write(release.join(name), asset_bytes).expect("release asset");
    }
    write(&release.join("manifest.json"), &value);
    assert!(verify(root, release), "release mismatch");

    let (site, other, publishable, provider_tuples) =
        site::build(root, release, &mut value, &glue_source, evidence_input);
    assert_eq!(publishable, evidence_input.is_publishable());
    write(&release.join("manifest.json"), &value);
    let mut sizes = json!({});
    let mut total = 0;
    println!("{LABEL} (gzip -n -9, bytes)");
    for name in ASSETS {
        let size = site::gzip(&release.join(name));
        sizes[name] = json!(size);
        total += size;
        println!("{name} {size}");
    }
    let gzip = |field: &str| usize::try_from(value[field].as_u64().expect("adapter bytes")).expect("gzip size");
    let adapter = gzip("typescript_adapter");
    sizes["typescript_adapter"] = json!(adapter);
    total += adapter;
    println!("typescript_adapter {adapter}");
    // D-309: the in-tree state binding and demo pane ship inside the controller, so `typescript_adapter` already
    // counts them toward D-299; measured alone, they are the binding row of the Stage 1 incremental figure (D-305).
    let binding = gzip("state_binding");
    println!("state_binding (inside typescript_adapter) {binding}");
    println!("other site assets {other}, budget {SITE_BUDGET}");
    println!("total {total}");
    let stage1 = json!({state::WORKER: sizes[state::WORKER], "state_binding": binding});
    let stage1_total = binding + usize::try_from(sizes[state::WORKER].as_u64().expect("state Worker")).expect("size");
    println!("Stage 1 incremental {stage1_total}, budget {}", state::STAGE1_BUDGET);
    let shell_binding = gzip("shell_binding");
    let shell_total =
        shell_binding + site::gzip(&release.join(state::SHELL_WORKER)) + site::gzip(&release.join(state::SHELL_TABLE));
    state::check_shell_budget(shell_binding, shell_total, state::SHELL_BUDGET);
    check_gzip_budget(total);
    check_site_budget(other);
    state::check_stage1_budget(stage1_total);
    let report = json!({
        "label": LABEL,
        "gzip_bytes": sizes,
        "total": total,
        "budget": GZIP_BUDGET,
        "site_gzip_bytes": other,
        "site_budget": SITE_BUDGET,
        "stage1_gzip_bytes": stage1_total,
        "shell_binding": shell_binding, "shell_gzip_bytes": shell_total, "shell_budget": state::SHELL_BUDGET,
        "stage1_budget": state::STAGE1_BUDGET,
        "provider_tuples": provider_tuples,
        "preflight_targets": evidence::preflight_targets(),
    });
    let path = release.join("size.json");
    write(&path, &report);
    assert_eq!(read(&path), report);
    let mut stage1 = state::report(&stage1, &Value::Null);
    stage1["total"] = json!(stage1_total);
    write(&release.join(STAGE1), &stage1);
    write(&release.join(LATENCY), &Value::Null);
    (
        id,
        Reports {
            runtime: stage_runtime(root, release),
            manifest: value,
            sizes: report,
            stage1,
            latency: Value::Null,
            site,
            publishable,
        },
    )
}

pub(super) fn check_gallery(stage: &Path, dir: &Path) {
    let manifest = read(&stage.join("manifest.json"));
    let root = super::workspace_root().expect("workspace");
    let cli = super::parity::artifact(
        super::cargo(&root).args(["build", "--locked", "-p", "velme-cli", "--bin", "velme"]),
        "velme",
    );
    for pin in manifest["gallery"].as_array().expect("gallery") {
        let source = pin["source"].as_str().expect("source");
        let (base, file) = source.rsplit_once('/').expect("gallery path");
        let project = tempfile::tempdir_in(dir).expect("locked gallery project");
        if file == BEGINNER_SOURCE {
            // The parity runners also supply independent run and trace frames for this project.
            check_frames(pin, dir, project.path());
        } else {
            for (path, hash) in pin["sha256"].as_object().expect("gallery closure") {
                let hash = hash.as_str().expect("digest");
                let asset = stage.join(format!("site/assets/gallery-{hash}.txt"));
                let relative = path.strip_prefix(&format!("{base}/")).expect("project asset");
                let dest = project.path().join(relative);
                fs::create_dir_all(dest.parent().expect("parent")).expect("gallery store");
                fs::copy(asset, &dest).expect("staged gallery asset");
                assert_eq!(digest(&dest), hash);
            }
        }
        let verify = |args: &[&str]| {
            super::parity::run_harness(
                Command::new(cli["executable"].as_str().expect("velme executable"))
                    .current_dir(project.path())
                    .args(args),
                std::time::Duration::from_secs(180),
            )
            .expect("locked gallery example verification");
        };
        verify(&["test", file, "--locked"]);
        let mut args = vec![
            "run".to_owned(),
            file.to_owned(),
            "--locked".into(),
            "--goal".into(),
            pin["goal"].as_str().expect("goal").into(),
        ];
        for (name, value) in pin["input"].as_object().expect("gallery input") {
            args.extend(["--arg".into(), format!("{name}={value}")]);
        }
        verify(&args.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

fn check_frames(pin: &Value, dir: &Path, project: &Path) {
    let store = project.join(".velme/artifacts");
    fs::create_dir_all(&store).expect("gallery store");
    for name in ["gallery", "gallery-trace"] {
        let frame = fs::read(dir.join(format!("{name}.frame"))).expect("gallery frame");
        let mut bytes = frame.as_slice();
        let mut section = || {
            let len = u32::from_le_bytes(
                bytes
                    .split_off(..4)
                    .expect("section length")
                    .try_into()
                    .expect("four bytes"),
            ) as usize;
            bytes.split_off(..len).expect("frame section")
        };
        let header: Value = serde_json::from_slice(section()).expect("header");
        assert_eq!(header["goal"], pin["goal"]);
        let source = section();
        let lock = section();
        let mut files = json!({});
        files[pin["source"].as_str().expect("source path")] = json!(format!("{:x}", Sha256::digest(source)));
        files[pin["lock"].as_str().expect("lock path")] = json!(format!("{:x}", Sha256::digest(lock)));
        assert!(section().is_empty());
        assert_eq!(serde_json::from_slice::<Value>(section()).expect("input"), pin["input"]);
        let mut artifacts = Vec::new();
        for artifact in header["artifacts"].as_array().expect("closure") {
            let hash = artifact.as_str().expect("artifact id").replace(':', "-");
            assert!(hash.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'), "artifact id");
            let data = section();
            files[format!("examples/beginner/.velme/artifacts/{hash}.json")] =
                json!(format!("{:x}", Sha256::digest(data)));
            artifacts.push((hash, data));
        }
        assert_eq!(files, pin["sha256"], "gallery closure");
        if name == "gallery" {
            fs::write(project.join(BEGINNER_SOURCE), source).expect("gallery source");
            fs::write(project.join("velme.lock"), lock).expect("gallery lock");
            for (hash, data) in artifacts {
                fs::write(store.join(format!("{hash}.json")), data).expect("gallery artifact");
            }
        }
    }
}

// A wasm32 memory with a 2048-page maximum and a mutable i32 stack pointer at 2 MiB.
const MEMORY: &[u8] = b"\x05\x05\x01\x01\x27\x80\x10";
const STACK: &[u8] = b"\x06\x09\x01\x7f\x01\x41\x80\x80\x80\x01\x0b";

fn fixture(dir: &Path, memory: &[u8], stack: &[u8]) {
    let module = [b"\0asm\x01\0\0\0".as_slice(), memory, stack].concat();
    fs::write(dir.join(ASSETS[0]), module).expect("fixture WASM");
    fs::write(dir.join(ASSETS[1]), "glue").expect("fixture glue");
}

#[test]
fn ac_web_01_concurrent_stages_keep_independent_controller_pins() {
    let _binary = super::velme_binary();
    let root = super::workspace_root().expect("workspace");
    let ready = std::sync::Barrier::new(2);
    let stage = |glue: &str| {
        ready.wait();
        let scratch = tempfile::tempdir().expect("scratch");
        let dir = scratch.path();
        fixture(dir, MEMORY, STACK);
        fs::write(dir.join(ASSETS[1]), glue).expect("fixture glue");
        let output = dir.join("stage");
        let (_, reports) = stage_release(&root, dir, &output);
        let entry = reports.manifest["controller"].as_str().expect("controller");
        let script = fs::read_to_string(output.join("site").join(entry)).expect("controller bytes");
        assert!(script.contains(&digest(&dir.join(ASSETS[1]))));
        entry.to_owned()
    };
    std::thread::scope(|scope| {
        let first = scope.spawn(|| stage("first"));
        let second = scope.spawn(|| stage("second"));
        assert_ne!(first.join().expect("first stage"), second.join().expect("second stage"));
    });
}

#[test]
fn ac_web_01_p7b_g8_7_rejects_linker_mismatch_before_staging() {
    let _binary = super::velme_binary();
    let root = super::workspace_root().expect("workspace");
    let scratch = tempfile::tempdir().expect("scratch");
    let dir = scratch.path();
    let stage = dir.join("stage");
    for (memory, stack, reason) in [
        (
            b"\x05\x05\x01\x01\x27\x80\x08".as_slice(),
            STACK,
            "release memory maximum",
        ),
        (b"\x05\x03\x01\x00\x27", STACK, "release memory maximum"),
        (b"", STACK, "release memory maximum"),
        (b"\x05\x05\x02\x00\x27\x00\x27", STACK, "one release memory"),
        (b"\x05\x05\x01\x05\x27\x80\x10", STACK, "wasm32 memory"),
        (
            MEMORY,
            b"\x06\x08\x01\x7f\x01\x41\x80\x80\x40\x0b",
            "release stack size",
        ),
        (MEMORY, b"", "release stack size"),
        (
            MEMORY,
            b"\x06\x0b\x02\x7f\x01\x41\x00\x0b\x7f\x01\x41\x00\x0b",
            "only the linker stack pointer",
        ),
        (MEMORY, b"\x06\x06\x01\x7f\x00\x41\x00\x0b", "mutable i32 stack pointer"),
        (MEMORY, b"\x06\x06\x01\x7e\x01\x42\x00\x0b", "mutable i32 stack pointer"),
    ] {
        fixture(dir, memory, stack);
        let failure = std::panic::catch_unwind(|| {
            stage_release(&root, dir, &stage);
        })
        .expect_err("incorrect memory or stack must fail");
        let message = failure
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| failure.downcast_ref::<&str>().copied())
            .expect("gate assertion");
        assert!(message.contains(reason), "{message}");
        assert!(!stage.exists());
    }
}

fn shell_fixture() -> Value {
    let raw = json!({"arch":"arm64","chromium":"156","cpu":"cpu","label":"latency","os":"darwin",
        "demos":{"layout":{"events":1000,"warmup":100,"p50":1,"p95":4,"p99":8,"max":10,"first_after_start":{"enforced":false,"starts":10,"max":10}},
        "panel":{"events":1000,"warmup":100,"p50":1,"p95":4,"p99":8,"max":10,"first_after_start":{"enforced":false,"starts":10,"max":10}},
        "selection":{"events":1000,"warmup":100,"p50":1,"p95":4,"p99":8,"max":10,"first_after_start":{"enforced":false,"starts":10,"max":10}},"settings":{"events":1000,"warmup":100,"p50":1,"p95":4,"p99":8,"max":10,
        "informational":{"download":30,"shell_readiness":40,"queue_wait":1,"paint":17},
        "first_after_start":{"enforced":false,"starts":10,"max":10}}}});
    let enforced = std::env::var_os("VELME_LATENCY_REFERENCE").is_some_and(|v| v == "1");
    let peaks = json!({"build":65536,"execution":65536,"shell":65536,"state":65536});
    json!({"measured":{"layout":{"events":303,"max_fuel":1,"max_next_state_bytes":1,"max_list_items":0},
        "panel":{"events":36,"max_fuel":1,"max_next_state_bytes":1,"max_list_items":0},
        "selection":{"events":64,"max_fuel":1,"max_next_state_bytes":1,"max_list_items":0},"events":1000,"max_fuel":1,"max_next_state_bytes":1,"max_list_items":0},
        "latency":state::check_record_latency(&raw,enforced,&["settings", "layout", "panel", "selection"]), "watchdog_ms":100,
        "worker_peaks_bytes":{"layout":peaks,"panel":peaks,"selection":peaks,"cart":peaks,"build":peaks,"execution":peaks},
        "memory_ceiling_bytes":134217728,"aggregate_peak_bytes":262144})
}

#[test]
fn ac_web_11_review_worker_peaks() {
    let mut valid = shell_fixture();
    valid["worker_peaks_bytes"]["build"]["shell"] = json!(131072);
    valid["aggregate_peak_bytes"] = json!(327680);
    validate_shell(&valid);
    let reject = |bad| assert!(std::panic::catch_unwind(|| validate_shell(&bad)).is_err());
    for phase in ["layout", "panel", "selection", "cart", "build", "execution"] {
        let mut bad = valid.clone();
        bad["worker_peaks_bytes"].as_object_mut().unwrap().remove(phase);
        reject(bad);
        for role in ["build", "execution", "state", "shell"] {
            let mut bad = valid.clone();
            let sample = &mut bad["worker_peaks_bytes"][phase];
            sample.as_object_mut().unwrap().remove(role);
            reject(bad.clone());
            bad["worker_peaks_bytes"][phase][role] = json!(0);
            reject(bad);
        }
    }
    valid["aggregate_peak_bytes"] = json!(65536);
    reject(valid);
}

#[test]
fn ac_web_11_review_informational_timings() {
    let valid = shell_fixture();
    validate_shell(&valid);
    for key in ["informational", "download", "shell_readiness", "queue_wait", "paint"] {
        let mut bad = valid.clone();
        let settings = &mut bad["latency"]["demos"]["settings"];
        let parent = if key == "informational" {
            settings
        } else {
            &mut settings["informational"]
        };
        parent.as_object_mut().unwrap().remove(key).unwrap();
        assert!(std::panic::catch_unwind(|| validate_shell(&bad)).is_err(), "{key}");
    }
}

#[test]
fn ac_web_11_reject_incomplete_fresh_starts() {
    let mut bad = shell_fixture();
    bad["latency"]["demos"]["settings"]["first_after_start"]["starts"] = json!(1);
    assert!(std::panic::catch_unwind(|| validate_shell(&bad)).is_err());
}

#[test]
fn ac_web_11_reject_incomplete_machine_metadata() {
    let valid = shell_fixture();
    for key in ["cpu", "os", "arch", "chromium"] {
        for value in [Value::Null, json!(""), json!(" ")] {
            let mut bad = valid.clone();
            bad["latency"][key] = value;
            assert!(std::panic::catch_unwind(|| validate_shell(&bad)).is_err(), "{key}");
        }
    }
}

#[test]
fn ac_web_11_reject_incomplete_publication() {
    let valid = shell_fixture();
    validate_shell(&valid);
    for key in valid.as_object().unwrap().keys() {
        let mut bad = valid.clone();
        bad.as_object_mut().unwrap().remove(key);
        assert!(std::panic::catch_unwind(|| validate_shell(&bad)).is_err());
        bad[key] = Value::Null;
        assert!(std::panic::catch_unwind(|| validate_shell(&bad)).is_err());
    }
}

fn contents(dir: &Path) -> std::collections::BTreeMap<std::ffi::OsString, Vec<u8>> {
    site::files(dir)
        .into_iter()
        .map(|(name, bytes)| (name.into(), bytes))
        .collect()
}

#[test]
fn ac_web_01_p7b_g8_8_refuses_mutation_and_preserves_previous_release() {
    let _binary = super::velme_binary();
    let root = super::workspace_root().expect("workspace");
    let scratch = tempfile::tempdir().expect("scratch");
    let dir = scratch.path();
    let stage = dir.join("stage");
    let published = dir.join("browser-release");
    fixture(dir, MEMORY, STACK);
    let (_, mut reports) = stage_release(&root, dir, &stage);
    // AC-WEB-11: finish must reject a skipped shell gate before writing any files.
    let failure = std::panic::catch_unwind(|| reports.finish(&stage, &published)).unwrap_err();
    assert!(
        failure
            .downcast_ref::<String>()
            .is_some_and(|s| s.contains("missing shell evidence"))
    );
    reports.record_shell(&stage, shell_fixture());
    let verified = contents(&stage);
    let write_assets = |generation: &Path| {
        for name in ASSETS {
            fs::write(generation.join(name), &verified[std::ffi::OsStr::new(name)]).expect("verified bytes");
        }
    };
    publish(dir, |generation| {
        for name in ASSETS {
            fs::write(generation.join(name), b"previous").expect("previous release");
        }
    });
    let previous = contents(&published);
    for key in verified.keys() {
        let name = key.to_str().expect("asset name");
        let path = stage.join(name);
        let mut changed = fs::read(&path).expect("staged bytes");
        changed.push(b' '); // Even a semantically equivalent JSON report must fail.
        fs::write(&path, changed).expect("tamper after verification");
        let failure = std::panic::catch_unwind(|| {
            publish(dir, |generation| {
                write_assets(generation);
                reports.finish(&stage, generation);
            });
        })
        .expect_err("changed stage published");
        assert!(failure.downcast_ref::<String>().is_some_and(|s| s.contains(name)));
        assert_eq!(contents(&published), previous);
        fs::write(path, &verified[std::ffi::OsStr::new(name)]).expect("restore fixture");
    }
    for name in ASSETS {
        let failure = std::panic::catch_unwind(|| {
            publish(dir, |generation| {
                write_assets(generation);
                fs::write(generation.join(name), "changed").expect("tamper with generation");
                reports.finish(&stage, generation);
            });
        })
        .expect_err("changed generation published");
        assert!(failure.downcast_ref::<String>().is_some_and(|s| s.contains(name)));
        assert_eq!(contents(&published), previous);
    }
    for _ in 0..2 {
        publish(dir, |generation| {
            write_assets(generation);
            reports.finish(&stage, generation);
            p7b_g8_3_production_worker(&root, generation);
        });
        assert_eq!(contents(&published), verified);
    }
}

#[test]
fn ac_web_01_p7b_g8_8_rejects_incomplete_or_unexpected_generation() {
    let _binary = super::velme_binary();
    let root = super::workspace_root().expect("workspace");
    let scratch = tempfile::tempdir().expect("scratch");
    let dir = scratch.path();
    let stage = dir.join("stage");
    fixture(dir, MEMORY, STACK);
    let (_, mut reports) = stage_release(&root, dir, &stage);
    reports.record_shell(&stage, shell_fixture());
    for (case, reason) in [
        ("missing", "release file count"),
        ("extra", "release file count"),
        ("directory", "expected regular asset"),
    ] {
        let failure = std::panic::catch_unwind(|| {
            publish(dir, |generation| {
                for name in ASSETS {
                    if name == "worker.mjs" && case != "extra" {
                        if case == "directory" {
                            fs::create_dir(generation.join(name)).expect("directory in place of asset");
                        }
                        continue;
                    }
                    fs::copy(stage.join(name), generation.join(name)).expect("asset");
                }
                if case == "extra" {
                    fs::write(generation.join("parity-worker.mjs"), "driver").expect("extra file");
                }
                reports.finish(&stage, generation);
            });
        })
        .expect_err("invalid generation published");
        assert!(failure.downcast_ref::<String>().is_some_and(|s| s.contains(reason)));
        assert!(!dir.join("browser-release").exists());
    }
}

#[test]
fn ac_web_01_p7b_g8_8_fallback_restores_previous_release_on_rename_failure() {
    let target = tempfile::tempdir().expect("target");
    let published = target.path().join("browser-release");
    fs::create_dir(&published).expect("previous release");
    fs::write(published.join("manifest.json"), "previous").expect("manifest");
    let previous = contents(&published);
    let private = tempfile::tempdir_in(target.path()).expect("private release");
    let missing = private.path().join("missing");
    let failure =
        std::panic::catch_unwind(|| replace_by_rename(private, &missing, &published)).expect_err("missing generation");
    assert!(
        failure
            .downcast_ref::<String>()
            .is_some_and(|s| s.contains("publish verified release"))
    );
    assert_eq!(contents(&published), previous);
    let private = tempfile::tempdir_in(target.path()).expect("private release");
    let generation = private.path().join("generation");
    fs::create_dir(&generation).expect("generation");
    fs::write(generation.join("manifest.json"), "new").expect("manifest");
    replace_by_rename(private, &generation, &published);
    assert_eq!(fs::read(published.join("manifest.json")).expect("published"), b"new");
}

#[test]
fn rejects_tampered_release_digest() {
    let root = super::workspace_root().expect("workspace");
    let scratch = tempfile::tempdir().expect("scratch");
    let dir = scratch.path();
    for name in ASSETS {
        fs::write(dir.join(name), name).expect("asset");
    }
    let mut value = manifest(&root, dir);
    let path = dir.join("manifest.json");
    write(&path, &value);
    assert!(verify(&root, dir));
    let mut empty = value.clone();
    empty["gallery"] = json!([]);
    write(&path, &empty);
    assert!(!verify(&root, dir));
    value["sha256"]["worker.mjs"] = json!("tampered");
    write(&path, &value);
    assert!(!verify(&root, dir));
}

#[test]
fn tampered_glue_fails_before_browser_launch() {
    let root = super::workspace_root().expect("workspace");
    let scratch = tempfile::tempdir().expect("scratch");
    let dir = scratch.path();
    for name in ASSETS {
        fs::write(dir.join(name), name).expect("asset");
    }
    write(&dir.join("manifest.json"), &manifest(&root, dir));
    fs::write(dir.join("velme_web.js"), "changed").expect("tamper glue");
    let error = super::parity::run_harness(
        Command::new("node")
            .current_dir(root)
            .arg("tests/browser/parity.mjs")
            .arg(dir)
            .arg("unused")
            .arg(dir),
        std::time::Duration::from_secs(30),
    )
    .expect_err("must reject tampered glue");
    assert!(
        error.to_string().contains("release digest mismatch: velme_web.js"),
        "{error}"
    );
}

#[test]
fn ac_rel_11_professional_example_pages_and_locked_gallery() {
    let root = super::workspace_root().expect("workspace");
    super::parity::check(&root, true);
    let binary = super::velme_binary();
    super::parity::run_harness(
        Command::new("node")
            .current_dir(root.join("website"))
            .args(["--test", "scripts/guide.test.mjs"]),
        std::time::Duration::from_secs(240),
    )
    .expect("checked professional example pages");
    drop(binary);
    p7b_g8_r4_failing_gallery_example_blocks_publication();
}

#[test]
fn p7b_g8_r4_failing_gallery_example_blocks_publication() {
    // gate-p8 review 4: AC-REL-11 also invokes this regression.
    static FIXTURE: std::sync::Once = std::sync::Once::new();
    FIXTURE.call_once(check_failing_gallery);
}

fn check_failing_gallery() {
    let _binary = super::velme_binary();
    let root = super::workspace_root().expect("workspace");
    let target = tempfile::tempdir().expect("target");
    let old = target.path().join("browser-release");
    fs::create_dir(&old).expect("previous release");
    fs::write(old.join("manifest.json"), b"{}").expect("previous manifest");
    let before = contents(&old);
    let fixture = tempfile::tempdir_in(target.path()).expect("gallery fixture");
    let dir = &fixture.path().join("failing-gallery");
    super::parity::run_harness(
        Command::new(super::parity::native_driver(&root))
            .env("VELME_DOSSIER", fixture.path())
            .args(["--exact", "browser_adapter::parity::p7b_g8_r4_failing_gallery_fixture"]),
        std::time::Duration::from_secs(30),
    )
    .expect("failing gallery fixture");

    let mut gallery = read(&root.join("tests/browser/gallery.json"));
    let mut pins = json!({});
    for name in [BEGINNER_SOURCE, "velme.lock"] {
        pins[format!("examples/beginner/{name}")] = json!(digest(&dir.join(name)));
    }
    for entry in fs::read_dir(dir.join(".velme/artifacts")).expect("closure") {
        let file = entry.expect("artifact");
        let name = file.file_name().into_string().expect("artifact name");
        pins[format!("examples/beginner/.velme/artifacts/{name}")] = json!(digest(&file.path()));
    }

    let beginner = gallery
        .as_array_mut()
        .expect("gallery")
        .iter_mut()
        .find(|pin| pin["source"] == format!("examples/beginner/{BEGINNER_SOURCE}"))
        .expect("beginner pin");
    beginner["sha256"] = pins;
    let failure = std::panic::catch_unwind(|| {
        publish(target.path(), |stage| {
            write(&stage.join("manifest.json"), &json!({"gallery":gallery}));
            check_gallery(stage, dir);
        });
    })
    .expect_err("example must block release");
    let message = failure.downcast_ref::<String>().expect("verification failure");
    assert!(
        message.contains("locked gallery example verification") && message.contains("VL0502"),
        "{message}"
    );
    assert_eq!(contents(&old), before);
}

#[test]
fn ac_web_01_p7b_g8_8_invalid_gallery_preserves_previous_manifest() {
    let _binary = super::velme_binary();
    let root = super::workspace_root().expect("workspace");
    let target = tempfile::tempdir().expect("target");
    let old = target.path().join("browser-release");
    fs::create_dir(&old).expect("previous release");
    write(&old.join("manifest.json"), &json!({}));
    let gallery = read(&root.join("tests/browser/gallery.json"));
    let mut frame = Vec::new();
    for section in [
        json!({"goal":"Main","artifacts":[]}).to_string().into_bytes(),
        fs::read(root.join("examples/beginner/double_then_add_one.velme")).expect("source"),
        fs::read(root.join("examples/beginner/velme.lock")).expect("lock"),
        vec![],
        br#"{"x":4}"#.to_vec(),
    ] {
        frame.extend(u32::try_from(section.len()).expect("length").to_le_bytes());
        frame.extend(section);
    }
    for name in ["gallery", "gallery-trace"] {
        fs::write(target.path().join(format!("{name}.frame")), &frame).expect("frame");
    }
    let failure = std::panic::catch_unwind(|| {
        publish(target.path(), |stage| {
            write(&stage.join("manifest.json"), &json!({"gallery":gallery}));
            check_gallery(stage, target.path());
        });
    })
    .expect_err("missing artifacts");
    assert!(
        failure
            .downcast_ref::<String>()
            .is_some_and(|s| s.contains("gallery closure"))
    );
    assert_eq!(fs::read(old.join("manifest.json")).expect("previous manifest"), b"{}");
}

#[test]
fn enclosing_repository_is_not_the_compiler_revision() {
    let root = super::workspace_root().expect("workspace");
    assert_eq!(compiler_revision(&root.join("xtask")), "unversioned");
}

/// Verify release evidence binding, dynamic page CSP vs zero-network Worker CSP,
/// and hard refusal of fixture-marked evidence on the publication path (AC-SEC-21, R-SEC-22).
pub(super) fn check_evidence_publication_guards(root: &Path) {
    let _binary = super::velme_binary();
    let scratch = tempfile::tempdir().expect("evidence guard scratch");
    let dir = scratch.path();
    fixture(dir, MEMORY, STACK);
    let stage = dir.join("stage-none");
    let (id, reports) = stage_release_with_evidence(root, dir, &stage, &evidence::EvidenceInput::None);
    assert!(reports.publishable);
    assert!(
        reports.manifest["providers"]["tuples"]
            .as_array()
            .expect("tuples")
            .is_empty(),
        "no evidence must hide every tuple"
    );
    let headers_none = fs::read_to_string(stage.join("site/_headers")).expect("headers");
    assert!(headers_none.contains("connect-src 'self';"));
    assert!(!headers_none.contains("api.anthropic.com"));
    assert!(!headers_none.contains("api.openai.com"));

    let controller_name = reports.manifest["controller"].as_str().expect("controller");
    let digests = evidence::ReleaseDigests {
        release_id: &id,
        glue: reports.manifest["sha256"][ASSETS[1]].as_str().expect("glue"),
        worker: reports.manifest["sha256"][ASSETS[2]].as_str().expect("worker"),
        controller: reports.manifest["sha256"][controller_name]
            .as_str()
            .expect("controller digest"),
    };

    // 1. Publication path refuses fixture-marked evidence file before staging or overwriting prior release.
    let fixture_doc = evidence::fixture_document(digests, &["anthropic-messages-haiku-5-5"]);
    let fixture_file = dir.join("fixture-evidence.json");
    write(&fixture_file, &fixture_doc);
    let published = dir.join("browser-release");
    fs::create_dir(&published).expect("previous release");
    fs::write(published.join("manifest.json"), b"previous").expect("previous manifest");
    let before = contents(&published);
    let failure = std::panic::catch_unwind(|| {
        publish(dir, |_generation| {
            let bad_stage = dir.join("stage-fixture-publish");
            stage_release_with_evidence(root, dir, &bad_stage, &evidence::EvidenceInput::Publish(&fixture_file));
        });
    })
    .expect_err("fixture evidence must fail publication");
    let msg = failure
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| failure.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(msg.contains("fixture evidence cannot be published"), "{msg}");
    assert_eq!(contents(&published), before, "previous release altered");

    // 2. Reports staged with EvidenceInput::Fixture cannot be finished/published either.
    fixture(dir, MEMORY, STACK);
    let fixture_stage = dir.join("stage-fixture-only");
    let (_, fixture_reports) = stage_release_with_evidence(
        root,
        dir,
        &fixture_stage,
        &evidence::EvidenceInput::Fixture(fixture_doc.clone()),
    );
    assert!(!fixture_reports.publishable);
    let gen_dir = dir.join("gen-refused");
    fs::create_dir(&gen_dir).expect("gen");
    let finish_err = std::panic::catch_unwind(|| fixture_reports.finish(&fixture_stage, &gen_dir))
        .expect_err("fixture Reports::finish must panic");
    assert!(
        finish_err
            .downcast_ref::<&str>()
            .is_some_and(|s| s.contains("refusing to publish fixture-evidenced release"))
    );

    // 3. Valid non-fixture evidence enables ONLY matching tuples and adds ONLY their origins to page connect-src;
    //    Worker CSP always keeps connect-src 'none'.
    fixture(dir, MEMORY, STACK);
    let mut real_doc = fixture_doc.clone();
    real_doc["entries"][0]["fixture"] = json!(false);
    let real_file = dir.join("real-evidence.json");
    write(&real_file, &real_doc);
    let real_stage = dir.join("stage-real");
    let (_, real_reports) =
        stage_release_with_evidence(root, dir, &real_stage, &evidence::EvidenceInput::Publish(&real_file));
    assert!(real_reports.publishable);
    let original = fs::read(&real_file).expect("original evidence");
    assert_eq!(real_reports.site[evidence::FILE], original);
    assert_eq!(real_reports.manifest["sha256"][evidence::FILE], digest(&real_file));
    // P8e review 2. A real publication must not leak evidence into alternate fixtures.
    for input in [
        evidence::EvidenceInput::None,
        evidence::EvidenceInput::Fixture(fixture_doc),
    ] {
        let alternate = tempfile::tempdir_in(dir).expect("alternate site");
        let (manifest, _) = site::restage_with_evidence(&real_stage.join("site"), alternate.path(), &input);
        assert!(!alternate.path().join(evidence::FILE).exists());
        assert!(manifest["sha256"].get(evidence::FILE).is_none());
        assert!(
            !fs::read_to_string(alternate.path().join("_headers"))
                .expect("rules")
                .contains(evidence::FILE)
        );
        if matches!(input, evidence::EvidenceInput::None) {
            assert_eq!(manifest["providers"]["tuples"], json!([]));
        }
    }
    let tuples = real_reports.manifest["providers"]["tuples"].as_array().expect("tuples");
    assert_eq!(tuples.len(), 1);
    assert_eq!(tuples[0]["id"], "anthropic-messages-haiku-5-5");
    assert_eq!(tuples[0]["evidence"]["page_origin"], "http://127.0.0.1:0");
    assert_eq!(tuples[0]["evidence"]["access_control_allow_origin"], "*");
    // C2: size.json records every tuple's enabled/hidden status and reason.
    let size_tuples = real_reports.sizes["provider_tuples"]
        .as_array()
        .expect("provider_tuples in size.json");
    assert_eq!(size_tuples.len(), evidence::TUPLES.len());
    assert_eq!(
        size_tuples[0],
        json!({"id": "anthropic-messages-haiku-5-5", "status": "enabled", "reason": "ok"})
    );
    for hidden in &size_tuples[1..] {
        assert_eq!(hidden["status"], "hidden");
        assert_eq!(hidden["reason"], "tuple");
    }
    let headers_haiku = fs::read_to_string(real_stage.join("site/_headers")).expect("headers");
    assert!(headers_haiku.contains("connect-src 'self' https://api.anthropic.com;"));
    assert!(!headers_haiku.contains("https://api.openai.com"));
    assert!(headers_haiku.contains("script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'"));

    // 4. Mismatched release_id / glue / worker / controller, bad page_origin / allow_origin,
    //    or failed preflight/generation/cap hides the tuple with the specific reason; Publish fails on zero resolved.
    for (mutate, expected_reason) in [
        (
            Box::new(|d: &mut Value| d["entries"][0]["assets"]["release_id"] = json!("0".repeat(64)))
                as Box<dyn Fn(&mut Value)>,
            "digest",
        ),
        (
            Box::new(|d: &mut Value| d["entries"][0]["assets"]["glue"] = json!("0".repeat(64))),
            "digest",
        ),
        (
            Box::new(|d: &mut Value| d["entries"][0]["assets"]["worker"] = json!("0".repeat(64))),
            "digest",
        ),
        (
            Box::new(|d: &mut Value| d["entries"][0]["assets"]["controller"] = json!("0".repeat(64))),
            "digest",
        ),
        (
            Box::new(|d: &mut Value| d["entries"][0]["page_origin"] = json!("")),
            "page_origin",
        ),
        (
            Box::new(|d: &mut Value| d["entries"][0]["preflight"]["ok"] = json!(false)),
            "preflight",
        ),
        (
            Box::new(|d: &mut Value| {
                d["entries"][0]["preflight"]["access_control_allow_origin"] = json!("https://other.invalid")
            }),
            "preflight",
        ),
        (
            Box::new(|d: &mut Value| d["entries"][0]["generation"]["ok"] = json!(false)),
            "generation",
        ),
        (
            Box::new(|d: &mut Value| d["entries"][0]["generation"]["output_tokens_cap"] = json!(4097)),
            "cap",
        ),
    ] {
        let mut bad = real_doc.clone();
        mutate(&mut bad);
        let resolved = evidence::resolve(&evidence::EvidenceInput::Fixture(bad.clone()), digests);
        assert!(
            resolved.manifest_section["tuples"]
                .as_array()
                .expect("tuples")
                .is_empty()
        );
        assert!(resolved.origins.is_empty());
        assert_eq!(resolved.tuple_report[0].status, "hidden");
        assert_eq!(resolved.tuple_report[0].reason, expected_reason);

        // C2: in Publish mode, zero resolved tuples must fail rather than silently publishing none.
        let bad_file = dir.join(format!("stale-{expected_reason}.json"));
        write(&bad_file, &bad);
        let err = std::panic::catch_unwind(|| evidence::resolve(&evidence::EvidenceInput::Publish(&bad_file), digests))
            .expect_err("Publish with zero resolved tuples must fail");
        let msg = err
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| err.downcast_ref::<&str>().copied())
            .unwrap_or("");
        assert!(msg.contains("resolved zero enabled tuples"), "{msg}");
        assert!(msg.contains(expected_reason), "{msg}");
    }

    // 5. Minor: an entry missing the boolean `fixture` field fails closed with a distinct message.
    let mut missing_fixture = real_doc;
    missing_fixture["entries"][0]
        .as_object_mut()
        .expect("entry object")
        .remove("fixture");
    let missing_file = dir.join("missing-fixture.json");
    write(&missing_file, &missing_fixture);
    let err = std::panic::catch_unwind(|| evidence::resolve(&evidence::EvidenceInput::Publish(&missing_file), digests))
        .expect_err("entry without fixture field must fail closed");
    let msg = err
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| err.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(msg.contains("missing boolean `fixture` field"), "{msg}");
    assert!(!msg.contains("fixture evidence cannot be published"), "{msg}");
}

#[test]
fn p7p2a_c1_no_local_paths_rejects_home_prefixes() {
    check_no_local_paths("velme_web_bg.wasm", b"cargo/registry/src/ok.rs velme/crates/lib.rs");
    for bad in [
        b"prefix /Users/alice/.cargo/registry/foo.rs".as_slice(),
        b"prefix /home/bob/velme/crates/lib.rs".as_slice(),
    ] {
        let err = std::panic::catch_unwind(|| check_no_local_paths("velme_web_bg.wasm", bad))
            .expect_err("local path must fail gate");
        let msg = err
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| err.downcast_ref::<&str>().copied())
            .unwrap_or("");
        assert!(msg.contains("embeds local absolute path"), "{msg}");
    }
}

#[test]
fn p7p2a_c2_publish_reports_tuples_and_minor_missing_fixture_fails_closed() {
    check_evidence_publication_guards(&super::workspace_root().expect("workspace"));
}

#[test]
fn publication_requires_every_shell_record() {
    let valid = shell_fixture();
    validate_shell(&valid);
    for (path, key) in [
        ("/latency/demos", "settings"),
        ("/latency/demos", "layout"),
        ("/latency/demos", "panel"),
        ("/latency/demos", "selection"),
        ("/measured", "events"),
        ("/measured", "layout"),
        ("/measured", "panel"),
        ("/measured", "selection"),
        ("/worker_peaks_bytes", "layout"),
        ("/worker_peaks_bytes", "panel"),
        ("/worker_peaks_bytes", "selection"),
    ] {
        let mut bad = valid.clone();
        bad.pointer_mut(path)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(key)
            .unwrap();
        assert!(
            std::panic::catch_unwind(|| validate_shell(&bad)).is_err(),
            "{path}/{key}"
        );
    }
}
