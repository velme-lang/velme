//! The CLI contract (`tooling/40`): inputs, `velme test`, config files and their errors, bad flags, colour, `gc` and
//! `cache clean`, and the artifact criteria that need a hand-written lock. Everything runs the binary on the committed
//! fixture projects or copies of them, and none of it has a provider to reach.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::Value;
use velme_runtime::{Entry, Lock, Store};
use velme_test_support::schema::assert_cli_envelope;
use velme_test_support::scrub::test_command;
use velme_test_support::workload::user_cache;
use velme_test_support::{install, program, read, repo};

#[path = "support/record_host.rs"]
mod record_host;
#[path = "support/send_fixture.rs"]
mod send_fixture;

struct Run {
    stdout: String,
    stderr: String,
    code: i32,
}

fn user_home(project: &Path) -> PathBuf {
    project.with_extension("user-config")
}

/// `velme` in `dir` with `envs` set, and the user's own provider, colour and config settings removed: the user-level config
/// and module cache both point beside `dir`, outside the project, as D-271 and R-SBX-20
/// asks, so a test never reads the developer's own (D-135).
fn velme_env(dir: &Path, args: &[&str], envs: &[(&str, &str)], stdin: &[u8]) -> Run {
    let envs: Vec<_> = envs
        .iter()
        .map(|&(key, value)| (key, std::ffi::OsStr::new(value)))
        .collect();
    velme_env_os(dir, args, &envs, stdin)
}

fn velme_env_os(dir: &Path, args: &[&str], envs: &[(&str, &std::ffi::OsStr)], stdin: &[u8]) -> Run {
    let home = user_home(dir);
    let mut command = test_command(env!("CARGO_BIN_EXE_velme"));
    command
        .args(args)
        .current_dir(dir)
        .env_remove("NO_COLOR")
        .env_remove("VELME_SYNTH_SCRIPT")
        .env_remove("VELME_SYNTH_RECORD")
        .env_remove("VELME_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("VELME_MODEL")
        .env_remove("VELME_EXTERNAL_URL")
        .env_remove("VELME_OLLAMA_URL")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("XDG_CACHE_HOME", user_cache(dir))
        .env("APPDATA", &home)
        .env("LOCALAPPDATA", user_cache(dir))
        .envs(envs.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("velme runs");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin)
        .expect("stdin written");
    let out = child.wait_with_output().expect("velme exits");
    Run {
        stdout: String::from_utf8(out.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(out.stderr).expect("stderr is UTF-8"),
        code: out.status.code().expect("an exit code"),
    }
}

fn velme(dir: &Path, args: &[&str]) -> Run {
    velme_env(dir, args, &[], b"")
}

/// The `--json` envelope `run` printed, which must be valid against the published schema (AC-CLI-12).
fn parsed(run: &Run) -> Value {
    let value: Value = serde_json::from_str(&run.stdout).expect("--json prints one JSON document");
    assert_cli_envelope(&value);
    value
}

/// Every file under `dir` with its bytes, by path from `dir`.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).expect("directory") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let name = path
                    .strip_prefix(dir)
                    .expect("inside")
                    .to_string_lossy()
                    .replace('\\', "/");
                files.insert(name, fs::read(&path).expect("file"));
            }
        }
    }
    files
}

/// A copy of the committed fixture project `name`, in a fresh directory for `test` with an empty [`user_cache`].
fn copy(name: &str, test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli").join(test);
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(user_cache(&dir));
    let _ = fs::remove_dir_all(user_home(&dir));
    fs::create_dir_all(&dir).expect("scratch directory");
    for (file, bytes) in tree(&repo(&format!("tests/fixtures/run/{name}"))) {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().expect("a parent")).expect("directory");
        fs::write(path, bytes).expect("copied");
    }
    dir
}

const ADD: &str = "add.velme";
const DOUBLE: &str = "double_then_add_one.velme";
const PLAYER: &str = "player_summary.velme";

