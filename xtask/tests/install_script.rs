//! Offline release installer checks (AC-REL-08).
#![cfg(all(unix, any(target_os = "linux", target_os = "macos")))]
#![allow(clippy::unwrap_used)]

use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../install.sh");

fn run(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    output
}

// gate-p8 review 2: check the Windows installer on Unix without changing the host PATH.
#[test]
fn ac_rel_08_windows_path_notification_is_best_effort() {
    let script = include_str!("../../install.ps1");
    let (_, update) = script.split_once("New-ItemProperty -LiteralPath HKCU:").unwrap();
    let (notify, recovery) = update.split_once("} catch {").unwrap();
    let (_, guarded) = notify.split_once("try {").unwrap();
    for part in [
        "Add-Type -ErrorAction Stop",
        "user32.dll",
        "SendMessageTimeout(new IntPtr(HWND_BROADCAST), WM_SETTINGCHANGE",
        r#""Environment", SMTO_ABORTIFHUNG, 5000, out result) == IntPtr.Zero"#,
        "[VelmeEnvironment]::Broadcast()",
    ] {
        assert!(guarded.contains(part), "{part}");
    }
    let (warning, before_smoke) = recovery.split_once('}').unwrap();
    assert_eq!(
        warning.trim(),
        r#"Write-Warning "Could not notify running programs of the PATH change; open a new terminal.""#
    );
    let (process, _) = before_smoke.split_once("& $exe --version").unwrap();
    assert!(process.contains("$processEntries = $env:Path -split ';'"));
    assert!(process.contains("if ($processEntries -notcontains $bin.TrimEnd"));
    assert!(process.contains("$env:Path = (@($bin, $env:Path)"));
}

// p8 install 403, D-319. PowerShell isn't required on Unix.
#[test]
fn ac_rel_08_windows_token_is_scoped_to_each_api_request() {
    let script = include_str!("../../install.ps1");
    assert!(script.contains("$handler.AllowAutoRedirect = $false"));
    let lower = script.to_ascii_lowercase();
    for line in lower.lines().filter(|line| line.contains("defaultrequestheaders")) {
        assert!(line.trim().starts_with("$client.defaultrequestheaders.useragent."));
    }
    assert_eq!(lower.matches("authorization").count(), 1);
    let (_, hops) = script.split_once("for ($hop = 0; $hop -lt 4; $hop++) {").unwrap();
    let (request, _) = hops
        .split_once("$Url = [uri]::new($Url, $response.Headers.Location)")
        .unwrap();
    assert!(request.contains("$request = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::Get, $Url)"));
    assert!(request.contains(
        r#"if ($Url.Host -eq 'api.github.com' -and $env:GITHUB_TOKEN) {
                    $request.Headers.Authorization = [Net.Http.Headers.AuthenticationHeaderValue]::new('Bearer', $env:GITHUB_TOKEN)
                }
                $response = $client.SendAsync($request)"#
    ));
}

// p8 install 403, D-319. Exercise every download with only the chosen client on PATH.
fn check_github_requests(root: &Path, bin: &Path, archive: &str) {
    let requests = root.join("requests");
    let api = "https://api.github.com/repos/velme-lang/velme/releases?per_page=1";
    let base = "https://github.com/velme-lang/velme/releases/download/v9.9.9";
    let mock = r#"
fetch() {
    header=
    while [ "$#" -gt 1 ]; do
        case "$1" in
            -o|-O) dest=$2; shift ;;
            -H) [ "$client" = curl ] && [ "$2" = @- ] || exit 1
                IFS= read -r header; shift ;;
            --header) [ "$client" = wget ] || exit 1
                header=$2; shift ;;
        esac
        shift
    done
    printf '%s|%s\n' "$1" "$header" >> "$log"
    case "$1" in
        https://api.github.com/repos/*) next=https://objects.githubusercontent.com/lookup ;;
        https://objects.githubusercontent.com/*) next=https://api.github.com/retry ;;
        https://api.github.com/retry) next=https://release-assets.githubusercontent.com/result ;;
        https://release-assets.githubusercontent.com/result) echo '{"tag_name":"v9.9.9"}' > "$dest"; return ;;
        https://github.com/*) cp "$release/${1##*/}" "$dest"; return ;;
        *) exit 1 ;;
    esac
    if [ "$client" = curl ]; then
        echo "$next"
    else
        echo "Location: $next" >&2
        return 1
    fi
}
if [ "$client" = curl ]; then curl() { fetch "$@"; }
else wget() { fetch "$@"; }
fi
cosign() { :; }
. "$script"
"#;
    let release = root.join("v9.9.9");
    fs::write(release.join("velme-9.9.9.sigstore.json"), "fixture").unwrap();
    for client in ["curl", "wget"] {
        for token in [Some("fixture-token"), Some(""), None] {
            fs::write(&requests, "").unwrap();
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", mock])
                .env_clear()
                .env("PATH", bin)
                .env("TMPDIR", root)
                .env("VELME_INSTALL", root.join("install"))
                .env("client", client)
                .env("log", &requests)
                .env("script", SCRIPT)
                .env("release", &release);
            if let Some(value) = token {
                command.env("GITHUB_TOKEN", value);
            }
            run(&mut command);
            let auth = match token {
                None | Some("") => "",
                _ => "Authorization: Bearer fixture-token",
            };
            assert_eq!(
                fs::read_to_string(&requests).unwrap(),
                format!(
                    "{api}|{auth}\nhttps://objects.githubusercontent.com/lookup|\n\
                     https://api.github.com/retry|{auth}\nhttps://release-assets.githubusercontent.com/result|\n\
                     {base}/{archive}|\n{base}/SHA256SUMS|\n{base}/velme-9.9.9.sigstore.json|\n"
                ),
                "{client} {token:?}"
            );
        }
    }
}

