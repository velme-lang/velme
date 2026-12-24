//! The signature and the goals that can run in the browser's Check report (`tooling/42` R-WEB-16, R-WEB-18), and the input path of a refused run
//! (`tooling/40` R-CLI-07), through the browser adapter and the `velme` binary.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use velme_ir::Fingerprint;
use velme_runtime::{Lock, Store};
use velme_runtime_core::clock::Clock;
use velme_test_support::ir_json::literal;
use velme_test_support::{goal_id, install, program, velme_command, wired_goal};
use velme_web::{
    Adapter, ArtifactBytes, HandlePurpose, Operation, Outcome, PROTOCOL, Project, Request as WebRequest, RunOptions,
};

const FILE: &str = "orders.velme";

/// Names sort otherwise than they are declared, in every list the signature keeps in source order.
const SOURCE: &str = r#"language: velme/0.5

type Tag = Text one of "zebra", "apple", "mango"
type Qty = Number where value >= 1 and value is whole
type Booking where value.start <= value.finish:
    start: Date
    finish: Date
type Line:
    qty: Qty
    note: Text?
    tags: List<Tag>?
type Order:
    rush: Boolean
    lines: List<Line>
    booked: Booking

goal Zeta(order: Order, coupon: Text?) -> Number:
    plan: "Return one."

goal Alpha() -> Date:
    plan: "Return a fixed day."

goal Mid(weights: List<Number>, days: List<Date?>) -> List<Line>:
    plan: "Return no lines."
"#;

#[derive(Debug)]
struct Still;
impl Clock for Still {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
}

/// [`SOURCE`] with `Zeta` and `Mid` locked, in a directory of its own.
fn project(test: &str) -> PathBuf {
    let empty = json!({"kind": "list", "of": {"t": "Record", "name": "Line"}, "items": []});
    locked_project(test, SOURCE, &[("Zeta", Some(literal(1))), ("Mid", Some(empty))])
}

/// `source` in a directory of its own with each of `goals` locked, a wired one without a body.
fn locked_project(test: &str, source: &str, goals: &[(&str, Option<Value>)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("signature-{}", std::process::id()))
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("project directory");
    fs::write(dir.join(FILE), source).expect("source");
    let program = program(source);
    for (goal, body) in goals {
        let mut ir = serde_json::to_value(wired_goal(&program, goal_id(&program, goal)).expect("IR")).expect("IR");
        if let Some(body) = body {
            ir["body"] = body.clone();
        }
        install(&dir, FILE, &program, &ir.to_string());
    }
    dir
}

fn request(adapter: &mut Adapter, request_id: u64, operation: Operation<'_>) -> Outcome {
    let request = WebRequest {
        protocol: PROTOCOL,
        build_id: "signature-test",
        request_id,
        revision: 1,
        operation,
    };
    adapter.dispatch(request).expect("a reply").outcome
}

fn report(outcome: Outcome) -> String {
    let Outcome::Report(bytes) = outcome else {
        panic!("expected a report: {outcome:?}");
    };
    String::from_utf8(bytes).expect("UTF-8")
}

fn check(source: &str, lock: Option<&str>, config: Option<&str>, artifacts: &[ArtifactBytes<'_>]) -> String {
    let mut adapter = Adapter::new(Arc::new(Still), "signature-test");
    let project = Project {
        path: FILE.as_bytes(),
        source: source.as_bytes(),
        lock: lock.map(str::as_bytes),
        config: config.map(str::as_bytes),
        artifacts,
    };
    report(request(&mut adapter, 1, Operation::Check(project)))
}

fn signature(source: &str) -> Value {
    let checked: Value = serde_json::from_str(&check(source, None, None, &[])).expect("JSON");
    checked["signature"].clone()
}

fn artifacts(dir: &Path) -> Vec<(Fingerprint, Vec<u8>)> {
    let lock = Lock::read(dir).expect("lock").expect("lock present");
    lock.entries()
        .iter()
        .map(|entry| {
            let path = Store::new(dir).path(entry.artifact);
            (entry.artifact, fs::read(path).expect("artifact"))
        })
        .collect()
}

fn bytes(artifacts: &[(Fingerprint, Vec<u8>)]) -> Vec<ArtifactBytes<'_>> {
    artifacts
        .iter()
        .map(|(id, bytes)| ArtifactBytes { id: *id, bytes })
        .collect()
}