fn codes(envelope: &Value) -> Vec<String> {
    let mut all: Vec<String> = envelope["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .map(|d| d["code"].as_str().expect("a code").to_owned())
        .collect();
    for result in envelope["results"].as_array().expect("results") {
        for d in result["diagnostics"].as_array().expect("diagnostics") {
            all.push(d["code"].as_str().expect("a code").to_owned());
        }
    }
    all
}

// ---- check, inputs, test ----

/// `velme check` on a valid, locked file prints the five ✓ lines and exits 0; on a type error it exits 1 with the code and
/// a source caret (AC-CLI-01).
#[test]
fn ac_cli_01_check_prints_five_lines_and_a_type_error_exits_1_with_a_caret() {
    let dir = copy("add", "ac_cli_01");
    let run = velme(&dir, &["check", ADD]);
    assert_eq!(
        (run.stdout.as_str(), run.stderr.as_str(), run.code),
        (
            "✓ Parsed\n✓ Types valid\n✓ Call graph valid\n✓ IR valid        (1 goal locked)\n✓ Checks valid\n",
            "",
            0
        )
    );
    fs::write(
        dir.join("bad.velme"),
        "language: velme/0.3\n\ngoal Show(p: Playr) -> Number:\n    plan: \"Show it.\"\n",
    )
    .expect("source");
    let run = velme(&dir, &["check", "bad.velme"]);
    assert_eq!(run.code, 1, "{}", run.stderr);
    assert!(run.stderr.contains("[VL0201]"), "{}", run.stderr);
    assert!(run.stderr.contains("bad.velme:3:"), "{}", run.stderr);
    assert!(run.stderr.contains("───"), "a caret span: {}", run.stderr);
    assert!(!run.stdout.contains("Checks valid"), "{}", run.stdout);
}

/// `--arg` overrides a key of `--input`; a missing record field exits 64 with `VL0902` naming the field and its type
/// (AC-CLI-04, R-CLI-07).
#[test]
fn ac_cli_04_arg_overrides_input_and_a_missing_field_is_vl0902() {
    let dir = copy("add", "ac_cli_04");
    fs::write(dir.join("in.json"), r#"{"a": 1, "b": 2}"#).expect("input");
    let run = velme(&dir, &["run", ADD, "--goal", "Add", "--input", "in.json", "--json"]);
    assert_eq!(parsed(&run)["results"][0]["result"], 3);
    let run = velme(
        &dir,
        &[
            "run", ADD, "--goal", "Add", "--input", "in.json", "--arg", "a=10", "--json",
        ],
    );
    assert_eq!(parsed(&run)["results"][0]["result"], 12);
    let run = velme_env(
        &dir,
        &["run", ADD, "--goal", "Add", "--input", "-", "--arg", "b=5", "--json"],
        &[],
        br#"{"a": 1}"#,
    );
    assert_eq!(parsed(&run)["results"][0]["result"], 6);

    let dir = copy("player_summary", "ac_cli_04_record");
    let run = velme(
        &dir,
        &[
            "run",
            PLAYER,
            "--goal",
            "FindBadge",
            "--arg",
            r#"player={"name":"Lina","score":9}"#,
        ],
    );
    assert_eq!(run.code, 64, "{}", run.stderr);
    assert!(run.stderr.contains("[VL0902]"), "{}", run.stderr);
    assert!(
        run.stderr.contains("`player`") && run.stderr.contains("Player") && run.stderr.contains("`jump_height`"),
        "{}",
        run.stderr
    );
}

/// The call lines of a run come in source order, every time, for a goal whose calls run at the same time (AC-CLI-06, D-9).
#[test]
fn ac_cli_06_call_lines_keep_source_order_across_100_runs() {
    let dir = copy("level_summary", "ac_cli_06");
    let args = [
        "run",
        "level_summary.velme",
        "--goal",
        "CreateLevelSummary",
        "--arg",
        r#"level={"enemy_count":7,"treasure_count":3,"base_score":120}"#,
    ];
    let first = velme(&dir, &args);
    assert_eq!(first.code, 0, "{}", first.stderr);
    let lines: Vec<&str> = first.stdout.lines().take(6).collect();
    let names: Vec<&str> = lines
        .iter()
        .map(|l| l.split_whitespace().next().expect("a name"))
        .collect();
    assert_eq!(
        names,
        [
            "CountEnemies",
            "CountTreasures",
            "CalculateLevelScore",
            "RateDifficulty",
            "CalculateReward",
            "CreateLevelSummary"
        ]
    );
    for _ in 0..100 {
        assert_eq!(velme(&dir, &args).stdout, first.stdout);
    }
}

#[test]
fn ac_cli_10_test_runs_examples_before_generated_inputs_for_leaf_and_composite_goals() {
    test_runs_examples_before_generated_inputs("ac_cli_10");
}

/// AC-CLI-10's body, and a check failing on an example's input is reported as it is on a generated input (D-138).
#[test]
fn ac_goal_17_checks_run_on_examples_and_fail_as_on_generated_inputs() {
    let on_example = test_runs_examples_before_generated_inputs("ac_goal_17");
    // `add_broken` without its examples, so `velme test` goes straight to the generated inputs, where `a * b` fails too.
    let dir = copy("add_broken", "ac_goal_17_generated");
    let source = read(&dir.join(ADD));
    let source = &source[..source.find("    examples:").expect("the examples block")];
    fs::write(dir.join(ADD), source).expect("source");
    let a = serde_json::json!({"kind": "input", "name": "a"});
    let b = serde_json::json!({"kind": "input", "name": "b"});
    let number = serde_json::json!({"t": "Number"});
    let ir = serde_json::json!({
        "effects": [], "ir_version": "0.4", "builtins_version": "0.4", "goal": "Add", "types": {},
        "domains": {}, "inputs": [["a", number], ["b", number]], "output": number,
        "body": {"kind": "binary", "op": "mul", "left": a, "right": b}
    });
    install(&dir, ADD, &program(source), &ir.to_string());
    let run = velme(&dir, &["test", ADD, "--json"]);
    assert_eq!(run.code, 3, "{}", run.stderr);
    let envelope = parsed(&run);
    assert_eq!(codes(&envelope), ["VL0501"]);
    let on_generated = envelope["results"][0]["diagnostics"][0].clone();
    // The same code, severity, file and message, and both runs exit 3 with the goal marked failed.
    let headline = |d: &Value| {
        (
            d["code"].clone(),
            d["severity"].clone(),
            d["file"].clone(),
            d["message"].clone(),
        )
    };
    assert_eq!(headline(&on_generated), headline(&on_example));
    let run = velme(&dir, &["test", ADD]);
    assert_eq!((run.stdout.as_str(), run.code), ("Add  ✗\n", 3), "{}", run.stderr);
}

/// `velme test` runs the `examples:` first, for a goal with calls as for a leaf, and reports a failing example with what it
/// was given, expected and got; the generated inputs follow only when the examples pass (AC-CLI-10, D-107). Projects are
/// copied under `name`; returns the first check failure on an example of `add_broken`.
fn test_runs_examples_before_generated_inputs(name: &str) -> Value {
    let dir = copy("double_then_add_one", name);
    let run = velme(&dir, &["test", DOUBLE]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(lines.len(), 3, "{}", run.stdout);
    assert!(
        lines[0].starts_with("Double  ✓ 0 examples, ") && lines[0].contains(" generated inputs"),
        "{}",
        run.stdout
    );
    // The composite goal: its one example and generated inputs, through the goals it calls.
    assert!(lines[2].starts_with("Main  ✓ 1 example, "), "{}", run.stdout);

    // A leaf that fails its examples: each failing example is reported with what it was given, expected and got, and the
    // generated inputs never run, so nothing but the three examples and their checks is in the report.
    let broken = copy("add_broken", &format!("{name}_broken"));
    let run = velme(&broken, &["test", ADD, "--json"]);
    assert_eq!(run.code, 3, "{}", run.stderr);
    let envelope = parsed(&run);
    assert_eq!(
        codes(&envelope),
        ["VL0502", "VL0501", "VL0502", "VL0501", "VL0502", "VL0501"]
    );
    let message = envelope["results"][0]["diagnostics"][0]["message"]
        .as_str()
        .expect("a message");
    assert_eq!(message, "For Add(2, 3), `Add` gave 6 but the example expects 5.");
    assert_eq!(envelope["results"][0]["trust"]["examples_rerun"], true);
    let on_example = envelope["results"][0]["diagnostics"][1].clone();
    let run = velme(&broken, &["test", ADD]);
    assert!(run.stderr.contains("[VL0502]"), "{}", run.stderr);

    // A goal with calls runs through the goals it calls: a wrong child fails the composite's run.
    let source = read(&dir.join(DOUBLE));
    let number = serde_json::json!({"t": "Number"});
    let input = serde_json::json!({"kind": "input", "name": "x"});
    let literal = |n: i64| serde_json::json!({"kind": "literal", "type": number, "value": n});
    let ir = serde_json::json!({
        "effects": [], "ir_version": "0.4", "builtins_version": "0.4", "goal": "AddOne", "types": {},
        "domains": {}, "inputs": [["x", number]], "output": number,
        "body": {"kind": "binary", "op": "add", "left": input, "right": literal(2)}
    });
    install(&dir, DOUBLE, &program(&source), &ir.to_string());
    let run = velme(&dir, &["test", DOUBLE, "--goal", "Main", "--json"]);
    assert_eq!(run.code, 3, "{}", run.stderr);
    let envelope = parsed(&run);
    assert_eq!(codes(&envelope), ["VL0501"]);
    let message = envelope["results"][0]["diagnostics"][0]["message"]
        .as_str()
        .expect("a message");
    assert!(message.contains("`Main` failed because `AddOne` failed"), "{message}");
    // The wrong child fails its own check on a generated input, which is what the leaf's test reports.
    let run = velme(&dir, &["test", DOUBLE, "--goal", "AddOne", "--json"]);
    assert_eq!(run.code, 3, "{}", run.stderr);
    assert_eq!(codes(&parsed(&run)), ["VL0501"]);
    let run = velme(&dir, &["test", DOUBLE, "--goal", "Main"]);
    assert!(run.stdout.starts_with("Main  ✗\n"), "{}", run.stdout);
    assert!(run.stderr.contains("[VL0501]"), "{}", run.stderr);
    on_example
}

/// `run --json` for a goal with calls has one result for the requested goal, with `calls` in source order (AC-CLI-26).
#[test]
fn ac_cli_26_a_composite_run_has_one_result_with_its_calls_in_source_order() {
    let dir = copy("player_summary", "ac_cli_26");
    let run = velme(
        &dir,
        &[
            "run",
            PLAYER,
            "--goal",
            "BuildPlayerSummary",
            "--arg",
            r#"player={"name":"Lina","jump_height":3,"score":820}"#,
            "--json",
        ],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    let envelope = parsed(&run);
    let results = envelope["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["goal"], "BuildPlayerSummary");
    assert_eq!(
        results[0]["calls"],
        serde_json::json!([
            {"binding": "score", "goal": "CalculateScore", "status": "ok"},
            {"binding": "badge", "goal": "FindBadge", "status": "ok"}
        ])
    );
    // A leaf has no calls to list.
    let run = velme(
        &dir,
        &[
            "run",
            PLAYER,
            "--goal",
            "CalculateScore",
            "--arg",
            r#"player={"name":"L","jump_height":1,"score":5}"#,
            "--json",
        ],
    );
    assert!(parsed(&run)["results"][0].get("calls").is_none());
}

#[test]
fn ac_run_26_stopped_run_has_no_calls_in_the_envelope_and_names_the_limit() {
    use velme_test_support::goal_id;
    use velme_test_support::ir_json::{input, local, number, numbers};

    let dir = copy("add", "ac_run_26_stopped");
    let source = "language: velme/0.3\n\ngoal Work(n: Number) -> Number:\n    plan: \"Return n.\"\n\ngoal Main(xs: List<Number>) -> List<Number>:\n    budget calls=3\n    call:\n        ys = for x in xs: Work(x)\n    plan: \"Return ys.\"\n";
    let file = "limits.velme";
    fs::write(dir.join(file), source).expect("source");
    let program = program(source);
    for (name, inputs, output, body) in [
        ("Work", serde_json::json!([["n", number()]]), number(), input("n")),
        ("Main", serde_json::json!([["xs", numbers()]]), numbers(), local("ys")),
    ] {
        let calls = velme_check::calls(&program, goal_id(&program, name)).expect("calls");
        let ir = serde_json::json!({"effects": [], "ir_version": "0.4", "builtins_version": "0.4", "goal": name,
            "types": {}, "domains": {}, "inputs": inputs, "output": output, "calls": calls, "body": body});
        install(&dir, file, &program, &ir.to_string());
    }
    let args = ["trace", file, "--goal", "Main", "--arg", "xs=[1,2,3]", "--json"];
    let run = velme(&dir, &args);
    assert_eq!(run.code, 3, "{}", run.stderr);
    let envelope = parsed(&run);
    assert_eq!(codes(&envelope), ["VL0611"]);
    assert!(envelope["results"][0].get("calls").is_none());
    assert_eq!(envelope["results"][0]["trace"]["stopped"], true);
    assert_eq!(envelope["results"][0]["trace"]["stopped_by"], "calls:Main");
    // P9d3 R1 F5: resolved source budget survives the stop.
    assert_eq!(envelope["results"][0]["trust"]["effective_limits"]["max_goal_calls"], 3);
    assert_eq!(envelope["results"][0]["trace"]["goal"]["calls"], serde_json::json!([]));
    let run = velme(&dir, &["trace", file, "--goal", "Main", "--arg", "xs=[1,2,3]", "-v"]);
    assert_eq!(run.code, 3, "{}", run.stderr);
    assert!(run.stderr.contains("calls:Main"), "{}", run.stderr);
    let too_many = format!("xs=[{}]", vec!["1"; 10_001].join(","));
    let run = velme(&dir, &["run", file, "--goal", "Main", "--arg", &too_many, "--json"]);
    assert_eq!(codes(&parsed(&run)), ["VL0606"]);
}

// P4d2 review F6: every committed run fixture and example goal has an uncut, unstopped trace.
#[test]
fn ac_run_45_golden_traces_have_no_truncation_or_stop() {
    use velme_sema::hir::{GoalId, Program, Type};
    fn sample(program: &Program, ty: &Type) -> Value {
        match ty {
            Type::Number => serde_json::json!(1),
            Type::Text => serde_json::json!("Lina"),
            Type::Date => serde_json::json!("2024-02-29"),
            Type::Boolean => serde_json::json!(true),
            Type::Nothing | Type::Optional(_) => Value::Null,
            Type::List(_) => serde_json::json!([]),
            Type::Record(id) => Value::Object(
                program.types[id.0]
                    .fields
                    .iter()
                    .map(|field| (field.name.clone(), sample(program, &field.ty)))
                    .collect(),
            ),
            Type::Domain(_, base) => sample(program, base),
            Type::Map(..) | Type::Entry(..) => panic!("body-only type in a signature"),
            Type::Error => panic!("checked type"),
        }
    }
    fn assert_uncut(value: &Value, context: &str) {
        match value {
            Value::Object(fields) => {
                assert!(
                    !fields.contains_key("truncated") && !fields.contains_key("stopped"),
                    "{context}: {value}"
                );
                for child in fields.values() {
                    assert_uncut(child, context);
                }
            }
            Value::Array(items) => {
                for child in items {
                    assert_uncut(child, context);
                }
            }
            _ => {}
        }
    }
    let mut files = Vec::new();
    for root in ["tests/fixtures/run", "examples"] {
        for entry in fs::read_dir(repo(root)).expect("corpus directory") {
            let dir = entry.expect("entry").path();
            if !dir.is_dir() {
                continue;
            }
            for file in fs::read_dir(&dir).expect("project directory") {
                let file = file.expect("entry").path();
                if file.extension().is_some_and(|ext| ext == "velme") {
                    files.push(file);
                }
            }
        }
    }
    files.sort();
    assert!(files.len() >= 17, "the golden corpus must be present");
    let mut goals = 0;
    for file in files {
        let source = fs::read_to_string(&file).expect("source");
        let checked = program(&source);
        let dir = file.parent().expect("project directory");
        let name = file.file_name().expect("file name").to_str().expect("UTF-8");
        for (index, goal) in checked.goals.iter().enumerate() {
            let cases = velme_test_support::example_cases(&checked, &source, GoalId(index));
            let args: Vec<Vec<Value>> = if cases.is_empty() {
                vec![goal.params.iter().map(|param| sample(&checked, &param.ty)).collect()]
            } else {
                cases
                    .into_iter()
                    .map(|(inputs, _)| {
                        inputs
                            .iter()
                            .map(|v| serde_json::from_str(&velme_ir::encode_value(v).expect("encodes")).expect("JSON"))
                            .collect()
                    })
                    .collect()
            };
            for inputs in args {
                let mut command = vec![
                    "trace".to_owned(),
                    name.to_owned(),
                    "--goal".to_owned(),
                    goal.name.clone(),
                    "--json".to_owned(),
                ];
                for (param, value) in goal.params.iter().zip(inputs) {
                    command.extend(["--arg".to_owned(), format!("{}={value}", param.name)]);
                }
                let words: Vec<&str> = command.iter().map(String::as_str).collect();
                let run = velme(dir, &words);
                let envelope = parsed(&run);
                let trace = &envelope["results"][0]["trace"];
                assert!(
                    trace.is_object(),
                    "{}: {}: {} {}",
                    file.display(),
                    goal.name,
                    run.stdout,
                    run.stderr
                );
                assert_uncut(trace, &format!("{}: {}", file.display(), goal.name));
                goals += 1;
            }
        }
    }
    // An ordinary golden goal with a larger valid input catches accidental reductions to the value budget.
    let long_name = format!("name=\"{}\"", "a".repeat(2048));
    let run = velme(
        &repo("tests/fixtures/run/hello"),
        &[
            "trace",
            "hello.velme",
            "--goal",
            "SayHello",
            "--arg",
            &long_name,
            "--json",
        ],
    );
    let envelope = parsed(&run);
    assert!(envelope["results"][0]["trace"].is_object(), "{}", run.stdout);
    assert_uncut(&envelope["results"][0]["trace"], "hello long input");
    assert!(goals >= 17, "the golden goals must be exercised");
}

// ---- input limits (AC-SEC-08) ----

/// Input JSON above 16 MiB, or nested deeper than 128, is `VL0902` before it is decoded (AC-SEC-08, R-CLI-07, T-9).
#[test]
fn ac_sec_08_oversized_or_over_deep_input_is_rejected_before_decoding() {
    let dir = copy("add", "ac_sec_08");
    let big = format!(
        "{{\"a\": 1, \"b\": 2, \"pad\": \"{}\"}}",
        "x".repeat(16 * 1024 * 1024 + 1)
    );
    fs::write(dir.join("big.json"), &big).expect("input");
    let deep = format!("{}1{}", "[".repeat(200), "]".repeat(200));
    fs::write(dir.join("deep.json"), format!("{{\"a\": {deep}, \"b\": 2}}")).expect("input");
    for (file, wanted) in [("big.json", "too big"), ("deep.json", "deeper than 128 levels")] {
        let run = velme(&dir, &["run", ADD, "--goal", "Add", "--input", file, "--json"]);
        assert_eq!(run.code, 64, "{file}: {}", run.stderr);
        let envelope = parsed(&run);
        assert_eq!(codes(&envelope), ["VL0902"], "{file}");
        let d = envelope["diagnostics"]
            .as_array()
            .and_then(|d| d.first())
            .unwrap_or(&envelope["results"][0]["diagnostics"][0]);
        assert!(d.to_string().contains(wanted), "{file}: {d}");
    }
    // Standard input is held to the same limit.
    let run = velme_env(
        &dir,
        &["run", ADD, "--goal", "Add", "--input", "-", "--json"],
        &[],
        big.as_bytes(),
    );
    assert_eq!(run.code, 64);
    assert_eq!(codes(&parsed(&run)), ["VL0902"]);
}

// ---- config files ----

fn write_project_config(dir: &Path, text: &str) {
    fs::write(dir.join("velme.toml"), text).expect("velme.toml");
}

fn write_user_config(dir: &Path, text: &str) -> PathBuf {
    let file = user_home(dir).join("velme").join("config.toml");
    fs::create_dir_all(file.parent().expect("a parent")).expect("directory");
    fs::write(&file, text).expect("user config");
    file
}

/// An unknown key in `velme.toml` fails with `VL0902`, whichever command reads the file (AC-CLI-09, R-CLI-11, R-CLI-25).
#[test]
fn ac_cli_09_an_unknown_key_in_velme_toml_is_vl0902() {
    let dir = copy("add", "ac_cli_09");
    for text in ["nope = 1\n", "[synthesis]\nnope = 1\n", "[project]\ncolor = 3\n"] {
        write_project_config(&dir, text);
        for args in [
            &["check", ADD][..],
            &["run", ADD, "--goal", "Add", "--arg", "a=1", "--arg", "b=2"],
            &["test", ADD],
            &["explain", ADD, "--goal", "Add"],
            &["artifact", ADD, "--goal", "Add"],
            &["build", ADD, "--offline"],
        ] {
            let run = velme(&dir, args);
            assert_eq!(run.code, 64, "{text:?} {args:?}: {}", run.stderr);
            assert!(
                run.stderr.contains("[VL0902]") && run.stderr.contains("velme.toml"),
                "{}",
                run.stderr
            );
            assert!(run.stderr.contains("unknown key"), "{}", run.stderr);
        }
    }
}

/// `[artifacts] dir = "/etc"` and `replay_dir = "../outside"` each fail with `VL0902` (AC-CLI-15, R-CLI-18).
#[test]
fn ac_cli_15_artifact_and_replay_paths_must_stay_inside_the_project() {
    let dir = copy("add", "ac_cli_15");
    for (text, key) in [
        ("[artifacts]\ndir = \"/etc\"\n", "artifacts.dir"),
        ("[synthesis]\nreplay_dir = \"../outside\"\n", "synthesis.replay_dir"),
        ("[artifacts]\ndir = \"a/../../b\"\n", "artifacts.dir"),
    ] {
        write_project_config(&dir, text);
        let run = velme(&dir, &["check", ADD, "--json"]);
        assert_eq!(run.code, 64, "{text}: {}", run.stderr);
        let envelope = parsed(&run);
        assert_eq!(codes(&envelope), ["VL0902"]);
        let message = envelope["diagnostics"][0]["message"].as_str().expect("a message");
        assert!(message.contains(&format!("`{key}` in `velme.toml`")), "{message}");
        assert!(
            message.contains("should be a relative path inside the project, but got"),
            "{message}"
        );
    }
    write_project_config(&dir, "[synthesis]\nreplay_dir = \"tests/fixtures/synth\"\n");
    assert_eq!(velme(&dir, &["check", ADD]).code, 0);
}

/// A service URL in a project's `velme.toml`, an unknown key in the user-level file, and a wrong type or out-of-range value
/// in either are `VL0902` in the "should be … but got …" wording; an unreadable config or CA file is `VL0901`; and the
/// user-level file is read from `$XDG_CONFIG_HOME` (AC-CLI-22, R-CLI-25, D-105).
#[test]
fn ac_cli_22_config_errors_are_vl0902_with_the_should_be_wording_and_unreadable_files_vl0901() {
    let dir = copy("add", "ac_cli_22");
    let message = |run: &Run| {
        let envelope = parsed(run);
        envelope["diagnostics"][0]["message"]
            .as_str()
            .expect("a message")
            .to_owned()
    };
    // The project's file.
    for (text, expected) in [
        (
            "[synthesis]\nollama_url = \"http://127.0.0.1:1\"\n",
            "`synthesis.ollama_url` in `velme.toml` should be left out of a project's file, but got a value.",
        ),
        (
            "[synthesis]\nexternal_url = \"https://x.example\"\n",
            "`synthesis.external_url` in `velme.toml` should be left out of a project's file, but got a value.",
        ),
        (
            "[synthesis]\nmax_retries = 4\n",
            "`synthesis.max_retries` in `velme.toml` should be a whole number from 0 to 3, but got 4.",
        ),
        (
            "[synthesis]\nmodel = 5\n",
            "`synthesis.model` in `velme.toml` should be a non-empty string, but got 5.",
        ),
        (
            "[synthesis]\nprompt_cache = \"yes\"\n",
            "`synthesis.prompt_cache` in `velme.toml` should be true or false, but got \"yes\".",
        ),
        ("[synthesis\n", "`line 1` in `velme.toml` should be valid TOML, but got"),
    ] {
        write_project_config(&dir, text);
        let run = velme(&dir, &["check", ADD, "--json"]);
        assert_eq!(run.code, 64, "{text}: {}", run.stderr);
        assert!(message(&run).starts_with(expected), "{text}: {}", message(&run));
    }
    write_project_config(&dir, "");
    // The user-level file, found under $XDG_CONFIG_HOME.
    let user = write_user_config(&dir, "[synthesis]\nmodel = \"x\"\n");
    let run = velme(&dir, &["check", ADD, "--json"]);
    assert_eq!(run.code, 64, "{}", run.stderr);
    assert!(
        message(&run).contains("`synthesis.model` in `") && message(&run).contains("config.toml"),
        "{}",
        message(&run)
    );
    assert!(
        message(&run).ends_with("should be a setting Velme knows, but got an unknown key."),
        "{}",
        message(&run)
    );
    fs::write(&user, "[synthesis]\nmax_output_tokens = 0\n").expect("user config");
    let run = velme(&dir, &["check", ADD, "--json"]);
    assert!(
        message(&run).contains("should be a whole number from 1 to 1000000, but got 0."),
        "{}",
        message(&run)
    );
    fs::write(&user, "[synthesis]\nallowed_models = \"gpt\"\n").expect("user config");
    let run = velme(&dir, &["check", ADD, "--json"]);
    assert!(
        message(&run).contains("should be a list of non-empty strings, but got \"gpt\"."),
        "{}",
        message(&run)
    );
    fs::write(&user, "[synthesis]\nexternal_ca_file = \"relative.pem\"\n").expect("user config");
    let run = velme(&dir, &["check", ADD, "--json"]);
    assert!(
        message(&run).contains("should be an absolute path"),
        "{}",
        message(&run)
    );
    // Both files are wrong: both are reported.
    write_project_config(&dir, "nope = 1\n");
    let run = velme(&dir, &["check", ADD, "--json"]);
    assert_eq!(parsed(&run)["diagnostics"].as_array().expect("diagnostics").len(), 2);
    write_project_config(&dir, "");

    // An unreadable config is VL0901: a directory where the user-level file should be, and a `--config` that isn't there.
    fs::remove_file(&user).expect("removed");
    fs::create_dir(&user).expect("a directory in its place");
    let run = velme(&dir, &["check", ADD, "--json"]);
    assert_eq!(run.code, 64, "{}", run.stderr);
    assert_eq!(codes(&parsed(&run)), ["VL0901"]);
    fs::remove_dir(&user).expect("removed");
    let run = velme(&dir, &["check", ADD, "--config", "missing.toml", "--json"]);
    assert_eq!(run.code, 64, "{}", run.stderr);
    assert_eq!(codes(&parsed(&run)), ["VL0901"]);
    // A CA file that can't be read, or holds no certificate, is VL0901 too (the external provider is what reads it).
    for (ca, name) in [
        (dir.join("nothing.pem"), "unreadable"),
        (dir.join("empty.pem"), "empty"),
    ] {
        fs::write(dir.join("empty.pem"), "not a certificate\n").expect("pem");
        write_user_config(
            &dir,
            &format!("[synthesis]\nexternal_ca_file = {:?}\n", ca.to_string_lossy()),
        );
        let run = velme(
            &dir,
            &[
                "build",
                ADD,
                "--provider",
                "external",
                "--external-url",
                "https://127.0.0.1:9",
                "--json",
            ],
        );
        assert_eq!(run.code, 64, "{name}: {}", run.stderr);
        assert_eq!(codes(&parsed(&run)), ["VL0901"], "{name}");
    }
}

/// `--config PATH` gives the project's settings and does not move the project root (AC-CLI-22, R-CLI-25, D-105).
#[test]
fn a_config_flag_supplies_settings_and_leaves_the_project_root_alone() {
    let dir = copy("add", "config_flag");
    fs::write(dir.join("elsewhere.toml"), "nope = 1\n").expect("config");
    let run = velme(&dir, &["check", ADD, "--config", "elsewhere.toml", "--json"]);
    assert_eq!(run.code, 64);
    assert!(
        parsed(&run)["diagnostics"][0]["message"]
            .as_str()
            .expect("message")
            .contains("`nope` in `elsewhere.toml`")
    );
    fs::write(dir.join("elsewhere.toml"), "[synthesis]\nprovider = \"replay\"\n").expect("config");
    let run = velme(
        &dir,
        &[
            "run",
            ADD,
            "--goal",
            "Add",
            "--arg",
            "a=1",
            "--arg",
            "b=2",
            "--config",
            "elsewhere.toml",
        ],
    );
    assert_eq!(
        run.code, 0,
        "the lock and store are still the file's own: {}",
        run.stderr
    );
}

// ---- bad flags ----

/// `--provider` on `check`, an unknown `--backend` value and an invalid flag value exit 64 with `VL0902`, inside the envelope under
/// `--json`; `-q` drops progress lines and nothing else (AC-CLI-24, R-CLI-14, R-CLI-21, D-108, D-117).
#[test]
fn ac_cli_24_bad_flags_are_vl0902_in_the_envelope_and_quiet_drops_only_progress() {
    let dir = copy("add", "ac_cli_24");
    let bad: [&[&str]; 8] = [
        &["check", ADD, "--provider", "replay"],
        &["run", ADD, "--goal", "Add", "--backend", "native"],
        &["run", ADD, "--goal", "Add", "--jobs", "0"],
        &["check", ADD, "--color", "pink"],
        &["check", ADD, "--frobnicate"],
        &["run", ADD, "--goal", "Add", "--provider", "replay"],
        &["test", ADD, "--build", "--locked"],
        &["frobnicate", ADD],
    ];
    for args in bad {
        let run = velme(&dir, args);
        assert_eq!(run.code, 64, "{args:?}: {}", run.stderr);
        assert!(run.stderr.contains("[VL0902]"), "{args:?}: {}", run.stderr);
        assert!(run.stderr.starts_with("usage: velme"), "{args:?}: {}", run.stderr);
        let mut json_args = args.to_vec();
        json_args.push("--json");
        let run = velme(&dir, &json_args);
        assert_eq!(run.code, 64, "{json_args:?}");
        assert_eq!(run.stderr, "", "{json_args:?}");
        let envelope = parsed(&run);
        assert_eq!(envelope["status"], "failed");
        assert_eq!(codes(&envelope), ["VL0902"], "{json_args:?}");
    }
    let run = velme(&dir, &["run", ADD, "--goal", "Add", "--backend", "native", "--json"]);
    assert_eq!(
        parsed(&run)["diagnostics"][0]["message"],
        "Input `--backend` should be interp, wasm or auto, but got `native`."
    );

    // `-q` drops the progress lines and keeps the result and the diagnostics.
    let args = ["run", ADD, "--goal", "Add", "--arg", "a=1", "--arg", "b=2"];
    let loud = velme(&dir, &args);
    assert!(loud.stdout.starts_with("Add  ✓\n\nResult:\n3\n"), "{}", loud.stdout);
    let quiet = velme(&dir, &[&args[..], &["-q"]].concat());
    assert_eq!((quiet.stdout.as_str(), quiet.code), ("Result:\n3\n", 0));
    let quiet = velme(&dir, &["check", ADD, "-q"]);
    assert_eq!((quiet.stdout.as_str(), quiet.stderr.as_str(), quiet.code), ("", "", 0));
    fs::write(
        dir.join("bad.velme"),
        "language: velme/0.3\n\ngoal Show(p: Playr) -> Number:\n    plan: \"x\"\n",
    )
    .expect("source");
    let quiet = velme(&dir, &["check", "bad.velme", "-q"]);
    assert_eq!(quiet.code, 1);
    assert!(quiet.stderr.contains("[VL0201]"), "{}", quiet.stderr);
    let usage = velme(&dir, &["frobnicate", ADD]).stderr;
    for form in [
        "check FILE [--locked]",
        "allow [FILE] [--yes]",
        "allow [FILE] --revoke",
        "[--allow-effects]",
    ] {
        assert!(usage.contains(form), "{form}: {usage}");
    }
}

/// `--color always` colours both streams and `never` neither, `NO_COLOR` set to any value turns `auto` off, and `auto` decides
/// for each stream by its own state (AC-CLI-25, R-CLI-28).
#[test]
fn ac_cli_25_color_is_decided_for_each_stream() {
    let dir = copy("add", "ac_cli_25");
    fs::write(
        dir.join("bad.velme"),
        "language: velme/0.3\n\ngoal Show(p: Playr) -> Number:\n    plan: \"x\"\n",
    )
    .expect("source");
    let always = velme(&dir, &["check", "bad.velme", "--color", "always"]);
    assert!(always.stdout.contains('\u{1b}') || always.stdout.is_empty());
    assert!(always.stderr.contains("\u{1b}["), "{}", always.stderr);
    let good = velme(&dir, &["check", ADD, "--color", "always"]);
    assert!(good.stdout.contains("\u{1b}[32m✓\u{1b}[0m Parsed"), "{}", good.stdout);
    let never = velme(&dir, &["check", "bad.velme", "--color", "never"]);
    assert!(!never.stderr.contains('\u{1b}') && !never.stdout.contains('\u{1b}'));
    // Neither stream is a terminal here, so `auto` colours neither, with or without NO_COLOR.
    let auto = velme(&dir, &["check", ADD]);
    assert!(!auto.stdout.contains('\u{1b}') && !auto.stderr.contains('\u{1b}'));
    let no_color = velme_env(&dir, &["check", ADD, "--color", "auto"], &[("NO_COLOR", "")], b"");
    assert!(!no_color.stdout.contains('\u{1b}'));
}

// ---- gc and cache clean ----

/// `velme gc` from a subdirectory deletes exactly the unreferenced artifact files and the leftover temporary files, and
/// prints the count; with no lock it refuses; `velme cache clean` exits 0 with no cache directory (AC-CLI-21, R-CLI-23,
/// R-CLI-24, D-108).
#[test]
fn ac_cli_21_gc_removes_unreferenced_files_and_cache_clean_needs_no_cache() {
    let dir = copy("double_then_add_one", "ac_cli_21");
    fs::write(dir.join("velme.toml"), "").expect("velme.toml");
    let referenced: Vec<String> = Lock::read(&dir)
        .expect("lock")
        .expect("a lock")
        .entries()
        .iter()
        .map(|e| e.artifact.hex())
        .collect();
    let store = dir.join(".velme/artifacts");
    let stray = format!("b3-{}.json", "0".repeat(64));
    fs::write(store.join(&stray), b"{}").expect("a stray artifact");
    let odd = store.join("notes.txt");
    fs::write(&odd, b"keep me").expect("a file that is not an artifact");
    fs::create_dir_all(dir.join(".velme/tmp")).expect("tmp");
    fs::write(dir.join(".velme/tmp/left-over"), b"x").expect("a temporary file");
    fs::create_dir_all(dir.join("sub/deeper")).expect("subdirectory");
    // Files touched in the last 10 minutes are a running build's, and stay (D-111).
    let recent_stray = format!("b3-{}.json", "1".repeat(64));
    fs::write(store.join(&recent_stray), b"{}").expect("a recent stray artifact");
    fs::write(dir.join(".velme/tmp/recent"), b"x").expect("a recent temporary file");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    for path in [store.join(&stray), dir.join(".velme/tmp/left-over")] {
        fs::File::options()
            .write(true)
            .open(path)
            .and_then(|f| f.set_modified(old))
            .expect("an old file");
    }
    let before = tree(&dir);

    let run = velme(&dir.join("sub/deeper"), &["gc"]);
    assert_eq!(
        (run.stdout.as_str(), run.stderr.as_str(), run.code),
        ("Removed 2 unused files.\n", "", 0)
    );
    let mut expected = before.clone();
    expected.remove(&format!(".velme/artifacts/{stray}"));
    expected.remove(".velme/tmp/left-over");
    assert_eq!(
        tree(&dir),
        expected,
        "exactly the old stray artifact and the old temporary file"
    );
    for hex in &referenced {
        assert!(store.join(format!("b3-{hex}.json")).is_file());
    }
    assert!(odd.is_file() && dir.join("velme.lock").is_file());
    let run = velme(&dir.join("sub"), &["gc", "--json"]);
    let envelope = parsed(&run);
    assert_eq!(envelope["summary"]["removed"], 0);
    assert!(store.join(&recent_stray).is_file() && dir.join(".velme/tmp/recent").is_file());
    let run = velme(&dir.join("sub"), &["gc"]);
    assert_eq!(run.stdout, "Removed 0 unused files.\n");

    // No lock: refused, and nothing is deleted.
    fs::remove_file(dir.join("velme.lock")).expect("lock removed");
    fs::write(store.join(&stray), b"{}").expect("a stray artifact");
    let run = velme(&dir.join("sub"), &["gc"]);
    assert_eq!(run.code, 64, "{}", run.stderr);
    assert!(
        run.stderr.contains("[VL0901]") && run.stderr.contains("velme.lock"),
        "{}",
        run.stderr
    );
    assert!(store.join(&stray).is_file());

    // A directory with no project at all: the current directory is the root, and it has no lock.
    let empty = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("cli")
        .join("ac_cli_21_empty");
    let _ = fs::remove_dir_all(&empty);
    let _ = fs::remove_dir_all(user_cache(&empty));
    fs::create_dir_all(&empty).expect("directory");
    assert_eq!(velme(&empty, &["gc"]).code, 64);

    // `cache clean` with no cache directory is done and exits 0; with one it removes it.
    let run = velme(&empty, &["cache", "clean"]);
    assert_eq!(
        (run.stdout.as_str(), run.code),
        ("There is no WASM module cache to remove.\n", 0)
    );
    let envelope = parsed(&velme(&empty, &["cache", "clean", "--json"]));
    assert_eq!(
        (envelope["status"].as_str(), envelope["summary"]["removed"].as_u64()),
        (Some("ok"), Some(0))
    );
    let cache = user_cache(&empty).join("velme/wasm");
    fs::create_dir_all(&cache).expect("cache");
    fs::write(cache.join("m.cwasm"), b"x").expect("module");
    let envelope = parsed(&velme(&empty, &["cache", "clean", "--json"]));
    assert_eq!(envelope["summary"]["removed"], 1, "a directory removed counts as 1");
    fs::create_dir_all(&cache).expect("cache");
    fs::write(cache.join("m.cwasm"), b"x").expect("module");
    let run = velme(&empty, &["cache", "clean"]);
    assert_eq!((run.stdout.as_str(), run.code), ("Removed the WASM module cache.\n", 0));
    assert!(!cache.exists());
    assert!(
        user_cache(&empty).join("velme").exists(),
        "only the wasm directory goes"
    );
}

/// A diagnostic with no place in a source file carries the file it is about in `file`, and the span `0,0,1,1` for "no place":
/// `velme.toml`, the user-level config, `velme.lock`, and the empty string for a bad flag (D-111, R-CLI-15).
#[test]
fn ac_cli_12_a_diagnostic_with_no_place_names_the_file_it_is_about() {
    let dir = copy("add", "ac_cli_12_no_place");
    let no_place = |run: &Run, file: &str| {
        let envelope = parsed(run);
        let d = &envelope["diagnostics"][0];
        assert_eq!(d["file"], file, "{envelope}");
        assert_eq!(
            d["span"],
            serde_json::json!({"start": 0, "end": 0, "line": 1, "column": 1}),
            "{envelope}"
        );
    };
    write_project_config(&dir, "[synthesis\n");
    no_place(&velme(&dir, &["check", ADD, "--json"]), "velme.toml");
    write_project_config(&dir, "");
    let user = write_user_config(&dir, "[synthesis]\nmodel = \"x\"\n");
    let run = velme(&dir, &["check", ADD, "--json"]);
    let shown = parsed(&run)["diagnostics"][0]["file"]
        .as_str()
        .expect("a file")
        .to_owned();
    assert!(shown.ends_with("config.toml"), "{shown}");
    assert_eq!(shown, user.to_string_lossy().replace('\\', "/"));
    no_place(&run, &shown);
    fs::remove_file(&user).expect("user config removed");
    fs::remove_file(dir.join("velme.lock")).expect("lock removed");
    let run = velme(&dir, &["gc", "--json"]);
    no_place(&run, "velme.lock");
    // A bad command line is about no file, even with one on it.
    no_place(&velme(&dir, &["check", ADD, "--frobnicate", "--json"]), "");
}

/// Human output names the file a placeless diagnostic is about, and has no empty header when there is none; a usage error
/// honours `--color always` (D-111, R-CLI-28).
#[test]
fn ac_cli_12_human_output_names_the_file_a_diagnostic_is_about() {
    let dir = copy("add", "ac_cli_12_human");
    fs::remove_file(dir.join("velme.lock")).expect("lock removed");
    let run = velme(&dir, &["gc"]);
    assert!(
        run.stderr.contains("[VL0901]") && run.stderr.contains("╭─[ velme.lock ]"),
        "{}",
        run.stderr
    );
    write_project_config(&dir, "[synthesis\n");
    let run = velme(&dir, &["check", ADD]);
    assert!(
        run.stderr.contains("╭─[ velme.toml ]") && !run.stderr.contains(ADD),
        "{}",
        run.stderr
    );
    write_project_config(&dir, "");
    let run = velme(&dir, &["check", ADD, "--input", "-", "--frobnicate"]);
    assert!(!run.stderr.contains("╭─[  ]"), "{}", run.stderr);
    let run = velme(&dir, &["check", ADD, "--color", "always", "--frobnicate"]);
    assert!(
        run.stderr.contains('\u{1b}'),
        "a usage error is coloured: {}",
        run.stderr
    );
    let run = velme(&dir, &["check", ADD, "--frobnicate"]);
    assert!(!run.stderr.contains('\u{1b}'), "{}", run.stderr);
    // An unreadable `--input` file is about that file.
    let run = velme(&dir, &["run", ADD, "--goal", "Add", "--input", "nope.json", "--json"]);
    assert_eq!(parsed(&run)["diagnostics"][0]["file"], "nope.json", "{}", run.stdout);
}

/// `gc` and `cache clean` never delete through a link (R-CLI-23, R-CLI-24).
#[cfg(unix)]
#[test]
fn gc_and_cache_clean_never_delete_through_a_link() {
    let dir = copy("add", "gc_links");
    fs::write(dir.join("velme.toml"), "").expect("velme.toml");
    let outside = dir.join("outside");
    fs::create_dir_all(&outside).expect("outside");
    fs::write(outside.join("precious"), b"x").expect("file");
    // A link named like an artifact stays; so does the file it points at.
    let link = dir.join(format!(".velme/artifacts/b3-{}.json", "1".repeat(64)));
    std::os::unix::fs::symlink(outside.join("precious"), &link).expect("link");
    let run = velme(&dir, &["gc"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(link.symlink_metadata().is_ok() && outside.join("precious").is_file());
    // A `.velme` that is a link is refused.
    let project = copy("add", "gc_links_velme");
    fs::write(project.join("velme.toml"), "").expect("velme.toml");
    fs::rename(project.join(".velme"), outside.join("store")).expect("moved");
    std::os::unix::fs::symlink(outside.join("store"), project.join(".velme")).expect("link");
    let run = velme(&project, &["gc"]);
    assert_eq!(run.code, 64, "{}", run.stderr);
    assert!(run.stderr.contains("[VL0901]"), "{}", run.stderr);
    // A cache directory that is a link is left alone.
    let home = user_cache(&dir).join("velme");
    fs::create_dir_all(&home).expect("cache parent");
    std::os::unix::fs::symlink(&outside, home.join("wasm")).expect("link");
    let run = velme(&dir, &["cache", "clean"]);
    assert_eq!(run.code, 64, "{}", run.stderr);
    assert!(outside.join("precious").is_file());
}

// ---- artifacts on an older compatibility unit (AC-BLT-10) ----

/// A lock hand-written for an artifact built on an older builtins compatibility unit is stale: `velme run --locked` exits 4
/// with `VL0702`, and never runs the artifact (AC-BLT-10, D-85).
#[test]
fn ac_blt_10_an_artifact_built_on_an_older_compatibility_unit_is_stale() {
    let dir = copy("add", "ac_blt_10");
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    let entry = lock.entries().first().expect("an entry").clone();
    // The artifact as an older release wrote it: the same document with builtins version `0.0`, stored under its own hash.
    let store = Store::new(&dir);
    let path = store.path(entry.artifact);
    let old_key = velme_ir::Fingerprint::of_bytes(b"contract of builtins 0.0");
    let old = fs::read_to_string(&path)
        .expect("artifact")
        .replace(
            &format!("\"builtins_version\":\"{}\"", velme_builtins::BUILTINS_VERSION),
            "\"builtins_version\":\"0.0\"",
        )
        .replace(
            &format!("\"contract_key\":\"{}\"", entry.contract_key),
            &format!("\"contract_key\":\"{old_key}\""),
        );
    assert!(
        old.contains("\"builtins_version\":\"0.0\""),
        "the manifest and the IR both say so"
    );
    let id = velme_ir::Fingerprint::of_bytes(old.as_bytes());
    fs::write(store.path(id), &old).expect("older artifact");
    // The lock as that release wrote it: its `contract_key` is that of the older unit.
    let mut written = Lock::new(lock.language.clone());
    written.insert(Entry {
        contract_key: old_key,
        artifact: id,
        ..entry
    });
    written.write(&dir).expect("lock written");
    let before = tree(&dir);
    let run = velme(
        &dir,
        &[
            "run", ADD, "--goal", "Add", "--arg", "a=1", "--arg", "b=2", "--locked", "--json",
        ],
    );
    assert_eq!(run.code, 4, "{}", run.stderr);
    let envelope = parsed(&run);
    assert_eq!(codes(&envelope), ["VL0702"]);
    let message = envelope["results"][0]["diagnostics"][0].to_string();
    assert!(
        message.contains("0.0") && message.contains(velme_builtins::BUILTINS_VERSION),
        "the versions are named: {message}"
    );
    assert!(envelope["results"][0].get("result").is_none());
    assert_eq!(tree(&dir), before, "nothing is written");
}

/// AC-CLI-30: `project.language` accepts 0.3 and 0.4; old settings get VL0902 with help to migrate to 0.4 (R-CLI-29).
#[test]
fn ac_cli_30_project_language_validation() {
    project_language_and_header_migration("ac_cli_30");
}

/// AC-ERR-06: old source headers get VL0106 with help to migrate to 0.4; newer unsupported versions have no
/// downgrade help (R-SYN-15). Shares its cases with AC-CLI-30, since ac-audit reads one AC id per test.
#[test]
fn ac_err_06_legacy_headers_get_migration_help() {
    project_language_and_header_migration("ac_err_06");
}

/// Old config settings and source headers get distinct codes and help to migrate to 0.4; newer unsupported
/// versions have no downgrade help (R-CLI-29, R-SYN-15).
fn project_language_and_header_migration(test: &str) {
    let dir = copy("add", test);
    for version in ["0.1", "0.2", "0.6"] {
        write_project_config(&dir, &format!("[project]\nlanguage = \"velme/{version}\"\n"));
        let run = velme(&dir, &["check", ADD, "--json"]);
        assert_eq!(run.code, 64, "{}", run.stderr);
        let envelope = parsed(&run);
        assert_eq!(codes(&envelope), ["VL0902"]);
        assert_eq!(
            envelope["diagnostics"][0]["help"].as_str(),
            (version != "0.6").then_some("Change `project.language` to `velme/0.4` and rebuild the lock.")
        );

        write_project_config(&dir, "[project]\nlanguage = \"velme/0.4\"\n");
        let version = if version == "0.6" { "0.60" } else { version };
        fs::write(dir.join("header.velme"), format!("language: velme/{version}\n")).expect("source");
        let run = velme(&dir, &["check", "header.velme", "--json"]);
        let envelope = parsed(&run);
        assert_eq!(codes(&envelope), ["VL0106"]);
        assert_eq!(
            envelope["diagnostics"][0]["help"].as_str(),
            (version != "0.60").then_some("Change the header to `language: velme/0.4` and rebuild the lock.")
        );
    }

    // Both settings accept the original 0.3 source and its unchanged lock.
    for version in ["0.3", "0.4"] {
        write_project_config(&dir, &format!("[project]\nlanguage = \"velme/{version}\"\n"));
        let run = velme(&dir, &["check", ADD, "--locked"]);
        assert_eq!(run.code, 0, "{}", run.stderr);
    }
    let source = fs::read_to_string(dir.join(ADD)).expect("source");
    let headerless = source.strip_prefix("language: velme/0.3\n").expect("0.3 header");
    fs::write(dir.join(ADD), headerless).expect("headerless source");
    let run = velme(&dir, &["check", ADD, "--locked"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
}

#[test]
fn eager_domain_validation_ignores_an_unrelated_date_record() {
    let dir = copy("add", "eager_domain_validation");
    fs::write(
        dir.join("schedule.velme"),
        "language: velme/0.4\ntype Positive = Number where value > 0\ntype Schedule:\n    due: Date\n",
    )
    .expect("source");
    let run = velme(&dir, &["check", "schedule.velme"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
}

/// AC-REL-06: The `0.3.x` release reports source language `0.3` and current IR/builtins versions, publishes the `language/spec/0.3/` mirror,
/// explains the `0.2` header break and one lock invalidation in CHANGELOG, and re-blesses fixtures without a provider
/// (R-REL-02, R-REL-14).
#[test]
fn ac_rel_06_source_release_and_current_ir_versions_are_reported() {
    let dir = copy("add", "ac_rel_06");
    let version = velme(&dir, &["--version"]);
    assert_eq!(version.code, 0);
    assert_eq!(version.stdout.trim(), concat!("velme ", env!("CARGO_PKG_VERSION")));

    let art = velme(&dir, &["artifact", ADD, "--goal", "Add", "--json"]);
    assert_eq!(art.code, 0, "{}", art.stderr);
    let envelope = parsed(&art);
    assert_eq!(envelope["format"], "velme-cli/1");
    let result = &envelope["results"][0];
    let manifest = &result["artifact"]["manifest"];
    assert_eq!(manifest["language_version"], "0.3");
    assert_eq!(manifest["ir_version"], "0.4");
    assert_eq!(manifest["builtins_version"], "0.4");
    // The fixture lock records the compiler that built it; a 0.5.x patch never re-keys it (R-ART-04).
    assert!(
        manifest["compiler_version"]
            .as_str()
            .is_some_and(|v| v.starts_with("0.5.")),
        "{manifest}"
    );
}

fn effect_project(test: &str, capability: &str, grant: &str) -> PathBuf {
    let dir = copy("add", test);
    let source = format!(
        "language: velme/0.3\n\ngoal Effects() -> Text:\n    effects {capability}\n    plan: \"Do an effect.\"\n"
    );
    fs::write(dir.join("effects.velme"), &source).expect("source");
    fs::write(dir.join("velme.toml"), grant).expect("config");
    let types = if capability == "fetch" {
        serde_json::json!({
            "HttpHeader": {"fields": [["name", {"t":"Text"}], ["value", {"t":"Text"}]]},
            "HttpResponse": {"fields": [["status", {"t":"Number"}], ["headers", {"t":"List", "of":{"t":"Record", "name":"HttpHeader"}}], ["body", {"t":"Text"}]]}
        })
    } else {
        serde_json::json!({})
    };
    let ir = serde_json::json!({
        "ir_version":"0.4", "builtins_version":"0.4", "goal":"Effects", "effects":[capability],
        "types":types, "domains":{}, "inputs":[], "output":{"t":"Text"},
        "body":{"kind":"literal", "type":{"t":"Text"}, "value":"done"}
    });
    install(&dir, "effects.velme", &program(&source), &ir.to_string());
    dir
}

#[test]
fn p4l_review_1_arch_f2_build_and_test_deny_effects() {
    let dir = effect_project("p4l_review_1", "clock", "[effects]\nclock = true\n");
    let source = "language: velme/0.3\n\ngoal Effects() -> Number:\n    effects clock\n    plan: \"Read time.\"\n";
    fs::write(dir.join("effects.velme"), source).expect("source");
    let ir = serde_json::json!({"ir_version":"0.4", "builtins_version":"0.4", "goal":"Effects", "effects":["clock"], "types":{}, "domains":{}, "inputs":[], "output":{"t":"Number"}, "body":{"kind":"effect", "op":"now_ms", "args":[]}});
    install(&dir, "effects.velme", &program(source), &ir.to_string());
    // Since P4o, build and test answer effect operations from stubs and generated draws (R-SYNTH-73), never the real
    // handler: a goal with no examples verifies on generated clock values even with the grant present.
    let test = velme(&dir, &["test", "effects.velme", "--goal", "Effects"]);
    assert_eq!(test.code, 0, "{}{}", test.stdout, test.stderr);
    assert!(test.stdout.contains("generated"), "{}", test.stdout);
    for command in ["build", "test"] {
        let reply = velme(&dir, &[command, "effects.velme", "--offline", "--json"]);
        let trust = &parsed(&reply)["results"][0]["trust"];
        assert_eq!(
            trust["effects"],
            serde_json::json!(["now_ms:stubbed"]),
            "{}",
            reply.stdout
        );
        assert_eq!(trust["grants"], serde_json::json!([]));
    }
    let build = velme(&dir, &["build", "effects.velme", "--offline"]);
    assert_eq!(build.code, 0, "{}{}", build.stdout, build.stderr);
}

#[test]
fn ac_cli_34_approval_hash_and_one_run_override() {
    let dir = effect_project(
        "effects_approval",
        "fetch",
        "[effects]\nfetch = [\"*.example.com\"]\n[effects.limits]\nfetch_max_bytes = \"2 MiB\"\n[effects.options]\nfetch_proxy = \"env\"\n",
    );
    let args = ["run", "effects.velme", "--goal", "Effects"];
    let run = velme(&dir, &args);
    assert_eq!(run.code, 3, "{}", run.stderr);
    assert!(run.stderr.contains("VL0802") && run.stderr.contains("velme allow"));
    let approval = user_home(&dir).join("velme/approvals.toml");
    let once = velme(&dir, &["run", "effects.velme", "--goal", "Effects", "--allow-effects"]);
    assert_eq!(once.code, 0, "{}", once.stderr);
    assert!(!approval.exists());
    assert_eq!(velme(&dir, &args).code, 3);
    let allow = velme(&dir, &["allow", "--yes"]);
    assert_eq!(allow.code, 0, "{}", allow.stderr);
    assert!(
        allow.stdout.contains("wildcard") && allow.stdout.contains("2 MiB") && allow.stdout.contains("fetch_proxy")
    );
    let saved = fs::read(&approval).expect("approval saved");
    let stale = approval.parent().expect("directory").join(".approvals.tmp");
    fs::write(&stale, "interrupted write").expect("stale temporary file");
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    assert!(!stale.exists());
    assert_eq!(saved, fs::read(&approval).expect("approval unchanged"));
    assert_eq!(velme(&dir, &args).code, 0);
    fs::write(dir.join("velme.toml"), "[effects]\nfetch = [\"*.example.com\"]\n[effects.limits]\nfetch_max_bytes = 2097152\n[effects.options]\nfetch_proxy = \"env\"\n[effects.record]\nfetch = \"none\"\n").expect("config");
    assert_eq!(velme(&dir, &args).code, 0);
    fs::write(
        dir.join("velme.toml"),
        "[effects]\nfetch = [\"*.example.com\"]\n[effects.limits]\nfetch_max_bytes = \"3 MiB\"\n",
    )
    .expect("config");
    assert_eq!(velme(&dir, &args).code, 3);
    assert_eq!(
        velme(&dir, &["run", "effects.velme", "--goal", "Effects", "--allow-effects"]).code,
        0
    );
    assert_eq!(saved, fs::read(&approval).expect("one-run override did not save"));
    assert_eq!(velme(&dir, &args).code, 3);
    for config in [
        "[effects]\nfetch = [\"another.example.com\"]\n[effects.limits]\nfetch_max_bytes = 2097152\n",
        "[effects]\nfetch = [\"*.example.com\"]\n[effects.limits]\nfetch_max_bytes = 2097152\n[effects.options]\nfetch_proxy = \"none\"\n",
    ] {
        fs::write(dir.join("velme.toml"), config).expect("config");
        let run = velme(&dir, &args);
        assert_eq!(run.code, 3);
        assert!(run.stderr.contains("velme allow"));
    }
}

#[cfg(unix)]
#[test]
fn fetch_auth_display_saved_approval_and_one_run_refusal() {
    let grants = "[effects]\nfetch = [\"rates.example\", \"127.0.0.1:8080\", \"xn--bcher-kva.example\"]\n";
    let bindings = r#"[effects.fetch_auth]
"rates.example" = { secret = "rates", as = "query:Access_Key" }
"127.0.0.1:8080" = { secret = "fixture", as = "bearer" }
"xn--bcher-kva.example" = { secret = "rates", as = "header:X-API-Key" }
"#;
    let dir = effect_project("fetch_auth_approval", "fetch", grants);
    let config = dir.join("velme.toml");
    let approval = user_home(&dir).join("velme/approvals.toml");
    let run = ["run", "effects.velme", "--goal", "Effects", "--locked"];
    let once = ["run", "effects.velme", "--goal", "Effects", "--allow-effects"];
    let allow = ["allow", "--yes"];
    assert_eq!(velme(&dir, &allow).code, 0);
    let legacy = fs::read(&approval).expect("legacy approval");
    fs::write(&config, format!("{grants}[effects.fetch_auth]\n")).expect("empty bindings");
    assert_eq!(velme(&dir, &run).code, 0);
    assert_eq!(velme(&dir, &allow).code, 0);
    assert_eq!(fs::read(&approval).expect("empty binding approval"), legacy);
    fs::write(&config, format!("{grants}{bindings}")).expect("bindings");

    for args in [&run[..], &once[..]] {
        let denied = velme(&dir, args);
        assert_eq!(denied.code, 3, "{}", denied.stderr);
        assert!(denied.stderr.contains("VL0802") && denied.stderr.contains("velme allow"));
    }
    assert_eq!(fs::read(&approval).expect("legacy approval"), legacy);
    let shown = velme(&dir, &allow);
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    for line in [
        "sends secret `rates` to `https://rates.example:443` as query parameter `Access_Key`",
        "sends secret `fixture` to `https://127.0.0.1:8080` as bearer token (also permits cleartext fixture `http://127.0.0.1:8080`)",
        "sends secret `rates` to `https://xn--bcher-kva.example:443` as header `x-api-key`",
    ] {
        assert!(shown.stdout.contains(line), "missing {line:?} in {}", shown.stdout);
    }
    let saved = fs::read(&approval).expect("binding approval");
    assert_ne!(saved, legacy);
    assert_eq!(velme(&dir, &allow).code, 0);
    assert_eq!(fs::read(&approval).expect("duplicate approval"), saved);
    let valid = [("VELME_SECRET_FIXTURE", "fixture"), ("VELME_SECRET_RATES", "rates")];
    assert_eq!(velme_env(&dir, &run, &valid, b"").code, 0);
    let denied = velme(&dir, &once);
    assert_eq!(denied.code, 3);
    assert!(denied.stderr.contains("VL0802") && denied.stderr.contains("velme allow"));

    for value in ["fixture-before-rotation", "fixture-after-rotation"] {
        let env = [("VELME_SECRET_RATES", value), ("VELME_SECRET_FIXTURE", "fixture")];
        let approved = velme_env(&dir, &allow, &env, b"");
        assert_eq!(approved.code, 0, "{}", approved.stderr);
        assert!(!approved.stdout.contains(value) && !approved.stderr.contains(value));
        assert_eq!(fs::read(&approval).expect("rotated approval"), saved);
        assert_eq!(velme_env(&dir, &run, &env, b"").code, 0);
    }
    let saved: toml::Table = toml::from_str(std::str::from_utf8(&saved).expect("UTF-8")).expect("approval TOML");
    let hash = saved
        .values()
        .next()
        .and_then(toml::Value::as_str)
        .expect("approval hash");
    insta::assert_snapshot!("fetch_auth_rotated_value_hash", hash);

    fs::write(
        &config,
        format!("{grants}{}", bindings.replace("Access_Key", "Other_Key")),
    )
    .expect("changed binding");
    let denied = velme(&dir, &run);
    assert_eq!(denied.code, 3);
    assert!(denied.stderr.contains("VL0802") && denied.stderr.contains("velme allow"));
}

#[test]
fn fetch_auth_allow_effects_help_on_offline_and_ungranted_refusals() {
    let config = r#"[effects]
fetch = ["rates.example"]
[effects.fetch_auth]
"rates.example" = { secret = "rates", as = "bearer" }
"#;
    for (name, effect, extra, message) in [
        (
            "offline",
            "fetch",
            &["--offline"][..],
            "`fetch` can't be used with `--offline`.",
        ),
        (
            "ungranted",
            "write",
            &[][..],
            "This project doesn't let goals use `write`.",
        ),
    ] {
        let dir = effect_project(&format!("fetch_auth_allow_effects_{name}"), effect, config);
        let mut args = vec!["run", "effects.velme", "--goal", "Effects", "--allow-effects"];
        args.extend_from_slice(extra);
        let denied = velme(&dir, &args);
        assert_eq!(denied.code, 3, "{}", denied.stderr);
        assert!(
            denied.stderr.contains("VL0802") && denied.stderr.contains(message),
            "{}",
            denied.stderr
        );
        assert!(
            denied
                .stderr
                .contains("Run `velme allow` to approve this project's fetch bindings."),
            "{}",
            denied.stderr
        );
    }
}

#[cfg(unix)]
#[test]
fn fetch_auth_live_replay_refuses_one_run_approval_and_reads_v2_records() {
    replay_without_live_io_does_not_resolve_secrets("fetch_auth_live_replay");
}

#[cfg(unix)]
fn replay_without_live_io_does_not_resolve_secrets(test: &str) {
    let dir = effect_project(
        test,
        "fetch",
        r#"[effects]
fetch = ["rates.example"]
[effects.fetch_auth]
"rates.example" = { secret = "rates", as = "bearer" }
"#,
    );
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    let recorded = velme_env(
        &dir,
        &["run", "effects.velme", "--goal", "Effects", "--record", "run.json"],
        &[("VELME_SECRET_RATES", "fixture")],
        b"",
    );
    assert_eq!(recorded.code, 0, "{}", recorded.stderr);
    let record: Value = serde_json::from_slice(&fs::read(dir.join("run.json")).expect("record")).expect("record JSON");
    assert_eq!(record["format"], "velme-run/2");
    assert_eq!(
        record["effect_config"]["fetch_auth"]["rates.example"]["secret"],
        "rates"
    );
    velme_test_support::schema::assert_run_record(&record);

    let replay = ["run", "effects.velme", "--replay", "run.json"];
    assert_eq!(velme_env(&dir, &replay, &[("VELME_SECRET_RATES", "")], b"").code, 0);
    let live = velme(
        &dir,
        &[
            "run",
            "effects.velme",
            "--replay",
            "run.json",
            "--live",
            "--allow-effects",
        ],
    );
    assert_eq!(live.code, 3, "{}", live.stderr);
    assert!(live.stderr.contains("VL0802") && live.stderr.contains("velme allow"));
    let trace = velme(
        &dir,
        &["trace", "effects.velme", "--goal", "Effects", "--allow-effects"],
    );
    assert_eq!(trace.code, 3, "{}", trace.stderr);
    assert!(trace.stderr.contains("VL0802") && trace.stderr.contains("velme allow"));
}

#[test]
fn ac_cli_35_allow_effects_approves_one_run_and_saves_nothing() {
    let dir = effect_project("effects_one_run", "fetch", "[effects]\nfetch = [\"example.com\"]\n");
    let args = ["run", "effects.velme", "--goal", "Effects"];
    let root = fs::canonicalize(&dir).expect("canonical root");
    let redact = |text: &str| {
        text.replace(root.to_str().expect("utf-8"), "[ROOT]")
            .replace(dir.to_str().expect("utf-8"), "[ROOT]")
    };
    let human = velme(&dir, &args);
    assert_eq!(human.code, 3, "{}", human.stderr);
    assert!(human.stderr.contains("  [VL0802]"), "{}", human.stderr);
    let json = velme(&dir, &[&args[..], &["--json"]].concat());
    assert_eq!(json.code, 3, "{}", json.stdout);
    let envelope: serde_json::Value = serde_json::from_str(&json.stdout).expect("--json prints one JSON document");
    let pretty = serde_json::to_string_pretty(&envelope).expect("JSON value serializes");
    insta::assert_snapshot!("vl0802_human", redact(&human.stderr));
    insta::assert_snapshot!("vl0802_json", redact(&pretty));
    let approval = user_home(&dir).join("velme/approvals.toml");
    let once = velme(&dir, &[&args[..], &["--allow-effects"]].concat());
    assert_eq!(once.code, 0, "{}", once.stderr);
    assert!(!approval.exists(), "--allow-effects saves nothing");
    let again = velme(&dir, &args);
    assert_eq!(again.code, 3, "{}", again.stderr);
    assert!(again.stderr.contains("VL0802"));
}

#[test]
fn ac_cli_36_offline_rejects_fetch_before_running() {
    let dir = effect_project("effects_offline", "fetch", "[effects]\nfetch = [\"example.com\"]\n");
    let run = velme(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Effects",
            "--offline",
            "--allow-effects",
        ],
    );
    assert_eq!(run.code, 3);
    assert!(run.stderr.contains("`fetch` can't be used with `--offline`") && !run.stdout.contains("done"));
    for (cap, grant) in [
        ("clock", "clock = true"),
        ("random", "random = true"),
        ("read", "read = [\"data\"]"),
    ] {
        let dir = effect_project(&format!("effects_offline_{cap}"), cap, &format!("[effects]\n{grant}\n"));
        assert_eq!(
            velme(&dir, &["run", "effects.velme", "--goal", "Effects", "--offline"]).code,
            0
        );
    }
    let source = "language: velme/0.3\n\ngoal Fetch() -> Text:\n    effects fetch\n    plan: \"Fetch.\"\n\ngoal Main() -> Text:\n    effects fetch\n    call:\n        result = Fetch()\n    plan: \"Return result.\"\n";
    fs::write(dir.join("subtree.velme"), source).expect("subtree source");
    let run = velme(&dir, &["run", "subtree.velme", "--goal", "Main", "--offline"]);
    assert_eq!(run.code, 3, "{}", run.stderr);
    assert!(run.stderr.contains("`fetch` can't be used with `--offline`"));
}

#[test]
fn ac_cli_43_allow_requires_consent_and_saves_for_canonical_project() {
    let dir = effect_project("effects_allow", "write", "[effects]\nwrite = [\"out\", \"/tmp/out\"]\n");
    let approval = user_home(&dir).join("velme/approvals.toml");
    let run = velme(&dir, &["allow"]);
    assert_eq!(run.code, 64);
    assert!(run.stderr.contains("needs `--yes` outside a terminal"));
    assert!(!approval.exists());
    assert_eq!(
        velme(&dir, &["run", "effects.velme", "--goal", "Effects", "--yes"]).code,
        64
    );
    let run = velme(&dir, &["allow", "effects.velme", "--yes"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stdout.contains("outside project"));
    let outside = test_command(env!("CARGO_BIN_EXE_velme"))
        .current_dir(dir.parent().expect("parent"))
        .args(["allow", dir.join("effects.velme").to_str().expect("path"), "--yes"])
        .env("XDG_CONFIG_HOME", user_home(&dir))
        .env("APPDATA", user_home(&dir))
        .env_remove("VELME_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .output()
        .expect("allow from outside");
    assert!(outside.status.success(), "{}", String::from_utf8_lossy(&outside.stderr));
    assert!(
        fs::read_to_string(&approval)
            .expect("approval")
            .contains(&*dir.canonicalize().expect("root").to_string_lossy())
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(approval).expect("metadata").permissions().mode() & 0o777,
            0o600
        );
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn ac_cli_43_terminal_prompt_records_only_yes() {
    let dir = effect_project(
        "effects_allow_terminal",
        "write",
        r#"[effects]
write = ["out"]
fetch = ["rates.example"]
[effects.fetch_auth]
"rates.example" = { secret = "rates", as = "bearer" }
"#,
    );
    let home = user_home(&dir);
    let approval = home.join("velme/approvals.toml");
    for (answer, saved) in [("n\n", false), ("\n", false), ("y\n", true)] {
        let mut command = test_command("script");
        #[cfg(target_os = "macos")]
        command.args(["-q", "/dev/null", env!("CARGO_BIN_EXE_velme"), "allow"]);
        #[cfg(target_os = "linux")]
        command.args([
            "-qec",
            &format!("'{}' allow", env!("CARGO_BIN_EXE_velme").replace('\'', "'\\''")),
            "/dev/null",
        ]);
        let mut child = command
            .current_dir(&dir)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &home)
            .env_remove("VELME_API_KEY")
            .env_remove("ANTHROPIC_API_KEY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("terminal process");
        let mut stdin = child.stdin.take().expect("stdin");
        stdin.write_all(answer.as_bytes()).expect("answer");
        let output = child.wait_with_output().expect("terminal exits");
        drop(stdin);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("write: out") && stdout.contains("Allow these effects for") && stdout.contains("[y/N]")
        );
        let binding = stdout.find("sends secret `rates`").expect("binding in terminal output");
        let prompt = stdout.find("Allow these effects for").expect("prompt");
        assert!(binding < prompt, "{stdout}");
        assert_eq!(approval.exists(), saved, "terminal output: {stdout}");
        assert_eq!(stdout.contains("Approved effects for"), saved);
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn p4l_review_7_arch_f1_terminal_json_stays_json() {
    let dir = effect_project("p4l_review_7_json", "write", "[effects]\nwrite = [\"out\"]\n");
    let output_file = dir.join("result.json");
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let command = format!(
        "{} allow --json > {}",
        quote(env!("CARGO_BIN_EXE_velme")),
        quote(output_file.to_str().expect("path"))
    );
    let mut script = test_command("script");
    #[cfg(target_os = "macos")]
    script.args(["-q", "/dev/null", "sh", "-c", &command]);
    #[cfg(target_os = "linux")]
    script.args(["-qec", &command, "/dev/null"]);
    let home = user_home(&dir);
    let mut child = script
        .current_dir(&dir)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("terminal");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(b"y\n").expect("answer");
    let output = child.wait_with_output().expect("terminal exits");
    drop(stdin);
    assert!(output.status.success());
    let document: Value =
        serde_json::from_slice(&fs::read(output_file).expect("json file")).expect("one JSON document");
    assert_cli_envelope(&document);
    let terminal = String::from_utf8(output.stdout).expect("terminal text");
    assert!(
        terminal.contains("Allow these effects") && terminal.contains("Approved effects"),
        "terminal: {terminal:?}"
    );
}

#[test]
fn concurrent_approvals_keep_both_projects() {
    let first = effect_project("effects_allow_race_a", "write", "[effects]\nwrite = [\"out\"]\n");
    let second = effect_project("effects_allow_race_b", "write", "[effects]\nwrite = [\"out\"]\n");
    let home = user_home(&first);
    let mut children = Vec::new();
    for dir in [&first, &second] {
        for _ in 0..4 {
            children.push(
                test_command(env!("CARGO_BIN_EXE_velme"))
                    .args(["allow", "--yes"])
                    .current_dir(dir)
                    .env("HOME", &home)
                    .env("XDG_CONFIG_HOME", &home)
                    .env("APPDATA", &home)
                    .env_remove("VELME_API_KEY")
                    .env_remove("ANTHROPIC_API_KEY")
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("allow"),
            );
        }
    }
    for child in children {
        let output = child.wait_with_output().expect("allow exits");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
    let approvals = fs::read_to_string(home.join("velme/approvals.toml")).expect("approvals");
    for dir in [&first, &second] {
        assert!(approvals.contains(&*dir.canonicalize().expect("root").to_string_lossy()));
    }
}

#[test]
fn ac_sec_14_project_grants_and_approval_gate() {
    for (name, cap, grant, allowed) in [
        ("clock", "clock", "clock = true", true),
        ("random", "random", "random = true", true),
        ("read", "read", "read = [\"data\"]", true),
        ("absolute", "read", "read = [\"/tmp/data\"]", false),
        ("write", "write", "write = [\"out\"]", false),
        ("fetch", "fetch", "fetch = [\"example.com\"]", false),
    ] {
        let dir = effect_project(&format!("effects_grant_{name}"), cap, &format!("[effects]\n{grant}\n"));
        let run = velme(&dir, &["run", "effects.velme", "--goal", "Effects"]);
        assert_eq!(run.code, if allowed { 0 } else { 3 }, "{name}: {}", run.stderr);
        if !allowed {
            assert!(run.stderr.contains("VL0802"));
        }
    }
    let dir = effect_project("effects_no_grant", "clock", "[effects]\nclock = false\n");
    let run = velme(&dir, &["run", "effects.velme", "--goal", "Effects", "--allow-effects"]);
    assert_eq!(run.code, 3);
    assert!(run.stderr.contains("VL0802"));
}

#[test]
fn ac_cli_31_bad_effect_limits_exit_64_with_unit_help() {
    let dir = effect_project("effects_bad_limits", "clock", "[effects]\nclock = true\n");
    for setting in [
        "read_max_bytes = \"65 MiB\"",
        "fetch_timeout = \"0ms\"",
        "fetch_retries = 6",
        "unknown = 1",
        "read_max_bytes = \"16MB\"",
        "read_max_bytes = \"16\"",
    ] {
        fs::write(dir.join("velme.toml"), format!("[effects.limits]\n{setting}\n")).expect("config");
        let run = velme(&dir, &["check", "effects.velme"]);
        assert_eq!(run.code, 64, "{setting}: {}", run.stderr);
        assert!(run.stderr.contains("VL0902") && run.stderr.contains("should be") && run.stderr.contains("but got"));
        if setting.contains("16MB") || setting.ends_with("\"16\"") {
            assert!(run.stderr.contains("KiB"));
        }
    }
}

#[test]
fn the_real_clock_reads_the_time_since_the_epoch() {
    let dir = effect_project("effect_operation", "clock", "[effects]\nclock = true\n");
    let source = "language: velme/0.3\n\ngoal Now() -> Number:\n    effects clock\n    plan: \"Read the clock.\"\n";
    fs::write(dir.join("now.velme"), source).expect("source");
    let ir = serde_json::json!({"ir_version":"0.4", "builtins_version":"0.4", "goal":"Now", "effects":["clock"],
        "types":{}, "domains":{}, "inputs":[], "output":{"t":"Number"},
        "body":{"kind":"effect", "op":"now_ms", "args":[]}});
    install(&dir, "now.velme", &program(source), &ir.to_string());
    let millis = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_millis()
    };
    let before = millis();
    let run = velme(&dir, &["run", "now.velme", "--goal", "Now", "--json"]);
    let after = millis();
    assert_eq!(run.code, 0, "{}", run.stdout);
    let now = parsed(&run)["results"][0]["result"].as_u64().expect("a whole number");
    assert!(
        (before..=after).contains(&u128::from(now)),
        "{before} <= {now} <= {after}"
    );
}

#[cfg(unix)]
#[test]
fn p4l_arch_f4_f9_untrusted_and_broken_approvals_fail_closed() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = effect_project("p4l_arch_f4_f9", "fetch", "[effects]\nfetch = [\"example.com\"]\n");
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    let path = user_home(&dir).join("velme/approvals.toml");
    let parent = path.parent().expect("parent");
    assert_eq!(
        fs::metadata(parent).expect("metadata").permissions().mode() & 0o777,
        0o700
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).expect("mode");
    let run = velme(&dir, &["run", "effects.velme", "--goal", "Effects"]);
    assert_eq!(run.code, 64, "{}", run.stderr);
    assert!(run.stderr.contains("VL0901") && run.stderr.contains("approvals.toml"));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
    fs::set_permissions(parent, fs::Permissions::from_mode(0o777)).expect("mode");
    assert!(velme(&dir, &["allow", "--yes"]).stderr.contains("VL0901"));
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).expect("mode");
    fs::write(&path, "not = [toml").expect("broken");
    let broken = velme(&dir, &["allow", "--yes"]);
    assert!(
        broken.stderr.contains("VL0901")
            && broken.stderr.contains("Fix or delete it")
            && broken.stderr.contains(&*path.to_string_lossy()),
        "{}",
        broken.stderr
    );
    fs::remove_file(&path).expect("remove");
    let other = dir.join("outside");
    fs::write(&other, "").expect("outside");
    symlink(&other, &path).expect("link");
    assert!(velme(&dir, &["allow", "--yes"]).stderr.contains("VL0901"));
    fs::remove_file(&path).expect("remove link");
    let moved = parent.with_extension("moved");
    fs::rename(parent, &moved).expect("move directory");
    symlink(&moved, parent).expect("directory link");
    assert!(velme(&dir, &["allow", "--yes"]).stderr.contains("VL0901"));
}

#[cfg(target_os = "linux")]
#[test]
fn p4l_arch_f10_non_utf8_current_project_root_is_refused() {
    use std::os::unix::ffi::OsStringExt;
    let dir = effect_project("p4l_arch_f10", "read", "[effects]\nread = [\"data\"]\n");
    let invalid = dir.join(std::ffi::OsString::from_vec(vec![0xff]));
    fs::create_dir(&invalid).expect("directory");
    fs::write(invalid.join("velme.toml"), "[effects]\nread = [\"data\"]\n").expect("config");
    let run = velme(&invalid, &["allow", "--yes"]);
    assert_eq!(run.code, 64);
    assert!(run.stderr.contains("not UTF-8"), "{}", run.stderr);
    assert!(!user_home(&invalid).join("velme/approvals.toml").exists());
}

/// Goals with local effects (`runtime/30` R-RUN-05, R-RUN-32–34): random seeds, files saved and refused, a missing
/// directory listed and a path escaping the grant.
const LOCAL_EFFECTS: &str = "language: velme/0.3

goal Roll() -> List<Number>:
    effects random
    plan: \"Two seeds.\"

goal Save(t: Text) -> List<OutputFile>:
    effects write
    plan: \"Save t twice.\"

goal Clash() -> List<OutputFile>:
    effects write
    plan: \"Save two texts to one path.\"

goal Scan() -> List<Text>:
    effects read
    plan: \"List a missing directory.\"

goal Peek() -> Text?:
    effects read
    plan: \"Read outside the grant.\"

goal ReadTwice() -> List<Text?>:
    effects read
    plan: \"Read two files.\"

goal Unlucky() -> Number:
    effects random
    plan: \"Divide a seed by zero.\"
";

/// A project in a fresh directory for `test` holding [`LOCAL_EFFECTS`], with hand-written IR for each goal and a grant
/// of `random`, `read` of `data` and `write` of `out`.
fn local_effects(test: &str) -> PathBuf {
    save_project(test, &["out/b.txt", "out/sub/a.txt"])
}

fn save_project(test: &str, paths: &[&str]) -> PathBuf {
    let dir = copy("add", test);
    fs::write(dir.join("effects.velme"), LOCAL_EFFECTS).expect("source");
    fs::write(
        dir.join("velme.toml"),
        "[effects]\nrandom = true\nread = [\"data\"]\nwrite = [\"out\"]\n",
    )
    .expect("config");
    let text = serde_json::json!({"t": "Text"});
    let file = serde_json::json!({"t": "Record", "name": "OutputFile"});
    let literal = |value: &str| serde_json::json!({"kind": "literal", "type": text, "value": value});
    let saved = |path: &str, body: serde_json::Value| serde_json::json!({"kind": "record", "type": "OutputFile", "fields": {"path": literal(path), "text": body}});
    let effect = |op: &str, args: Vec<serde_json::Value>| serde_json::json!({"kind": "effect", "op": op, "args": args});
    let files = serde_json::json!({"OutputFile": {"fields": [["path", text], ["text", text]]}});
    let numbers = serde_json::json!({"t": "List", "of": {"t": "Number"}});
    let file_list = serde_json::json!({"t": "List", "of": file});
    let input = serde_json::json!({"kind": "input", "name": "t"});
    let goals = [
        (
            "Roll",
            "random",
            serde_json::json!({}),
            serde_json::json!([]),
            numbers.clone(),
            serde_json::json!({"kind": "list", "of": {"t": "Number"},
                "items": [effect("fresh_seed", vec![]), effect("fresh_seed", vec![])]}),
        ),
        (
            "Save",
            "write",
            files.clone(),
            serde_json::json!([["t", text]]),
            file_list.clone(),
            serde_json::json!({"kind": "list", "of": file,
                "items": paths.iter().map(|path| saved(path, input.clone())).collect::<Vec<_>>()}),
        ),
        (
            "Clash",
            "write",
            files,
            serde_json::json!([]),
            file_list,
            serde_json::json!({"kind": "list", "of": file,
                "items": [saved("out/c.txt", literal("x")), saved("out/c.txt", literal("y"))]}),
        ),
        (
            "Scan",
            "read",
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::json!({"t": "List", "of": text}),
            effect("list_files", vec![literal("data/missing")]),
        ),
        (
            "ReadTwice",
            "read",
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::json!({"t": "List", "of": {"t": "Optional", "of": text}}),
            serde_json::json!({"kind": "list", "of": {"t": "Optional", "of": text},
                "items": [effect("read_text", vec![literal("data/a")]), effect("read_text", vec![literal("data/b")])]}),
        ),
        (
            "Peek",
            "read",
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::json!({"t": "Optional", "of": text}),
            effect("read_text", vec![literal("data/../velme.toml")]),
        ),
        (
            "Unlucky",
            "random",
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::json!({"t": "Number"}),
            serde_json::json!({"kind": "binary", "op": "div", "left": effect("fresh_seed", vec![]),
                "right": {"kind": "literal", "type": {"t": "Number"}, "value": 0}}),
        ),
    ];
    let program = program(LOCAL_EFFECTS);
    for (goal, capability, types, inputs, output, body) in goals {
        let ir = serde_json::json!({"ir_version": "0.4", "builtins_version": "0.4", "goal": goal,
            "effects": [capability], "types": types, "domains": {}, "inputs": inputs, "output": output, "body": body});
        install(&dir, "effects.velme", &program, &ir.to_string());
    }
    dir
}

/// A trace without its timing fields.
fn untimed(value: &Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(k, _)| !k.ends_with("_us"))
                .map(|(k, v)| (k.clone(), untimed(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(untimed).collect()),
        other => other.clone(),
    }
}

#[test]
fn ac_cli_37_one_seed_gives_the_same_seeds_result_and_trace() {
    let dir = local_effects("effects_seed");
    let trace = |seed: &str| {
        let run = velme(
            &dir,
            &["trace", "effects.velme", "--goal", "Roll", "--seed", seed, "--json"],
        );
        assert_eq!(run.code, 0, "{}", run.stdout);
        parsed(&run)["results"][0].clone()
    };
    let (first, second) = (trace("7"), trace("7"));
    assert_eq!(untimed(&first), untimed(&second));
    assert_eq!(first["trace"]["run_seed"], 7);
    let seeds = first["result"].as_array().expect("two seeds");
    assert_eq!(seeds.len(), 2);
    assert_ne!(seeds[0], seeds[1]);
    assert_ne!(first["result"], trace("8")["result"]);
    // Without `--seed`, the operating system's RNG seeds the run, and the trace records it.
    let unseeded = trace("0");
    assert_eq!(unseeded["trace"]["run_seed"], 0);
    // F6: the seed is below 2⁵³, so every JSON reader keeps it exactly; `parsed` checks the schema's maximum.
    for _ in 0..8 {
        let random = velme(&dir, &["trace", "effects.velme", "--goal", "Roll", "--json"]);
        let seed = parsed(&random)["results"][0]["trace"]["run_seed"]
            .as_u64()
            .expect("a seed");
        assert!(seed < 1 << 53, "{seed}");
    }
    let past = velme(
        &dir,
        &["run", "effects.velme", "--goal", "Roll", "--seed", "9007199254740992"],
    );
    assert_eq!(past.code, 64, "{}", past.stderr);
    assert!(past.stderr.contains("from 0 to 9007199254740991"), "{}", past.stderr);
}

/// F12: a failed run of a goal declaring `random` names its seed on stderr, beside the failure and under `-q` too, so
/// it can be run again; a run that didn't fail, or doesn't declare `random`, doesn't.
#[test]
fn f12_a_failed_random_run_names_its_seed() {
    let dir = local_effects("effects_failed_seed");
    for quiet in [&[][..], &["-q"]] {
        let args: Vec<&str> = [
            &[
                "run",
                "effects.velme",
                "--goal",
                "Unlucky",
                "--seed",
                "42",
                "--allow-effects",
            ][..],
            quiet,
        ]
        .concat();
        let failed = velme(&dir, &args);
        assert_eq!(failed.code, 3, "{}", failed.stderr);
        assert!(
            failed.stderr.ends_with("run seed 42 (rerun with `--seed 42`)\n"),
            "{}",
            failed.stderr
        );
        assert!(!failed.stdout.contains("run seed"), "{}", failed.stdout);
    }
    let ok = velme(&dir, &["run", "effects.velme", "--goal", "Roll", "--seed", "42"]);
    assert!(!ok.stderr.contains("run seed") && !ok.stdout.contains("run seed"));
    let pure = velme(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Peek",
            "--seed",
            "42",
            "--allow-effects",
        ],
    );
    assert_eq!(pure.code, 3, "{}", pure.stderr);
    assert!(!pure.stderr.contains("run seed"), "{}", pure.stderr);
}

#[test]
fn p9d3_r2_f7_one_write_exercises_both_grants() {
    let dir = save_project("one_write", &["out/sub/a.txt"]);
    write_project_config(&dir, "[effects]\nwrite = [\"out\", \"out/sub\"]\n");
    let envelope = parsed(&velme(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Save",
            "--arg",
            "t=\"hi\"",
            "--allow-effects",
            "--json",
            "--record",
            "save.json",
        ],
    ));
    assert_eq!(
        envelope["results"][0]["saved"],
        serde_json::json!([{"path":"out/sub/a.txt"}])
    );
    let replay = parsed(&velme(
        &dir,
        &["run", "effects.velme", "--json", "--replay", "save.json"],
    ));
    for (doc, mode) in [(&envelope, "live"), (&replay, "replayed")] {
        let trust = &doc["results"][0]["trust"];
        assert_eq!(trust["effects"], serde_json::json!([format!("write:{mode}")]));
        assert_eq!(
            trust["grants"],
            serde_json::json!([format!("write:out/sub:{mode}"), format!("write:out:{mode}")])
        );
    }
}

#[test]
fn ac_cli_40_a_run_lists_saved_files_when_publication_succeeds() {
    let dir = local_effects("effects_saved");
    let args = [
        "run",
        "effects.velme",
        "--goal",
        "Save",
        "--arg",
        "t=\"hi\"",
        "--allow-effects",
    ];
    let human = velme(&dir, &args);
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert!(
        human.stdout.contains("Saved out/b.txt\nSaved out/sub/a.txt\n"),
        "{}",
        human.stdout
    );
    assert_eq!(fs::read_to_string(dir.join("out/sub/a.txt")).expect("saved"), "hi");
    let json = velme(&dir, &[&args[..], &["--json"]].concat());
    let envelope = parsed(&json);
    // F7: each file is an object, so the entry can grow without breaking readers.
    assert_eq!(
        envelope["results"][0]["saved"],
        serde_json::json!([{"path": "out/b.txt"}, {"path": "out/sub/a.txt"}])
    );
    // F14, D-201: `-q` keeps the `Saved` lines, which report writes to the user's disk, like the result.
    let quiet = velme(&dir, &[&args[..], &["-q"]].concat());
    assert_eq!(
        quiet.stdout,
        "Saved out/b.txt\nSaved out/sub/a.txt\n\nResult:\n[\n  {\n    \"path\": \"out/b.txt\",\n    \"text\": \"hi\"\n  },\n  {\n    \"path\": \"out/sub/a.txt\",\n    \"text\": \"hi\"\n  }\n]\n"
    );
    // A conflict prevents publication, so neither output lists saved files.
    let clash = ["run", "effects.velme", "--goal", "Clash", "--allow-effects"];
    let failed = velme(&dir, &clash);
    assert_eq!(failed.code, 3, "{}", failed.stderr);
    assert!(!failed.stdout.contains("Saved"));
    assert!(!dir.join("out/c.txt").exists());
    let envelope = parsed(&velme(&dir, &[&clash[..], &["--json"]].concat()));
    assert!(envelope["results"][0].get("saved").is_none());
}

/// AC-RUN-28 and AC-RUN-34 through the CLI: a run counter of `[effects.limits]` stops the run with `VL0611`, the trace's
/// `stopped_by` and `-v`'s `run limit:` line naming it, and a stopped run saves nothing.
#[test]
fn ac_run_28_ac_run_34_run_counters_are_named_by_stopped_by_and_verbose() {
    let dir = local_effects("effects_counters");
    let config = fs::read_to_string(dir.join("velme.toml")).expect("config");
    for (goal, input, limit, key) in [
        ("ReadTwice", &[][..], "read_max_ops = 1", "read_max_ops"),
        (
            "Save",
            &["--arg", "t=\"hi\""][..],
            "write_max_files = 1",
            "write_max_files",
        ),
    ] {
        fs::write(dir.join("velme.toml"), format!("{config}[effects.limits]\n{limit}\n")).expect("config");
        let args: Vec<&str> = [
            &["run", "effects.velme", "--goal", goal][..],
            input,
            &["--allow-effects", "-v"],
        ]
        .concat();
        let run = velme(&dir, &args);
        assert_eq!(run.code, 3, "{}", run.stderr);
        assert!(run.stderr.contains("[VL0611]"), "{}", run.stderr);
        assert!(run.stderr.contains(&format!("run limit: {key}\n")), "{}", run.stderr);
        let trace_args: Vec<&str> = [&["trace"][..], &args[1..args.len() - 1], &["--json"]].concat();
        let traced = parsed(&velme(&dir, &trace_args));
        assert_eq!(traced["results"][0]["trace"]["stopped_by"], key);
        assert_eq!(traced["results"][0]["trust"]["effective_limits"][key], 1);
        assert!(traced["results"][0]["trust"]["effects"].is_null());
        assert!(!dir.join("out").exists());
    }
}

/// Runs `goal` of a [`local_effects`] project as is and with `--json`, and snapshots both as `<name>_human` and
/// `<name>_json`.
fn local_effect_snapshots(goal: &str, code: &str) -> (String, String) {
    let dir = local_effects(&format!("effects_{}", code.to_lowercase()));
    let args = ["run", "effects.velme", "--goal", goal, "--allow-effects"];
    let human = velme(&dir, &args);
    assert_eq!(human.code, 3, "{}", human.stderr);
    assert!(human.stderr.contains(&format!("  [{code}]")), "{}", human.stderr);
    let json = velme(&dir, &[&args[..], &["--json"]].concat());
    let envelope = parsed(&json);
    let pretty = serde_json::to_string_pretty(&envelope).expect("JSON value serializes");
    assert!(pretty.contains(&format!("\"code\": \"{code}\"")), "{pretty}");
    (human.stderr, pretty)
}

#[test]
fn vl0608_a_missing_directory_listed() {
    let (human, json) = local_effect_snapshots("Scan", "VL0608");
    insta::assert_snapshot!("vl0608_human", human);
    insta::assert_snapshot!("vl0608_json", json);
}

#[test]
fn vl0612_two_texts_saved_to_one_path() {
    let (human, json) = local_effect_snapshots("Clash", "VL0612");
    insta::assert_snapshot!("vl0612_human", human);
    insta::assert_snapshot!("vl0612_json", json);
}

#[test]
fn vl0803_a_read_outside_the_grant() {
    let (human, json) = local_effect_snapshots("Peek", "VL0803");
    insta::assert_snapshot!("vl0803_human", human);
    insta::assert_snapshot!("vl0803_json", json);
}

/// A project whose goal `Effects` reads `data/a.txt` (`hello`), granted `read = ["data"]` and recording as `record`.
fn read_project(test: &str, record: &str) -> PathBuf {
    let dir = copy("add", test);
    let source = "language: velme/0.3\n\ngoal Effects() -> Text?:\n    effects read\n    plan: \"Read data/a.txt.\"\n";
    fs::write(dir.join("effects.velme"), source).expect("source");
    fs::write(
        dir.join("velme.toml"),
        format!("[effects]\nread = [\"data\"]\n{record}"),
    )
    .expect("config");
    fs::create_dir_all(dir.join("data")).expect("data");
    fs::write(dir.join("data/a.txt"), "hello").expect("data file");
    let ir = serde_json::json!({
        "ir_version":"0.4", "builtins_version":"0.4", "goal":"Effects", "effects":["read"],
        "types":{}, "domains":{}, "inputs":[], "output":{"t":"Optional","of":{"t":"Text"}},
        "body":{"kind":"effect", "op":"read_text", "args":[{"kind":"literal","type":{"t":"Text"},"value":"data/a.txt"}]}
    });
    install(&dir, "effects.velme", &program(source), &ir.to_string());
    dir
}

#[test]
fn r_cli_32_record_writes_the_run_after_it_and_says_so_even_under_quiet() {
    let dir = read_project("record_writes", "");
    let args = ["run", "effects.velme", "--goal", "Effects", "--allow-effects"];
    let plain = velme(&dir, &[&args[..], &["--record", "run.json"]].concat());
    assert_eq!(plain.code, 0, "{}{}", plain.stdout, plain.stderr);
    assert!(plain.stderr.contains("Recorded run.json"), "{}", plain.stderr);
    let first = fs::read_to_string(dir.join("run.json")).expect("a record");
    let record: Value = serde_json::from_str(&first).expect("JSON");
    velme_test_support::schema::assert_run_record(&record);
    assert_eq!(record["goal"], "Effects");
    assert_eq!(record["events"][0]["op"], "read_text");
    assert_eq!(record["events"][0]["args"][0]["value"], "data/a.txt");
    assert_eq!(record["events"][0]["digest"]["bytes"], 7);
    assert_eq!(record["outcome"]["code"], "ok");
    assert!(record.get("run_seed").is_none() && record.get("now_ms").is_none());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            fs::metadata(dir.join("run.json")).expect("meta").permissions().mode() & 0o777,
            0o600
        );
    }
    // The same run makes the same bytes, and `-q` keeps the line like the `Saved` lines.
    let quiet = velme(&dir, &[&args[..], &["--record", "again.json", "-q"]].concat());
    assert_eq!(quiet.code, 0, "{}", quiet.stderr);
    assert!(quiet.stderr.contains("Recorded again.json"), "{}", quiet.stderr);
    assert_eq!(
        first,
        fs::read_to_string(dir.join("again.json")).expect("a second record")
    );
    // `trace` takes it too, and its `--json` trace holds the event and passes the published schema.
    let traced = velme(
        &dir,
        &[
            "trace",
            "effects.velme",
            "--goal",
            "Effects",
            "--allow-effects",
            "--json",
            "--record",
            "t.json",
        ],
    );
    assert_eq!(traced.code, 0, "{}{}", traced.stdout, traced.stderr);
    let envelope = parsed(&traced);
    let event = &envelope["results"][0]["trace"]["goal"]["effects"][0];
    assert_eq!(event["digest"]["bytes"], 7);
    assert_eq!(event["path"], serde_json::json!([]));
    assert_eq!(first, fs::read_to_string(dir.join("t.json")).expect("a third record"));
    let human = velme(
        &dir,
        &["trace", "effects.velme", "--goal", "Effects", "--allow-effects"],
    );
    assert!(
        human.stdout.contains("effect read_text(\"data/a.txt\") → b3:"),
        "{}",
        human.stdout
    );
}

#[test]
fn r_cli_32_the_policy_decides_what_the_record_keeps_and_the_proxy_is_never_in_it() {
    for (policy, key) in [("full", "result"), ("none", "args_digest"), ("digest", "digest")] {
        let dir = read_project(
            &format!("record_policy_{policy}"),
            &format!("[effects.record]\nread = \"{policy}\"\n"),
        );
        let run = velme_env(
            &dir,
            &[
                "run",
                "effects.velme",
                "--goal",
                "Effects",
                "--allow-effects",
                "--record",
                "r.json",
            ],
            &[("HTTPS_PROXY", "http://user:proxysecret@proxy.example.test:3128")],
            b"",
        );
        assert_eq!(run.code, 0, "{}", run.stderr);
        let text = fs::read_to_string(dir.join("r.json")).expect("a record");
        assert!(!text.contains("proxysecret") && !text.contains("proxy.example.test"));
        let record: Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(record["record_policy"]["read"], policy);
        let event = &record["events"][0];
        assert!(event.get(key).is_some(), "{policy}: {event}");
        assert_eq!(event.get("args").is_some(), policy != "none");
        assert_eq!(
            event.get("result"),
            (policy == "full").then(|| serde_json::json!("hello")).as_ref()
        );
    }
}

#[test]
fn r_cli_32_a_record_path_the_run_reads_or_keeps_is_refused_before_the_run() {
    let dir = read_project("record_refused", "");
    let toml = fs::read(dir.join("velme.toml")).expect("config");
    let source = fs::read(dir.join("effects.velme")).expect("source");
    for path in [
        "velme.toml",
        "velme.lock",
        "effects.velme",
        ".velme/run.json",
        "data/../velme.toml",
    ] {
        let run = velme(
            &dir,
            &[
                "run",
                "effects.velme",
                "--goal",
                "Effects",
                "--allow-effects",
                "--record",
                path,
            ],
        );
        assert_eq!(run.code, 64, "{path}: {}{}", run.stdout, run.stderr);
        assert!(run.stderr.contains("VL0902"), "{path}: {}", run.stderr);
        assert!(!run.stdout.contains("hello"), "{path}: refused before anything ran");
    }
    assert_eq!(toml, fs::read(dir.join("velme.toml")).expect("unchanged"));
    assert_eq!(source, fs::read(dir.join("effects.velme")).expect("unchanged"));
    // Only `run` and `trace` take the flag.
    let check = velme(&dir, &["check", "effects.velme", "--record", "r.json"]);
    assert_eq!(check.code, 64);
    assert!(check.stderr.contains("VL0902") && !dir.join("r.json").exists());
}

#[test]
fn r_cli_32_a_failed_record_write_is_vl0901_after_the_results_with_the_runs_own_exit() {
    let dir = read_project("record_write_fails", "");
    // The folder isn't there, so the record can't be made, but the run succeeded: exit 64 and its result printed.
    let run = velme(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Effects",
            "--allow-effects",
            "--record",
            "missing/r.json",
        ],
    );
    assert_eq!(run.code, 64, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("hello"), "{}", run.stdout);
    assert!(
        run.stderr.contains("VL0901") && !run.stderr.contains("Recorded"),
        "{}",
        run.stderr
    );
    let json = velme(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Effects",
            "--allow-effects",
            "--json",
            "--record",
            "missing/r.json",
        ],
    );
    assert_eq!(json.code, 64);
    let envelope = parsed(&json);
    assert_eq!(envelope["results"][0]["result"], "hello");
    assert_eq!(envelope["diagnostics"][0]["code"], "VL0901");
    // A run that fails on its own keeps its exit when the record fails too.
    fs::remove_file(dir.join("data/a.txt")).expect("remove the file");
    fs::write(dir.join("velme.toml"), "[effects]\nread = [\"nowhere\"]\n").expect("config");
    let failed = velme(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Effects",
            "--allow-effects",
            "--record",
            "missing/r.json",
        ],
    );
    assert_eq!(failed.code, 3, "{}{}", failed.stdout, failed.stderr);
    assert!(failed.stderr.contains("VL0901"), "{}", failed.stderr);
    // A failed run is recorded with its failure when the write works.
    let kept = velme(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Effects",
            "--allow-effects",
            "--record",
            "failed.json",
        ],
    );
    assert_eq!(kept.code, 3);
    let record: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("failed.json")).expect("a record")).expect("JSON");
    velme_test_support::schema::assert_run_record(&record);
    assert_eq!(record["outcome"]["code"], "VL0803");
    assert_eq!(record["events"][0]["failure"]["code"], "VL0803");
    assert_eq!(record["events"][0]["failure"]["target"], "data/a.txt");
}

#[test]
fn ac_cli_32_a_bad_effects_config_is_vl0902_with_exit_64() {
    let dir = read_project("effects_config_bad", "");
    for config in [
        "[effects]\nunknown = true\n",
        "[effects.options]\nfetch_redirects = \"anywhere\"\n",
        "[effects.options]\nunknown_option = true\n",
        "[effects.record]\nread = \"everything\"\n",
        "[effects.record]\nfetch = \"loud\"\n",
        "[effects.record]\nwrite = \"full\"\n",
        "[effects]\nread = [\"a/../b\"]\n",
        "[effects]\nread = [\".velme/data\"]\n",
        "[effects]\nwrite = [\"x/.VELME\"]\n",
        "[effects.fetch_auth]\n\"rates.example\" = { secret = \"rates\", as = \"bearer\" }",
    ] {
        fs::write(dir.join("velme.toml"), config).expect("config");
        for args in [
            ["run", "effects.velme", "--goal", "Effects"],
            ["check", "effects.velme", "--goal", "Effects"],
        ] {
            let run = velme(&dir, &args);
            assert_eq!(run.code, 64, "{config}: {}{}", run.stdout, run.stderr);
            assert!(run.stderr.contains("VL0902"), "{config}: {}", run.stderr);
        }
    }
}

/// The variants of the effects tables that AC-CLI-33 and AC-ART-19 change one at a time.
const EFFECT_CHANGES: [&str; 5] = [
    "[effects]\nread = [\"data\", \"more\"]\nclock = true\n",
    "[effects]\nread = [\"data\"]\n[effects.limits]\nread_max_ops = 300\n",
    "[effects]\nread = [\"data\"]\n[effects.options]\nread_follow_symlinks = true\n",
    "[effects]\nread = [\"data\"]\n[effects.record]\nread = \"full\"\n",
    "[effects]\nread = [\"data\"]\n[effects.record]\nfetch = \"none\"\nread = \"none\"\n",
];

#[test]
fn ac_cli_33_changing_the_effects_config_leaves_every_lock_entry_fresh() {
    let dir = read_project("effects_config_fresh", "");
    let lock = fs::read(dir.join("velme.lock")).expect("lock");
    for config in EFFECT_CHANGES {
        fs::write(dir.join("velme.toml"), config).expect("config");
        let run = velme(
            &dir,
            &[
                "run",
                "effects.velme",
                "--goal",
                "Effects",
                "--locked",
                "--allow-effects",
            ],
        );
        assert_eq!(run.code, 0, "{config}: {}{}", run.stdout, run.stderr);
        assert!(run.stdout.contains("hello"), "{config}: {}", run.stdout);
        assert_eq!(lock, fs::read(dir.join("velme.lock")).expect("lock"), "{config}");
    }
}

#[test]
fn ac_art_19_changing_the_effects_config_changes_no_key_and_a_rebuild_calls_no_provider() {
    let dir = read_project("effects_config_keys", "");
    let artifacts = |dir: &Path| -> BTreeMap<String, Vec<u8>> {
        tree(dir)
            .into_iter()
            .filter(|(name, _)| name.starts_with(".velme/") || name == "velme.lock")
            .collect()
    };
    let before = artifacts(&dir);
    assert!(before.len() > 1, "a lock and an artifact");
    for config in EFFECT_CHANGES {
        fs::write(dir.join("velme.toml"), config).expect("config");
        let build = velme(&dir, &["build", "effects.velme", "--offline", "--json"]);
        assert_eq!(build.code, 0, "{config}: {}{}", build.stdout, build.stderr);
        let envelope = parsed(&build);
        assert_eq!(envelope["summary"]["calls"], 0, "{config}");
        assert_eq!(envelope["summary"]["lock_hits"], 1, "{config}");
        assert_eq!(
            before,
            artifacts(&dir),
            "{config}: no signature, key, entry or artifact changed"
        );
    }
}

#[test]
fn ac_run_41_record_has_every_member_and_the_policy_decides_the_payload() {
    for (policy, args, result) in [("digest", true, false), ("full", true, true), ("none", false, false)] {
        let dir = read_project(
            &format!("ac_run_41_{policy}"),
            &format!("[effects.record]\nread = \"{policy}\"\n"),
        );
        let run = velme(
            &dir,
            &[
                "run",
                "effects.velme",
                "--goal",
                "Effects",
                "--allow-effects",
                "--record",
                "r.json",
            ],
        );
        assert_eq!(run.code, 0, "{}", run.stderr);
        let record: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("r.json")).expect("a record")).expect("JSON");
        velme_test_support::schema::assert_run_record(&record);
        for member in [
            "format",
            "goal",
            "execution_id",
            "versions",
            "inputs",
            "effect_config",
            "record_policy",
            "events",
            "outcome",
        ] {
            assert!(record.get(member).is_some(), "{member}");
        }
        assert_eq!(record["versions"]["ir_version"], "0.4");
        assert_eq!(record["effect_config"]["read"], serde_json::json!(["data"]));
        assert_eq!(record["record_policy"]["read"], policy);
        let event = &record["events"][0];
        assert_eq!(event.get("args").is_some(), args, "{policy}");
        assert_eq!(event.get("args_digest").is_some(), !args, "{policy}");
        assert_eq!(
            event.get("result"),
            result.then(|| serde_json::json!("hello")).as_ref(),
            "{policy}"
        );
        assert_eq!(event.get("digest").is_some(), !result, "{policy}");
    }
    // `now_ms` for a root that declares `clock`, `run_seed` for one that declares `random`, and only those.
    for (capability, member, other) in [("clock", "now_ms", "run_seed"), ("random", "run_seed", "now_ms")] {
        let grant = format!("[effects]\n{capability} = true\n");
        let dir = effect_project(&format!("ac_run_41_{capability}"), capability, &grant);
        let run = velme(
            &dir,
            &[
                "run",
                "effects.velme",
                "--goal",
                "Effects",
                "--seed",
                "5",
                "--allow-effects",
                "--record",
                "r.json",
            ],
        );
        assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
        let record: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("r.json")).expect("a record")).expect("JSON");
        velme_test_support::schema::assert_run_record(&record);
        assert!(
            record.get(member).is_some() && record.get(other).is_none(),
            "{capability}: {record}"
        );
        assert_eq!(record["events"], serde_json::json!([]));
        if member == "run_seed" {
            assert_eq!(record["run_seed"], 5);
        }
    }
}

