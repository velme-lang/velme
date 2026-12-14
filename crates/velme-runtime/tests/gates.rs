//! Conditional calls at run time (`runtime/30` R-RUN-29, `language/12` R-GOAL-27–28): only the taken arm runs, its
//! conditions short-circuit, a condition's value error fails the parent, the taken arm runs in sub-waves, and the trace's
//! `gates[]` entry records it all; a goal whose final block binds `result` builds with no provider.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value as Json, json};
use velme_builtins::{BUILTINS_VERSION, Number, Value};
use velme_check::calls;
use velme_diagnostics::Code;
use velme_ir::IR_VERSION;
use velme_runtime::{
    BuildInput, CallStatus, GoalRun, Lock, NotTaken, Options, Registry, Source, Status, Store, build, run_goal,
    test_goal,
};
use velme_sema::hir::{GateForm, Program};
use velme_synth::SynthOptions;
use velme_test_support::ir_json::{binary, input, literal, local, number, numbers};
use velme_test_support::{goal_id, install, program};

const FILE: &str = "gates.velme";

/// `Checkout` is the `language/10` R-SYN-26 example's `choose` on numbers; `Pick` and `Plain` differ only in their
/// `otherwise` arm, which passes a list to `Sink` in `Pick`; `Rank`'s third condition divides by zero; `Ratio` is
/// AC-CHK-18's; `Chain`'s arms each run two dependent calls; `Sibling` runs a failing call beside a two-step arm;
/// `Gated` and `Swap` have checks over their blocks' names.
const SOURCE: &str = "language: velme/0.3

goal Subtotal(n: Number) -> Number:
    plan: \"Return n.\"

goal BigGift(total: Number) -> Number:
    plan: \"Double the total.\"

goal SmallGift(total: Number) -> Number:
    plan: \"Add one to the total.\"

goal Sink(xs: List<Number>) -> Number:
    plan: \"Return zero.\"

goal Checkout(n: Number) -> Number?:
    call:
        total = Subtotal(n)
        choose:
            when total > 500:
                gift = BigGift(total)
            when total > 100:
                gift = SmallGift(total)
    plan: \"Return the gift.\"

goal Pick(n: Number) -> Number:
    call:
        when n > 0:
            v = BigGift(n)
        otherwise:
            v = Sink([1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1])
    plan: \"Return v.\"

goal Plain(n: Number) -> Number:
    call:
        when n > 0:
            v = BigGift(n)
        otherwise:
            v = SmallGift(n)
    plan: \"Return v.\"

goal Rank(n: Number) -> Number?:
    call:
        choose:
            when n > 10:
                r = BigGift(n)
            when n > 5:
                r = SmallGift(n)
            when 10 / (n - n) > 1:
                r = Subtotal(n)
    plan: \"Return r.\"

goal Tier(n: Number) -> Number:
    call:
        choose:
            when n > 10:
                r = BigGift(n)
            when n > 5:
                r = SmallGift(n)
            otherwise:
                r = Subtotal(n)
    plan: \"Return r.\"

goal Ratio(total: Number, count: Number) -> Number:
    call:
        when total / count > 1:
            r = BigGift(total)
        otherwise:
            r = SmallGift(total)
    plan: \"Return r.\"

goal Chain(n: Number) -> Number:
    call:
        a = Subtotal(n)
        when a > 0:
            b = BigGift(a)
            c = SmallGift(b)
        otherwise:
            b = SmallGift(a)
            c = BigGift(b)
    plan: \"Return c.\"

goal Fail(n: Number) -> Number:
    plan: \"Divide n by zero.\"

goal Sibling(n: Number) -> Number:
    call:
        x = Fail(n)
        when n > 0:
            a = Subtotal(n)
            b = SmallGift(a)
    plan: \"Return x.\"

goal Gated(n: Number) -> Number?:
    call:
        when n > 3:
            g = Subtotal(n)
        when g is not empty and g > 4:
            h = Subtotal(g)
    plan: \"Return h.\"
    check:
        - if g is not empty then g > 3
    examples:
        - Gated(5) == 5
        - Gated(4) == nothing
        - Gated(1) == nothing

