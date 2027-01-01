//! The release workflow (`delivery/52` §4, R-REL-13, AC-REL-04, D-143..D-146, D-149) and the security baseline (`tooling/41`
//! §6, D-147), checked as text: each job is the block under its two-space key in `jobs:`.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::PathBuf;

use velme_syntax::LanguageVersion;
use xtask::{verify::test_command, workspace_root};

// D-317: main may teach a newer header until the release commit bumps the site.
fn release_matches(released: &str, supported: &[LanguageVersion], is_tag: bool) -> bool {
    let Some((name, version)) = released.split_once('/') else {
        return false;
    };
    let Some(current) = LanguageVersion::parse(name, version) else {
        return false;
    };
    !is_tag
        || supported.iter().max_by_key(|v| {
            let (major, minor) = v.as_str().split_once('.').expect("major.minor");
            (
                major.parse::<u32>().expect("major"),
                minor.parse::<u32>().expect("minor"),
            )
        }) == Some(&current)
}

fn released_tag_matches(site: &serde_json::Value, tag: &str) -> bool {
    site["tag"].as_str() == Some(tag)
}

#[test]
fn ac_rel_10_p9a_finding_2_mismatched_site_tag_blocks_release() {
    let site = serde_json::json!({"tag": "v0.5.0-alpha.1"});
    assert!(released_tag_matches(&site, "v0.5.0-alpha.1"));
    assert!(!released_tag_matches(&site, "v0.5.0-alpha.2"));
}

#[test]
fn ac_rel_10_tag_releases_the_newest_supported_language() {
    let site: serde_json::Value =
        serde_json::from_str(include_str!("../../website/released.json")).expect("website/released.json");
    let released = site["language"].as_str().expect("released language");
    let is_tag = std::env::var("GITHUB_REF_TYPE").as_deref() == Ok("tag");
    if is_tag {
        let tag = std::env::var("GITHUB_REF_NAME").expect("release tag");
        assert!(
            released_tag_matches(&site, &tag),
            "set website/released.json tag to {tag}"
        );
    }
    assert!(
        release_matches(released, &LanguageVersion::SUPPORTED, is_tag),
        "bump website/released.json to the newest supported language"
    );
}

#[test]
fn ac_rel_10_stale_language_blocks_only_a_tag() {
    let supported = [LanguageVersion::V05, LanguageVersion::V04];
    let stale = format!("velme/{}", LanguageVersion::V04.as_str());
    let current = format!("velme/{}", LanguageVersion::V05.as_str());
    assert!(!release_matches(&stale, &supported, true));
    assert!(release_matches(&stale, &supported, false));
    assert!(release_matches(&current, &supported, true));
}

/// The guard on every real-release job: a push of a `v*` tag; a manual run is always a dry run (D-149).
const PAGES_RELEASE: &str = "if: ${{ github.repository == 'velme-lang/velme' && github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v') }}";
const REAL_RELEASE: &str = "if: ${{ github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v') }}";
/// Its negation, on the dry run's signing job.
const DRY_RUN: &str = "if: ${{ !(github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')) }}";

const TARGETS: [&str; 5] = [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
];

fn path(relative: &str) -> PathBuf {
    workspace_root().expect("root").join(relative)
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(path(relative)).unwrap_or_else(|e| panic!("{relative}: {e}"))
}

/// The workflow: what precedes `jobs:`, and each job as `(id, block)` in file order. Comment lines are dropped.
fn workflow(relative: &str) -> (String, Vec<(String, String)>) {
    let text = read(relative);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim_start().starts_with('#')).collect();
    let jobs_at = lines.iter().position(|l| *l == "jobs:").expect("a jobs: key");
    let header = lines[..jobs_at].join("\n");
    let mut jobs: Vec<(String, String)> = Vec::new();
    for line in &lines[jobs_at + 1..] {
        let key = line.strip_prefix("  ").filter(|rest| !rest.starts_with(' '));
        match key.and_then(|rest| rest.strip_suffix(':')) {
            Some(id) => jobs.push((id.to_owned(), String::new())),
            None => {
                let (_, block) = jobs.last_mut().expect("a job before its steps");
                block.push_str(line);
                block.push('\n');
            }
        }
    }
    (header, jobs)
}

fn job<'a>(jobs: &'a [(String, String)], id: &str) -> &'a str {
    jobs.iter()
        .find(|(name, _)| name == id)
        .map(|(_, block)| block.as_str())
        .unwrap_or_else(|| panic!("release.yml has no `{id}` job"))
}

#[test]
fn ac_rel_04_only_a_tag_push_releases_and_a_manual_run_is_a_dry_run() {
    let (header, jobs) = workflow(".github/workflows/release.yml");
    assert!(header.contains("  push:\n    tags: [\"v*.*.*\"]"), "{header}");
    assert!(header.contains("  workflow_dispatch:"), "{header}");
    // D-149: no `dry_run` input; D-146: the dry run builds `0.1.0`.
    assert!(!header.contains("dry_run"), "{header}");
    assert!(
        header.contains("      version:") && header.contains("        default: \"0.1.0\""),
        "{header}"
    );
    // The version is a release version, the workspace's, and a tag must be on `main`; no input reaches a message.
    let verify = job(&jobs, "verify");
    for check in [
        "fetch-depth: 0",
        "re='^[0-9]+\\.[0-9]+\\.[0-9]+(-[0-9A-Za-z.-]+)?$'",
        "if ! [[ \"$version\" =~ $re ]]; then",
        "select(.name == \"velme-cli\") | .version",
        "if [ \"$version\" != \"$crates\" ]; then",
        "! git merge-base --is-ancestor \"$GITHUB_SHA\" origin/main",
    ] {
        assert!(verify.contains(check), "{check}");
    }
    for message in verify.lines().filter(|l| l.contains("::error::")) {
        assert!(!message.contains('$'), "{message}");
    }
}

