//! `tools/agent-bridge` (P0c, dev tooling): a build through the real `external` provider against the bridge. The first run
//! queues the request (`VL0408`, R-SYNTH-41) and writes it to `pending/`; an answer written under the same id is accepted
//! by the next run. The bridge is a standard-library Python script, started on a free port of 127.0.0.1.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde_json::json;
use velme_test_support::{repo, velme_command};

const SOURCE: &str = "language: velme/0.3

goal Double(n: Number) -> Number:
    plan: \"Double it.\"
    check:
        - result == n * 2
    examples:
        - Double(2) == 4
";

/// The bridge process, killed when the test is done.
struct Bridge {
    child: Child,
    url: String,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn scrub_secrets(command: &mut Command) {
    let is_secret = |key: &std::ffi::OsStr| key.to_string_lossy().to_ascii_uppercase().starts_with("VELME_SECRET_");
    let explicit: Vec<_> = command
        .get_envs()
        .filter(|(key, _)| is_secret(key))
        .map(|(key, _)| key.to_owned())
        .collect();
    for key in explicit
        .into_iter()
        .chain(std::env::vars_os().map(|(key, _)| key).filter(|key| is_secret(key)))
    {
        command.env_remove(key);
    }
}

fn python() -> &'static str {
    ["python3", "python"]
        .into_iter()
        .find(|p| {
            let mut command = Command::new(p);
            scrub_secrets(&mut command);
            command.arg("--version").output().is_ok_and(|o| o.status.success())
        })
        .expect("python3 on the PATH (tools/agent-bridge is a Python script)")
}

fn start(dir: &Path, token: Option<&str>) -> Bridge {
    let mut command = Command::new(python());
    command
        .arg(repo("tools/agent-bridge/bridge.py"))
        .arg("--answers")
        .arg(dir.join("answers"))
        .arg("--pending")
        .arg(dir.join("pending"))
        .args(["--port", "0"])
        .env_remove("VELME_EXTERNAL_TOKEN")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(token) = token {
        command.args(["--token", token]);
    }
    scrub_secrets(&mut command);
    let mut child = command.spawn().expect("the bridge starts");
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().expect("stdout"))
        .read_line(&mut line)
        .expect("the listening line");
    let url = line
        .trim()
        .strip_prefix("agent-bridge listening on ")
        .unwrap_or_else(|| panic!("unexpected first line {line:?}"))
        .to_owned();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    Bridge { child, url }
}

fn project(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("agent-bridge").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("project directory");
    fs::write(dir.join("game.velme"), SOURCE).expect("source");
    dir
}

/// `velme build` with the external provider at `url`: the exit code and everything it printed.
fn build(dir: &Path, url: &str, token: Option<&str>) -> (i32, String) {
    let mut command = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"));
    command
        .args(["build", "game.velme", "--provider", "external", "--external-url", url])
        .current_dir(dir)
        .env_remove("NO_COLOR")
        .env_remove("VELME_EXTERNAL_URL")
        .env_remove("VELME_EXTERNAL_TOKEN");
    if let Some(token) = token {
        command.env("VELME_EXTERNAL_TOKEN", token);
    }
    let out = command.output().expect("velme runs");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code().expect("an exit code"), text)
}

fn only_file(dir: &Path) -> PathBuf {
    let files: Vec<_> = fs::read_dir(dir)
        .expect("directory")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    files.into_iter().next().expect("one file")
}

/// The first build queues the request and says which id to answer; an answer under that id is accepted by the second.
#[test]
fn p0c_the_bridge_queues_a_request_and_accepts_the_answer() {
    let dir = project("round-trip");
    let bridge = start(&dir, None);

    let (code, text) = build(&dir, &bridge.url, None);
    assert_ne!(code, 0, "{text}");
    assert!(text.contains("VL0408"), "{text}");
    let pending = only_file(&dir.join("pending"));
    let id = pending.file_stem().and_then(|s| s.to_str()).expect("an id").to_owned();
    assert!(text.contains(&id), "the note names the id: {text}");
    let request: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&pending).expect("request")).expect("JSON");
    assert_eq!(request["goal"], "Double");
    assert_eq!(request["reply_format"], "notation");

    // The same request gets the same id, so nothing new is queued.
    let (_, again) = build(&dir, &bridge.url, None);
    assert!(again.contains(&id), "{again}");
    assert_eq!(fs::read_dir(dir.join("pending")).expect("pending").count(), 1);

    let body = json!({"body": "return n * 2\n"});
    fs::write(dir.join("answers").join(format!("{id}.json")), body.to_string()).expect("answer");
    let (code, text) = build(&dir, &bridge.url, None);
    assert_eq!(code, 0, "{text}");
}

