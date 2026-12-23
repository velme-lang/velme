//! The weak-check notice of `velme test` and `velme build` (`tooling/40` R-CLI-41, D-373), through the binary.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use velme_test_support::schema::{assert_cli_envelope, violations};
use velme_test_support::{goal_id, install, program, read, repo, velme_command, wired_goal};

const FILE: &str = "weak.velme";

/// `Chain` calls a goal declared after it, so the build order isn't the source order.
const SOURCE: &str = "language: velme/0.5

goal Chain(n: Number) -> Number:
    call:
        result = Bare(n)

goal Pick(xs: List<Number>) -> List<Number>:
    plan: \"Return no numbers.\"
    check:
        - result is empty and (every x in result has x > 0)
        - if result is not empty then xs is not empty

goal Bare(n: Number) -> Number:
    plan: \"Return n.\"

goal Strong(n: Number) -> Number:
    plan: \"Return n.\"
    check:
        - result == n
";

const CHAIN: &str = "Chain has no check or example, so nothing says which answers are right. Add an example.";
const BARE: &str = "Bare has no check or example, so nothing says which answers are right. Add an example.";
const LIST: &str = "Pick: this check wasn't tested by any case: `(every x in result has x > 0)` (line 10). The list was empty in all 64 cases. Add an example where it isn't.";
const CONDITION: &str = "Pick: this check wasn't tested by any case: `if result is not empty then xs is not empty` (line 11). The condition was false in all 64 cases. Add an example where it is true. If it should never be true, check that directly, without `if`.";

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
fn velme(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Run {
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
        .envs(envs.iter().copied())
        .output()
        .expect("velme runs");
    Run {
        stdout: String::from_utf8(out.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(out.stderr).expect("stderr is UTF-8"),
        code: out.status.code().expect("an exit code"),
    }
}

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("weak-checks").join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch directory");
    dir
}

/// A project of `source` whose goals are locked with these bodies, and its wired goals with the compiler's.
fn project(test: &str, source: &str, bodies: &[(&str, Value)]) -> PathBuf {
    let dir = scratch(test);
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

fn input(name: &str) -> Value {
    json!({"kind": "input", "name": name})
}

fn none() -> Value {
    json!({"kind": "list", "of": {"t": "Number"}, "items": []})
}

fn weak_project(test: &str) -> PathBuf {
    let bodies = [("Pick", none()), ("Bare", input("n")), ("Strong", input("n"))];
    project(test, SOURCE, &bodies)
}

fn notices(envelope: &Value) -> Vec<&str> {
    let lines = envelope["notices"].as_array().expect("notices");
    lines.iter().map(|line| line.as_str().expect("text")).collect()
}

fn result<'v>(envelope: &'v Value, goal: &str) -> &'v Value {
    let results = envelope["results"].as_array().expect("results");
    results.iter().find(|r| r["goal"] == goal).expect("the goal's result")
}

/// The kind and quoted source of each weak check of `goal`, or `None` without the field.
fn weak(envelope: &Value, goal: &str) -> Option<Vec<(String, String)>> {
    let checks = result(envelope, goal).get("weak_checks")?.as_array().expect("an array");
    Some(
        checks
            .iter()
            .map(|check| {
                let at = |key: &str| usize::try_from(check["span"][key].as_u64().expect("an offset")).expect("fits");
                let kind = check["kind"].as_str().expect("a kind").to_owned();
                (kind, SOURCE[at("start")..at("end")].to_owned())
            })
            .collect(),
    )
}

fn pairs(expected: &[(&str, &str)]) -> Option<Vec<(String, String)>> {
    let owned = |(kind, text): &(&str, &str)| ((*kind).to_owned(), (*text).to_owned());
    Some(expected.iter().map(owned).collect())
}

fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).expect("directory") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.insert(path.clone(), fs::read(&path).expect("file"));
            }
        }
    }
    files
}

/// The `✓` line of `goal` and every line indented under it.
fn under<'t>(text: &'t str, goal: &str) -> Vec<&'t str> {
    let mut lines = text.lines().skip_while(|line| !line.starts_with(&format!("{goal}  ✓")));
    lines.next().expect("the goal's line");
    lines.take_while(|line| line.starts_with("  ")).map(str::trim).collect()
}