goal Swap(n: Number) -> Number:
    call:
        when n > 0:
            a = Subtotal(n)
            b = SmallGift(n)
        otherwise:
            b = SmallGift(n)
            a = Subtotal(n)
    plan: \"Return a.\"
    check:
        - result == a
        - b == n + 1
    examples:
        - Swap(-2) == -2
        - Swap(2) == 2
";

fn optional_number() -> Json {
    json!({"t": "Optional", "of": number()})
}

/// The hand-written IR of goal `name` of [`SOURCE`], with the compiler's calls.
fn ir(program: &Program, name: &str) -> String {
    let n = json!([["n", number()]]);
    let total = json!([["total", number()]]);
    let (inputs, output, body) = match name {
        "Subtotal" => (n, number(), input("n")),
        "BigGift" => (total, number(), binary("mul", input("total"), literal(2))),
        "SmallGift" => (total, number(), binary("add", input("total"), literal(1))),
        "Sink" => (json!([["xs", numbers()]]), number(), literal(0)),
        "Checkout" => (n, optional_number(), local("gift")),
        "Pick" | "Plain" => (n, number(), local("v")),
        "Rank" => (n, optional_number(), local("r")),
        "Tier" => (n, number(), local("r")),
        "Ratio" => (json!([["total", number()], ["count", number()]]), number(), local("r")),
        "Chain" => (n, number(), local("c")),
        "Fail" => (n, number(), binary("div", input("n"), literal(0))),
        "Sibling" => (n, number(), local("x")),
        "Gated" => (n, optional_number(), local("h")),
        "Swap" => (n, number(), local("a")),
        _ => panic!("no goal {name}"),
    };
    let calls = calls(program, goal_id(program, name)).expect("calls");
    json!({"effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": name, "types": {},
           "domains": {}, "inputs": inputs, "output": output, "calls": calls, "body": body})
    .to_string()
}

/// A project named `name` with every goal of [`SOURCE`] installed, and its checked program.
fn installed(name: &str) -> (PathBuf, Program) {
    let dir = scratch(name);
    let program = program(SOURCE);
    for goal in &program.goals {
        install(&dir, FILE, &program, &ir(&program, &goal.name));
    }
    (dir, program)
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("gates").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("project directory");
    dir
}

/// Runs `goal` of the program on `inputs`.
fn run(project: &Path, program: &Program, goal: &str, inputs: &[i64]) -> GoalRun {
    let id = goal_id(program, goal);
    let lock = Lock::read(project).expect("lock").expect("a lock");
    let registry = Registry::load(program, id, FILE, &lock, &Store::new(project)).expect("registry");
    let inputs = inputs.iter().map(|n| Value::from(Number::from(*n))).collect();
    run_goal(program, id, SOURCE, &registry, inputs, Options::default())
}

fn number_value(n: i64) -> Value {
    Value::from(Number::from(n))
}

/// Every call of `run`, as `binding=callee:status`.
fn calls_of(run: &GoalRun) -> Vec<String> {
    run.calls
        .iter()
        .map(|c| {
            let status = match c.status() {
                CallStatus::Ok => "ok",
                CallStatus::Failed => "failed",
                CallStatus::Skipped => "skipped",
            };
            format!("{}={}:{status}", c.binding, c.callee)
        })
        .collect()
}

/// The trace's `gates[]` of the root goal.
fn gates_json(run: &GoalRun) -> Json {
    run.trace(FILE).to_json()["goal"]["gates"].clone()
}

