//! AC-EMB-19 and AC-EMB-20 run outside the published tree and consumes the same staged release.
use super::{check_no_local_paths, digest, site};
use crate::parity::run_harness;
use serde_json::json;
use std::{
    fs,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const APP: [&str; 4] = ["index.html", "app.js", "form.js", "app.css"];
const PROGRAM: [&str; 2] = ["program/snapshot.json", "program/bindings.mjs"];
const RUNTIME: [&str; 6] = [
    "index.mjs",
    "generated.mjs",
    "runtime.mjs",
    "pure-worker.mjs",
    "velme_web.js",
    "velme_web_bg.wasm",
];
const APP_LIMIT: usize = 40_000;
const PROGRAM_LIMIT: usize = 12_000;

fn budget(bytes: usize, limit: usize) {
    assert!(bytes <= limit, "workshop gzip total {bytes} B exceeds {limit} B");
}

#[test]
fn ac_emb_19_inclusive_workshop_limits() {
    for limit in [APP_LIMIT, PROGRAM_LIMIT] {
        budget(limit, limit);
        assert!(std::panic::catch_unwind(|| budget(limit + 1, limit)).is_err());
    }
}

fn verify(dir: &Path, stage: &Path, files: &site::Tree) {
    let hashes = RUNTIME.map(|file| digest(&stage.join(file))).concat();
    let runtime_dir = format!("runtime/{}", super::hash(stage, hashes.as_bytes()));
    let mut manifest = json!({});
    for name in APP
        .into_iter()
        .chain(PROGRAM)
        .map(str::to_owned)
        .chain(RUNTIME.map(|file| format!("{runtime_dir}/{file}")))
    {
        let bytes = &files[&name];
        manifest[&name] = json!({"sha256": digest(&dir.join(&name)), "size": bytes.len()});
    }
    assert_eq!(
        files.len(),
        APP.len() + PROGRAM.len() + RUNTIME.len() + 2,
        "unlisted file"
    );
    assert!(files.contains_key("_headers"));
    assert_eq!(
        manifest,
        serde_json::from_slice::<serde_json::Value>(&files["manifest.json"]).expect("manifest")
    );
    for (name, bytes) in files {
        check_no_local_paths(name, bytes);
    }

    let mut runtime = 0;
    for file in RUNTIME {
        let name = format!("{runtime_dir}/{file}");
        assert!(
            files[&name] == fs::read(stage.join(file)).expect("staged file"),
            "changed {name}"
        );
        let bytes = site::gzip(&dir.join(&name));
        println!("workshop {name} gzip {bytes} B (info only)");
        runtime += bytes;
    }
    let entry = std::str::from_utf8(&files["app.js"]).expect("app script");
    assert!(entry.contains("form.js") && !entry.contains("pure-worker.mjs"));
    let script = std::str::from_utf8(&files["form.js"]).expect("form script");
    assert!(script.contains(&format!("/{runtime_dir}/index.mjs")) && script.contains("/program/bindings.mjs"));
    assert!(!script.contains("pure-worker.mjs"), "bundled a second runtime");
    let bindings = std::str::from_utf8(&files["program/bindings.mjs"]).expect("bindings");
    assert!(bindings.contains(&format!("/{runtime_dir}/generated.mjs")));
    let app = APP.iter().map(|name| site::gzip(&dir.join(name))).sum();
    let program = PROGRAM.iter().map(|name| site::gzip(&dir.join(name))).sum();
    budget(app, APP_LIMIT);
    budget(program, PROGRAM_LIMIT);
    println!(
        "workshop gzip: app {app}/{APP_LIMIT} B, program {program}/{PROGRAM_LIMIT} B, runtime {runtime} B (info only)"
    );
}

/// Build and exercise the private workshop on the shared release (AC-EMB-19).
pub(crate) fn check(root: &Path, scratch: &Path, stage: &Path, cli: &str) {
    let start = Instant::now();
    let first = scratch.join("workshop-one");
    let second = scratch.join("workshop-two");
    for out in [&first, &second] {
        run_harness(
            Command::new("node")
                .current_dir(root.join("apps/workshop"))
                .arg("scripts/build.mjs")
                .arg(stage)
                .arg(out),
            Duration::from_secs(60),
        )
        .expect("build workshop");
    }
    let files = site::files(&first);
    assert!(files == site::files(&second), "workshop builds differ");
    verify(&first, stage, &files);
    run_harness(
        Command::new("node")
            .current_dir(root)
            .arg("tests/browser/workshop-app.mjs")
            .arg(&first)
            .arg(cli),
        Duration::from_secs(65),
    )
    .expect("workshop in Chromium");
    run_harness(
        Command::new("node")
            .current_dir(root)
            .arg("tests/browser/workshop-gate.mjs")
            .arg(first)
            .arg(stage),
        Duration::from_secs(135),
    )
    .expect("workshop accessibility and recovery gate");
    println!("workshop build and browser gate (info only): {:?}", start.elapsed());
}