/// `test` and `build` on current locks list each weak check once, typed in its goal's result and worded in `notices[]`, in
/// source order, and change nothing else: the statuses, the exit code and every file stay as they are (AC-CLI-54).
#[test]
fn ac_cli_54_test_and_build_report_weak_checks_in_json_and_change_nothing_else() {
    let dir = weak_project("json");
    let before = tree(&dir);
    for args in [
        &["test", FILE][..],
        &["test", FILE, "--locked"],
        &["test", FILE, "--build"],
        &["build", FILE],
        &["build", FILE, "--locked"],
        &["build", FILE, "--offline"],
    ] {
        let run = velme(&dir, &[args, &["--json"]].concat(), &[]);
        assert_eq!(run.code, 0, "{args:?}: {}{}", run.stdout, run.stderr);
        let envelope = run.json();
        assert_eq!(envelope["status"], "ok", "{args:?}");
        assert_eq!(notices(&envelope), [CHAIN, LIST, CONDITION, BARE], "{args:?}");
        assert_eq!(weak(&envelope, "Chain"), pairs(&[("no_check_or_example", "Chain")]));
        assert_eq!(weak(&envelope, "Bare"), pairs(&[("no_check_or_example", "Bare")]));
        assert_eq!(
            weak(&envelope, "Pick"),
            pairs(&[
                ("list_always_empty", "(every x in result has x > 0)"),
                ("condition_never_true", "if result is not empty then xs is not empty"),
            ])
        );
        // Looked at, and nothing weak: an empty list, not an absent field (P12b review M1).
        assert_eq!(result(&envelope, "Strong")["weak_checks"], json!([]), "{args:?}");
        assert_eq!(
            result(&envelope, "Bare")["weak_checks"][0]["span"],
            json!({"start": SOURCE.find("Bare(n: ").expect("the name"),
                   "end": SOURCE.find("Bare(n: ").expect("the name") + 4, "line": 13, "column": 6})
        );
        assert!(tree(&dir) == before, "{args:?} changed a file");
    }
}

/// A person reads each notice once, under its goal's `✓` line; `-q` drops both together (AC-CLI-55).
#[test]
fn ac_cli_55_a_notice_stands_under_its_goals_line_and_goes_with_it_under_quiet() {
    let dir = weak_project("human");
    for args in [&["test", FILE][..], &["test", FILE, "--build"], &["build", FILE]] {
        let run = velme(&dir, args, &[]);
        assert_eq!(run.code, 0, "{args:?}: {}{}", run.stdout, run.stderr);
        // With `--build`, the test's own lines come after the build's.
        let tested = run.stdout.rfind("Chain  ✓").expect("a line for Chain");
        let shown = if args[0] == "test" {
            &run.stdout[tested..]
        } else {
            &run.stdout
        };
        assert_eq!(under(shown, "Chain"), [format!("note: {CHAIN}")], "{}", run.stdout);
        assert_eq!(
            under(shown, "Pick"),
            [format!("note: {LIST}"), format!("note: {CONDITION}")],
            "{}",
            run.stdout
        );
        assert_eq!(under(shown, "Bare"), [format!("note: {BARE}")], "{}", run.stdout);
        assert_eq!(under(shown, "Strong"), [""; 0]);
        assert_eq!(run.stdout.matches("  note: ").count(), 4, "{}", run.stdout);
        assert!(!run.stderr.contains("tested by any"), "{}", run.stderr);

        let quiet = velme(&dir, &[args, &["-q"]].concat(), &[]);
        assert_eq!(
            (quiet.code, quiet.stdout.as_str()),
            (0, ""),
            "{args:?}: {}",
            quiet.stderr
        );
        assert!(!quiet.stderr.contains("tested by any"), "{}", quiet.stderr);
    }
}

/// `test --build --goal` reports the goal it tests, and the build the others, still once each and in source order.
#[test]
fn testing_one_goal_after_a_build_still_reports_each_weak_check_once() {
    let dir = weak_project("one_goal");
    let args = ["test", FILE, "--goal", "Pick"];
    assert_eq!(
        notices(&velme(&dir, &[&args[..], &["--json"]].concat(), &[]).json()),
        [LIST, CONDITION]
    );
    let envelope = velme(&dir, &[&args[..], &["--build", "--json"]].concat(), &[]).json();
    assert_eq!(notices(&envelope), [CHAIN, LIST, CONDITION, BARE]);
    assert_eq!(envelope["results"].as_array().map(Vec::len), Some(1));
}

