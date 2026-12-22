//! Deploy only the site subtree of a verified G8 generation (R-WEB-02).
use super::{
    ASSETS, digest,
    evidence::{self, EvidenceInput, ReleaseDigests},
    write,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt::Write, fs, path::Path, process::Command};

pub(super) type Tree = BTreeMap<String, Vec<u8>>;

const WORKER: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'";

pub(super) fn page_csp(origins: &[String]) -> String {
    let mut connect = String::from("'self'");
    for origin in origins {
        assert!(
            origin.starts_with("https://")
                && origin
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":/.-".contains(&b)),
            "invalid CSP origin"
        );
        connect.push(' ');
        connect.push_str(origin);
    }
    format!(
        "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self'; worker-src 'self'; connect-src {connect}; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"
    )
}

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

fn headers(immutable: &[String], workers: &[&str], origins: &[String]) -> String {
    const MAX_RULES: usize = 100;
    const MAX_RULE_CHARS: usize = 2000;
    assert!(immutable.len() < MAX_RULES, "Pages rule count");
    let page = page_csp(origins);
    let mut rules = format!(
        "/*\n  Cache-Control: no-cache\n  X-Content-Type-Options: nosniff\n  Content-Security-Policy: {page}\n"
    );
    assert!(rules.len() <= MAX_RULE_CHARS, "Pages rule length");
    for name in immutable {
        assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._/".contains(&b)));
        let start = rules.len();
        writeln!(
            rules,
            "/{name}\n  ! Cache-Control\n  Cache-Control: public, max-age=31536000, immutable"
        )
        .expect("immutable asset");
        if workers.contains(&name.as_str()) {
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

/// Immutable release paths of [`ASSETS`], in order: each Worker entry and the state table carry their digest.
fn runtime_paths(base: &str, manifest: &Value) -> [String; 7] {
    let hash = |asset: &str| manifest["sha256"][asset].as_str().expect("runtime digest").to_owned();
    [
        format!("{base}/{}", ASSETS[0]),
        format!("{base}/velme_web-{}.js", hash(ASSETS[1])),
        format!("{base}/worker-{}.mjs", hash(ASSETS[2])),
        format!("{base}/state-worker-{}.mjs", hash(ASSETS[3])),
        format!("{base}/state-table-{}.json", hash(ASSETS[4])),
        format!("{base}/shell-worker-{}.mjs", hash(ASSETS[5])),
        format!("{base}/shell-table-{}.json", hash(ASSETS[6])),
    ]
}

/// The controller among the site's executable chunks, which must be exactly one `controller-*` and one `editor-*`
/// (D-309): a new lazily loaded chunk would run in the page without integrity, so it fails the gate.
pub(super) fn executable_chunks(names: &[String]) -> Result<String, String> {
    let scripts: Vec<&String> = names
        .iter()
        .filter(|name| name.ends_with(".js") || name.ends_with(".mjs"))
        .collect();
    let controllers: Vec<&&String> = scripts
        .iter()
        .filter(|name| name.starts_with("assets/controller-"))
        .collect();
    let editors = scripts.iter().filter(|name| name.starts_with("assets/editor-")).count();
    match controllers[..] {
        [controller] if editors == 1 && scripts.len() == 2 => Ok((*controller).clone()),
        _ => Err(format!(
            "site scripts must be exactly controller-* and editor-*, found {scripts:?}"
        )),
    }
}

/// D-305 Stage 1 incremental bytes of the in-tree binding and demo pane, which ship inside the controller (D-309):
/// they are built alone (`playground/vite.measure.mjs`, minified, Svelte left out) into a scratch directory that is never
/// deployed, and summed with `gzip -n -9`.
fn binding_bytes(root: &Path, stage: &Path, lane: &str) -> usize {
    let out = stage.with_file_name(format!(
        "{}-stage1-measure",
        stage.file_name().expect("stage name").to_string_lossy()
    ));
    let mut npx = crate::node_tool("npx");
    npx.env("VELME_MEASURE", lane)
        .current_dir(root.join("playground"))
        .args([
            "vite",
            "build",
            "--config",
            "vite.measure.mjs",
            "--bypass-lock",
            "--emptyOutDir",
            "--outDir",
        ])
        .arg(&out);
    for (key, _) in std::env::vars_os() {
        let upper = key.to_string_lossy().to_ascii_uppercase();
        if upper.ends_with("_API_KEY") || upper.starts_with("VELME_SECRET_") || upper == "VELME_PROVIDER_KEY" {
            npx.env_remove(key);
        }
    }
    super::output(&mut npx);
    let built = files(&out);
    let total = built
        .keys()
        .filter(|name| name.ends_with(".js"))
        .map(|name| gzip(&out.join(name)))
        .sum();
    assert!(
        if lane == "shell" {
            built.contains_key("shell.js")
        } else {
            built.contains_key("stage1.js") && built.contains_key("Demo.js")
        },
        "Stage 1 measurement build"
    );
    fs::remove_dir_all(&out).expect("Stage 1 measurement removed");
    total
}

pub(super) fn build(
    root: &Path,
    stage: &Path,
    manifest: &mut Value,
    glue_source: &str,
    evidence_input: &EvidenceInput<'_>,
) -> (Tree, usize, bool, Vec<Value>) {
    let dir = stage.join("site");
    let id = manifest["release_id"].as_str().expect("id").to_owned();
    let glue_hash = manifest["sha256"][ASSETS[1]]
        .as_str()
        .expect("runtime digest")
        .to_owned();
    let worker_hash = manifest["sha256"][ASSETS[2]]
        .as_str()
        .expect("runtime digest")
        .to_owned();
    let state_worker = manifest["sha256"][ASSETS[3]].as_str().expect("state Worker").to_owned();
    let state_table = manifest["sha256"][ASSETS[4]].as_str().expect("state table").to_owned();
    let base = format!("releases/{id}");
    let runtime = runtime_paths(&base, manifest);
    let pin = json!({
        "id":&id, "glue":&glue_hash, "worker":&worker_hash,
        "workerSource":digest(&root.join("crates/velme-web/worker.mjs")), "glueSource":glue_source,
        "stateWorker":&state_worker, "stateWorkerSource":digest(&root.join("crates/velme-web/state-worker.mjs")),
        "stateTable":&state_table,
        "shellWorker": manifest["sha256"][ASSETS[5]],
        "shellWorkerSource": super::hash(&root.join(ASSETS[5]), super::state::template(root, ASSETS[6]).as_bytes()),
        "shellTable": manifest["sha256"][ASSETS[6]],
    });
    // Vite 8 locks the whole project. Each gate owns a fresh stage and never writes playground/dist.
    let mut npm = crate::node_tool("npm");
    npm.current_dir(root.join("playground"))
        .env("VELME_RUNTIME", pin.to_string())
        .env_remove("VELME_PROVIDER_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .args(["run", "build", "--", "--bypass-lock", "--outDir"])
        .arg(&dir);
    for (key, _) in std::env::vars_os() {
        let upper = key.to_string_lossy().to_ascii_uppercase();
        if upper.ends_with("_API_KEY") || upper.starts_with("VELME_SECRET_") {
            npm.env_remove(key);
        }
    }
    super::output(&mut npm);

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
    let mut names = Vec::new();
    for name in files(&dir).into_keys() {
        if name == "index.html" || name == "404.html" {
            continue;
        }
        assert!(name.starts_with("assets/"));
        if name.starts_with("assets/controller-") && name.ends_with(".js") {
            manifest["typescript_adapter"] = json!(gzip(&dir.join(&name)));
        } else {
            other += gzip(&dir.join(&name));
        }
        names.push(name);
    }
    // F2, D-309: the controller is the only SRI-checked entry, so every executable chunk is either the controller or
    // the one lazily loaded editor chunk (Q-52); Stage 1 and the demo pane are bundled into the controller.
    let entry = executable_chunks(&names).expect("executable chunks");
    manifest["state_binding"] = json!(binding_bytes(root, stage, "stage1"));
    manifest["shell_binding"] = json!(binding_bytes(root, stage, "shell"));
    let bootstrap = dir.join("index.html");
    let html = fs::read_to_string(&bootstrap).expect("bootstrap");
    let src = format!("src=\"/{entry}\"");
    assert_eq!(html.matches(&src).count(), 1);
    assert_eq!(html.matches("<script").count(), 1, "each executable entry needs SRI");
    let controller_bytes = fs::read(dir.join(&entry)).expect("controller");
    let controller_digest = format!("{:x}", Sha256::digest(&controller_bytes));
    let integrity = STANDARD.encode(Sha256::digest(&controller_bytes));
    manifest["controller"] = json!(entry);

    let digests = ReleaseDigests {
        release_id: &id,
        glue: &glue_hash,
        worker: &worker_hash,
        controller: &controller_digest,
    };
    let resolved = evidence::resolve(evidence_input, digests);
    let tuple_report = resolved.tuple_report_json();
    manifest["providers"] = resolved.manifest_section;

    fs::create_dir_all(dir.join(&base)).expect("runtime root");
    for (asset, name) in ASSETS.into_iter().zip(&runtime) {
        fs::copy(stage.join(asset), dir.join(name)).expect("pinned runtime");
        assert_eq!(manifest["sha256"][asset], digest(&dir.join(name)));
        names.push(name.clone());
    }
    fs::write(
        dir.join("_headers"),
        headers(&names, &[&runtime[2], &runtime[3], &runtime[5]], &resolved.origins),
    )
    .expect("Pages rules");
    // Like the manifest this has a fixed path, so leave it under the revalidating catch-all.
    if let Some(bytes) = resolved.bytes {
        fs::write(dir.join(evidence::FILE), bytes).expect("stage original evidence");
        names.push(evidence::FILE.into());
    }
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
    (
        files(&dir),
        other + gzip(&bootstrap),
        resolved.publishable,
        tuple_report,
    )
}

/// Restage an already-built site tree with alternate provider evidence (for AC-SEC-21 gate checks
/// and non-publishable candidate probes), reusing the exact immutable WASM, glue, Worker and controller.
pub(crate) fn restage_with_evidence(
    source_site: &Path,
    dest_site: &Path,
    evidence_input: &EvidenceInput<'_>,
) -> (Value, bool) {
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(source_site.join("manifest.json")).expect("source manifest"))
            .expect("valid manifest");
    fs::create_dir_all(dest_site).expect("dest site");
    manifest["sha256"]
        .as_object_mut()
        .expect("asset digests")
        .remove(evidence::FILE);
    for (name, bytes) in files(source_site) {
        if matches!(
            name.as_str(),
            "_headers" | "manifest.json" | "index.html" | evidence::FILE
        ) {
            continue;
        }
        let path = dest_site.join(&name);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, bytes).expect("asset copy");
    }
    let id = manifest["release_id"].as_str().expect("id").to_owned();
    let glue = manifest["sha256"][ASSETS[1]].as_str().expect("glue").to_owned();
    let worker_hash = manifest["sha256"][ASSETS[2]].as_str().expect("worker").to_owned();
    let runtime = runtime_paths(&format!("releases/{id}"), &manifest);
    let entry = manifest["controller"].as_str().expect("controller").to_owned();
    let controller_digest = manifest["sha256"][&entry]
        .as_str()
        .expect("controller digest")
        .to_owned();
    let digests = ReleaseDigests {
        release_id: &id,
        glue: &glue,
        worker: &worker_hash,
        controller: &controller_digest,
    };
    let resolved = evidence::resolve(evidence_input, digests);
    manifest["providers"] = resolved.manifest_section;

    let immutable: Vec<String> = files(dest_site).into_keys().filter(|n| n != "404.html").collect();
    fs::write(
        dest_site.join("_headers"),
        headers(&immutable, &[&runtime[2], &runtime[3], &runtime[5]], &resolved.origins),
    )
    .expect("Pages rules");
    manifest["sha256"]["_headers"] = json!(digest(&dest_site.join("_headers")));
    let deployment = dest_site.join("manifest.json");
    write(&deployment, &manifest);
    let old_pin = digest(&source_site.join("manifest.json"));
    let new_pin = digest(&deployment);
    let html = fs::read_to_string(source_site.join("index.html")).expect("source bootstrap");
    assert!(html.contains(&old_pin), "source bootstrap missing manifest pin");
    fs::write(dest_site.join("index.html"), html.replace(&old_pin, &new_pin)).expect("repin bootstrap");
    (manifest, resolved.publishable)
}

#[test]
fn arch_f2_every_executable_chunk_is_the_controller_or_the_editor() {
    let names = |list: &[&str]| list.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
    let shipped = names(&["assets/controller-a.js", "assets/editor-b.js", "assets/index-c.css"]);
    assert_eq!(executable_chunks(&shipped), Ok("assets/controller-a.js".into()));
    // The old lazily loaded chunks, any new one, a missing editor or a second controller all fail the gate.
    for extra in [
        "assets/stage1-d.js",
        "assets/Demo-e.js",
        "assets/anything-f.js",
        "assets/w.mjs",
    ] {
        let mut more = shipped.clone();
        more.push(extra.into());
        assert!(executable_chunks(&more).is_err(), "{extra}");
    }
    assert!(executable_chunks(&names(&["assets/controller-a.js"])).is_err());
    assert!(executable_chunks(&names(&["assets/controller-a.js", "assets/controller-b.js"])).is_err());
}

#[test]
fn ac_sec_22_pages_counts_the_catch_all() {
    let mut names: Vec<_> = (0..99).map(|i| format!("assets/{i}.js")).collect();
    let accepted = headers(&names, &["assets/0.js"], &[]);
    assert_eq!(accepted.lines().filter(|line| line.starts_with('/')).count(), 100);
    names.push("extra.js".into());
    let error = std::panic::catch_unwind(|| headers(&names, &["assets/0.js"], &[])).expect_err("101 rules");
    assert_eq!(error.downcast_ref::<&str>(), Some(&"Pages rule count"));
}

#[test]
fn ac_sec_22_pages_counts_the_entire_exception() {
    let overhead = headers(&["x".into()], &["x"], &[]).len() - headers(&[], &["x"], &[]).len() - 1;
    let mut name = "x".repeat(2000 - overhead);
    headers(std::slice::from_ref(&name), &[&name], &[]);
    name.push('x');
    let error =
        std::panic::catch_unwind(|| headers(std::slice::from_ref(&name), &[&name], &[])).expect_err("2001 characters");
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
    fs::write(dir.join("_headers"), headers(&names, &[&worker], &[])).expect("headers");
    let mut manifest = json!({"release_id":hash, "sha256":{"worker.mjs":hash}, "providers":{"tuples":[]}});
    for name in names.into_iter().chain(["404.html".into(), "_headers".into()]) {
        manifest["sha256"][&name] = json!(digest(&dir.join(&name)));
    }
    write(&dir.join("manifest.json"), &manifest);
    crate::parity::run_harness(
        Command::new("node")
            .current_dir(root)
            .arg("tests/browser/pages-controls.mjs")
            .arg(dir),
        Duration::from_secs(95),
    )
    .expect("Pages negative controls");
}