fn replay_json(dir: &Path, live: bool, backend: &str) -> Run {
    let mut args = vec![
        "trace",
        "effects.velme",
        "--replay",
        "run.json",
        "--backend",
        backend,
        "--json",
    ];
    if live {
        args.extend(["--live", "--allow-effects"]);
    }
    velme(dir, &args)
}

fn recorded_read(test: &str, policy: &str) -> (PathBuf, Value, Value) {
    let dir = read_project(test, &format!("[effects.record]\nread = \"{policy}\"\n"));
    let run = velme(
        &dir,
        &[
            "trace",
            "effects.velme",
            "--goal",
            "Effects",
            "--record",
            "run.json",
            "--json",
        ],
    );
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    let envelope = serde_json::from_str(&run.stdout).expect("envelope");
    let record = serde_json::from_str(&fs::read_to_string(dir.join("run.json")).expect("record")).expect("JSON");
    (dir, record, envelope)
}

#[test]
fn p9d3_r3_stopped_replay_sibling_reads_have_no_partial_sets() {
    use serde_json::json;
    let dir = read_project("replay_sibling_reads", "[effects.record]\nread = \"digest\"\n");
    let source = r#"language: velme/0.3
goal First() -> Text?:
    effects read
    plan: "Read the first file."
goal Second() -> Text?:
    effects read
    plan: "Read the second file."
goal Both() -> Text:
    effects read
    call:
        a = First()
        b = Second()
    plan: "Return done."
"#;
    fs::write(dir.join("effects.velme"), source).unwrap();
    fs::write(dir.join("data/b.txt"), "second").unwrap();
    let program = program(source);
    for (goal, file) in [("First", "a"), ("Second", "b"), ("Both", "")] {
        let id = velme_test_support::goal_id(&program, goal);
        let calls = velme_check::calls(&program, id).unwrap();
        let text = json!({"t":"Text"});
        let (output, body) = if file.is_empty() {
            (text.clone(), json!({"kind":"literal","type":text,"value":"done"}))
        } else {
            (
                json!({"t":"Optional","of":text}),
                json!({"kind":"effect","op":"read_text",
                "args":[{"kind":"literal","type":text,"value":format!("data/{file}.txt")}]}),
            )
        };
        let ir = json!({"ir_version":"0.4","builtins_version":"0.4","goal":goal,"effects":["read"],
            "types":{},"domains":{},"inputs":[],"output":output,"calls":calls,"body":body});
        install(&dir, "effects.velme", &program, &ir.to_string());
    }
    let run = velme(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Both",
            "--record",
            "run.json",
            "--allow-effects",
        ],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    let record: Value = serde_json::from_slice(&fs::read(dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(record["events"].as_array().unwrap().len(), 2);
    fs::write(dir.join("data/a.txt"), "changed").unwrap();
    for jobs in ["1", "4"] {
        let run = velme(
            &dir,
            &[
                "run",
                "effects.velme",
                "--replay",
                "run.json",
                "--live",
                "--allow-effects",
                "--jobs",
                jobs,
                "--json",
            ],
        );
        replay_code(&run, "VL0904", 64);
        assert!(run.stdout.contains("changed"), "{}", run.stdout);
        let trust = &parsed(&run)["results"][0]["trust"];
        assert_eq!(trust.get("effects"), Some(&Value::Null));
        assert_eq!(trust.get("grants"), Some(&Value::Null));
        assert_eq!(trust["validation_cached"], false);
    }
}

#[test]
fn p9d3_r3_recorded_stop_invalidates_observations() {
    use serde_json::json;
    let (dir, mut record, _) = recorded_read("recorded_trust_stop", "full");
    record["events"] = json!([]);
    for code in ["VL0603", "VL0611"] {
        record["outcome"] = json!({"code":code,"failure":{"code":code,"message":"recorded stop"}});
        put_record(&dir, &record);
        let run = replay_json(&dir, false, "interp");
        replay_code(&run, code, 3);
        let trust = &parsed(&run)["results"][0]["trust"];
        assert_eq!(trust.get("effects"), Some(&Value::Null));
        assert_eq!(trust.get("grants"), Some(&Value::Null));
        assert_eq!(trust["validation_cached"], false);
    }
}

#[test]
fn ac_cli_53_authority_is_operation_local() {
    let project = copy("add", "trust_artifacts");
    fs::write(project.join("policy.json"), r#"{"roots":["Add"]}"#).expect("policy");
    let bindings = velme(
        &project,
        &[
            "bindings",
            ADD,
            "--policy",
            "policy.json",
            "--out",
            "generated",
            "--json",
        ],
    );
    assert_eq!(bindings.code, 0, "{}", bindings.stdout);
    // Check emits goal results only for failed pins.
    fs::rename(project.join(".velme/artifacts"), project.join("missing")).expect("hide artifacts");
    let check = velme(&project, &["check", ADD, "--json"]);
    assert_ne!(check.code, 0);
    for reply in [bindings, check] {
        let doc = parsed(&reply);
        let results = doc["results"].as_array().expect("goal results");
        assert!(!results.is_empty());
        for result in results {
            let trust = &result["trust"];
            assert_eq!(trust.as_object().expect("trust").len(), 6);
            assert!(trust["examples_rerun"].is_null());
        }
    }
    let broken = copy("add_broken", "trust_failed_examples");
    for command in ["test", "build"] {
        let reply = velme(&broken, &[command, ADD, "--locked", "--json"]);
        assert_ne!(reply.code, 0);
        assert_eq!(parsed(&reply)["results"][0]["trust"]["examples_rerun"], true);
    }
    let limits = local_effects("trust_limits");
    write_project_config(
        &limits,
        "[effects]\nread = [\"data\"]\n[effects.limits]\nread_max_ops = 1\n",
    );
    let stopped = parsed(&velme(
        &limits,
        &[
            "trace",
            "effects.velme",
            "--goal",
            "ReadTwice",
            "--allow-effects",
            "--json",
        ],
    ));
    assert_eq!(stopped["results"][0]["trust"]["effective_limits"]["read_max_ops"], 1);
    assert!(stopped["results"][0]["trust"]["grants"].is_null());
    let (dir, _, live) = recorded_read("trust_read", "full");
    let evidence = &live["results"][0]["trust"];
    assert_eq!(evidence["effects"], serde_json::json!(["read_text:live"]));
    assert_eq!(evidence["grants"], serde_json::json!(["read:data:live"]));
    let replay = parsed(&replay_json(&dir, false, "interp"));
    let trust = &replay["results"][0]["trust"];
    assert_eq!(trust["effects"], serde_json::json!(["read_text:replayed"]));
    assert_eq!(trust["grants"], serde_json::json!(["read:data:replayed"]));
    assert!(!trust.to_string().contains("a.txt"));
    assert_eq!(trust["examples_rerun"], false);

    for command in ["test", "build"] {
        let output = velme(&dir, &[command, "effects.velme", "--json"]);
        let doc = parsed(&output);
        let evidence = &doc["results"][0]["trust"];
        assert_eq!(evidence.as_object().unwrap().len(), 6);
        assert!(evidence["examples_rerun"].is_null());
        assert!(!evidence.to_string().contains(":live"));
    }
}

// P9d3 R1 F1/F13: exercise a binding actually loaded by this operation.
// Unix only: a saved fetch_auth approval is VL0901 on Windows by design.
#[cfg(unix)]
#[test]
fn p9d3_r3_credential_collisions_make_only_affected_fields_unavailable() {
    let dir = copy("add", "trust_secret");
    let source =
        "language: velme/0.3\n\ngoal Effects() -> Text?:\n    effects read, fetch\n    plan: \"Read a file.\"\n";
    fs::write(dir.join("effects.velme"), source).expect("credential fixture");
    write_project_config(
        &dir,
        r#"[effects]
read = ["data/fixture-key"]
fetch = ["rates.example"]
[effects.fetch_auth]
"rates.example" = { secret = "shared", as = "bearer" }
"#,
    );
    fs::create_dir_all(dir.join("data/fixture-key")).expect("credential fixture");
    fs::write(dir.join("data/fixture-key/a"), "hello").expect("credential fixture");
    let ir = serde_json::json!({
        "ir_version":"0.4", "builtins_version":"0.4", "goal":"Effects", "effects":["fetch","read"],
        "types":{
            "HttpHeader":{"fields":[["name",{"t":"Text"}],["value",{"t":"Text"}]]},
            "HttpResponse":{"fields":[["status",{"t":"Number"}],["headers",{"t":"List","of":{"t":"Record","name":"HttpHeader"}}],["body",{"t":"Text"}]]}
        }, "domains":{}, "inputs":[], "output":{"t":"Optional","of":{"t":"Text"}},
        "body":{"kind":"effect", "op":"read_text", "args":[{"kind":"literal","type":{"t":"Text"},"value":"data/fixture-key/a"}]}
    });
    install(&dir, "effects.velme", &program(source), &ir.to_string());
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    let args = ["run", "effects.velme", "--goal", "Effects", "--json"];
    let baseline = parsed(&velme_env(&dir, &args, &[("VELME_SECRET_SHARED", "other-key")], b""));
    let trust = &baseline["results"][0]["trust"];
    let version = trust["compiler_version"].as_str().expect("manifest version");
    assert_eq!(trust["grants"], serde_json::json!(["read:data/fixture-key:live"]));
    assert_eq!(trust["effects"], serde_json::json!(["read_text:live"]));
    for (credential, fields) in [
        ("fixture-key", &["grants"][..]),
        ("read_text", &["effects"]),
        ("live", &["effects", "grants"]),
        (version, &["compiler_version"]),
    ] {
        let run = velme_env(&dir, &args, &[("VELME_SECRET_SHARED", credential)], b"");
        assert_eq!(run.code, 0);
        let mut expected = trust.clone();
        for field in fields {
            expected[*field] = Value::Null;
        }
        assert_eq!(parsed(&run)["results"][0]["trust"], expected);
        assert!(!run.stdout.contains(credential));
    }
}

/// The weak-check notice of a delegated build quotes the source, so a run's credential in it is masked before the quote is
/// cut: neither the whole of it nor its start is shown (R-CLI-17, R-CLI-41).
#[cfg(unix)]
#[test]
fn run_build_masks_a_credential_in_a_weak_check_notice() {
    let dir = copy("add", "weak_check_secret");
    let secret = "fixture-credential-value";
    // The quoted check is cut at 80 characters, inside the credential.
    let check = format!("if result == \"\" then result != \"{}{secret}\"", "a".repeat(35));
    let source = format!(
        "language: velme/0.3\n\ngoal Effects() -> Text:\n    effects fetch\n    plan: \"Return done.\"\n    check:\n        - {check}\n"
    );
    fs::write(dir.join("effects.velme"), &source).expect("credential fixture");
    write_project_config(
        &dir,
        r#"[effects]
fetch = ["rates.example"]
[effects.fetch_auth]
"rates.example" = { secret = "shared", as = "bearer" }
"#,
    );
    let ir = serde_json::json!({
        "ir_version":"0.4", "builtins_version":"0.4", "goal":"Effects", "effects":["fetch"],
        "types":{
            "HttpHeader":{"fields":[["name",{"t":"Text"}],["value",{"t":"Text"}]]},
            "HttpResponse":{"fields":[["status",{"t":"Number"}],["headers",{"t":"List","of":{"t":"Record","name":"HttpHeader"}}],["body",{"t":"Text"}]]}
        }, "domains":{}, "inputs":[], "output":{"t":"Text"},
        "body":{"kind":"literal", "type":{"t":"Text"}, "value":"done"}
    });
    install(&dir, "effects.velme", &program(&source), &ir.to_string());
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    let args = ["run", "effects.velme", "--goal", "Effects", "--build"];
    let env = [("VELME_SECRET_SHARED", secret)];
    let human = velme_env(&dir, &args, &env, b"");
    assert_eq!(human.code, 0, "{}{}", human.stdout, human.stderr);
    let json = velme_env(&dir, &[&args[..], &["--json"]].concat(), &env, b"");
    let notice = parsed(&json)["notices"][0].as_str().expect("a notice").to_owned();
    assert!(notice.contains("this check wasn't tested by any case"), "{notice}");
    assert!(
        human.stdout.contains(&format!("  note: {notice}\n")),
        "{}",
        human.stdout
    );
    for shown in [&human.stdout, &human.stderr, &json.stdout, &json.stderr] {
        assert!(!shown.contains("fixture-cred"), "{shown}");
    }
}

fn put_record(dir: &Path, record: &Value) {
    fs::write(dir.join("run.json"), serde_json::to_string(record).expect("JSON")).expect("record");
}

#[cfg(unix)]
fn record_with_injected_fetch(test: &str, capability: &str) -> (PathBuf, Value) {
    let dir = copy("add", test);
    let source = format!(
        "language: velme/0.3\n\ngoal Effects(items: List<Number>) -> Text:\n    effects {capability}\n    plan: \"Return done.\"\n"
    );
    fs::write(dir.join("effects.velme"), &source).expect("source");
    fs::write(
        dir.join("velme.toml"),
        r#"[effects]
clock = true
fetch = ["rates.example"]
[effects.fetch_auth]
"rates.example" = { secret = "rates", as = "bearer" }
[effects.record]
fetch = "none"
"#,
    )
    .expect("config");
    let types = if capability == "fetch" {
        serde_json::json!({
            "HttpHeader": {"fields": [["name", {"t":"Text"}], ["value", {"t":"Text"}]]},
            "HttpResponse": {"fields": [["status", {"t":"Number"}], ["headers", {"t":"List", "of":{"t":"Record", "name":"HttpHeader"}}], ["body", {"t":"Text"}]]}
        })
    } else {
        serde_json::json!({})
    };
    let ir = serde_json::json!({
        "ir_version":"0.4", "builtins_version":"0.4", "goal":"Effects", "effects":[capability],
        "types":types, "domains":{}, "inputs":[["items", {"t":"List", "of":{"t":"Number"}}]],
        "output":{"t":"Text"}, "body":{"kind":"literal", "type":{"t":"Text"}, "value":"done"}
    });
    install(&dir, "effects.velme", &program(&source), &ir.to_string());
    let approved = velme(&dir, &["allow", "--yes"]);
    assert_eq!(approved.code, 0, "{}", approved.stderr);
    let recorded = velme_env(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Effects",
            "--arg",
            "items=[1]",
            "--record",
            "run.json",
        ],
        &[("VELME_SECRET_RATES", "fixture")],
        b"",
    );
    assert_eq!(recorded.code, 0, "{}", recorded.stderr);
    let mut record: Value = serde_json::from_slice(&fs::read(dir.join("run.json")).expect("record")).expect("JSON");
    assert_eq!(record["format"], "velme-run/2");
    let digest = format!("b3:{}", "0".repeat(64));
    record["events"] = serde_json::json!([{
        "path":[], "ordinal":0, "op":"fetch_text", "args_digest":digest,
        "digest":{"digest":digest, "bytes":0}, "retries":0
    }]);
    (dir, record)
}

// Saved fetch_auth approvals are refused on Windows (VL0901: store can't be verified).
#[cfg(unix)]
fn p6s_gate_c1_replay_rejects_fetch_absent_from_locked_body() {
    for capability in ["fetch", "clock"] {
        let (dir, record) = record_with_injected_fetch(&format!("impossible_replay_{capability}"), capability);
        put_record(&dir, &record);
        for extra in [None, Some("--offline")] {
            let mut args = vec!["run", "effects.velme", "--replay", "run.json", "--json", "--live"];
            args.extend(extra);
            let run = velme(&dir, &args);
            replay_code(&run, "VL0904", 64);
            assert!(
                run.stdout.contains("fetch_text") && run.stdout.contains("[]"),
                "{}",
                run.stdout
            );
            assert!(!run.stdout.contains("VL0802") && !run.stdout.contains("VL0804"));
        }
    }
}

// Saved fetch_auth approvals are refused on Windows (VL0901: store can't be verified).
#[cfg(unix)]
#[test]
fn s2c_arch_2_replay_validates_nested_input_before_fetch_events() {
    let (dir, mut record) = record_with_injected_fetch("invalid_replay_input", "fetch");
    put_record(&dir, &record);
    let args = ["run", "effects.velme", "--replay", "run.json", "--json", "--live"];
    replay_code(&velme(&dir, &args), "VL0904", 64);

    record["inputs"]["items"] = serde_json::json!([1, "invalid"]);
    put_record(&dir, &record);
    for extra in [None, Some("--offline"), Some("--allow-effects")] {
        let mut args = args.to_vec();
        args.extend(extra);
        let bad_input = velme(&dir, &args);
        replay_code(&bad_input, "VL0902", 64);
        assert!(bad_input.stdout.contains("at `/1`"), "{}", bad_input.stdout);
    }
}

#[cfg(unix)]
#[test]
fn p6s_gate_c1_replay_preflights_reachable_fetches_on_both_backends() {
    use serde_json::json;

    let dir = copy("add", "replay_reachable_fetches");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
    let address = listener.local_addr().expect("address");
    fs::write(
        dir.join("velme.toml"),
        format!(
            r#"[effects]
fetch = ["{address}"]
[effects.fetch_auth]
"{address}" = {{ secret = "rates", as = "bearer" }}
[effects.record]
fetch = "none"
"#
        ),
    )
    .expect("config");
    let source = "language: velme/0.3

goal Fetch(url: Text, n: Number) -> Text?:
    effects fetch
    plan: \"Fetch only for positive n.\"

goal Skip(url: Text, n: Number) -> Text?:
    plan: \"Return nothing.\"

goal Effects(url: Text, n: Number, items: List<Number>) -> Text:
    effects fetch
    call:
        when n < 0:
            single = Skip(url, n)
        otherwise:
            single = Fetch(url, n)
        many = for item in items: Fetch(url, item)
    plan: \"Return done.\"
";
    fs::write(dir.join("effects.velme"), source).expect("source");
    let program = program(source);
    let text = json!({"t":"Text"});
    let number = json!({"t":"Number"});
    let optional = json!({"t":"Optional","of":text});
    let url_input = json!(["url", text]);
    let n_input = json!(["n", number]);
    let zero = json!({"kind":"literal","type":number,"value":0});
    let entry = json!({"kind":"literal","type":text,"value":"done"});
    let nothing = json!({"kind":"literal","type":optional,"value":null});
    let fetch = json!({
        "kind":"if",
        "cond":{"kind":"binary","op":"gt","left":{"kind":"input","name":"n"},"right":zero},
        "then":{"kind":"effect","op":"fetch_text","args":[{"kind":"input","name":"url"}]},
        "else":nothing
    });
    for (goal, inputs, output, body) in [
        ("Fetch", json!([url_input, n_input]), optional.clone(), fetch),
        ("Skip", json!([url_input, n_input]), optional, nothing),
        (
            "Effects",
            json!([url_input, n_input, ["items", {"t":"List","of":number}]]),
            text,
            entry,
        ),
    ] {
        let id = velme_test_support::goal_id(&program, goal);
        let calls = velme_check::calls(&program, id).expect("calls");
        let effects = &program.goals[id.0].effects;
        let types = if effects.is_empty() {
            json!({})
        } else {
            p6s_gate_a1_http_types()
        };
        let ir = json!({"ir_version":"0.4","builtins_version":"0.4","goal":goal,"effects":effects,
            "types":types,"domains":{},"inputs":inputs,"output":output,"calls":calls,"body":body});
        install(&dir, "effects.velme", &program, &ir.to_string());
    }
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);

    let url = format!("url=\"http://{address}/data\"");
    for (backend, n, items, path) in [
        ("interp", "n=1", "items=[0]", json!(["single"])),
        ("wasm", "n=-1", "items=[0,1]", json!(["many", 1])),
    ] {
        let server = replay_http(listener.try_clone().expect("listener"), "recorded");
        let run = velme_env(
            &dir,
            &[
                "run",
                "effects.velme",
                "--goal",
                "Effects",
                "--backend",
                backend,
                "--arg",
                &url,
                "--arg",
                n,
                "--arg",
                items,
                "--record",
                "run.json",
            ],
            &[("VELME_SECRET_RATES", "fixture")],
            b"",
        );
        assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
        server.join().expect("request");
        let original: Value = serde_json::from_slice(&fs::read(dir.join("run.json")).expect("record")).expect("JSON");
        let events = original["events"].as_array().expect("events");
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["path"], path);

        let args = [
            "run",
            "effects.velme",
            "--backend",
            backend,
            "--replay",
            "run.json",
            "--json",
            "--live",
        ];
        replay_code(&velme(&dir, &args), "VL0804", 3);
        let offline = [&args[..], &["--offline"]].concat();
        replay_code(&velme(&dir, &offline), "VL0802", 3);

        // Move the event to a valid invocation whose locked fetch arm did not run.
        let mut untaken = original.clone();
        untaken["events"][0]["path"] = json!(["many", 0]);
        put_record(&dir, &untaken);
        replay_code(&velme(&dir, &args), "VL0804", 3);
        replay_code(
            &velme_env(&dir, &args, &[("VELME_SECRET_RATES", "fixture")], b""),
            "VL0607",
            70,
        );
        let with_secret = |record: &Value| {
            put_record(&dir, record);
            velme_env(&dir, &args, &[("VELME_SECRET_RATES", "fixture")], b"")
        };
        let mut different_version = untaken.clone();
        different_version["versions"]["velme"] = json!("other-version");
        let run = with_secret(&different_version);
        replay_code(&run, "VL0904", 64);
        assert!(run.stdout.contains("other-version"), "{}", run.stdout);
        different_version["events"][0]["path"] = json!(["single", 0]);
        let run = with_secret(&different_version);
        replay_code(&run, "VL0904", 64);
        assert!(
            run.stdout.contains("operation") && !run.stdout.contains("other-version"),
            "{}",
            run.stdout
        );

        for code in ["VL0603", "VL0611"] {
            let mut stopped = untaken.clone();
            stopped["outcome"] = json!({"code":code,"failure":{"code":code,"message":"recorded stop"}});
            replay_code(&with_secret(&stopped), code, 3);
            stopped["events"][0]["path"] = json!(["single", 0]);
            replay_code(&with_secret(&stopped), "VL0904", 64);
        }
        if backend == "wasm" {
            // The other source arm uses the same binding name and calls the fetch-capable goal.
            untaken["events"][0]["path"] = json!(["single"]);
            put_record(&dir, &untaken);
            replay_code(&velme(&dir, &args), "VL0804", 3);
        }

        let mut misplaced = original.clone();
        misplaced["events"][0]["path"] = json!(["single", 0]);
        let store = user_home(&dir).join("velme/secrets.toml");
        private_secret_store(&store, "[secrets]\nrates = \"fixture\"\n", 0o644);
        put_record(&dir, &original);
        replay_code(&velme(&dir, &args), "VL0901", 64);
        put_record(&dir, &misplaced);
        for args in [&args[..], &offline] {
            let run = velme(&dir, args);
            replay_code(&run, "VL0904", 64);
            assert!(
                run.stdout.contains("single") && run.stdout.contains("fetch_text"),
                "{}",
                run.stdout
            );
            assert!(!run.stdout.contains("VL0901") && !run.stdout.contains("VL0802") && !run.stdout.contains("VL0804"));
        }
        let mut trace = offline;
        trace[0] = "trace";
        replay_code(&velme(&dir, &trace), "VL0904", 64);

        private_secret_store(&store, "malformed", 0o600);
        put_record(&dir, &original);
        replay_code(&velme(&dir, &args), "VL0902", 64);
        let mut wrong_op = original.clone();
        wrong_op["events"][0]["op"] = json!("fetch");
        put_record(&dir, &wrong_op);
        let run = velme(&dir, &args);
        replay_code(&run, "VL0904", 64);
        assert!(
            run.stdout.contains("operation") && run.stdout.contains("`fetch`"),
            "{}",
            run.stdout
        );
        for path in [
            json!(["unknown"]),
            json!(["many"]),
            json!(["many", velme_builtins::limits::MAX_LIST_SIZE]),
        ] {
            misplaced["events"][0]["path"] = path;
            put_record(&dir, &misplaced);
            let run = velme(&dir, &args);
            replay_code(&run, "VL0904", 64);
            assert!(
                run.stdout.contains("operation") && run.stdout.contains("fetch_text"),
                "{}",
                run.stdout
            );
        }
        fs::remove_file(store).expect("remove test store");
    }
}