/// A build a run delegates carries the notices only: the run's own result says nothing of them. A build that stops keeps
/// its own entries, and a run without `--build` tests nothing (AC-CLI-56).
#[test]
fn ac_cli_56_run_build_carries_the_notices_and_no_field() {
    let dir = weak_project("run_build");
    for command in ["run", "trace"] {
        let args = [command, FILE, "--goal", "Strong", "--arg", "n=1"];
        let envelope = velme(&dir, &[&args[..], &["--build", "--json"]].concat(), &[]).json();
        assert_eq!(notices(&envelope), [CHAIN, LIST, CONDITION, BARE], "{command}");
        assert_eq!(weak(&envelope, "Strong"), None);
        let envelope = velme(&dir, &[&args[..], &["--json"]].concat(), &[]).json();
        assert_eq!(notices(&envelope), [""; 0], "{command}");
    }
    let args = ["run", FILE, "--goal", "Strong", "--arg", "n=1", "--build"];
    let run = velme(&dir, &args, &[]);
    assert_eq!(under(&run.stdout, "Bare"), [format!("note: {BARE}")], "{}", run.stdout);

    // P12b fix B1: a build that stops the run reports its own entries, `weak_checks` included.
    let dir = weak_project("run_build_stopped");
    // The lock entry of `Strong` is stale, and offline nothing can be built again.
    let (before, strong) = SOURCE.split_once("goal Strong").expect("the last goal");
    let source = format!("{before}goal Strong{}", strong.replace("Return n.", "Give n back."));
    fs::write(dir.join(FILE), &source).expect("source");
    for command in ["run", "trace"] {
        let args = [
            command,
            FILE,
            "--goal",
            "Bare",
            "--arg",
            "n=1",
            "--build",
            "--offline",
            "--json",
        ];
        let run = velme(&dir, &args, &[]);
        assert_eq!(run.code, 2, "{command}: {}{}", run.stdout, run.stderr);
        let envelope = run.json();
        assert_eq!(notices(&envelope), [CHAIN, LIST, CONDITION, BARE], "{command}");
        assert_eq!(weak(&envelope, "Bare"), pairs(&[("no_check_or_example", "Bare")]));
        assert_eq!(weak(&envelope, "Pick").map(|found| found.len()), Some(2));
        let strong = result(&envelope, "Strong");
        assert_eq!((&strong["status"], strong.get("weak_checks")), (&json!("failed"), None));
    }
}

/// P12 gate F3: so do `run --build` and `trace --build` when they stop at a missing secret after the build (AC-CLI-56).
/// Windows refuses a saved fetch approval, so no such run gets that far there.
#[cfg(unix)]
#[test]
fn a_build_before_a_missing_secret_carries_the_notices() {
    let dir = weak_project("run_build_no_secret");
    let args = ["run", FILE, "--goal", "Strong", "--arg", "n=1", "--build"];
    let built = velme(&dir, &args, &[]).stdout;
    assert!(built.contains(BARE), "{built}");

    let dir = weak_project("run_build_secret");
    let source = SOURCE.replace(
        "goal Strong(n: Number) -> Number:\n",
        "goal Strong(n: Number) -> Number:\n    effects fetch\n",
    );
    let program = program(&source);
    fs::write(dir.join(FILE), &source).expect("source");
    let mut strong =
        serde_json::to_value(wired_goal(&program, goal_id(&program, "Strong")).expect("shell")).expect("IR");
    strong["body"] = input("n");
    install(&dir, FILE, &program, &strong.to_string());
    let config = "[effects]\nfetch = [\"a.example\"]\n[effects.fetch_auth]\n\"a.example\" = { secret = \"absent\", as = \"bearer\" }\n";
    fs::write(dir.join("velme.toml"), config).expect("config");
    let home = user("run_build_secret_user");
    let envs: Vec<_> = home.iter().map(|(name, value)| (*name, value.as_str())).collect();
    approved(&dir, &envs);
    for command in ["run", "trace"] {
        let args = [command, FILE, "--goal", "Strong", "--arg", "n=1", "--build"];
        let run = velme(&dir, &args, &envs);
        assert_eq!(run.code, 3, "{command}: {}{}", run.stdout, run.stderr);
        assert!(run.stderr.contains("VL0804"), "{}", run.stderr);
        assert!(
            !run.stdout.is_empty() && built.starts_with(&run.stdout),
            "{}",
            run.stdout
        );
        let envelope = velme(&dir, &[&args[..], &["--json"]].concat(), &envs).json();
        assert_eq!(notices(&envelope), [CHAIN, LIST, CONDITION, BARE], "{command}");
        assert_eq!(envelope["results"], json!([]));
    }
}