fn velme(dir: &Path, args: &[&str]) -> String {
    let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("velme runs");
    String::from_utf8(out.stdout).expect("UTF-8")
}

/// AC-WEB-15: every kind of type, goals, parameters, fields and members in source order, and shared references only.
#[test]
fn ac_web_15_signature_has_every_type_in_source_order() {
    let line = json!([
        ["qty", ["ref", "Qty"]],
        ["note", ["optional", "Text"]],
        ["tags", ["optional", ["list", ["ref", "Tag"]]]],
    ]);
    let order = json!([
        ["rush", "Boolean"],
        ["lines", ["list", ["ref", "Line"]]],
        ["booked", ["ref", "Booking"]],
    ]);
    let days = json!([["start", "Date"], ["finish", "Date"]]);
    assert_eq!(
        signature(SOURCE),
        json!({
            "goals": [
                ["Zeta", [["order", ["ref", "Order"]], ["coupon", ["optional", "Text"]]], "Number", true],
                ["Alpha", [], "Date", true],
                ["Mid", [["weights", ["list", "Number"]], ["days", ["list", ["optional", "Date"]]]],
                    ["list", ["ref", "Line"]], true],
            ],
            "types": [
                ["Booking", "where", ["record", days], "value.start <= value.finish"],
                ["Line", "record", line],
                ["Order", "record", order],
                ["Qty", "where", "Number", "value >= 1 and value is whole"],
                ["Tag", "oneOf", ["zebra", "apple", "mango"]],
            ],
        })
    );
}

/// AC-WEB-15: the lock never changes the signature, and an error in the source or the config leaves none.
#[test]
fn ac_web_15_signature_ignores_the_lock_and_needs_a_clean_analysis() {
    let dir = project("lock");
    let lock = fs::read_to_string(dir.join("velme.lock")).expect("lock");
    let held = artifacts(&dir);
    let held = bytes(&held);
    let edited = SOURCE.replace("Return one.", "Return 1.");
    let expected = signature(SOURCE);
    assert!(expected.is_object());
    for (case, source, lock, artifacts, status) in [
        ("unlocked", SOURCE, None, &[][..], "ok"),
        ("locked", SOURCE, Some(lock.as_str()), &held[..], "ok"),
        ("stale", &edited, Some(lock.as_str()), &held[..], "ok"),
        ("missing artifacts", SOURCE, Some(lock.as_str()), &[][..], "failed"),
        ("malformed", SOURCE, Some("not a lock"), &held[..], "failed"),
    ] {
        let checked: Value = serde_json::from_str(&check(source, lock, None, artifacts)).expect("JSON");
        assert_eq!(checked["status"], status, "{case}: {checked}");
        assert_eq!(checked["signature"], expected, "{case}");
    }
    let broken = SOURCE.replace("coupon: Text?", "coupon: Txt?");
    for (source, config) in [
        (broken.as_str(), None),
        ("goal", None),
        (SOURCE, Some("[effects]\nfetch = 3\n")),
    ] {
        let checked: Value = serde_json::from_str(&check(source, None, config, &[])).expect("JSON");
        assert_eq!(checked["status"], "failed", "{checked}");
        assert!(checked.get("signature").is_none(), "{checked}");
    }
}

/// AC-WEB-15: a goal is pure only if nothing it can call declares an effect, in a call, an arm or a loop body.
#[test]
fn ac_web_15_signature_purity_covers_calls_arms_and_loops() {
    let source = r#"language: velme/0.5

goal Clean(n: Number) -> Number:
    plan: "Return n."

goal Roll(n: Number) -> Number:
    effects random
    plan: "Return a seed."

goal CleanCall(n: Number) -> Number:
    call:
        result = Clean(n)

goal Child(n: Number) -> Number:
    effects random
    call:
        result = Roll(n)

goal Grandchild(n: Number) -> Number:
    effects random
    call:
        result = Child(n)

goal Arm(on: Boolean, n: Number) -> Number:
    effects random
    call:
        choose:
            when on:
                result = Clean(n)
            otherwise:
                result = Roll(n)

goal Loop(ns: List<Number>) -> List<Number>:
    effects random
    call:
        result = for n in ns: Roll(n)

goal CleanLoop(ns: List<Number>) -> List<Number>:
    call:
        result = for n in ns: CleanCall(n)
"#;
    let found: Vec<_> = signature(source)["goals"]
        .as_array()
        .expect("goals")
        .iter()
        .map(|goal| (goal[0].clone(), goal[3].clone()))
        .collect();
    let expected = [
        ("Clean", true),
        ("Roll", false),
        ("CleanCall", true),
        ("Child", false),
        ("Grandchild", false),
        ("Arm", false),
        ("Loop", false),
        ("CleanLoop", true),
    ];
    assert_eq!(found, expected.map(|(name, pure)| (json!(name), json!(pure))));
}

