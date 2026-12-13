//! The core crates carry no provider SDK (`delivery/52` AC-REL-03, `compiler/22` R-SYNTH-04) and `velme-synth`'s public API
//! takes no artifact store (`compiler/20` AC-CMP-08).
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::Path;
use std::process::Command;

use velme_test_support::repo;

fn cargo() -> Command {
    velme_test_support::scrub::test_command(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

fn probe(manifest: &str, source: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("p4p-isolation-")
        .tempdir()
        .expect("probe directory");
    std::fs::write(dir.path().join("Cargo.toml"), manifest).expect("probe manifest");
    // The workspace lock pins the probe's dependencies: an offline resolve without it fails once a locked
    // version is yanked from the registry.
    std::fs::copy(repo("Cargo.lock"), dir.path().join("Cargo.lock")).expect("probe lockfile");
    std::fs::create_dir(dir.path().join("src")).expect("probe source directory");
    std::fs::write(dir.path().join("src/lib.rs"), source).expect("probe source");
    dir
}

fn probe_output(command: &mut Command, dir: &Path) -> (bool, String) {
    use std::time::{Duration, Instant};
    let path = dir.join("output.log");
    let log = std::fs::File::create(&path).expect("probe log");
    let mut child = command
        .stdout(log.try_clone().expect("probe stdout"))
        .stderr(log)
        .spawn()
        .expect("probe runs");
    let deadline = Instant::now() + Duration::from_secs(180);
    let status = loop {
        if let Some(status) = child.try_wait().expect("probe status") {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill().expect("stop timed-out probe");
            child.wait().expect("reap probe");
            panic!(
                "probe exceeded 180 seconds: {}",
                std::fs::read_to_string(&path).expect("probe log")
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    (status.success(), std::fs::read_to_string(path).expect("probe log"))
}

#[test]
fn p4p_arch_finding_5_backend_lints_reject_direct_effects() {
    let dir = probe(
        "[package]\nname = \"p4p-lint-probe\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[workspace]\n",
        r#"use std::net::ToSocketAddrs;
pub fn direct_effects() {
    let _ = std::net::TcpListener::bind("127.0.0.1:0");
    let _ = std::net::TcpStream::connect("127.0.0.1:0");
    let _ = std::net::UdpSocket::bind("127.0.0.1:0");
    let _ = "localhost:0".to_socket_addrs();
    let _ = std::process::Command::new("unused");
    let _ = std::env::var_os("UNUSED");
    let _ = std::fs::read("unused");
}"#,
    );
    for backend in ["velme-interp", "velme-wasm"] {
        let (success, output) = probe_output(
            cargo()
                .args(["clippy", "--offline", "--lib", "--manifest-path"])
                .arg(dir.path().join("Cargo.toml"))
                .arg("--target-dir")
                .arg(dir.path().join(backend))
                .env("CLIPPY_CONF_DIR", repo(&format!("crates/{backend}")))
                .args(["--", "-Dclippy::disallowed-types", "-Dclippy::disallowed-methods"]),
            dir.path(),
        );
        assert!(!success, "{backend} allowed direct effects");
        assert!(
            output.contains("use of a disallowed method `std::net::ToSocketAddrs::to_socket_addrs`"),
            "{backend} did not reject DNS resolution: {output}"
        );
        for name in ["TcpListener", "TcpStream", "UdpSocket", "Command", "var_os", "read"] {
            assert!(
                output.contains(&format!("use of a disallowed type `std::net::{name}`"))
                    || output.contains(&format!("use of a disallowed type `std::process::{name}`"))
                    || output.contains(&format!("use of a disallowed method `std::env::{name}`"))
                    || output.contains(&format!("use of a disallowed method `std::fs::{name}`")),
                "{backend} did not reject {name}: {output}"
            );
        }
    }
}

#[test]
fn p4p_arch_finding_6_unmetered_entry_points_require_test_hooks() {
    let manifest = format!(
        "[package]\nname = \"p4p-api-probe\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[workspace]\n[dependencies]\nvelme-runtime = {{ path = {:?}, default-features = false }}\n[features]\ntest-hooks = [\"velme-runtime/test-hooks\"]\n",
        repo("crates/velme-runtime")
    );
    let dir = probe(
        &manifest,
        "pub fn entry_points() { let _ = velme_runtime::Wasm::run_with_effects; let _ = velme_runtime::RealEffectHandler::new; }",
    );
    let mut command = cargo();
    command
        .args(["check", "--offline", "--lib", "--manifest-path"])
        .arg(dir.path().join("Cargo.toml"))
        .arg("--target-dir")
        .arg(repo("target"));
    let (success, output) = probe_output(&mut command, dir.path());
    assert!(!success, "unmetered entry points are public without test-hooks");
    assert!(output.contains("error[E0599]"), "{output}");
    for name in ["run_with_effects", "new"] {
        assert!(output.contains(&format!("named `{name}`")), "{output}");
    }
    command.args(["--features", "test-hooks"]);
    let (success, output) = probe_output(&mut command, dir.path());
    assert!(success, "test-support entry points must remain available: {output}");
}

/// The crates of the workspace, by name.
fn crates() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(repo("crates"))
        .expect("crates directory")
        .filter_map(Result::ok)
        .filter(|e| e.path().join("Cargo.toml").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The normal dependencies of `krate` with default features off, one name and version per line.
fn tree(krate: &str, no_default_features: bool) -> String {
    let mut command = cargo();
    command
        .args([
            "tree",
            "--offline",
            "--locked",
            "-e",
            "normal,build",
            "--prefix",
            "none",
            "-p",
            krate,
        ])
        .current_dir(repo(""));
    if no_default_features {
        command.arg("--no-default-features");
    }
    let out = command.output().expect("cargo tree runs");
    assert!(
        out.status.success(),
        "{krate}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf-8")
}

fn has(tree: &str, name: &str) -> bool {
    tree.lines().any(|line| line.split_whitespace().next() == Some(name))
}

/// P4p R1 finding 2: exercising a supplied handler does not prove backend dependency isolation (AC-CMP-10).
#[test]
fn ac_cmp_10_backends_have_no_effect_or_runtime_dependencies() {
    for krate in ["velme-interp", "velme-wasm"] {
        for no_default_features in [false, true] {
            let deps = tree(krate, no_default_features);
            for forbidden in [
                "ureq",
                "ureq-proto",
                "reqwest",
                "hyper",
                "rustls",
                "native-tls",
                "openssl",
                "cap-std",
                "cap-fs-ext",
                "cap-primitives",
                "velme-runtime",
                "velme-check",
            ] {
                assert!(!has(&deps, forbidden), "{krate} pulls in {forbidden}");
            }
        }
    }
}

/// Every crate but the binary builds its dependency tree without `ureq` and `rustls` when its default features are off,
/// while `velme-cli` has them; `velme-synth` compiles that way (AC-REL-03).
#[test]
fn ac_rel_03_core_crates_have_no_provider_sdk_in_their_tree() {
    for krate in crates()
        .iter()
        .filter(|c| !matches!(c.as_str(), "velme-cli" | "velme-test-support"))
    {
        let deps = tree(krate, true);
        for sdk in ["ureq", "rustls"] {
            assert!(!has(&deps, sdk), "{krate} pulls in {sdk} without its default features");
        }
    }
    assert!(
        has(&tree("velme-cli", false), "ureq"),
        "the binary carries the HTTP client"
    );
    let check = cargo()
        .args([
            "check",
            "--offline",
            "--quiet",
            "-p",
            "velme-synth",
            "--no-default-features",
        ])
        .current_dir(repo(""))
        .output()
        .expect("cargo check runs");
    assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
}

/// Nothing in `velme-synth` names an artifact store or the runtime that owns it: the crate takes no `&dyn ArtifactStore`
/// and has no dependency edge outside the layering (AC-CMP-08, D-54; the edges themselves are `cargo xtask layering`).
#[test]
fn ac_cmp_08_velme_synth_takes_no_artifact_store() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut pending = vec![dir.join("src")];
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(std::fs::read_dir(path).expect("src").map(|e| e.expect("entry").path()));
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("source");
        assert!(!text.contains("ArtifactStore"), "{}", path.display());
        assert!(!text.contains("velme_runtime"), "{}", path.display());
    }
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).expect("manifest");
    let dependencies = manifest.split("[dev-dependencies]").next().expect("a section");
    assert!(!dependencies.contains("velme-runtime"));
}