/// The environment of a user with a config directory of their own, where `velme allow` saves its approval.
#[cfg(unix)]
fn user(test: &str) -> Vec<(&'static str, String)> {
    let home = scratch(test).to_str().expect("UTF-8").to_owned();
    ["HOME", "XDG_CONFIG_HOME", "APPDATA"]
        .map(|name| (name, home.clone()))
        .to_vec()
}

#[cfg(unix)]
fn approved(dir: &Path, envs: &[(&str, &str)]) {
    let allow = velme(dir, &["allow", "--yes"], envs);
    assert_eq!(allow.code, 0, "{}{}", allow.stdout, allow.stderr);
}

/// P12 gate F3: a build that succeeded is reported beside the setup failure that follows it. Every secret that is set is
/// masked in that report, as a run that started would, even when the missing one is what the run looks for first.
#[cfg(unix)]
#[test]
fn a_missing_secret_keeps_the_builds_report_and_masks_the_others() {
    const VALUE: &str = "kept-4711-token";
    // The comment is a warning of the file itself, kept beside the failure.
    let source = format!(
        "language: velme/0.5

goal Ask(n: Number) -> Text:
    effects fetch
    plan: \"Return done.\"
    check:
        - if result == \"{VALUE}\" then n > 0
# \u{202e}
"
    );
    let done = json!({"kind": "literal", "type": {"t": "Text"}, "value": "done"});
    // The path holds the value too.
    let dir = project(VALUE, &source, &[("Ask", done)]);
    let config = "[effects]\nfetch = [\"a.example\", \"b.example\"]\n[effects.fetch_auth]\n\"a.example\" = { secret = \"absent\", as = \"bearer\" }\n\"b.example\" = { secret = \"shared\", as = \"bearer\" }\n";
    fs::write(dir.join("velme.toml"), config).expect("config");
    let home = user("missing-secret-user");
    let mut envs: Vec<_> = home.iter().map(|(name, value)| (*name, value.as_str())).collect();
    approved(&dir, &envs);
    let file = dir.join(FILE);
    let file = file.to_str().expect("UTF-8");
    let quoted = format!("{VALUE}\" then n");
    let [line_feed, carriage_return, spaced] = [format!("{VALUE}\n"), format!("{VALUE}\r"), format!(" {VALUE}\t")];
    for (set, value) in [
        // Usable, and rejected as a bearer token: both are masked.
        (VALUE, VALUE),
        (&quoted, &quoted),
        // P12 gate review 1: rejected for the whitespace around it, which the file doesn't have.
        (&line_feed, VALUE),
        (&carriage_return, VALUE),
        (&spaced, VALUE),
    ] {
        envs.push(("VELME_SECRET_SHARED", set));
        for command in ["run", "trace"] {
            let args = [command, file, "--goal", "Ask", "--arg", "n=1"];
            let human = velme(&dir, &[&args[..], &["--build"]].concat(), &envs);
            assert_eq!(human.code, 3, "{}{}", human.stdout, human.stderr);
            let lines = under(&human.stdout, "Ask");
            assert!(lines.len() == 1 && lines[0].contains("«shared»"), "{}", human.stdout);
            assert!(human.stdout.contains("1 goals up to date"), "{}", human.stdout);
            assert!(
                human.stderr.contains("VL0107") && human.stderr.contains("VL0804"),
                "{}",
                human.stderr
            );
            let quiet = velme(&dir, &[&args[..], &["--build", "-q"]].concat(), &envs);
            assert_eq!((quiet.code, quiet.stdout.as_str()), (3, ""));

            let json = velme(&dir, &[&args[..], &["--build", "--json"]].concat(), &envs);
            assert_eq!(json.code, 3, "{}", json.stdout);
            let envelope = json.json();
            let lines = notices(&envelope);
            assert!(lines.len() == 1 && lines[0].contains("«shared»"), "{lines:?}");
            assert_eq!(envelope["summary"]["lock_hits"], 1);
            assert_eq!(envelope["results"], json!([]));
            let codes: Vec<_> = envelope["diagnostics"]
                .as_array()
                .expect("diagnostics")
                .iter()
                .map(|d| &d["code"])
                .collect();
            assert_eq!(codes, ["VL0107", "VL0804"]);
            for text in [&human.stdout, &human.stderr, &json.stdout, &json.stderr] {
                assert!(!text.contains(value), "{text}");
            }

            // Without `--build` nothing was built, so nothing is added.
            let plain = velme(&dir, &[&args[..], &["--json"]].concat(), &envs);
            assert_eq!(plain.code, 3);
            let envelope = plain.json();
            assert_eq!((notices(&envelope).len(), envelope.get("summary")), (0, None));
            assert_eq!(velme(&dir, &args, &envs).stdout, "");
        }
        envs.pop();
    }

    // P12 gate review 2: a blank value masks nothing, so the report is the one of a secret that isn't set.
    let blank = [&envs[..], &[("VELME_SECRET_SHARED", " ")]].concat();
    for command in ["run", "trace"] {
        let args = [command, file, "--goal", "Ask", "--arg", "n=1", "--build"];
        let run = velme(&dir, &args, &blank);
        assert_eq!(run.code, 3, "{}{}", run.stdout, run.stderr);
        assert!(under(&run.stdout, "Ask")[0].contains(VALUE), "{}", run.stdout);
        // The excerpt of the warning.
        assert!(run.stderr.contains(" 8 │ # "), "{}", run.stderr);
        let unset = velme(&dir, &args, &envs);
        assert_eq!((run.stdout, run.stderr), (unset.stdout, unset.stderr));
        let args = [&args[..], &["--json"]].concat();
        assert_eq!(velme(&dir, &args, &blank).stdout, velme(&dir, &args, &envs).stdout);
    }
}