#[test]
fn ac_goal_26_choose_runs_the_first_true_arm_and_lists_the_other() {
    let (project, program) = installed("ac_goal_26");
    let big = run(&project, &program, "Checkout", &[600]);
    assert_eq!(big.result(), Ok(number_value(1200)));
    assert_eq!(calls_of(&big), ["total=Subtotal:ok", "gift=BigGift:ok"]);
    assert_eq!(
        gates_json(&big),
        json!([{"form": "choose", "conds": [{"text": "total > 500", "value": true}], "taken": 0,
                "not_taken": [{"arm": 1, "binding": "gift", "goal": "SmallGift"}]}])
    );
    // No call event for `SmallGift` anywhere in the trace.
    assert!(
        !big.trace(FILE)
            .to_json()
            .to_string()
            .contains("\"callee\":\"SmallGift\"")
    );
    let none = run(&project, &program, "Checkout", &[50]);
    assert_eq!(none.result(), Ok(Value::Nothing));
    assert_eq!(calls_of(&none), ["total=Subtotal:ok"]);
    let gate = &gates_json(&none)[0];
    assert_eq!(gate.get("taken"), None);
    assert_eq!(gate["not_taken"].as_array().map(Vec::len), Some(2));
}

#[test]
fn ac_run_18_a_when_block_runs_only_its_taken_arm() {
    let (project, program) = installed("ac_run_18");
    let taken = run(&project, &program, "Plain", &[5]);
    assert_eq!(taken.result(), Ok(number_value(10)));
    assert_eq!(calls_of(&taken), ["v=BigGift:ok"]);
    assert_eq!(
        gates_json(&taken),
        json!([{"form": "when", "conds": [{"text": "n > 0", "value": true}], "taken": 0,
                "not_taken": [{"arm": 1, "binding": "v", "goal": "SmallGift"}]}])
    );
    let otherwise = run(&project, &program, "Plain", &[-5]);
    assert_eq!(otherwise.result(), Ok(number_value(-4)));
    assert_eq!(calls_of(&otherwise), ["v=SmallGift:ok"]);
    assert_eq!(
        gates_json(&otherwise),
        json!([{"form": "when", "conds": [{"text": "n > 0", "value": false}], "taken": 1,
                "not_taken": [{"arm": 0, "binding": "v", "goal": "BigGift"}]}])
    );
    // The arm not taken's argument, a list, isn't evaluated or charged: `Pick` spends what `Plain` does.
    let pick = run(&project, &program, "Pick", &[5]);
    assert_eq!(pick.result(), Ok(number_value(10)));
    assert_eq!(pick.fuel, taken.fuel);
    assert_eq!(pick.memory, taken.memory);
    // Evaluated, the list does cost something.
    let listed = run(&project, &program, "Pick", &[-5]);
    assert_eq!(calls_of(&listed), ["v=Sink:ok"]);
    assert!(listed.fuel > otherwise.fuel && listed.memory > otherwise.memory);
    // The human view prints the line not taken as such.
    let human = pick.trace_text();
    assert!(human.contains("not taken"), "{human}");
}

#[test]
fn ac_run_19_choose_short_circuits_its_conditions() {
    let (project, program) = installed("ac_run_19");
    // Both of the first two conditions hold: the first wins, and the dividing one is never evaluated.
    let first = run(&project, &program, "Rank", &[20]);
    assert_eq!(first.result(), Ok(number_value(40)));
    assert_eq!(calls_of(&first), ["r=BigGift:ok"]);
    assert_eq!(
        gates_json(&first)[0]["conds"],
        json!([{"text": "n > 10", "value": true}])
    );
    assert_eq!(gates_json(&first)[0]["taken"], 0);
    let second = run(&project, &program, "Rank", &[7]);
    assert_eq!(second.result(), Ok(number_value(8)));
    assert_eq!(
        gates_json(&second)[0]["conds"],
        json!([{"text": "n > 10", "value": false}, {"text": "n > 5", "value": true}])
    );
    assert_eq!(gates_json(&second)[0]["taken"], 1);
    // With none true and an `otherwise`, that arm runs; it counts last.
    let rest = run(&project, &program, "Tier", &[1]);
    assert_eq!(rest.result(), Ok(number_value(1)));
    assert_eq!(calls_of(&rest), ["r=Subtotal:ok"]);
    let gate = &gates_json(&rest)[0];
    assert_eq!(gate["taken"], 2);
    assert_eq!(
        gate["not_taken"],
        json!([{"arm": 0, "binding": "r", "goal": "BigGift"}, {"arm": 1, "binding": "r", "goal": "SmallGift"}])
    );
}