#[test]
fn ac_rel_04_a_dry_run_verifies_builds_tests_compares_checksums_signs_and_publishes_nothing() {
    let (_, jobs) = workflow(".github/workflows/release.yml");
    assert!(job(&jobs, "verify").contains("run: cargo xtask verify"));

    let build = job(&jobs, "build");
    assert!(
        build.contains("        build: [1, 2]"),
        "each target is built twice (D-145)"
    );
    let tests = job(&jobs, "release-tests");
    for target in TARGETS {
        assert!(build.contains(&format!("          - {target}\n")), "build of {target}");
        assert!(
            build.contains(&format!("{{ target: {target}, os: ")),
            "runner for {target}"
        );
        assert!(
            tests.contains(&format!("{{ target: {target}, os: ")),
            "release tests on {target}"
        );
    }
    // D-149: glibc 2.35 is the floor.
    for runner in ["os: ubuntu-22.04 }", "os: ubuntu-22.04-arm }"] {
        assert!(build.contains(runner) && tests.contains(runner), "{runner}");
    }
    assert!(build.contains("cargo build --release --locked --target \"$TARGET\" -p velme-cli"));
    assert!(tests.contains("needs: [verify, build]"));
    // The builds run alongside `verify` (they take nothing from it); what ships waits for both.
    assert!(!build.contains("needs:") && !build.contains("needs.verify"));
    assert!(tests.contains("find examples -type f -name '*.velme'") && tests.contains("\"$BIN\" test --locked"));

    // Never vacuous: all five targets are compared.
    let reproducible = job(&jobs, "reproducible");
    assert!(reproducible.contains("needs: build") && reproducible.contains("if [ \"$a\" != \"$b\" ]"));
    assert!(reproducible.contains("shopt -s nullglob") && reproducible.contains("if [ \"$compared\" -ne 5 ]"));

    // D-149: deterministic archives with the licences, checksummed.
    let package = job(&jobs, "package");
    assert!(package.contains("needs: [verify, build, release-tests, reproducible]"));
    for step in [
        "tool: cargo-about@0.9.2",
        "-o THIRD-PARTY-LICENSES.txt .github/release/about.hbs",
        "LICENSE-MIT LICENSE-APACHE README.md THIRD-PARTY-LICENSES.txt",
        "tar --sort=name --mtime=\"@$epoch\" --owner=0 --group=0 --numeric-owner",
        "gzip -n -9 > \"dist/$name.tar.gz\"",
        "LC_ALL=C sort | zip -X -D -q -@ \"dist/$name.zip\"",
        "LC_ALL=C sha256sum velme-* | LC_ALL=C sort -k2 > SHA256SUMS",
        "actions/upload-artifact@",
    ] {
        assert!(package.contains(step), "{step}");
    }
    assert!(read(".github/release/about.toml").contains("\"CDLA-Permissive-2.0\""));

    // D-144: a throwaway key made in the job, never stored, and nothing sent to a transparency log.
    let sign = job(&jobs, "sign-dry-run");
    assert!(sign.contains(DRY_RUN), "{sign}");
    assert!(sign.contains("ssh-keygen -q -t ed25519 -N ''") && sign.contains("ssh-keygen -q -Y sign"));
    assert!(sign.contains("ssh-keygen -Y verify") && sign.contains("rm -f \"$key\""));
    assert!(sign.contains("actions/upload-artifact@") && !sign.contains("secrets."));

    let publish = job(&jobs, "publish-dry-run");
    assert!(!publish.contains("if:"), "the publish dry run always runs");
    assert!(publish.contains("run: cargo publish --workspace --dry-run --locked"));
}

#[test]
fn ac_rel_04_only_a_tag_push_releases_publishes_or_reads_a_secret() {
    let (_, jobs) = workflow(".github/workflows/release.yml");
    for id in ["attest", "github-release", "publish"] {
        assert!(job(&jobs, id).contains(REAL_RELEASE), "`{id}` is not guarded");
    }
    for (id, block) in &jobs {
        let guarded = block.contains(REAL_RELEASE) || (id == "deploy-site" && block.contains(PAGES_RELEASE));
        let releases = block.contains("gh release")
            || block.contains("attest-build-provenance")
            || block.contains("secrets.")
            || block
                .lines()
                .any(|l| l.contains("cargo publish") && !l.contains("--dry-run"));
        assert!(
            !releases || guarded,
            "`{id}` releases, publishes or reads a secret without the guard"
        );
    }
    // A guarded job's dependants are skipped with it, so nothing after it runs in a dry run either.
    let attest = job(&jobs, "attest");
    assert!(attest.contains("- id: attest") && attest.contains("${{ steps.attest.outputs.bundle-path }}"));
    let release = job(&jobs, "github-release");
    assert!(release.contains("needs: [verify, attest]") && release.contains("sha256sum -c SHA256SUMS"));
    let publish = job(&jobs, "publish");
    assert!(publish.contains("needs: [verify, github-release]") && publish.contains("environment: crates-io"));
    assert!(publish.contains("cargo publish --workspace --locked --no-verify \"${excluded[@]}\""));
}

