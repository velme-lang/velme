//! `--locked`, `--offline` and `velme artifact` through the binary (`tooling/40` R-CLI-04, R-CLI-05, R-CLI-22, D-106,
//! D-107) on the committed fixture projects and copies of them. None of these tests has a provider to reach.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use velme_diagnostics::Code;
use velme_ir::Fingerprint;
use velme_runtime::{Lock, Store};
use velme_test_support::{goal_id, install, program, read, repo, velme_command, wired_goal};

const ADD: &str = "add.velme";

struct Run {
    stdout: String,
    stderr: String,
    code: i32,
}

/// Runs `velme` in `dir` with every provider setting of the user's environment removed.
fn velme(dir: &Path, args: &[&str]) -> Run {
    let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
        .args(args)
        .current_dir(dir)
        .env_remove("NO_COLOR")
        .env_remove("VELME_SYNTH_SCRIPT")
        .env_remove("VELME_SYNTH_RECORD")
        .env_remove("VELME_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("VELME_MODEL")
        .env_remove("VELME_EXTERNAL_URL")
        .output()
        .expect("velme runs");
    Run {
        stdout: String::from_utf8(out.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(out.stderr).expect("stderr is UTF-8"),
        code: out.status.code().expect("an exit code"),
    }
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

/// A copy of the committed fixture project `name`, in a fresh directory for `test`.
fn copy(name: &str, test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("locked").join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch directory");
    for (file, bytes) in tree(&repo(&format!("tests/fixtures/run/{name}"))) {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().expect("a parent")).expect("directory");
        fs::write(path, bytes).expect("copied");
    }
    dir
}

/// The copy of `add` with its plan edited: its lock entry is stale (its artifact is untouched).
fn stale(test: &str) -> PathBuf {
    let dir = copy("add", test);
    let source = read(&dir.join(ADD)).replace("Add a and b.", "Add both numbers.");
    fs::write(dir.join(ADD), source).expect("edited");
    dir
}

/// The copy of `add` whose artifact is replaced by one that is right except at `a == 2`, with a lock entry to match: a
/// hash-consistent artifact that fails the example `Add(2, 3) == 5` and nothing else the run below asks (D-46).
fn broken(test: &str) -> PathBuf {
    broken_at(test, 2)
}

/// [`broken`] for the input `a == at`: with `at` outside the examples, only the generated inputs can find it.
fn broken_at(test: &str, at: i64) -> PathBuf {
    let number = json!({"t": "Number"});
    let input = |name: &str| json!({"kind": "input", "name": name});
    let sum = json!({"kind": "binary", "op": "add", "left": input("a"), "right": input("b")});
    let plus_one =
        json!({"kind": "binary", "op": "add", "left": sum, "right": {"kind": "literal", "type": number, "value": 1}});
    broken_with(test, at, plus_one)
}

/// [`broken_at`] with `then` as what the goal does for `a == at`.
fn broken_with(test: &str, at: i64, then: Value) -> PathBuf {
    let dir = copy("add", test);
    fs::remove_dir_all(dir.join(".velme")).expect("store removed");
    fs::remove_file(dir.join("velme.lock")).expect("lock removed");
    let source = read(&dir.join(ADD));
    let number = json!({"t": "Number"});
    let input = |name: &str| json!({"kind": "input", "name": name});
    let sum = json!({"kind": "binary", "op": "add", "left": input("a"), "right": input("b")});
    let ir = json!({
        "effects": [], "ir_version": "0.4", "builtins_version": "0.4", "goal": "Add", "types": {},
        "domains": {}, "inputs": [["a", number], ["b", number]], "output": number,
        "body": {"kind": "if",
                 "cond": {"kind": "binary", "op": "eq", "left": input("a"),
                          "right": {"kind": "literal", "type": number, "value": at}},
                 "then": then,
                 "else": sum}
    });
    install(&dir, ADD, &program(&source), &ir.to_string());
    fs::remove_dir_all(dir.join(".velme/tmp")).expect("temporary directory");
    dir
}

fn json_of(run: &Run) -> Value {
    serde_json::from_str(&run.stdout).expect("--json prints one JSON document")
}

fn codes(envelope: &Value) -> Vec<String> {
    envelope["results"]
        .as_array()
        .expect("results")
        .iter()
        .flat_map(|r| r["diagnostics"].as_array().expect("diagnostics").iter())
        .chain(envelope["diagnostics"].as_array().expect("diagnostics").iter())
        .map(|d| d["code"].as_str().expect("a code").to_owned())
        .collect()
}

#[test]
fn ac_cli_45_mutants_requires_current_locks_and_rejects_build_and_other_backends_early() {
    let dir = copy("add", "mutants_flags");
    let lock_path = dir.join("velme.lock");
    let original = fs::read(&lock_path).expect("lock");
    fs::write(&lock_path, "not a lock").expect("corrupt lock");
    // Both an unreadable source and an unusable lock would fail if the command started setting up.
    for flags in [
        &["--build", "--provider", "external", "--external-url", "invalid"][..],
        &["--backend", "wasm"],
        &["--backend", "auto"],
    ] {
        let mut args = vec!["test", "missing.velme", "--mutants", "--json"];
        args.extend_from_slice(flags);
        let run = velme(&dir, &args);
        assert_eq!(run.code, 64, "{}", run.stdout);
        let envelope = json_of(&run);
        assert_eq!(codes(&envelope), ["VL0902"]);
        let diagnostic = &envelope["diagnostics"][0];
        assert!(diagnostic["message"].as_str().expect("message").contains("`--mutants`"));
        if flags[0] == "--backend" {
            assert_eq!(
                diagnostic["help"],
                "Use `--backend interp` with `--mutants`, or omit `--backend`"
            );
        } else {
            // The combination error must win over an unknown-flag error.
            let message = diagnostic["message"].as_str().expect("message");
            assert!(
                message.contains("`--build`") && message.contains("can't be combined with `--mutants`"),
                "{message}"
            );
        }
        assert_eq!(envelope["notices"], json!([]));
    }
    fs::write(&lock_path, &original).expect("restore current lock");
    let run = velme(
        &dir,
        &[
            "test",
            ADD,
            "--mutants",
            "--locked",
            "--offline",
            "--backend",
            "interp",
            "--json",
        ],
    );
    assert_eq!(run.code, 0, "{}", run.stdout);
    assert_eq!(fs::read(&lock_path).expect("lock"), original);
    fs::remove_file(&lock_path).expect("delete lock");
    let missing_lock = velme(&dir, &["test", ADD, "--mutants", "--json"]);
    assert_eq!(missing_lock.code, 4);
    assert_mutation_goal_failure(&missing_lock, &["VL0702"]);

    let stale = stale("mutants_stale");
    let run = velme(&stale, &["test", ADD, "--mutants", "--json"]);
    assert_eq!(run.code, 4);
    assert_mutation_goal_failure(&run, &["VL0702"]);
    assert!(!lock_path.exists());
    fs::write(&lock_path, original).expect("restore lock");
    let lock = Lock::read(&dir).expect("read lock").expect("lock");
    let artifact = Store::new(&dir).path(lock.entry(ADD, "Add").expect("entry").artifact);
    fs::write(&artifact, "damaged").expect("damage artifact");
    let run = velme(&dir, &["test", ADD, "--mutants", "--json"]);
    assert_eq!(run.code, 4);
    assert_mutation_goal_failure(&run, &["VL0703"]);
    fs::remove_file(artifact).expect("remove artifact");
    let run = velme(&dir, &["test", ADD, "--mutants", "--json"]);
    assert_eq!(run.code, 4);
    assert_mutation_goal_failure(&run, &["VL0701"]);
}

// Goal attribution on failed analyses.
fn assert_mutation_goal_failure(run: &Run, expected: &[&str]) {
    let envelope = json_of(run);
    assert_eq!(envelope["status"], "failed");
    assert_eq!(envelope["diagnostics"], json!([]));
    let results = envelope["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(result["goal"], "Add");
    assert_eq!(result["status"], "failed");
    let codes: Vec<_> = result["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .map(|d| d["code"].as_str().expect("code"))
        .collect();
    assert_eq!(codes, expected);
    assert!(result.get("mutation").is_none());
    assert!(result.get("branch_coverage").is_none());
}

#[test]
fn mutants_missing_lock_is_attributed_to_add() {
    let dir = copy("add", "mutants_missing_lock");
    fs::remove_file(dir.join("velme.lock")).expect("delete lock");
    let run = velme(&dir, &["test", ADD, "--mutants", "--json"]);
    assert_eq!(run.code, 4);
    assert_mutation_goal_failure(&run, &["VL0702"]);
}

#[test]
fn mutants_file_errors_stay_top_level() {
    let dir = copy("add", "mutants_file_errors");
    fs::write(dir.join("velme.lock"), "not a lock").expect("write invalid lock");
    let run = velme(&dir, &["test", ADD, "--mutants", "--json"]);
    let envelope = json_of(&run);
    assert_eq!(run.code, 64);
    assert_eq!(envelope["results"], json!([]));
    assert_eq!(codes(&envelope), ["VL0901"]);
    fs::write(dir.join(ADD), "language: velme/0.3\n@").expect("write invalid source");
    let run = velme(&dir, &["test", ADD, "--mutants", "--json"]);
    let envelope = json_of(&run);
    assert_eq!(run.code, 1);
    assert_eq!(envelope["results"], json!([]));
    let found = codes(&envelope);
    assert!(
        !found.is_empty() && found.iter().all(|code| code.starts_with("VL01")),
        "{found:?}"
    );
}

#[test]
fn mutants_dependency_lock_failure_belongs_to_selected_root_goal() {
    let file = "double_then_add_one.velme";
    let dir = copy("double_then_add_one", "mutants_dependency_lock");
    let lock = Lock::read(&dir).expect("read lock").expect("lock");
    let dependency = lock.entry(file, "Double").expect("dependency").artifact;
    fs::remove_file(Store::new(&dir).path(dependency)).expect("remove dependency artifact");
    let ordinary = velme(&dir, &["test", file, "--goal", "Main", "--locked", "--json"]);
    let mutants = velme(&dir, &["test", file, "--goal", "Main", "--mutants", "--json"]);
    assert_eq!((ordinary.code, mutants.code), (4, 4));
    assert_eq!(json_of(&mutants), json_of(&ordinary));
    assert_eq!(json_of(&mutants)["results"][0]["goal"], "Main");
    assert_eq!(codes(&json_of(&mutants)), ["VL0701"]);
}

#[test]
fn ac_cli_47_mutants_attribute_a_stale_dependency_to_each_selected_root() {
    let dir = copy("add", "mutants_preflight_mixed_failures");
    let file = "mutation.velme";
    let sum = ["sum(range(10000))"; 6].join(" + ");
    let source = format!(
        r#"language: velme/0.3

goal Stale() -> Number:
    plan: "Return the old value."

goal Current() -> Number:
    plan: "Return one."

goal Unrelated() -> Number:
    plan: "Return a separate value."

goal Heavy(ns: List<Number>) -> Number:
    budget cpu=1ms
    call:
        current = Current()
        unused = for n in ns: Stale()
    plan: "Return current."
    check:
        - current == 1 and {sum} > 0
    examples:
        - Heavy([]) == 1

goal Shared() -> Number:
    call:
        heavy = Heavy([])
    plan: "Return heavy."
"#
    );
    let program = program(&source);
    for goal in ["Stale", "Current", "Unrelated", "Heavy", "Shared"] {
        let mut ir =
            serde_json::to_value(wired_goal(&program, goal_id(&program, goal)).expect("IR shell")).expect("JSON");
        ir["body"] = json!({"kind":"literal","type":{"t":"Number"},"value":1});
        install(&dir, file, &program, &ir.to_string());
    }
    let source = source.replace("Return the old value.", "Return a new value.");
    fs::write(dir.join(file), &source).expect("stale source");

    let ordinary = velme(&dir, &["test", file, "--json", "--goal", "Heavy"]);
    let ordinary_json = json_of(&ordinary);
    let ordinary_results = ordinary_json["results"].as_array().expect("ordinary results");
    assert_eq!(ordinary.code, 4, "{ordinary_json}");
    assert_eq!(ordinary_results.len(), 1);
    assert_eq!(ordinary_results[0]["goal"], "Heavy");
    let stale = &ordinary_results[0]["diagnostics"][0];
    assert_eq!(stale["code"], Code::LockStale.as_str());
    let start = stale["span"]["start"].as_u64().expect("span start") as usize;
    let end = stale["span"]["end"].as_u64().expect("span end") as usize;
    assert!(source[start..end].starts_with("goal Stale()"));

    let args = ["test", file, "--mutants", "--json"];
    let all = velme(&dir, &args);
    fs::write(
        dir.join(file),
        source.replace("Return a separate value.", "Return another value."),
    )
    .expect("unrelated stale source");
    let selected = velme(&dir, &[args.as_slice(), &["--goal", "Heavy"]].concat());

    let assert_failure = |run: &Run, exit, expected: &[(&str, &[Code])]| {
        let envelope = json_of(run);
        assert_eq!(run.code, exit, "{envelope}");
        assert_eq!(envelope["diagnostics"], json!([]));
        let results = envelope["results"].as_array().expect("results");
        assert_eq!(results.len(), expected.len(), "{envelope}");
        for (result, &(goal, codes)) in results.iter().zip(expected) {
            assert_eq!(result["goal"], goal, "{envelope}");
            assert_eq!(result["status"], "failed");
            let diagnostics = result["diagnostics"].as_array().expect("goal diagnostics");
            assert_eq!(diagnostics.len(), codes.len(), "{result}");
            for (diagnostic, code) in diagnostics.iter().zip(codes) {
                assert_eq!(diagnostic["code"], code.as_str());
                if *code == Code::LockStale {
                    assert_eq!(diagnostic, stale);
                }
            }
            assert!(result.get("mutation").is_none());
            assert!(result.get("branch_coverage").is_none());
        }
    };
    assert_failure(&selected, 4, &[("Heavy", &[Code::LockStale, Code::BudgetExceeded])]);
    assert_failure(
        &all,
        4,
        &[
            ("Stale", &[Code::LockStale]),
            ("Heavy", &[Code::LockStale, Code::BudgetExceeded]),
            ("Shared", &[Code::LockStale]),
        ],
    );
    let current = velme(&dir, &[args.as_slice(), &["--goal", "Current"]].concat());
    assert_failure(&current, 3, &[("Heavy", &[Code::BudgetExceeded])]);
}

fn assert_report_paths(dir: &Path, result: &Value) {
    let mutation = &result["mutation"];
    let hash: Fingerprint = mutation["artifact_hash"]
        .as_str()
        .expect("artifact hash")
        .parse()
        .expect("fingerprint");
    let artifact: Value = serde_json::from_str(&read(&Store::new(dir).path(hash))).expect("original artifact");
    let paths = ["survivors", "untested", "caught_by_contract", "stopped_by_runtime"]
        .into_iter()
        .flat_map(|field| mutation[field].as_array().expect("candidate list"))
        .chain(result["branch_coverage"]["sites"].as_array().expect("coverage sites"));
    for entry in paths {
        let path = entry["path"].as_str().expect("report path");
        assert!(artifact["ir"].pointer(path).is_some(), "{hash}: {path}");
    }
}

#[test]
fn ac_cli_46_mutants_reports_and_paths_in_human_and_json() {
    let dir = repo("examples/beginner");
    let args = ["test", ADD, "--goal", "Add", "--mutants", "--offline"];
    let single = velme(&dir, &[args.as_slice(), &["--json"]].concat());
    assert_eq!((single.code, single.stderr.as_str()), (0, ""));
    let envelope = json_of(&single);
    velme_test_support::schema::assert_cli_envelope(&envelope);
    let result = &envelope["results"][0];
    assert_report_paths(&dir, result);
    let mutation = &result["mutation"];
    assert_eq!(mutation["language_version"], "0.3");
    assert_eq!(mutation["examples"], 3);
    assert_eq!(mutation["generated_inputs"], 61);
    assert_eq!(
        result["branch_coverage"],
        json!({"covered": 0, "total": 0, "sites": []})
    );
    assert_eq!(envelope["notices"], json!([]));
    assert_eq!(
        mutation["caught_by_contract"],
        json!([{"path":"/body", "operator":"binary.add_to_sub", "code":"VL0501",
            "case":{"kind":"example", "index":0}}])
    );
    let human = velme(&dir, &[args.as_slice(), &["--jobs", "1"]].concat());
    let quiet = velme(&dir, &[args.as_slice(), &["--jobs", "1", "-q"]].concat());
    assert_eq!((human.code, quiet.code), (0, 0));
    assert_eq!(human.stdout, quiet.stdout);
    assert!(human.stdout.contains("no IR body branches"));
    insta::assert_snapshot!("mutants_add", human.stdout);

    let ordinary = velme(&dir, &["test", ADD, "--goal", "Add"]);
    assert_eq!((ordinary.code, ordinary.stderr.as_str()), (0, ""));
    assert_eq!(ordinary.stdout, "Add  ✓ 3 examples, 61 generated inputs\n");
    let ordinary = velme(&dir, &["test", ADD, "--goal", "Add", "--json"]);
    let result = &json_of(&ordinary)["results"][0];
    assert_eq!(result["trust"]["examples_rerun"], true);
    assert_eq!(
        result,
        &json!({"goal": "Add", "status": "ok", "diagnostics": [], "weak_checks": [], "trust":result["trust"]})
    );
    assert_survivor_and_uncovered_branch_output();
    assert_runtime_stop_and_omissions_output();
}

fn assert_survivor_and_uncovered_branch_output() {
    let dir = broken_at("mutants_unreached_branch", 999_999_999);
    let args = ["test", ADD, "--mutants"];
    let run = velme(&dir, &[args.as_slice(), &["--json"]].concat());
    assert_eq!(run.code, 0, "{}", run.stdout);
    let envelope = json_of(&run);
    velme_test_support::schema::assert_cli_envelope(&envelope);
    let result = &envelope["results"][0];
    assert!(
        !result["mutation"]["survivors"]
            .as_array()
            .expect("survivors")
            .is_empty()
    );
    assert_eq!(
        result["branch_coverage"],
        json!({"covered":1, "total":2, "sites":[{"path":"/body", "kind":"if", "covered":["else"]}]})
    );
    let run = velme(&dir, &args);
    assert_eq!(run.code, 0);
    assert!(
        run.stdout
            .contains("Branch coverage: 1/2 outcomes\n    /body (missing then)")
    );
    assert!(run.stdout.contains("/body/then"));
    assert_report_paths(&dir, result);
    let quiet = velme(&dir, &[args.as_slice(), &["-q"]].concat());
    assert_eq!(quiet.stdout, run.stdout);
}

fn assert_runtime_stop_and_omissions_output() {
    let dir = copy("add", "mutants_stop_and_omissions");
    let file = "mutation.velme";
    let source = r#"language: velme/0.3

goal Read(n: Number) -> Text?:
    effects read
    plan: "Read a."
    examples:
        - Read(1) == "one" given:
            read_text("a") == "one"
        - Read(1) == "two" given:
            read_text("a") == "two"
            read_text("b") == "different"

goal Numbers() -> List<Number>:
    plan: "Return numbers."
"#;
    fs::write(dir.join(file), source).expect("source");
    let program = program(source);
    let effect =
        |path| json!({"kind":"effect","op":"read_text","args":[{"kind":"literal","type":{"t":"Text"},"value":path}]});
    let read = json!({"kind":"if","cond":{"kind":"literal","type":{"t":"Boolean"},"value":true},
        "then":effect("a"),"else":effect("b")});
    let numbers = json!({"kind":"list","of":{"t":"Number"},"items":vec![json!({
        "kind":"literal","type":{"t":"Number"},"value":0
    }); 65]});
    for (name, body) in [("Read", read), ("Numbers", numbers)] {
        let mut ir =
            serde_json::to_value(wired_goal(&program, goal_id(&program, name)).expect("IR shell")).expect("JSON");
        ir["body"] = body;
        install(&dir, file, &program, &ir.to_string());
    }

    let args = ["test", file, "--mutants"];
    let human = velme(&dir, &args);
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert!(
        human.stdout.contains("Stopped during execution: 2 [VL0505]"),
        "{}",
        human.stdout
    );
    assert!(human.stdout.contains("Mutations omitted: 1"), "{}", human.stdout);
    let quiet = velme(&dir, &[args.as_slice(), &["-q"]].concat());
    assert_eq!(quiet.stdout, human.stdout);
    let json = velme(&dir, &[args.as_slice(), &["--json"]].concat());
    assert_eq!(json.code, 0, "{}", json.stdout);
    let envelope = json_of(&json);
    velme_test_support::schema::assert_cli_envelope(&envelope);
    for result in envelope["results"].as_array().expect("results") {
        assert_report_paths(&dir, result);
    }
}

#[test]
fn mutants_failing_baseline_is_attributed_to_add_without_reports() {
    let args = ["test", ADD, "--mutants"];
    let dir = broken("mutants_failing_baseline");
    let run = velme(&dir, &[args.as_slice(), &["--json"]].concat());
    assert_eq!(run.code, 3, "{}", run.stdout);
    assert_mutation_goal_failure(&run, &["VL0502", "VL0501"]);
}

#[test]
fn mutants_reports_all_selected_goals_in_source_order() {
    let dir = repo("examples/beginner");
    let run = velme(
        &dir,
        &["test", "double_then_add_one.velme", "--mutants", "--offline", "--json"],
    );
    assert_eq!(run.code, 0, "{}", run.stdout);
    let envelope = json_of(&run);
    velme_test_support::schema::assert_cli_envelope(&envelope);
    let results = envelope["results"].as_array().expect("goal results");
    let goals: Vec<_> = results
        .iter()
        .map(|result| result["goal"].as_str().expect("goal name"))
        .collect();
    assert_eq!(goals, ["Double", "AddOne", "Main"]);
    assert!(results.iter().all(|result| result.get("mutation").is_some()));
}

#[test]
fn mutants_usage_and_verbose_load_and_test_timings() {
    let dir = repo("examples/beginner");
    let usage = velme(&dir, &[]);
    assert!(
        usage
            .stderr
            .lines()
            .any(|line| line.contains("velme test FILE --mutants [--backend interp] [--goal G]"))
    );
    let args = ["test", ADD, "--goal", "Add", "--mutants", "--json"];
    let ordinary = velme(&dir, &args);
    let verbose = velme(&dir, &[args.as_slice(), &["-v"]].concat());
    assert_eq!(verbose.code, 0);
    assert_eq!(verbose.stdout, ordinary.stdout);
    let phases: Vec<_> = verbose
        .stderr
        .lines()
        .filter_map(|line| {
            line.strip_prefix("timing: ")
                .and_then(|timing| timing.split_once(' '))
                .map(|(phase, _)| phase)
        })
        .collect();
    assert_eq!(phases, ["parse", "check", "load", "test"]);
}

// ---- --locked ----

/// `velme run --locked` with a current lock runs, offline too, and changes nothing (AC-CLI-02).
#[test]
fn ac_cli_02_run_locked_with_a_current_lock_needs_no_provider() {
    let dir = copy("add", "current");
    let before = tree(&dir);
    for flags in [&["--locked"][..], &["--locked", "--offline"], &["--offline"]] {
        let mut args = vec!["run", ADD, "--goal", "Add", "--arg", "a=2", "--arg", "b=3"];
        args.extend(flags);
        let run = velme(&dir, &args);
        assert_eq!((run.code, run.stderr.as_str()), (0, ""), "{flags:?}");
        assert!(run.stdout.trim_end().ends_with('5'), "{}", run.stdout);
    }
    assert_eq!(tree(&dir), before);
}

/// `velme run --locked` with a stale entry exits 4 with `VL0702` naming the goal, and leaves the lock alone (AC-CLI-03).
#[test]
fn ac_cli_03_run_locked_with_a_stale_entry_exits_4_and_leaves_the_lock_unchanged() {
    let dir = stale("run_stale");
    let before = tree(&dir);
    let run = velme(
        &dir,
        &["run", ADD, "--goal", "Add", "--arg", "a=1", "--arg", "b=2", "--locked"],
    );
    assert_eq!(run.code, 4, "{}", run.stderr);
    assert!(
        run.stderr
            .contains("`Add` changed since it was last built — run `velme build`.  [VL0702]"),
        "{}",
        run.stderr
    );
    assert_eq!(tree(&dir), before);
}

/// Input and lock problems are reported together, and the usage error decides the exit code (AC-CLI-13, R-CLI-16).
#[test]
fn ac_cli_13_run_reports_input_and_lock_problems_together() {
    let dir = stale("both_problems");
    let bad = dir.join("input.json");
    fs::write(&bad, r#"{"a": "one", "b": 2}"#).expect("input");
    let run = velme(
        &dir,
        &["run", ADD, "--goal", "Add", "--input", "input.json", "--locked"],
    );
    assert_eq!(run.code, 64, "{}", run.stderr);
    assert!(run.stderr.contains("[VL0902]"), "{}", run.stderr);
    assert!(run.stderr.contains("[VL0702]"), "{}", run.stderr);
    let run = velme(
        &dir,
        &[
            "run",
            ADD,
            "--goal",
            "Add",
            "--input",
            "input.json",
            "--locked",
            "--json",
        ],
    );
    assert_eq!(run.code, 64);
    let envelope = json_of(&run);
    let mut found = codes(&envelope);
    found.sort();
    assert_eq!(found, ["VL0702", "VL0902"]);
}

/// `--locked` on `build` re-verifies every lock hit with no provider: a hash-consistent artifact that fails an example
/// is `VL0702` with that cause, and the lock and the store are unchanged (AC-CLI-18, AC-ART-11).
#[test]
fn ac_cli_18_build_locked_reverifies_and_writes_nothing() {
    let dir = broken("build_locked");
    let before = tree(&dir);
    let run = velme(&dir, &["build", ADD, "--locked"]);
    assert_eq!(run.code, 4, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stderr
            .contains("`Add` no longer passes its examples — run `velme build`.  [VL0702]"),
        "{}",
        run.stderr
    );
    assert!(run.stdout.contains("Add  ✗"), "{}", run.stdout);
    assert_eq!(tree(&dir), before);
    // A source that no longer declares a goal leaves the lock entry it had alone, and is no error.
    let fine = copy("add", "build_locked_ok");
    let mut lock = Lock::read(&fine).expect("lock").expect("a lock");
    let entry = lock.entry(ADD, "Add").expect("an entry").clone();
    lock.insert(velme_runtime::Entry {
        name: "Gone".to_owned(),
        ..entry
    });
    lock.write(&fine).expect("lock written");
    let before = tree(&fine);
    let run = velme(&fine, &["build", ADD, "--locked"]);
    assert_eq!((run.code, run.stderr.as_str()), (0, ""), "{}", run.stdout);
    assert!(run.stdout.contains("Add  ✓ up to date"), "{}", run.stdout);
    assert_eq!(tree(&fine), before);
}

/// `velme test --locked` fails on an example the artifact breaks, though the file is hash-consistent; `velme run` with
/// the same artifact doesn't notice, having no example to run (AC-ART-11, D-46). One broken only for an input no example
/// names is found by the generated inputs the same `velme test --locked` runs after the examples.
#[test]
fn p9d3_r1_f6_f7_f8_failed_verification_and_bad_input_keep_manifest() {
    let dir = broken("trust_failures");
    for args in [
        vec!["test", ADD, "--goal", "Add", "--mutants", "--json"],
        vec!["build", ADD, "--locked", "--json"],
        vec![
            "run",
            ADD,
            "--goal",
            "Add",
            "--arg",
            "a=\"bad\"",
            "--arg",
            "b=3",
            "--json",
        ],
    ] {
        let run = velme(&dir, &args);
        assert_ne!(run.code, 0);
        let doc = json_of(&run);
        let trust = &doc["results"][0]["trust"];
        assert_eq!(trust["examples_rerun"], args[0] != "run", "{doc}");
        assert!(trust["compiler_version"].is_string(), "{doc}");
        assert_eq!(trust["validation_cached"], false);
    }
}

#[test]
fn ac_art_11_test_locked_finds_the_broken_example_and_run_does_not() {
    let dir = broken("art_11");
    let test = velme(&dir, &["test", ADD, "--locked"]);
    assert_eq!(test.code, 3, "{}{}", test.stdout, test.stderr);
    assert!(test.stderr.contains("[VL0502]"), "{}", test.stderr);
    assert!(test.stderr.contains("Add(2, 3)"), "{}", test.stderr);
    let run = velme(
        &dir,
        &["run", ADD, "--goal", "Add", "--arg", "a=1", "--arg", "b=2", "--locked"],
    );
    assert_eq!((run.code, run.stderr.as_str()), (0, ""), "{}", run.stdout);
    assert!(run.stdout.trim_end().ends_with('3'), "{}", run.stdout);

    let dir = broken_at("art_11_generated", 1_000_000);
    let test = velme(&dir, &["test", ADD, "--locked"]);
    assert_eq!(test.code, 3, "{}{}", test.stdout, test.stderr);
    assert!(
        test.stderr.contains("[VL0501]") && !test.stderr.contains("[VL0502]"),
        "{}",
        test.stderr
    );
    let run = velme(
        &dir,
        &[
            "run",
            ADD,
            "--goal",
            "Add",
            "--arg",
            "a=1000000",
            "--arg",
            "b=2",
            "--locked",
        ],
    );
    assert_eq!(
        run.code, 3,
        "the run's own checks see it, but only for this input: {}",
        run.stderr
    );
}

/// A locked goal that fails at run time on a generated input is reported by `velme test` as that failure, with its own code
/// and exit, not as `VL0503`, which is a build's (D-107).
#[test]
fn a_runtime_failure_on_a_generated_input_keeps_its_own_code_in_test() {
    let number = json!({"t": "Number"});
    let input = |name: &str| json!({"kind": "input", "name": name});
    let sum = json!({"kind": "binary", "op": "add", "left": input("a"), "right": input("b")});
    let zero = json!({"kind": "literal", "type": number, "value": 0});
    let divide = json!({"kind": "binary", "op": "div", "left": sum, "right": zero});
    let dir = broken_with("test_runtime_failure", 1_000_000, divide);
    let test = velme(&dir, &["test", ADD, "--locked", "--json"]);
    assert_eq!(test.code, 3, "{}{}", test.stdout, test.stderr);
    let envelope = json_of(&test);
    let found = codes(&envelope);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        !["VL0503", "VL0501", "VL0502"].contains(&found[0].as_str()),
        "{found:?}"
    );
    assert!(
        envelope["results"][0]["diagnostics"][0]["notes"]
            .to_string()
            .contains("input:"),
        "{envelope}"
    );
}

/// `--build` with `--locked` is a usage error, `VL0902` and exit 64, and nothing is built or run (AC-CLI-11, R-CLI-14).
#[test]
fn ac_cli_11_build_with_locked_is_a_usage_error() {
    let dir = stale("build_locked_flags");
    let before = tree(&dir);
    let run = velme(
        &dir,
        &[
            "run", ADD, "--goal", "Add", "--build", "--locked", "--arg", "a=1", "--arg", "b=2",
        ],
    );
    assert_eq!(run.code, 64, "{}", run.stderr);
    assert_eq!(run.stdout, "");
    assert!(run.stderr.contains("[VL0902]"), "{}", run.stderr);
    let run = velme(&dir, &["test", ADD, "--locked", "--build", "--json"]);
    assert_eq!(run.code, 64);
    let envelope = json_of(&run);
    assert_eq!(envelope["status"], "failed");
    assert_eq!(envelope["diagnostics"][0]["code"], "VL0902");
    assert_eq!(tree(&dir), before);
}

// ---- --offline ----

/// `--offline` with a goal that isn't fresh in the lock is `VL0404` in the offline wording for every provider, with no
/// contact and no notice, and adding `--locked` makes it `VL0702`. None of the providers is set up here, so one that was
/// constructed would say `VL0405` or `VL0902` instead (AC-CLI-19, AC-SYNTH-08, R-CLI-05).
#[test]
fn ac_cli_19_offline_build_with_a_stale_goal_is_vl0404_for_every_provider() {
    let dir = stale("offline");
    let before = tree(&dir);
    // A service that would see any contact, whichever way a provider is built: nothing may reach it.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    listener.set_nonblocking(true).expect("non-blocking");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    for flag in ["--offline", "--locked"] {
        let run = velme(
            &dir,
            &["build", ADD, flag, "--provider", "external", "--external-url", &url],
        );
        assert_eq!(
            run.code,
            if flag == "--locked" { 4 } else { 2 },
            "{flag}: {}",
            run.stderr
        );
        assert_eq!(
            listener.accept().map(|_| ()).map_err(|e| e.kind()),
            Err(std::io::ErrorKind::WouldBlock),
            "{flag} contacted the service"
        );
    }
    let providers = [
        vec!["--provider", "anthropic"],
        vec!["--provider", "ollama", "--model", "llama3"],
        vec!["--provider", "external", "--external-url", "http://127.0.0.1:9"],
        vec!["--provider", "replay"],
        vec!["--provider", "scripted"],
        vec![],
    ];
    for provider in providers {
        let mut args = vec!["build", ADD, "--offline"];
        args.extend(&provider);
        let run = velme(&dir, &args);
        assert_eq!(run.code, 2, "{provider:?}: {}{}", run.stdout, run.stderr);
        assert!(
            run.stderr
                .contains("`Add` needs building, and `--offline` is on.  [VL0404]"),
            "{provider:?}: {}",
            run.stderr
        );
        assert!(!run.stderr.contains("Sending"), "{provider:?}: {}", run.stderr);
        assert!(run.stdout.contains("0 provider calls"), "{}", run.stdout);
        args.push("--locked");
        let run = velme(&dir, &args);
        assert_eq!(run.code, 4, "{provider:?}: {}{}", run.stdout, run.stderr);
        assert!(run.stderr.contains("[VL0702]"), "{provider:?}: {}", run.stderr);
        assert!(!run.stderr.contains("VL0404"), "{provider:?}: {}", run.stderr);
    }
    assert_eq!(tree(&dir), before);
    // A current lock builds offline, and that is not a change.
    let fresh = copy("add", "offline_fresh");
    let before = tree(&fresh);
    let run = velme(&fresh, &["build", ADD, "--offline", "--provider", "scripted"]);
    assert_eq!((run.code, run.stderr.as_str()), (0, ""), "{}", run.stdout);
    assert!(run.stdout.contains("Add  ✓ up to date"), "{}", run.stdout);
    assert_eq!(tree(&fresh), before);
}

// ---- velme artifact ----

/// `velme artifact` prints the hash, the manifest lines and the pretty IR; `--json` gives `{artifact, manifest, ir}`
/// (AC-CLI-20, R-CLI-22).
#[test]
fn ac_cli_20_artifact_shows_hash_manifest_and_ir() {
    let dir = copy("add", "artifact");
    let before = tree(&dir);
    let run = velme(&dir, &["artifact", ADD, "--goal", "Add"]);
    assert_eq!((run.code, run.stderr.as_str()), (0, ""));
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    let hash = lock.entry(ADD, "Add").expect("an entry").artifact.to_string();
    assert_eq!(run.stdout.lines().next(), Some(hash.as_str()));
    let (head, ir) = run.stdout.split_once("\n\n").expect("a blank line before the IR");
    insta::assert_snapshot!("artifact_add_text", head);
    let ir: Value = serde_json::from_str(ir).expect("the IR is JSON");
    assert_eq!(ir["goal"], "Add");
    assert!(ir["body"].is_object());
    assert!(run.stdout.contains("\n  \"ir_version\""), "{}", run.stdout);

    let run = velme(&dir, &["artifact", ADD, "--goal", "Add", "--json"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let envelope = json_of(&run);
    // The artifact sits beside `result`, which a goal's value alone fills (D-111).
    velme_test_support::schema::assert_cli_envelope(&envelope);
    assert!(envelope["results"][0].get("result").is_none(), "{envelope}");
    let result = &envelope["results"][0]["artifact"];
    assert_eq!(result["artifact"], hash.as_str());
    assert_eq!(result["ir"], ir);
    // Every manifest field is on a line of its own in the text.
    let manifest = result["manifest"].as_object().expect("a manifest");
    for key in manifest.keys() {
        assert!(
            head.lines().any(|l| l.starts_with(&format!("{key}: "))),
            "{key}: {head}"
        );
    }
    assert_eq!(head.lines().count(), manifest.len() + 1);
    assert_eq!(tree(&dir), before);
}

/// A stale entry, a missing file and a damaged file fail as they do for `velme run`: `VL0702`, `VL0701` and `VL0703`,
/// and no artifact is shown (AC-CLI-20, R-CLI-22).
#[test]
fn ac_cli_20_artifact_fails_with_the_codes_of_run() {
    let cases = [("stale", "VL0702"), ("missing", "VL0701"), ("damaged", "VL0703")];
    for (case, code) in cases {
        let dir = if case == "stale" {
            stale("artifact_stale")
        } else {
            copy("add", &format!("artifact_{case}"))
        };
        let lock = Lock::read(&dir).expect("lock").expect("a lock");
        let file = Store::new(&dir).path(lock.entry(ADD, "Add").expect("an entry").artifact);
        match case {
            "missing" => fs::remove_file(&file).expect("removed"),
            "damaged" => {
                let mut bytes = fs::read(&file).expect("artifact");
                bytes.push(b' ');
                fs::write(&file, bytes).expect("damaged");
            }
            _ => {}
        }
        let run = velme(&dir, &["artifact", ADD, "--goal", "Add"]);
        assert_eq!((run.code, run.stdout.as_str()), (4, ""), "{case}: {}", run.stderr);
        assert!(run.stderr.contains(&format!("[{code}]")), "{case}: {}", run.stderr);
        let run = velme(&dir, &["run", ADD, "--goal", "Add", "--arg", "a=1", "--arg", "b=2"]);
        assert!(run.stderr.contains(&format!("[{code}]")), "{case}: {}", run.stderr);
    }
    let dir = copy("add", "artifact_unknown");
    let run = velme(&dir, &["artifact", ADD, "--goal", "Nope"]);
    assert_eq!(run.code, 64, "{}", run.stderr);
}

// ---- AC-ART-07 ----

/// The trace of a built fixture project, run locked and offline from another directory, is the golden trace with its
/// durations left out. The fixture is committed and the test runs on every OS of the CI matrix, which is how a clone on
/// another OS gives the same result and trace (AC-ART-07, AC-RDM-09, D-107).
#[test]
fn ac_art_07_a_committed_built_project_runs_locked_and_offline_to_the_golden_trace() {
    let file = repo("tests/fixtures/run/level_summary/level_summary.velme");
    let file = file.to_str().expect("UTF-8 path");
    let elsewhere = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let level = r#"level={"enemy_count":7,"treasure_count":3,"base_score":120}"#;
    let args = [
        "trace",
        file,
        "--goal",
        "CreateLevelSummary",
        "--arg",
        level,
        "--jobs",
        "4",
        "--json",
    ];
    let plain = velme(elsewhere, &args);
    let mut offline = args.to_vec();
    offline.extend(["--locked", "--offline"]);
    let run = velme(elsewhere, &offline);
    assert_eq!((run.code, run.stderr.as_str()), (0, ""), "{}", run.stdout);
    // The timing lines are the only ones that differ from run to run.
    let timing = ["\"start_us\"", "\"end_us\"", "\"duration_us\""];
    let printed = |run: &Run| -> String {
        run.stdout
            .lines()
            .filter(|line| !timing.iter().any(|key| line.trim_start().starts_with(key)))
            .map(|line| format!("{line}\n"))
            .collect()
    };
    assert_eq!(printed(&run), printed(&plain));
    insta::assert_snapshot!("ac_art_07_golden_trace", printed(&run));
    // The fixture is a whole project: every goal of the file has a lock entry.
    let goals = program(&read(&repo("tests/fixtures/run/level_summary/level_summary.velme")))
        .goals
        .len();
    let lock = Lock::read(&repo("tests/fixtures/run/level_summary"))
        .expect("lock")
        .expect("a lock");
    assert_eq!(lock.entries().len(), goals);
    let built = velme(elsewhere, &["build", file, "--locked", "--offline"]);
    assert_eq!((built.code, built.stderr.as_str()), (0, ""), "{}", built.stdout);
    assert!(
        built.stdout.contains(&format!(
            "0 provider calls, 0 tokens in, 0 out; {goals} goals up to date"
        )),
        "{}",
        built.stdout
    );
}

/// `--offline` and `--locked` construct no provider but still check the provider name and the flag values, with the
/// `VL0902` a build gives, and never read a key (R-CLI-21).
#[test]
fn offline_and_locked_still_reject_a_bad_provider_name_or_url() {
    let dir = copy("add", "bad_flags");
    for flag in ["--offline", "--locked"] {
        let run = velme(&dir, &["build", ADD, flag, "--provider", "bogus"]);
        assert_eq!(run.code, 64, "{flag}: {}", run.stderr);
        assert!(
            run.stderr.contains("I don't know a provider called `bogus`.  [VL0902]"),
            "{}",
            run.stderr
        );
        let run = velme(&dir, &["build", ADD, flag, "--external-url", "ftp://x", "--json"]);
        assert_eq!(run.code, 64, "{flag}: {}", run.stderr);
        assert_eq!(json_of(&run)["diagnostics"][0]["code"], "VL0902");
    }
}

/// Under `--offline` a lock hit that fails re-verification keeps its entry: nothing was re-synthesized, so nothing is
/// dropped or written (D-100, D-106).
#[test]
fn an_offline_build_keeps_the_entry_of_a_lock_hit_that_fails_verification() {
    let dir = broken("offline_broken");
    let before = tree(&dir);
    let run = velme(&dir, &["build", ADD, "--offline"]);
    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    assert!(run.stderr.contains("[VL0404]"), "{}", run.stderr);
    assert_eq!(tree(&dir), before);
}

/// The IR of `velme artifact` stays JSON when a text literal holds characters R-CLI-17 makes visible (R-CLI-22).
#[test]
fn artifact_text_keeps_the_ir_parseable_with_unsafe_characters() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("locked")
        .join("unsafe_literal");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch directory");
    let source = "language: velme/0.3\n\ngoal Greet(n: Number) -> Text:\n    plan: \"Greet.\"\n";
    fs::write(dir.join("greet.velme"), source).expect("source");
    let text = "a\u{7f}b\u{202e}c\u{2028}d";
    let ir = json!({
        "effects": [], "ir_version": "0.4", "builtins_version": "0.4", "goal": "Greet", "types": {},
        "domains": {}, "inputs": [["n", {"t": "Number"}]], "output": {"t": "Text"},
        "body": {"kind": "literal", "type": {"t": "Text"}, "value": text}
    });
    install(&dir, "greet.velme", &program(source), &ir.to_string());
    let run = velme(&dir, &["artifact", "greet.velme", "--goal", "Greet"]);
    assert_eq!((run.code, run.stderr.as_str()), (0, ""));
    assert!(
        !run.stdout.contains(['\u{7f}', '\u{202e}', '\u{2028}']),
        "{}",
        run.stdout
    );
    let (_, ir) = run.stdout.split_once("\n\n").expect("a blank line before the IR");
    let ir: Value = serde_json::from_str(ir).expect("the IR is still JSON");
    assert_eq!(ir["body"]["value"], text);
}

/// AC-ART-15: A 0.1 lock is stale under 0.2, is never silently upgraded by run, and after the coordinated fixture
/// re-bless two unchanged builds reuse the same keys and pins without provider calls (R-ART-27).
// Finding 2: use the real pre-bump 0.1 fixture lock from HEAD (key b3:23cffe…, artifact b3:27e0d3…),
// not a fabricated key; assert the VL0702 output names the language version as the stale reason; also assert
// the committed fixture tree is unchanged after build 1, not only build 1 vs build 2.
#[test]
fn ac_art_15_old_lock_is_stale_under_0_2_and_never_silently_upgraded_by_run() {
    let dir = copy("add", "ac_art_15");
    let old_lock_text = "\
# Generated by `velme build`. Commit this file. Do not edit by hand.
version  = 1
language = \"0.1\"

[[goal]]
file          = \"add.velme\"
name          = \"Add\"
signature     = \"b3:678ccec2a045f67022d91f8236b3d8f802baa08611aa6ea6caed4c95f35e97e7\"
contract_key  = \"b3:23cffede3a021067e8a31c602953bb9b15f965876a507b3480749ff6b6ca0ffd\"
artifact      = \"b3:27e0d330aefe3e5ed537d0a7d8eccbcf64b0801b3617d50c649e3dab31887374\"
";
    let old_art_text = "\
{\"ir\":{\"body\":{\"kind\":\"binary\",\"left\":{\"kind\":\"input\",\"name\":\"a\"},\"op\":\"add\",\"right\":{\"kind\":\"input\",\"name\":\"b\"}},\"builtins_version\":\"0.1\",\"goal\":\"Add\",\"inputs\":[[\"a\",{\"t\":\"Number\"}],[\"b\",{\"t\":\"Number\"}]],\"ir_version\":\"0.1\",\"output\":{\"t\":\"Number\"},\"types\":{}},\"manifest\":{\"backend\":\"velme-test-support\",\"builtins_version\":\"0.1\",\"children\":[],\"compiler_version\":\"0.1.0-alpha.1\",\"contract_key\":\"b3:23cffede3a021067e8a31c602953bb9b15f965876a507b3480749ff6b6ca0ffd\",\"format\":\"velme-artifact/1\",\"goal\":\"Add\",\"ir_version\":\"0.1\",\"kind\":\"leaf\",\"language_version\":\"0.1\",\"model_version\":\"velme-test-support@hand-written\",\"prompt_version\":\"hand-written\",\"provider\":\"external\",\"signature\":\"b3:678ccec2a045f67022d91f8236b3d8f802baa08611aa6ea6caed4c95f35e97e7\",\"synthesis_key\":\"b3:378f333d30433132a454d0cd8f5960a53163143fa8b683f99367bc8db18fc78e\",\"verification\":{\"examples\":0,\"generated_inputs\":0,\"input_set\":\"b3:d53d18c23212ea7b6300594bb89bce60218f6eff2b9d628b8cc42d3e79bbd5ab\",\"max_fuel_observed\":0}}}\
";
    fs::write(dir.join("velme.lock"), old_lock_text).expect("write old lock");
    let store = Store::new(&dir);
    let old_art_id: Fingerprint = "b3:27e0d330aefe3e5ed537d0a7d8eccbcf64b0801b3617d50c649e3dab31887374"
        .parse()
        .expect("fingerprint");
    fs::write(store.path(old_art_id), old_art_text).expect("write old artifact");

    let before = tree(&dir);
    // velme run on a stale 0.1 lock without --build fails with VL0702 and never silently upgrades the lock
    let run = velme(&dir, &["run", ADD, "--goal", "Add", "--arg", "a=1", "--arg", "b=2"]);
    assert_eq!(run.code, 4, "{}", run.stderr);
    assert!(run.stderr.contains("[VL0702]"), "{}", run.stderr);
    assert!(
        run.stderr.contains("built for language 0.1, the file says 0.3"),
        "stderr should name the language version change as the stale reason: {}",
        run.stderr
    );
    assert_eq!(tree(&dir), before, "lock is never silently upgraded by run");

    // Two unchanged builds of a blessed project reuse the same keys and pins without provider calls
    let committed_tree = tree(&repo("tests/fixtures/run/add"));
    let fresh = copy("add", "ac_art_15_rebuild");
    let first = velme(&fresh, &["build", ADD, "--offline"]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    let tree_first = tree(&fresh);
    assert_eq!(
        tree_first, committed_tree,
        "committed fixture tree is unchanged after build 1"
    );
    let second = velme(&fresh, &["build", ADD, "--offline"]);
    assert_eq!(second.code, 0, "{}", second.stderr);
    let tree_second = tree(&fresh);
    assert_eq!(tree_first, tree_second, "unchanged build reuses same keys and pins");
}

/// AC-ART-22: A `0.2` lock is stale under `0.3` and is never silently upgraded by run; after the coordinated fixture
/// re-bless two unchanged builds reuse the same keys and pins without provider calls (R-ART-27).
#[test]
fn ac_art_22_old_lock_is_stale_under_0_3_and_never_silently_upgraded_by_run() {
    let dir = copy("add", "ac_art_22");
    let old_lock_text = "\
# Generated by `velme build`. Commit this file. Do not edit by hand.
version  = 1
language = \"0.2\"

[[goal]]
file          = \"add.velme\"
name          = \"Add\"
signature     = \"b3:678ccec2a045f67022d91f8236b3d8f802baa08611aa6ea6caed4c95f35e97e7\"
contract_key  = \"b3:c7fec6870aac84288c2a623ea77b3889fd0870624664e9fcd8ac147166041086\"
artifact      = \"b3:7b756ed60601cf9dcce52d56990bd5a94c9f2b926cf64629d44fa1d53617231a\"
";
    let old_art_text = "\
{\"ir\":{\"body\":{\"kind\":\"binary\",\"left\":{\"kind\":\"input\",\"name\":\"a\"},\"op\":\"add\",\"right\":{\"kind\":\"input\",\"name\":\"b\"}},\"builtins_version\":\"0.2\",\"domains\":{},\"goal\":\"Add\",\"inputs\":[[\"a\",{\"t\":\"Number\"}],[\"b\",{\"t\":\"Number\"}]],\"ir_version\":\"0.2\",\"output\":{\"t\":\"Number\"},\"types\":{}},\"manifest\":{\"backend\":\"velme-test-support\",\"builtins_version\":\"0.2\",\"children\":[],\"compiler_version\":\"0.2.0-alpha.1\",\"contract_key\":\"b3:c7fec6870aac84288c2a623ea77b3889fd0870624664e9fcd8ac147166041086\",\"format\":\"velme-artifact/1\",\"goal\":\"Add\",\"ir_version\":\"0.2\",\"kind\":\"leaf\",\"language_version\":\"0.2\",\"model_version\":\"velme-test-support@hand-written\",\"prompt_version\":\"hand-written\",\"provider\":\"external\",\"signature\":\"b3:678ccec2a045f67022d91f8236b3d8f802baa08611aa6ea6caed4c95f35e97e7\",\"synthesis_key\":\"b3:09fb54b7cd0ae18fbb42605c6fd9a8ce4ed0d17ad469c9a48d40ac1aa9ec46f5\",\"verification\":{\"examples\":0,\"generated_inputs\":0,\"input_set\":\"b3:d53d18c23212ea7b6300594bb89bce60218f6eff2b9d628b8cc42d3e79bbd5ab\",\"max_fuel_observed\":0}}}\
";
    fs::write(dir.join("velme.lock"), old_lock_text).expect("write old lock");
    let store = Store::new(&dir);
    let old_art_id: Fingerprint = "b3:7b756ed60601cf9dcce52d56990bd5a94c9f2b926cf64629d44fa1d53617231a"
        .parse()
        .expect("fingerprint");
    fs::write(store.path(old_art_id), old_art_text).expect("write old artifact");

    let before = tree(&dir);
    // velme run on a stale 0.2 lock without --build fails with VL0702 and never silently upgrades the lock
    let run = velme(&dir, &["run", ADD, "--goal", "Add", "--arg", "a=1", "--arg", "b=2"]);
    assert_eq!(run.code, 4, "{}", run.stderr);
    assert!(run.stderr.contains("[VL0702]"), "{}", run.stderr);
    assert!(
        run.stderr.contains("built for language 0.2, the file says 0.3"),
        "stderr should name the language version change as the stale reason: {}",
        run.stderr
    );
    assert_eq!(tree(&dir), before, "lock is never silently upgraded by run");

    // Two unchanged builds after rebuild from 0.2 lock reuse the same keys and pins without provider calls
    let fixtures = dir.join("tests/fixtures/synth");
    fs::create_dir_all(&fixtures).expect("fixtures directory");
    for (file, bytes) in tree(&repo("tests/fixtures/synth")) {
        let path = fixtures.join(file);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(path, bytes).expect("copied fixture");
    }

    let first = velme(&dir, &["build", ADD, "--provider", "replay"]);
    assert_eq!(first.code, 0, "first build: {}{}", first.stdout, first.stderr);
    let lock_text = fs::read_to_string(dir.join("velme.lock")).expect("lock read");
    assert!(
        lock_text.contains("language = \"0.3\""),
        "lock should say 0.3 after rebuild: {lock_text}"
    );

    let lock_first = fs::read(dir.join("velme.lock")).expect("lock first");
    let art_first = tree(&dir.join(".velme/artifacts"));

    let second = velme(&dir, &["build", ADD, "--provider", "replay"]);
    assert_eq!(second.code, 0, "second build: {}{}", second.stdout, second.stderr);
    let lock_second = fs::read(dir.join("velme.lock")).expect("lock second");
    let art_second = tree(&dir.join(".velme/artifacts"));

    assert_eq!(lock_first, lock_second, "lock is byte-identical after second build");
    assert_eq!(art_first, art_second, "artifacts are byte-identical after second build");
}

#[test]
fn outbound_omission_counts_and_hints_are_reported_in_human_and_json() {
    let dir = copy("add", "outbound_omission_json");
    let file = "alert.velme";
    let source = r#"language: velme/0.5
goal Alert(flag: Boolean) -> Boolean:
    effects send
    plan: "Notify the recipient."
    examples:
        - Alert(true) == true given:
            notify("alerts", "{}", "fixture") == true
"#;
    fs::write(dir.join(file), source).expect("source");
    let program = program(source);
    let mut ir =
        serde_json::to_value(wired_goal(&program, goal_id(&program, "Alert")).expect("IR shell")).expect("JSON");
    let args = ["alerts", "{}", "fixture"].map(|text| json!({"kind":"literal","type":{"t":"Text"},"value":text}));
    ir["body"] = json!({"kind":"effect","op":"notify","args":args});
    install(&dir, file, &program, &ir.to_string());

    for command in ["test", "build"] {
        let human = velme(&dir, &[command, file, "--locked"]);
        assert_eq!(human.code, 0, "{command}: {}", human.stdout);
        assert!(
            human.stdout.contains("Add examples with send fixtures."),
            "{}",
            human.stdout
        );
        let machine = velme(&dir, &[command, file, "--locked", "--json"]);
        assert_eq!(machine.code, 0, "{command}: {}", machine.stdout);
        let output = json_of(&machine);
        let count = output["notices"]
            .as_array()
            .expect("notices")
            .iter()
            .find_map(|line| {
                line.as_str()?
                    .strip_prefix("Alert: Omitted ")?
                    .strip_suffix(" generated inputs. Add examples with send fixtures.")?
                    .parse::<u64>()
                    .ok()
            })
            .expect("omission notice for Alert");
        assert!(count > 0);
        let expected = if command == "test" {
            format!("{count} omitted.")
        } else {
            format!("Omitted {count} generated inputs.")
        };
        assert!(human.stdout.contains(&expected), "{}", human.stdout);
    }
}

mod browser_adapter {
    // Check and LoadLocked diagnostics keep their original wire bytes.
    fn stage_one(json: &str) -> String {
        let mut inside = false;
        json.split_inclusive('\n')
            .filter(|line| {
                if line.starts_with("      \"trust\": {") {
                    inside = true;
                }
                if !inside {
                    return true;
                }
                if *line == "      },\n" {
                    inside = false;
                }
                false
            })
            .collect()
    }
    mod parity;
    #[path = "../../../../tests/browser/projection.rs"]
    mod projection;
    mod provider;
    mod state;

    use super::*;

    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use velme_runtime_core::clock::Clock;
    use velme_web::{
        Adapter, ArtifactBytes, EffectSnapshot, FetchFixture, Handle, HandlePurpose, HostTag, Operation, Outcome,
        PROTOCOL, Project, Request, RunOptions, Scope, Snapshot, VirtualFile,
    };

    #[derive(Debug, Default)]
    struct Fixed;
    impl Clock for Fixed {
        fn now(&self) -> Duration {
            Duration::ZERO
        }
    }

    impl velme_synth::WallClock for Fixed {
        fn unix_millis(&self) -> i64 {
            0
        }
    }

    #[derive(Debug, Default)]
    struct Expiring(AtomicU64);
    impl Clock for Expiring {
        fn now(&self) -> Duration {
            Duration::from_secs(self.0.fetch_add(600, Ordering::Relaxed))
        }
    }

    const BUILD_ID: &str = "browser-test-build";

    fn message(revision: u64, operation: Operation<'_>) -> Request<'_> {
        static ID: AtomicU64 = AtomicU64::new(1);
        Request {
            protocol: PROTOCOL,
            build_id: BUILD_ID,
            request_id: ID.fetch_add(1, Ordering::Relaxed),
            revision,
            operation,
        }
    }

    fn request(adapter: &mut Adapter, revision: u64, operation: Operation<'_>) -> Outcome {
        let request = message(revision, operation);
        let id = request.request_id;
        let reply = adapter.dispatch(request).expect("terminal reply");
        assert_eq!((reply.request_id, reply.revision), (id, revision));
        reply.outcome
    }

    fn bytes(outcome: Outcome) -> Vec<u8> {
        let Outcome::Report(bytes) = outcome else {
            panic!("expected a report: {outcome:?}");
        };
        bytes
    }

    fn loaded(outcome: Outcome) -> Handle {
        let Outcome::Loaded(handle) = outcome else {
            panic!("expected a complete closure: {outcome:?}");
        };
        handle
    }

    struct Files {
        source: Vec<u8>,
        lock: Vec<u8>,
        config: Option<Vec<u8>>,
        artifacts: Vec<(Fingerprint, Vec<u8>)>,
    }

    impl Files {
        fn new(dir: &Path, source: &str) -> Self {
            let lock = Lock::read(dir).expect("lock").expect("lock present");
            let artifacts = lock
                .entries()
                .iter()
                .filter(|entry| entry.file == source)
                .map(|entry| {
                    (
                        entry.artifact,
                        fs::read(Store::new(dir).path(entry.artifact)).expect("artifact bytes"),
                    )
                })
                .collect();
            Self {
                source: fs::read(dir.join(source)).expect("source"),
                lock: lock.to_text().into_bytes(),
                config: fs::read(dir.join("velme.toml")).ok(),
                artifacts,
            }
        }

        fn artifacts(&self) -> Vec<ArtifactBytes<'_>> {
            self.artifacts
                .iter()
                .map(|(id, bytes)| ArtifactBytes { id: *id, bytes })
                .collect()
        }

        fn project<'a>(&'a self, file: &'a str, artifacts: &'a [ArtifactBytes<'a>]) -> Project<'a> {
            Project {
                path: file.as_bytes(),
                source: &self.source,
                lock: Some(&self.lock),
                config: self.config.as_deref(),
                artifacts,
            }
        }
    }

    fn assert_codes(outcome: Outcome, expected: &[&str]) -> Value {
        let envelope = serde_json::from_slice(&bytes(outcome)).expect("report");
        assert_eq!(codes(&envelope), expected, "{envelope}");
        envelope
    }

    const EFFECT_FILE: &str = "browser-effects.velme";
    const FIXTURE_URL: &str = "https://rates.example/?a=1&a=2&b=3";

    fn effect_project(test: &str) -> Files {
        effect_project_in(copy("add", test))
    }

    fn effect_project_in(dir: PathBuf) -> Files {
        use serde_json::json;
        use velme_test_support::ir_json::input;
        let source = r#"language: velme/0.5

goal Fetch(url: Text) -> HttpResponse:
    effects fetch
    plan: "Fetch the response."

goal FetchTwice(url: Text) -> List<Text?>:
    effects fetch
    plan: "Fetch the text twice."

goal Read(path: Text) -> Text?:
    effects read
    plan: "Read the path."

goal Scan(path: Text) -> List<Text>:
    effects read
    plan: "List the directory."

goal Save(text: Text) -> List<OutputFile>:
    effects write
    plan: "Save files in order."

goal Put(path: Text, text: Text) -> OutputFile:
    effects write
    plan: "Save the file."

goal Send() -> Boolean:
    effects send
    plan: "Return true."

goal Notice(label: Text, body: Text) -> Boolean:
    effects send
    plan: "Send a notice."

goal Immediate(label: Text, body: Text) -> HttpResponse:
    effects send
    plan: "Request a response."

goal PublicNotice() -> Boolean:
    effects send
    plan: "Send a public notice."

goal PublicFetch() -> HttpResponse:
    effects fetch
    plan: "Fetch a public response."

goal Many(labels: List<Text>, body: Text) -> List<Boolean>:
    effects send
    call:
        result = for label in labels: Notice(label, body)

goal Conflict(path: Text, left: Text, right: Text) -> OutputFile:
    effects write
    call:
        first = Put(path, left)
        result = Put(path, right)

goal Ordered(label: Text, body: Text) -> Boolean:
    effects send
    call:
        first = Notice(label, body)
        second = Immediate(label, body)
        result = Notice(label, body)

goal Repeated(url: Text, label: Text) -> Boolean:
    effects fetch, send
    call:
        first = Notice(label, url)
        middle = Fetch(url)
        result = Notice(label, url)

goal Forward(url: Text, label: Text) -> Boolean:
    effects fetch, send
    call:
        response = Fetch(url)
        result = Notice(label, response.body)

goal Conditional(enabled: Boolean, label: Text, body: Text) -> Boolean:
    effects send
    call:
        choose:
            when enabled:
                result = Notice(label, body)
            otherwise:
                result = Send()

goal Bound() -> HttpResponse:
    effects fetch
    plan: "Read the private endpoint."

goal SelectFetch(enabled: Boolean, url: Text) -> HttpResponse:
    effects fetch
    call:
        choose:
            when enabled:
                result = Bound()
            otherwise:
                result = Fetch(url)

goal ReadPair(first: Text, second: Text) -> List<Text?>:
    effects clock, read
    plan: "Consult the clock, then read both paths in order."

goal Time() -> List<Number>:
    effects clock, random
    plan: "Return the clock and a seed."

goal Snapshot(path: Text, text: Text) -> Text?:
    effects write, read
    call:
        written = Put(path, text)
        result = Read(written.path)

goal Rollback(path: Text, text: Text) -> List<Text>:
    effects write, read
    call:
        written = Put(path, text)
        result = Scan(written.path)

goal ScanAfter(written: OutputFile) -> List<Text>:
    effects read
    plan: "List the data directory after the write."

goal ListingSnapshot(path: Text, text: Text) -> List<Text>:
    effects write, read
    call:
        written = Put(path, text)
        result = ScanAfter(written)
"#;
        fs::write(dir.join(EFFECT_FILE), source).expect("source");
        fs::write(
            dir.join("velme.toml"),
            "[effects]\nfetch = [\"rates.example\"]\nread = [\"data\"]\nwrite = [\"data\"]\n\
             [effects.limits]\nfetch_max_bytes = 32\nfetch_max_ops = 1\nwrite_max_files = 2\nwrite_max_bytes = 4\n",
        )
        .expect("effect grants");
        let program = program(source);
        let text = json!({"t":"Text"});
        let optional = json!({"t":"Optional","of":text});
        let header = json!({"t":"Record","name":"HttpHeader"});
        let response = json!({"t":"Record","name":"HttpResponse"});
        let file = json!({"t":"Record","name":"OutputFile"});
        let list = |of: &Value| json!({"t":"List","of":of});
        let literal = |value: &str| json!({"kind":"literal","type":text,"value":value});
        let effect = |op: &str, arg: &str| json!({"kind":"effect","op":op,"args":[input(arg)]});
        let save =
            |path: Value, text: Value| json!({"kind":"record","type":"OutputFile","fields":{"path":path,"text":text}});
        let files = json!({"OutputFile":{"fields":[["path",text],["text",text]]}});
        let http = json!({
            "HttpHeader":{"fields":[["name",text],["value",text]]},
            "HttpResponse":{"fields":[["status",{"t":"Number"}],["headers",list(&header)],["body",text]]}
        });
        let rows = [
            (
                "Fetch",
                http.clone(),
                json!([["url", text]]),
                response,
                effect("fetch", "url"),
            ),
            (
                "FetchTwice",
                http,
                json!([["url", text]]),
                list(&optional),
                json!({"kind":"list","of":optional,"items":[effect("fetch_text","url"),effect("fetch_text","url")]}),
            ),
            (
                "Read",
                json!({}),
                json!([["path", text]]),
                optional.clone(),
                effect("read_text", "path"),
            ),
            (
                "Scan",
                json!({}),
                json!([["path", text]]),
                list(&text),
                effect("list_files", "path"),
            ),
            (
                "ScanAfter",
                files.clone(),
                json!([["written", file]]),
                list(&text),
                json!({"kind":"effect","op":"list_files","args":[literal("data")]}),
            ),
            (
                "Save",
                files.clone(),
                json!([["text", text]]),
                list(&file),
                json!({"kind":"list","of":file,"items":[
                save(literal("data/z"),literal("zz")),save(literal("data//z"),input("text")),save(literal("data/a"),literal("y"))
                ]}),
            ),
            (
                "Put",
                files,
                json!([["path", text], ["text", text]]),
                file,
                save(input("path"), input("text")),
            ),
        ];
        for (goal, types, inputs, output, body) in rows {
            let effects = &program.goals[goal_id(&program, goal).0].effects;
            let ir = json!({"ir_version":velme_ir::IR_VERSION,"builtins_version":velme_builtins::BUILTINS_VERSION,
                "goal":goal,"effects":effects,"types":types,"domains":{},"inputs":inputs,"output":output,"body":body});
            install(&dir, EFFECT_FILE, &program, &ir.to_string());
        }
        for goal in [
            "Snapshot",
            "Rollback",
            "ListingSnapshot",
            "Ordered",
            "Repeated",
            "Many",
            "Conflict",
            "Forward",
            "Conditional",
            "SelectFetch",
        ] {
            let ir = wired_goal(&program, goal_id(&program, goal)).expect("wired IR");
            install(
                &dir,
                EFFECT_FILE,
                &program,
                &serde_json::to_string(&ir).expect("IR JSON"),
            );
        }
        let mut ir = serde_json::to_value(wired_goal(&program, goal_id(&program, "Send")).expect("send IR shell"))
            .expect("IR JSON");
        ir["body"] = json!({"kind":"literal","type":{"t":"Boolean"},"value":true});
        install(&dir, EFFECT_FILE, &program, &ir.to_string());
        for (goal, body) in [
            (
                "PublicNotice",
                json!({"kind":"effect","op":"notify","args":[literal("events"),literal("{}"),literal("hi")]}),
            ),
            (
                "PublicFetch",
                json!({"kind":"effect","op":"fetch","args":[literal("https://rates.example/")]}),
            ),
            (
                "Bound",
                json!({"kind":"effect","op":"fetch","args":[literal("https://private.example/")]}),
            ),
            (
                "Notice",
                json!({"kind":"effect","op":"notify","args":[input("label"),literal("{}"),input("body")]}),
            ),
            (
                "Immediate",
                json!({"kind":"effect","op":"request","args":[input("label"),literal("POST"),literal("{}"),input("body")]}),
            ),
            (
                "ReadPair",
                json!({"kind":"let","bind":[["timestamp",{"kind":"effect","op":"now_ms","args":[]}]],
                    "body":{"kind":"list","of":optional,"items":[effect("read_text","first"),effect("read_text","second")]}}),
            ),
            (
                "Time",
                json!({"kind":"list","of":{"t":"Number"},"items":[{"kind":"effect","op":"now_ms","args":[]},{"kind":"effect","op":"fresh_seed","args":[]}]}),
            ),
        ] {
            let mut ir =
                serde_json::to_value(wired_goal(&program, goal_id(&program, goal)).expect("IR shell")).expect("IR");
            ir["body"] = body;
            install(&dir, EFFECT_FILE, &program, &ir.to_string());
        }
        Files::new(&dir, EFFECT_FILE)
    }

    fn effect_run<'a>(
        handle: &'a Handle,
        input: &'a [u8],
        file_generation: u64,
        fixtures: &'a [FetchFixture<'a>],
    ) -> Operation<'a> {
        Operation::Inspect {
            scope: Scope {
                fetch: &["rates.example"],
                read: &["data", "data/a", "data/nested/root"],
                write: &["data", "data/archive.velme"],
                ..Scope::default()
            },
            handle,
            input: Some(input),
            options: RunOptions { trace: true },
            effects: EffectSnapshot {
                file_generation,
                fixtures,
            },
        }
    }

    fn run_effects(adapter: &mut Adapter, revision: u64, inspect: Operation<'_>) -> Outcome {
        match request(adapter, revision, inspect) {
            Outcome::Scope(ticket) => request(adapter, revision, Operation::Accept(ticket)),
            refusal => refusal,
        }
    }

    fn accept_effects(adapter: &mut Adapter, inspect: Operation<'_>) -> Operation<'static> {
        Operation::Accept(displayed(request(adapter, 1, inspect)))
    }

    fn effect_root(adapter: &mut Adapter, project: Project<'_>, goal: &str, revision: u64) -> Handle {
        let outcome = request(
            adapter,
            revision,
            Operation::LoadLocked {
                project,
                goal,
                purpose: HandlePurpose::default(),
            },
        );
        if let Outcome::Report(bytes) = &outcome {
            panic!(
                "could not load {goal}: {}",
                String::from_utf8_lossy(bytes).replace('\n', "")
            );
        }
        loaded(outcome)
    }

    fn fetch_fixture(adapter: &mut Adapter, handle: &Handle, input: &[u8], fixtures: &[FetchFixture<'_>]) -> Outcome {
        run_effects(adapter, 1, effect_run(handle, input, 0, fixtures))
    }

    fn import_files(adapter: &mut Adapter, revision: u64, file_generation: u64, files: &[VirtualFile<'_>]) -> Outcome {
        request(adapter, revision, Operation::ImportFiles { file_generation, files })
    }

    fn old_file(path: &str) -> VirtualFile<'_> {
        VirtualFile { path, text: "old" }
    }

    fn fixture_fetch(adapter: &mut Adapter, project: Project<'_>) {
        let handle = effect_root(adapter, project, "Fetch", 1);
        let fixture = FetchFixture {
            url: FIXTURE_URL,
            status: 200,
            headers: &[("X-Test", " value "), ("Set-Cookie", "hidden"), ("X-Test", "another")],
            body: b"offline",
        };
        let input = serde_json::to_vec(&serde_json::json!({"url": FIXTURE_URL})).expect("input");
        assert!(matches!(
            request(
                adapter,
                1,
                Operation::Run {
                    handle: &handle,
                    input: Some(&input),
                    options: RunOptions::default(),
                }
            ),
            Outcome::Host(HostTag::EffectsUnavailable)
        ));
        let result = assert_codes(fetch_fixture(adapter, &handle, &input, &[fixture]), &[]);
        assert_eq!(
            result["results"][0]["result"],
            serde_json::json!({
                "status":200,"headers":[{"name":"x-test","value":"value"},{"name":"x-test","value":"another"}],"body":"offline"
            })
        );
        assert!(matches!(
            fetch_fixture(adapter, &handle, &input, &[fixture, fixture]),
            Outcome::Host(HostTag::MalformedProtocol)
        ));
        for url in [
            "https://rates.example/?b=3&a=1&a=2",
            "https://rates.example/?a=2&a=1&b=3",
        ] {
            let input = serde_json::to_vec(&serde_json::json!({"url":url})).expect("input");
            let miss = assert_codes(fetch_fixture(adapter, &handle, &input, &[fixture]), &["VL0608"]).to_string();
            assert!(miss.contains("No offline fixture for this request"));
            assert!(miss.contains("\"ordinal\":0"), "{miss}");
            assert!(miss.contains("\"retries\":0"), "{miss}");
        }
        // Finding 5: wire-equivalent spellings must match the native `given` lookup.
        use velme_builtins::{Value as RuntimeValue, effect::EffectStub};
        use velme_runtime_core::{sched::Options, verification};
        let native_program = Arc::new(program(std::str::from_utf8(project.source).expect("source")));
        let options = Options::new(Arc::new(Fixed), Arc::new(Fixed), Arc::new(Fixed));
        let given = velme_synth::VerificationEffects::Given(vec![EffectStub {
            op: "fetch_text".into(),
            args: vec![RuntimeValue::text(FIXTURE_URL)],
            result: RuntimeValue::text("offline"),
        }]);
        let native = verification::options(&native_program, &options, &given);
        for (url, matches) in [
            (FIXTURE_URL, true),
            ("https://RATES.example/?a=1&a=2&b=3", false),
            ("https://rates.example:443/?a=1&a=2&b=3", false),
            ("https://rates.example/?a=1&a=2&b=3#fragment", false),
        ] {
            let native_hit = native
                .effects
                .perform(&[], 0, "fetch_text", &[RuntimeValue::text(url)])
                .is_ok();
            assert_eq!(native_hit, matches, "native fixture for {url}");
            let input = serde_json::to_vec(&serde_json::json!({"url":url})).expect("input");
            let expected: &[&str] = if native_hit { &[] } else { &["VL0608"] };
            let result = assert_codes(fetch_fixture(adapter, &handle, &input, &[fixture]), expected);
            if !native_hit {
                assert!(
                    result.to_string().contains("No offline fixture for this request"),
                    "{url}: {result}"
                );
            }
        }
        // Finding 3: native fetch rejects unsupported and stacked Content-Encoding values.
        let gzip = FetchFixture {
            headers: &[("Content-Encoding", "GZip")],
            ..fixture
        };
        assert_codes(fetch_fixture(adapter, &handle, &input, &[gzip]), &[]);
        for (headers, coding) in [
            (&[("Content-Encoding", "br")][..], "br"),
            (&[("content-encoding", "GZip, deflate")][..], "gzip, deflate"),
            (
                &[("content-encoding", "gzip"), ("Content-Encoding", "identity")][..],
                "gzip, identity",
            ),
        ] {
            let denied = assert_codes(
                fetch_fixture(adapter, &handle, &input, &[FetchFixture { headers, ..fixture }]),
                &["VL0608"],
            );
            assert!(
                denied
                    .to_string()
                    .contains(&format!("unsupported Content-Encoding: {coding}"))
            );
        }
        let many_headers = [("x", "y"); 65];
        let big_header = "a".repeat(16 * 1024);
        let big_header = [("x", big_header.as_str())];
        for bad in [
            FetchFixture {
                body: &[b'a'; 33],
                ..fixture
            },
            FetchFixture {
                body: &[0xff],
                ..fixture
            },
            FetchFixture { status: 101, ..fixture },
            FetchFixture { status: 204, ..fixture },
            FetchFixture {
                headers: &[("bad name", "x")],
                ..fixture
            },
            FetchFixture {
                headers: &[("x", "a\r\nb")],
                ..fixture
            },
            FetchFixture {
                headers: &many_headers,
                ..fixture
            },
            FetchFixture {
                headers: &big_header,
                ..fixture
            },
        ] {
            assert_codes(fetch_fixture(adapter, &handle, &input, &[bad]), &["VL0608"]);
        }
        let oversized = vec![b'x'; 16 * 1024 * 1024];
        let aggregated = [
            FetchFixture {
                body: &oversized[..oversized.len() / 2],
                ..fixture
            },
            FetchFixture {
                url: "https://rates.example/other",
                body: &oversized[oversized.len() / 2..],
                ..fixture
            },
        ];
        assert!(matches!(
            fetch_fixture(adapter, &handle, &input, &aggregated),
            Outcome::Host(HostTag::BrowserResourceLimit)
        ));
        let twice = effect_root(adapter, project, "FetchTwice", 1);
        let metered = assert_codes(
            run_effects(adapter, 1, effect_run(&twice, &input, 0, &[fixture])),
            &["VL0611"],
        );
        assert!(metered.to_string().contains("fetch_max_ops"));
        let send = effect_root(adapter, project, "Send", 1);
        assert_codes(run_effects(adapter, 1, effect_run(&send, b"{}", 0, &[])), &["VL0802"]);
    }

    fn virtual_commit(adapter: &mut Adapter, project: Project<'_>) {
        for bad in [
            "data//x",
            "data/./x",
            "data/../x",
            "/data/x",
            "data/COM1.txt",
            "velme.lock",
            ".velme/x",
        ] {
            assert!(
                matches!(
                    import_files(adapter, 1, 0, &[old_file(bad)]),
                    Outcome::Host(HostTag::MalformedProtocol)
                ),
                "{bad}"
            );
        }
        for bad in [
            ["data/a", "data/a"],
            ["data/A", "data/a"],
            ["Data/a", "data/b"],
            ["data/a", "data/a/b"],
        ] {
            assert!(
                matches!(
                    import_files(adapter, 1, 0, &bad.map(old_file)),
                    Outcome::Host(HostTag::MalformedProtocol)
                ),
                "{bad:?}"
            );
        }
        assert!(matches!(
            import_files(
                adapter,
                1,
                0,
                &[
                    old_file("data/z"),
                    old_file("data/nested/file"),
                    old_file("data/B"),
                    old_file("data/aa"),
                    old_file("outside/f")
                ]
            ),
            Outcome::FilesImported
        ));
        assert!(matches!(
            import_files(adapter, 1, 0, &[]),
            Outcome::Host(HostTag::StaleFiles)
        ));
        let scan = effect_root(adapter, project, "Scan", 1);
        let listed = assert_codes(
            run_effects(adapter, 1, effect_run(&scan, br#"{"path":"data//."}"#, 1, &[])),
            &[],
        );
        // Finding 6: uppercase B precedes lowercase aa in byte order.
        assert_eq!(
            listed["results"][0]["result"],
            serde_json::json!(["data/B", "data/aa", "data/z"])
        );
        assert_codes(
            run_effects(adapter, 1, effect_run(&scan, br#"{"path":"outside"}"#, 1, &[])),
            &["VL0803"],
        );
        let save = effect_root(adapter, project, "Save", 1);
        assert_codes(
            run_effects(adapter, 1, effect_run(&save, br#"{"text":"y"}"#, 1, &[])),
            &["VL0612"],
        );
        assert_codes(
            run_effects(adapter, 1, effect_run(&save, br#"{"text":"long"}"#, 1, &[])),
            &["VL0611"],
        );
        let mut another_worker = Adapter::new(Arc::new(Fixed), BUILD_ID);
        let other_save = effect_root(&mut another_worker, project, "Save", 1);
        assert!(matches!(
            import_files(&mut another_worker, 1, 0, &adapter.virtual_files().collect::<Vec<_>>()),
            Outcome::FilesImported
        ));
        let operation = effect_run(&save, br#"{"text":"zz"}"#, 1, &[]);
        let other = accept_effects(
            &mut another_worker,
            effect_run(&other_save, br#"{"text":"zz"}"#, 1, &[]),
        );
        let pending = message(1, accept_effects(adapter, operation));
        let request_id = pending.request_id;
        let prepared = adapter.prepare(pending).expect("prepare");
        let duplicate = prepared.clone();
        // Finding 7: matching pending revision, request ID and generation still require the right Worker.
        let other_prepared = another_worker
            .prepare(Request {
                request_id,
                ..message(1, other)
            })
            .expect("prepare on the other Worker");
        assert!(another_worker.complete(prepared.clone()).is_none());
        assert!(adapter.complete(other_prepared.clone()).is_none());
        assert_eq!(another_worker.file_generation(), 1);
        assert_codes(
            another_worker
                .complete(other_prepared)
                .expect("publish on the other Worker")
                .outcome,
            &[],
        );
        assert_eq!(another_worker.file_generation(), 2);
        assert_eq!(adapter.file_generation(), 1);
        assert_eq!(
            adapter
                .virtual_files()
                .find(|file| file.path == "data/z")
                .expect("committed")
                .text,
            "old"
        );
        let saved = assert_codes(adapter.complete(prepared).expect("publish").outcome, &[]);
        assert_eq!(
            saved["results"][0]["saved"],
            serde_json::json!([{"path":"data/z"},{"path":"data/a"}])
        );
        assert!(adapter.complete(duplicate).is_none());
        let operation = effect_run(&save, br#"{"text":"zz"}"#, 1, &[]);
        assert!(
            adapter
                .dispatch(Request {
                    request_id,
                    ..message(1, operation)
                })
                .is_none()
        );
        assert_eq!(adapter.file_generation(), 2);
        assert!(matches!(
            run_effects(adapter, 1, effect_run(&save, br#"{"text":"x"}"#, 1, &[])),
            Outcome::Host(HostTag::StaleFiles)
        ));

        let snapshot = effect_root(adapter, project, "Snapshot", 1);
        let run = effect_run(&snapshot, br#"{"path":"data/z","text":"new"}"#, 2, &[]);
        let observed = assert_codes(run_effects(adapter, 1, run), &[]);
        assert_eq!(observed["results"][0]["result"], "zz");
        assert_eq!(
            adapter
                .virtual_files()
                .find(|file| file.path == "data/z")
                .expect("committed")
                .text,
            "new"
        );
        let rollback = effect_root(adapter, project, "Rollback", 1);
        assert_codes(
            run_effects(
                adapter,
                1,
                effect_run(&rollback, br#"{"path":"data/z","text":"bad"}"#, 3, &[]),
            ),
            &["VL0608"],
        );
        assert_eq!(adapter.file_generation(), 3);
        let put = effect_root(adapter, project, "Put", 1);
        assert_codes(
            run_effects(
                adapter,
                1,
                effect_run(&put, br#"{"path":"data/b","text":"bad"}"#, 3, &[]),
            ),
            &["VL0612"],
        );

        let pending = message(
            1,
            accept_effects(adapter, effect_run(&put, br#"{"path":"data/z","text":"bad"}"#, 3, &[])),
        );
        let id = pending.request_id;
        let cancelled = adapter.prepare(pending).expect("prepare");
        assert!(
            matches!(adapter.dispatch(message(1, Operation::Cancel { target_request_id: id })),
            Some(reply) if reply.request_id == id && matches!(reply.outcome, Outcome::Host(HostTag::Cancelled)))
        );
        assert!(adapter.complete(cancelled).is_none());
        let put = effect_root(adapter, project, "Put", 1);
        let run = effect_run(&put, br#"{"path":"data/z","text":"bad"}"#, 3, &[]);
        let run = accept_effects(adapter, run);
        let stale = adapter.prepare(message(1, run)).expect("prepare");
        assert!(matches!(request(adapter, 2, Operation::Reset), Outcome::Reset));
        assert!(adapter.complete(stale).is_none());
        assert_eq!(adapter.file_generation(), 3);
        assert_eq!(
            adapter
                .virtual_files()
                .find(|file| file.path == "data/z")
                .expect("committed")
                .text,
            "new"
        );

        let paths: Vec<_> = (0..=1_000).map(|index| format!("data/{index}")).collect();
        let mut many: Vec<_> = paths.iter().map(|path| old_file(path)).collect();
        assert!(matches!(
            import_files(adapter, 2, 3, &many),
            Outcome::Host(HostTag::BrowserResourceLimit)
        ));
        many.pop();
        assert!(matches!(import_files(adapter, 2, 3, &many), Outcome::FilesImported));
        let put = effect_root(adapter, project, "Put", 2);
        assert!(matches!(
            run_effects(
                adapter,
                2,
                effect_run(&put, br#"{"path":"data/1000","text":"x"}"#, 4, &[])
            ),
            Outcome::Host(HostTag::BrowserResourceLimit)
        ));
        assert_eq!(adapter.file_generation(), 4);
        assert_codes(
            run_effects(adapter, 2, effect_run(&put, br#"{"path":"data/0","text":"x"}"#, 4, &[])),
            &[],
        );
        assert_eq!(adapter.virtual_files().count(), 1_000);
        let big_text = "é".repeat(8 * 1024 * 1024);
        assert!(matches!(
            import_files(
                adapter,
                2,
                5,
                &[
                    VirtualFile {
                        path: "data/full",
                        text: &big_text
                    },
                    old_file("data/z")
                ]
            ),
            Outcome::Host(HostTag::BrowserResourceLimit)
        ));
        assert!(matches!(
            import_files(
                adapter,
                2,
                5,
                &[VirtualFile {
                    path: "data/full",
                    text: &big_text
                }]
            ),
            Outcome::FilesImported
        ));
        assert!(matches!(
            run_effects(adapter, 2, effect_run(&put, br#"{"path":"data/z","text":"x"}"#, 6, &[])),
            Outcome::Host(HostTag::BrowserResourceLimit)
        ));
        assert_eq!(adapter.file_generation(), 6);
        assert_eq!(
            adapter.virtual_files().next().expect("committed").text.len(),
            big_text.len()
        );
    }

    fn virtual_root_regressions(project: Project<'_>) {
        let mut adapter = Adapter::new(Arc::new(Fixed), BUILD_ID);
        // Finding 1: a grant ending in .velme is a directory, and a .velme file is still protected.
        let archive = Project {
            config: Some(b"[effects]\nwrite = ['data/archive.velme']\n"),
            ..project
        };
        let put = effect_root(&mut adapter, archive, "Put", 1);
        let save = effect_run(&put, br#"{"path":"data/archive.velme/report.txt","text":"ok"}"#, 0, &[]);
        assert_codes(run_effects(&mut adapter, 1, save), &[]);
        assert!(
            adapter
                .virtual_files()
                .any(|file| file.path == "data/archive.velme/report.txt")
        );
        let save = effect_run(&put, br#"{"path":"data/archive.velme/note.velme","text":"no"}"#, 1, &[]);
        assert_codes(run_effects(&mut adapter, 1, save), &["VL0803"]);

        // Finding 2: a regular file cannot occupy or obstruct a declared root at import, bind or merge.
        let nested = Project {
            config: Some(b"[effects]\nread = ['data', 'data/a', 'data/nested/root']\nwrite = ['data']\n"),
            ..project
        };
        let put = effect_root(&mut adapter, nested, "Put", 1);
        for (file, root) in [("data/a", "data/a"), ("data/NESTED", "data/nested/root")] {
            let denied = assert_codes(import_files(&mut adapter, 1, 1, &[old_file(file)]), &["VL0608"]).to_string();
            assert!(denied.contains(file) && denied.contains(root), "{denied}");
            assert_eq!(adapter.file_generation(), 1);
        }
        let save = effect_run(&put, br#"{"path":"data/a","text":"no"}"#, 1, &[]);
        let denied = assert_codes(run_effects(&mut adapter, 1, save), &["VL0608"]).to_string();
        assert!(denied.contains("data/a"), "{denied}");
        assert_eq!(adapter.file_generation(), 1);
        let mut unbound = Adapter::new(Arc::new(Fixed), BUILD_ID);
        assert!(matches!(
            import_files(&mut unbound, 1, 0, &[old_file("data/a")]),
            Outcome::FilesImported
        ));
        let denied = assert_codes(
            request(
                &mut unbound,
                1,
                Operation::LoadLocked {
                    project: nested,
                    goal: "Put",
                    purpose: HandlePurpose::default(),
                },
            ),
            &["VL0608"],
        )
        .to_string();
        assert!(denied.contains("data/a"), "{denied}");

        // Finding 4: writing under a file reports the blocked path as VL0608.
        assert!(matches!(
            import_files(&mut adapter, 1, 1, &[old_file("data/blocker")]),
            Outcome::FilesImported
        ));
        let save = effect_run(&put, br#"{"path":"data/blocker/child","text":"no"}"#, 2, &[]);
        let denied = assert_codes(run_effects(&mut adapter, 1, save), &["VL0608"]).to_string();
        assert!(
            denied.contains("`data/blocker`") && denied.contains("data/blocker/child"),
            "{denied}"
        );
        assert_eq!(adapter.file_generation(), 2);
        assert_eq!(
            adapter.virtual_files().map(|file| file.path).collect::<Vec<_>>(),
            ["data/blocker"]
        );
    }

    fn listing_sees_committed_snapshot(project: Project<'_>) {
        let mut adapter = Adapter::new(Arc::new(Fixed), BUILD_ID);
        let handle = effect_root(&mut adapter, project, "ListingSnapshot", 1);
        assert!(matches!(
            import_files(&mut adapter, 1, 0, &[old_file("data/old")]),
            Outcome::FilesImported
        ));
        // Finding 8: ScanAfter depends on Put, but its listing sees the committed snapshot.
        let run = effect_run(&handle, br#"{"path":"data/new","text":"ok"}"#, 1, &[]);
        let run = accept_effects(&mut adapter, run);
        let prepared = adapter.prepare(message(1, run)).expect("prepare");
        assert!(!adapter.virtual_files().any(|file| file.path == "data/new"));
        let report = assert_codes(adapter.complete(prepared).expect("publish").outcome, &[]);
        assert_eq!(report["results"][0]["result"], serde_json::json!(["data/old"]));
        assert_eq!(report["results"][0]["saved"], serde_json::json!([{"path":"data/new"}]));
        let scan = effect_root(&mut adapter, project, "Scan", 1);
        let run = effect_run(&scan, br#"{"path":"data"}"#, 2, &[]);
        let report = assert_codes(run_effects(&mut adapter, 1, run), &[]);
        assert_eq!(
            report["results"][0]["result"],
            serde_json::json!(["data/new", "data/old"])
        );
    }

    const MIXED: &[u8] = br#"[effects]
fetch = ["rates.example", "private.example", "127.0.0.1:80", "localhost", "*.google.internal"]
write = ["data"]
read = ["data"]
clock = true
random = true
[effects.fetch_auth]
"private.example" = { secret = "rates", as = "bearer" }
[effects.send]
events = { origin = "https://api.example.net", path = "/events", methods = ["POST"] }
alerts = { origin = "https://hooks.example.net", path = "/hooks/{secret_path}", methods = ["POST"], secret = "hook", as = "url" }
[effects.limits]
send_max_ops = 3
send_max_bytes = 128
write_max_files = 2000
"#;

    fn inspect<'a>(
        handle: &'a Handle,
        input: &'a [u8],
        scope: Scope<'a>,
        fixtures: &'a [FetchFixture<'a>],
    ) -> Operation<'a> {
        Operation::Inspect {
            handle,
            input: Some(input),
            options: RunOptions::default(),
            effects: EffectSnapshot {
                file_generation: 0,
                fixtures,
            },
            scope,
        }
    }

    fn displayed(outcome: Outcome) -> Box<Snapshot> {
        match outcome {
            Outcome::Scope(snapshot) => snapshot,
            Outcome::Report(bytes) => panic!("scope refused: {}", String::from_utf8_lossy(&bytes)),
            other => panic!("expected displayed scope, got {other:?}"),
        }
    }

    fn preview_root(adapter: &mut Adapter, project: Project<'_>, goal: &str) -> Handle {
        loaded(request(
            adapter,
            1,
            Operation::LoadLocked {
                project,
                goal,
                purpose: HandlePurpose::Preview,
            },
        ))
    }

    #[test]
    fn preview_inspection_refuses_trace_before_send_guidance() {
        let files = effect_project("preview-trace");
        let artifacts = files.artifacts();
        let project = Project {
            config: Some(MIXED),
            ..files.project(EFFECT_FILE, &artifacts)
        };
        let mut adapter = Adapter::new(Arc::new(Fixed), BUILD_ID);
        // Round 1 finding 5 also applies to a Preview of a send-free root.
        for goal in ["PublicNotice", "PublicFetch"] {
            let handle = preview_root(&mut adapter, project, goal);
            let traced = Operation::Inspect {
                handle: &handle,
                input: Some(b"{}"),
                options: RunOptions { trace: true },
                effects: EffectSnapshot {
                    file_generation: 0,
                    fixtures: &[],
                },
                scope: Scope::default(),
            };
            assert!(matches!(
                request(&mut adapter, 1, traced),
                Outcome::Host(HostTag::MalformedProtocol)
            ));
        }
    }

    #[test]
    fn displayed_scope_screens_unreferenced_credential_routes() {
        let files = effect_project("preview-display");
        let artifacts = files.artifacts();
        let project = Project {
            config: Some(MIXED),
            ..files.project(EFFECT_FILE, &artifacts)
        };
        let mut adapter = Adapter::new(Arc::new(Fixed), BUILD_ID);
        let both = Scope {
            send: &["events", "alerts"],
            fetch: &["rates.example", "private.example"],
            ..Scope::default()
        };
        let public = Scope {
            send: &["events"],
            fetch: &["rates.example"],
            ..Scope::default()
        };
        for goal in ["PublicNotice", "PublicFetch"] {
            let handle = preview_root(&mut adapter, project, goal);
            assert_codes(
                request(&mut adapter, 1, inspect(&handle, b"{}", both, &[])),
                &["VL0803"],
            );
            let ticket = displayed(request(&mut adapter, 1, inspect(&handle, b"{}", public, &[])));
            let shown = ticket.display().expect("public routes");
            if goal == "PublicFetch" {
                assert_eq!(shown.fetch(), ["rates.example"]);
                assert_eq!(shown.send().len(), 0);
            } else {
                assert!(shown.fetch().is_empty());
                let routes = serde_json::to_value(shown.send().collect::<Vec<_>>()).expect("public projection");
                assert_eq!(
                    routes,
                    serde_json::json!([{
                        "label":"events", "origin":"https://api.example.net", "template":"/events",
                        "params":{}, "methods":["POST"]
                    }])
                );
            }
        }
    }

    #[test]
    fn preview_access_log_tracks_authorized_lookups_and_rejected_results() {
        let files = effect_project("preview-access");
        let artifacts = files.artifacts();
        let project = Project {
            config: Some(MIXED),
            ..files.project(EFFECT_FILE, &artifacts)
        };
        let mut adapter = Adapter::new(Arc::new(Fixed), BUILD_ID);
        let scope = Scope {
            send: &["events"],
            fetch: &["rates.example"],
            read: &["data"],
            write: &["data"],
            ..Scope::default()
        };
        let mut run = |goal: &str, input: &[u8], fixtures: &[FetchFixture<'_>], codes: &[&str]| {
            let handle = preview_root(&mut adapter, project, goal);
            let ticket = displayed(request(&mut adapter, 1, inspect(&handle, input, scope, fixtures)));
            let result = assert_codes(request(&mut adapter, 1, Operation::Accept(ticket)), codes);
            velme_test_support::schema::assert_cli_envelope(&result);
            result["results"][0]["outbound_preview"].clone()
        };
        let fixture = FetchFixture {
            url: "https://rates.example/",
            status: 200,
            headers: &[],
            body: b"offline",
        };
        let twice = run("FetchTwice", br#"{"url":"https://rates.example/"}"#, &[fixture], &[]);
        assert_eq!(
            twice["data_access"],
            serde_json::json!([
                {"invocation":[],"ordinal":0,"operation":"GET"},
                {"invocation":[],"ordinal":1,"operation":"GET"}
            ])
        );
        let rejected = run(
            "PublicFetch",
            b"{}",
            &[FetchFixture { status: 101, ..fixture }],
            &["VL0608"],
        );
        assert_eq!(
            rejected["data_access"],
            serde_json::json!([{"invocation":[],"ordinal":0,"operation":"GET"}])
        );
        let denied = run("Fetch", br#"{"url":"https://private.example/"}"#, &[], &["VL0803"]);
        assert_eq!(denied["data_access"], serde_json::json!([]));
        let outside = run("Read", br#"{"path":"outside"}"#, &[], &["VL0803"]);
        assert_eq!(outside["data_access"], serde_json::json!([]));
        let directory = run("Read", br#"{"path":"data"}"#, &[], &["VL0608"]);
        assert_eq!(directory["data_access"][0]["operation"], "read_text");
        let listed = run("ListingSnapshot", br#"{"path":"data/out","text":"ok"}"#, &[], &[]);
        assert_eq!(
            listed["data_access"],
            serde_json::json!([{"invocation":["result"],"ordinal":0,"operation":"list_files"}])
        );
        assert_eq!(listed["local_files_staged"], true);
        let conflict = run(
            "Conflict",
            br#"{"path":"data/out","left":"x","right":"y"}"#,
            &[],
            &["VL0612"],
        );
        assert_eq!(conflict["local_files_staged"], true);
        assert_eq!(conflict["would_write"], serde_json::json!([]));
        assert_eq!(adapter.file_generation(), 0);
    }

    #[test]
    fn browser_preview_replies_match_cli_schema() {
        let files = effect_project("preview-schema");
        let artifacts = files.artifacts();
        let config = std::str::from_utf8(MIXED)
            .expect("config")
            .replace("send_max_ops = 3", "send_max_ops = 100")
            .replace("send_max_bytes = 128", "send_max_bytes = 65536");
        let project = Project {
            config: Some(config.as_bytes()),
            ..files.project(EFFECT_FILE, &artifacts)
        };
        let mut adapter = Adapter::new(Arc::new(Fixed), BUILD_ID);
        let scope = Scope {
            send: &["events"],
            ..Scope::default()
        };
        let mut run = |goal: &str, input: &[u8], codes: &[&str]| {
            let handle = preview_root(&mut adapter, project, goal);
            let ticket = displayed(request(&mut adapter, 1, inspect(&handle, input, scope, &[])));
            let result = assert_codes(request(&mut adapter, 1, Operation::Accept(ticket)), codes);
            velme_test_support::schema::assert_cli_envelope(&result);
            result
        };
        let ok = run("PublicNotice", b"{}", &[]);
        let dry = &ok["results"][0]["outbound_preview"];
        assert_eq!(dry["requests"][0]["private_route_verified"], false);
        assert_eq!(dry["local_files_staged"], false);
        assert_eq!(dry["data_access"], serde_json::json!([]));
        let stopped = run("Ordered", br#"{"label":"events","body":"{}"}"#, &["VL0805"]);
        assert_eq!(stopped["results"][0]["outbound_preview"]["incomplete"], true);

        // Escaped bodies overflow the actual Worker message cap before the operation cap.
        let body = "\u{1}".repeat(65536);
        let input = serde_json::to_vec(&serde_json::json!({"labels":vec!["events";90],"body":body})).expect("input");
        let fitted = run("Many", &input, &[]);
        let dry = &fitted["results"][0]["outbound_preview"];
        assert_eq!(dry["truncated"], true);
        assert_eq!(dry["prepared_count"], 90);
        let sent = dry["requests"].as_array().expect("safe prefix");
        assert!(!sent.is_empty() && sent.len() < 90);
        assert!(
            sent.iter()
                .all(|item| item["body"] == body && item["private_route_verified"] == false)
        );
    }

    #[test]
    fn ac_run_66_browser_scope_and_preview() {
        let files = effect_project("browser-scope-and-preview");
        let artifacts = files.artifacts();
        let project = Project {
            config: Some(MIXED),
            ..files.project(EFFECT_FILE, &artifacts)
        };
        let mut adapter = Adapter::new(Arc::new(Fixed), BUILD_ID);
        let preview = |adapter: &mut Adapter, goal| preview_root(adapter, project, goal);
        let public = Scope {
            fetch: &["rates.example"],
            send: &["events"],
            write: &["data"],
            read: &["data"],
            limits: &[("send_max_ops", 100), ("send_max_bytes", 32)],
            ..Scope::default()
        };
        let input = br#"{"url":"https://rates.example/","label":"events"}"#;
        let fixture = FetchFixture {
            url: "https://rates.example/",
            status: 200,
            headers: &[],
            body: b"offline",
        };
        let forward = effect_root(&mut adapter, project, "Forward", 1);
        for trace in [false, true] {
            let run = |input| Operation::Run {
                handle: &forward,
                input: Some(input),
                options: RunOptions { trace },
            };
            let result = assert_codes(request(&mut adapter, 1, run(input)), &["VL0802"]);
            assert!(
                result
                    .to_string()
                    .contains("This goal can send a request. Choose Preview to see what it would send.")
            );
            let invalid: Value =
                serde_json::from_slice(&bytes(request(&mut adapter, 1, run(b"{}")))).expect("input failure");
            assert!(!codes(&invalid).is_empty() && !invalid.to_string().contains("VL0802"));
        }
        let forward = preview(&mut adapter, "Forward");
        let native = Scope {
            native_approvals: Some(b"approval"),
            ..public
        };
        assert_codes(
            request(&mut adapter, 1, inspect(&forward, input, native, &[])),
            &["VL0803"],
        );
        for fetch in [
            &["rates.example", "private.example"],
            &["rates.example", "localhost"],
            // P7b2c finding 4: metadata.google.internal is selectable through this wildcard.
            &["rates.example", "*.google.internal"],
            &["rates.example", "127.0.0.1:80"],
        ] {
            assert_codes(
                request(
                    &mut adapter,
                    1,
                    inspect(&forward, input, Scope { fetch, ..public }, &[]),
                ),
                &["VL0803"],
            );
        }
        // P7b2c finding 2: keeping a ticket cannot keep a previous fixture snapshot alive.
        let superseded = displayed(request(&mut adapter, 1, inspect(&forward, input, public, &[fixture])));
        let mut data = b"offline".to_vec();
        let snapshot = displayed(request(
            &mut adapter,
            1,
            inspect(&forward, input, public, &[FetchFixture { body: &data, ..fixture }]),
        ));
        data.fill(b'x');
        assert!(superseded.display().is_none());
        assert!(matches!(
            request(&mut adapter, 1, Operation::Accept(superseded)),
            Outcome::Host(HostTag::StaleHandle)
        ));
        assert_eq!(
            (snapshot.goal(), snapshot.purpose(), snapshot.file_generation()),
            ("Forward", HandlePurpose::Preview, 0)
        );
        let shown = snapshot.display().expect("current inspection");
        assert_eq!(shown.fetch(), ["rates.example"]);
        assert_eq!(shown.send().next().expect("events").origin, "https://api.example.net");
        assert_eq!(shown.send().len(), 1);
        assert_eq!(shown.limits()["send_max_ops"], 3);
        assert_eq!(shown.limits()["send_max_bytes"], 32);
        assert!(shown.read().next().is_none() && shown.write().next().is_none());
        let result = assert_codes(request(&mut adapter, 1, Operation::Accept(snapshot)), &[]);
        // P7b2c finding 8: schedule rejects a live send host or dispatch facts before returning a report.
        let sent = &result["results"][0]["outbound_preview"]["requests"][0];
        assert_eq!(sent["body"], "offline");
        assert_eq!(sent["public_path"], "/events");
        assert_eq!(sent["invocation"], serde_json::json!(["result"]));
        assert_eq!(sent["encounter_index"], 0);
        // P7b2c finding 3: the first Notice wins over Fetch in Notice, Fetch, Notice.
        let repeated = preview(&mut adapter, "Repeated");
        let both = Scope {
            fetch: &["private.example"],
            send: &["alerts"],
            ..public
        };
        let refused = assert_codes(
            request(&mut adapter, 1, inspect(&repeated, input, both, &[])),
            &["VL0803"],
        );
        assert!(refused.to_string().contains("alerts"));
        let forward = preview(&mut adapter, "Forward");

        let all = Scope {
            fetch: &["private.example", "localhost"],
            send: &["alerts"],
            ..public
        };
        let first = assert_codes(
            request(&mut adapter, 1, inspect(&forward, input, all, &[])),
            &["VL0803"],
        );
        assert!(first.to_string().contains("localhost"));
        let mixed = Scope {
            send: &["events", "alerts"],
            ..public
        };
        let conditional = preview(&mut adapter, "Conditional");
        let disabled = br#"{"enabled":false,"label":"events","body":"{}"}"#;
        let refused = assert_codes(
            request(&mut adapter, 1, inspect(&conditional, disabled, mixed, &[])),
            &["VL0803"],
        );
        assert!(refused.to_string().contains("alerts"));

        let ordered = preview(&mut adapter, "Ordered");
        let args = br#"{"label":"events","body":"{}"}"#;
        // P7b2c finding 9: valid notify text is an invalid JSON request operand.
        let invalid = br#"{"label":"events","body":"not JSON"}"#.as_slice();
        for (scope, input, code, count) in [
            (public, invalid, "VL0803", 2),
            (public, args.as_slice(), "VL0805", 2),
            (
                Scope {
                    limits: &[("send_max_ops", 1)],
                    ..public
                },
                invalid,
                "VL0611",
                1,
            ),
            (public, br#"{"label":"alerts","body":"{}"}"#.as_slice(), "VL0803", 0),
            (public, br#"{"label":"absent","body":"{}"}"#.as_slice(), "VL0803", 0),
        ] {
            let snapshot = displayed(request(&mut adapter, 1, inspect(&ordered, input, scope, &[])));
            let result = assert_codes(request(&mut adapter, 1, Operation::Accept(snapshot)), &[code]);
            let dry = &result["results"][0]["outbound_preview"];
            assert_eq!(dry["incomplete"], true);
            assert_eq!(dry["truncated"], false);
            assert!(dry.get("overflow").is_none());
            assert_eq!(dry["prepared_count"], count);
            let requests = dry["requests"].as_array().expect("request list");
            assert_eq!(requests.len(), count);
            if count > 0 {
                assert_eq!(requests[0]["mode"], "staged");
                assert_eq!(requests[0]["invocation"][0], "first");
            }
            if input == invalid && code == "VL0803" {
                assert!(result.to_string().contains("one JSON value"));
                assert_eq!(requests[1]["invocation"][0], "result");
            } else if count == 2 {
                assert_eq!(requests[1]["mode"], "immediate");
                assert_eq!(requests[1]["encounter_index"], 1);
                assert_eq!(requests[1]["invocation"][0], "second");
            }
        }

        let notice = preview(&mut adapter, "Notice");
        let limited = Scope {
            limits: &[("send_max_bytes", 1)],
            ..public
        };
        let snapshot = displayed(request(&mut adapter, 1, inspect(&notice, args, limited, &[])));
        let result = assert_codes(request(&mut adapter, 1, Operation::Accept(snapshot)), &["VL0803"]);
        assert!(result.to_string().contains("send_max_bytes"));

        let save_input = br#"{"path":"data/out","text":"hello"}"#;
        // P7b2c finding 1: a locked handle alone cannot authorize a write.
        let put = effect_root(&mut adapter, project, "Put", 1);
        let direct = Operation::Run {
            handle: &put,
            input: Some(save_input),
            options: RunOptions::default(),
        };
        assert!(matches!(
            request(&mut adapter, 1, direct),
            Outcome::Host(HostTag::EffectsUnavailable)
        ));
        assert_eq!(adapter.file_generation(), 0);
        let save = preview(&mut adapter, "Put");
        let snapshot = displayed(request(&mut adapter, 1, inspect(&save, save_input, public, &[])));
        let shown = snapshot.display().expect("current inspection");
        assert_eq!(shown.write().collect::<Vec<_>>(), ["data"]);
        assert_eq!(shown.limits()["write_max_files"], 1_000);
        let result = assert_codes(request(&mut adapter, 1, Operation::Accept(snapshot)), &[]);
        assert_eq!(
            result["results"][0]["outbound_preview"]["would_write"],
            serde_json::json!([{"action":"Would write","path":"data/out","bytes":5}])
        );
        assert_eq!(adapter.file_generation(), 0);
        assert_eq!(adapter.virtual_files().count(), 0);

        let fetch = effect_root(&mut adapter, project, "Fetch", 1);
        for url in ["https://private.example/", "https://user@rates.example/"] {
            let input = serde_json::to_vec(&serde_json::json!({"url":url})).expect("input");
            let snapshot = displayed(request(&mut adapter, 1, inspect(&fetch, &input, public, &[])));
            assert_codes(request(&mut adapter, 1, Operation::Accept(snapshot)), &["VL0803"]);
        }
        // An excluded literal route in an untaken arm does not disable a public request.
        let select = effect_root(&mut adapter, project, "SelectFetch", 1);
        for enabled in [false, true] {
            let input = serde_json::to_vec(&serde_json::json!({"enabled":enabled,"url":fixture.url})).expect("input");
            let snapshot = displayed(request(&mut adapter, 1, inspect(&select, &input, public, &[fixture])));
            let expected: &[&str] = if enabled { &["VL0803"] } else { &[] };
            let result = assert_codes(request(&mut adapter, 1, Operation::Accept(snapshot)), expected);
            if !enabled {
                assert_eq!(result["results"][0]["result"]["body"], "offline");
            }
        }
        let time = effect_root(&mut adapter, project, "Time", 1);
        let scope = Scope {
            seed: Some(42),
            now_ms: Some(123),
            ..public
        };
        // P7b2c finding 6: only exactly portable run seeds can be displayed.
        let at = |seed| {
            inspect(
                &time,
                b"{}",
                Scope {
                    seed: Some(seed),
                    ..scope
                },
                &[],
            )
        };
        assert_eq!(
            displayed(request(&mut adapter, 1, at((1 << 53) - 1)))
                .display()
                .expect("maximum")
                .seed(),
            Some((1 << 53) - 1)
        );
        assert!(matches!(
            request(&mut adapter, 1, at(1 << 53)),
            Outcome::Host(HostTag::MalformedProtocol)
        ));
        let make = |adapter: &mut Adapter| displayed(request(adapter, 1, inspect(&time, b"{}", scope, &[])));
        let first = make(&mut adapter);
        let shown = first.display().expect("time");
        assert_eq!((shown.seed(), shown.now_ms()), (Some(42), Some(123)));
        let result = assert_codes(request(&mut adapter, 1, Operation::Accept(first)), &[]);
        assert_eq!(result["results"][0]["result"][0], 123);
        let next = make(&mut adapter);
        assert_eq!(
            assert_codes(request(&mut adapter, 1, Operation::Accept(next)), &[]),
            result
        );
        let other = make(&mut adapter);
        let mut worker = Adapter::new(Arc::new(Fixed), BUILD_ID);
        effect_root(&mut worker, project, "Time", 1);
        assert!(matches!(
            request(&mut worker, 1, Operation::Accept(other)),
            Outcome::Host(HostTag::StaleHandle)
        ));
        let stale = make(&mut adapter);
        assert!(matches!(
            import_files(&mut adapter, 1, 0, &[old_file("data/in")]),
            Outcome::FilesImported
        ));
        assert!(matches!(
            request(&mut adapter, 1, Operation::Accept(stale)),
            Outcome::Host(HostTag::StaleFiles)
        ));
        let read = preview(&mut adapter, "Read");
        let inspect_read = || Operation::Inspect {
            handle: &read,
            input: Some(br#"{"path":"data/in"}"#),
            options: RunOptions::default(),
            effects: EffectSnapshot {
                file_generation: 1,
                fixtures: &[],
            },
            scope: public,
        };
        let snapshot = displayed(request(&mut adapter, 1, inspect_read()));
        let shown = snapshot.display().expect("current inspection");
        assert_eq!(shown.read().collect::<Vec<_>>(), ["data"]);
        let result = assert_codes(request(&mut adapter, 1, Operation::Accept(snapshot)), &[]);
        assert_eq!(result["results"][0]["result"], "old");
        assert_eq!(adapter.file_generation(), 1);
        // P7b2c finding 10: change only the revision of a freshly inspected handle.
        let old = displayed(request(&mut adapter, 1, inspect_read()));
        assert!(matches!(
            request(&mut adapter, 2, Operation::Accept(old)),
            Outcome::Host(HostTag::StaleHandle)
        ));
    }

    #[test]
    fn browser_fixtures_and_virtual_commit() {
        let files = effect_project("browser-fixtures-and-files");
        let artifacts = files.artifacts();
        let project = files.project(EFFECT_FILE, &artifacts);
        let mut adapter = Adapter::new(Arc::new(Fixed), BUILD_ID);
        fixture_fetch(&mut adapter, project);
        virtual_commit(&mut adapter, project);
        virtual_root_regressions(project);
        listing_sees_committed_snapshot(project);
    }

    #[test]
    fn locked_adapter_reports() {
        let dir = repo("examples/beginner");
        let file = "double_then_add_one.velme";
        let files = Files::new(&dir, file);
        let artifacts = files.artifacts();
        let project = files.project(file, &artifacts);
        let mut adapter = Adapter::new(Arc::new(Fixed), BUILD_ID);
        let cli = velme(&dir, &["check", file, "--json"]);
        assert_eq!(cli.code, 0, "{}", cli.stderr);
        let checked = String::from_utf8(bytes(request(&mut adapter, 1, Operation::Check(project)))).expect("UTF-8");
        // The browser's report ends with the signature the CLI's leaves out (R-WEB-16).
        let (envelope, _) = checked.split_once(",\n  \"signature\": {").expect("signature");
        assert_eq!(format!("{envelope}\n}}\n"), stage_one(&cli.stdout));

        let load = |project| Operation::LoadLocked {
            project,
            goal: "Main",
            purpose: HandlePurpose::default(),
        };
        let first = loaded(request(&mut adapter, 1, load(project)));
        let run = |handle, trace| Operation::Run {
            handle,
            input: Some(br#"{"x":4.005}"#),
            options: RunOptions { trace },
        };
        let cli = velme(
            &dir,
            &[
                "run",
                file,
                "--goal",
                "Main",
                "--arg",
                "x=4.005",
                "--locked",
                "--backend",
                "interp",
                "--json",
            ],
        );
        assert_eq!(cli.code, 0, "{}", cli.stderr);
        assert_eq!(
            bytes(request(&mut adapter, 1, run(&first, false))),
            cli.stdout.as_bytes()
        );

        let trace_bytes = bytes(request(&mut adapter, 1, run(&first, true)));
        let traced: Value = serde_json::from_slice(&trace_bytes).expect("trace report");
        assert_eq!(traced["results"][0]["trace"]["goal"]["goal"], "Main");
        assert!(traced["results"][0].get("artifact").is_none());
        let cli = velme(
            &dir,
            &[
                "trace",
                file,
                "--goal",
                "Main",
                "--arg",
                "x=4.005",
                "--locked",
                "--backend",
                "interp",
                "--json",
            ],
        );
        assert_eq!(cli.code, 0, "{}", cli.stderr);
        assert_eq!(
            projection::project(std::str::from_utf8(&trace_bytes).expect("UTF-8")),
            projection::project(&cli.stdout)
        );

        // Finding 7: another build of the same package version cannot mutate this adapter's state.
        let outcome = adapter
            .dispatch(Request {
                protocol: PROTOCOL,
                build_id: "different",
                request_id: 1,
                revision: 2,
                operation: load(project),
            })
            .expect("terminal reply")
            .outcome;
        assert!(matches!(outcome, Outcome::Host(HostTag::MalformedProtocol)));
        let mut different_build = Adapter::new(Arc::new(Fixed), "different");
        let same_package = different_build
            .dispatch(message(2, load(project)))
            .expect("terminal reply");
        assert!(matches!(
            same_package.outcome,
            Outcome::Host(HostTag::MalformedProtocol)
        ));
        let outcome = adapter
            .dispatch(Request {
                protocol: "velme-web/99",
                build_id: BUILD_ID,
                request_id: 1,
                revision: 2,
                operation: load(project),
            })
            .expect("terminal reply")
            .outcome;
        assert!(matches!(outcome, Outcome::Host(HostTag::MalformedProtocol)));
        assert!(matches!(
            request(&mut adapter, 1, run(&first, false)),
            Outcome::Report(_)
        ));

        let second = loaded(request(&mut adapter, 1, load(project)));
        assert!(matches!(
            request(&mut adapter, 1, run(&first, false)),
            Outcome::Host(HostTag::StaleHandle)
        ));
        assert!(matches!(
            request(&mut adapter, 2, run(&second, false)),
            Outcome::Host(HostTag::StaleHandle)
        ));
        assert!(matches!(
            request(&mut adapter, 1, load(project)),
            Outcome::Host(HostTag::StaleHandle)
        ));
        let third = loaded(request(&mut adapter, 2, load(project)));
        let mut other = Adapter::new(Arc::new(Fixed), BUILD_ID);
        let _other = loaded(request(&mut other, 2, load(project)));
        assert!(matches!(
            request(&mut other, 2, run(&third, false)),
            Outcome::Host(HostTag::StaleHandle)
        ));

        assert!(matches!(
            request(&mut adapter, 2, Operation::Release { handle: &third }),
            Outcome::Released
        ));
        assert!(matches!(
            request(&mut adapter, 2, Operation::Release { handle: &third }),
            Outcome::Host(HostTag::StaleHandle)
        ));
        assert!(matches!(
            request(&mut adapter, 2, run(&third, false)),
            Outcome::Host(HostTag::StaleHandle)
        ));
        let fourth = loaded(request(&mut adapter, 2, load(project)));
        for _ in 0..2 {
            assert!(matches!(request(&mut adapter, 2, Operation::Reset), Outcome::Reset));
        }
        assert!(matches!(
            request(&mut adapter, 2, run(&fourth, false)),
            Outcome::Host(HostTag::StaleHandle)
        ));
        // Finding 5: cancelling a finished request in the same revision cannot remove a newer handle.
        let finished = message(2, load(project));
        let finished_id = finished.request_id;
        let _ = loaded(adapter.dispatch(finished).expect("loaded").outcome);
        let fifth = loaded(request(&mut adapter, 2, load(project)));
        let cancel = |target_request_id| Operation::Cancel { target_request_id };
        assert!(adapter.dispatch(message(2, cancel(finished_id))).is_none());
        assert!(matches!(
            request(&mut adapter, 2, run(&fifth, false)),
            Outcome::Report(_)
        ));

        // Finding 5: resolve the target once, discard its late completion and any duplicate request.
        let pending = message(2, run(&fifth, false));
        let target_request_id = pending.request_id;
        let completion = adapter.prepare(pending).expect("pending run");
        let cancelled = adapter
            .dispatch(message(2, cancel(target_request_id)))
            .expect("cancelled");
        assert_eq!((cancelled.request_id, cancelled.revision), (target_request_id, 2));
        assert!(matches!(cancelled.outcome, Outcome::Host(HostTag::Cancelled)));
        assert!(adapter.dispatch(message(2, cancel(target_request_id))).is_none());
        assert!(
            adapter
                .dispatch(Request {
                    request_id: target_request_id,
                    ..message(2, run(&fifth, false))
                })
                .is_none()
        );
        assert!(adapter.complete(completion).is_none());
        assert!(matches!(
            request(&mut adapter, 2, run(&fifth, false)),
            Outcome::Host(HostTag::StaleHandle)
        ));
        let prepared = adapter.prepare(message(2, load(project))).expect("pending load");
        let sixth = loaded(adapter.complete(prepared.clone()).expect("loaded").outcome);
        assert!(adapter.complete(prepared).is_none());
        assert!(matches!(
            request(&mut adapter, 2, run(&sixth, false)),
            Outcome::Report(_)
        ));

        // Finding 6: a valid Preview handle cannot authorize a Run.
        let preview = loaded(request(
            &mut adapter,
            2,
            Operation::LoadLocked {
                project,
                goal: "Main",
                purpose: HandlePurpose::Preview,
            },
        ));
        assert!(matches!(
            request(&mut adapter, 2, run(&preview, false)),
            Outcome::Host(HostTag::StaleHandle)
        ));
        assert!(matches!(
            request(&mut adapter, 2, Operation::Release { handle: &preview }),
            Outcome::Released
        ));

        let mut expiring = Adapter::new(Arc::new(Expiring::default()), BUILD_ID);
        let handle = loaded(request(&mut expiring, 1, load(project)));
        assert!(matches!(
            request(&mut expiring, 1, run(&handle, false)),
            Outcome::Host(HostTag::WatchdogStop)
        ));

        let absent = Project {
            artifacts: &[],
            ..project
        };
        assert_codes(
            request(
                &mut adapter,
                3,
                load(Project {
                    source: b"goal
",
                    lock: Some(b"!"),
                    ..absent
                }),
            ),
            &["VL0101"],
        );
        assert_codes(
            request(
                &mut adapter,
                3,
                load(Project {
                    lock: Some(b"!"),
                    ..absent
                }),
            ),
            &["VL0901"],
        );
        // P7b2a review: malformed lock diagnostics belong in the selected result, and goal lookup comes first.
        let malformed_dir = copy("add", "browser_malformed_lock");
        let malformed_files = Files::new(&malformed_dir, ADD);
        fs::write(malformed_dir.join("velme.lock"), b"!").expect("malformed lock");
        let malformed_project = Project {
            lock: Some(b"!"),
            ..malformed_files.project(ADD, &[])
        };
        for goal in ["Add", "Unknown"] {
            let cli = velme(
                &malformed_dir,
                &[
                    "run", ADD, "--goal", goal, "--arg", "a=2", "--arg", "b=3", "--locked", "--json",
                ],
            );
            assert_ne!(cli.code, 0, "{goal}");
            let browser = bytes(request(
                &mut adapter,
                3,
                Operation::LoadLocked {
                    project: malformed_project,
                    goal,
                    purpose: HandlePurpose::default(),
                },
            ));
            assert_eq!(
                std::str::from_utf8(&browser).expect("report"),
                stage_one(&cli.stdout),
                "{goal}"
            );
        }

        // P7b2a review: aliases of unrelated files cannot block Check or the selected locked closure.
        let mut unrelated_lock = Lock::read(&dir).expect("lock").expect("lock present");
        let entry = unrelated_lock.entry(file, "Main").expect("Main pin").clone();
        for name in ["Notes.velme", "notes.velme"] {
            let mut entry = entry.clone();
            entry.file = name.into();
            unrelated_lock.insert(entry);
        }
        let text = unrelated_lock.to_text();
        let with_unrelated = Project {
            lock: Some(text.as_bytes()),
            ..project
        };
        assert_eq!(
            bytes(request(&mut adapter, 3, Operation::Check(with_unrelated))),
            bytes(request(&mut adapter, 3, Operation::Check(project)))
        );
        let mut alias = entry;
        alias.file = file.to_ascii_uppercase();
        unrelated_lock.insert(alias);
        let text = unrelated_lock.to_text();
        assert!(matches!(
            request(
                &mut adapter,
                3,
                Operation::Check(Project {
                    lock: Some(text.as_bytes()),
                    ..project
                })
            ),
            Outcome::Host(HostTag::MalformedProtocol)
        ));
        let mut alias_adapter = Adapter::new(Arc::new(Fixed), BUILD_ID);
        loaded(request(&mut alias_adapter, 3, load(with_unrelated)));

        assert_codes(
            request(&mut adapter, 3, load(Project { lock: None, ..absent })),
            &["VL0702", "VL0702", "VL0702"],
        );
        let no_entries = Lock::new("velme/0.3").to_text();
        assert_codes(
            request(
                &mut adapter,
                3,
                load(Project {
                    lock: Some(no_entries.as_bytes()),
                    ..absent
                }),
            ),
            &["VL0702", "VL0702", "VL0702"],
        );
        let mut stale = Lock::read(&dir).expect("lock").expect("lock present");
        let mut root = stale.entry(file, "Main").expect("root").clone();
        let root_artifact = root.artifact;
        root.contract_key = Fingerprint::of_bytes(b"stale");
        stale.insert(root);
        let stale_bytes = stale.to_text();
        assert_codes(
            request(
                &mut adapter,
                3,
                load(Project {
                    lock: Some(stale_bytes.as_bytes()),
                    ..absent
                }),
            ),
            &["VL0702", "VL0701", "VL0701"],
        );

        let root_only = artifacts
            .iter()
            .copied()
            .filter(|artifact| artifact.id == root_artifact)
            .collect::<Vec<_>>();
        let missing = assert_codes(
            request(
                &mut adapter,
                3,
                load(Project {
                    artifacts: &root_only,
                    ..project
                }),
            ),
            &["VL0701", "VL0701"],
        );
        let diagnostics = missing["results"][0]["diagnostics"]
            .as_array()
            .expect("closure diagnostics");
        assert!(diagnostics[0]["message"].as_str().expect("message").contains("Double"));
        assert!(diagnostics[1]["message"].as_str().expect("message").contains("AddOne"));
        let mut corrupt = artifacts.clone();
        corrupt
            .iter_mut()
            .find(|artifact| artifact.id == root_artifact)
            .expect("root")
            .bytes = b"changed";
        assert_codes(
            request(
                &mut adapter,
                3,
                load(Project {
                    artifacts: &corrupt,
                    ..project
                }),
            ),
            &["VL0703"],
        );

        let double = Lock::read(&dir).expect("lock").expect("present");
        let mut replaced = double.entry(file, "Double").expect("Double pin").clone();
        let mut invalid = artifacts.clone();
        let target = invalid
            .iter_mut()
            .find(|artifact| artifact.id == replaced.artifact)
            .expect("Double IR");
        let ir = std::str::from_utf8(target.bytes).expect("artifact text");
        let invalid_ir = ir.replace("\"op\":\"mul\"", "\"op\":\"and\"");
        assert_ne!(ir, invalid_ir);
        target.bytes = invalid_ir.as_bytes();
        target.id = Fingerprint::of_bytes(target.bytes);
        replaced.artifact = target.id;
        let mut bad_lock = double.clone();
        bad_lock.insert(replaced);
        let bad_lock = bad_lock.to_text();
        let rejected = assert_codes(
            request(
                &mut adapter,
                3,
                load(Project {
                    lock: Some(bad_lock.as_bytes()),
                    artifacts: &invalid,
                    ..project
                }),
            ),
            &["VL0702"],
        );
        assert!(
            rejected["results"][0]["diagnostics"][0]["notes"]
                .to_string()
                .contains("Boolean")
        );

        let deep = format!("{}0{}", "[".repeat(129), "]".repeat(129));
        let deep_artifact = ArtifactBytes {
            id: Fingerprint::of_bytes(deep.as_bytes()),
            bytes: deep.as_bytes(),
        };
        let mut root = double.entry(file, "Main").expect("Main pin").clone();
        let contract_key = root.contract_key;
        root.contract_key = Fingerprint::of_bytes(b"stale");
        root.artifact = deep_artifact.id;
        let mut stale = double;
        stale.insert(root);
        let stale_bytes = stale.to_text();
        let deep_project = Project {
            artifacts: &[deep_artifact],
            ..project
        };
        // A diagnostic-only read can hit a browser cap just like a required read.
        assert!(matches!(
            request(
                &mut adapter,
                3,
                load(Project {
                    lock: Some(stale_bytes.as_bytes()),
                    ..deep_project
                }),
            ),
            Outcome::Host(HostTag::BrowserResourceLimit)
        ));
        let mut root = stale.entry(file, "Main").expect("Main pin").clone();
        root.contract_key = contract_key;
        stale.insert(root);
        let current = stale.to_text();
        assert!(matches!(
            request(
                &mut adapter,
                3,
                load(Project {
                    lock: Some(current.as_bytes()),
                    ..deep_project
                })
            ),
            Outcome::Host(HostTag::BrowserResourceLimit)
        ));

        let broken = broken("browser_broken_example");
        let files = Files::new(&broken, ADD);
        let artifacts = files.artifacts();
        let project = files.project(ADD, &artifacts);
        assert_eq!(velme(&broken, &["test", ADD, "--locked"]).code, 3);
        let _ = loaded(request(
            &mut adapter,
            4,
            Operation::LoadLocked {
                project,
                goal: "Add",
                purpose: HandlePurpose::default(),
            },
        ));

        let membership = copy("add", "browser_membership");
        let source = br#"language: velme/0.3

type Ratio = Number where 10 / value != 0

goal Divide(r: Ratio) -> Number:
    plan: "Return r."
    examples:
        - Divide(0) == 0
"#;
        fs::write(membership.join(ADD), source).expect("membership source");
        let project = Project {
            source,
            artifacts: &[],
            lock: None,
            ..project
        };
        let cli = velme(&membership, &["check", ADD, "--json"]);
        assert_eq!(codes(&json_of(&cli)), ["VL0204"]);
        assert_eq!(
            bytes(request(&mut adapter, 5, Operation::Check(project))),
            stage_one(&cli.stdout).as_bytes()
        );

        let file = "price_alert.velme";
        let files = Files::new(&repo("examples/probe/price_alert"), file);
        let artifacts = files.artifacts();
        let handle = loaded(request(
            &mut adapter,
            6,
            Operation::LoadLocked {
                project: files.project(file, &artifacts),
                goal: "FetchQuote",
                purpose: HandlePurpose::Run,
            },
        ));
        assert!(matches!(
            request(
                &mut adapter,
                6,
                Operation::Run {
                    handle: &handle,
                    input: Some(br#"{"url": "https://api.example.com/v1/latest"}"#),
                    options: RunOptions::default(),
                }
            ),
            Outcome::Host(HostTag::EffectsUnavailable)
        ));

        let dir = copy("add", "browser_file_input");
        let files = Files::new(&dir, ADD);
        let artifacts = files.artifacts();
        let handle = loaded(request(
            &mut adapter,
            7,
            Operation::LoadLocked {
                project: files.project(ADD, &artifacts),
                goal: "Add",
                purpose: HandlePurpose::Run,
            },
        ));
        let input = br#"{"a":"one","b":2}"#;
        fs::write(dir.join("input.json"), input).expect("input file");
        let cli = velme(
            &dir,
            &[
                "run",
                ADD,
                "--goal",
                "Add",
                "--input",
                "input.json",
                "--locked",
                "--backend",
                "interp",
                "--json",
            ],
        );
        assert_eq!(cli.code, 64);
        assert_eq!(
            bytes(request(
                &mut adapter,
                7,
                Operation::Run {
                    handle: &handle,
                    input: Some(input),
                    options: RunOptions::default(),
                }
            )),
            cli.stdout.as_bytes()
        );
    }
}