/// P12 gate F3: a send route that no longer matches its approved pin is masked the same way, by its last part too.
#[cfg(unix)]
#[test]
fn a_refused_send_pin_keeps_the_builds_report_and_masks_the_route() {
    let source = "language: velme/0.5

goal Tell(n: Number) -> Text:
    effects send
    plan: \"Return done.\"
    check:
        - if result == \"rotated-4711\" then n > 0
";
    let done = json!({"kind": "literal", "type": {"t": "Text"}, "value": "done"});
    let dir = project("send-pin", source, &[("Tell", done)]);
    let config = "[effects.send]\nalerts = { origin = \"https://hooks.example.net\", path = \"/hooks/{secret_path}\", methods = [\"POST\"], secret = \"hook\", as = \"url\" }\n";
    fs::write(dir.join("velme.toml"), config).expect("config");
    let home = user("send-pin-user");
    let mut envs: Vec<_> = home.iter().map(|(name, value)| (*name, value.as_str())).collect();
    envs.push(("VELME_SECRET_HOOK", "https://hooks.example.net/hooks/original"));
    approved(&dir, &envs);
    envs.pop();
    envs.push(("VELME_SECRET_HOOK", "https://hooks.example.net/hooks/rotated-4711"));
    let args = ["run", FILE, "--goal", "Tell", "--arg", "n=1", "--build"];
    let human = velme(&dir, &args, &envs);
    assert_eq!(human.code, 3, "{}{}", human.stdout, human.stderr);
    assert!(
        human.stderr.contains("missing its approved pin or has changed"),
        "{}",
        human.stderr
    );
    let lines = under(&human.stdout, "Tell");
    assert!(lines.len() == 1 && lines[0].contains("«"), "{}", human.stdout);
    let json = velme(&dir, &[&args[..], &["--json"]].concat(), &envs);
    let envelope = json.json();
    assert!(notices(&envelope)[0].contains("«"), "{}", json.stdout);
    for text in [&human.stdout, &human.stderr, &json.stdout, &json.stderr] {
        assert!(!text.contains("rotated-4711"), "{text}");
    }
}

/// The reports are byte-identical for every `--jobs` and backend and on a second run (AC-CLI-57, INV-3).
#[test]
fn ac_cli_57_the_report_is_the_same_for_every_jobs_value_and_backend() {
    let dir = weak_project("same");
    let bare = |args: &[&str]| {
        let run = velme(&dir, &[args, &["--json"]].concat(), &[]);
        assert_eq!(run.code, 0, "{args:?}: {}{}", run.stdout, run.stderr);
        run.stdout
    };
    let first = bare(&["test", FILE, "--jobs", "1"]);
    assert!(first.contains("list_always_empty"));
    for args in [
        &["test", FILE, "--jobs", "1"][..],
        &["test", FILE, "--jobs", "4"],
        &["test", FILE, "--backend", "wasm"],
        &["test", FILE, "--backend", "auto"],
    ] {
        assert_eq!(bare(args), first, "{args:?}");
    }
}