#[test]
fn ac_rel_04_every_job_has_its_own_least_permissions_and_only_attest_gets_an_id_token() {
    let (header, jobs) = workflow(".github/workflows/release.yml");
    assert!(header.contains("permissions:\n  contents: read"), "{header}");
    for (id, block) in &jobs {
        let permissions: Vec<&str> = block
            .lines()
            .skip_while(|l| !l.starts_with("    permissions:"))
            .take_while(|l| l.starts_with("    permissions:") || l.starts_with("      "))
            .map(str::trim)
            .collect();
        let granted: &[&str] = match id.as_str() {
            "attest" => &["permissions:", "id-token: write", "attestations: write"],
            "github-release" => &["permissions:", "contents: write"],
            "reproducible" | "sign-dry-run" => &["permissions: {}"],
            _ => &["permissions:", "contents: read"],
        };
        assert_eq!(permissions, granted, "`{id}`");
        assert_eq!(block.contains("id-token"), id == "attest", "`{id}`");
    }
}

#[test]
fn ac_rel_04_builds_are_reproducible_on_fresh_runners() {
    let text = read(".github/workflows/release.yml");
    // No build cache in any release job (D-145).
    assert!(!text.contains("rust-cache") && !text.contains("actions/cache"));
    let (_, jobs) = workflow(".github/workflows/release.yml");
    let build = job(&jobs, "build");
    for setting in [
        // The second build is somewhere else, with another cargo home.
        "- { build: 2, dir: elsewhere/velme-second }",
        "path: ${{ matrix.dir }}",
        "cargo_home=\"$RUNNER_TEMP/cargo-home-second\"",
        "\"--remap-path-prefix=$workspace=velme\" \"--remap-path-prefix=$cargo_home=cargo\"",
        "CARGO_ENCODED_RUSTFLAGS=",
        "cflags=\"-ffile-prefix-map=$workspace=velme -ffile-prefix-map=$cargo_home=cargo\"",
        // ld64 hashes the debug map's object paths and mtimes into LC_UUID before the strip (R-REL-13).
        "flags+=(\"-Clink-arg=-Wl,-oso_prefix,$workspace/\")",
        "echo \"ZERO_AR_DATE=1\" >> \"$GITHUB_ENV\"",
        "echo \"SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)\"",
        "grep -qF -e \"$path\" -e \"${path//\\\\//}\"",
        "> dist/build-info.txt",
        "> dist/build-inputs.txt",
    ] {
        assert!(build.contains(setting), "{setting}");
    }
    // D-321: Linux builds run in a digest-pinned image, never on the runner's own toolchain, and the second build of
    // each Linux target runs on a newer host, so a runner image update cannot change the binary.
    assert!(build.contains("BUILD_IMAGE: buildpack-deps:jammy@sha256:"));
    assert!(build.contains("\"$BUILD_IMAGE\" .github/release/linux-build.sh"));
    assert!(build.contains("- if: runner.os != 'Linux'\n        run: cargo build --release --locked"));
    for host in [
        "{ target: x86_64-unknown-linux-gnu, build: 2, os: ubuntu-24.04 }",
        "{ target: aarch64-unknown-linux-gnu, build: 2, os: ubuntu-24.04-arm }",
    ] {
        assert!(build.contains(host), "{host}");
    }
    // D-321: macOS builds use one named Xcode, failing if it is missing, and an explicit deployment target per target,
    // and record both among the toolchain inputs.
    for setting in [
        "xcode=/Applications/Xcode_16.4.app/Contents/Developer",
        "if [ ! -d \"$xcode\" ]; then",
        "x86_64-apple-darwin) deployment_target=10.12 ;;",
        "aarch64-apple-darwin) deployment_target=11.0 ;;",
        "echo \"DEVELOPER_DIR=$xcode\"",
        "echo \"MACOSX_DEPLOYMENT_TARGET=$deployment_target\"",
        "echo \"DEVELOPER_DIR=$DEVELOPER_DIR\"",
        "echo \"MACOSX_DEPLOYMENT_TARGET=$MACOSX_DEPLOYMENT_TARGET\"",
        "xcrun --show-sdk-version",
    ] {
        assert!(build.contains(setting), "{setting}");
    }
    let script = read(".github/release/linux-build.sh");
    for setting in [
        "rustup_version=",
        "echo \"$rustup_sha256  $init\" | sha256sum -c -",
        "--default-toolchain none",
        "rustup toolchain install",
        "cargo build --release --locked --target \"$TARGET\" -p velme-cli",
        // D-149: the glibc floor is checked on the binary, not inferred from the image.
        "objdump -T \"$bin\"",
        "the floor is 2.35",
        "> target/build-inputs.txt",
    ] {
        assert!(script.contains(setting), "{setting}");
    }
    let reproducible = job(&jobs, "reproducible");
    assert!(reproducible.contains("cmp -s \"$(dirname \"$first\")/build-inputs.txt\""));
    // ThinLTO between codegen units named symbols by a hash that differed between the two directories (R-REL-13).
    assert!(read("Cargo.toml").contains("[profile.release]\nlto = \"fat\"\n"));
    // `CARGO_ENCODED_RUSTFLAGS` replaces any `rustflags` set in config, so one there would build locally but not here.
    assert!(!read(".cargo/config.toml").contains("rustflags"));
}