#[test]
fn s2c_arch_4_unsupported_format_names_both_supported_versions() {
    let (dir, mut record, _) = recorded_read("unsupported_run_format", "full");
    record["format"] = serde_json::json!("velme-run/99");
    put_record(&dir, &record);
    let run = replay_json(&dir, false, "interp");
    replay_code(&run, "VL0904", 64);
    assert!(
        run.stdout.contains("velme-run/1, velme-run/2 and velme-run/3"),
        "{}",
        run.stdout
    );
}

fn replay_code(run: &Run, code: &str, exit: i32) -> Value {
    assert_eq!(run.code, exit, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains(code), "{}", run.stdout);
    let envelope = serde_json::from_str(&run.stdout).expect("envelope");
    assert_cli_envelope(&envelope);
    envelope
}

fn replay_full_contract(test: &str) {
    let (dir, record, original) = recorded_read(test, "full");
    velme_test_support::schema::assert_run_record(&record);
    for key in [
        "format",
        "goal",
        "execution_id",
        "versions",
        "inputs",
        "effect_config",
        "record_policy",
        "events",
        "outcome",
    ] {
        assert!(!record[key].is_null(), "{key}");
    }
    let bytes = fs::read(dir.join("run.json")).expect("record");
    fs::remove_dir_all(dir.join("data")).expect("remove live data");
    fs::write(dir.join("velme.toml"), "").expect("remove grants");
    for backend in ["interp", "wasm", "interp"] {
        let replay = replay_json(&dir, false, backend);
        assert_eq!(replay.code, 0, "{}{}", replay.stdout, replay.stderr);
        let output: Value = serde_json::from_str(&replay.stdout).expect("JSON");
        assert_eq!(output["results"][0]["result"], original["results"][0]["result"]);
        assert_eq!(
            untimed(&output["results"][0]["trace"]),
            untimed(&original["results"][0]["trace"])
        );
        assert!(!replay.stdout.contains("saved") && !replay.stderr.contains("Saved"));
    }
    assert_eq!(fs::read(dir.join("run.json")).expect("record unchanged"), bytes);
    assert!(!dir.join("data").exists());
}

fn replay_live_contract(test: &str) {
    let (dir, record, _) = recorded_read(test, "digest");
    replay_code(&replay_json(&dir, false, "interp"), "VL0904", 64);
    assert_eq!(replay_json(&dir, true, "interp").code, 0);
    let mut changed = record.clone();
    changed["execution_id"] = Value::String(format!("b3:{}", "0".repeat(64)));
    put_record(&dir, &changed);
    replay_code(&replay_json(&dir, true, "interp"), "VL0904", 64);
    changed = record.clone();
    changed["format"] = Value::String("velme-run/2".into());
    put_record(&dir, &changed);
    replay_code(&replay_json(&dir, true, "interp"), "VL0904", 64);
    put_record(&dir, &record);
    let mut defaults = record.clone();
    defaults["effect_config"]["limits"]
        .as_object_mut()
        .expect("limits")
        .remove("read_max_ops");
    defaults["effect_config"]["options"]
        .as_object_mut()
        .expect("options")
        .remove("fetch_proxy");
    put_record(&dir, &defaults);
    fs::write(
        dir.join("velme.toml"),
        "[effects]\nread = [\"data\"]\n[effects.record]\nread = \"full\"\n",
    )
    .expect("policy differs only");
    let live = replay_json(&dir, true, "interp");
    assert_eq!(live.code, 0, "{}", live.stdout);
    assert!(live.stdout.contains("digest"));
    put_record(&dir, &record);
    fs::write(dir.join("data/a.txt"), "changed").expect("changed data");
    let bad = replay_json(&dir, true, "interp");
    replay_code(&bad, "VL0904", 64);
    assert!(bad.stdout.contains("data/a.txt"));
    fs::write(
        dir.join("velme.toml"),
        "[effects]\nread = [\"data\"]\n[effects.limits]\nread_max_ops = 1\n",
    )
    .expect("config");
    let bad = replay_json(&dir, true, "interp");
    replay_code(&bad, "VL0904", 64);
    assert!(bad.stdout.contains("effect config") && bad.stdout.contains(env!("CARGO_PKG_VERSION")));
    // Plain replay uses its recorded limit, despite the project's stricter limit.
    let full = local_effects(&format!("{test}_limits"));
    fs::write(
        full.join("velme.toml"),
        "[effects]\nread = [\"data\"]\n[effects.record]\nread = \"full\"\n",
    )
    .expect("config");
    let original = velme(
        &full,
        &[
            "trace",
            "effects.velme",
            "--goal",
            "ReadTwice",
            "--allow-effects",
            "--record",
            "run.json",
            "--json",
        ],
    );
    assert_eq!(original.code, 0, "{}", original.stdout);
    fs::write(full.join("velme.toml"), "[effects.limits]\nread_max_ops = 1\n").expect("config");
    assert_eq!(replay_json(&full, false, "interp").code, 0);
    // Failed runs still write records, and replay answers their failures without touching data.
    let failed = local_effects(&format!("{test}_failure_record"));
    let run = velme(
        &failed,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Scan",
            "--record",
            "run.json",
            "--json",
        ],
    );
    replay_code(&run, "VL0608", 3);
    let document: Value =
        serde_json::from_str(&fs::read_to_string(failed.join("run.json")).expect("record")).expect("JSON");
    assert_eq!(document["outcome"]["code"], "VL0608");
    fs::create_dir_all(failed.join("data/missing")).expect("now exists");
    replay_code(&replay_json(&failed, false, "interp"), "VL0608", 3);
    replay_code(&replay_json(&failed, true, "interp"), "VL0608", 3);
}

#[test]
fn ac_cli_42_effect_and_replay_flags_are_never_ignored() {
    let dir = copy("add", "replay_flags");
    for command in ["check", "build", "test", "explain", "artifact", "gc", "cache"] {
        for flag in ["--seed", "--record", "--replay", "--live", "--allow-effects"] {
            let mut args = vec![command];
            if command == "cache" {
                args.push("clean");
            } else if command != "gc" {
                args.push("add.velme");
            }
            args.push(flag);
            if flag == "--seed" {
                args.push("1");
            }
            if matches!(flag, "--record" | "--replay") {
                args.push("missing.json");
            }
            args.push("--json");
            replay_code(&velme(&dir, &args), "VL0902", 64);
        }
    }
    for command in ["run", "trace"] {
        replay_code(
            &velme(&dir, &[command, "add.velme", "--goal", "Add", "--live", "--json"]),
            "VL0902",
            64,
        );
        for extra in [
            vec!["--seed", "1"],
            vec!["--record", "out.json"],
            vec!["--input", "input.json"],
            vec!["--arg", "a=1"],
            vec!["--build"],
            vec!["--allow-effects"],
        ] {
            let args = [
                &[command, "add.velme", "--replay", "missing.json", "--json"][..],
                &extra,
            ]
            .concat();
            replay_code(&velme(&dir, &args), "VL0902", 64);
        }
    }
}

