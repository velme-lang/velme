//! `decode_json` in a goal run (`language/14` R-BLT-13): the value it builds is a body's value like any other, so a
//! domain field it filled with a base value is met by output membership (`runtime/30` R-RUN-26); and a goal that holds
//! one of the JSON nodes stays on the interpreter until the WASM backend emits them (P4j), `auto` falling back to it.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;
use velme_builtins::Value;
use velme_check::wired_goal;
use velme_diagnostics::Code;
use velme_runtime::{Backend, GoalRun, Lock, Options, Registry, Store, Wasm, run_goal};
use velme_sema::hir::Program;
use velme_test_support::ir_json::{decode, input};
use velme_test_support::{goal_id, install, program};

const FILE: &str = "json_text.velme";

const SOURCE: &str = "language: velme/0.3

type Score = Number where value >= 0
type Scored:
    score: Score

goal ReadScored(raw: Text) -> Scored?:
    plan: \"Read a scored record out of raw.\"
";

fn installed(name: &str) -> (PathBuf, Program) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("json_text").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("project directory");
    let program = program(SOURCE);
    let goal = wired_goal(&program, goal_id(&program, "ReadScored")).expect("the compiler's half");
    let mut ir = serde_json::to_value(goal).expect("IR");
    ir["body"] = decode(input("raw"), json!({"t": "Record", "name": "Scored"}));
    install(&dir, FILE, &program, &ir.to_string());
    (dir, program)
}

fn run(project: &Path, program: &Program, raw: &str, backend: Backend) -> GoalRun {
    let lock = Lock::read(project).expect("lock").expect("a lock");
    let id = goal_id(program, "ReadScored");
    let registry = Registry::load(program, id, FILE, &lock, &Store::new(project)).expect("registry");
    let options = Options {
        backend,
        ..Options::default()
    };
    run_goal(program, id, SOURCE, &registry, vec![Value::text(raw)], options)
}

fn codes(run: &GoalRun) -> Vec<Code> {
    run.result()
        .expect_err("a failure")
        .into_iter()
        .map(|d| d.code)
        .collect()
}

/// AC-BLT-22: `decode_json` into a record with an `Score`-typed field returns the base value for `-5`, and a goal
/// returning that record as its output fails `VL0504`.
#[test]
fn ac_blt_22_a_decoded_domain_field_outside_its_domain_fails_the_goal_output() {
    let (project, program) = installed("ac_blt_22");
    let ran = run(&project, &program, r#"{"score": -5, "extra": true}"#, Backend::Interp);
    assert_eq!(codes(&ran), [Code::OutputOutsideDomain]);
    let message = ran.result().expect_err("a failure")[0].message.clone();
    assert!(
        message.contains("`ReadScored` returned a value outside `Score` at `result.score`"),
        "{message}"
    );
    let ok = run(&project, &program, r#"{"score": 5, "extra": true}"#, Backend::Interp);
    assert!(ok.result().is_ok(), "{:?}", ok.result());
    // Not a record of the type: `nothing`, and nothing is in every domain.
    assert_eq!(
        run(&project, &program, "[]", Backend::Interp).result(),
        Ok(Value::Nothing)
    );
}

/// Until P4j, the WASM backend declines a goal with a `decode` node: `auto` runs it on the interpreter, an explicit
/// `wasm` is `VL0607`.
#[test]
fn a_goal_with_a_decode_node_is_declined_by_wasm_and_runs_on_auto() {
    let (project, program) = installed("declined");
    let wasm = Arc::new(Wasm::new(None));
    let auto = run(&project, &program, r#"{"score": 5}"#, Backend::Auto(Arc::clone(&wasm)));
    assert!(auto.result().is_ok(), "{:?}", auto.result());
    let explicit = run(&project, &program, r#"{"score": 5}"#, Backend::Wasm(wasm));
    assert_eq!(codes(&explicit), [Code::InternalError]);
}
