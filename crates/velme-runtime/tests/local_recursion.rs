//! Local recursion on both backends (`runtime/31` §4, §6, `runtime/30` R-RUN-35, D-184): the same value, failure,
//! fuel and memory at `max_recursion_depth` frames and one past it, through mutual recursion and out of fuel on the
//! way down; and the widest local function the emitter accepts, nested as deep as a function body may be, running
//! `max_recursion_depth` frames deep on the WASM stack, one item (two locals) wider declined.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::{Arc, LazyLock};

use serde_json::{Value as Json, json};
use velme_builtins::execution::Limits;
use velme_builtins::limits::MAX_RECURSION_DEPTH;
use velme_builtins::{BUILTINS_VERSION, Value};
use velme_check::calls;
use velme_diagnostics::Code;
use velme_ir::limits::MAX_FN_DEPTH;
use velme_ir::{IR_VERSION, Origin, Request, ValidIr, validate};
use velme_runtime::{Backend, Wasm, eval_leaf};
use velme_sema::hir::{GoalId, Program};
use velme_test_support::differential::{Outcome, compare, differential};
use velme_test_support::ir_json::{apply, binary, builtin, condition, function, input, letfn, literal, local, number};
use velme_test_support::{goal_id, program};
use velme_wasm::{EmitError, MAX_FN_LOCALS, emit};

/// One backend for every case, with no disk cache (R-SBX-20).
static WASM: LazyLock<Arc<Wasm>> = LazyLock::new(|| Arc::new(Wasm::new(None)));

/// `max_recursion_depth` as an input.
const DEPTH: i64 = MAX_RECURSION_DEPTH as i64;

/// Runs `f` on a thread with the CLI's 64 MiB stack (R-RUN-25): the interpreter recurses on the Rust stack, and a
/// test thread has 2 MiB.
fn deep<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let thread = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(f)
        .expect("a thread");
    thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// The leaf `G(n: Number) -> Number` whose body is `body`.
struct Leaf {
    program: Program,
    goal: GoalId,
    ir: ValidIr,
}

impl Leaf {
    fn new(body: &Json) -> Leaf {
        let program = program("language: velme/0.3\n\ngoal G(n: Number) -> Number:\n    plan: \"x\"\n");
        let goal = goal_id(&program, "G");
        let ir = Leaf::validate(&program, goal, body).unwrap_or_else(|e| panic!("IR doesn't validate: {e}"));
        Leaf { program, goal, ir }
    }

    /// `body` as the IR of `G`, or the first rule it breaks.
    fn validate(program: &Program, goal: GoalId, body: &Json) -> Result<ValidIr, String> {
        let document = json!({
            "effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": "G", "types": {},
            "domains": {}, "inputs": [["n", number()]], "output": number(), "body": body,
        });
        let calls = calls(program, goal).expect("a checked goal");
        let request = Request {
            program,
            goal,
            calls: &calls,
            origin: Origin::Complete,
        };
        validate(&document.to_string(), &request).map_err(|d| format!("{d:?}"))
    }

    /// What both backends gave on `n` within the system caps, checked the same, and the same one unit of fuel short
    /// (`VL0601`) and one byte of memory short (`VL0604`).
    fn both(&self, n: i64) -> Outcome {
        differential(&WASM, &self.program, self.goal, &self.ir, &[num(n)]).unwrap_or_else(|e| panic!("{n}: {e}"))
    }

    /// What both backends gave on `n` within `limits`, checked the same.
    fn within(&self, n: i64, limits: Limits) -> Outcome {
        compare(&WASM, &self.program, self.goal, &self.ir, &[num(n)], limits).unwrap_or_else(|e| panic!("{n}: {e}"))
    }
}

fn num(n: i64) -> Value {
    Value::Number(n.into())
}

/// `k - 1`.
fn less(k: &str) -> Json {
    binary("sub", local(k), literal(1))
}