#[test]
fn ac_run_20_a_failing_condition_fails_the_parent_and_skips_the_block() {
    let (project, program) = installed("ac_run_20");
    let failed = run(&project, &program, "Rank", &[3]);
    let diagnostics = failed
        .outcome
        .as_ref()
        .expect_err("the condition divides by zero")
        .diagnostics();
    let codes: Vec<Code> = diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, [Code::ArithmeticError]);
    // The condition's own diagnostic, at the condition, not wrapped in a child's.
    assert!(
        !diagnostics[0].message.contains("because"),
        "{}",
        diagnostics[0].message
    );
    let at = diagnostics[0].span;
    assert_eq!(&SOURCE[at.start..at.end], "10 / (n - n) > 1");
    assert_eq!(
        calls_of(&failed),
        ["r=BigGift:skipped", "r=SmallGift:skipped", "r=Subtotal:skipped"]
    );
    let gate = &gates_json(&failed)[0];
    assert_eq!(
        gate["conds"],
        json!([{"text": "n > 10", "value": false}, {"text": "n > 5", "value": false},
               {"text": "10 / (n - n) > 1"}])
    );
    assert_eq!(gate.get("taken"), None);
    assert_eq!(gate["not_taken"], json!([]));
}

#[test]
fn ac_chk_18_a_dividing_condition_fails_with_vl0602_not_vl0501() {
    let (project, program) = installed("ac_chk_18");
    let failed = run(&project, &program, "Ratio", &[10, 0]);
    let codes: Vec<&str> = failed
        .outcome
        .as_ref()
        .expect_err("count is 0")
        .diagnostics()
        .iter()
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(codes, ["VL0602"]);
    assert_eq!(calls_of(&failed), ["r=BigGift:skipped", "r=SmallGift:skipped"]);
}

#[test]
fn ac_run_21_a_gate_runs_in_its_wave_and_its_arm_in_sub_waves() {
    let (project, program) = installed("ac_run_21");
    let run = run(&project, &program, "Chain", &[3]);
    // a = 3, b = BigGift(3) = 6, c = SmallGift(6) = 7.
    assert_eq!(run.result(), Ok(number_value(7)));
    let waves: Vec<(String, usize)> = run.calls.iter().map(|c| (c.binding.to_string(), c.wave)).collect();
    assert_eq!(waves, [("a".to_owned(), 1), ("b".to_owned(), 2), ("c".to_owned(), 2)]);
    // `c` starts after `b` ends: the arm's second sub-wave.
    let trace = run.trace(FILE).to_json();
    let calls = trace["goal"]["calls"].as_array().expect("calls");
    let span = |i: usize| {
        let run = &calls[i]["run"];
        (
            run["start_us"].as_u64().expect("start"),
            run["end_us"].as_u64().expect("end"),
        )
    };
    assert!(span(2).0 >= span(1).1, "{:?} {:?}", span(1), span(2));
    assert!(span(1).0 >= span(0).1, "{:?} {:?}", span(0), span(1));
    let other = self::run(&project, &program, "Chain", &[-3]);
    // b = SmallGift(-3) = -2, c = BigGift(-2) = -4.
    assert_eq!(other.result(), Ok(number_value(-4)));
    assert_eq!(calls_of(&other), ["a=Subtotal:ok", "b=SmallGift:ok", "c=BigGift:ok"]);
}

#[test]
fn gate_runs_are_recorded_in_source_order_with_their_form() {
    let (project, program) = installed("gate_runs");
    let run = run(&project, &program, "Checkout", &[200]);
    assert_eq!(run.gates.len(), 1);
    let gate = &run.gates[0];
    assert_eq!(gate.form, GateForm::Choose);
    assert_eq!(gate.taken, Some(1));
    let line = NotTaken {
        arm: 0,
        binding: "gift".to_owned(),
        goal: "BigGift".to_owned(),
    };
    assert_eq!(gate.not_taken, [line]);
    assert_eq!(run.result(), Ok(number_value(201)));
}

