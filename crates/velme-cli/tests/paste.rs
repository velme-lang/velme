//! Manual synthesis through the native binary.
#![allow(clippy::expect_used, clippy::indexing_slicing)]
use serde_json::Value;
use std::{fs, io::Write, path::Path, process::Stdio};
use velme_test_support::velme_command;

const SOURCE: &str = "language: velme/0.3

goal Double(n: Number) -> Number:
    plan: \"Double it.\"
    examples:
        - Double(2) == 4

goal Plus(n: Number) -> Number:
    call:
        d = Double(n)
    plan: \"Add one to the double.\"
    examples:
        - Plus(2) == 5
";
const FIRST: &str = r#"{"body":"return n * 2"}"#;
const LAST: &str = r#"{"body":"return d + 1"}"#;
const BAD: &str = r#"{"body":"return 987654"}"#;

fn run(dir: &Path, args: &[&str], input: &str, code: i32) -> Value {
    let json = invoke(dir, "build", args, input, code);
    if code == 64 {
        assert!(json.to_string().contains("VL0902"), "{json}");
    }
    json["summary"]["paste"].clone()
}

fn invoke(dir: &Path, command: &str, args: &[&str], input: &str, code: i32) -> Value {
    let mut cmd = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"));
    cmd.args([command, "game.velme", "--provider", "paste", "--json"]);
    if args == ["tty"] {
        cmd.env("VELME_TEST_PASTE_TTY", "1");
    } else {
        cmd.args(args);
    }
    let mut child = cmd
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("build");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("reply");
    let out = child.wait_with_output().expect("output");
    let json: Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(
        out.status.code(),
        Some(code),
        "{} {}",
        json.to_string().chars().take(600).collect::<String>(),
        String::from_utf8_lossy(&out.stderr)
            .chars()
            .take(100)
            .collect::<String>()
    );
    // P7b3b review #13: the accepted terminal retry needs two visible, screened prompts.
    if args == ["tty"] && input.starts_with(BAD) && code == 0 {
        let displayed = String::from_utf8(out.stderr).expect("prompts");
        let prompts: Vec<_> = displayed.split("End the reply with :end on its own line.").collect();
        assert_eq!(prompts.len(), 3);
        for text in &prompts[..2] {
            assert!(text.contains("Add one to the double.") && !text.contains("987654"));
        }
        assert!(!prompts[0].contains("Retry:"));
        assert!(prompts[1].contains("Retry: VL0503"));
    }
    if json["summary"]["paste"].is_object() {
        assert!(json.to_string().contains("VL0408"));
    }
    json
}