/// `count(k) = if k <= 0 then 0 else count(k - 1) + 1`, applied to `n`: n + 1 frames, and n.
fn count() -> Json {
    let body = condition(
        binary("le", local("k"), literal(0)),
        literal(0),
        binary("add", apply("count", &[less("k")]), literal(1)),
    );
    letfn(
        &[function("count", &[("k", number())], number(), body)],
        apply("count", &[input("n")]),
    )
}

/// `is_even(k) = if k == 0 then 1 else is_odd(k - 1)` and `is_odd(k) = if k == 0 then 0 else is_even(k - 1)`,
/// `is_even` applied to `n`: n + 1 frames, alternating between the two.
fn parity() -> Json {
    let step = |zero: i64, other: &str| {
        condition(
            binary("eq", local("k"), literal(0)),
            literal(zero),
            apply(other, &[less("k")]),
        )
    };
    letfn(
        &[
            function("is_even", &[("k", number())], number(), step(1, "is_odd")),
            function("is_odd", &[("k", number())], number(), step(0, "is_even")),
        ],
        apply("is_even", &[input("n")]),
    )
}

/// AC-SBX-10: a local recursion `max_recursion_depth` frames deep gives the interpreter's value, fuel and memory on
/// WASM, and one a frame deeper fails with the interpreter's `VL0610`, worded the same; so do two functions calling
/// each other. One unit of fuel short of either, or half the fuel it took, both stop with `VL0601` at the same unit,
/// in the middle of the recursion.
#[test]
fn ac_sbx_10_local_recursion_is_the_same_on_both_backends_to_its_depth_and_one_frame_past() {
    deep(|| {
        for (body, value) in [(count(), DEPTH - 1), (parity(), 0)] {
            let leaf = Leaf::new(&body);
            // `max_recursion_depth` frames: the function on 255 down to 0.
            let (result, spent) = leaf.both(DEPTH - 1);
            assert_eq!(result, Ok(num(value)));
            let (result, _) = leaf.both(DEPTH);
            let failure = result.expect_err("a frame past the depth");
            assert_eq!(failure.code, Code::NestingTooDeep);
            assert_eq!(
                failure.message,
                format!("`G`'s code called itself too deeply (more than {MAX_RECURSION_DEPTH} levels).")
            );
            let limits = Limits {
                fuel: spent.fuel / 2,
                ..Limits::SYSTEM
            };
            let (result, short) = leaf.within(DEPTH - 1, limits);
            assert_eq!(result.expect_err("out of fuel").code, Code::BudgetExceeded);
            assert_eq!(short.fuel, limits.fuel);
        }
    });
}

/// `wide(k, z) = if k <= 0 then z else sum([k + 1, …, k + items, clamp(k, z, clamp(k, z, … wide(k - 1, z) …))])`
/// with `chain` clamps, applied to `n` and 0. The items are held in WASM locals until the last one is made, so they
/// are all live across the recursive call at the bottom of the chain, under the clamps' first two arguments: the
/// most a frame of the function keeps on the WASM stack (`runtime/31` §6). The clamps give `min(k, wide(k - 1, 0))`.
fn wide(items: usize, chain: usize) -> Json {
    let mut nested = apply("wide", &[less("k"), local("z")]);
    for _ in 0..chain {
        nested = builtin("clamp", &[local("k"), local("z"), nested]);
    }
    let mut list: Vec<Json> = (1..=items)
        .map(|i| binary("add", local("k"), literal(i64::try_from(i).expect("fits"))))
        .collect();
    list.push(nested);
    let list = json!({"kind": "list", "of": number(), "items": list});
    let body = condition(
        binary("le", local("k"), literal(0)),
        local("z"),
        builtin("sum", &[list]),
    );
    letfn(
        &[function("wide", &[("k", number()), ("z", number())], number(), body)],
        apply("wide", &[input("n"), literal(0)]),
    )
}

/// The clamps that nest [`wide`]'s body exactly `MAX_FN_DEPTH` levels deep: the `if`, `sum` and the list above
/// them, and the `apply`, its `k - 1` and that one's operands below.
const CHAIN: usize = MAX_FN_DEPTH - 6;

