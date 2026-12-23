//! The shortcut probe of `velme test --shortcuts` (`tooling/40` R-CLI-42, D-374), through the binary.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use velme_test_support::ir_json::{binary, input, literal};
use velme_test_support::schema::{assert_cli_envelope, violations};
use velme_test_support::{goal_id, install, program, read, repo, velme_command, wired_goal};

const FILE: &str = "shortcuts.velme";

const SOURCE: &str = "language: velme/0.5

goal Double(n: Number) -> Number:
    plan: \"Return twice n.\"
    check:
        - if n == 1 then result == 2
    examples:
        - Double(1) == 2
        - Double(2) == 4

goal Same(n: Number) -> Number:
    plan: \"Return n.\"
    check:
        - result == n

goal Strict(n: Number) -> Number:
    plan: \"Return n plus one.\"
    check:
        - result == n + 1

goal Wire(n: Number) -> Number:
    call:
        result = Double(n)

goal Day(n: Number) -> Date:
    plan: \"Return the first day of 2026.\"

goal Either(a: Number, b: Number) -> Number?:
    plan: \"Return a.\"
    examples:
        - Either(1, 2) == 1
";

struct Run {
    stdout: String,
    stderr: String,
    code: i32,
}

impl Run {
    fn json(&self) -> Value {
        let envelope: Value = serde_json::from_str(&self.stdout).expect("JSON");
        assert_cli_envelope(&envelope);
        envelope
    }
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

/// A project of `source` whose goals are locked with these bodies, and its wired goals with the compiler's.
fn project(test: &str, source: &str, bodies: &[(&str, Value)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("shortcuts").join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch directory");
    fs::write(dir.join(FILE), source).expect("source");
    let program = program(source);
    for goal in &program.goals {
        let shell = wired_goal(&program, goal_id(&program, &goal.name)).expect("an IR shell");
        let mut ir = serde_json::to_value(shell).expect("IR JSON");
        if let Some((_, body)) = bodies.iter().find(|(name, _)| *name == goal.name) {
            ir["body"] = body.clone();
        }
        install(&dir, FILE, &program, &ir.to_string());
    }
    dir
}

fn bodies() -> [(&'static str, Value); 5] {
    [
        ("Double", binary("mul", input("n"), literal(2))),
        ("Same", input("n")),
        ("Strict", binary("add", input("n"), literal(1))),
        (
            "Day",
            json!({"kind": "literal", "type": {"t": "Date"}, "value": "2026-01-01"}),
        ),
        ("Either", input("a")),
    ]
}

fn sample(test: &str) -> PathBuf {
    project(test, SOURCE, &bodies())
}

fn result<'v>(envelope: &'v Value, goal: &str) -> &'v Value {
    let results = envelope["results"].as_array().expect("results");
    results.iter().find(|r| r["goal"] == goal).expect("the goal's result")
}

/// Every file under `dir` with its bytes.
fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).expect("directory") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            files.extend(tree(&path));
        } else {
            files.insert(path.clone(), fs::read(&path).expect("file"));
        }
    }
    files
}