#[test]
fn ac_rel_04_windows_builds_in_the_pinned_image_and_runs_on_windows() {
    let (_, jobs) = workflow(".github/workflows/release.yml");
    let build = job(&jobs, "build");
    for setting in [
        "{ target: x86_64-pc-windows-msvc, os: ubuntu-22.04, exe: .exe }",
        "{ target: x86_64-pc-windows-msvc, build: 2, os: ubuntu-24.04 }",
        "BUILD_IMAGE: buildpack-deps:jammy@sha256:67c7b3dd885d3024fadb2cc0429d5bad5073205465a7694143de6c6f560fd61e",
        "    runs-on: ${{ matrix.os }}\n",
        "Linux) cp target/build-inputs.txt dist/build-inputs.txt",
    ] {
        assert!(build.contains(setting), "{setting}");
    }
    let docker = build
        .split("\n      - ")
        .find(|step| step.contains(r#""$BUILD_IMAGE" .github/release/linux-build.sh"#))
        .expect("container build step");
    assert!(docker.starts_with("if: runner.os == 'Linux'\n        run: |\n"));
    assert!(docker.contains("docker run --rm"));
    for native in ["windows-2025", "vswhere", "cygpath", "Brepro"] {
        assert!(!build.contains(native), "{native}");
    }
    let linux = read(".github/release/linux-build.sh");
    assert!(linux.contains("x86_64-pc-windows-msvc) source .github/release/windows-build.sh"));
    assert!(linux.contains(r#"rustup target add "$TARGET""#));
    let tests = job(&jobs, "release-tests");
    for setting in [
        "    runs-on: ${{ matrix.os }}\n",
        "{ target: x86_64-pc-windows-msvc, os: windows-2025, exe: .exe }",
        "name: build-1-${{ matrix.target }}",
        "BIN: dist/velme${{ matrix.exe }}",
        r#""$BIN" --version"#,
        r#""$BIN" test --locked "$program""#,
    ] {
        assert!(tests.contains(setting), "{setting}");
    }
}

#[test]
fn ac_rel_04_windows_pins_the_channel_sdk_and_crt() {
    use sha2::{Digest, Sha256};

    let script = read(".github/release/windows-build.sh");
    for setting in [
        "manifest=.github/release/xwin-manifest.json",
        r#"xwin --accept-license --manifest "$manifest" --arch x86_64"#,
        "--sdk-version 10.0.26100 --crt-version 14.44.17.14",
        r#"splat --output "$splat""#,
        r#"sha256sum "$manifest""#,
    ] {
        assert!(script.contains(setting), "{setting}");
    }
    assert!(
        read(".gitattributes")
            .lines()
            .any(|line| line == ".github/release/xwin-manifest.json -text")
    );
    let channel = read(".github/release/xwin-manifest.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(channel.as_bytes())),
        "14ccdd4929aa08b2a381f35cb19b2fd65242db2fa2a7dd387c595b817a7ed99b"
    );
    let manifest: serde_json::Value = serde_json::from_str(&channel).unwrap();
    assert_eq!(manifest["info"]["productDisplayVersion"], "17.14.47");
}

#[test]
fn ac_rel_04_windows_checks_the_host_archives_before_extraction() {
    let script = read(".github/release/windows-build.sh");
    for setting in [
        "xwin_version=0.10.0",
        "llvm_version=23.1.7",
        "xwin-$xwin_version-$arch-unknown-linux-musl.tar.gz",
        r#"llvm="LLVM-$llvm_version-Linux-$llvm_arch""#,
        "llvmorg-$llvm_version/$llvm.tar.xz",
        r#"echo "$digest  $archive" | sha256sum -c -"#,
    ] {
        assert!(script.contains(setting), "{setting}");
    }
    for (host, llvm, xwin_sha, llvm_sha) in [
        (
            "x86_64",
            "X64",
            "d870eb4b2f390878af6da1ccd3cf321d22fcb72720984853b4be732ae597fc88",
            "18d3b71c62d87d2593e10fb8043b2c7484f3467fd2628c0055ff4629bfe48d78",
        ),
        (
            "aarch64",
            "ARM64",
            "6d56d28537a86f37aa3d041318898f25ee3100c6b6ec332ad873c28faf37be23",
            "66cef051e42dd9b131130495079886549a51c6c03766636a7ec3d505c04ff153",
        ),
    ] {
        let (_, arm) = script.split_once(&format!("{host})")).unwrap();
        let (arm, _) = arm.split_once(";;").unwrap();
        assert!(arm.contains(&format!("llvm_arch={llvm}")));
        assert!(arm.contains(&format!("xwin_sha256={xwin_sha}")));
        assert!(arm.contains(&format!("llvm_sha256={llvm_sha}")));
    }
    for tool in ["xwin", "llvm"] {
        let extract = format!("fetch \"${tool}_url\" \"${tool}_sha256\"\ntar -xf \"$archive\"");
        assert!(script.contains(&extract), "{extract}");
    }
}

// Run the real setup in a scratch directory without network access or an SDK. The child sees only exports.
// Not on Windows hosts: the script runs only in the Linux build image, and `bash` there may be the WSL stub.
#[cfg(not(windows))]
fn windows_setup(check: &str) -> std::process::Output {
    let dir = tempfile::tempdir().expect("Windows setup scratch directory");
    let script = read(".github/release/windows-build.sh");
    let setup = r#"
set -eu
export RUNNER_TEMP="$PWD" CARGO_HOME="$PWD/cargo" XWIN_INPUTS_DIR="$PWD/inputs"
export TARGET=x86_64-pc-windows-msvc
export CARGO_ENCODED_RUSTFLAGS=$'--remap-path-prefix=/src=velme\x1f--remap-path-prefix=/home=cargo'
unset BLAKE3_CI
mkdir inputs
echo corrupt > inputs/xwin-0.10.0-x86_64-unknown-linux-musl.tar.gz
echo corrupt > inputs/LLVM-23.1.7-Linux-X64.tar.xz
uname() { echo x86_64; }
curl() { exit 90; }
xwin() { :; }
"#;
    std::process::Command::new("bash")
        .current_dir(dir.path())
        .arg("-c")
        .arg(format!(
            "{setup}\n{check}\n{script}\nprintenv BLAKE3_CI\nprintenv CARGO_ENCODED_RUSTFLAGS"
        ))
        .output()
        .expect("run Windows setup in Bash")
}

#[test]
#[cfg(not(windows))]
fn ac_rel_04_windows_rejects_a_corrupt_local_archive_before_extraction() {
    let output = windows_setup(
        r#"
tar() { echo extracted; exit 91; }
if ! command -v sha256sum >/dev/null; then
  sha256sum() { shasum -a 256 "$@"; }
fi
"#,
    );
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("FAILED"), "{stdout}");
    assert!(!stdout.contains("extracted"));
    assert!(!stdout.contains("/inputs/"), "must verify the private copy");
}

#[test]
#[cfg(not(windows))]
fn ac_rel_04_windows_exports_the_remaps_linker_flags_and_blake3_guard() {
    let output = windows_setup(
        r#"
sha256sum() { read -r digest verified; echo "$verified" > verified-path; }
tar() {
  test "$2" = "$(cat verified-path)"
  test "$(dirname "$2")" = "$tools"
}
"#,
    );
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let child = String::from_utf8(output.stdout).unwrap();
    let mut values = child.lines();
    assert_eq!(values.next(), Some("1"));
    let flags: Vec<_> = values.next().unwrap().split('\x1f').collect();
    for flag in [
        "--remap-path-prefix=/src=velme",
        "--remap-path-prefix=/home=cargo",
        "-Ctarget-feature=+crt-static",
        "-Clink-arg=-Brepro",
        "-Cstrip=symbols",
        "-Clink-arg=/DEBUG:NONE",
    ] {
        assert!(flags.contains(&flag), "{flag}");
    }
}

#[test]
fn ac_rel_04_windows_uses_llvm_and_prefers_blake3_intrinsics() {
    // Native builds only: the feature would change the WASM bytes the site's playground pin matches.
    assert!(read("Cargo.toml").contains("\nblake3 = \"1\"\n"));
    assert!(read("crates/velme-cli/Cargo.toml").contains(concat!(
        "[target.'cfg(not(target_family = \"wasm\"))'.dependencies]\n",
        "blake3 = { workspace = true, features = [\"prefer_intrinsics\"] }\n"
    )));
    let script = read(".github/release/windows-build.sh");
    for setting in [
        "CC_x86_64_pc_windows_msvc=clang-cl",
        "CXX_x86_64_pc_windows_msvc=clang-cl",
        "AR_x86_64_pc_windows_msvc=llvm-lib",
        "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=lld-link",
        "xwin --version",
        "clang-cl --version",
    ] {
        assert!(script.contains(setting), "{setting}");
    }
}

/// Every action in the release and CodeQL workflows is pinned by a full commit SHA, as in `ci.yml`.
#[test]
fn ac_rel_04_release_actions_are_pinned_by_commit() {
    for file in [
        ".github/workflows/release.yml",
        ".github/workflows/codeql.yml",
        ".github/workflows/ci.yml",
        ".github/workflows/site.yml",
    ] {
        let uses = read(file);
        let uses: Vec<&str> = uses
            .lines()
            .map(|l| l.trim().trim_start_matches("- "))
            .filter_map(|l| l.strip_prefix("uses: "))
            .collect();
        assert!(!uses.is_empty(), "{file}");
        for action in uses {
            // A local reusable workflow runs at the caller's commit. Check its own actions above.
            if action == "./.github/workflows/site.yml" {
                continue;
            }
            let sha = action
                .split_once('@')
                .map(|(_, rest)| rest.split(' ').next().unwrap_or(""));
            assert!(
                sha.is_some_and(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())),
                "{file}: {action}"
            );
        }
    }
}

#[test]
fn d_147_the_security_baseline_is_in_place() {
    assert!(read("SECURITY.md").contains("## Reporting a vulnerability"));
    let owners = read(".github/CODEOWNERS");
    // The paths of `delivery/52` R-REL-05.
    for owned in [
        "/docs/spec/",
        "/crates/velme-ir/",
        "/crates/velme-sema/",
        "/crates/velme-runtime/",
        "/crates/velme-wasm/",
        "/crates/velme-synth/",
        "/xtask/",
        "/.github/workflows/",
        "/deny.toml",
        "/rust-toolchain.toml",
        "/Cargo.lock",
    ] {
        assert!(
            owners.lines().any(|l| l.split_whitespace().next() == Some(owned)),
            "{owned}"
        );
    }
    let dependabot = read(".github/dependabot.yml");
    for ecosystem in ["cargo", "github-actions"] {
        assert!(
            dependabot.contains(&format!("package-ecosystem: {ecosystem}\n")),
            "{ecosystem}"
        );
    }
    assert_eq!(
        dependabot
            .matches(
                "cooldown:
      default-days: 7"
            )
            .count(),
        2
    );
    assert_eq!(dependabot.matches("groups:").count(), 2);
    let (header, jobs) = workflow(".github/workflows/codeql.yml");
    assert!(header.contains("permissions:\n  contents: read"), "{header}");
    let analyze = job(&jobs, "analyze");
    assert!(analyze.contains("languages: actions"));
    assert!(analyze.contains("    permissions:\n      contents: read\n      security-events: write\n"));
}

/// AC-REL-06: The upcoming `language/spec/0.6/` mirror must be byte-identical
/// to `docs/spec/language/*.md` (R-REL-02, R-REL-15).
#[test]
fn ac_rel_06_spec_mirror_matches_docs_spec_language() {
    let mirror_dir = path("language/spec/0.6");
    assert!(
        mirror_dir.join("README.md").is_file(),
        "language/spec/0.6/README.md is missing"
    );
    let docs_dir = path("docs/spec/language");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&docs_dir).expect("read docs/spec/language") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        let name_str = name.to_string_lossy().to_string();
        if name_str.ends_with(".md") {
            files.push(name_str);
        }
    }
    assert!(!files.is_empty(), "docs/spec/language has markdown files");
    for file in &files {
        let doc_bytes = std::fs::read(docs_dir.join(file)).unwrap_or_else(|e| panic!("docs/spec/language/{file}: {e}"));
        let mirror_path = mirror_dir.join(file);
        let mirror_bytes = std::fs::read(&mirror_path).unwrap_or_else(|_| {
            panic!("language/spec/0.6/{file} is missing: re-copy with `cp docs/spec/language/*.md language/spec/0.6/`")
        });
        assert_eq!(
            doc_bytes, mirror_bytes,
            "language/spec/0.6/{file} differs from docs/spec/language/{file}: re-copy with `cp docs/spec/language/*.md language/spec/0.6/`"
        );
    }
    for entry in std::fs::read_dir(&mirror_dir).expect("read language/spec/0.6") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        let name_str = name.to_string_lossy().to_string();
        if name_str.ends_with(".md") && name_str != "README.md" {
            assert!(
                docs_dir.join(&name_str).is_file(),
                "language/spec/0.6/{name_str} does not exist in docs/spec/language/: chapter removed or renamed in docs"
            );
        }
    }
}

