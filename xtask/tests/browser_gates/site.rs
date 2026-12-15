//! Deploy only the site subtree of a verified G8 generation (R-WEB-02).
use super::{ASSETS, digest, write};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt::Write, fs, path::Path, process::Command};

pub(super) type Tree = BTreeMap<String, Vec<u8>>;

const PAGE: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self'; worker-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'";
const WORKER: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'";

pub(super) fn gzip(path: &Path) -> usize {
    let compressed = Command::new("gzip")
        .args(["-n", "-9", "-c"])
        .arg(path)
        .output()
        .expect("gzip");
    assert!(compressed.status.success() && !compressed.stdout.is_empty());
    compressed.stdout.len()
}

pub(super) fn files(dir: &Path) -> Tree {
    let mut tree = Tree::new();
    assert!(dir.symlink_metadata().expect("release directory").is_dir());
    for entry in fs::read_dir(dir).expect("release tree") {
        let entry = entry.expect("entry");
        let name = entry.file_name().into_string().expect("asset name");
        let kind = entry.file_type().expect("file type");
        if kind.is_dir() {
            let children = files(&entry.path());
            assert!(!children.is_empty(), "empty release directory {name}");
            for (child, bytes) in children {
                tree.insert(format!("{name}/{child}"), bytes);
            }
        } else {
            assert!(kind.is_file(), "irregular asset {name}");
            tree.insert(name, fs::read(entry.path()).expect("asset bytes"));
        }
    }
    tree
}

pub(super) fn copy(tree: &Tree, generation: &Path) {
    let site = generation.join("site");
    fs::create_dir(&site).expect("private site");
    for (name, bytes) in tree {
        let path = site.join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("site directories");
        fs::write(path, bytes).expect("verified asset");
    }
}

pub(super) fn verify(expected: &Tree, dir: &Path) {
    let actual = files(&dir.join("site"));
    assert_eq!(expected.keys().collect::<Vec<_>>(), actual.keys().collect::<Vec<_>>());
    for (name, bytes) in expected {
        assert!(actual[name] == *bytes, "release digest mismatch: site/{name}");
    }
}

fn headers(immutable: &[String], worker: &str) -> String {
    const MAX_RULES: usize = 100;
    const MAX_RULE_CHARS: usize = 2000;
    assert!(immutable.len() < MAX_RULES, "Pages rule count");
    let mut rules = format!("/*\n  Cache-Control: no-cache\n  Content-Security-Policy: {PAGE}\n");
    assert!(rules.len() <= MAX_RULE_CHARS, "Pages rule length");
    for name in immutable {
        assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._/".contains(&b)));
        let start = rules.len();
        writeln!(
            rules,
            "/{name}\n  ! Cache-Control\n  Cache-Control: public, max-age=31536000, immutable"
        )
        .expect("immutable asset");
        if name == worker {
            writeln!(
                rules,
                "  ! Content-Security-Policy\n  Content-Security-Policy: {WORKER}"
            )
            .expect("Worker CSP");
        }
        assert!(rules.len() - start <= MAX_RULE_CHARS, "Pages rule length");
    }
    rules
}