#[test]
fn ac_synth_124_paste_cli_continuation() {
    for mode in ["-", "reply", "tty"] {
        if mode == "tty" && !cfg!(feature = "test-provider") {
            continue;
        }
        let dir = project(mode, SOURCE);
        let src = dir.join("game.velme");
        let lock = dir.join("velme.lock");
        if mode == "tty" {
            let pending = run(&dir, &["tty"], FIRST, 2);
            assert_eq!(pending["goal"], "Double");
            assert!(!lock.exists());
            let pending = run(&dir, &["tty"], &format!("{FIRST}\r\n:end\r\n{BAD}"), 2);
            assert_eq!(pending["goal"], "Plus");
            let partial = fs::read_to_string(&lock).expect("verified before EOF");
            assert!(partial.contains("Double") && !partial.contains("Plus"));
            run(&dir, &["tty"], &format!("{BAD}\n:end\n{LAST}\n:end\n"), 0);
        } else {
            let first = run(&dir, &[], "", 2);
            assert_eq!(first["goal"], "Double");
            fs::write(dir.join("velme.toml"), "[synthesis]\nprovider = \"paste\"\n").expect("config");
            let human = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
                .current_dir(&dir)
                .args(["build", "game.velme"])
                .stdin(Stdio::null())
                .output()
                .expect("human");
            let shown = String::from_utf8(human.stdout).expect("output");
            assert_eq!(human.status.code(), Some(2));
            assert!(
                shown.contains("Double it.") && shown.contains(first["continuation"].as_str().expect("continuation"))
            );
            let submit = |p: &Value, text: &str, code| {
                fs::write(dir.join("reply"), text).expect("file");
                run(
                    &dir,
                    &[
                        "--continuation",
                        p["continuation"].as_str().expect("token"),
                        "--paste-reply",
                        mode,
                    ],
                    if mode == "-" { text } else { "" },
                    code,
                )
            };
            assert_eq!(submit(&first, "", 2), first);
            submit(&first, &"x".repeat(128 * 1024 + 1), 64);
            fs::write(&src, format!("{SOURCE}\n")).expect("edit");
            submit(&first, FIRST, 64);
            fs::write(&src, SOURCE).expect("restore");
            let second = submit(&first, FIRST, 2);
            assert_eq!(second["goal"], "Plus");
            let partial = fs::read_to_string(&lock).expect("partial");
            assert!(partial.contains("Double") && !partial.contains("Plus"));
            submit(&first, FIRST, 64);
            fs::write(&lock, format!("{partial}\n")).expect("new generation");
            submit(&second, LAST, 64);
            fs::write(&lock, &partial).expect("original generation");
            let retry = submit(&second, BAD, 2);
            assert_eq!(fs::read_to_string(&lock).expect("lock"), partial);
            let prompt = retry["prompt"].as_str().expect("retry");
            assert!(prompt.contains("Retry: VL") && !prompt.contains("987654"));
            assert_eq!(submit(&retry, "", 2), retry);
            for wrong in ["Plus.0.VL0503", "Double.1.VL0503", "Plus.1.VL0401"] {
                let mut modified = retry.clone();
                let token = retry["continuation"].as_str().expect("retry token");
                modified["continuation"] = token.replacen("Plus.1.VL0503", wrong, 1).into();
                assert_ne!(modified, retry);
                submit(&modified, LAST, 64);
            }
            fs::write(dir.join("velme.toml"), "[synthesis]\nmax_prompt_examples = 0\n").expect("recipe");
            submit(&retry, LAST, 64);
            fs::write(dir.join("velme.toml"), "[synthesis]\nprovider = \"paste\"\n").expect("original recipe");
            submit(&retry, LAST, 0);
            // A stale reply must not republish cached artifacts over a newer generation.
            fs::write(&lock, &partial).expect("another generation");
            submit(&first, FIRST, 64);
            assert_eq!(fs::read_to_string(&lock).expect("unchanged"), partial);
            run(&dir, &[], "", 0);
        }
        assert!(fs::read_to_string(lock).expect("lock").contains("Plus"));
        let log = fs::read_to_string(dir.join(".velme/synth-log.jsonl")).expect("log");
        assert_eq!(log.lines().count(), 3);
        let last: Value = serde_json::from_str(log.lines().last().expect("entry")).expect("record");
        assert_eq!(last["attempt"], 1);
        assert_eq!(last["provider"], "paste");
        assert_eq!(last["model"], "manual");
        assert_eq!(last["reply_format"], "notation");
        assert_eq!(last["outcome"], "ok");
        assert!(!log.contains("987654") && !log.contains("Double it."));
    }
}

fn project(name: &str, text: &str) -> std::path::PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("paste").join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("clean");
    }
    fs::create_dir_all(&dir).expect("project");
    fs::write(dir.join("game.velme"), text).expect("source");
    dir
}

fn submit_stdin(dir: &Path, pending: &Value, input: &str) -> Value {
    run(
        dir,
        &[
            "--continuation",
            pending["continuation"].as_str().expect("token"),
            "--paste-reply",
            "-",
        ],
        input,
        2,
    )
}