#[test]
fn ac_rel_08_install_release() {
    let tmp = tempfile::Builder::new().prefix("release %20 ").tempdir().unwrap();
    let root = tmp.path();
    let release = root.join("v9.9.9");
    let name = format!(
        "velme-9.9.9-{}-{}",
        match run(Command::new("uname").arg("-m")).stdout.as_slice() {
            b"arm64\n" | b"aarch64\n" => "aarch64",
            _ => "x86_64",
        },
        if cfg!(target_os = "macos") {
            "apple-darwin"
        } else {
            "unknown-linux-gnu"
        }
    );
    let archive = format!("{name}.tar.gz");
    fs::create_dir_all(release.join(&name)).unwrap();
    let package = |script: &str| {
        fs::write(release.join(&name).join("velme"), script).unwrap();
        run(Command::new("tar")
            .current_dir(&release)
            .args(["-czf", &archive, &name]));
        Sha256::digest(fs::read(release.join(&archive)).unwrap())
    };
    let stub = "#!/bin/sh\necho velme 9.9.9\n";
    let digest = package(stub);
    let checksum = format!("{digest:x}  {archive}\n");
    let sums = release.join("SHA256SUMS");
    fs::write(&sums, &checksum).unwrap();

    // Keep a developer's real cosign (and its network access) out of this fixture.
    let bin = root.join("tools");
    fs::create_dir(&bin).unwrap();
    let link_tool = |tool: &str| {
        if let Some(path) = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join(tool))
            .find(|path| path.is_file())
        {
            std::os::unix::fs::symlink(path, bin.join(tool)).unwrap();
        }
    };
    for tool in [
        "awk",
        "grep",
        "sed",
        "tar",
        "gzip",
        "mkdir",
        "mktemp",
        "mv",
        "cp",
        "chmod",
        "rm",
        "uname",
        "sha256sum",
        "shasum",
    ] {
        link_tool(tool);
    }
    check_github_requests(root, &bin, &archive);
    link_tool("curl");
    let mut url = String::from("file://");
    for &byte in root.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            url.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(url, "%{byte:02X}").unwrap();
        }
    }
    let install = |dir: &Path| {
        Command::new("/bin/sh")
            .arg(SCRIPT)
            .args(["--version", "9.9.9", "--dir"])
            .arg(dir)
            .env("VELME_INSTALL_BASE_URL", &url)
            .env("PATH", &bin)
            .env("TMPDIR", root)
            .output()
            .unwrap()
    };
    let dest = root.join("user's install");
    for separator in ["  ", " *"] {
        fs::write(&sums, format!("{digest:x}{separator}{archive}\n")).unwrap();
        let output = install(&dest);
        assert!(output.status.success(), "{output:?}");
        assert!(output.stdout.ends_with(b"velme 9.9.9\n"));
        let stdout = String::from_utf8(output.stdout).unwrap();
        let export = stdout.lines().find(|line| line.starts_with("export PATH=")).unwrap();
        let path = run(Command::new("/bin/sh").env("PATH", "/bin").arg("-c").arg(format!(
            r#"{export}
printf '%s' "$PATH""#
        )));
        assert_eq!(path.stdout, format!("{}/bin:/bin", dest.display()).as_bytes());
    }
    assert_eq!(run(&mut Command::new(dest.join("bin/velme"))).stdout, b"velme 9.9.9\n");
    let rejected = root.join("rejected");
    let reject = |reason: &str| {
        let output = install(&rejected);
        assert!(
            !output.status.success() && String::from_utf8_lossy(&output.stderr).contains(reason),
            "{output:?}"
        );
        assert!(!rejected.exists());
    };
    fs::write(&sums, "").unwrap();
    reject("missing checksum");
    fs::write(&sums, format!("{digest:x}  {archive} backup\n")).unwrap();
    reject("missing checksum");
    fs::write(&sums, checksum.repeat(2)).unwrap();
    reject("duplicate checksum");
    fs::write(&sums, checksum).unwrap();

    let blocked = root.join("blocked");
    let directory = blocked.join("bin/velme");
    fs::create_dir_all(&directory).unwrap();
    let result = install(&blocked);
    assert!(!result.status.success() && String::from_utf8_lossy(&result.stderr).contains("is a directory"));
    assert_eq!(fs::read_dir(directory).unwrap().count(), 0);

    let broken = package("#!/bin/sh\nexit 1\n");
    fs::write(&sums, format!("{broken:x}  {archive}\n")).unwrap();
    let failed = install(&dest);
    assert!(!failed.status.success() && failed.stdout.is_empty(), "{failed:?}");
    assert_eq!(fs::read_to_string(dest.join("bin/velme")).unwrap(), stub);
    assert_eq!(fs::read_dir(dest.join("bin")).unwrap().count(), 1);

    let cosign = bin.join("cosign");
    fs::write(&cosign, "#!/bin/sh\necho rejected >&2\nexit 1\n").unwrap();
    run(Command::new("chmod").arg("755").arg(cosign));
    reject("rejected");
    fs::write(release.join(archive), "tampered").unwrap();
    reject("checksum mismatch");
}

#[test]
fn ac_rel_08_shellcheck() {
    if Command::new("shellcheck").arg("--version").output().is_ok() {
        run(Command::new("shellcheck").arg(SCRIPT));
    }
}
