//! Release assets and the locked input consumed by both parity runners.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

use super::output;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const ASSETS: [&str; 3] = ["velme_web_bg.wasm", "velme_web.js", "worker.mjs"];
const LABEL: &str = "full-runtime size, info only";

pub(super) fn digest(path: &Path) -> String {
    let bytes = fs::read(path).expect("release or gallery file");
    assert!(!bytes.is_empty(), "empty {}", path.display());
    format!("{:x}", Sha256::digest(bytes))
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

fn manifest(root: &Path, dir: &Path) -> Value {
    let gallery = read(&root.join("tests/browser/gallery.json"));
    assert_eq!(gallery.as_array().expect("gallery").len(), 1);
    let pin = &gallery[0];
    assert_eq!(pin["source"], "examples/beginner/double_then_add_one.velme");
    assert_eq!(pin["lock"], "examples/beginner/velme.lock");
    assert_eq!(pin["goal"], "Main");
    assert_eq!(pin["input"], json!({"x":4}));
    let files = pin["sha256"].as_object().expect("pin digests");
    assert_eq!(files.len(), 5);
    for (path, hash) in files {
        assert_eq!(*hash, digest(&root.join(path)), "{path}");
    }
    let mut assets = json!({});
    for name in ASSETS {
        assets[name] = json!(digest(&dir.join(name)));
    }
    json!({"release_id":assets[ASSETS[0]], "compiler_revision":compiler_revision(root),
           "sha256":assets,"typescript_adapter":"absent-in-P7b","gallery":gallery})
}

fn verify(root: &Path, dir: &Path) -> bool {
    read(&dir.join("manifest.json")) == manifest(root, dir)
}

pub(super) fn publish(target: &Path, gate: impl FnOnce(&Path)) {
    let private = tempfile::tempdir_in(target).expect("private release");
    let published = target.join("browser-release");
    if published.exists() {
        fs::rename(&published, private.path().join("previous")).expect("retire stale release");
    }
    let stage = private.path().join("stage");
    fs::create_dir(&stage).expect("release stage");
    gate(&stage);
    fs::rename(stage, published).expect("publish verified release");
}

pub(super) fn p7b_g8_3_production_worker(root: &Path) {
    let release = root.join("target/browser-release");
    let manifest = read(&release.join("manifest.json"));
    let production = digest(&root.join("crates/velme-web/worker.mjs"));
    assert_eq!(manifest["sha256"]["worker.mjs"], production);
    assert_eq!(digest(&release.join("worker.mjs")), production);
    assert!(!release.join("parity-worker.mjs").exists());
    assert_ne!(production, digest(&root.join("tests/browser/worker.mjs")));
}

pub(super) fn copy_worker(root: &Path, dir: &Path) {
    fs::copy(root.join("crates/velme-web/worker.mjs"), dir.join("worker.mjs")).expect("production Worker entry");
}

pub(super) fn stage_release(root: &Path, dir: &Path, release: &Path, id: &str) {
    copy_worker(root, dir);
    let value = manifest(root, dir);
    assert_eq!(value["release_id"], id);
    for name in ASSETS {
        fs::copy(dir.join(name), release.join(name)).expect("release asset");
    }
    write(&release.join("manifest.json"), &value);
    assert!(verify(root, release), "release mismatch");

    let mut sizes = json!({});
    let mut total = 0;
    println!("{LABEL} (gzip -n -9, bytes)");
    for name in ASSETS {
        let compressed = Command::new("gzip")
            .args(["-n", "-9", "-c"])
            .arg(release.join(name))
            .output()
            .expect("gzip");
        assert!(compressed.status.success());
        let size = compressed.stdout.len();
        assert!(size > 0);
        sizes[name] = json!(size);
        total += size;
        println!("{name} {size}");
    }
    println!("total {total}");
    let report = json!({"label":LABEL,"gzip_bytes":sizes,"total":total});
    let path = release.join("size.json");
    write(&path, &report);
    assert_eq!(read(&path), report);
}

pub(super) fn check_gallery(stage: &Path, dir: &Path) {
    let pin = &read(&stage.join("manifest.json"))["gallery"][0];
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
        let mut files = json!({});
        for key in ["source", "lock"] {
            files[pin[key].as_str().expect("path")] = json!(format!("{:x}", Sha256::digest(section())));
        }
        assert!(section().is_empty());
        assert_eq!(serde_json::from_slice::<Value>(section()).expect("input"), pin["input"]);
        for artifact in header["artifacts"].as_array().expect("closure") {
            let hash = artifact.as_str().expect("artifact id").replace(':', "-");
            files[format!("examples/beginner/.velme/artifacts/{hash}.json")] =
                json!(format!("{:x}", Sha256::digest(section())));
        }
        assert_eq!(files, pin["sha256"], "gallery closure");
    }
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
fn invalid_gallery_closure_leaves_no_published_manifest() {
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
    assert!(!old.join("manifest.json").exists());
}

#[test]
fn enclosing_repository_is_not_the_compiler_revision() {
    let root = super::workspace_root().expect("workspace");
    assert_eq!(compiler_revision(&root.join("xtask")), "unversioned");
}