/// The most items [`wide`] may hold before the emitter declines it, and the leaf with that many.
fn widest() -> (usize, Leaf) {
    // Each item takes two locals, so half of `MAX_FN_LOCALS` items are past it.
    let (mut fits, mut over) = (1, MAX_FN_LOCALS / 2 + 1);
    assert!(emit(&Leaf::new(&wide(fits, CHAIN)).ir).is_ok());
    assert!(emit(&Leaf::new(&wide(over, CHAIN)).ir).is_err());
    while over - fits > 1 {
        let mid = usize::midpoint(fits, over);
        match emit(&Leaf::new(&wide(mid, CHAIN)).ir) {
            Ok(_) => fits = mid,
            Err(_) => over = mid,
        }
    }
    (fits, Leaf::new(&wide(fits, CHAIN)))
}

/// AC-SBX-22: the deepest case the emitter accepts — `max_recursion_depth` frames of a function one item short of
/// `MAX_FN_LOCALS` (each item takes two locals) whose body is nested `MAX_FN_DEPTH` levels deep — runs on WASM
/// without a stack overflow and gives the interpreter's value, fuel and memory; one item more is declined with
/// D-123's message under `wasm`, and runs on the interpreter under `auto`.
#[test]
fn ac_sbx_22_the_widest_local_function_runs_on_the_wasm_stack_and_one_item_wider_is_declined() {
    let (items, leaf) = widest();
    // The items' locals are nearly all of the function's: at most 16 others, its parameters, the address of the inputs,
    // the list's size and the arguments of its `apply` (review finding, P4h fix 1).
    assert!(
        items * 2 <= MAX_FN_LOCALS && items * 2 + 16 >= MAX_FN_LOCALS,
        "{items} items"
    );
    // The body is as deep as a function's may be: a level deeper is invalid.
    let program = &leaf.program;
    let deeper = Leaf::validate(program, leaf.goal, &wide(items, CHAIN + 1)).expect_err("too deep");
    assert!(deeper.contains("more than 64 deep"), "{deeper}");
    deep(move || {
        let (result, _) = leaf.both(DEPTH - 1);
        // The top frame, on k = 255, adds k + 1 to k + items, and its clamps give k of the frames below.
        let (width, k) = (i64::try_from(items).expect("fits"), DEPTH - 1);
        assert_eq!(result, Ok(num(k * width + width * (width + 1) / 2 + k)));
        let (result, _) = leaf.both(DEPTH);
        assert_eq!(result.expect_err("a frame past").code, Code::NestingTooDeep);
    });

    let over = Leaf::new(&wide(items + 1, CHAIN));
    let why = "a local function that holds too many values at once";
    assert_eq!(emit(&over.ir), Err(EmitError::Declined(why)));
    let target = &over.program.goals[over.goal.0];
    let run = |backend: &Backend| eval_leaf(backend, target, &over.ir, vec![num(3)], Limits::SYSTEM, None);
    let wasm = Arc::new(Wasm::new(None));
    let (declined, _) = run(&Backend::Wasm(Arc::clone(&wasm)));
    let diagnostic = declined.expect_err("declined");
    assert_eq!(diagnostic.code, Code::InternalError);
    assert_eq!(diagnostic.message, "The WASM backend can't run `G` yet.");
    assert_eq!(
        diagnostic.notes,
        [format!(
            "the backend has no code for {why}; run it without `--backend wasm`"
        )]
    );
    let auto = run(&Backend::Auto(Arc::clone(&wasm)));
    assert_eq!(auto, run(&Backend::Interp));
    assert!(auto.0.is_ok());
    assert_eq!(
        wasm.notes(),
        [format!(
            "`G` ran on the interpreter: the WASM backend has no code for {why}"
        )]
    );
    assert!(wasm.bug_notes().is_empty(), "{:?}", wasm.bug_notes());
}