/// A call through a child, in a `choose` arm and in a loop body, from goals declared before and after what they call.
const CALLS: &str = r#"language: velme/0.5

goal Loop(ns: List<Number>) -> List<Number>:
    call:
        result = for n in ns: Child(n)

goal Alone(n: Number) -> Number:
    plan: "Return three."

goal Child(n: Number) -> Number:
    call:
        result = One(n)

goal One(n: Number) -> Number:
    plan: "Return one."

goal Two(n: Number) -> Number:
    plan: "Return two."

goal Arm(on: Boolean, n: Number) -> Number:
    call:
        choose:
            when on:
                result = Child(n)
            otherwise:
                result = Two(n)
"#;

/// AC-WEB-18: `locked` is the goals whose artifacts, their own and those of everything they call, Run loads.
#[test]
fn ac_web_18_locked_is_what_run_loads() {
    let goals = ["Loop", "Alone", "Child", "One", "Two", "Arm"];
    let body = |goal: &str| match goal {
        "Alone" => Some(literal(3)),
        "One" => Some(literal(1)),
        "Two" => Some(literal(2)),
        _ => None,
    };
    let dir = locked_project("runnable", CALLS, &goals.map(|goal| (goal, body(goal))));
    let lock = fs::read_to_string(dir.join("velme.lock")).expect("lock");
    let without = |goal: &str| {
        let blocks: Vec<_> = lock.split("\n[[goal]]").collect();
        let kept = blocks
            .iter()
            .filter(|block| !block.contains(&format!("name          = \"{goal}\"")));
        let kept = kept.copied().collect::<Vec<_>>().join("\n[[goal]]");
        assert_ne!(kept, lock);
        kept
    };
    let held = artifacts(&dir);
    let entries = Lock::read(&dir).expect("lock").expect("lock present");
    let id = |goal: &str| {
        entries
            .entries()
            .iter()
            .find(|entry| entry.name == goal)
            .expect("a pin")
            .artifact
    };
    let missing = |goal: &str| {
        let mut held = held.clone();
        held.retain(|(key, _)| *key != id(goal));
        assert_eq!(held.len(), goals.len() - 1);
        held
    };
    let damaged = |goal: &str| {
        let mut held = held.clone();
        let (_, bytes) = held.iter_mut().find(|(key, _)| *key == id(goal)).expect("held");
        *bytes.last_mut().expect("bytes") ^= 1;
        held
    };
    let edited = |plan: &str| {
        let edited = CALLS.replace(plan, "Another plan.");
        assert_ne!(edited, CALLS);
        edited
    };
    let source = CALLS.to_owned();
    let mut adapter = Adapter::new(Arc::new(Still), "signature-test");
    let mut next = 0;
    let none: &[&str] = &[];
    for (case, source, lock, held, status, expected) in [
        (
            "locked",
            source.clone(),
            Some(lock.clone()),
            held.clone(),
            "ok",
            &goals[..],
        ),
        ("no lock", source.clone(), None, held.clone(), "ok", none),
        (
            "an empty lock",
            source.clone(),
            Some("version = 1\nlanguage = \"0.5\"\n".into()),
            held.clone(),
            "ok",
            none,
        ),
        (
            "a malformed lock",
            source.clone(),
            Some("not a lock".into()),
            held.clone(),
            "failed",
            none,
        ),
        // Everything but `Two` and `Alone` calls `One`, `Loop` and `Arm` through `Child`.
        (
            "a leaf not locked",
            source.clone(),
            Some(without("One")),
            held.clone(),
            "ok",
            &["Alone", "Two"],
        ),
        (
            "a child not locked",
            source.clone(),
            Some(without("Child")),
            held.clone(),
            "ok",
            &["Alone", "One", "Two"],
        ),
        (
            "a caller not locked",
            source.clone(),
            Some(without("Loop")),
            held.clone(),
            "ok",
            &goals[1..],
        ),
        (
            "an arm not locked",
            source.clone(),
            Some(without("Two")),
            held.clone(),
            "ok",
            &["Loop", "Alone", "Child", "One"],
        ),
        (
            "a stale leaf",
            edited("Return one."),
            Some(lock.clone()),
            held.clone(),
            "ok",
            &["Alone", "Two"],
        ),
        (
            "a stale arm",
            edited("Return two."),
            Some(lock.clone()),
            held.clone(),
            "ok",
            &["Loop", "Alone", "Child", "One"],
        ),
        (
            "a missing leaf",
            source.clone(),
            Some(lock.clone()),
            missing("One"),
            "failed",
            &["Alone", "Two"],
        ),
        (
            "a missing arm",
            source.clone(),
            Some(lock.clone()),
            missing("Two"),
            "failed",
            &["Loop", "Alone", "Child", "One"],
        ),
        (
            "a damaged leaf",
            source.clone(),
            Some(lock.clone()),
            damaged("One"),
            "failed",
            &["Alone", "Two"],
        ),
        (
            "a damaged child",
            source.clone(),
            Some(lock.clone()),
            damaged("Child"),
            "failed",
            &["Alone", "One", "Two"],
        ),
        (
            "a damaged caller",
            source.clone(),
            Some(lock.clone()),
            damaged("Arm"),
            "failed",
            &goals[..5],
        ),
    ] {
        let held = bytes(&held);
        let checked: Value = serde_json::from_str(&check(&source, lock.as_deref(), None, &held)).expect("JSON");
        assert_eq!(checked["status"], status, "{case}: {checked}");
        assert_eq!(checked["locked"], json!(expected), "{case}");
        let runs = goals.iter().copied().filter(|goal| {
            next += 1;
            let project = Project {
                path: FILE.as_bytes(),
                source: source.as_bytes(),
                lock: lock.as_deref().map(str::as_bytes),
                config: None,
                artifacts: &held,
            };
            let load = Operation::LoadLocked {
                project,
                goal,
                purpose: HandlePurpose::Run,
            };
            matches!(request(&mut adapter, next, load), Outcome::Loaded(_))
        });
        assert_eq!(runs.collect::<Vec<_>>(), expected, "{case}: what Run loads");
    }
    let broken = CALLS.replace("One(n)", "On(n)");
    let checked: Value = serde_json::from_str(&check(&broken, Some(&lock), None, &bytes(&held))).expect("JSON");
    assert!(checked.get("locked").is_none(), "{checked}");
}