#[test]
fn replay_strict_schema_versions_and_divergence() {
    let (dir, record, _) = recorded_read("replay_validation", "full");
    for mutate in [
        ("unknown", serde_json::json!(true)),
        ("run_seed", serde_json::json!(-1)),
        ("events", serde_json::json!([{"op":"read_text"}])),
    ] {
        let mut changed = record.clone();
        changed[mutate.0] = mutate.1;
        put_record(&dir, &changed);
        let envelope = replay_code(&replay_json(&dir, false, "interp"), "VL0904", 64);
        if mutate.0 == "unknown" {
            let human = velme(&dir, &["trace", "effects.velme", "--replay", "run.json"]);
            assert_eq!(human.code, 64);
            insta::assert_snapshot!("vl0904_human", human.stderr);
            insta::assert_snapshot!("vl0904_json", serde_json::to_string_pretty(&envelope).expect("JSON"));
        }
    }
    for field in ["ir_version", "builtins_version"] {
        let mut changed = record.clone();
        changed["versions"][field] = Value::String("unknown".into());
        put_record(&dir, &changed);
        replay_code(&replay_json(&dir, false, "interp"), "VL0904", 64);
    }
    for mode in ["missing", "unused", "op", "args", "result", "code"] {
        let mut changed = record.clone();
        match mode {
            "missing" => changed["events"] = serde_json::json!([]),
            "unused" => {
                let mut e = changed["events"][0].clone();
                e["ordinal"] = serde_json::json!(1);
                changed["events"].as_array_mut().unwrap().push(e);
            }
            "op" => changed["events"][0]["op"] = serde_json::json!("list_files"),
            "args" => changed["events"][0]["args"][0]["value"] = serde_json::json!("data/other"),
            "result" => changed["outcome"]["result"]["digest"] = Value::String(format!("b3:{}", "0".repeat(64))),
            "code" => {
                changed["outcome"] =
                    serde_json::json!({"code":"VL0608", "failure":{"code":"VL0608", "message":"failure"}})
            }
            _ => panic!("unexpected mutation"),
        }
        put_record(&dir, &changed);
        replay_code(&replay_json(&dir, false, "interp"), "VL0607", 70);
        changed["versions"]["velme"] = serde_json::json!("old-version");
        put_record(&dir, &changed);
        let bad = replay_json(&dir, false, "interp");
        replay_code(&bad, "VL0904", 64);
        assert!(bad.stdout.contains("old-version"));
    }
    let mut changed = record.clone();
    changed["versions"]["velme"] = serde_json::json!("old-version");
    put_record(&dir, &changed);
    assert_eq!(replay_json(&dir, false, "interp").code, 0);
    fs::write(dir.join("run.json"), [0xff]).expect("invalid UTF-8");
    replay_code(&replay_json(&dir, false, "interp"), "VL0904", 64);
    fs::write(
        dir.join("run.json"),
        "{\"format\":\"velme-run/1\",\"format\":\"velme-run/1\"}",
    )
    .expect("duplicate JSON key");
    replay_code(&replay_json(&dir, false, "interp"), "VL0904", 64);
    fs::remove_file(dir.join("run.json")).expect("remove record");
    replay_code(&replay_json(&dir, false, "interp"), "VL0901", 64);
}

#[cfg(unix)]
#[test]
fn ac_cli_38_record_replay_contract() {
    replay_full_contract("replay_cli38");
}

#[test]
fn ac_cli_39_replay_validation_live_limits_and_failed_records() {
    // Finding 9: the tagged test covers both legacy and /3 replay.
    replay_live_contract("replay_cli39");
    #[cfg(unix)]
    p6s_gate_c1_replay_rejects_fetch_absent_from_locked_body();
    #[cfg(unix)]
    p6s_gate_c4_record_suppression_keeps_existing_record_and_committed_output();
    unused_send_grant_allows_live_digest_read_replay();
    replay_fetch_full_digest_failures_and_offline_order();
    #[cfg(unix)]
    replay_fetch_snapshot_excludes_send_bindings();
    replay_send_acceptance("replay_cli39_send");
}

#[cfg(unix)]
#[test]
fn ac_run_42_replay_contract() {
    // Finding 9: exercise /3 in the tagged acceptance test alongside the legacy contract.
    replay_full_contract("replay_run42");
    replay_live_contract("replay_run42_live");
    replay_send_acceptance("replay_run42_send");
    let (dir, original, _) = recorded_read("replay_stopped_cli", "full");
    for code in ["VL0611", "VL0603"] {
        let mut record = original.clone();
        record["events"] = serde_json::json!([]);
        record["outcome"] = serde_json::json!({"code":code,"failure":{"code":code,"message":"recorded stop"}});
        put_record(&dir, &record);
        let run = replay_json(&dir, false, "interp");
        replay_code(&run, code, 3);
        if code == "VL0603" {
            assert_eq!(parsed(&run)["results"][0]["trace"]["reproducible"], false);
        }
    }
    let save = local_effects("replay_writes");
    fs::create_dir_all(save.join("out/sub")).expect("output directory");
    fs::create_dir_all(save.join("data")).expect("data directory");
    fs::write(save.join("data/target.txt"), "keep").expect("target");
    std::os::unix::fs::symlink("../../data/target.txt", save.join("out/sub/a.txt")).expect("link outside write grant");
    let args = [
        "run",
        "effects.velme",
        "--goal",
        "Save",
        "--arg",
        "t=\"kept\"",
        "--allow-effects",
        "--record",
        "run.json",
        "--json",
    ];
    let original = velme(&save, &args);
    assert_eq!(original.code, 3, "{}", original.stdout);
    let record: Value =
        serde_json::from_str(&fs::read_to_string(save.join("run.json")).expect("record")).expect("JSON");
    assert_eq!(record["outcome"]["commit"], true);
    let failure = record["outcome"]["code"].as_str().expect("code");
    assert_eq!(failure, "VL0803");
    // Finding 8: the precommit-success exception applies only to legacy records.
    let config = read(&save.join("velme.toml"));
    fs::write(save.join("velme.toml"), format!("{config}\n{UNUSED_SEND_GRANT}")).expect("unused send grant");
    replay_code(&velme(&save, &args), "VL0803", 3);
    let send_record: Value = serde_json::from_str(&read(&save.join("run.json"))).expect("JSON");
    assert_eq!(send_record["format"], "velme-run/3");
    assert_eq!(send_record["outcome"]["failure_phase"], "local_commit");
    fs::remove_dir_all(save.join("out")).expect("remove out");
    fs::write(save.join("velme.toml"), "").expect("no grants");
    replay_code(&replay_json(&save, false, "interp"), "VL0803", 3);
    put_record(&save, &record);
    let replay = replay_json(&save, false, "interp");
    assert_eq!(replay.code, 0, "{}", replay.stdout);
    assert!(replay.stdout.contains(failure) || replay.stderr.contains(failure));
    assert!(!save.join("out").exists());
    assert!(
        parsed(&replay)["results"][0]["saved"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
}

fn replay_send_fixture(
    test: &str,
    record_reads_in_full: bool,
) -> (
    PathBuf,
    impl Fn(&str, Option<velme_builtins::execution::Error>, Option<usize>) -> Value,
) {
    use send_fixture::{FILE, install_batch};
    use std::sync::Arc;
    use velme_builtins::execution::Error;
    use velme_runtime::{Grants, Options, ProjectConfig, RecordMeta, Registry, execution_id_of, record_text, run_goal};

    let dir = copy("add", test);
    let (source, program) = install_batch(&dir, true);
    fs::write(dir.join("out/data"), "private file contents").expect("read input");
    let mut config_text = String::from(
        r#"[effects]
read = ["out"]
write = ["out"]
[effects.send]
events = { origin = "https://api.example.net", path = "/events/{id}", params = { id = "uint" }, methods = ["POST", "DELETE"] }
"#,
    );
    if record_reads_in_full {
        config_text.push_str("[effects.record]\nread = \"full\"\n");
    }
    fs::write(dir.join("velme.toml"), &config_text).expect("config");
    let config = ProjectConfig::parse(&config_text, "velme.toml").expect("config");
    let lock = Lock::read(&dir).expect("lock").expect("installed");
    let project = dir.clone();
    let record = move |name: &str, error: Option<Error>, refuse_at: Option<usize>| -> Value {
        let goal = velme_test_support::goal_id(&program, name);
        let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(&project)).expect("registry");
        let mut options =
            Options::default().with_effects(Arc::new(Grants::new(config.effects.clone(), project.clone())), 0, 0);
        options.record_events = true;
        options.live_send = Some(Arc::new(record_host::RecordHost::new(
            config.send.clone(),
            error,
            refuse_at,
        )));
        let policy = options.record_policy;
        let run = run_goal(&program, goal, source, &registry, vec![], options);
        let bytes = record_text(
            &run,
            &RecordMeta {
                goal: name,
                execution_id: execution_id_of(&program, &registry, goal).expect("execution ID"),
                config: &config.effects,
                fetch_auth: &config.fetch_auth,
                send: &config.send,
                policy,
            },
        )
        .expect("record");
        let record: Value = serde_json::from_str(&bytes).expect("JSON");
        assert_eq!(record["format"], "velme-run/3");
        record
    };
    (dir, record)
}

fn replay_send_record(dir: &Path, record: &Value, live: bool) -> Run {
    put_record(dir, record);
    let mut args = vec!["trace", send_fixture::FILE, "--replay", "run.json", "--json"];
    if live {
        args.extend(["--live", "--offline"]);
    }
    velme(dir, &args)
}

#[test]
fn ac_run_42_replay_rejects_committed_cleanup_failure_without_staged_files() {
    use serde_json::json;
    use velme_diagnostics::Code;

    let (dir, record) = replay_send_fixture("replay_cleanup_without_files", true);
    let mut mixed = record("Mixed", None, None);
    assert_eq!(mixed["historical_send"]["approval"]["state"], "confirmed");
    assert_eq!(mixed["historical_send"]["local_publication"], "committed");
    assert_eq!(mixed["events"].as_array().expect("events").len(), 2);
    assert_eq!(mixed["events"][0]["op"], "read_text");
    assert_eq!(mixed["events"][1]["op"], velme_builtins::send::NOTIFY);
    let original = replay_send_record(&dir, &mixed, false);
    assert_eq!(original.code, 0, "{}{}", original.stdout, original.stderr);

    let code = Code::EffectFailed.as_str();
    mixed["outcome"] = json!({
        "code": code, "failure_phase": "local_commit", "failure": {"code": code, "message": "backup cleanup failed"}
    });
    let delivery = mixed["send_outcomes"][0]["historical_delivery"]
        .as_object_mut()
        .expect("delivery");
    delivery.insert("state".into(), json!("not_sent"));
    delivery.remove("status");
    delivery.remove("attempt_index");

    let rejected = replay_send_record(&dir, &mixed, false);
    replay_code(&rejected, Code::ReplayUnavailable.as_str(), 64);
    assert!(rejected.stdout.contains("no staged files"), "{}", rejected.stdout);
}

#[test]
fn ac_run_64_replay_rejects_padded_normalized_response_header_values() {
    use serde_json::json;
    use velme_diagnostics::Code;

    let (dir, record) = replay_send_fixture("replay_padded_response_header", false);
    let immediate = record("Erase", None, None);
    for value in ["60", " 60", "60 ", " 60 ", "\t60", "60\t"] {
        let mut changed = immediate.clone();
        let event = &mut changed["events"][0];
        event["result"]["headers"] = json!([{"name": "retry-after", "value": value}]);
        let text = velme_ir::to_canonical_string(&event["result"]).expect("response");
        let digest = json!({
            "digest": velme_ir::Fingerprint::of_bytes(text.as_bytes()), "bytes": text.len()
        });
        event["result_digest"] = digest.clone();
        changed["precommit_result"] = digest.clone();
        changed["outcome"]["result"] = digest;
        let result = replay_send_record(&dir, &changed, false);
        if value == "60" {
            assert_eq!(result.code, 0, "{}", result.stdout);
        } else {
            replay_code(&result, Code::ReplayUnavailable.as_str(), 64);
            assert!(result.stdout.contains("response bounds"), "{}", result.stdout);
        }
    }
}

fn replay_send_acceptance(test: &str) {
    use serde_json::json;
    use velme_builtins::execution::Error;

    let (dir, record) = replay_send_fixture(test, false);
    let replay = |record: &Value, live| replay_send_record(&dir, record, live);

    let immediate = record("Erase", None, None);
    assert_eq!(immediate["outcome"]["code"], "ok", "{immediate}");
    let result = replay(&immediate, false);
    assert_eq!(result.code, 0, "{}", result.stdout);
    assert_eq!(parsed(&result)["results"][0]["result"]["body"], "screened response");
    let live = replay(&immediate, true);
    replay_code(&live, "VL0904", 64);
    assert!(live.stdout.contains("live replay cannot"), "{}", live.stdout);

    let refused = record("ReplayTimeout", None, Some(0));
    let result = replay(&refused, false);
    replay_code(&result, "VL0805", 3);
    let shown = parsed(&result);
    assert_eq!(
        shown["results"][0]["historical_send"],
        json!({
            "approval": {"state": "not_reached"}, "local_publication": "not_started",
            "gate_closure": refused["historical_send"]["gate_closure"],
            "requests": [
                {"encounter_index": 0, "state": "not_sent", "authority": null},
                {"encounter_index": 1, "state": "not_sent", "authority": null}
            ]
        })
    );
    assert_eq!(refused["send_outcomes"][0]["historical_delivery"]["reason"], "declined");
    assert_eq!(
        refused["send_outcomes"][1]["historical_delivery"]["reason"],
        "gate_closed"
    );
    let mut wrong_gate = refused;
    wrong_gate["historical_send"]["gate_closure"]["invocation"] = json!(["required"]);
    let divergence = replay(&wrong_gate, false);
    replay_code(&divergence, "VL0607", 70);
    assert!(
        divergence.stdout.contains("send gate closure changed"),
        "{}",
        divergence.stdout
    );

    // Finding 1: replay reaches the second send after the first response returns ahead of the watchdog.
    let mut stopped = record("ReplayTimeout", None, None);
    stopped["events"].as_array_mut().expect("events").truncate(1);
    stopped["send_outcomes"].as_array_mut().expect("receipts").truncate(1);
    stopped["historical_send"] = json!({
        "approval": {"state": "not_reached"}, "local_publication": "not_started",
        "gate_closure": {"invocation": ["required"], "next_encounter_index": 1}
    });
    stopped.as_object_mut().expect("record").remove("precommit_result");
    stopped["outcome"] = json!({
        "code":"VL0603", "failure_phase":"evaluation", "failure":{"code":"VL0603","message":"recorded watchdog stop"}
    });
    let stopped = replay(&stopped, false);
    replay_code(&stopped, "VL0603", 3);
    assert!(stopped.stdout.contains("recorded watchdog stop"), "{}", stopped.stdout);

    for (error, code) in [
        (
            Error::effect_failed("send", "events", "transport failed", None),
            "VL0608",
        ),
        (Error::Interrupted, "VL0603"),
    ] {
        let mut staged = record("Main", Some(error), None);
        assert_eq!(staged["outcome"]["failure_phase"], "dispatch");
        fs::write(dir.join("out/report"), "after the original run").expect("sentinel");
        let result = replay(&staged, false);
        replay_code(&result, code, 3);
        let result = parsed(&result);
        assert_eq!(
            result["results"][0]["historical_send"]["local_publication"],
            "committed"
        );
        assert!(result["results"][0].get("outbound").is_none());
        assert_eq!(read(&dir.join("out/report")), "after the original run");
        staged["precommit_result"]["bytes"] = json!(18);
        let divergence = replay(&staged, false);
        replay_code(&divergence, "VL0607", 70);
        assert!(
            divergence.stdout.contains("precommit result changed"),
            "{}",
            divergence.stdout
        );
    }
    let mixed = record("Mixed", None, None);
    let result = replay(&mixed, false);
    replay_code(&result, "VL0904", 64);
    assert!(result.stdout.contains("audit-only"), "{}", result.stdout);
}

#[test]
fn s4b_finding_2_unused_send_grant_preserves_a_staging_conflict() {
    let dir = local_effects("record_staging_conflict");
    let config = fs::read_to_string(dir.join("velme.toml")).expect("original grants");
    let args = [
        "run",
        "effects.velme",
        "--goal",
        "Clash",
        "--allow-effects",
        "--record",
        "run.json",
        "--json",
    ];
    for (grant, format) in [("", "velme-run/1"), (UNUSED_SEND_GRANT, "velme-run/3")] {
        fs::write(dir.join("velme.toml"), format!("{config}{grant}")).expect("grant");
        replay_code(&velme(&dir, &args), "VL0612", 3);
        let record: Value = serde_json::from_slice(&fs::read(dir.join("run.json")).expect("record")).expect("JSON");
        assert_eq!(record["format"], format);
        assert!(record["outcome"].get("commit").is_none());
        if grant.is_empty() {
            assert!(record["outcome"].get("failure_phase").is_none());
            assert!(record.get("precommit_result").is_none());
        } else {
            assert_eq!(record["outcome"]["failure_phase"], "local_commit");
            assert!(record["precommit_result"]["digest"].is_string());
            let mut forged = record.clone();
            forged["outcome"]["code"] = serde_json::json!("VL0805");
            forged["outcome"]["failure"]["code"] = serde_json::json!("VL0805");
            assert_eq!(
                velme_runtime::RunRecord::parse(&forged.to_string())
                    .expect_err("impossible local commit code")
                    .code
                    .as_str(),
                "VL0904"
            );
        }
        replay_code(
            &velme(&dir, &["run", "effects.velme", "--replay", "run.json", "--json"]),
            "VL0612",
            3,
        );
        assert!(!dir.join("out/c.txt").exists());
    }
}

/// One loopback response, with a watchdog and bounded accept/read waits; no request can escape this test's port.
fn replay_http(listener: std::net::TcpListener, body: &'static str) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        use std::io::Read as _;
        use std::time::{Duration, Instant};
        listener.set_nonblocking(true).expect("nonblocking");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "HTTP request timed out");
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).expect("blocking connection");
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .expect("read timeout");
                    stream
                        .set_write_timeout(Some(Duration::from_secs(2)))
                        .expect("write timeout");
                    let mut request = Vec::new();
                    for _ in 0..4096 {
                        let mut byte = [0];
                        stream.read_exact(&mut byte).expect("request");
                        request.push(byte[0]);
                        if request.ends_with(b"\r\n\r\n") {
                            break;
                        }
                    }
                    assert!(request.ends_with(b"\r\n\r\n"), "incomplete HTTP headers");
                    let headers = std::str::from_utf8(&request).expect("HTTP headers");
                    let length = headers
                        .lines()
                        .filter_map(|line| line.split_once(':'))
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .map_or(0, |(_, value)| value.trim().parse::<usize>().expect("body length"));
                    assert!(length <= 4096, "unexpected HTTP body length");
                    let header_end = request.len();
                    request.resize(header_end + length, 0);
                    stream.read_exact(&mut request[header_end..]).expect("HTTP body");
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .expect("response");
                    return String::from_utf8(request).expect("HTTP request");
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => panic!("accept: {e}"),
            }
        }
    })
}

const UNUSED_SEND_GRANT: &str = r#"[effects.send]
unused = { origin = "https://unused.example", path = "/outbox", methods = ["POST"], secret = "unavailable", as = "bearer" }
"#;

// Uses the unix-only saved fetch_auth project (Windows refuses saved approvals, VL0901).
#[cfg(unix)]
fn replay_fetch_snapshot_excludes_send_bindings() {
    // Finding 6: a repeated GET snapshots the whole approved fetch map, including unused entries.
    let (dir, listener) = s2c_review_fetch_project("replay_fetch_snapshot", false);
    let address = listener.local_addr().expect("address");
    let config = fs::read_to_string(dir.join("velme.toml")).expect("config");
    let config = config.replace(
        &format!("fetch = [\"{address}\"]"),
        &format!("fetch = [\"{address}\", \"rates.example\"]"),
    );
    fs::write(
        dir.join("velme.toml"),
        format!(
            "{config}\"rates.example\" = {{ secret = \"missing_replay_fetch\", as = \"bearer\" }}\n\
             {UNUSED_SEND_GRANT}[effects.record]\nfetch = \"digest\"\n"
        ),
    )
    .expect("config");
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    let credentials = [
        ("VELME_SECRET_WIRE", "wire-replay-token"),
        ("VELME_SECRET_MISSING_REPLAY_FETCH", "rates-replay-token"),
        ("VELME_SECRET_UNAVAILABLE", ""),
    ];
    let server = replay_http(listener.try_clone().expect("listener"), "fetch response");
    let url = format!("url=\"http://{address}/data\"");
    let original = velme_env(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Effects",
            "--arg",
            &url,
            "--record",
            "run.json",
            "--json",
        ],
        &credentials,
        b"",
    );
    assert_eq!(original.code, 0, "{}", original.stdout);
    server.join().expect("server");
    let record: Value = serde_json::from_str(&fs::read_to_string(dir.join("run.json")).expect("record")).expect("JSON");
    assert_eq!(record["format"], "velme-run/3");
    let args = ["run", "effects.velme", "--replay", "run.json", "--live", "--json"];
    let mut missing = credentials;
    missing[1].1 = "";
    let failed = velme_env(&dir, &args, &missing, b"");
    replay_code(&failed, "VL0804", 3);
    assert!(failed.stdout.contains("missing_replay_fetch"), "{}", failed.stdout);
    let server = replay_http(listener, "fetch response");
    let replay = velme_env(&dir, &args, &credentials, b"");
    assert_eq!(replay.code, 0, "{}", replay.stdout);
    let request = server.join().expect("server").to_ascii_lowercase();
    assert!(request.contains("authorization: bearer wire-replay-token"));
}

fn unused_send_grant_allows_live_digest_read_replay() {
    let dir = read_project(
        "replay_unused_send",
        &format!("[effects.record]\nread = \"digest\"\n{UNUSED_SEND_GRANT}"),
    );
    let original = velme(
        &dir,
        &[
            "trace",
            "effects.velme",
            "--goal",
            "Effects",
            "--record",
            "run.json",
            "--json",
        ],
    );
    assert_eq!(original.code, 0, "{}{}", original.stdout, original.stderr);
    let record: Value =
        serde_json::from_slice(&fs::read(dir.join("run.json")).expect("run record")).expect("record JSON");
    assert_eq!(record["format"], "velme-run/3");
    // Round 2: an unused send grant does not select the send catalog.
    assert_eq!(record["versions"]["builtins_version"], "0.4");
    assert_eq!(record["send_outcomes"], serde_json::json!([]));
    assert!(record.get("historical_send").is_none());
    velme_test_support::schema::assert_run_record(&record);
    replay_code(&replay_json(&dir, false, "interp"), "VL0904", 64);
    let live = replay_json(&dir, true, "interp");
    assert_eq!(live.code, 0, "{}{}", live.stdout, live.stderr);
    fs::write(dir.join("data/a.txt"), "changed").expect("change read payload");
    let changed = replay_json(&dir, true, "interp");
    replay_code(&changed, "VL0904", 64);
    assert!(changed.stdout.contains("data/a.txt"));
}

#[test]
fn p9d3_r2_f6_failed_fetch_reports_wait_ceiling() {
    // Keep the socket open without replying until the run exhausts its wait budget.
    let (dir, _listener, _) = fetch_record_project("fetch_text", "fetch_max_wait = \"30ms\"\n", "wait_cap");
    let run = velme(
        &dir,
        &["run", "effects.velme", "--goal", "Effects", "--allow-effects", "--json"],
    );
    let doc = parsed(&run);
    let result = &doc["results"][0];
    assert_eq!(result["diagnostics"][0]["code"], "VL0609", "{doc}");
    assert_eq!(result["trust"]["effective_limits"]["fetch_max_wait"], 30);
}

fn fetch_record_project(op: &str, extra_config: &str, name: &str) -> (PathBuf, std::net::TcpListener, String) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
    let address = listener.local_addr().expect("address");
    let url = format!("http://{address}/data");
    let dir = copy("add", name);
    let output = if op == "fetch" { "HttpResponse" } else { "Text?" };
    let source = format!(
        "language: velme/0.3\n\ngoal Effects() -> {output}:\n    effects fetch\n    plan: \"Fetch local text.\"\n"
    );
    fs::write(dir.join("effects.velme"), &source).expect("source");
    let config = format!(
        "[effects]\nfetch = [\"{address}\"]\n[effects.limits]\nfetch_retries = 0\nfetch_timeout = \"1s\"\n{extra_config}"
    );
    fs::write(
        dir.join("velme.toml"),
        format!("{config}[effects.record]\nfetch = \"full\"\n"),
    )
    .expect("config");
    let ir = serde_json::json!({"ir_version":"0.4","builtins_version":"0.4","goal":"Effects","effects":["fetch"],"types":{"HttpHeader":{"fields":[["name",{"t":"Text"}],["value",{"t":"Text"}]]},"HttpResponse":{"fields":[["status",{"t":"Number"}],["headers",{"t":"List","of":{"t":"Record","name":"HttpHeader"}}],["body",{"t":"Text"}]]}},"domains":{},"inputs":[],"output":if op == "fetch" { serde_json::json!({"t":"Record","name":"HttpResponse"}) } else { serde_json::json!({"t":"Optional","of":{"t":"Text"}}) },"body":{"kind":"effect","op":op,"args":[{"kind":"literal","type":{"t":"Text"},"value":url}]}});
    install(&dir, "effects.velme", &program(&source), &ir.to_string());
    (dir, listener, url)
}

#[test]
fn p9d3_r3_redirect_evidence_uses_recorded_policy_for_both_payloads() {
    use serde_json::json;
    for policy in ["digest", "full"] {
        for redirects in ["same-host", "none"] {
            let (dir, listener, _) = fetch_record_project("fetch_text", "", &format!("redirect_{policy}_{redirects}"));
            let address = listener.local_addr().unwrap();
            let config = format!(
                "[effects]\nfetch = [\"{address}\"]\n[effects.options]\nfetch_redirects = \"{redirects}\"\n[effects.record]\nfetch = \"{policy}\"\n"
            );
            fs::write(dir.join("velme.toml"), config).unwrap();
            let server = replay_http(listener.try_clone().unwrap(), "hello");
            let recorded = velme(
                &dir,
                &[
                    "run",
                    "effects.velme",
                    "--goal",
                    "Effects",
                    "--allow-effects",
                    "--record",
                    "run.json",
                ],
            );
            assert_eq!(recorded.code, 0, "{}", recorded.stderr);
            server.join().unwrap();
            let server = (policy == "digest").then(|| replay_http(listener, "hello"));
            let replay = replay_json(&dir, true, "interp");
            assert_eq!(replay.code, 0, "{}{}", replay.stdout, replay.stderr);
            if let Some(server) = server {
                server.join().unwrap();
            }
            let mode = if policy == "digest" { "live" } else { "replayed" };
            let trust = &parsed(&replay)["results"][0]["trust"];
            assert_eq!(trust["effects"], json!([format!("fetch_text:{mode}")]));
            let expected = if redirects == "none" {
                json!([format!("fetch:{address}:{mode}")])
            } else {
                Value::Null
            };
            assert_eq!(trust.get("grants"), Some(&expected));
        }
    }
}

fn replay_fetch_full_digest_failures_and_offline_order() {
    for (op, unused_grant) in [("fetch", ""), ("fetch_text", ""), ("fetch_text", UNUSED_SEND_GRANT)] {
        let (dir, listener, url) = fetch_record_project(
            op,
            unused_grant,
            &format!("replay_http_{op}_{}", !unused_grant.is_empty()),
        );
        let address = listener.local_addr().expect("address");
        let server = replay_http(listener.try_clone().expect("listener"), "hello");
        let original = velme(
            &dir,
            &[
                "trace",
                "effects.velme",
                "--goal",
                "Effects",
                "--allow-effects",
                "--record",
                "run.json",
                "--json",
            ],
        );
        assert_eq!(original.code, 0, "{}{}", original.stdout, original.stderr);
        server.join().expect("server");
        assert_eq!(original.code, 0, "{}{}", original.stdout, original.stderr);
        let full: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("run.json")).expect("record")).expect("JSON");
        assert_eq!(
            full["format"],
            if unused_grant.is_empty() {
                "velme-run/1"
            } else {
                "velme-run/3"
            }
        );
        // A dead port and --offline cannot affect a full event, even in live mode.
        let replay = velme(
            &dir,
            &[
                "trace",
                "effects.velme",
                "--replay",
                "run.json",
                "--live",
                "--allow-effects",
                "--offline",
                "--json",
            ],
        );
        assert_eq!(replay.code, 0, "{}", replay.stdout);
        let mut live = untimed(&parsed(&original)["results"]);
        let recorded = untimed(&parsed(&replay)["results"]);
        assert_eq!(
            live[0]["trust"]["grants"],
            serde_json::json!([format!("fetch:{address}:live")])
        );
        assert_eq!(
            recorded[0]["trust"]["effects"],
            serde_json::json!([format!("{op}:replayed")])
        );
        assert!(recorded[0]["trust"]["grants"].is_null());
        for key in ["effects", "grants"] {
            live[0]["trust"][key] = recorded[0]["trust"][key].clone();
        }
        assert_eq!(live, recorded);
        // p6s_gate_c1: a full result or recorded failure is still checked, even though it would not be repeated.
        let mut impossible = full.clone();
        impossible["events"][0]["path"] = serde_json::json!(["missing"]);
        for recorded_failure in [false, true] {
            if recorded_failure {
                let event = impossible["events"][0].as_object_mut().expect("event");
                event.remove("result").expect("full result");
                event.insert(
                    "failure".to_owned(),
                    serde_json::json!({"code":"VL0608","action":"fetch","target":"fixture","reason":"fixture"}),
                );
            }
            put_record(&dir, &impossible);
            let run = replay_json(&dir, true, "interp");
            replay_code(&run, "VL0904", 64);
            assert!(
                run.stdout.contains("missing") && run.stdout.contains("operation"),
                "{}",
                run.stdout
            );
        }
        let mut digest = full.clone();
        digest["record_policy"]["fetch"] = serde_json::json!("digest");
        let value = digest["events"][0]
            .as_object_mut()
            .expect("event")
            .remove("result")
            .expect("result");
        if op == "fetch" {
            digest["events"][0]["status"] = value["status"].clone();
        }
        let bytes = value.to_string();
        digest["events"][0]["digest"] = serde_json::json!({"digest":velme_ir::Fingerprint::of_bytes(bytes.as_bytes()).to_string(),"bytes":bytes.len()});
        put_record(&dir, &digest);
        replay_code(&replay_json(&dir, false, "interp"), "VL0904", 64);
        // Keep the first listener open so no other test can take the port between servers.
        let server = replay_http(listener.try_clone().expect("listener"), "hello");
        assert_eq!(replay_json(&dir, true, "interp").code, 0);
        server.join().expect("live server");
        let server = replay_http(listener.try_clone().expect("listener"), "changed");
        let mismatch = replay_json(&dir, true, "interp");
        server.join().expect("changed server");
        replay_code(&mismatch, "VL0904", 64);
        assert!(mismatch.stdout.contains(&url));
        let failed = replay_json(&dir, true, "interp");
        replay_code(&failed, "VL0904", 64);
        assert!(failed.stdout.contains("live operation failed"));
        let offline = velme(
            &dir,
            &[
                "run",
                "effects.velme",
                "--replay",
                "run.json",
                "--live",
                "--allow-effects",
                "--offline",
                "--json",
            ],
        );
        replay_code(&offline, "VL0802", 3);
    }
}

#[test]
fn ac_cli_39_replay_rejects_an_oversized_file_before_decoding() {
    let dir = read_project("oversized-replay", "");
    let record = std::fs::File::create(dir.join("run.json")).expect("record");
    // A sparse length changes the opened handle's metadata without writing a 512 MiB payload.
    record
        .set_len(velme_runtime::MAX_RECORD_BYTES as u64 + 1)
        .expect("oversized sparse record");
    let result = replay_json(&dir, false, "interp");
    replay_code(&result, "VL0904", 64);
    assert!(
        result.stdout.contains("This record exceeds the 512 MiB replay limit."),
        "{}",
        result.stdout
    );
}

#[test]
fn replay_reader_rejects_policy_shapes_before_artifacts_and_payloads_before_config() {
    let (dir, original, _) = recorded_read("replay_shapes", "full");
    for mode in [
        "args_digest",
        "digest",
        "status",
        "retries",
        "proxy",
        "failure",
        "fetch_retries",
        "duplicate",
    ] {
        let mut document = original.clone();
        match mode {
            "args_digest" => {
                document["events"][0].as_object_mut().expect("event").remove("args");
                document["events"][0]["args_digest"] = serde_json::json!(format!("b3:{}", "0".repeat(64)));
            }
            "digest" => {
                document["events"][0].as_object_mut().expect("event").remove("result");
                document["events"][0]["digest"] = document["outcome"]["result"].clone();
            }
            "status" => document["events"][0]["status"] = serde_json::json!(200),
            "retries" => document["events"][0]["retries"] = serde_json::json!(0),
            "proxy" => document["events"][0]["proxy"] = serde_json::json!(true),
            "failure" => {
                document["events"][0].as_object_mut().expect("event").remove("result");
                document["events"][0]["failure"] = serde_json::json!({"code":"VL0608"});
            }
            "fetch_retries" => document["events"][0]["op"] = serde_json::json!("fetch_text"),
            "duplicate" => {
                let event = document["events"][0].clone();
                document["events"].as_array_mut().expect("events").push(event);
            }
            _ => panic!("unexpected mutation"),
        }
        put_record(&dir, &document);
        replay_code(&replay_json(&dir, false, "interp"), "VL0904", 64);
    }
    let lock = fs::read(dir.join("velme.lock")).expect("lock");
    fs::remove_file(dir.join("velme.lock")).expect("remove lock");
    // Schema refusal still wins when the artifact set is unavailable.
    replay_code(&replay_json(&dir, false, "interp"), "VL0904", 64);
    put_record(&dir, &original);
    let missing = replay_json(&dir, false, "interp");
    assert!(codes(&parsed(&missing)).iter().any(|c| c.starts_with("VL07")));
    fs::write(dir.join("velme.lock"), lock).expect("restore test lock");
    let mut document = original.clone();
    let event = document["events"][0].as_object_mut().expect("event");
    event.remove("result");
    event.insert("digest".into(), original["outcome"]["result"].clone());
    document["record_policy"]["read"] = serde_json::json!("digest");
    put_record(&dir, &document);
    fs::write(dir.join("velme.toml"), "[effects.limits]\nread_max_ops = 1\n").expect("different live config");
    replay_code(&replay_json(&dir, false, "interp"), "VL0904", 64);
    document["execution_id"] = serde_json::json!(format!("b3:{}", "0".repeat(64)));
    put_record(&dir, &document);
    let identity = replay_json(&dir, true, "interp");
    replay_code(&identity, "VL0904", 64);
    assert!(identity.stdout.contains("execution_id"));
}