#[test]
fn paste_retry_preserves_repeat_stop_and_screens_malformed_replies() {
    let dir = project("repeat", SOURCE);
    let first = run(&dir, &[], "", 2);
    let malformed = r#"{"question":"SECRET?"}"#;
    let retry = submit_stdin(&dir, &first, malformed);
    let text = retry["prompt"].as_str().expect("retry");
    assert!(text.ends_with("Retry: VL0401") && !text.contains("SECRET"));
    assert!(
        submit_stdin(&dir, &retry, malformed).is_null(),
        "two identical failures stop"
    );
    let log = fs::read_to_string(dir.join(".velme/synth-log.jsonl")).expect("log");
    assert_eq!(log.lines().count(), 2);
    assert!(!log.contains("SECRET"));
    assert!(!dir.join("velme.lock").exists());
}

#[test]
fn paste_explicit_retries_exhaust_the_configured_limit() {
    let dir = project("exhaustion", SOURCE);
    fs::write(
        dir.join("velme.toml"),
        "[synthesis]\nstop_on_repeat = false\nmax_retries = 2\n",
    )
    .expect("config");
    let mut pending = run(&dir, &[], "", 2);
    for attempt in 0..=2 {
        assert!(
            pending["continuation"]
                .as_str()
                .expect("token")
                .starts_with(&format!("v1.Double.{attempt}."))
        );
        pending = submit_stdin(&dir, &pending, "not JSON");
    }
    assert!(pending.is_null());
    let log = fs::read_to_string(dir.join(".velme/synth-log.jsonl")).expect("log");
    assert_eq!(log.lines().count(), 3);
    assert!(!dir.join("velme.lock").exists());
}