/// A goal that fails has no `weak_checks` and no notice, its siblings keep theirs, and `--mutants` never has any
/// (AC-CLI-58).
#[test]
fn ac_cli_58_a_failed_goal_and_a_mutation_analysis_report_no_weak_checks() {
    let source = "language: velme/0.5

goal Wrong(n: Number) -> Number:
    plan: \"Return n.\"
    check:
        - if n != n then result == 0
    examples:
        - Wrong(1) == 2

goal Never(n: Number) -> Number:
    plan: \"Return n.\"
    check:
        - if n != n then result == 0
";
    let dir = project("failed", source, &[("Wrong", input("n")), ("Never", input("n"))]);
    // The last one stops at the failed build, whose report stands for the test's.
    for args in [
        &["test", FILE, "--json", "--locked"][..],
        &["build", FILE, "--json", "--locked"],
        &["test", FILE, "--json", "--build", "--offline"],
    ] {
        let run = velme(&dir, args, &[]);
        assert_ne!(run.code, 0, "{args:?}");
        let envelope = run.json();
        let wrong = result(&envelope, "Wrong");
        assert_eq!((&wrong["status"], wrong.get("weak_checks")), (&json!("failed"), None));
        assert_eq!(
            result(&envelope, "Never")["weak_checks"][0]["kind"],
            "condition_never_true"
        );
        let lines = notices(&envelope);
        assert!(lines.len() == 1 && lines[0].starts_with("Never: "), "{lines:?}");
    }
    let envelope = velme(&dir, &["test", FILE, "--goal", "Never", "--mutants", "--json"], &[]).json();
    assert!(result(&envelope, "Never").get("mutation").is_some());
    assert_eq!(result(&envelope, "Never").get("weak_checks"), None);
    assert_eq!(notices(&envelope), [""; 0]);
}

/// When every case was left out for reaching a `send`, no part of a check is called weak: nothing completed (R-CHK-18).
/// The omission notice already says so.
#[test]
fn a_goal_whose_cases_were_all_omitted_has_no_weak_part() {
    let source = r#"language: velme/0.5

goal Alert(flag: Boolean) -> Boolean:
    effects send
    plan: "Notify the recipient."
    examples:
        - Alert(true) == true given:
            notify("alerts", "{}", "fixture") == true

goal Relay(flag: Boolean) -> Boolean:
    effects send
    call:
        result = Alert(flag)
    check:
        - if 1 > 2 then result == flag
"#;
    let args = ["alerts", "{}", "fixture"].map(|text| json!({"kind":"literal","type":{"t":"Text"},"value":text}));
    let body = json!({"kind":"effect","op":"notify","args":args});
    let dir = project("omitted", source, &[("Alert", body)]);
    for command in ["test", "build"] {
        let run = velme(&dir, &[command, FILE, "--locked", "--json"], &[]);
        assert_eq!(run.code, 0, "{command}: {}{}", run.stdout, run.stderr);
        let envelope = run.json();
        assert_eq!(result(&envelope, "Relay").get("weak_checks"), None, "{command}");
        let lines = notices(&envelope);
        assert!(
            lines.len() == 2 && lines[1].starts_with("Relay: Omitted "),
            "{command}: {lines:?}"
        );
    }
}

/// A goal with neither a check nor an example is reported even when every case was omitted (P12b review M1).
#[test]
fn a_bare_goal_whose_cases_were_all_omitted_is_still_reported() {
    let source = r#"language: velme/0.5

goal Alert(flag: Boolean) -> Boolean:
    effects send
    plan: "Notify the recipient."
    examples:
        - Alert(true) == true given:
            notify("alerts", "{}", "fixture") == true

goal Relay(flag: Boolean) -> Boolean:
    effects send
    call:
        result = Alert(flag)
"#;
    let args = ["alerts", "{}", "fixture"].map(|text| json!({"kind":"literal","type":{"t":"Text"},"value":text}));
    let body = json!({"kind":"effect","op":"notify","args":args});
    let dir = project("omitted_bare", source, &[("Alert", body)]);
    let envelope = velme(&dir, &["test", FILE, "--locked", "--json"], &[]).json();
    let relay = &result(&envelope, "Relay")["weak_checks"];
    assert_eq!(relay.as_array().map(Vec::len), Some(1));
    assert_eq!(relay[0]["kind"], "no_check_or_example");
}