pub(super) fn build(root: &Path, stage: &Path, manifest: &mut Value, glue_source: &str) -> (Tree, usize) {
    let dir = stage.join("site");
    let id = manifest["release_id"].as_str().expect("id");
    let hash = |name: &str| manifest["sha256"][name].as_str().expect("runtime digest");
    let base = format!("releases/{id}");
    let runtime = [
        format!("{base}/{}", ASSETS[0]),
        format!("{base}/velme_web-{}.js", hash(ASSETS[1])),
        format!("{base}/worker-{}.mjs", hash(ASSETS[2])),
    ];
    let pin = json!({
        "id":id, "glue":hash(ASSETS[1]), "worker":hash(ASSETS[2]),
        "workerSource":digest(&root.join("crates/velme-web/worker.mjs")), "glueSource":glue_source,
    });
    // Vite 8 locks the whole project. Each gate owns a fresh stage and never writes site/dist.
    super::output(
        Command::new("npm")
            .current_dir(root.join("site"))
            .env("VELME_RUNTIME", pin.to_string())
            .args(["run", "build", "--", "--bypass-lock", "--outDir"])
            .arg(&dir),
    );

    // The verified gallery closure uses the same immutable namespace as the UI.
    for project in manifest["gallery"].as_array().expect("gallery") {
        for (path, hash) in project["sha256"].as_object().expect("gallery files") {
            let hash = hash.as_str().expect("gallery digest");
            let asset = dir.join(format!("assets/gallery-{hash}.txt"));
            fs::copy(root.join(path), &asset).expect("gallery asset");
            assert_eq!(digest(&asset), hash, "gallery changed while staging");
        }
    }
    let error = dir.join("404.html");
    fs::write(&error, "<!doctype html><title>Not found</title><p>Not found</p>").expect("inert error page");
    let mut other = gzip(&error);
    let mut controller = None;
    let mut names = Vec::new();
    for name in files(&dir).into_keys() {
        if name == "index.html" || name == "404.html" {
            continue;
        }
        if name.starts_with("assets/controller-") && name.ends_with(".js") {
            assert!(controller.replace(name.clone()).is_none());
            manifest["typescript_adapter"] = json!(gzip(&dir.join(&name)));
        } else {
            assert!(name.starts_with("assets/"));
            other += gzip(&dir.join(&name));
        }
        names.push(name);
    }
    let entry = controller.expect("one controller");
    let bootstrap = dir.join("index.html");
    let html = fs::read_to_string(&bootstrap).expect("bootstrap");
    let src = format!("src=\"/{entry}\"");
    assert_eq!(html.matches(&src).count(), 1);
    assert_eq!(html.matches("<script").count(), 1, "each executable entry needs SRI");
    let controller = fs::read(dir.join(&entry)).expect("controller");
    let integrity = STANDARD.encode(Sha256::digest(controller));
    manifest["controller"] = json!(entry);
    fs::create_dir_all(dir.join(&base)).expect("runtime root");
    for (asset, name) in ASSETS.into_iter().zip(&runtime) {
        fs::copy(stage.join(asset), dir.join(name)).expect("pinned runtime");
        assert_eq!(manifest["sha256"][asset], digest(&dir.join(name)));
        names.push(name.clone());
    }
    fs::write(dir.join("_headers"), headers(&names, &runtime[2])).expect("Pages rules");
    names.extend(["404.html".into(), "_headers".into()]);
    for name in names {
        manifest["sha256"][&name] = json!(digest(&dir.join(&name)));
    }
    // Only the outer publication record can bind both final files without a cycle (D-300).
    let deployment = dir.join("manifest.json");
    write(&deployment, manifest);
    let pin = digest(&deployment);
    let attributes = format!("integrity=\"sha256-{integrity}\" data-manifest-sha256=\"{pin}\" {src}");
    fs::write(&bootstrap, html.replace(&src, &attributes)).expect("pin deployment");
    manifest["sha256"]["manifest.json"] = json!(pin);
    manifest["sha256"]["index.html"] = json!(digest(&bootstrap));
    (files(&dir), other + gzip(&bootstrap))
}

#[test]
fn ac_sec_22_pages_counts_the_catch_all() {
    let mut names: Vec<_> = (0..99).map(|i| format!("assets/{i}.js")).collect();
    let accepted = headers(&names, "assets/0.js");
    assert_eq!(accepted.lines().filter(|line| line.starts_with('/')).count(), 100);
    names.push("extra.js".into());
    let error = std::panic::catch_unwind(|| headers(&names, "assets/0.js")).expect_err("101 rules");
    assert_eq!(error.downcast_ref::<&str>(), Some(&"Pages rule count"));
}

#[test]
fn ac_sec_22_pages_counts_the_entire_exception() {
    let overhead = headers(&["x".into()], "x").len() - headers(&[], "x").len() - 1;
    let mut name = "x".repeat(2000 - overhead);
    headers(std::slice::from_ref(&name), &name);
    name.push('x');
    let error = std::panic::catch_unwind(|| headers(std::slice::from_ref(&name), &name)).expect_err("2001 characters");
    assert_eq!(error.downcast_ref::<&str>(), Some(&"Pages rule length"));
}

#[test]
fn ac_sec_22_pages_enforcement_controls() {
    use std::time::Duration;
    let root = crate::workspace_root().expect("workspace");
    let temp = tempfile::tempdir().expect("header fixture");
    let dir = temp.path();
    let hash = format!("{:x}", sha2::Sha256::digest(b"void 0;"));
    let worker = format!("releases/{hash}/worker-{hash}.mjs");
    let names = vec![worker.clone()];
    fs::create_dir_all(dir.join(format!("releases/{hash}"))).expect("fixture");
    fs::write(dir.join(&worker), b"void 0;").expect("worker");
    fs::write(dir.join("index.html"), "<!doctype html><body></body>").expect("page");
    fs::write(dir.join("404.html"), "<!doctype html><title>Not found</title>").expect("404");
    fs::write(dir.join("_headers"), headers(&names, &worker)).expect("headers");
    let mut manifest = json!({"release_id":hash, "sha256":{"worker.mjs":hash}});
    for name in names.into_iter().chain(["404.html".into(), "_headers".into()]) {
        manifest["sha256"][&name] = json!(digest(&dir.join(&name)));
    }
    write(&dir.join("manifest.json"), &manifest);
    crate::parity::run_harness(
        Command::new("node")
            .current_dir(root)
            .arg("tests/browser/pages-controls.mjs")
            .arg(dir),
        Duration::from_secs(45),
    )
    .expect("Pages negative controls");
}