/// A question file is passed on as it is, a half-written one is still pending, and one that is not an object is the backend failing.
#[test]
fn p0c_the_bridge_passes_on_a_question_and_refuses_a_broken_answer() {
    let dir = project("answers");
    let bridge = start(&dir, None);
    let (_, _) = build(&dir, &bridge.url, None);
    let id = only_file(&dir.join("pending"))
        .file_stem()
        .and_then(|s| s.to_str())
        .expect("an id")
        .to_owned();
    let answer = dir.join("answers").join(format!("{id}.json"));

    fs::write(&answer, r#"{"question": "Double of what?"}"#).expect("answer");
    let (_, text) = build(&dir, &bridge.url, None);
    assert!(text.contains("Double of what?"), "{text}");

    fs::write(&answer, "not json").expect("answer");
    let (code, text) = build(&dir, &bridge.url, None);
    assert_ne!(code, 0, "{text}");
    assert!(text.contains("VL0408") && text.contains("not valid JSON yet"), "{text}");

    fs::write(&answer, "[1]").expect("answer");
    let (code, text) = build(&dir, &bridge.url, None);
    assert_ne!(code, 0, "{text}");
    assert!(text.contains("VL0406") && text.contains("not a JSON object"), "{text}");
}

/// With a token the bridge refuses a request without it (`VL0405`) and serves one with it.
#[test]
fn p0c_the_bridge_honours_the_bearer_token() {
    let token = "agent-bridge-token-0123";
    let dir = project("token");
    let bridge = start(&dir, Some(token));

    let (code, text) = build(&dir, &bridge.url, None);
    assert_ne!(code, 0);
    assert!(text.contains("VL0405"), "{text}");
    assert_eq!(fs::read_dir(dir.join("pending")).expect("pending").count(), 0);

    let (_, text) = build(&dir, &bridge.url, Some(token));
    assert!(text.contains("VL0408"), "{text}");
    assert!(!text.contains(token), "the token is never shown");
    assert_eq!(fs::read_dir(dir.join("pending")).expect("pending").count(), 1);
}

/// A notation request gets the answer as written (not wrapped), a half-written answer is still pending, and a bad
/// `Content-Length` is a 400 (P0c).
#[test]
fn p0c_the_bridge_follows_the_request_format_and_survives_a_half_written_answer() {
    use std::io::{Read, Write};
    let dir = project("notation");
    fs::write(dir.join("velme.toml"), "[synthesis]\nreply_format = \"notation\"\n").expect("velme.toml");
    let bridge = start(&dir, None);
    let (_, _) = build(&dir, &bridge.url, None);
    let pending = only_file(&dir.join("pending"));
    let id = pending.file_stem().and_then(|s| s.to_str()).expect("an id").to_owned();
    let request: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&pending).expect("request")).expect("JSON");
    assert_eq!(request["reply_format"], "notation");

    let answer = dir.join("answers").join(format!("{id}.json"));
    fs::write(&answer, r#"{"body": "ret"#).expect("half an answer");
    let (_, text) = build(&dir, &bridge.url, None);
    assert!(text.contains("VL0408") && text.contains("not valid JSON yet"), "{text}");

    fs::write(&answer, r#"{"body": "return n * 2"}"#).expect("answer");
    let (code, text) = build(&dir, &bridge.url, None);
    assert_eq!(code, 0, "{text}");

    let mut stream = std::net::TcpStream::connect(bridge.url.trim_start_matches("http://")).expect("connects");
    stream
        .write_all(b"POST /v2/synthesize HTTP/1.1\r\nHost: x\r\nContent-Length: -5\r\n\r\n")
        .expect("writes");
    let mut reply = String::new();
    stream.read_to_string(&mut reply).expect("reads");
    assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
}

#[test]
fn ac_sec_18_start_scrubs_the_actual_bridge_child_environment() {
    const MARKER: &str = "VELME_BRIDGE_SCRUB_TEST";
    const SECRET: &str = "VELME_SECRET_BRIDGE_TEST";
    const VALUE: &str = "bridgetestprivatefixture";
    if std::env::var_os(MARKER).is_none() {
        let probe = project("bridge-environment-probe");
        // Python imports sitecustomize in the same process that runs bridge.py. Record only marker presence.
        fs::write(
            probe.join("sitecustomize.py"),
            r#"import json, os, pathlib, sys
if pathlib.Path(sys.argv[0]).name == 'bridge.py':
    observed = dict(pid=os.getpid(), control=os.environ.get('VELME_BRIDGE_SCRUB_TEST') == 'keep',
                    secret='VELME_SECRET_BRIDGE_TEST' in os.environ)
    pathlib.Path(__file__).with_name('environment.json').write_text(json.dumps(observed))
"#,
        )
        .expect("write child environment probe");
        let status = Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", "ac_sec_18_start_scrubs_the_actual_bridge_child_environment"])
            .env(MARKER, "keep")
            .env(SECRET, VALUE)
            .env("PYTHONPATH", probe)
            .status()
            .expect("test subprocess");
        assert!(status.success());
        return;
    }

    let dir = project("no-secret-namespace");
    let bridge = start(&dir, None);
    let probe = PathBuf::from(std::env::var_os("PYTHONPATH").expect("probe path"));
    let observed = fs::read(probe.join("environment.json")).expect("environment from the running bridge");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&observed).expect("child environment"),
        json!({"pid": bridge.child.id(), "control": true, "secret": false})
    );
    let (_, diagnostic) = build(&dir, &bridge.url, None);
    assert!(
        diagnostic.contains("VL0408") && !diagnostic.contains(VALUE),
        "{diagnostic}"
    );
    let request = fs::read_to_string(only_file(&dir.join("pending"))).expect("provider request");
    assert!(!request.contains(SECRET) && !request.contains(VALUE));
}