/// A goal whose final `when` block binds `result` in both arms is wired: it builds with no provider (AC-GOAL-27).
#[test]
fn ac_goal_27_a_final_block_binding_result_builds_with_no_provider() {
    let text = "language: velme/0.3

goal Double(n: Number) -> Number:
    plan: \"Double it.\"

goal AddOne(n: Number) -> Number:
    plan: \"Add one.\"

goal Either(n: Number) -> Number:
    call:
        when n > 0:
            result = Double(n)
        otherwise:
            result = AddOne(n)
";
    let project = scratch("ac_goal_27");
    let parsed = program(text);
    let leaf = |name: &str, body: Json| {
        let calls = calls(&parsed, goal_id(&parsed, name)).expect("calls");
        json!({"effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": name, "types": {},
               "domains": {}, "inputs": [["n", number()]], "output": number(), "calls": calls, "body": body})
        .to_string()
    };
    install(
        &project,
        FILE,
        &parsed,
        &leaf("Double", binary("mul", input("n"), literal(2))),
    );
    install(
        &project,
        FILE,
        &parsed,
        &leaf("AddOne", binary("add", input("n"), literal(1))),
    );
    let input = BuildInput {
        mode: velme_runtime::Mode::Build,
        program: &parsed,
        source: text,
        project: &project,
        file: FILE,
        backend: None,
        options: SynthOptions {
            max_retries: 0,
            ..SynthOptions::default()
        },
        run: Options::default(),
    };
    let report = build(&input, &mut || panic!("a provider was contacted"));
    let either = report.goals.iter().find(|g| g.goal == "Either").expect("Either");
    assert_eq!(
        either.status,
        Status::Built(Source::Compiler),
        "{:?}",
        either.diagnostics
    );
}

/// Runs `goal`'s examples and generated inputs through the verifier `velme build` uses.
fn verify(
    project: &Path,
    program: &Program,
    goal: &str,
) -> Result<velme_runtime::Tested, Vec<velme_diagnostics::Diagnostic>> {
    let id = goal_id(program, goal);
    let lock = Lock::read(project).expect("lock").expect("a lock");
    let registry = Registry::load(program, id, FILE, &lock, &Store::new(project)).expect("registry");
    test_goal(program, id, SOURCE, &registry, &Options::default())
}

/// Review #1: a block's name is typed as its block's (`Number?` without `otherwise`), so a check or a later condition
/// narrowing it lowers with `unwrap_or`, and the goal builds and runs.
#[test]
fn review_1_a_narrowed_block_name_lowers_in_a_check_and_a_condition() {
    let (project, program) = installed("review_1");
    for (n, expected) in [(5, number_value(5)), (4, Value::Nothing), (1, Value::Nothing)] {
        assert_eq!(run(&project, &program, "Gated", &[n]).result(), Ok(expected), "{n}");
    }
    let tested = verify(&project, &program, "Gated").unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(tested.examples, 3);
}

/// Review #2: verification gives the checks one value per name: `nothing` for a block where no arm ran, and an arm's
/// value by name whatever order the arm binds its names in.
#[test]
fn review_2_checks_see_each_name_whatever_arm_ran() {
    let (project, program) = installed("review_2");
    verify(&project, &program, "Gated").unwrap_or_else(|d| panic!("{d:#?}"));
    let tested = verify(&project, &program, "Swap").unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(tested.examples, 2);
}

/// Review #4: a failing call doesn't stop another block's taken arm of its wave: its later sub-waves run to
/// completion (R-RUN-09, D-192), and the parent fails with the call's failure.
#[test]
fn review_4_a_sibling_failure_lets_an_arm_finish() {
    let (project, program) = installed("review_4");
    let failed = run(&project, &program, "Sibling", &[3]);
    let codes: Vec<&str> = failed
        .outcome
        .as_ref()
        .expect_err("Fail divides by zero")
        .diagnostics()
        .iter()
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(codes, ["VL0602"]);
    assert_eq!(calls_of(&failed), ["x=Fail:failed", "a=Subtotal:ok", "b=SmallGift:ok"]);
}