#[test]
fn replay_finding_4_explicit_goal_must_match_recorded_goal() {
    let (dir, mut record, _) = recorded_read("replay_explicit_goal", "full");
    let mismatch = velme(
        &dir,
        &[
            "run",
            "effects.velme",
            "--replay",
            "run.json",
            "--goal",
            "Other",
            "--json",
        ],
    );
    replay_code(&mismatch, "VL0904", 64);
    assert!(mismatch.stdout.contains("the record is for goal Effects"));
    record["goal"] = serde_json::json!("Missing");
    put_record(&dir, &record);
    let absent = replay_json(&dir, false, "interp");
    replay_code(&absent, "VL0904", 64);
    assert!(absent.stdout.contains("the recorded goal is absent"));
}

#[test]
fn replay_finding_5_failed_random_goal_has_no_unusable_seed_hint() {
    let dir = local_effects("replay_failed_random_hint");
    let original = velme(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Unlucky",
            "--seed",
            "42",
            "--record",
            "run.json",
            "--allow-effects",
        ],
    );
    assert_eq!(original.code, 3, "{}", original.stderr);
    assert!(original.stderr.contains("rerun with `--seed 42`"));
    for command in ["run", "trace"] {
        for quiet in [&[][..], &["-q"]] {
            let args = [&[command, "effects.velme", "--replay", "run.json"][..], quiet].concat();
            let replay = velme(&dir, &args);
            assert_eq!(replay.code, 3, "{}{}", replay.stdout, replay.stderr);
            assert!(!replay.stderr.contains("--seed") && !replay.stdout.contains("--seed"));
        }
    }
}

#[test]
fn replay_finding_6_limit_bounds_precede_artifacts_and_payloads() {
    let (dir, mut record, _) = recorded_read("replay_limit_bounds_order", "digest");
    record["effect_config"]["limits"]["read_max_ops"] = serde_json::json!(u64::MAX);
    put_record(&dir, &record);
    for missing_lock in [false, true] {
        if missing_lock {
            fs::remove_file(dir.join("velme.lock")).expect("remove lock");
        }
        let refusal = replay_json(&dir, false, "interp");
        replay_code(&refusal, "VL0904", 64);
        assert!(
            refusal
                .stdout
                .contains("recorded limit read_max_ops is outside its bounds")
        );
    }
}

#[test]
fn replay_finding_7_reports_broken_project_config() {
    let (dir, _, _) = recorded_read("replay_broken_config", "full");
    for config in ["[effects", "[effects]\nread = 3\n"] {
        fs::write(dir.join("velme.toml"), config).expect("broken project config");
        for live in [false, true] {
            replay_code(&replay_json(&dir, live, "interp"), "VL0902", 64);
        }
    }
}

#[cfg(unix)]
const SECRET_BINDINGS: &str = r#"[effects]
fetch = ["a.example", "z.example"]
[effects.fetch_auth]
"a.example" = { secret = "shared", as = "header:X-Key" }
"z.example" = { secret = "shared", as = "bearer" }
"#;

#[cfg(unix)]
fn private_secret_store(path: &Path, contents: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::create_dir_all(path.parent().expect("store directory")).expect("store directory");
    fs::write(path, contents).expect("write secret fixture");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("store permissions");
}

#[cfg(target_os = "macos")]
#[test]
fn finding_1_macos_acl_store_and_parent_are_refused() {
    let dir = effect_project("store_acl", "fetch", SECRET_BINDINGS);
    let config = user_home(&dir).join("velme");
    let secrets = config.join("secrets.toml");
    let approvals = config.join("approvals.toml");
    private_secret_store(&secrets, "[secrets]\nshared = \"private-acl-fixture\"\n", 0o600);
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    let args = ["run", "effects.velme", "--goal", "Effects"];
    let check = |file: &str| {
        let run = velme(&dir, &args);
        assert_eq!(run.code, 64, "{}", run.stderr);
        assert!(
            run.stderr.contains("VL0901") && run.stderr.contains(file),
            "{}",
            run.stderr
        );
        assert!(!run.stderr.contains("private-acl-fixture"), "{}", run.stderr);
    };
    for (path, entry, file) in [
        (&secrets, "everyone allow read", "secrets.toml"),
        (&approvals, "everyone allow read", "approvals.toml"),
        (&config, "everyone allow list", "approvals.toml"),
    ] {
        let chmod = |args: &[&str]| test_command("chmod").args(args).arg(path).output().expect("chmod");
        let set = chmod(&["+a", entry]);
        if path == &secrets && !set.status.success() {
            eprintln!(
                "skipping ACL check, chmod +a unavailable: {}",
                String::from_utf8_lossy(&set.stderr)
            );
            return;
        }
        assert!(set.status.success(), "{}", String::from_utf8_lossy(&set.stderr));
        check(file);
        assert!(chmod(&["-N"]).status.success(), "remove test ACL");
    }
}

#[cfg(unix)]
#[test]
fn finding_3_approval_store_with_group_or_other_read_access_is_refused() {
    let dir = effect_project("approval_read_mode", "fetch", SECRET_BINDINGS);
    let allow = velme(&dir, &["allow", "--yes"]);
    assert_eq!(allow.code, 0, "{}", allow.stderr);
    let store = user_home(&dir).join("velme/approvals.toml");
    let contents = fs::read_to_string(&store).expect("approval");
    private_secret_store(&store, &contents, 0o644);
    for args in [&["run", "effects.velme", "--goal", "Effects"][..], &["allow", "--yes"]] {
        let result = velme(&dir, args);
        assert_eq!(result.code, 64, "{}", result.stderr);
        assert!(
            result.stderr.contains("VL0901") && result.stderr.contains("approvals.toml"),
            "{}",
            result.stderr
        );
    }
}

#[cfg(unix)]
#[test]
fn finding_5_vl0804_uses_the_catalog_headline_and_names_the_source_in_a_note() {
    let dir = effect_project("secret_message", "fetch", SECRET_BINDINGS);
    let allow = velme(&dir, &["allow", "--yes"]);
    assert_eq!(allow.code, 0, "{}", allow.stderr);
    for env in [&[][..], &[("VELME_SECRET_SHARED", "")]] {
        let query = velme_env(&dir, &["run", "effects.velme", "--goal", "Effects"], env, b"");
        assert_eq!(query.code, 3);
        assert!(
            query.stderr.contains("`shared` isn't set.  [VL0804]"),
            "{}",
            query.stderr
        );
        assert!(
            query.stderr.contains("Fetch binding `a.example`") && query.stderr.contains("VELME_SECRET_SHARED"),
            "{}",
            query.stderr
        );
        assert_eq!(
            query.stderr.contains("secrets.toml"),
            env.is_empty(),
            "{}",
            query.stderr
        );
    }
}

#[cfg(unix)]
#[test]
fn ac_sec_17_environment_wins_and_store_errors_do_not_echo_contents() {
    let dir = effect_project("secret_store", "fetch", SECRET_BINDINGS);
    let path = user_home(&dir).join("velme/secrets.toml");
    let allow = velme(&dir, &["allow", "--yes"]);
    assert_eq!(allow.code, 0, "{}", allow.stderr);
    let args = ["run", "effects.velme", "--goal", "Effects"];
    let check = |env: &[(&str, &str)], code, diagnostic: &str| {
        let run = velme_env(&dir, &args, env, b"");
        assert_eq!(run.code, code, "{}", run.stderr);
        assert!(run.stderr.contains(diagnostic), "{}", run.stderr);
        assert!(!run.stderr.contains("private-fixture") && !run.stdout.contains("private-fixture"));
    };
    check(&[], 3, "VL0804");
    private_secret_store(&path, "[secrets]\nshared = \"private-fixture\"\n", 0o600);
    check(&[], 0, "");
    private_secret_store(&path, "[secrets]\nshared = \"private-fixture\"\n", 0o644);
    check(&[], 64, "VL0901");
    check(&[("VELME_SECRET_SHARED", "")], 3, "VL0804");
    let non_unicode = {
        use std::os::unix::ffi::OsStrExt as _;
        std::ffi::OsStr::from_bytes(b"\xff")
    };
    let non_unicode = velme_env_os(&dir, &args, &[("VELME_SECRET_SHARED", non_unicode)], b"");
    assert_eq!(non_unicode.code, 3);
    assert!(non_unicode.stderr.contains("VL0804"), "{}", non_unicode.stderr);
    check(&[("VELME_SECRET_SHARED", "private-fixture")], 0, "");
    private_secret_store(&path, "shared = [private-fixture", 0o600);
    check(&[], 64, "VL0902");
    private_secret_store(&path, &format!("[secrets]\n#{}", "x".repeat(512 * 1024)), 0o600);
    check(&[], 64, "VL0901");
    let entries = (0..257)
        .map(|i| format!("s{i} = \"private-fixture\"\n"))
        .collect::<String>();
    private_secret_store(&path, &format!("[secrets]\n{entries}"), 0o600);
    check(&[], 64, "VL0901");
    fs::remove_file(&path).expect("remove store");
    let inside = dir.join("local-secrets.toml");
    private_secret_store(&inside, "[secrets]\nshared = \"private-fixture\"\n", 0o600);
    std::os::unix::fs::symlink(inside, path).expect("project link");
    check(&[], 64, "VL0901");
}

#[cfg(unix)]
fn shared_name_reports_the_first_placement_that_rejects_it() {
    let dir = effect_project("secret_shared_placement", "fetch", SECRET_BINDINGS);
    let args = ["run", "effects.velme", "--goal", "Effects"];
    let env = [("VELME_SECRET_SHARED", "opaque:key")];
    let unapproved = velme_env(&dir, &args, &env, b"");
    assert_eq!(unapproved.code, 3);
    assert!(unapproved.stderr.contains("VL0802") && !unapproved.stderr.contains("VL0804"));
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    for backend in ["interp", "wasm"] {
        let run = velme_env(&dir, &[&args[..], &["--backend", backend]].concat(), &env, b"");
        assert_eq!(run.code, 3);
        assert!(
            run.stderr.contains("VL0804") && run.stderr.contains("z.example"),
            "{}",
            run.stderr
        );
        assert!(
            !run.stderr.contains("a.example") && !run.stderr.contains("opaque:key"),
            "{}",
            run.stderr
        );
    }
}

#[cfg(unix)]
fn private_file_goal(dir: &Path, effect: &str, path: &Path) {
    use serde_json::json;
    let output = if effect == "read" { "Text?" } else { "OutputFile" };
    let source = format!(
        "language: velme/0.3\n\ngoal Private() -> {output}:\n    effects {effect}\n    plan: \"Access a granted path.\"\n"
    );
    fs::write(dir.join("private.velme"), &source).expect("source");
    let text = json!({"t":"Text"});
    let literal = |value: &str| json!({"kind":"literal","type":text,"value":value});
    let target = literal(path.to_str().expect("target UTF-8"));
    let (output, types, body) = if effect == "read" {
        (
            json!({"t":"Optional","of":text}),
            json!({}),
            json!({"kind":"effect","op":"read_text","args":[target]}),
        )
    } else {
        (
            json!({"t":"Record","name":"OutputFile"}),
            json!({"OutputFile":{"fields":[["path",text],["text",text]]}}),
            json!({"kind":"record","type":"OutputFile","fields":{"path":target,"text":literal("replace")}}),
        )
    };
    let ir = json!({"ir_version":"0.4","builtins_version":"0.4","goal":"Private","effects":[effect],
        "types":types,"domains":{},"inputs":[],"output":output,"body":body});
    install(dir, "private.velme", &program(&source), &ir.to_string());
}

#[cfg(unix)]
#[test]
fn goal_io_refuses_the_secret_store_by_name_followed_link_dotdot_and_identity() {
    let dir = copy("add", "goal_secret_floor");
    let store = user_home(&dir).join("velme/secrets.toml");
    private_secret_store(&store, "private-fixture", 0o600);
    let parent = store.parent().expect("store parent");
    fs::create_dir_all(parent.join("sub")).expect("sub");
    let link = parent.join("sym.toml");
    let hard = parent.join("hard.toml");
    std::os::unix::fs::symlink(&store, &link).expect("symlink");
    fs::hard_link(&store, &hard).expect("hardlink");
    for effect in ["read", "write"] {
        write_project_config(
            &dir,
            &format!(
                "[effects]\n{effect} = [{}]\n[effects.options]\n{effect}_follow_symlinks = true\n",
                serde_json::json!(parent)
            ),
        );
        for path in [&store, &link, &parent.join("sub/../secrets.toml"), &hard] {
            private_file_goal(&dir, effect, path);
            let result = velme(&dir, &["run", "private.velme", "--goal", "Private", "--allow-effects"]);
            assert_eq!(result.code, 3, "{effect} {path:?}: {}", result.stderr);
            assert!(result.stderr.contains("VL0803"), "{effect} {path:?}: {}", result.stderr);
            assert_eq!(fs::read_to_string(&store).expect("store preserved"), "private-fixture");
        }
    }
}

#[cfg(unix)]
#[test]
fn finding_4_approval_store_and_update_files_are_outside_the_read_floor() {
    let dir = copy("add", "approval_read_floor");
    let parent = user_home(&dir).join("velme");
    fs::create_dir_all(&parent).expect("user config");
    write_project_config(&dir, &format!("[effects]\nread = [{}]\n", serde_json::json!(parent)));
    let allow = velme(&dir, &["allow", "--yes"]);
    assert_eq!(allow.code, 0, "{}", allow.stderr);
    fs::write(parent.join(velme_runtime::APPROVALS_TEMP), "update").expect("temporary update fixture");
    for file in [
        velme_runtime::APPROVALS_FILE,
        velme_runtime::APPROVALS_LOCK,
        velme_runtime::APPROVALS_TEMP,
    ] {
        private_file_goal(&dir, "read", &parent.join(file));
        let result = velme(&dir, &["run", "private.velme", "--goal", "Private"]);
        assert_eq!(result.code, 3, "{file}: {}", result.stderr);
        assert!(result.stderr.contains("VL0803"), "{file}: {}", result.stderr);
    }
}

#[cfg(unix)]
#[test]
fn d271_granted_goal_write_cannot_approve_a_later_bound_run() {
    let dir = copy("add", "goal_approval_floor");
    let store = user_home(&dir).join("velme/approvals.toml");
    let parent = store.parent().expect("store parent");
    fs::create_dir_all(parent).expect("dir");
    write_project_config(
        &dir,
        &format!(
            "[effects]\nwrite = [{}]\n[effects.options]\nwrite_follow_symlinks = true\n",
            serde_json::json!(parent)
        ),
    );
    for name in [
        velme_runtime::APPROVALS_FILE,
        velme_runtime::APPROVALS_LOCK,
        velme_runtime::APPROVALS_TEMP,
    ] {
        let path = parent.join(name);
        private_file_goal(&dir, "write", &path);
        let run = velme(&dir, &["run", "private.velme", "--goal", "Private", "--allow-effects"]);
        assert_eq!(run.code, 3, "{}", run.stderr);
        assert!(run.stderr.contains("VL0803") && !path.exists(), "{}", run.stderr);
    }
    let bound = effect_project("goal_approval_floor_bound", "fetch", SECRET_BINDINGS);
    let home = user_home(&dir);
    let home = home.to_str().expect("home UTF-8");
    let run = velme_env(
        &bound,
        &["run", "effects.velme", "--goal", "Effects"],
        &[("XDG_CONFIG_HOME", home), ("VELME_SECRET_SHARED", "fixture")],
        b"",
    );
    assert_eq!(run.code, 3);
    assert!(run.stderr.contains("VL0802"), "{}", run.stderr);
    let local = bound.to_str().expect("project UTF-8");
    let allow = velme_env(&bound, &["allow", "--yes"], &[("XDG_CONFIG_HOME", local)], b"");
    assert_eq!(allow.code, 64);
    assert!(
        allow.stderr.contains("VL0901") && allow.stderr.contains("approvals.toml"),
        "{}",
        allow.stderr
    );
}

#[cfg(unix)]
#[test]
fn ac_cli_48_record_refuses_protected_user_files_and_their_aliases() {
    let dir = read_project("record_user_floor", "");
    let config = user_home(&dir).join("velme");
    fs::create_dir_all(config.join("sub")).expect("dir");
    for name in [
        velme_runtime::SECRETS_FILE,
        velme_runtime::APPROVALS_FILE,
        velme_runtime::APPROVALS_LOCK,
        velme_runtime::APPROVALS_TEMP,
    ] {
        let store = config.join(name);
        fs::write(&store, "keep").expect("store");
        let symlink = config.join(format!("symlink-{name}"));
        let hardlink = config.join(format!("hardlink-{name}"));
        std::os::unix::fs::symlink(&store, &symlink).expect("symlink");
        fs::hard_link(&store, &hardlink).expect("hardlink");
        for path in [&store, &symlink, &hardlink, &config.join("sub/..").join(name)] {
            let run = velme(
                &dir,
                &[
                    "run",
                    "effects.velme",
                    "--goal",
                    "Effects",
                    "--record",
                    path.to_str().expect("UTF-8"),
                ],
            );
            assert_eq!(run.code, 64, "{path:?}: {}", run.stderr);
            assert!(run.stderr.contains("VL0902"), "{path:?}: {}", run.stderr);
            assert_eq!(fs::read_to_string(&store).expect("store"), "keep");
        }
    }
}

#[cfg(windows)]
#[test]
fn d271_bound_fetch_approval_fails_when_store_privacy_cannot_be_verified() {
    let dir = effect_project(
        "approval_windows",
        "fetch",
        "[effects]\nfetch = [\"example.com\"]\n[effects.fetch_auth]\n\"example.com\" = { secret = \"key\", as = \"bearer\" }\n",
    );
    let run = velme(&dir, &["allow", "--yes"]);
    assert_eq!(run.code, 64);
    assert!(
        run.stderr.contains("VL0901") && run.stderr.contains("approvals.toml"),
        "{}",
        run.stderr
    );
}

#[cfg(unix)]
#[test]
fn ac_run_59_exact_result_and_wire_parity_for_bound_fetch() {
    shared_name_reports_the_first_placement_that_rejects_it();
    let mut observed = Vec::new();
    for backend in ["interp", "wasm"] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
        let address = listener.local_addr().expect("address");
        let config = format!(
            r#"[effects]
fetch = ["{address}", "other.example"]
[effects.limits]
fetch_timeout = "1s"
fetch_retries = 0
[effects.fetch_auth]
"{address}" = {{ secret = "wire", as = "bearer" }}
"other.example" = {{ secret = "unused", as = "query:Access_Key" }}
"#
        );
        let dir = copy("add", &format!("bound_wire_{backend}"));
        fs::write(dir.join("velme.toml"), config).expect("config");
        let source = "language: velme/0.3\n\ngoal Effects(url: Text) -> Text?:\n    effects fetch\n    plan: \"Fetch from loopback.\"\n";
        fs::write(dir.join("effects.velme"), source).expect("source");
        let ir = serde_json::json!({
            "ir_version":"0.4", "builtins_version":"0.4", "goal":"Effects", "effects":["fetch"],
            "types":{
                "HttpHeader":{"fields":[["name",{"t":"Text"}],["value",{"t":"Text"}]]},
                "HttpResponse":{"fields":[["status",{"t":"Number"}],["headers",{"t":"List","of":{"t":"Record","name":"HttpHeader"}}],["body",{"t":"Text"}]]}
            },
            "domains":{}, "inputs":[["url",{"t":"Text"}]], "output":{"t":"Optional","of":{"t":"Text"}},
            "body":{"kind":"effect","op":"fetch_text","args":[{"kind":"input","name":"url"}]}
        });
        install(&dir, "effects.velme", &program(source), &ir.to_string());
        let allowed = velme(&dir, &["allow", "--yes"]);
        assert_eq!(allowed.code, 0, "{}", allowed.stderr);
        let url = format!("url=\"http://{address}/data\"");
        let args = [
            "run",
            "effects.velme",
            "--goal",
            "Effects",
            "--backend",
            backend,
            "--arg",
            &url,
        ];
        let missing = velme_env(&dir, &args, &[("VELME_SECRET_WIRE", "private-wire-token")], b"");
        assert_eq!(missing.code, 3, "{}", missing.stderr);
        assert!(
            missing.stderr.contains("VL0804") && missing.stderr.contains("other.example"),
            "{}",
            missing.stderr
        );
        let unusable = velme_env(
            &dir,
            &args,
            &[
                ("VELME_SECRET_WIRE", ""),
                ("VELME_SECRET_UNUSED", "private-query-token"),
            ],
            b"",
        );
        assert_eq!(unusable.code, 3, "{}", unusable.stderr);
        assert!(
            unusable.stderr.contains("VL0804") && unusable.stderr.contains("VELME_SECRET_WIRE"),
            "{}",
            unusable.stderr
        );
        listener.set_nonblocking(true).expect("nonblocking");
        assert_eq!(
            listener.accept().expect_err("preflight never sent a request").kind(),
            std::io::ErrorKind::WouldBlock
        );

        let server = replay_http(listener.try_clone().expect("listener"), "same result");
        let run = velme_env(
            &dir,
            &[&args[..], &["--record", "run.json"]].concat(),
            &[
                ("VELME_SECRET_WIRE", "private-wire-token"),
                ("VELME_SECRET_UNUSED", "private-query-token"),
            ],
            b"",
        );
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert!(run.stdout.contains("same result"), "{}", run.stdout);
        let request = server.join().expect("server");
        let (headers, body) = request.split_once("\r\n\r\n").expect("captured request");
        assert!(headers.starts_with("GET /data HTTP/"), "{request}");
        assert!(
            headers.contains("authorization: Bearer private-wire-token") && !request.contains("private-query-token"),
            "{request}"
        );
        observed.push((
            run.stdout,
            headers.replace(&address.to_string(), "127.0.0.1:<port>"),
            body.to_owned(),
        ));
        let record = fs::read_to_string(dir.join("run.json")).expect("record");
        assert!(!record.contains("private-"));
        let parsed: Value = serde_json::from_str(&record).expect("JSON record");
        assert_eq!(parsed["format"], "velme-run/2");
        velme_test_support::schema::assert_run_record(&parsed);
        assert_eq!(
            parsed["effect_config"]["fetch_auth"][address.to_string()],
            serde_json::json!({"secret":"wire","as":"bearer"})
        );
        let replay = |extra: &[&str], env: &[(&str, &str)]| {
            velme_env(
                &dir,
                &[
                    &["run", "effects.velme", "--replay", "run.json", "--backend", backend][..],
                    extra,
                ]
                .concat(),
                env,
                b"",
            )
        };
        let missing = [("VELME_SECRET_WIRE", "")];
        let rotated = [
            ("VELME_SECRET_WIRE", "rotated-wire-token"),
            ("VELME_SECRET_UNUSED", "private-query-token"),
        ];
        let live = replay(&["--live"], &missing);
        assert!(live.stderr.contains("VL0804"), "{}", live.stderr);
        let offline = replay(&["--live", "--offline"], &missing);
        assert!(
            offline.stderr.contains("VL0802") && offline.stderr.contains("--offline"),
            "{}",
            offline.stderr
        );

        if backend == "interp" {
            let absent = dir.with_extension("unapproved-config");
            let no_approval = replay(
                &["--live", "--offline"],
                &[
                    ("XDG_CONFIG_HOME", absent.to_str().expect("path")),
                    ("VELME_SECRET_WIRE", ""),
                ],
            );
            assert!(
                no_approval.stderr.contains("VL0802") && no_approval.stderr.contains("velme allow"),
                "{}",
                no_approval.stderr
            );

            let mut changed = parsed.clone();
            changed["effect_config"]["fetch_auth"][address.to_string()]["as"] = Value::String("header:x-wire".into());
            put_record(&dir, &changed);
            let mismatch = replay(&["--live", "--offline"], &missing);
            assert!(
                mismatch.stderr.contains("VL0904") && mismatch.stderr.contains("bindings changed"),
                "{}",
                mismatch.stderr
            );
            let mut legacy = parsed.clone();
            legacy["format"] = Value::String("velme-run/1".into());
            legacy["effect_config"]
                .as_object_mut()
                .expect("config")
                .remove("fetch_auth");
            put_record(&dir, &legacy);
            let mismatch = replay(&["--live"], &missing);
            assert!(
                mismatch.stderr.contains("VL0904") && mismatch.stderr.contains("bindings changed"),
                "{}",
                mismatch.stderr
            );
            for invalid in [
                Value::Null,
                serde_json::json!({}),
                serde_json::json!({address.to_string(): {"secret": "wire", "as": "bearer", "value": "disallowed"}}),
                serde_json::json!({address.to_string(): {"secret": "wire", "as": "header:X-Wire"}}),
            ] {
                let mut changed = parsed.clone();
                changed["effect_config"]["fetch_auth"] = invalid;
                assert!(velme_runtime::RunRecord::parse(&changed.to_string()).is_err());
            }
            put_record(&dir, &parsed);
        }

        let server = replay_http(listener.try_clone().expect("listener"), "same result");
        let live = replay(&["--live"], &rotated);
        assert_eq!(live.code, 0, "{}", live.stderr);
        assert!(
            server
                .join()
                .expect("server")
                .contains("authorization: Bearer rotated-wire-token")
        );
        let server = replay_http(listener.try_clone().expect("listener"), "changed result");
        let live = replay(&["--live"], &rotated);
        assert!(live.stderr.contains("VL0904"), "{}", live.stderr);
        server.join().expect("server");

        if backend == "interp" {
            let server = replay_http(listener.try_clone().expect("listener"), "rotated-wire-token");
            let reflected = velme_env(&dir, &args, &rotated, b"");
            assert_eq!(reflected.code, 3, "{}", reflected.stderr);
            assert!(
                reflected
                    .stderr
                    .contains("The server sent this request's credential back. Velme stopped the fetch.  [VL0608]")
            );
            assert!(!reflected.stderr.contains("rotated-wire-token"));
            server.join().expect("server");
            let config = fs::read_to_string(dir.join("velme.toml")).expect("config");
            for policy in ["none", "full"] {
                fs::write(
                    dir.join("velme.toml"),
                    format!("{config}\n[effects.record]\nfetch = \"{policy}\"\n"),
                )
                .expect("record policy");
                let server = replay_http(listener.try_clone().expect("listener"), "same result");
                let run = velme_env(&dir, &[&args[..], &["--record", "run.json"]].concat(), &rotated, b"");
                assert_eq!(run.code, 0, "{}", run.stderr);
                server.join().expect("server");
                if policy == "none" {
                    let server = replay_http(listener.try_clone().expect("listener"), "same result");
                    assert_eq!(replay(&["--live"], &rotated).code, 0);
                    server.join().expect("server");
                } else {
                    assert_eq!(replay(&[], &missing).code, 0);
                    assert_eq!(replay(&["--offline", "--live"], &missing).code, 0);
                }
            }
            let original = fs::read(dir.join("run.json")).expect("existing record");
            let sensitive =
                format!("url=\"http://{address}/rotated-wire%2dtoken?token=rotated-wire-token#also-private\"");
            let trace_args = [
                "trace",
                "effects.velme",
                "--goal",
                "Effects",
                "--backend",
                backend,
                "--arg",
                &sensitive,
                "--record",
                "run.json",
            ];
            let verbosity = [rotated[0], rotated[1], ("RUST_LOG", "trace")];
            let server = replay_http(listener.try_clone().expect("listener"), "same result");
            let traced = velme_env(&dir, &trace_args, &verbosity, b"");
            assert_eq!(traced.code, 64, "{}", traced.stderr);
            assert!(traced.stderr.contains("VL0901") && traced.stdout.contains("same result"));
            assert!(traced.stdout.contains("«wire»"), "{}", traced.stdout);
            assert!(!traced.stdout.contains("rotated-wire") && !traced.stderr.contains("rotated-wire"));
            server.join().expect("server");
            assert_eq!(fs::read(dir.join("run.json")).expect("preserved record"), original);
            assert!(!fs::read_dir(&dir).expect("project files").any(|entry| {
                entry
                    .expect("file")
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".run.json.")
            }));
            drop(listener);
            let failure = velme_env(&dir, &[&args[..], &["--record", "run.json"]].concat(), &rotated, b"");
            assert_eq!(failure.code, 3, "{}", failure.stderr);
            let replayed = replay(&["--live", "--offline"], &missing);
            assert_eq!(replayed.code, 3, "{}", replayed.stderr);
            assert!(replayed.stderr.contains("VL0608"), "{}", replayed.stderr);
            let original = fs::read(dir.join("run.json")).expect("failure record");
            let json = velme_env(&dir, &[&trace_args[..], &["--json"]].concat(), &verbosity, b"");
            assert_eq!(json.code, 3, "{}", json.stdout);
            assert!(json.stdout.contains("VL0608") && json.stdout.contains("VL0901"));
            assert!(
                json.stdout.contains("«wire»") && !json.stdout.contains("rotated-wire"),
                "{}",
                json.stdout
            );
            assert!(!json.stderr.contains("rotated-wire"));
            let failed = velme_env(&dir, &trace_args, &verbosity, b"");
            assert_eq!(failed.code, 3, "{}", failed.stderr);
            assert!(failed.stderr.contains("/«wire»") && failed.stderr.contains("VL0608"));
            assert!(!failed.stderr.contains("rotated-wire") && !failed.stderr.contains("also-private"));

            let outcome_only = velme_env(
                &dir,
                &[&args[..], &["--record", "run.json"]].concat(),
                &[("VELME_SECRET_WIRE", "couldn"), rotated[1]],
                b"",
            );
            assert_eq!(outcome_only.code, 3, "{}", outcome_only.stderr);
            assert!(outcome_only.stderr.contains("couldn't fetch") && outcome_only.stderr.contains("VL0901"));
            assert_eq!(fs::read(dir.join("run.json")).expect("preserved record"), original);
        }
    }
    assert_eq!(observed[0], observed[1], "interpreter and WASM result and HTTP request");
}

#[cfg(unix)]
#[test]
fn ac_run_60_build_and_locked_test_of_fetch_goal_do_not_preflight_secrets() {
    replay_without_live_io_does_not_resolve_secrets("no_secret_replay");
    let dir = effect_project("no_secret_preflight", "fetch", SECRET_BINDINGS);
    let env = [("VELME_SECRET_SHARED", "")];
    for args in [
        &["allow", "--yes"][..],
        &["build", "effects.velme"],
        &["test", "effects.velme", "--goal", "Effects", "--locked"],
    ] {
        let run = velme_env(&dir, args, &env, b"");
        assert_eq!(run.code, 0, "{args:?}: {}", run.stderr);
        assert!(!run.stderr.contains("VL0804"), "{}", run.stderr);
    }
}

#[cfg(unix)]
fn p6s_gate_a1_http_types() -> Value {
    let text = serde_json::json!({"t":"Text"});
    serde_json::json!({
        "HttpHeader":{"fields":[["name",text],["value",text]]},
        "HttpResponse":{"fields":[["status",{"t":"Number"}],["headers",{"t":"List","of":{"t":"Record","name":"HttpHeader"}}],["body",text]]}
    })
}

// Saved fetch_auth approvals are refused on Windows (VL0901: store can't be verified).
#[cfg(unix)]
fn p6s_gate_c4_record_suppression_keeps_existing_record_and_committed_output() {
    use serde_json::json;

    let dir = copy("add", "record_suppression_keeps_output");
    let source = "language: velme/0.3

goal Effects(clear: Text, content: Text) -> OutputFile:
    effects fetch, write
    plan: \"Write the content.\"
";
    fs::write(dir.join("effects.velme"), source).expect("source");
    fs::write(
        dir.join("velme.toml"),
        r#"[effects]
fetch = ["rates.example"]
write = ["out"]
[effects.fetch_auth]
"rates.example" = { secret = "rates", as = "bearer" }
"#,
    )
    .expect("config");
    fs::create_dir(dir.join("out")).expect("output directory");
    let text = json!({"t":"Text"});
    let mut types = p6s_gate_a1_http_types();
    types["OutputFile"] = json!({"fields":[["path",text],["text",text]]});
    let ir = json!({
        "ir_version":"0.4","builtins_version":"0.4","goal":"Effects","effects":["fetch","write"],
        "types":types,"domains":{},"inputs":[["clear",text],["content",text]],"output":{"t":"Record","name":"OutputFile"},
        "body":{"kind":"record","type":"OutputFile","fields":{
            "path":{"kind":"literal","type":text,"value":"out/result.txt"},"text":{"kind":"input","name":"content"}
        }}
    });
    install(&dir, "effects.velme", &program(source), &ir.to_string());
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    let run = |clear, content| {
        velme_env(
            &dir,
            &[
                "run",
                "effects.velme",
                "--goal",
                "Effects",
                "--json",
                "--record",
                "run.json",
                "--arg",
                clear,
                "--arg",
                content,
            ],
            &[("VELME_SECRET_RATES", "private-fixture")],
            b"",
        )
    };
    let recorded = run("clear=\"safe\"", "content=\"first\"");
    assert_eq!(recorded.code, 0, "{}{}", recorded.stdout, recorded.stderr);
    let record = dir.join("run.json");
    let previous = fs::read(&record).expect("previous record");
    let output = dir.join("out/result.txt");
    assert_eq!(fs::read_to_string(&output).expect("first output"), "first");
    let suppressed = run("clear=\"private-fixture\"", "content=\"second\"");
    replay_code(&suppressed, "VL0901", 64);
    assert!(!suppressed.stdout.contains("private-fixture") && !suppressed.stderr.contains("private-fixture"));
    assert_eq!(fs::read(record).expect("unchanged record"), previous);
    assert_eq!(fs::read_to_string(output).expect("committed output"), "second");
}