/// The omission notice and the weak checks of one goal stand together, goal by goal in source order (R-CLI-15).
#[test]
fn a_goals_omission_and_weak_check_notices_stand_together() {
    let source = r#"language: velme/0.5

goal Alert(flag: Boolean) -> Boolean:
    effects send
    plan: "Notify the recipient."
    check:
        - if 1 > 2 then result == flag
    examples:
        - Alert(true) == true given:
            notify("alerts", "{}", "fixture") == true

goal Bare(n: Number) -> Number:
    plan: "Return n."
"#;
    let args = ["alerts", "{}", "fixture"].map(|text| json!({"kind":"literal","type":{"t":"Text"},"value":text}));
    let body = json!({"kind":"effect","op":"notify","args":args});
    let dir = project("beside", source, &[("Alert", body), ("Bare", input("n"))]);
    for command in ["test", "build"] {
        let envelope = velme(&dir, &[command, FILE, "--locked", "--json"], &[]).json();
        let lines = notices(&envelope);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].starts_with("Alert: Omitted "), "{lines:?}");
        assert!(
            lines[1].starts_with("Alert: this check") && lines[1].contains("in the only case."),
            "{lines:?}"
        );
        assert_eq!(lines[2], BARE);
    }
}

/// `weak_checks[].kind` is an open set, unlike the closed enums of D-111: a later kind still validates, while the
/// field on a failed goal doesn't. An empty list says the checks were looked at (R-CLI-41, D-373).
#[test]
fn the_schema_keeps_the_kinds_open_and_the_field_off_a_failed_goal() {
    let schema: Value = serde_json::from_str(&read(&repo("docs/schemas/velme-cli-1.schema.json"))).expect("the schema");
    let envelope = |status: &str, checks: Value| {
        json!({"format": "velme-cli/1", "status": status, "diagnostics": [], "notices": [], "results": [
            {"goal": "G", "status": status, "diagnostics": [], "weak_checks": checks}
        ]})
    };
    let entry = |kind: &str| json!([{"kind": kind, "span": {"start": 1, "end": 2, "line": 1, "column": 2}}]);
    assert_eq!(
        violations(&schema, &envelope("ok", entry("list_always_empty"))),
        [""; 0]
    );
    assert_eq!(violations(&schema, &envelope("ok", entry("a_later_kind"))), [""; 0]);
    assert_eq!(violations(&schema, &envelope("ok", json!([]))), [""; 0]);
    assert!(!violations(&schema, &envelope("ok", json!([{"kind": "list_always_empty"}]))).is_empty());
    assert!(!violations(&schema, &envelope("failed", entry("list_always_empty"))).is_empty());
    assert!(!violations(&schema, &envelope("failed", json!([]))).is_empty());
}

/// The builds that make an artifact or take one from the store report as one on a current lock does.
#[cfg(feature = "test-provider")]
#[test]
fn a_synthesized_a_compiled_and_a_stored_goal_are_reported_too() {
    let dir = scratch("made");
    fs::write(dir.join(FILE), SOURCE).expect("source");
    fs::write(dir.join("velme.toml"), "[synthesis]\nreply_format = \"ir-json\"\n").expect("velme.toml");
    let reply = |body: Value| json!({ "body": body }).to_string();
    let replies = [reply(none()), reply(input("n")), reply(input("n"))];
    let script = dir.join("script.json");
    fs::write(&script, serde_json::to_string(&replies).expect("JSON")).expect("script");
    let script = script.to_string_lossy();
    let envs = [("VELME_SYNTH_SCRIPT", &*script)];
    let args = ["build", FILE, "--provider", "scripted", "--json"];
    for (made, from_store) in [(3, 0), (0, 3)] {
        let run = velme(&dir, &args, &envs);
        assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
        let envelope = run.json();
        assert_eq!(envelope["summary"]["synthesized"], made);
        assert_eq!(envelope["summary"]["store_hits"], from_store);
        let lines = notices(&envelope);
        assert!(lines.ends_with(&[CHAIN, LIST, CONDITION, BARE]), "{lines:?}");
        assert_eq!(weak(&envelope, "Chain"), pairs(&[("no_check_or_example", "Chain")]));
        assert_eq!(weak(&envelope, "Pick").map(|found| found.len()), Some(2));
        fs::remove_file(dir.join("velme.lock")).expect("the lock is removed");
    }
}