/// AC-WEB-15 and AC-WEB-18: `velme check --json` has neither browser member, and the browser's report is its bytes plus
/// those two.
#[test]
fn ac_web_15_signature_stays_out_of_the_cli_report() {
    let dir = project("cli");
    let lock = fs::read_to_string(dir.join("velme.lock")).expect("lock");
    let held = artifacts(&dir);
    let browser = check(SOURCE, Some(&lock), None, &bytes(&held));
    let native = velme(&dir, &["check", FILE, "--json"]);
    let (envelope, _) = browser.split_once(",\n  \"signature\": {").expect("the last member");
    assert_eq!(format!("{envelope}\n}}\n"), native);
    assert!(
        browser.ends_with(",\n  \"locked\": [\n    \"Zeta\",\n    \"Mid\"\n  ]\n}\n"),
        "{browser}"
    );
}

/// AC-CLI-62: a refused run names the part of the input each `VL0902` is about, in the browser and under
/// `velme run --json`, and names none when the document itself is wrong.
#[test]
fn ac_cli_62_refused_input_carries_its_path() {
    let dir = project("input");
    let lock = fs::read_to_string(dir.join("velme.lock")).expect("lock");
    let held = artifacts(&dir);
    let held = bytes(&held);
    let mut adapter = Adapter::new(Arc::new(Still), "signature-test");
    let mut next = 0;
    let mut browser = |goal: &str, input: &str| -> Value {
        next += 2;
        let project = Project {
            path: FILE.as_bytes(),
            source: SOURCE.as_bytes(),
            lock: Some(lock.as_bytes()),
            config: None,
            artifacts: &held,
        };
        let load = Operation::LoadLocked {
            project,
            goal,
            purpose: HandlePurpose::Run,
        };
        let handle = match request(&mut adapter, next, load) {
            Outcome::Loaded(handle) => handle,
            other => panic!("{other:?}"),
        };
        let run = Operation::Run {
            handle: &handle,
            input: Some(input.as_bytes()),
            options: RunOptions { trace: false },
        };
        let report = report(request(&mut adapter, next + 1, run));
        let report: Value = serde_json::from_str(&report).expect("JSON");
        report["results"][0]["diagnostics"].clone()
    };
    let paths = |diagnostics: &Value| -> Vec<Value> {
        diagnostics
            .as_array()
            .expect("diagnostics")
            .iter()
            .map(|d| {
                assert_eq!(d["code"], "VL0902", "{d}");
                d.get("input").cloned().unwrap_or_default()
            })
            .collect()
    };
    let order = |change: &dyn Fn(&mut Value)| {
        let line = json!({"qty": 2, "note": null, "tags": ["apple"]});
        let mut input = json!({"coupon": null, "order": {
            "rush": false, "lines": [line, line], "booked": {"start": "2026-01-01", "finish": "2026-01-02"}}});
        change(&mut input);
        input.to_string()
    };
    assert_eq!(paths(&browser("Zeta", &order(&|_| ()))), Vec::<Value>::new());
    for (case, input, expected) in [
        (
            "wrong type",
            order(&|i| i["order"]["lines"][1]["qty"] = json!("2")),
            vec![json!(["order", "lines", 1, "qty"])],
        ),
        (
            "wrong type of a parameter",
            order(&|i| i["order"] = json!(5)),
            vec![json!(["order"])],
        ),
        (
            "not a date",
            order(&|i| i["order"]["booked"]["finish"] = json!("2026-02-30")),
            vec![json!(["order", "booked", "finish"])],
        ),
        (
            "missing field",
            order(&|i| drop(i["order"]["lines"][0].as_object_mut().expect("a line").remove("note"))),
            vec![json!(["order", "lines", 0, "note"])],
        ),
        (
            "unknown field",
            order(&|i| i["order"]["lines"][0]["2"] = json!(1)),
            vec![json!(["order", "lines", 0, "2"])],
        ),
        (
            "missing and unknown parameters",
            r#"{"cupon": null}"#.to_owned(),
            vec![json!(["order"]), json!(["coupon"]), json!(["cupon"])],
        ),
        (
            "outside a number domain",
            order(&|i| i["order"]["lines"][1]["qty"] = json!(0)),
            vec![json!(["order", "lines", 1, "qty"])],
        ),
        (
            "outside a closed set",
            order(&|i| i["order"]["lines"][0]["tags"] = json!(["apple", "pear"])),
            vec![json!(["order", "lines", 0, "tags", 1])],
        ),
        (
            "outside a record domain",
            order(&|i| i["order"]["booked"]["start"] = json!("2026-01-03")),
            vec![json!(["order", "booked"])],
        ),
        ("not JSON", "{".to_owned(), vec![Value::Null]),
        (
            "a repeated key",
            r#"{"coupon": null, "coupon": null}"#.to_owned(),
            vec![Value::Null],
        ),
        ("not a record", "[]".to_owned(), vec![Value::Null]),
    ] {
        let refused = browser("Zeta", &input);
        assert_eq!(paths(&refused), expected, "{case}: {refused}");
        fs::write(dir.join("input.json"), &input).expect("input");
        let native = velme(
            &dir,
            &[
                "run",
                FILE,
                "--goal",
                "Zeta",
                "--input",
                "input.json",
                "--locked",
                "--json",
            ],
        );
        let native: Value = serde_json::from_str(&native).expect("JSON");
        assert_eq!(native["results"][0]["diagnostics"], refused, "{case}");
    }

    // One argument that isn't JSON is about its parameter. A list over the size limit isn't `VL0902`.
    let args = ["run", FILE, "--goal", "Zeta", "--arg", "coupon={", "--json"];
    let native: Value = serde_json::from_str(&velme(&dir, &args)).expect("JSON");
    assert_eq!(
        paths(&native["results"][0]["diagnostics"]),
        [json!(["coupon"]), json!(["order"])]
    );
    let long = vec![0; usize::try_from(velme_builtins::limits::MAX_LIST_SIZE).expect("size") + 1];
    let refused = browser("Mid", &json!({"weights": long, "days": []}).to_string());
    assert_eq!(refused[0]["code"], "VL0606", "{refused}");
    assert!(refused[0].get("input").is_none(), "{refused}");
}