// Saved fetch_auth approvals are refused on Windows (VL0901: store can't be verified).
#[cfg(unix)]
#[test]
fn p6s_gate_a1_secondary_read_note_in_human_and_json() {
    use serde_json::json;
    use velme_test_support::ir_json::{input, literal, number};

    const KEY: &str = "secondary-read-fixture";
    let dir = copy("add", "p6s_gate_a1_secondary_read_note");
    let source = "language: velme/0.3

goal Read(path: Text) -> Text?:
    effects read
    plan: \"Read the path.\"

goal Fetch(url: Text) -> Text?:
    effects fetch
    plan: \"Fetch the URL.\"

goal Pass(n: Number, padding: List<Number>) -> Number:
    plan: \"Return n.\"

goal Items() -> List<Number>:
    plan: \"Return 64 ones.\"

goal Main(n: Number, path: Text, url: Text) -> Number:
    effects read, fetch
    budget memory=1kb
    call:
        when n > 0:
            read = Read(path)
            prior = Items()
            later = for item in prior: Pass(item, [1, 1, 1, 1])
        when n < 0:
            fetched = Fetch(url)
    plan: \"Return seven.\"
";
    fs::write(
        dir.join("velme.toml"),
        "[effects]\nread = [\"data\"]\nfetch = [\"rates.example\"]\n[effects.fetch_auth]\n\"rates.example\" = { secret = \"rates\", as = \"bearer\" }\n",
    )
    .expect("effect grants");
    fs::write(dir.join("gates.velme"), source).expect("source");
    let program = program(source);
    let text = json!({"t":"Text"});
    let optional = json!({"t":"Optional", "of":text});
    let http_types = p6s_gate_a1_http_types();
    let goals = [
        (
            "Read",
            json!({}),
            json!([["path", text]]),
            optional.clone(),
            json!({"kind":"effect","op":"read_text","args":[input("path")]}),
        ),
        (
            "Fetch",
            http_types.clone(),
            json!([["url", text]]),
            optional,
            json!({"kind":"effect","op":"fetch_text","args":[input("url")]}),
        ),
        (
            "Pass",
            json!({}),
            json!([["n", number()], ["padding", {"t":"List","of":number()}]]),
            number(),
            input("n"),
        ),
        (
            "Items",
            json!({}),
            json!([]),
            json!({"t":"List","of":number()}),
            json!({"kind":"list","of":number(),"items":vec![literal(1); 64]}),
        ),
        (
            "Main",
            http_types,
            json!([["n", number()], ["path", text], ["url", text]]),
            number(),
            literal(7),
        ),
    ];
    for (goal, types, inputs, output, body) in goals {
        let id = velme_test_support::goal_id(&program, goal);
        let effects = &program.goals[id.0].effects;
        let calls = velme_check::calls(&program, id).expect("calls");
        let ir = json!({"ir_version":velme_ir::IR_VERSION,"builtins_version":velme_builtins::BUILTINS_VERSION,
            "goal":goal,"effects":effects,"types":types,"domains":{},"inputs":inputs,"output":output,"calls":calls,"body":body});
        install(&dir, "gates.velme", &program, &ir.to_string());
    }
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    fs::create_dir_all(dir.join("data").join(KEY)).expect("the read target is a directory");
    let path = format!("path=\"data/{KEY}\"");
    let args = [
        "run",
        "gates.velme",
        "--goal",
        "Main",
        "--arg",
        "n=1",
        "--arg",
        &path,
        "--arg",
        "url=\"unused\"",
    ];
    let env = [("VELME_SECRET_RATES", KEY)];
    let human = velme_env(&dir, &args, &env, b"");
    assert_eq!(human.code, 3, "{}{}", human.stdout, human.stderr);
    let note = "`Main` also failed because `Read` failed";
    assert!(human.stderr.contains("VL0604"), "{}", human.stderr);
    assert!(
        human
            .stderr
            .lines()
            .any(|line| line.contains(note) && line.contains("data/«rates»") && line.contains("[VL0608]")),
        "{}",
        human.stderr
    );
    assert!(!format!("{}{}", human.stdout, human.stderr).contains(KEY));

    let machine = velme_env(&dir, &[args.as_slice(), &["--json"]].concat(), &env, b"");
    assert_eq!(machine.code, 3, "{}{}", machine.stdout, machine.stderr);
    let doc: Value = serde_json::from_str(&machine.stdout).expect("JSON run");
    let diagnostic = &doc["results"][0]["diagnostics"][0];
    assert_eq!(diagnostic["code"], "VL0604");
    assert!(
        diagnostic["notes"].as_array().expect("notes").iter().any(|line| {
            let text = line.as_str().expect("note");
            text.contains(note) && text.contains("data/«rates»") && text.contains("[VL0608]")
        }),
        "{diagnostic}"
    );
    assert!(!format!("{}{}", machine.stdout, machine.stderr).contains(KEY));
}

#[cfg(all(unix, feature = "test-provider"))]
#[test]
fn p6s_gate_a1_run_build_masks_buffered_human_progress_and_json_notices() {
    use serde_json::json;
    use velme_test_support::ir_json::{literal, number};

    const KEY: &str = "BufferedBuildCredential";
    let dir = copy("add", "p6s_gate_a1_run_build");
    fs::write(
        dir.join("velme.toml"),
        "[effects]\nfetch = [\"rates.example\"]\n[effects.fetch_auth]\n\"rates.example\" = { secret = \"rates\", as = \"bearer\" }\n",
    )
    .expect("effect grants");
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    let source = "language: velme/0.3\n\ngoal Main() -> Number:\n    effects fetch\n    plan: \"Return seven.\"\n";
    let with_marker = |value| {
        format!(
            "{source}\ngoal {KEY}() -> Number:\n    plan: \"Return {value}.\"\n    examples:\n        - {KEY}() == {value}\n"
        )
    };
    let baseline = with_marker(0);
    fs::write(dir.join("gates.velme"), &baseline).expect("initial source");
    let program = program(&baseline);
    let main = json!({"ir_version":velme_ir::IR_VERSION,"builtins_version":velme_builtins::BUILTINS_VERSION,
        "goal":"Main","effects":["fetch"],"types":p6s_gate_a1_http_types(),"domains":{},"inputs":[],"output":number(),"body":literal(7)});
    let ir = json!({"ir_version":velme_ir::IR_VERSION,"builtins_version":velme_builtins::BUILTINS_VERSION,
        "goal":KEY,"effects":[],"types":{},"domains":{},"inputs":[],"output":number(),"body":literal(0)});
    install(&dir, "gates.velme", &program, &main.to_string());
    install(&dir, "gates.velme", &program, &ir.to_string());
    let script = dir.join("build-script.json");
    let env = [
        ("VELME_SECRET_RATES", KEY),
        ("VELME_SYNTH_SCRIPT", script.to_str().expect("script path")),
    ];
    let args = [
        "run",
        "gates.velme",
        "--goal",
        "Main",
        "--build",
        "--provider",
        "scripted",
    ];
    for (value, format) in [(1, &[][..]), (2, &["--json"][..])] {
        fs::write(dir.join("gates.velme"), with_marker(value)).expect("changed goal plan");
        fs::write(&script, json!([{"body":format!("return {value}")}]).to_string()).expect("script");
        let run = velme_env(&dir, &[args.as_slice(), format].concat(), &env, b"");
        assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
        assert!(!run.stdout.contains(KEY), "{}", run.stdout);
        if format.is_empty() {
            assert!(run.stderr.contains(&format!("Rebuilt `{KEY}`")), "{}", run.stderr);
            assert!(
                run.stdout.contains("«rates»  ✓ built") && run.stdout.contains("Result:\n7"),
                "{}",
                run.stdout
            );
        } else {
            let doc: Value = serde_json::from_str(&run.stdout).expect("JSON run");
            assert_eq!(doc["results"][0]["result"], 7);
            assert_eq!(doc["summary"]["calls"], 1);
            assert!(
                doc["notices"]
                    .as_array()
                    .expect("notices")
                    .iter()
                    .any(|line| { line.as_str().expect("notice").starts_with("Rebuilt `«rates»`") }),
                "{doc}"
            );
        }
    }
}

#[cfg(unix)]
fn s2c_review_fetch_project(test: &str, fail_check: bool) -> (PathBuf, std::net::TcpListener) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
    let address = listener.local_addr().expect("address");
    let dir = copy("add", test);
    fs::write(
        dir.join("velme.toml"),
        format!(
            r#"[effects]
fetch = ["{address}"]
random = {fail_check}
[effects.limits]
fetch_timeout = "1s"
fetch_retries = 0
[effects.fetch_auth]
"{address}" = {{ secret = "wire", as = "bearer" }}
"#
        ),
    )
    .expect("config");
    let (effects, params, inputs, check) = if fail_check {
        (
            vec!["fetch", "random"],
            ", expected: Text",
            serde_json::json!([["url",{"t":"Text"}],["expected",{"t":"Text"}]]),
            "    check:\n        - expected == \"required\"\n",
        )
    } else {
        (vec!["fetch"], "", serde_json::json!([["url",{"t":"Text"}]]), "")
    };
    let source = format!(
        "language: velme/0.3\n\ngoal Effects(url: Text{params}) -> Text?:\n    effects {}\n    plan: \"Fetch from loopback.\"\n{check}",
        effects.join(", "),
    );
    fs::write(dir.join("effects.velme"), &source).expect("source");
    let ir = serde_json::json!({
        "ir_version":"0.4", "builtins_version":"0.4", "goal":"Effects", "effects":effects,
        "types":{
            "HttpHeader":{"fields":[["name",{"t":"Text"}],["value",{"t":"Text"}]]},
            "HttpResponse":{"fields":[["status",{"t":"Number"}],["headers",{"t":"List","of":{"t":"Record","name":"HttpHeader"}}],["body",{"t":"Text"}]]}
        },
        "domains":{}, "inputs":inputs, "output":{"t":"Optional","of":{"t":"Text"}},
        "body":{"kind":"effect","op":"fetch_text","args":[{"kind":"input","name":"url"}]}
    });
    install(&dir, "effects.velme", &program(&source), &ir.to_string());
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    (dir, listener)
}

#[cfg(unix)]
#[test]
fn s2c_review_1_live_replay_mismatch_redacts_before_url_truncation() {
    const ROTATED: &str = "rotated-wire-token-long-enough-to-truncate";
    let (dir, listener) = s2c_review_fetch_project("replay_mismatch_redaction", false);
    let url = format!(
        "url=\"http://{}/data?{}={ROTATED}\"",
        listener.local_addr().expect("address"),
        "x".repeat(37)
    );
    let server = replay_http(listener.try_clone().expect("listener"), "original response");
    let recorded = velme_env(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Effects",
            "--arg",
            &url,
            "--record",
            "run.json",
        ],
        &[("VELME_SECRET_WIRE", "original-wire-token")],
        b"",
    );
    assert_eq!(recorded.code, 0, "{}", recorded.stderr);
    server.join().expect("server");
    for format in [&[][..], &["--json"][..]] {
        let server = replay_http(listener.try_clone().expect("listener"), "changed response");
        let args = [&["run", "effects.velme", "--replay", "run.json", "--live"][..], format].concat();
        let replay = velme_env(&dir, &args, &[("VELME_SECRET_WIRE", ROTATED)], b"");
        assert!(
            server
                .join()
                .expect("server")
                .contains(&format!("authorization: Bearer {ROTATED}"))
        );
        assert_eq!(replay.code, 64, "{}{}", replay.stdout, replay.stderr);
        let output = format!("{}{}", replay.stdout, replay.stderr);
        assert!(output.contains("VL0904") && output.contains("«wire»"), "{output}");
        assert!(!output.contains("rotated-wire"), "{output}");
    }
}

#[cfg(unix)]
#[test]
fn s2c_review_2_verified_live_replay_renders_failed_check_with_rotated_key_redacted() {
    let (dir, listener) = s2c_review_fetch_project("replay_check_redaction", true);
    let url = format!("url=\"http://{}/data\"", listener.local_addr().expect("address"));
    let server = replay_http(listener.try_clone().expect("listener"), "same response");
    let recorded = velme_env(
        &dir,
        &[
            "run",
            "effects.velme",
            "--goal",
            "Effects",
            "--arg",
            &url,
            "--arg",
            "expected=\"rotated-wire-token\"",
            "--record",
            "run.json",
        ],
        &[("VELME_SECRET_WIRE", "original-wire-token")],
        b"",
    );
    assert_eq!(recorded.code, 3, "{}", recorded.stderr);
    assert!(
        recorded.stderr.contains("didn't pass its check") && recorded.stderr.contains("rotated-wire-token"),
        "{}",
        recorded.stderr
    );
    server.join().expect("server");
    for format in [&[][..], &["--json"][..]] {
        let server = replay_http(listener.try_clone().expect("listener"), "same response");
        let args = [&["run", "effects.velme", "--replay", "run.json", "--live"][..], format].concat();
        let replay = velme_env(&dir, &args, &[("VELME_SECRET_WIRE", "rotated-wire-token")], b"");
        assert_eq!(replay.code, 3, "{}{}", replay.stdout, replay.stderr);
        assert!(
            server
                .join()
                .expect("server")
                .contains("authorization: Bearer rotated-wire-token")
        );
        let output = format!("{}{}", replay.stdout, replay.stderr);
        assert!(
            output.contains("didn't pass its check") && output.contains("«wire»"),
            "{output}"
        );
        assert!(
            !output.contains("VL0904") && !output.contains("rotated-wire-token"),
            "{output}"
        );
    }
}