#[test]
fn ac_cli_59_shortcuts_needs_current_locks_and_refuses_other_modes_early() {
    let dir = sample("flags");
    let lock = dir.join("velme.lock");
    let current = fs::read(&lock).expect("lock");
    fs::write(&lock, "not a lock").expect("corrupt lock");
    // Both the missing source and the unusable lock would fail if the command started setting up.
    for (flags, message) in [
        (
            &["--build", "--provider", "external", "--external-url", "invalid"][..],
            "`--build` can't be used here: it can't be combined with `--shortcuts`.",
        ),
        (
            &["--backend", "wasm"],
            "`--backend` can't be used here: this backend can't be used with `--shortcuts`.",
        ),
        (
            &["--backend", "auto"],
            "`--backend` can't be used here: this backend can't be used with `--shortcuts`.",
        ),
        (
            &["--mutants"],
            "`--mutants` can't be used here: it can't be combined with `--shortcuts`.",
        ),
    ] {
        let run = velme(
            &dir,
            &[&["test", "missing.velme", "--shortcuts", "--json"][..], flags].concat(),
        );
        assert_eq!(run.code, 64, "{}", run.stdout);
        let envelope = run.json();
        let diagnostics = envelope["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1, "{flags:?}");
        assert_eq!(diagnostics[0]["code"], "VL0902");
        assert_eq!(diagnostics[0]["message"], message);
        let help = "Use `--backend interp` with `--shortcuts`, or omit `--backend`";
        assert_eq!(
            diagnostics[0]["help"] == help,
            flags[0] == "--backend",
            "{}",
            diagnostics[0]
        );
    }
    let elsewhere = velme(&dir, &["check", FILE, "--shortcuts", "--json"]);
    assert_eq!(elsewhere.code, 64);
    assert_eq!(elsewhere.json()["diagnostics"][0]["code"], "VL0902");

    fs::write(&lock, &current).expect("restore the lock");
    let before = tree(&dir);
    let run = velme(
        &dir,
        &[
            "test",
            FILE,
            "--shortcuts",
            "--locked",
            "--offline",
            "--backend",
            "interp",
            "--jobs",
            "2",
            "--goal",
            "Same",
            "--json",
        ],
    );
    assert_eq!(run.code, 0, "{}", run.stdout);
    assert_eq!(run.json()["results"].as_array().map(Vec::len), Some(1));
    assert_eq!(tree(&dir), before, "nothing is written");

    // Lock problems keep their codes and exits, on the goal that has them.
    fs::write(dir.join(FILE), SOURCE.replace("Return n.\"", "Return n itself.\"")).expect("a changed plan");
    let run = velme(&dir, &["test", FILE, "--shortcuts", "--json"]);
    assert_eq!(run.code, 4, "{}", run.stdout);
    let envelope = run.json();
    assert_eq!(envelope["diagnostics"], json!([]));
    assert_eq!(result(&envelope, "Same")["diagnostics"][0]["code"], "VL0702");
    assert!(!run.stdout.contains("\"shortcuts\""), "{}", run.stdout);
}

const HUMAN: &str = "\
Double  ✓ 2 examples, 62 generated inputs
  Shortcuts tried: 3
  Passed: a table of your 2 examples that answers `2` for everything else
    Your checks and examples accept it, so your checks don't pin this goal down.
    On generated input 1 (`n = 0`), the accepted implementation answers `0`, but the shortcut answers `2`.
    Add a check that rejects this answer. Another example won't help: the table would include it.
Same  ✓ 0 examples, 64 generated inputs
  Shortcuts tried: 2
  Passed: always answering with the input `n`, unchanged
    Your checks and examples accept it, and it gives the same answers as the accepted implementation in every case.
    Either this goal is that simple, or the test inputs are too narrow to show a difference.
Strict  ✓ 0 examples, 64 generated inputs
  Shortcuts tried: 2
  None passed. That isn't proof that your checks are strong: only a few simple shortcuts are tried.
Wire  ✓ 0 examples, 64 generated inputs
  No shortcuts tried: the compiler writes this goal itself, so a shortcut can't take its place.
Day  ✓ 0 examples, 64 generated inputs
  No shortcuts tried: none fits this goal's inputs and output.
Either  ✓ 1 example, 63 generated inputs
  Shortcuts tried: 2
  Passed: a table of your 1 example that answers `1` for everything else
    Your checks and examples accept it, so your checks don't pin this goal down.
    On generated input 1 (`a = 0, b = 0`), the accepted implementation answers `0`, but the shortcut answers `1`.
    Add a check that rejects this answer. Another example won't help: the table would include it.
";

/// P12 gate F1: a table includes every example, so its report asks for a check only. An example can catch the other kinds,
/// so theirs still offers one.
#[test]
fn a_passing_table_never_asks_for_another_example() {
    let table = |test: &str, source: &str| {
        let dir = project(test, source, &bodies());
        let run = velme(&dir, &["test", FILE, "--shortcuts", "--goal", "Double"]);
        assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
        assert!(run.stdout.contains("but the shortcut answers"), "{}", run.stdout);
        assert!(
            run.stdout.contains("Add a check that rejects this answer."),
            "{}",
            run.stdout
        );
        assert!(!run.stdout.contains("Add an example"), "{}", run.stdout);
        run.stdout
    };
    let two = table("table_two", SOURCE);
    assert!(two.contains("a table of your 2 examples"), "{two}");
    assert!(
        two.contains("(`n = 0`), the accepted implementation answers `0`"),
        "{two}"
    );
    let last = "        - Double(2) == 4\n";
    let more = SOURCE.replace(last, &format!("{last}        - Double(0) == 0\n"));
    let three = table("table_three", &more);
    assert!(three.contains("a table of your 3 examples"), "{three}");
    assert!(!three.contains("(`n = 0`)"), "another input now differs: {three}");

    let open = "language: velme/0.5\n\ngoal Double(n: Number) -> Number:\n    plan: \"Return twice n.\"\n";
    let dir = project("table_none", open, &bodies());
    let run = velme(&dir, &["test", FILE, "--shortcuts"]);
    for passed in ["always answering with the input `n`, unchanged", "always answering `0`"] {
        let (_, report) = run.stdout.split_once(passed).expect(passed);
        assert_eq!(
            report.lines().nth(3).map(str::trim),
            Some(OTHER_ADVICE),
            "{}",
            run.stdout
        );
    }
}

const OTHER_ADVICE: &str = "Add an example or a check that tells them apart.";

#[test]
fn ac_cli_60_the_report_reads_in_words_and_in_json() {
    let dir = sample("report");
    let args = ["test", FILE, "--shortcuts"];
    let run = velme(&dir, &args);
    assert_eq!((run.code, run.stderr.as_str()), (0, ""));
    assert_eq!(run.stdout, HUMAN);
    assert_eq!(velme(&dir, &[&args[..], &["-q"]].concat()).stdout, HUMAN);

    let run = velme(&dir, &[&args[..], &["--json"]].concat());
    assert_eq!(run.code, 0, "{}", run.stdout);
    let envelope = run.json();
    assert_eq!(envelope["status"], "ok");
    assert_eq!(envelope["notices"], json!([]));
    assert_eq!(
        result(&envelope, "Double")["shortcuts"],
        json!({
            "examples": 2, "generated_inputs": 62,
            "tried": [{"kind": "example_table"}, {"kind": "input", "parameter": "n"}, {"kind": "zero"}],
            "passed": [{"kind": "example_table", "fallback": 2, "differs": {
                "case": {"kind": "generated", "index": 0},
                "inputs": [{"name": "n", "value": 0}], "accepted": 0, "shortcut": 2
            }}]
        })
    );
    // The same answers in every case: no `differs`.
    assert_eq!(
        result(&envelope, "Same")["shortcuts"],
        json!({
            "examples": 0, "generated_inputs": 64,
            "tried": [{"kind": "input", "parameter": "n"}, {"kind": "zero"}],
            "passed": [{"kind": "input", "parameter": "n"}]
        })
    );
    assert_eq!(result(&envelope, "Strict")["shortcuts"]["passed"], json!([]));
    for goal in ["Wire", "Day"] {
        let expected = json!({"examples": 0, "generated_inputs": 64, "tried": [], "passed": []});
        assert_eq!(result(&envelope, goal)["shortcuts"], expected, "{goal}");
    }
    values_are_cut_in_words_and_whole_in_json();
}

/// A long answer is cut as every display cuts one (R-RUN-20), `nothing` is a fallback of its own, and a goal whose
/// cases were all omitted says so.
fn values_are_cut_in_words_and_whole_in_json() {
    let long = "x".repeat(300);
    let source = format!(
        "language: velme/0.5

goal Long(n: Number) -> Text:
    plan: \"Return x 300 times for 1, else nothing at all.\"
    examples:
        - Long(1) == \"{long}\"

goal Maybe(n: Number) -> Number?:
    plan: \"Return n, or nothing for 7.\"
    examples:
        - Maybe(7) == nothing

goal Start() -> Date:
    plan: \"Return the first day of 2026.\"
    examples:
        - Start() == \"2026-01-01\"

goal Quiet(flag: Boolean) -> Boolean:
    effects send
    plan: \"Notify the recipient.\"
"
    );
    let text = |value: &str| json!({"kind": "literal", "type": {"t": "Text"}, "value": value});
    let when = |n: i64, then: Value, otherwise: Value| json!({"kind": "if", "cond": binary("eq", input("n"), literal(n)), "then": then, "else": otherwise});
    let nothing = json!({"kind": "literal", "type": {"t": "Nothing"}, "value": null});
    let send = json!({"kind": "effect", "op": "notify", "args": [text("alerts"), text("{}"), text("fixture")]});
    let dir = project(
        "values",
        &source,
        &[
            ("Long", when(1, text(&long), text(""))),
            ("Maybe", when(7, nothing, input("n"))),
            (
                "Start",
                json!({"kind": "literal", "type": {"t": "Date"}, "value": "2026-01-01"}),
            ),
            ("Quiet", send),
        ],
    );
    let human = velme(&dir, &["test", FILE, "--shortcuts"]);
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert!(human.stdout.contains("…(+"), "{}", human.stdout);
    assert!(!human.stdout.contains(&long), "{}", human.stdout);
    let nothing_tried = "\
Start  ✓ 1 example, 0 generated inputs
  No shortcuts tried: no generated input ran, and a table of your examples always passes your examples.
Quiet  ✓ 0 examples, 0 generated inputs
  No shortcuts tried: no test case finished.
";
    assert!(human.stdout.ends_with(nothing_tried), "{}", human.stdout);
    let envelope = velme(&dir, &["test", FILE, "--shortcuts", "--json"]).json();
    assert_eq!(result(&envelope, "Long")["shortcuts"]["passed"][0]["fallback"], long);
    let maybe = result(&envelope, "Maybe")["shortcuts"]["passed"][0]
        .as_object()
        .expect("the table passed");
    assert_eq!(maybe.get("fallback"), Some(&Value::Null));
    assert_eq!(result(&envelope, "Quiet")["shortcuts"]["tried"], json!([]));
}

#[test]
fn ac_cli_61_only_a_completed_probe_reports_and_always_the_same_bytes() {
    let dir = sample("complete");
    let probe = |jobs| velme(&dir, &["test", FILE, "--shortcuts", "--json", "--jobs", jobs]);
    let first = probe("1");
    assert_eq!(first.code, 0, "shortcuts that pass don't fail the command");
    for jobs in ["1", "4"] {
        assert_eq!(probe(jobs).stdout, first.stdout, "--jobs {jobs}");
    }
    let results = first.json()["results"].clone();
    for result in results.as_array().expect("results") {
        for absent in ["weak_checks", "mutation", "branch_coverage"] {
            assert_eq!(result.get(absent), None, "{absent}");
        }
    }
    for other in [&["test", FILE, "--json"][..], &["test", FILE, "--json", "--mutants"]] {
        let run = velme(&dir, other);
        assert_eq!(run.code, 0, "{}", run.stdout);
        assert!(!run.stdout.contains("\"shortcuts\""), "{other:?}");
    }

    // One failing goal, and no goal has a report.
    let mut wrong = bodies();
    wrong[0].1 = literal(2);
    let dir = project("failing", SOURCE, &wrong);
    let run = velme(&dir, &["test", FILE, "--shortcuts", "--json"]);
    assert_eq!(run.code, 3, "{}", run.stdout);
    let envelope = run.json();
    let results = envelope["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    assert_eq!(
        (&results[0]["goal"], &results[0]["status"]),
        (&json!("Double"), &json!("failed"))
    );
    assert_eq!(results[0]["diagnostics"][0]["code"], "VL0502");
    assert_eq!(results[0].get("shortcuts"), None);
}

/// `kind` is an open set, as in `weak_checks` (D-374), and a failed goal has no field.
#[test]
fn the_schema_keeps_the_kinds_open_and_needs_the_whole_shape() {
    let schema: Value = serde_json::from_str(&read(&repo("docs/schemas/velme-cli-1.schema.json"))).expect("the schema");
    let broken = |status: &str, passed: Value| {
        let shortcuts = json!({"examples": 0, "generated_inputs": 1, "tried": [], "passed": [passed]});
        let envelope = json!({"format": "velme-cli/1", "status": status, "diagnostics": [], "notices": [], "results": [
            {"goal": "G", "status": status, "diagnostics": [], "shortcuts": shortcuts}
        ]});
        !violations(&schema, &envelope).is_empty()
    };
    let case = json!({"kind": "generated", "index": 0});
    assert!(!broken("ok", json!({"kind": "zero"})));
    assert!(!broken("ok", json!({"kind": "a_later_kind"})));
    assert!(!broken("ok", json!({"kind": "a_later_kind", "fallback": 1})));
    assert!(!broken("ok", json!({"kind": "example_table", "fallback": null})));
    assert!(
        broken("ok", json!({"kind": "example_table"})),
        "a table always has a constant"
    );
    assert!(
        broken("ok", json!({"kind": "zero", "fallback": 0})),
        "only a table has one"
    );
    assert!(broken("failed", json!({"kind": "zero"})));
    assert!(broken("ok", json!({"parameter": "n"})));
    assert!(
        broken("ok", json!({"kind": "input"})),
        "an input shortcut names its parameter"
    );
    let differs = |inputs: &str| {
        let mut differs = json!({"case": case, "accepted": 1, "shortcut": 0});
        differs[inputs] = json!([]);
        json!({"kind": "zero", "differs": differs})
    };
    assert!(!broken("ok", differs("inputs")));
    assert!(broken("ok", differs("input")));
}

#[test]
fn the_usage_names_the_flag_and_verbose_times_the_probe() {
    let dir = sample("usage");
    let usage = velme(&dir, &[]).stderr;
    assert!(
        usage.contains("velme test FILE --shortcuts [--backend interp] [--goal G]"),
        "{usage}"
    );
    let run = velme(&dir, &["test", FILE, "--shortcuts", "-v"]);
    assert_eq!(run.stdout, HUMAN);
    let phases: Vec<_> = run
        .stderr
        .lines()
        .filter_map(|line| line.strip_prefix("timing: ")?.split_once(' '))
        .map(|(phase, _)| phase)
        .collect();
    assert_eq!(phases, ["parse", "check", "load", "test"]);
}