#[test]
fn paste_reverified_cached_send_candidate_is_absent_even_on_retry() {
    // P7b3b review #12: reverify the cached parent with the new descendant send result.
    let source = r#"language: velme/0.5

goal Child(flag: Boolean) -> Boolean:
    effects send
    plan: "Start with true."
    examples:
        - Child(true) == true given:
            request("dst", "POST", "{}", "{}") == HttpResponse(status: 200, headers: [], body: "cached-stub-sentinel-987654")

goal Parent() -> Text:
    effects send
    call:
        value = Child(false)
    plan: "Use the child value."
    examples:
        - Parent() == "expected"
"#;
    let dir = project("cached", source);
    let child = run(&dir, &[], "", 2);
    let parent = submit_stdin(&dir, &child, r#"{"body":"return True"}"#);
    assert_eq!(parent["goal"], "Parent");
    let old = r#"{"body":"return \"expected\" if value else \"cached-stub-sentinel-987654\""}"#;
    run(
        &dir,
        &[
            "--continuation",
            parent["continuation"].as_str().expect("parent"),
            "--paste-reply",
            "-",
        ],
        old,
        0,
    );
    fs::write(
        dir.join("game.velme"),
        source.replace("Start with true.", "Use the input."),
    )
    .expect("edit");
    let child = run(&dir, &[], "", 2);
    let parent = submit_stdin(&dir, &child, r#"{"body":"return flag"}"#);
    let retry = submit_stdin(&dir, &parent, old);
    assert_eq!(submit_stdin(&dir, &retry, ""), retry);
    for p in [&parent, &retry] {
        assert_eq!(p["goal"], "Parent");
        let text = p["prompt"].as_str().expect("prompt");
        assert!(text.contains("Retry: VL0502") && !text.contains("cached-stub-sentinel") && !text.contains("987654"));
    }
}

#[test]
fn paste_requires_paired_flags_and_respects_offline_and_locked() {
    let dir = project("flags", SOURCE);
    for flags in [
        &["--continuation", "missing"][..],
        &["--paste-reply", "-"],
        &["--continuation", "bad", "--paste-reply", "-"],
    ] {
        run(&dir, flags, "", 64);
    }
    assert!(run(&dir, &["--offline"], "", 2).is_null());
    assert!(run(&dir, &["--locked"], "", 4).is_null());
    assert!(!dir.join(".velme/synth-log.jsonl").exists());
}

#[cfg(feature = "test-provider")]
#[test]
fn p7b3b_arch_4_terminal_stale_or_unreadable_while_waiting_for_second_goal() {
    // P7b3b review #1 and #13: edit between actual prompts after A was staged.
    use std::io::{BufRead, BufReader};
    for path in ["game.velme", "velme.lock", "unreadable"] {
        let dir = project(&format!("edit-{path}"), SOURCE);
        let mut child = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
            .current_dir(&dir)
            .args(["build", "game.velme", "--provider", "paste", "--json"])
            .env("VELME_TEST_PASTE_TTY", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("build");
        let mut input = child.stdin.take().expect("stdin");
        let mut prompts = BufReader::new(child.stderr.take().expect("prompts")).lines();
        writeln!(input, "{FIRST}\n:end").expect("first");
        for plan in ["Double it.", "Add one to the double."] {
            let mut text = String::new();
            let mut delimited = false;
            for line in prompts.by_ref().take(10000) {
                let line = line.expect("prompt");
                if line == "End the reply with :end on its own line." {
                    delimited = true;
                    break;
                }
                text.push_str(&line);
            }
            assert!(delimited && text.contains(plan));
        }
        let unreadable = path == "unreadable";
        if unreadable {
            fs::create_dir(dir.join("velme.lock")).expect("nonregular");
        } else {
            fs::write(dir.join(path), "concurrent edit").expect("edit");
        }
        writeln!(input, "{LAST}\n:end").expect("second");
        drop(input);
        let out = child.wait_with_output().expect("output");
        assert_eq!(out.status.code(), Some(64));
        let output = String::from_utf8_lossy(&out.stdout);
        if unreadable {
            assert!(output.contains("VL0901") && output.contains("velme.lock"));
            assert!(dir.join("velme.lock").is_dir());
        } else {
            assert!(output.contains("VL0902"));
            assert_eq!(
                fs::read_to_string(dir.join(path)).expect("unchanged"),
                "concurrent edit"
            );
        }
        let log = fs::read_to_string(dir.join(".velme/synth-log.jsonl")).expect("log");
        assert_eq!(log.lines().count(), 1);
        assert!(log.contains("Double"));
    }
}

fn submission(pending: &Value) -> [&str; 4] {
    [
        "--continuation",
        pending["continuation"].as_str().expect("token"),
        "--paste-reply",
        "-",
    ]
}

// P7b3b review #2 and #10.
#[test]
fn p7b3b_arch_4_nonregular_writer_lock_refuses_publication() {
    let refused = |dir: &Path| {
        let pending = run(dir, &[], "", 2);
        let error = invoke(dir, "build", &submission(&pending), FIRST, 64);
        assert!(error.to_string().contains("VL0901"), "{error}");
        assert!(!dir.join("velme.lock").exists());
    };
    let dir = project("writer-directory", SOURCE);
    let ignore = dir.join(".velme/.gitignore");
    fs::create_dir_all(&ignore).expect("nonregular ignore");
    refused(&dir);
    assert!(ignore.is_dir());
    #[cfg(unix)]
    {
        let dir = project("writer-link", SOURCE);
        fs::create_dir(dir.join(".velme")).expect("project directory");
        let ignore = dir.join(".velme/.gitignore");
        let target = dir.join("local-ignore");
        fs::write(&target, "custom\n").expect("target");
        std::os::unix::fs::symlink(&target, &ignore).expect("linked ignore");
        refused(&dir);
        assert!(ignore.is_symlink());
        assert_eq!(fs::read(target).expect("unchanged target"), b"custom\n");
    }
}

#[test]
fn paste_file_errors_use_vl0901_and_name_the_path() {
    let dir = project("unreadable", SOURCE);
    let pending = run(&dir, &[], "", 2);
    let too_long = "x".repeat(16 * 1024 + 1);
    let error = invoke(
        &dir,
        "build",
        &["--continuation", &too_long, "--paste-reply", "-"],
        "",
        64,
    )
    .to_string();
    assert!(error.contains("VL0902") && error.contains("16 KiB"), "{error}");
    let mut args = submission(&pending);
    for path in ["missing.json", "directory"] {
        if path == "directory" {
            fs::create_dir(dir.join(path)).expect("not regular");
        }
        args[3] = path;
        let error = invoke(&dir, "build", &args, "", 64).to_string();
        assert!(
            error.contains("VL0901") && error.contains(path) && !error.contains("128 KiB"),
            "{error}"
        );
    }
    let lock = dir.join("velme.lock");
    fs::File::create(&lock)
        .expect("lock")
        .set_len(velme_runtime::MAX_LOCK_BYTES + 1)
        .expect("oversized lock");
    let error = invoke(&dir, "build", &[], "", 64).to_string();
    assert!(error.contains("VL0901") && error.contains("velme.lock"), "{error}");
    fs::remove_file(&lock).expect("discard oversized lock");
    fs::create_dir(&lock).expect("nonregular lock");
    let error = invoke(&dir, "build", &[], "", 64).to_string();
    assert!(error.contains("VL0901") && error.contains("velme.lock"), "{error}");
    assert!(!dir.join(".velme/synth-log.jsonl").exists());
}

// P7b3b review #3.
#[test]
fn paste_resume_skips_terminal_failures_and_builds_independent_goals() {
    let source = SOURCE.replace("    call:\n        d = Double(n)\n", "");
    let dir = project("independent", &source);
    fs::write(dir.join("velme.toml"), "[synthesis]\nmax_retries = 0\n").expect("config");
    let first = run(&dir, &[], "", 2);
    let second = submit_stdin(&dir, &first, BAD);
    assert_eq!(second["goal"], "Plus");
    let token = second["continuation"].as_str().expect("second");
    assert!(token.contains("Double:VL0403") && !token.contains("987654"));
    let altered = token.replace("Double:VL0403", "Double:VL0611");
    run(&dir, &["--continuation", &altered, "--paste-reply", "-"], FIRST, 64);
    assert_eq!(submit_stdin(&dir, &second, ""), second);
    let done = invoke(&dir, "build", &submission(&second), r#"{"body":"return n * 2 + 1"}"#, 2);
    assert!(done["summary"]["paste"].is_null());
    let results = done.to_string();
    assert!(
        results.contains("VL0403") && results.contains("Double") && results.contains("failed"),
        "{done}"
    );
    let lock = fs::read_to_string(dir.join("velme.lock")).expect("only Plus");
    assert!(lock.contains("Plus") && !lock.contains("Double"));
    let log = fs::read_to_string(dir.join(".velme/synth-log.jsonl")).expect("log");
    assert_eq!(log.lines().count(), 2);
}

// P7b3b review #4.
#[test]
fn paste_resume_counts_causes_and_stops_on_repeated_example() {
    for (scenario, attempts, expected) in [
        ("same", vec![BAD, BAD], "2 of 2 tries, stopped after 2 attempts"),
        ("majority", vec![BAD, BAD, "broken"], "2 of 3 tries"),
        ("tie", vec![BAD, "broken"], "1 of 2 tries"),
    ] {
        let dir = project(scenario, SOURCE);
        if scenario != "same" {
            fs::write(
                dir.join("velme.toml"),
                format!(
                    "[synthesis]\nstop_on_repeat = false\nmax_retries = {}\n",
                    attempts.len() - 1
                ),
            )
            .expect("config");
        }
        let mut pending = run(&dir, &[], "", 2);
        for input in &attempts[..attempts.len() - 1] {
            pending = submit_stdin(&dir, &pending, input);
            let token = pending["continuation"].as_str().expect("token");
            assert!(!token.contains("987654") && !token.contains("Double it."));
            let tampered = token.replace("~example-1~", "~example-2~");
            assert_ne!(tampered, token);
            run(&dir, &["--continuation", &tampered, "--paste-reply", "-"], FIRST, 64);
        }
        let done = invoke(&dir, "build", &submission(&pending), attempts.last().expect("last"), 2);
        let output = done.to_string();
        assert!(output.contains("VL0403") && output.contains(expected), "{output}");
        if scenario == "majority" {
            assert!(output.contains("example 1 failed (VL0502) (2 of 3 tries)"), "{output}");
        } else if scenario == "tie" {
            assert!(
                output.contains("the reply was not a usable reply (1 of 2 tries)"),
                "{output}"
            );
        }
        if scenario != "same" {
            assert!(
                output.contains("Another attempt failed differently:") && output.contains("example 1"),
                "{output}"
            );
        }
        assert!(done["summary"]["paste"].is_null());
        assert!(!dir.join("velme.lock").exists());
    }
}

// P7b3b review #6.
#[test]
fn paste_delegated_build_accepts_its_continuation() {
    let dir = project("delegated", SOURCE);
    let mut pending = invoke(&dir, "test", &["--build"], "", 2);
    for (answer, code) in [(FIRST, 2), (LAST, 0)] {
        let mut args = vec!["--build"];
        args.extend(submission(&pending["summary"]["paste"]));
        pending = invoke(&dir, "test", &args, answer, code);
    }
    assert!(
        fs::read_to_string(dir.join("velme.lock"))
            .expect("lock")
            .contains("Plus")
    );
}

// P7b3b review #7.
#[test]
fn paste_log_measures_raw_submissions_without_retaining_them() {
    let dir = project("log", SOURCE);
    let first = run(&dir, &[], "", 2);
    let truncated = format!("PRIVATE\n```json\n{FIRST}");
    let retry = submit_stdin(&dir, &first, &truncated);
    let fenced = format!("{truncated}\n```\nDone\n");
    let second = submit_stdin(&dir, &retry, &fenced);
    assert_eq!(second["goal"], "Plus");
    let log = fs::read_to_string(dir.join(".velme/synth-log.jsonl")).expect("log");
    assert!(!log.contains("PRIVATE") && !log.contains("return n"));
    let records: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).expect("record"))
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["cause"], "malformed");
    assert_eq!(records[0]["reply_bytes"], truncated.len());
    assert_eq!(records[1]["reply_bytes"], fenced.len());
    assert_eq!(records[1]["outcome"], "ok");
}

// Recalculate the public checksum as a caller can. These cases must fail on the
// semantics of the fields, even when all bytes have the right checksum.
fn reissued(dir: &Path, pending: &Value, edit: impl FnOnce(&mut [String])) -> String {
    let original = pending["continuation"].as_str().expect("token");
    let (scope, _) = original.rsplit_once('.').expect("scope");
    let mut fields: Vec<_> = scope.split('.').map(String::from).collect();
    edit(&mut fields);
    let scope = fields.join(".");
    let revision = blake3::hash(&fs::read(dir.join("game.velme")).expect("source"));
    let generation = fs::read(dir.join("velme.lock"))
        .map(|v| blake3::hash(&v).to_string())
        .unwrap_or_default();
    let hash =
        blake3::hash(format!("velme/paste-continuation\0game.velme\0{revision}\0{generation}\0{scope}").as_bytes());
    format!("{scope}.{hash}")
}

fn refused(dir: &Path, token: &str, reply: &str) -> Value {
    let before = || [dir.join("velme.lock"), dir.join(".velme/synth-log.jsonl")].map(|path| fs::read(path).ok());
    let original = before();
    let error = invoke(
        dir,
        "build",
        &["--continuation", token, "--paste-reply", "-"],
        reply,
        64,
    );
    assert!(error.to_string().contains("VL0902") && error["summary"]["paste"].is_null());
    assert_eq!(original, before());
    error
}

// P7b3b arch #1 and #7. A checksum grants no authority over build order or verification.
#[test]
fn p7b3b_arch_1_untrusted_terminal_history() {
    let source = SOURCE.replace("    call:\n        d = Double(n)\n", "");
    let dir = project("history", &source);
    let first = run(&dir, &[], "", 2);
    assert_eq!(reissued(&dir, &first, |_| {}), first["continuation"]);
    for bad in ["Plus:VL0403", "Unknown:VL0403", "Double:VL0403"] {
        refused(&dir, &reissued(&dir, &first, |s| s[5] = bad.into()), FIRST);
    }
    fs::write(dir.join("velme.toml"), "[synthesis]\nmax_retries = 0\n").expect("config");
    let second = submit_stdin(&dir, &first, BAD);
    for bad in [
        "Double:VL0408",
        "Double:VL0607",
        "Double:VL0403,Double:VL0403",
        "Double:VL0403,",
    ] {
        refused(&dir, &reissued(&dir, &second, |s| s[5] = bad.into()), FIRST);
    }
    let (_, tail) = source.split_once("goal Plus").expect("second goal");
    let three = project(
        "order",
        &format!("{source}\ngoal Triple{}", tail.replace("Plus(2)", "Triple(2)")),
    );
    fs::write(three.join("velme.toml"), "[synthesis]\nmax_retries = 0\n").expect("config");
    let first_pending = run(&three, &[], "", 2);
    let next = submit_stdin(&three, &first_pending, BAD);
    let third = submit_stdin(&three, &next, BAD);
    assert_eq!(submit_stdin(&three, &third, ""), third);
    refused(
        &three,
        &reissued(&three, &third, |s| s[5] = "Plus:VL0403,Double:VL0403".into()),
        FIRST,
    );
    let verified = submit_stdin(&dir, &first, FIRST);
    assert!(dir.join("velme.lock").exists());
    refused(
        &dir,
        &reissued(&dir, &verified, |s| s[5] = "Double:VL0403".into()),
        r#"{"body":"return n * 2 + 1"}"#,
    );
}

// P7b3b arch #2. Empty polls must never copy caller text straight into a retry.
#[test]
fn p7b3b_arch_2_screen_recomputed_history_and_locations() {
    let dir = project("screen", SOURCE);
    let first = run(&dir, &[], "", 2);
    let retry = submit_stdin(&dir, &first, r#"{"body":"return ("}"#);
    let token = retry["continuation"].as_str().expect("retry token");
    assert!(token.contains("VL0401@") && token.contains("~notation-"));
    assert_eq!(submit_stdin(&dir, &retry, ""), retry);
    for bad in [
        "VL9999",
        "VL0607",
        "VL0401@0:1",
        "VL0401@1:0",
        "VL0401@01:2",
        "VL0401@1:+1",
        "VL0401@4294967296:1",
        "VL0401@987654:1",
        "VL0401@1:987654",
        "VL0401",
        "VL0401@1:1,VL0401@1:2",
    ] {
        let token = reissued(&dir, &retry, |s| s[3] = bad.into());
        let error = refused(&dir, &token, "");
        assert!(!error.to_string().contains("987654"));
    }
    for (from, to) in [
        ("~notation-", "~untrusted-"),
        ("VL0401~", "VL0502~"),
        ("empty,", "capped,"),
        ("empty,", "other,"),
    ] {
        let token = reissued(&dir, &retry, |s| s[4] = s[4].replace(from, to));
        assert_ne!(token, retry["continuation"]);
        refused(&dir, &token, "");
    }
    let wrong_digest = reissued(&dir, &retry, |s| {
        let (prefix, _) = s[4].rsplit_once('~').expect("digest");
        s[4] = format!("{prefix}~b3:{}", "0".repeat(64));
    });
    refused(&dir, &wrong_digest, FIRST);
    let invalid_ir = submit_stdin(&dir, &first, r#"{"body":"return true"}"#);
    assert!(invalid_ir["prompt"].as_str().expect("prompt").contains("Retry: VL0402"));
    assert_eq!(submit_stdin(&dir, &invalid_ir, ""), invalid_ir);
    let example = submit_stdin(&dir, &first, BAD);
    refused(
        &dir,
        &reissued(&dir, &example, |s| s[4] = s[4].replace("example-1", "example-2")),
        "",
    );
}

// P7b3b arch #3. The complete v1 token is pinned in the JSON golden below.
#[test]
fn p7b3b_arch_3_version_and_canonical_round_trip() {
    let dir = project("version", SOURCE);
    let first = run(&dir, &[], "", 2);
    let retry = submit_stdin(&dir, &first, BAD);
    assert_eq!(submit_stdin(&dir, &retry, ""), retry);
    for (field, value) in [(0, "v2"), (0, ""), (2, "01"), (2, "+1"), (5, "."), (6, "abc")] {
        let token = reissued(&dir, &retry, |s| s[field] = value.into());
        let error = refused(&dir, &token, "");
        assert!(error.to_string().contains("Start the paste build again"));
    }
}

// P7b3b arch #5. The argument error takes precedence over invalid input JSON.
#[test]
fn p7b3b_arch_5_stdin_has_one_consumer() {
    let dir = project("stdin-conflict", SOURCE);
    let first = run(&dir, &[], "", 2);
    let mut args = vec!["--build", "--goal", "Double", "--input", "-"];
    args.extend(submission(&first));
    let error = invoke(&dir, "run", &args, "invalid", 64).to_string();
    assert!(
        error.contains("VL0902") && error.contains("either --input or --paste-reply"),
        "{error}"
    );
    assert!(!dir.join(".velme/synth-log.jsonl").exists());
}

#[test]
fn p7b3b_arch_7_identical_generation_allows_replay() {
    let dir = project("replay", SOURCE);
    let first = run(&dir, &[], "", 2);
    let retry = submit_stdin(&dir, &first, BAD);
    assert_eq!(submit_stdin(&dir, &first, BAD), retry);
    assert_eq!(submit_stdin(&dir, &retry, ""), retry);
    assert!(!dir.join("velme.lock").exists());
}

// P7b3b arch #8. Compare complete schema-validated velme-cli/1 envelopes.
#[test]
fn p7b3b_arch_8_pending_envelopes() {
    let dir = project("envelopes", &SOURCE.replace("    call:\n        d = Double(n)\n", ""));
    fs::write(dir.join("velme.toml"), "[synthesis]\nmax_retries = 0\n").expect("config");
    let first = run(&dir, &[], "", 2);
    let second = submit_stdin(&dir, &first, BAD);
    let retained = invoke(&dir, "build", &submission(&second), "", 2);
    let delegated = invoke(&project("delegated-golden", SOURCE), "test", &["--build"], "", 2);
    for envelope in [&retained, &delegated] {
        velme_test_support::schema::assert_cli_envelope(envelope);
        assert_eq!(envelope["status"], "failed");
        assert!(envelope.to_string().contains("VL0408"));
    }
    insta::assert_snapshot!(
        "retained_pending",
        serde_json::to_string_pretty(&retained).expect("JSON")
    );
    insta::assert_snapshot!(
        "delegated_pending",
        serde_json::to_string_pretty(&delegated).expect("JSON")
    );
}

#[test]
fn screened_continuation_retries_a_rule_at_another_place() {
    let dir = project("place", SOURCE);
    let first = run(&dir, &[], "", 2);
    let bad = r#"{"body":"a = int(n)\nb = float('2')\nreturn n + 'SECRET'"}"#;
    let second = submit_stdin(&dir, &first, bad);
    let prompt = second["prompt"].as_str().expect("retry");
    assert_eq!(prompt.matches("VL0401").count(), 1);
    assert!(!prompt.contains("SECRET"));
    assert_eq!(submit_stdin(&dir, &second, ""), second);
    let moved = r#"{"body":"x = 1\nreturn float(n)"}"#;
    let third = submit_stdin(&dir, &second, moved);
    assert_eq!(submit_stdin(&dir, &third, ""), third);
    let text = third["prompt"].as_str().expect("moved");
    assert!(text.contains("VL0401"));
    assert!(submit_stdin(&dir, &third, moved).is_null());
}
