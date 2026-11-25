//! The run counters of `[effects.limits]` and the stop as the scheduler meters them (`runtime/30` R-RUN-31).
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use super::*;
use crate::{Lock, Store, StubEffectHandler};
use serde_json::{Value as Json, json};
use velme_builtins::{BUILTINS_VERSION, Number};
use velme_check::calls;
use velme_ir::IR_VERSION;
use velme_test_support::ir_json::{local, number, numbers};
use velme_test_support::{goal_id, install, program};

const SOURCE: &str = "language: velme/0.3\n\ngoal Read(n: Number) -> Text?:\n    effects read\n    plan: \"Read a file.\"\n\ngoal Reads(xs: List<Number>) -> List<Text?>:\n    effects read\n    call:\n        ys = for x in xs: Read(x)\n    plan: \"Return ys.\"\n";
const FILE: &str = "reads.velme";

/// R-RUN-31: once any cap is crossed, every further effect operation is refused unperformed, whichever counter it
/// would count toward or none; a counter refuses the operation that would pass it.
#[test]
fn r_run_31_no_effect_operation_runs_after_a_stop() {
    let mut meter = RunMeter {
        effect_limits: EffectLimits {
            read_max_ops: 1,
            ..EffectLimits::default()
        },
        ..RunMeter::default()
    };
    assert!(meter.effect("now_ms"));
    assert!(meter.effect("read_text"));
    assert!(!meter.effect("list_files"));
    assert_eq!(meter.stopped_by.as_deref(), Some("read_max_ops"));
    assert_eq!(meter.reads, 1);
    let mut meter = RunMeter {
        stopped_by: Some("max_run_fuel".into()),
        ..RunMeter::default()
    };
    for operation in ["now_ms", "fresh_seed", "read_text", "list_files", "fetch", "fetch_text"] {
        assert!(!meter.effect(operation), "{operation}");
    }
    assert!(!meter.stage(&[("out/a".into(), "x".into())]));
    assert_eq!((meter.reads, meter.files), (0, 0));
    assert_eq!(meter.stopped_by.as_deref(), Some("max_run_fuel"));
}

/// AC-RUN-26, its `read_max_ops` half: a run whose complete execution would pass both `max_run_fuel` and
/// `read_max_ops` reports the same `VL0611`, message and trace (`stopped_by` excluded) for `--jobs 1` and `--jobs 8`,
/// whichever it reaches first, with no notes, and `stopped_by` naming that key.
#[test]
fn ac_run_26_fuel_or_read_max_ops_stop_is_the_same_across_jobs() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/run-limits/reads");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("project directory");
    let program = program(SOURCE);
    let text = json!({"t": "Text"});
    let optional = json!({"t": "Optional", "of": text});
    let read =
        json!({"kind": "effect", "op": "read_text", "args": [{"kind": "literal", "type": text, "value": "data/a"}]});
    for (name, inputs, output, body) in [
        ("Read", json!([["n", number()]]), optional.clone(), read),
        (
            "Reads",
            json!([["xs", numbers()]]),
            json!({"t": "List", "of": optional}),
            local("ys"),
        ),
    ] {
        let calls = calls(&program, goal_id(&program, name)).expect("calls");
        let ir = json!({"effects": ["read"], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION,
            "goal": name, "types": {}, "domains": {}, "inputs": inputs, "output": output, "calls": calls, "body": body});
        install(&dir, FILE, &program, &ir.to_string());
    }
    let id = goal_id(&program, "Reads");
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    let registry = Registry::load(&program, id, FILE, &lock, &Store::new(&dir)).expect("registry");
    let without_stop = |value: &Json| -> Json {
        fn strip(value: &Json) -> Json {
            match value {
                Json::Object(fields) => Json::Object(
                    fields
                        .iter()
                        .filter(|(k, _)| !k.ends_with("_us") && *k != "stopped_by")
                        .map(|(k, v)| (k.clone(), strip(v)))
                        .collect(),
                ),
                Json::Array(items) => Json::Array(items.iter().map(strip).collect()),
                other => other.clone(),
            }
        }
        strip(value)
    };
    let mut expected = None;
    for jobs in [1, 8] {
        let handler = Arc::new(StubEffectHandler::new(Ok(Value::text("x"))));
        let mut options = Options {
            effects: handler.clone(),
            jobs,
            test_limits: (60, u64::MAX),
            ..Options::default()
        };
        options.effect_limits.read_max_ops = 12;
        let items = Value::list((0..40_i64).map(|n| Value::from(Number::from(n))).collect());
        let run = run_goal(&program, id, SOURCE, &registry, vec![items], options);
        let errors = run.result().expect_err("a cap");
        assert_eq!(errors[0].code, Code::RunLimitExceeded);
        assert!(errors[0].notes.is_empty());
        let key = run.stopped_by.as_ref().map(|s| s.0.clone()).expect("stopped");
        assert!(key == "max_run_fuel" || key == "read_max_ops", "{key}");
        assert!(handler.calls().len() <= 12);
        let seen = (errors.clone(), without_stop(&run.trace(FILE).to_json()));
        match &expected {
            Some(expected) => assert_eq!(&seen, expected),
            None => expected = Some(seen),
        }
    }
}

/// F4, D-201 (R-RUN-33, R-RUN-34): duplicates are found before the commit, in one pass over the staging order. One
/// path with one text is kept once, at its first place; one path with two texts is `VL0612`; two spellings equal under
/// folding are `VL0612` even with one text, on every platform.
#[test]
fn f4_duplicates_and_conflicts_are_found_before_the_commit() {
    let files = |list: &[(&str, &str)]| -> Vec<(String, Arc<str>)> {
        list.iter()
            .map(|(path, text)| ((*path).to_owned(), Arc::from(*text)))
            .collect()
    };
    let kept = deduplicate(
        files(&[("out/b", "x"), ("out/a", "y"), ("out/b", "x")]),
        Span::default(),
    )
    .expect("kept");
    assert_eq!(kept, files(&[("out/b", "x"), ("out/a", "y")]));
    let conflict = deduplicate(
        files(&[("out/a", "x"), ("out/b", "z"), ("out/a", "y")]),
        Span::default(),
    )
    .expect_err("two texts");
    assert_eq!(conflict.code, Code::WriteConflict);
    assert_eq!(
        conflict.message,
        "Different texts were saved to `out/a`, so nothing was saved."
    );
    for (first, second) in [("out/Report.txt", "out/report.txt"), ("out/K.txt", "out/\u{212a}.txt")] {
        let spelled = deduplicate(files(&[(first, "x"), (second, "x")]), Span::default()).expect_err("two spellings");
        assert_eq!(spelled.code, Code::WriteConflict);
        assert_eq!(
            spelled.message,
            format!("`{first}` and `{second}` were both saved, so nothing was saved.")
        );
    }
    // Many distinct paths are all kept.
    let many: Vec<(String, Arc<str>)> = (0..20_000).map(|i| (format!("out/{i}"), Arc::from("x"))).collect();
    assert_eq!(deduplicate(many, Span::default()).expect("distinct").len(), 20_000);
}