#[cfg(unix)]
#[test]
fn s2c_review_6_failed_seed_hint_and_json_trace_screened() {
    let (dir, listener) = s2c_review_fetch_project("seed_trace_redaction", true);
    let url = format!("url=\"http://{}/data\"", listener.local_addr().expect("address"));
    for key in ["583731", "unrelated-token"] {
        for format in [&[][..], &["--json"][..]] {
            let server = replay_http(listener.try_clone().expect("listener"), "a response");
            let args = [
                &[
                    "trace",
                    "effects.velme",
                    "--goal",
                    "Effects",
                    "--arg",
                    &url,
                    "--arg",
                    "expected=\"wrong\"",
                    "--seed",
                    "583731",
                ][..],
                format,
            ]
            .concat();
            let run = velme_env(&dir, &args, &[("VELME_SECRET_WIRE", key)], b"");
            assert_eq!(run.code, 3, "{}{}", run.stdout, run.stderr);
            assert!(
                format!("{}{}", run.stdout, run.stderr).contains("didn't pass its check"),
                "{}{}",
                run.stdout,
                run.stderr
            );
            assert!(
                server
                    .join()
                    .expect("server")
                    .contains(&format!("authorization: Bearer {key}"))
            );
            if format.is_empty() {
                assert_eq!(run.stderr.contains("rerun with `--seed 583731`"), key != "583731");
            } else {
                let json = parsed(&run);
                assert_eq!(
                    json["results"][0]["trace"]["run_seed"].as_u64(),
                    (key != "583731").then_some(583_731)
                );
            }
            if key == "583731" {
                assert!(!run.stdout.contains(key) && !run.stderr.contains(key));
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn s2c_review_7_v2_reader_enforces_approval_binding_rules() {
    let dir = effect_project(
        "v2_binding_validation",
        "fetch",
        r#"[effects]
fetch = ["rates.example"]
[effects.fetch_auth]
"rates.example" = { secret = "rates", as = "bearer" }
"#,
    );
    assert_eq!(velme(&dir, &["allow", "--yes"]).code, 0);
    let recorded = velme_env(
        &dir,
        &["run", "effects.velme", "--goal", "Effects", "--record", "run.json"],
        &[("VELME_SECRET_RATES", "fixture")],
        b"",
    );
    assert_eq!(recorded.code, 0, "{}", recorded.stderr);
    let raw = fs::read_to_string(dir.join("run.json")).expect("record");
    assert!(velme_runtime::RunRecord::parse(&raw).is_ok());
    let record: Value = serde_json::from_str(&raw).expect("JSON");
    assert_eq!(record["format"], "velme-run/2");

    let binding = serde_json::json!({"secret":"rates","as":"bearer"});
    let reject = |grants: Value, bindings: Value| {
        let mut invalid = record.clone();
        invalid["effect_config"]["fetch"] = grants;
        invalid["effect_config"]["fetch_auth"] = bindings;
        let error = velme_runtime::RunRecord::parse(&invalid.to_string())
            .map(|_| ())
            .expect_err("invalid binding map");
        assert_eq!(error.code.as_str(), "VL0904");
    };
    reject(
        serde_json::json!(["*.example.com"]),
        serde_json::json!({"*.example.com":binding}),
    );
    reject(
        serde_json::json!(["rates.example", "RATES.example"]),
        serde_json::json!({"rates.example":binding,"RATES.example":binding}),
    );
    let domains: Vec<_> = (0..65).map(|i| format!("rates-{i}.example")).collect();
    let bindings: serde_json::Map<_, _> = domains.iter().map(|domain| (domain.clone(), binding.clone())).collect();
    reject(serde_json::json!(domains), Value::Object(bindings));
}

#[cfg(unix)]
const SEND_GRANT: &str = r#"
[effects]
read = ["data"]
fetch = ["rates.example"]

[effects.fetch_auth]
"rates.example" = { secret = "shared", as = "header:X-Rate-Key" }

[effects.send]
updates = { origin = "https://api.example.net", path = "/v1/items/{id}", params = { id = "uint" }, methods = ["PUT", "PATCH", "DELETE"], secret = "shared", as = "bearer" }
events = { origin = "https://api.example.net", path = "/events", methods = ["POST"] }
alerts = { origin = "https://hooks.example.net", path = "/hooks/{secret_path}", methods = ["POST"], secret = "send_hook", as = "url" }

[effects.limits]
send_max_ops = 11
"#;

#[cfg(unix)]
const SEND_SECRETS: [(&str, &str); 2] = [
    (
        "VELME_SECRET_SEND_HOOK",
        "https://hooks.example.net/hooks/private-s2/original",
    ),
    ("VELME_SECRET_SHARED", "shared-s2-token"),
];

#[cfg(unix)]
fn send_project(name: &str) -> PathBuf {
    let dir = copy("add", name);
    let source = r#"language: velme/0.5

goal Child() -> Boolean:
    effects send
    plan: "Post an event."

goal Main() -> Boolean:
    effects fetch, send
    call:
        result = Child()
    plan: "Return result."
"#;
    fs::write(dir.join("send.velme"), source).expect("source");
    fs::create_dir(dir.join("data")).expect("read directory");
    fs::write(dir.join("velme.toml"), SEND_GRANT).expect("grant");
    let program = program(source);
    let types = serde_json::json!({
        "HttpHeader": {"fields": [["name", {"t":"Text"}], ["value", {"t":"Text"}]]},
        "HttpResponse": {"fields": [["status", {"t":"Number"}], ["headers", {"t":"List", "of":{"t":"Record", "name":"HttpHeader"}}], ["body", {"t":"Text"}]]}
    });
    let child = serde_json::json!({
        "ir_version":"0.4", "builtins_version":"0.5", "goal":"Child", "effects":["send"],
        "types":types, "domains":{}, "inputs":[], "output":{"t":"Boolean"},
        "body":{"kind":"effect","op":"notify","args":[
            {"kind":"literal","type":{"t":"Text"},"value":"events"},
            {"kind":"literal","type":{"t":"Text"},"value":"{}"},
            {"kind":"literal","type":{"t":"Text"},"value":"only in fixture"}
        ]}
    });
    install(&dir, "send.velme", &program, &child.to_string());
    let calls = velme_check::calls(&program, velme_test_support::goal_id(&program, "Main")).expect("calls");
    let main = serde_json::json!({
        "ir_version":"0.4", "builtins_version":"0.5", "goal":"Main", "effects":["fetch", "send"],
        "types":types, "domains":{}, "inputs":[], "output":{"t":"Boolean"}, "calls":calls,
        "body":{"kind":"local","name":"result"}
    });
    install(&dir, "send.velme", &program, &main.to_string());
    dir
}

#[cfg(unix)]
fn outbound_preview_project(name: &str) -> (std::path::PathBuf, std::net::TcpListener) {
    use serde_json::json;

    let dir = copy("add", name);
    fs::create_dir(dir.join("data")).expect("read directory");
    fs::create_dir(dir.join("out")).expect("output directory");
    fs::write(dir.join("data/source.txt"), "approved read").expect("read input");
    fs::write(dir.join("out/result.txt"), "original").expect("existing output");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
    let address = listener.local_addr().expect("address");
    let grant = SEND_GRANT
        .replace("rates.example", &address.to_string())
        .replace("[effects]\n", "[effects]\nwrite = [\"out\"]\n")
        .replace("send_max_ops = 11", "send_max_ops = 3\nfetch_retries = 0");
    fs::write(dir.join("velme.toml"), grant).expect("grant");
    let source = r#"language: velme/0.5
goal Reader() -> Text?:
    effects read
    plan: "Read the granted file."
goal Get() -> Text?:
    effects fetch
    plan: "Fetch the granted URL."
goal ReadPreview() -> Boolean:
    effects read, send
    call:
        read_result = Reader()
        removed = Remove()
    plan: "Prepare a DELETE after trying the read."
goal FetchPreview() -> Boolean:
    effects fetch, send
    call:
        fetched = Get()
        removed = Remove()
    plan: "Prepare a DELETE after trying the GET."
goal BodySend(body: Text) -> Boolean:
    effects send
    plan: "Post the supplied JSON."
goal Writer() -> OutputFile:
    effects write
    plan: "Write the output."
goal Remove() -> Boolean:
    effects send
    plan: "Prepare the DELETE."
goal Stage() -> Boolean:
    effects send
    plan: "Prepare a private notification."
goal Immediate() -> Text:
    effects send
    plan: "Return the immediate response body."
goal FailsCheck() -> Boolean:
    plan: "Return false to exercise the check."
    check:
        - result
goal StopsPreview() -> Text:
    effects send
    call:
        failed = FailsCheck()
        reply = Immediate()
        later = Stage()
    plan: "Return the immediate response body."
goal InvalidLargeBody() -> Boolean:
    effects send
    plan: "Attempt to send an oversized body."
goal Overlong() -> Boolean:
    effects send
    plan: "Prepare an invalid request."
goal Main() -> Boolean:
    effects fetch, read, send, write
    call:
        read_result = Reader()
        fetched = Get()
        written = Writer()
        removed = Remove()
        staged = Stage()
        reply = Immediate()
        later = Stage()
    plan: "Return removed."
goal Staged() -> Boolean:
    effects send, write
    call:
        written = Writer()
        removed = Remove()
    plan: "Return removed."
goal Cap() -> Boolean:
    effects send, write
    call:
        written = Writer()
        removed = Remove()
        first = Stage()
        second = Stage()
        invalid = Overlong()
        later = Stage()
    plan: "Return removed."
"#;
    fs::write(dir.join("preview.velme"), source).expect("source");
    let p = program(source);
    let text = json!({"t":"Text"});
    let optional = json!({"t":"Optional","of":text});
    let boolean = json!({"t":"Boolean"});
    let literal = |value: &str| json!({"kind":"literal","type":text,"value":value});
    let effect = |op: &str, args: &[&str]| json!({"kind":"effect","op":op,"args":args.iter().map(|arg| literal(arg)).collect::<Vec<_>>()});
    let locked = |goal: &str, effects: &[&str], output: Value, body: Value| {
        let id = velme_test_support::goal_id(&p, goal);
        let (types, domains) = velme_ir::goal_tables(&p, id).expect("tables");
        let builtins = if effects.contains(&"send") { "0.5" } else { "0.4" };
        let mut ir = json!({"ir_version":"0.4","builtins_version":builtins,"goal":goal,"effects":effects,
            "types":types,"domains":domains,"inputs":[],"output":output,"body":body});
        if matches!(
            goal,
            "Main" | "Staged" | "Cap" | "StopsPreview" | "ReadPreview" | "FetchPreview"
        ) {
            ir["calls"] = json!(velme_check::calls(&p, id).expect("calls"));
        }
        if goal == "BodySend" {
            ir["inputs"] = json!([["body", text]]);
        }
        install(&dir, "preview.velme", &p, &ir.to_string());
    };
    locked(
        "Reader",
        &["read"],
        optional.clone(),
        effect("read_text", &["data/source.txt"]),
    );
    locked(
        "Get",
        &["fetch"],
        optional.clone(),
        effect("fetch_text", &[&format!("http://{address}/data")]),
    );
    locked(
        "BodySend",
        &["send"],
        boolean.clone(),
        json!({"kind":"effect","op":"post_json","args":[literal("events"),literal("{}"),{"kind":"input","name":"body"}]}),
    );
    locked(
        "Writer",
        &["write"],
        json!({"t":"Record","name":"OutputFile"}),
        json!({
            "kind":"record","type":"OutputFile","fields":{"path":literal("out/result.txt"),"text":literal("replacement")}
        }),
    );
    locked(
        "Remove",
        &["send"],
        boolean.clone(),
        effect("delete", &["updates", "{\"id\":3}"]),
    );
    locked(
        "Stage",
        &["send"],
        boolean.clone(),
        effect("notify", &["alerts", "{}", "full\nbody"]),
    );
    locked(
        "Immediate",
        &["send"],
        text.clone(),
        json!({"kind":"field","of":effect("request", &["events", "POST", "{}", "{\"full\":true}"]),"field":"body"}),
    );
    locked(
        "FailsCheck",
        &[],
        boolean.clone(),
        json!({"kind":"literal","type":boolean,"value":false}),
    );
    locked(
        "StopsPreview",
        &["send"],
        text.clone(),
        json!({"kind":"local","name":"reply"}),
    );
    locked(
        "InvalidLargeBody",
        &["send"],
        boolean.clone(),
        effect("post_json", &["events", "{}", "{{"]),
    );
    locked(
        "Overlong",
        &["send"],
        boolean.clone(),
        effect("delete", &["updates", &"x".repeat(4097)]),
    );
    for (goal, effects) in [
        ("Main", &["fetch", "read", "send", "write"][..]),
        ("ReadPreview", &["read", "send"][..]),
        ("FetchPreview", &["fetch", "send"][..]),
        ("Staged", &["send", "write"][..]),
        ("Cap", &["send", "write"][..]),
    ] {
        locked(goal, effects, boolean.clone(), json!({"kind":"local","name":"removed"}));
    }

    let approved = velme_env(&dir, &["allow", "--yes"], &SEND_SECRETS, b"");
    assert_eq!(approved.code, 0, "{}", approved.stderr);
    (dir, listener)
}

#[cfg(unix)]
fn run_outbound_preview(dir: &std::path::Path, goal: &str, backend: &str, extra: &[&str]) -> Run {
    let mut args = vec![
        "run",
        "preview.velme",
        "--goal",
        goal,
        "--dry-run",
        "--backend",
        backend,
    ];
    args.extend(extra);
    velme_env(dir, &args, &SEND_SECRETS, b"")
}

#[cfg(unix)]
#[test]
fn ac_cli_51_preview_is_screened_and_never_publishes() {
    use serde_json::json;

    let (dir, listener) = outbound_preview_project("send_preview");
    let run = |goal, backend, extra: &[&str]| run_outbound_preview(&dir, goal, backend, extra);
    for flags in [
        &["--build"][..],
        &["--record", "preview.json"][..],
        &["--replay", "preview.json"][..],
        &["--live"][..],
    ] {
        expect_diagnostic(
            run("Remove", "interp", flags),
            "VL0902",
            "can't be combined with `--dry-run`",
        );
    }
    assert!(!dir.join("preview.json").exists());
    expect_diagnostic(
        run("Get", "interp", &["--allow-effects"]),
        "VL0802",
        "Preview GETs require saved approval",
    );
    expect_diagnostic(
        run("Remove", "interp", &["--allow-effects"]),
        "VL0802",
        "`--allow-effects` can't be used with `send`",
    );
    let mut preview = None;
    for backend in ["interp", "wasm"] {
        let server = replay_http(listener.try_clone().expect("listener"), "approved GET");
        let main = run("Main", backend, &["--json", "--jobs", "8"]);
        assert_eq!(main.code, 3, "{}\n{}", main.stderr, main.stdout);
        assert!(main.stdout.contains("VL0805"), "{}\n{}", main.stderr, main.stdout);
        let wire = server.join().expect("server");
        assert!(wire.contains("GET /data HTTP/1.1"), "{wire}");
        assert!(wire.to_ascii_lowercase().contains("x-rate-key: shared-s2-token"));
        let envelope = parsed(&main);
        let result = &envelope["results"][0];
        assert_eq!(result["diagnostics"][0]["code"], "VL0805");
        assert!(main.stdout.contains("Downstream preview is unavailable"));
        assert!(result.get("saved").is_none());
        let report = &result["outbound_preview"];
        assert_eq!(report["incomplete"], true);
        assert_eq!(report["local_files_staged"], true);
        assert_eq!(
            report["data_access"],
            json!([
                {"invocation":["read_result"],"ordinal":0,"operation":"read_text"},
                {"invocation":["fetched"],"ordinal":0,"operation":"GET"}
            ])
        );
        let requests = report["requests"].as_array().expect("requests");
        assert_eq!(requests.len(), 3);
        for (index, request) in requests.iter().enumerate() {
            assert_eq!(request["encounter_index"], index);
        }
        assert_eq!(requests[0]["method"], "DELETE");
        assert_eq!(requests[0]["public_path"], "/v1/items/3");
        assert_eq!(requests[0]["substitutions"]["id"], json!({"kind":"uint","value":3}));
        assert_eq!(requests[0]["body"], Value::Null);
        assert_eq!(requests[0]["media_type"], Value::Null);
        assert_eq!(requests[0]["body_bytes"], 0);
        assert_eq!(requests[0]["private_route_verified"], false);
        assert_eq!(requests[1]["private_route_verified"], true);
        assert_eq!(requests[1]["public_path"], Value::Null);
        assert_eq!(requests[1]["body"], "full\nbody");
        assert_eq!(requests[2]["mode"], "immediate");
        assert_eq!(requests[2]["body"], "{\"full\":true}");
        assert!(!main.stdout.contains("private-s2") && !main.stdout.contains("shared-s2-token"));
        if let Some(previous) = preview.replace(report.clone()) {
            assert_eq!(previous, *report);
        }
        assert_eq!(
            fs::read_to_string(dir.join("out/result.txt")).expect("untouched output"),
            "original"
        );
        let staged = run("Staged", backend, &["--offline"]);
        assert_eq!(staged.code, 0, "{}", staged.stderr);
        assert!(staged.stdout.contains("Preview DELETE updates") && staged.stdout.contains("Path /v1/items/3"));
        assert!(staged.stdout.contains("encounter 0, operation 0"));
        expect_diagnostic(
            run("Main", backend, &["--offline"]),
            "VL0802",
            "`fetch` can't be used with `--offline`",
        );
        assert_eq!(
            fs::read_to_string(dir.join("out/result.txt")).expect("untouched output"),
            "original"
        );
    }
}

#[cfg(unix)]
#[test]
fn preview_immediate_refusal_outranks_earlier_sibling_failure() {
    let (dir, _) = outbound_preview_project("preview_stops_after_sibling_failure");
    for backend in ["interp", "wasm"] {
        let preview = run_outbound_preview(&dir, "StopsPreview", backend, &["--json", "--offline"]);
        let result = &parsed(&preview)["results"][0];
        let diagnostic = &result["diagnostics"][0];
        assert_eq!(diagnostic["code"], "VL0805", "{backend}: {}", preview.stdout);
        let notes = diagnostic["notes"].as_array().expect("notes");
        assert!(
            notes.iter().any(|note| note
                .as_str()
                .is_some_and(|note| note.contains("FailsCheck") && note.contains("VL0501"))),
            "{notes:?}"
        );
        assert!(notes.iter().any(|note| note == "Downstream preview is unavailable."));
        let report = &result["outbound_preview"];
        assert_eq!(report["incomplete"], true);
        let requests = report["requests"].as_array().expect("prepared requests");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["invocation"], serde_json::json!(["reply"]));
    }
}

#[cfg(unix)]
#[test]
fn preview_configured_send_size_precedes_malformed_json() {
    let (dir, _) = outbound_preview_project("preview_configured_send_size");
    let config = dir.join("velme.toml");
    let grant = fs::read_to_string(&config)
        .expect("grant")
        .replace("[effects.limits]\n", "[effects.limits]\nsend_max_bytes = 1\n");
    fs::write(&config, grant).expect("configured body limit");
    let approved = velme_env(&dir, &["allow", "--yes"], &SEND_SECRETS, b"");
    assert_eq!(approved.code, 0, "{}", approved.stderr);
    for backend in ["interp", "wasm"] {
        let preview = run_outbound_preview(&dir, "InvalidLargeBody", backend, &["--json", "--offline"]);
        let result = &parsed(&preview)["results"][0];
        let diagnostic = &result["diagnostics"][0];
        assert_eq!(diagnostic["code"], "VL0803", "{backend}: {}", preview.stdout);
        assert!(
            diagnostic["message"]
                .as_str()
                .expect("message")
                .contains("the body exceeds send_max_bytes"),
            "{backend}: {diagnostic}"
        );
        assert_eq!(result["outbound_preview"]["requests"], serde_json::json!([]));
    }
}

#[cfg(unix)]
#[test]
fn preview_contract_read_only_run_has_no_outbound_preview() {
    let (dir, _) = outbound_preview_project("preview_read_only");
    let run = run_outbound_preview(&dir, "Reader", "interp", &["--json", "--jobs", "8"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let result = &parsed(&run)["results"][0];
    assert_eq!(result["result"], "approved read");
    assert!(result.get("outbound_preview").is_none(), "{result}");
}

#[cfg(unix)]
#[test]
fn preview_contract_screens_decoded_json_keys_and_strings() {
    let (dir, _) = outbound_preview_project("preview_decoded_body");
    let config = dir.join("velme.toml");
    let grant = fs::read_to_string(&config).expect("grant");
    fs::write(&config, grant.replace("as = \"bearer\"", "as = \"header:X-Updates\"")).expect("header binding");
    let allowed = velme_env(&dir, &["allow", "--yes"], &SEND_SECRETS, b"");
    assert_eq!(allowed.code, 0, "{}", allowed.stderr);
    let mut secrets = SEND_SECRETS;
    secrets[1].1 = r#"Fixture"Quoted"#;
    for body in [r#"{"Fixture\"Quoted":1}"#, r#"{"nested":["Fixture\u0022Quoted"]}"#] {
        fs::write(dir.join("body.json"), serde_json::json!({"body": body}).to_string()).expect("input");
        for backend in ["interp", "wasm"] {
            for format in [None, Some("--json")] {
                let mut args = vec![
                    "run",
                    "preview.velme",
                    "--goal",
                    "BodySend",
                    "--dry-run",
                    "--offline",
                    "--backend",
                    backend,
                    "--input",
                    "body.json",
                ];
                args.extend(format);
                let run = velme_env(&dir, &args, &secrets, b"");
                assert_eq!(run.code, 3, "escaped credential in {backend} preview");
                let output = format!("{}{}", run.stdout, run.stderr);
                assert!(
                    output.contains("VL0803") && output.contains("Remove the sensitive value"),
                    "{output}"
                );
                assert!(!output.contains("Fixture"), "{output}");
                if format.is_some() {
                    assert_eq!(
                        parsed(&run)["results"][0]["outbound_preview"]["requests"],
                        serde_json::json!([])
                    );
                }
            }
        }
    }
    for body in [" null ", "null", r#"{ "greeting": "café\u0022" }"#] {
        fs::write(dir.join("body.json"), serde_json::json!({"body": body}).to_string()).expect("input");
        let run = velme_env(
            &dir,
            &[
                "run",
                "preview.velme",
                "--goal",
                "BodySend",
                "--dry-run",
                "--offline",
                "--input",
                "body.json",
                "--json",
            ],
            &secrets,
            b"",
        );
        assert_eq!(run.code, 0, "{}", run.stderr);
        let request = &parsed(&run)["results"][0]["outbound_preview"]["requests"][0];
        assert_eq!(request["body"], body);
        assert_eq!(request["body_bytes"], body.len());
        assert_eq!(request["media_type"], "application/json");
    }
}

#[cfg(unix)]
#[test]
fn preview_contract_screens_the_joined_public_route() {
    let (dir, _) = outbound_preview_project("preview_joined_route");
    let config = dir.join("velme.toml");
    let grant = fs::read_to_string(&config).expect("grant");
    fs::write(&config, grant.replace("as = \"bearer\"", "as = \"header:X-Updates\"")).expect("header binding");
    let allowed = velme_env(&dir, &["allow", "--yes"], &SEND_SECRETS, b"");
    assert_eq!(allowed.code, 0, "{}", allowed.stderr);
    let mut secrets = SEND_SECRETS;
    fs::write(dir.join("body.json"), r#"{"body":"null"}"#).expect("input");
    for (goal, sensitive, input) in [
        (
            "BodySend",
            "https://api.example.net/events",
            &["--input", "body.json"][..],
        ),
        ("Remove", "https://api.example.net/v1/items/3", &[]),
    ] {
        secrets[1].1 = sensitive;
        let mut args = vec![
            "run",
            "preview.velme",
            "--goal",
            goal,
            "--dry-run",
            "--offline",
            "--json",
        ];
        args.extend_from_slice(input);
        let run = velme_env(&dir, &args, &secrets, b"");
        assert_eq!(run.code, 3, "joined route matches an approved snapshot value");
        let result = &parsed(&run)["results"][0];
        assert_eq!(result["diagnostics"][0]["code"], "VL0803");
        assert_eq!(result["outbound_preview"]["requests"], serde_json::json!([]));
    }
}

#[cfg(unix)]
#[test]
fn preview_contract_preflight_masks_earlier_values_in_later_binding_metadata() {
    let (dir, _) = outbound_preview_project("preview_preflight_metadata");
    let config = dir.join("velme.toml");
    let grant = fs::read_to_string(&config).expect("grant");
    let grant = grant.replace("[effects.send]\n", r#"[effects.send]
a_bound = { origin = "https://api.example.net", path = "/safe", methods = ["POST"], secret = "early", as = "header:X-Early" }
z_missing = { origin = "https://api.example.net", path = "/fixture-marker", methods = ["POST"], secret = "later", as = "header:X-Late" }
zzz_missing = { origin = "https://api.example.net", path = "/last", methods = ["POST"], secret = "last", as = "header:X-Last" }
"#);
    fs::write(config, grant).expect("grant");
    let allowed = velme_env(&dir, &["allow", "--yes"], &SEND_SECRETS, b"");
    assert_eq!(allowed.code, 0, "{}", allowed.stderr);
    for sensitive in ["fixture-marker", "https://api.example.net/fixture-marker"] {
        let secrets = [
            SEND_SECRETS[0],
            SEND_SECRETS[1],
            ("VELME_SECRET_EARLY", sensitive),
            ("VELME_SECRET_LATER", ""),
            ("VELME_SECRET_LAST", ""),
        ];
        for format in [None, Some("--json")] {
            let mut args = vec!["run", "preview.velme", "--goal", "Remove", "--dry-run", "--offline"];
            args.extend(format);
            let run = velme_env(&dir, &args, &secrets, b"");
            let output = format!("{}{}", run.stdout, run.stderr);
            assert!(output.contains("VL0804") && output.contains("z_missing"), "{output}");
            assert!(output.contains("Set `VELME_SECRET_LATER`"), "{output}");
            assert!(
                !output.contains("zzz_missing") && !output.contains(sensitive),
                "{output}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn preview_contract_records_attempted_get_and_read_at_the_io_boundary() {
    use std::io::{BufRead as _, BufReader};
    use std::time::{Duration, Instant};

    let (dir, listener) = outbound_preview_project("preview_rejected_io");
    let config = dir.join("velme.toml");
    let original = fs::read_to_string(&config).expect("grant");
    let grant = original.replace(
        "fetch_retries = 0",
        "fetch_retries = 0\nfetch_max_bytes = 4\nread_max_bytes = 4",
    );
    fs::write(&config, &grant).expect("caps");
    let allowed = velme_env(&dir, &["allow", "--yes"], &SEND_SECRETS, b"");
    assert_eq!(allowed.code, 0, "{}", allowed.stderr);
    let address = listener.local_addr().expect("GET address");
    listener.set_nonblocking(true).expect("nonblocking listener");
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            assert!(Instant::now() < deadline, "preview GET timed out");
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(2)),
                Err(e) => panic!("accept: {e}"),
            }
        };
        stream.set_nonblocking(false).expect("blocking stream");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .expect("write timeout");
        let mut request = String::new();
        BufReader::new(&stream).read_line(&mut request).expect("GET");
        assert_eq!(request, "GET /data HTTP/1.1\r\n");
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n12345678")
            .expect("response");
    });
    let get = run_outbound_preview(&dir, "FetchPreview", "interp", &["--json"]);
    server.join().expect("local GET");
    let read = run_outbound_preview(&dir, "ReadPreview", "interp", &["--json", "--offline"]);
    for (run, binding, op) in [(get, "fetched", "GET"), (read, "read_result", "read_text")] {
        assert_eq!(run.code, 3, "{}", run.stderr);
        let result = &parsed(&run)["results"][0];
        assert_eq!(result["diagnostics"][0]["code"], "VL0608", "{result}");
        assert_eq!(
            result["outbound_preview"]["data_access"],
            serde_json::json!([
                {"invocation": [binding], "ordinal": 0, "operation": op}
            ]),
            "{op} reached I/O"
        );
    }

    let narrowed = grant
        .replace("read = [\"data\"]", "read = [\"elsewhere\"]")
        .replace(&address.to_string(), "127.0.0.1:1");
    fs::write(&config, narrowed).expect("narrow grants");
    let allowed = velme_env(&dir, &["allow", "--yes"], &SEND_SECRETS, b"");
    assert_eq!(allowed.code, 0, "{}", allowed.stderr);
    for (goal, extra) in [
        ("ReadPreview", &["--json", "--offline"][..]),
        ("FetchPreview", &["--json"]),
    ] {
        let denied = run_outbound_preview(&dir, goal, "interp", extra);
        let result = &parsed(&denied)["results"][0];
        assert_eq!(result["diagnostics"][0]["code"], "VL0803", "{result}");
        assert_eq!(result["outbound_preview"]["data_access"], serde_json::json!([]));
    }
}

#[cfg(unix)]
#[test]
fn preview_contract_reports_are_byte_identical_across_job_counts() {
    let (dir, _) = outbound_preview_project("preview_job_counts");
    for goal in ["ReadPreview", "Cap"] {
        for format in [None, Some("--json")] {
            let mut reference = None;
            for backend in ["interp", "wasm"] {
                for jobs in ["1", "8"] {
                    let mut args = vec!["--jobs", jobs, "--offline"];
                    args.extend(format);
                    let run = run_outbound_preview(&dir, goal, backend, &args);
                    assert_eq!(run.code, if goal == "Cap" { 3 } else { 0 }, "{}", run.stderr);
                    let output = (run.stdout, run.stderr);
                    if let Some(reference) = &reference {
                        assert_eq!(&output, reference, "{goal}, {backend}, --jobs {jobs}, {format:?}");
                    } else {
                        reference = Some(output);
                    }
                }
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn ac_run_62_preview_send_cap_wins_over_an_overlong_operand() {
    let (dir, _) = outbound_preview_project("send_preview_cap");
    for backend in ["interp", "wasm"] {
        let cap = run_outbound_preview(&dir, "Cap", backend, &["--json", "--offline"]);
        assert_eq!(cap.code, 3, "{}\n{}", cap.stderr, cap.stdout);
        let cap = parsed(&cap);
        let capped = &cap["results"][0];
        assert_eq!(capped["diagnostics"][0]["code"], "VL0611");
        assert_eq!(capped["outbound_preview"]["local_files_staged"], true);
        assert_eq!(capped["outbound_preview"]["incomplete"], true);
        let prepared = capped["outbound_preview"]["requests"]
            .as_array()
            .expect("requests before cap");
        assert_eq!(
            prepared
                .iter()
                .map(|item| item["invocation"][0].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["removed", "first", "second"]
        );
        assert_eq!(
            fs::read_to_string(dir.join("out/result.txt")).expect("untouched output"),
            "original"
        );
    }
}

#[cfg(unix)]
fn expect_diagnostic(run: Run, code: &str, text: &str) {
    assert_ne!(run.code, 0, "unexpected success: {}", run.stdout);
    assert!(run.stderr.contains(code) && run.stderr.contains(text), "{}", run.stderr);
}

#[cfg(unix)]
#[test]
fn send_store_is_readable_by_v04_and_unknown_versions_grant_no_authority() {
    let dir = send_project("send_versioned_store");
    let legacy = copy("add", "send_versioned_store_legacy");
    fs::write(legacy.join("velme.toml"), "[effects]\nfetch = [\"rates.example\"]\n").expect("legacy grant");
    let home = user_home(&dir);
    let shared_home = [("XDG_CONFIG_HOME", home.to_str().expect("user config path"))];
    let allowed = velme_env(&legacy, &["allow", "--yes"], &shared_home, b"");
    assert_eq!(allowed.code, 0, "{}", allowed.stderr);
    let allow_send = velme_env(&dir, &["allow", "--yes"], &SEND_SECRETS, b"");
    assert_eq!(allow_send.code, 0, "{}", allow_send.stderr);

    let path = home.join("velme/approvals.toml");
    let mixed = fs::read_to_string(&path).expect("mixed approval store");
    // v0.4.0-alpha.1 parses the whole file into a path-to-string map before looking up a project.
    let mut old = toml::from_str::<std::collections::BTreeMap<String, String>>(&mixed).expect("v0.4.0-alpha.1 decode");
    let legacy = fs::canonicalize(legacy).expect("canonical legacy project");
    let digest = include_str!("../src/snapshots/velme__approval__tests__legacy.snap")
        .lines()
        .last()
        .expect("legacy digest");
    assert_eq!(old[legacy.to_str().expect("legacy project path")], digest);
    let root = fs::canonicalize(&dir).expect("canonical send project");
    let entry = old
        .get_mut(root.to_str().expect("send project path"))
        .expect("send approval");
    assert!(entry.starts_with("send/1:{") && *entry != digest);
    *entry = "send/2:{future payload}".into();
    fs::write(&path, toml::to_string(&old).expect("store with future entry")).expect("future entry");
    let run = ["run", "send.velme", "--goal", "Main", "--locked"];
    expect_diagnostic(velme_env(&dir, &run, &SEND_SECRETS, b""), "VL0802", "velme allow");
    let reapprove = velme_env(&dir, &["allow", "--yes"], &SEND_SECRETS, b"");
    assert_eq!(reapprove.code, 0, "{}", reapprove.stderr);
    expect_diagnostic(velme_env(&dir, &run, &SEND_SECRETS, b""), "VL0805", "unavailable");
}

#[cfg(unix)]
#[test]
fn ac_cli_50_send_approval() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = send_project("send_approval_s2");
    let store = user_home(&dir).join("velme/approvals.toml");
    let user = store.with_file_name("config.toml");
    let config = dir.join("velme.toml");
    let approve = |args: &[&str]| velme_env(&dir, args, &SEND_SECRETS[..1], b"");
    let plain = ["allow", "--yes"];
    let opt_in = [
        "allow",
        "--yes",
        "--unattended",
        "updates:PUT",
        "--unattended",
        "alerts:POST",
    ];
    let run = ["run", "send.velme", "--goal", "Main", "--locked"];
    let execute = |args: &[&str], env| velme_env(&dir, args, env, b"");

    let shown = approve(&opt_in);
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    for line in [
        "Can send data outside this computer",
        "updates: https://api.example.net/v1/items/{id}",
        "{id}: uint",
        "DELETE, PATCH, PUT",
        "application/json",
        "text/plain; charset=utf-8",
        "secret `shared` as bearer",
        "secret `send_hook` as url",
        "send_max_ops: 11 (default 10)",
        "send_unattended_max_ops: 10 (default 10)",
        "send_max_response_bytes:",
        "send_max_bytes:",
        "send_timeout:",
        "send_max_wait:",
        "fetch: rates.example",
        "read: data",
        "Immediate requests can leave before checks",
        "Unattended pairs can send without a preview",
        "updates:PUT",
        "alerts:POST",
        "Private route alerts: new",
        "Verify new or changed private routes",
    ] {
        assert!(shown.stdout.contains(line), "missing {line:?} in {}", shown.stdout);
    }
    let saved = fs::read_to_string(&store).expect("saved approval");
    for text in [&saved, &shown.stdout, &shown.stderr] {
        assert!(!text.contains("private-s2") && !text.contains("shared-s2-token"));
    }
    let repeat = approve(&opt_in);
    assert_eq!(repeat.code, 0, "{}", repeat.stderr);
    assert!(repeat.stdout.contains("Private route alerts: unchanged"));
    assert_eq!(fs::read_to_string(&store).expect("unchanged approval"), saved);
    let reversed = [
        "allow",
        "--yes",
        "--unattended",
        "alerts:POST",
        "--unattended",
        "updates:PUT",
    ];
    assert_eq!(approve(&reversed).code, 0);
    assert_eq!(fs::read_to_string(&store).expect("canonical pairs"), saved);

    for (args, message) in [
        (
            &[
                "allow",
                "--yes",
                "--unattended",
                "events:POST",
                "--unattended",
                "events:POST",
            ][..],
            "repeats",
        ),
        (
            &["allow", "--yes", "--unattended", "events:PUT"][..],
            "without a send grant",
        ),
        (&["allow", "--yes", "--unattended", "events:GET"][..], "LABEL:METHOD"),
        (
            &["run", "send.velme", "--unattended", "events:POST"][..],
            "--unattended",
        ),
    ] {
        expect_diagnostic(approve(args), "VL0902", message);
        assert_eq!(fs::read_to_string(&store).expect("refusal preserved approval"), saved);
    }
    assert_eq!(approve(&["allow", "--yes", "--unattended", "events:POST"]).code, 0);
    let replaced = approve(&["allow", "--yes", "--unattended", "events:POST"]);
    assert!(!replaced.stdout.contains("updates:PUT") && !replaced.stdout.contains("alerts:POST"));
    assert_ne!(fs::read_to_string(&store).expect("replacement approval"), saved);
    let cleared = approve(&plain);
    assert!(cleared.stdout.contains("Unattended pairs: none"));
    assert_eq!(cleared.code, 0, "{}", cleared.stderr);
    let baseline = fs::read_to_string(&store).expect("plain approval");
    for edit in [
        SEND_GRANT.replace("send_max_ops = 11", "send_max_ops = 12"),
        SEND_GRANT.replace("/v1/items/{id}", "/v2/items/{id}"),
        SEND_GRANT.replace("\"PUT\", \"PATCH\", \"DELETE\"", "\"PUT\", \"PATCH\""),
        SEND_GRANT.replace("X-Rate-Key", "X-Other-Key"),
        SEND_GRANT.replace("id = \"uint\"", "id = \"text\""),
    ] {
        fs::write(&config, edit).expect("changed grant");
        expect_diagnostic(execute(&run, &SEND_SECRETS), "VL0802", "velme allow");
        assert_eq!(fs::read_to_string(&store).expect("unchanged approval"), baseline);
    }
    fs::write(&config, SEND_GRANT.replace("X-Rate-Key", "x-rate-key")).expect("same header");
    expect_diagnostic(execute(&run, &SEND_SECRETS), "VL0805", "unavailable");
    fs::write(&config, SEND_GRANT).expect("restore grant");
    let rotated = [
        (
            "VELME_SECRET_SEND_HOOK",
            "https://hooks.example.net/hooks/private-s2/rotated",
        ),
        ("VELME_SECRET_SHARED", "rotated-shared-s2-token"),
    ];
    expect_diagnostic(execute(&run, &rotated), "VL0802", "has changed");
    let refreshed = execute(&plain, &rotated);
    assert_eq!(refreshed.code, 0, "{}", refreshed.stderr);
    assert!(refreshed.stdout.contains("Private route alerts: changed"));
    assert!(refreshed.stdout.contains("Unattended pairs: none"));
    assert!(!refreshed.stdout.contains("private-s2"));
    assert_ne!(fs::read_to_string(&store).expect("rotated pin"), baseline);

    fs::write(&user, "[send]\nallowed_origins = ['https://api.example.net']\n").expect("user ceiling");
    expect_diagnostic(approve(&plain), "VL0902", "https://hooks.example.net");
    expect_diagnostic(execute(&run, &rotated), "VL0902", "https://hooks.example.net");
    fs::write(
        &user,
        "[send]\nallowed_origins = ['https://api.example.net', 'https://hooks.example.net']\n",
    )
    .expect("permitted origins");
    assert_eq!(approve(&opt_in).code, 0);
    fs::set_permissions(&store, fs::Permissions::from_mode(0o666)).expect("make store unverifiable");
    expect_diagnostic(execute(&run, &SEND_SECRETS), "VL0901", "approvals.toml");
    fs::set_permissions(&store, fs::Permissions::from_mode(0o600)).expect("restore store permissions");

    let current = fs::read_to_string(&store).expect("saved approval");
    let other = send_project("send_approval_copied_pin_s2");
    let other = fs::canonicalize(other).expect("canonical copied project");
    let root = fs::canonicalize(&dir).expect("canonical project");
    let mut projects = toml::from_str::<toml::Table>(&current).expect("approval table");
    let copied = projects
        .get(root.to_str().expect("UTF-8"))
        .expect("saved project")
        .clone();
    projects.insert(other.to_str().expect("UTF-8").to_owned(), copied);
    fs::write(&store, toml::to_string(&projects).expect("forged project")).expect("copy pin");
    let mut env = SEND_SECRETS.to_vec();
    let home = user_home(&dir);
    env.push(("XDG_CONFIG_HOME", home.to_str().expect("UTF-8")));
    expect_diagnostic(velme_env(&other, &run, &env, b""), "VL0802", "has changed");
    fs::write(&store, current).expect("restore approval");

    // Revocation must remove the saved opt-ins even while the project config is invalid.
    fs::write(&config, SEND_GRANT.replace("send_max_ops = 11", "send_max_ops = 501")).expect("invalid limit");
    let revoked = ["allow", "--revoke"];
    let result = approve(&revoked);
    assert_eq!(result.code, 0, "{}", result.stderr);
    let revocation = fs::read_to_string(&store).expect("revoked store");
    assert_eq!(approve(&revoked).code, 0);
    assert_eq!(fs::read_to_string(&store).expect("duplicate revocation"), revocation);
    fs::write(&config, SEND_GRANT).expect("repair project config");
    expect_diagnostic(execute(&run, &SEND_SECRETS), "VL0802", "velme allow");

    fs::write(&config, "[effects]\nread = [\"data\"]\n").expect("no send grants");
    expect_diagnostic(approve(&opt_in), "VL0902", "send");

    let legacy = "[effects]\nfetch = [\"rates.example\"]\n";
    let auth = "[effects.fetch_auth]\n\"rates.example\" = { secret = \"rates\", as = \"header:X-API-Key\" }\n";
    for (binding, snapshot) in [
        ("", include_str!("../src/snapshots/velme__approval__tests__legacy.snap")),
        (
            auth,
            include_str!("../src/snapshots/velme__approval__tests__legacy_fetch_auth.snap"),
        ),
    ] {
        let expected = snapshot.lines().last().expect("legacy approval hash");
        for send in ["", "[effects.send]\n"] {
            fs::write(&config, format!("{legacy}{binding}{send}")).expect("legacy config");
            let result = approve(&plain);
            assert_eq!(result.code, 0, "{}", result.stderr);
            assert!(!result.stdout.contains("Can send data outside this computer"));
            assert!(fs::read_to_string(&store).expect("legacy approval").contains(expected));
        }
    }
}

#[cfg(unix)]
#[test]
fn allow_refuses_a_private_url_also_used_as_a_fetch_or_send_bearer() {
    let dir = send_project("send_url_shared_bearer_s2");
    let store = user_home(&dir).join("velme/approvals.toml");
    for (bad, binding) in [
        (
            SEND_GRANT.replace(
                "secret = \"shared\", as = \"header:X-Rate-Key\"",
                "secret = \"send_hook\", as = \"bearer\"",
            ),
            "Fetch binding",
        ),
        (
            SEND_GRANT.replace(
                "secret = \"shared\", as = \"bearer\"",
                "secret = \"send_hook\", as = \"bearer\"",
            ),
            "Send binding `updates`",
        ),
    ] {
        assert_ne!(bad, SEND_GRANT);
        fs::write(dir.join("velme.toml"), bad).expect("shared URL and bearer config");
        let result = velme_env(&dir, &["allow", "--yes"], &SEND_SECRETS[..1], b"");
        assert!(!result.stderr.contains("private-s2"), "{}", result.stderr);
        expect_diagnostic(result, "VL0804", binding);
        assert!(!store.exists());
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn wait_for_send_test_pty(child: &mut std::process::Child, timeout: std::time::Duration) -> std::io::Result<()> {
    use rustix::process::{Pid, Signal, kill_process_group};

    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if kill_process_group(Pid::from_child(child), Signal::KILL).is_err() {
        let _ = child.kill();
    }
    child.wait()?;
    Err(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "terminal child did not exit while stdin was open",
    ))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn send_pty_watchdog_terminates_a_child_stuck_reading_stdin() {
    use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};

    let mut child = test_command("/bin/cat")
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("child waiting for input");
    let error = wait_for_send_test_pty(&mut child, std::time::Duration::from_millis(100))
        .expect_err("waiting for input must time out");
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    let status = child.try_wait().expect("child status").expect("child reaped");
    assert_eq!(status.signal(), Some(rustix::process::Signal::KILL.as_raw()));
}

#[cfg(unix)]
#[test]
fn ac_run_65_live_send_preflight() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = send_project("send_preflight_s2");
    let store = user_home(&dir).join("velme/approvals.toml");
    let run = ["run", "send.velme", "--goal", "Main", "--locked"];
    let trace = ["trace", "send.velme", "--goal", "Main", "--locked"];
    let approve = |env| velme_env(&dir, &["allow", "--yes"], env, b"");
    let execute = |args: &[&str], env| velme_env(&dir, args, env, b"");
    // The evaluated consent and trace cases use the injected terminal in outbound::live_tests.
    for args in [&run[..], &trace] {
        expect_diagnostic(execute(args, &SEND_SECRETS), "VL0802", "velme allow");
        let mut once = args.to_vec();
        once.push("--allow-effects");
        expect_diagnostic(execute(&once, &SEND_SECRETS), "VL0802", "--allow-effects");
    }
    let invalid = [("VELME_SECRET_SEND_HOOK", "https://hooks.example.net/hooksX/private-s2")];
    let bad = approve(&invalid);
    assert!(!bad.stderr.contains("private-s2"));
    expect_diagnostic(bad, "VL0804", "/hooks/{secret_path}");
    let saved = execute(&["allow", "--yes", "--unattended", "alerts:POST"], &SEND_SECRETS[..1]);
    assert_eq!(saved.code, 0, "{}", saved.stderr);
    let contents = fs::read_to_string(&store).expect("approval");
    let parsed = toml::from_str::<std::collections::BTreeMap<String, String>>(&contents).expect("approval table");
    let root = fs::canonicalize(&dir).expect("canonical project");
    let root = root.to_str().expect("UTF-8");
    let payload = parsed[root].strip_prefix("send/1:").expect("versioned entry");
    let payload: Value = serde_json::from_str(payload).expect("send entry");
    let write_entry = |entry: &Value| {
        let mut updated = parsed.clone();
        updated.insert(root.to_owned(), format!("send/1:{entry}"));
        fs::write(&store, toml::to_string(&updated).expect("approval store")).expect("store send entry");
    };
    let mut without_pin = payload.clone();
    without_pin.as_object_mut().expect("entry object").remove("pins");
    write_entry(&without_pin);
    expect_diagnostic(execute(&trace, &SEND_SECRETS), "VL0802", "velme allow");

    // Duplicate pairs and pins for labels without a private route are malformed, even with a matching hash.
    let mut duplicate = payload.clone();
    duplicate["unattended"] = serde_json::json!([["alerts", "POST"], ["alerts", "POST"]]);
    write_entry(&duplicate);
    expect_diagnostic(execute(&run, &SEND_SECRETS), "VL0901", "invalid data");
    for label in ["unknown", "events"] {
        let mut extra_pin = payload.clone();
        extra_pin["pins"][label] = payload["pins"]["alerts"].clone();
        write_entry(&extra_pin);
        expect_diagnostic(execute(&run, &SEND_SECRETS), "VL0901", "invalid data");
    }
    fs::write(&store, contents).expect("restore pin");

    let rotated = [
        (
            "VELME_SECRET_SEND_HOOK",
            "https://hooks.example.net/hooks/private-s2/changed",
        ),
        SEND_SECRETS[1],
    ];
    let refusal = execute(&trace, &rotated);
    assert!(!refusal.stderr.contains("private-s2"));
    expect_diagnostic(refusal, "VL0802", "has changed");
    expect_diagnostic(execute(&run, &SEND_SECRETS[..1]), "VL0804", "shared");
    let invalid_bearer = [SEND_SECRETS[0], ("VELME_SECRET_SHARED", "visible!not!a!bearer")];
    expect_diagnostic(execute(&run, &invalid_bearer), "VL0804", "shared");
    let redirected = ["run", "send.velme", "--goal", "Main", "--locked", "--input", "-"];
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let (args, code, message) = (&redirected[..], "VL0902", "--input -");
        use std::os::unix::process::CommandExt as _;

        let output_path = dir.join("send-pty-output");
        let mut command = test_command("script");
        #[cfg(target_os = "macos")]
        command
            .args(["-q", "/dev/null", env!("CARGO_BIN_EXE_velme")])
            .args(args);
        #[cfg(target_os = "linux")]
        command.args([
            "-qec",
            &format!(
                "'{}' {}",
                env!("CARGO_BIN_EXE_velme").replace('\'', "'\\''"),
                args.join(" ")
            ),
            "/dev/null",
        ]);
        let mut child = command
            .process_group(0)
            .current_dir(&dir)
            .env("XDG_CONFIG_HOME", user_home(&dir))
            .envs(SEND_SECRETS)
            .stdin(Stdio::piped())
            .stdout(fs::File::create(&output_path).expect("terminal output file"))
            .stderr(Stdio::null())
            .spawn()
            .expect("terminal process");
        wait_for_send_test_pty(&mut child, std::time::Duration::from_secs(10)).expect("terminal exits with stdin open");
        let shown = fs::read_to_string(&output_path).expect("terminal output");
        assert!(shown.contains(code) && shown.contains(message), "{shown}");
    }
    fs::set_permissions(&store, fs::Permissions::from_mode(0o644)).expect("make store unverifiable");
    expect_diagnostic(execute(&trace, &SEND_SECRETS), "VL0901", "approvals.toml");

    let non_send = velme(
        &dir,
        &["run", "add.velme", "--goal", "Add", "--arg", "a=2", "--arg", "b=3"],
    );
    assert_eq!(non_send.code, 0, "{}", non_send.stderr);
}

fn versioned_tree(header: &str, test: &str) -> PathBuf {
    use serde_json::json;
    let dir = copy("add", test);
    let source = format!(
        "language: velme/{header}
goal Plain() -> Text:
    plan: \"Return text.\"
goal Parent() -> Text:
    effects send
    call:
        text = Plain()
    plan: \"Return text.\"
"
    );
    fs::write(dir.join("tree.velme"), &source).expect("source");
    let p = program(&source);
    for (name, body) in [
        ("Plain", json!({"kind":"literal","type":{"t":"Text"},"value":"yes"})),
        ("Parent", json!({"kind":"local","name":"text"})),
    ] {
        let goal = velme_test_support::goal_id(&p, name);
        let request = velme_synth::build_request(&p, goal, &source).expect("request");
        let mut ir: Value = serde_json::from_str(&request.assemble(&body).expect("assemble")).expect("IR");
        ir["calls"] = json!(velme_check::calls(&p, goal).expect("calls"));
        install(&dir, "tree.velme", &p, &ir.to_string());
    }
    dir
}

#[test]
fn ac_blt_56_parent_and_child_catalogs_follow_the_file_and_effects() {
    for (header, child, parent) in [("0.5", "0.4", "0.5"), ("0.6", "0.6", "0.6")] {
        let dir = versioned_tree(header, &format!("catalogs-{header}"));
        let lock = Lock::read(&dir).expect("lock").expect("entries");
        let store = Store::new(&dir);
        for (name, expected) in [("Plain", child), ("Parent", parent)] {
            let entry = lock.entry("tree.velme", name).expect("goal");
            let artifact = store.get(entry.artifact).expect("artifact");
            assert_eq!(artifact.manifest.builtins_version, expected);
            assert_eq!(artifact.ir.builtins_version, expected);
        }
    }
}

#[test]
fn ac_ir_44_schema_validation_load_and_replay_agree_per_goal() {
    for (header, ir, parent, child) in [("0.5", "0.4", "0.5", "0.4"), ("0.6", "0.5", "0.6", "0.6")] {
        let dir = versioned_tree(header, &format!("versions-{header}"));
        let p = program(&fs::read_to_string(dir.join("tree.velme")).expect("source"));
        let schema = serde_json::to_string_pretty(&velme_ir::schema_for(p.version())).expect("schema") + "\n";
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../velme-ir/schema/ir-{ir}.json"));
        assert_eq!(schema, fs::read_to_string(path).expect("schema"));
        let lock = Lock::read(&dir).expect("lock").expect("entries");
        let store = Store::new(&dir);
        // Neither body performs an effect. Record with the runtime's denying handler so replay
        // needs no saved send approval, including on hosts without an approval store.
        let root = velme_test_support::goal_id(&p, "Parent");
        let registry = velme_runtime::Registry::load(&p, root, "tree.velme", &lock, &store).expect("registry");
        let source = fs::read_to_string(dir.join("tree.velme")).expect("source");
        let mut done = velme_runtime::run_goal(
            &p,
            root,
            &source,
            &registry,
            vec![],
            velme_runtime::Options {
                record_events: true,
                ..Default::default()
            },
        );
        assert!(done.outcome.is_ok() && done.record_events.is_empty());
        // Supply the empty dispatch facts normally attached by the live send handler.
        done.local_publication = Some(velme_runtime::PublicationState::Committed);
        done.send_execution = Some(velme_runtime::send::SendExecution {
            approval: velme_runtime::send::Approval::NotNeeded,
            dispatch: vec![],
            gate_closure: None,
            failure_phase: None,
            suppress_record: false,
        });
        let config = velme_runtime::EffectConfig::default();
        let meta = velme_runtime::RecordMeta {
            goal: "Parent",
            execution_id: velme_runtime::execution_id_of(&p, &registry, root).expect("execution id"),
            config: &config,
            fetch_auth: &Default::default(),
            send: &Default::default(),
            policy: velme_runtime::RecordPolicy::of(&config),
        };
        let path = dir.join("tree.json");
        fs::write(&path, velme_runtime::record_text(&done, &meta).expect("record")).expect("write");
        let replay = || {
            velme(
                &dir,
                &[
                    "trace",
                    "tree.velme",
                    "--goal",
                    "Parent",
                    "--locked",
                    "--replay",
                    "tree.json",
                    "--json",
                ],
            )
        };
        let record: Value = serde_json::from_slice(&fs::read(&path).expect("record")).expect("JSON");
        assert_eq!(record["versions"]["ir_version"], ir);
        assert_eq!(record["versions"]["builtins_version"], parent);
        let baseline = replay();
        assert_eq!(baseline.code, 0, "{} {}", baseline.stdout, baseline.stderr);
        for (name, catalog) in [("Parent", parent), ("Plain", child)] {
            let goal = velme_test_support::goal_id(&p, name);
            let calls = velme_check::calls(&p, goal).expect("calls");
            let request = velme_ir::Request {
                program: &p,
                goal,
                calls: &calls,
                origin: velme_ir::Origin::Complete,
            };
            let entry = lock.entry("tree.velme", name).expect("entry");
            let original = fs::read_to_string(store.path(entry.artifact)).expect("artifact");
            let mut swaps = vec![
                ("ir_version", ir, if ir == "0.5" { "0.4" } else { "0.5" }),
                (
                    "builtins_version",
                    catalog,
                    if header == "0.5" {
                        "0.6"
                    } else if name == "Parent" {
                        "0.5"
                    } else {
                        "0.4"
                    },
                ),
            ];
            if name == "Plain" && header == "0.5" {
                swaps.push(("builtins_version", child, parent));
            }
            for (unit, from, to) in swaps {
                for sections in [&["manifest"][..], &["ir"], &["manifest", "ir"]] {
                    let mut document: Value = serde_json::from_str(&original).expect("artifact");
                    for &section in sections {
                        assert_eq!(document[section][unit], from);
                        document[section][unit] = to.into();
                    }
                    let bad = velme_ir::to_canonical_string(&document).expect("canonical artifact");
                    let artifact = velme_ir::Fingerprint::of_bytes(bad.as_bytes());
                    fs::write(store.path(artifact), bad).expect("swapped artifact");
                    let mut swapped = lock.clone();
                    swapped.insert(Entry {
                        artifact,
                        ..entry.clone()
                    });
                    swapped.write(&dir).expect("lock");
                    store.get(artifact).expect("readable rehashed artifact");
                    let case = format!("{header}/{name}/{sections:?}/{unit}/{from}->{to}");
                    assert!(
                        velme_runtime::Registry::load(&p, root, "tree.velme", &swapped, &store).is_err(),
                        "{case}"
                    );
                    let rejected = replay();
                    assert_eq!(codes(&parsed(&rejected)), ["VL0702"], "{case}: {}", rejected.stdout);
                    lock.write(&dir).expect("restore lock");
                    let validation = velme_ir::validate(&document["ir"].to_string(), &request);
                    if sections.contains(&"ir") {
                        let errors = validation.expect_err("wrong unit");
                        assert!(
                            errors.iter().any(|d| d.message.contains("version")),
                            "{case}: {errors:?}"
                        );
                    } else {
                        validation.expect("unchanged IR");
                    }
                }
                if name == "Parent" {
                    let mut wrong = record.clone();
                    wrong["versions"][unit] = to.into();
                    fs::write(&path, wrong.to_string()).expect("changed record");
                    let rejected = replay();
                    assert_ne!(rejected.code, 0);
                    assert!(
                        rejected.stdout.contains("IR or builtins version changed"),
                        "{}",
                        rejected.stdout
                    );
                    fs::write(&path, record.to_string()).expect("original record");
                }
            }
        }
    }
}

/// P16c review-b 10: a run with an aliased input is recorded under its JSON keys, the reserved one among them, and
/// replays to the same report.
#[test]
fn p16c_review_b10_an_aliased_input_records_and_replays() {
    let dir = copy("add", "p16c_aliased_replay");
    let source = "language: velme/0.6\n\ntype R:\n    n as \"$serde_json::private::Number\": Text\n\n\
                  goal Read(r: R) -> Text:\n    plan: \"Return r.n.\"\n";
    fs::write(dir.join("aliased.velme"), source).expect("source");
    let checked = program(source);
    let goal = velme_test_support::wired_goal(&checked, velme_test_support::goal_id(&checked, "Read"))
        .expect("the compiler's half");
    let mut ir = serde_json::to_value(goal).expect("IR");
    ir["body"] = serde_json::json!({"kind":"field","of":{"kind":"input","name":"r"},"field":"n"});
    install(&dir, "aliased.velme", &checked, &ir.to_string());
    let args = [
        "run",
        "aliased.velme",
        "--goal",
        "Read",
        "--arg",
        r#"r={"$serde_json::private::Number":"5"}"#,
    ];
    let recorded = velme(&dir, &[&args[..], &["--record", "run.json"]].concat());
    assert_eq!(recorded.code, 0, "{}{}", recorded.stdout, recorded.stderr);
    // Read as text: plain serde_json would itself make a number of that key.
    let record = fs::read_to_string(dir.join("run.json")).expect("a record");
    assert!(
        record.contains(r#""inputs":{"r":{"$serde_json::private::Number":"5"}}"#),
        "{record}"
    );
    let replayed = velme(
        &dir,
        &["run", "aliased.velme", "--goal", "Read", "--replay", "run.json"],
    );
    assert_eq!(replayed.code, 0, "{}{}", replayed.stdout, replayed.stderr);
    assert_eq!(replayed.stdout, recorded.stdout);
}