/// AC-REL-06: `language/spec/0.5/` stays frozen before the first language-0.6 change (R-REL-02).
#[test]
fn ac_rel_06_spec_0_5_stays_frozen_before_language_0_6() {
    let base = "4f45462e";
    let output = test_command("git")
        .args(["diff", "--exit-code", base, "--", "language/spec/0.5"])
        .current_dir(workspace_root().expect("root"))
        .output()
        .expect("git diff succeeds");
    assert!(
        output.status.success(),
        "language/spec/0.5 has changed since {base} (needs full history: `git fetch --unshallow`):\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let untracked = test_command("git")
        .args(["ls-files", "--others", "--", "language/spec/0.5"])
        .current_dir(workspace_root().expect("root"))
        .output()
        .expect("git ls-files succeeds");
    assert!(
        untracked.status.success() && untracked.stdout.is_empty(),
        "expected no untracked files in language/spec/0.5:\n{}{}",
        String::from_utf8_lossy(&untracked.stdout),
        String::from_utf8_lossy(&untracked.stderr)
    );
}

/// AC-REL-06: `language/spec/0.4/` stays frozen at its state before the first language-0.5 change (main `e3ca0cc`,
/// after `v0.4.0-alpha.1` and its 0.4 fixes; RFC 0007 S1 opened `0.5/`) (R-REL-02).
#[test]
fn ac_rel_06_spec_0_4_stays_frozen_before_language_0_5() {
    let base = "e3ca0cc";
    let output = test_command("git")
        .args(["diff", "--exit-code", base, "--", "language/spec/0.4"])
        .current_dir(workspace_root().expect("root"))
        .output()
        .expect("git diff succeeds");
    assert!(
        output.status.success(),
        "language/spec/0.4 has changed since {base} (needs full history: `git fetch --unshallow`):\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

/// AC-REL-06: `language/spec/0.2/` stays frozen as released at `v0.2.0-alpha.1` (R-REL-02, R-REL-14, D-185).
#[test]
fn ac_rel_06_spec_0_2_stays_frozen_as_released() {
    let tag = "v0.2.0-alpha.1";
    let rev_check = test_command("git")
        .args(["rev-parse", "--verify", tag])
        .current_dir(workspace_root().expect("root"))
        .output()
        .expect("git rev-parse succeeds");
    assert!(
        rev_check.status.success(),
        "git tag {tag} could not be resolved (shallow clone? run `git fetch --tags` to fetch tags):\n{}",
        String::from_utf8_lossy(&rev_check.stderr)
    );

    let output = test_command("git")
        .args(["diff", "--exit-code", tag, "--", "language/spec/0.2"])
        .current_dir(workspace_root().expect("root"))
        .output()
        .expect("git diff succeeds");
    assert!(
        output.status.success(),
        "language/spec/0.2 has changed since {tag}:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

/// AC-REL-06: `language/spec/0.3/` stays frozen as released at `v0.3.1-alpha.1` (R-REL-02, R-REL-15, D-217).
#[test]
fn ac_rel_06_spec_0_3_stays_frozen_as_released() {
    let tag = "v0.3.1-alpha.1";
    let rev_check = test_command("git")
        .args(["rev-parse", "--verify", tag])
        .current_dir(workspace_root().expect("root"))
        .output()
        .expect("git rev-parse succeeds");
    assert!(
        rev_check.status.success(),
        "git tag {tag} could not be resolved (shallow clone? run `git fetch --tags` to fetch tags):\n{}",
        String::from_utf8_lossy(&rev_check.stderr)
    );

    let output = test_command("git")
        .args(["diff", "--exit-code", tag, "--", "language/spec/0.3"])
        .current_dir(workspace_root().expect("root"))
        .output()
        .expect("git diff succeeds");
    assert!(
        output.status.success(),
        "language/spec/0.3 has changed since {tag}:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

// P8e review 11. Match inputs on the artifact step itself, never elsewhere in the job.
fn pages_artifact(block: &str, action: &str, name: &str, path: &str) -> bool {
    block.split("\n      - ").any(|step| {
        step.starts_with(&format!("uses: actions/{action}-artifact@"))
            && step.split_once("\n        with:\n").is_some_and(|(_, inputs)| {
                let mut lines = inputs.lines();
                lines.next() == Some(format!("          name: {name}").as_str())
                    && lines.next() == Some(format!("          path: {path}").as_str())
            })
    })
}

fn pages_credentials(block: &str, target: &str) -> bool {
    let expected = format!(
        "name: Deploy velme-{target}\n        env:\n          CLOUDFLARE_API_TOKEN: ${{{{ secrets.CLOUDFLARE_API_TOKEN }}}}\n          CLOUDFLARE_ACCOUNT_ID: ${{{{ secrets.CLOUDFLARE_ACCOUNT_ID }}}}\n        run: bash .github/release/pages.sh velme-{target}"
    );
    // Round 2 findings 1–3. Only checkout and artifact download precede the locked install.
    let steps: Vec<_> = block.split("\n      - ").collect();
    let [job, checkout, download, install, deploy] = steps.as_slice() else {
        return false;
    };
    [job, checkout, download]
        .iter()
        .all(|step| !step.contains("secrets") && !step.contains("CLOUDFLARE_") && !step.contains("run:"))
        && checkout.starts_with("uses: actions/checkout@")
        && download.starts_with("uses: actions/download-artifact@")
        && *install == "run: npm ci --ignore-scripts\n        working-directory: .github/release/deploy"
        && deploy.trim_end() == expected
}

#[test]
fn pages_rejects_build_commands_in_either_deploy_job() {
    let (_, jobs) = workflow(".github/workflows/site.yml");
    for target in ["playground", "site"] {
        let block = job(&jobs, target);
        for command in [
            "npm ci\n        working-directory: website",
            "npm run build",
            "cargo build",
            "node website/scripts/live-release.mjs",
        ] {
            let changed = block.replace(
                "      - name: Deploy",
                &format!("      - run: {command}\n      - name: Deploy"),
            );
            assert!(!pages_credentials(&changed, target), "{command}");
        }
        assert!(!pages_credentials(&block.replace(" --ignore-scripts", ""), target));
        assert!(!pages_credentials(
            &block.replace(".github/release/deploy", "website"),
            target
        ));
    }
    let script = read(".github/release/pages.sh");
    assert!(script.contains(".github/release/deploy/node_modules/.bin/wrangler pages"));
    assert!(!script.contains("npx"));
}

#[test]
fn pages_rejects_mismatched_artifacts_and_later_credentials() {
    let (_, jobs) = workflow(".github/workflows/site.yml");
    let play = job(&jobs, "playground");
    let changed = play.replace("name: browser-release", "name: other");
    assert!(!pages_artifact(
        &changed,
        "download",
        "browser-release",
        "target/browser-release"
    ));
    for key in ["env", "with"] {
        let later = format!(
            "{play}\n      - name: Later\n        {key}:\n          token: ${{{{ secrets.CLOUDFLARE_API_TOKEN }}}}"
        );
        assert!(!pages_credentials(&later, "playground"));
    }
}

// p8 install 403, D-319
#[test]
fn ac_rel_08_only_install_steps_receive_the_github_token() {
    let (_, ci) = workflow(".github/workflows/ci.yml");
    let install = job(&ci, "install");
    assert!(install.contains("permissions:\n      contents: read"));
    let mut installers = 0;
    for step in install.split("\n      - ") {
        if step.contains("sh install.sh") || step.contains("-File install.ps1") {
            assert!(step.contains("env:\n          GITHUB_TOKEN: ${{ github.token }}"));
            installers += 1;
        } else {
            assert!(!step.contains("GITHUB_TOKEN"));
        }
    }
    assert_eq!(installers, 3);
}

#[test]
fn ac_rel_12_pages_deploy_and_site_header_gate() {
    let (ci_header, ci) = workflow(".github/workflows/ci.yml");
    let (_, release) = workflow(".github/workflows/release.yml");
    let (header, site) = workflow(".github/workflows/site.yml");
    let main = job(&ci, "deploy-site");
    let redeploy = job(&release, "deploy-site");
    // P8e reviews 3–4. Both entry points serialize the entire deployment, including live checks.
    assert!(ci_header.contains("cancel-in-progress: ${{ github.ref != 'refs/heads/main' }}"));
    assert!(header.contains("concurrency:\n  group: pages-deploy\n  cancel-in-progress: false\n  queue: max"));
    assert!(main.contains("needs: verify\n    if: github.repository == 'velme-lang/velme' && github.event_name == 'push' && github.ref == 'refs/heads/main'"));
    assert!(redeploy.contains("needs: github-release") && redeploy.contains(PAGES_RELEASE));
    for caller in [main, redeploy] {
        assert!(caller.contains("uses: ./.github/workflows/site.yml"));
        // p8 deploy: empty token, D-318
        assert!(caller.lines().any(|line| line == "    secrets: inherit"));
        assert_eq!(caller.matches("secrets").count(), 1);
        assert!(!caller.contains("CLOUDFLARE_"));
    }
    let verify = job(&release, "verify");
    let (_, upload) = verify
        .split_once(concat!(
            "cargo xtask verify --skip-website-smoke\n",
            "        env:\n",
            "          VELME_RELEASE_TAG: ${{ github.event_name == 'push' && github.ref_name || '' }}"
        ))
        .expect("only a release push sets the playground tag");
    assert!(!header.contains("secrets") && !header.contains("CLOUDFLARE_"));
    let play = job(&site, "playground");
    let docs = job(&site, "build");
    let deploy = job(&site, "site");
    let live = job(&site, "live");
    let probe = job(&site, "playground-live");
    assert!(play.contains(PAGES_RELEASE));
    // Round 2 findings 5–6, 8–9. Main skips playground, tags require its success.
    let guard = "github.repository == 'velme-lang/velme' && github.event_name == 'push'";
    assert!(docs.contains("needs: playground\n    if: >-\n      ${{ !cancelled() && github.repository == 'velme-lang/velme' && github.event_name == 'push' &&"));
    assert!(docs.contains("((github.ref == 'refs/heads/main' && needs.playground.result == 'skipped') ||\n       (startsWith(github.ref, 'refs/tags/v') && needs.playground.result == 'success'))"));
    for (block, parent) in [(deploy, "build"), (live, "site"), (probe, "playground")] {
        assert!(block.contains(&format!(
            "needs: {parent}\n    if: ${{{{ !cancelled() && needs.{parent}.result == 'success' && {guard} }}}}"
        )));
    }
    for block in [docs, live, probe] {
        assert!(!block.contains("environment:") && !block.contains("secrets") && !block.contains("CLOUDFLARE_"));
    }
    assert!(docs.contains("VELME_PLAYGROUND_BOOTSTRAP: ${{ vars.VELME_PLAYGROUND_BOOTSTRAP }}"));
    let checkout = docs
        .split("\n      - ")
        .find(|s| s.starts_with("uses: actions/checkout@"))
        .unwrap();
    assert!(
        checkout.contains("\n        with:\n          ref: ${{ github.ref_type == 'tag' && 'main' || github.sha }}\n")
    );
    let (before, after) = docs.split_once("npm run build").unwrap();
    assert!(before.contains("scripts/live-release.mjs") && before.contains("run: npm ci"));
    assert!(pages_artifact(after, "upload", "site", "website/build"));
    // Round 2 finding 10. Nothing may write the generation between the check and upload.
    assert!(
        upload.starts_with("\n      - run: node tests/browser/publication.mjs\n      - uses: actions/upload-artifact@")
    );
    assert!(pages_artifact(
        upload,
        "upload",
        "browser-release",
        "target/browser-release"
    ));
    for consumer in [play, docs, probe] {
        assert!(pages_artifact(
            consumer,
            "download",
            "browser-release",
            "target/browser-release"
        ));
    }
    for consumer in [deploy, live] {
        assert!(pages_artifact(consumer, "download", "site", "website/build"));
    }
    for (target, job) in [("playground", play), ("site", deploy)] {
        assert!(job.contains(&format!("environment: {target}")));
        assert!(pages_credentials(job, target));
    }
    assert!(live.contains("node tests/browser/live.mjs\n"));
    assert!(probe.contains("node tests/browser/live.mjs --playground\n"));
    let package: serde_json::Value = serde_json::from_str(&read("website/package.json")).unwrap();
    assert!(
        package["scripts"]["build"]
            .as_str()
            .unwrap()
            .ends_with("&& node scripts/headers.mjs")
    );
}
