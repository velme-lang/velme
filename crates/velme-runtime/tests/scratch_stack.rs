//! The scratch stack at its budget on both backends (`runtime/31` R-SBX-19, `runtime/30` R-RUN-39, D-182, D-184):
//! `VL0610` at the same push, with the same fuel, memory and items, and in D-88's order against the other limits.
//! The four collection nodes the validator nests open at most 960 256 bytes, far from 16 MiB, so those runs open the
//! rest first, the interpreter through `push_scratch` and the module through `velme-wasm`'s `test-hooks`; local
//! functions reach it on their own, recursing through the lambdas of collection nodes.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::{Arc, LazyLock};

use serde_json::{Value as Json, json};
use velme_builtins::execution::{Error, Failure, Interrupt, Limits, Spent};
use velme_builtins::limits::SCRATCH_STACK_BYTES;
use velme_builtins::{BUILTINS_VERSION, Value};
use velme_diagnostics::{Code, Span};
use velme_interp::Evaluator;
use velme_ir::{IR_VERSION, ValidIr};
use velme_runtime::Wasm;
use velme_sema::hir::{GoalId, Program as Checked};
use velme_test_support::differential::{Outcome, differential};
use velme_test_support::ir_json::{apply, binary, builtin, condition, function, input, letfn, literal, local, number};
use velme_test_support::{goal_id, program, valid_ir};
use velme_wasm::abi::STACK_BYTES;
use velme_wasm::{Program, Sandbox, emit};

/// The frame of a collection node over 10 000 items, the interpreter's 64 + 24 × n (R-RUN-39).
const LONG_FRAME: u32 = 64 + 24 * 10_000;

/// The frame of a collection node over 3 items.
const SHORT_FRAME: u32 = 64 + 24 * 3;

/// A leaf `G(n: Number) -> List<List<Number>>` loaded once and run on both backends with `open` bytes of the scratch
/// stack already open.
struct Stacked {
    ir: ValidIr,
    program: Program,
}

impl Stacked {
    fn new(body: &Json) -> Stacked {
        let source = "language: velme/0.3\n\ngoal G(n: Number) -> List<List<Number>>:\n    plan: \"x\"\n";
        let document = json!({
            "effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": "G", "types": {},
            "domains": {}, "inputs": [["n", number()]],
            "output": {"t": "List", "of": {"t": "List", "of": number()}}, "body": body,
        });
        let ir = valid_ir(&program(source), &document.to_string());
        let module = emit(&ir).expect("a module");
        let program = Sandbox::new(None).expect("a sandbox").load(&module).expect("loads");
        Stacked { ir, program }
    }

    /// The outcome, which is the same on both backends, figures and items included, with the WASM run nowhere near
    /// its backstops (R-SBX-15).
    fn run(&self, n: i64, limits: Limits, open: u32) -> (Result<Value, Failure>, Spent) {
        let inputs = [Value::Number(n.into())];
        let mut evaluator = Evaluator::new(limits);
        for ((name, _), value) in self.ir.goal().inputs.iter().zip(&inputs) {
            evaluator.bind_input(name, value.clone());
        }
        evaluator.push_scratch(u64::from(open)).expect("room to open");
        let interpreted = (evaluator.eval(self.ir.body()), evaluator.spent());
        let run = self
            .program
            .clone()
            .with_scratch_open(open)
            .run(&inputs, limits, &Interrupt::new(|| false));
        assert_eq!((run.result, run.spent), interpreted, "open {open}, {limits:?}");
        assert_eq!(run.backstop, None);
        assert!(run.wasmtime_fuel.within_a_quarter(), "{:?}", run.wasmtime_fuel);
        interpreted
    }
}

fn collection(kind: &str, list: &Json, param: &str, body: Json) -> Json {
    json!({"kind": kind, "list": list, "fn": {"param": param, "body": body}})
}

/// `map(range(n), a -> filter(range(n), b -> any(range(n), c -> reduce(range(n), init, (s, d) -> step) > c)))`: the
/// four collection nodes the validator nests, each over a list of n, as a bill of materials walks its parts.
fn four_deep(init: Json, step: Json) -> Json {
    let list = builtin("range", &[input("n")]);
    let reduce = json!({"kind": "reduce", "list": list, "init": init, "fn": {"acc": "s", "param": "d", "body": step}});
    let any = collection("any", &list, "c", binary("gt", reduce, local("c")));
    collection("map", &list, "a", collection("filter", &list, "b", any))
}

/// The [`four_deep`] whose `reduce` starts from `a + b` and adds each item.
fn four_deep_sum() -> Json {
    four_deep(
        binary("add", local("a"), local("b")),
        binary("add", local("s"), local("d")),
    )
}

fn scratch_full() -> Error {
    Error::ScratchFull {
        max_bytes: SCRATCH_STACK_BYTES,
    }
}

/// AC-SBX-12: nesting over lists of 10 000 meets the scratch stack at the same push on both backends, whichever of
/// the four nodes it is: `VL0610` "nested too deeply", the same fuel and memory, the same items of the nodes around
/// it. A stack filled to the byte runs, and one byte more fails at the innermost push. Every 0.2 golden program's
/// figures are the interpreter's (`velme-wasm`'s `r_sbx_15_golden_and_example_leaves_give_their_outputs_on_wasm`).
#[test]
fn ac_sbx_12_a_push_past_the_scratch_stack_is_vl0610_at_the_same_push_on_both_backends() {
    let leaf = Stacked::new(&four_deep_sum());
    for fits in 0..4u32 {
        // `fits` frames fit, and the next misses by a byte.
        let open = STACK_BYTES - (fits + 1) * LONG_FRAME + 1;
        let failure = leaf.run(10_000, Limits::SYSTEM, open).0.expect_err("past the stack");
        assert_eq!(failure.error, scratch_full(), "{fits}");
        assert_eq!(failure.code(), Code::NestingTooDeep);
        assert_eq!(failure.elements, vec![0; fits as usize]);
        let message = failure.diagnostic("G", Span::new(0, 1)).message;
        assert!(
            message.contains("nested too deeply") && message.contains("16 MiB"),
            "{message}"
        );
    }
    let full = STACK_BYTES - 4 * SHORT_FRAME;
    let (value, _) = leaf.run(3, Limits::SYSTEM, full);
    assert!(value.is_ok(), "{value:?}");
    let failure = leaf.run(3, Limits::SYSTEM, full + 1).0.expect_err("a byte over");
    assert_eq!((failure.error, failure.elements), (scratch_full(), vec![0, 0, 0]));
    // With nothing opened, the deepest nesting over the longest lists is nowhere near the budget.
    const { assert!(4 * LONG_FRAME < STACK_BYTES) };
}

/// AC-SBX-13: where the push and another limit fall on the same node, the `reduce` innermost, both backends report
/// the first in D-88's order: its entry fuel and its operands (`VL0601`, and `VL0604` for its list), its `init`'s own
/// failure (D-195), then the push (`VL0610`), and only then what its elements would fail with (`VL0602`, `VL0606`,
/// `VL0604`), which a push past the budget never reaches.
#[test]
fn ac_sbx_13_a_push_and_another_limit_on_one_node_fail_in_order_on_both_backends() {
    let fits = STACK_BYTES - 4 * SHORT_FRAME;
    let over = fits + 1;
    let leaf = Stacked::new(&four_deep_sum());
    let (result, spent) = leaf.run(3, Limits::SYSTEM, over);
    assert_eq!(result.expect_err("the push").error, scratch_full());
    // Short of fuel anywhere up to the push, which costs none: the fuel fails first, at the same unit.
    for fuel in spent.fuel - 12..spent.fuel {
        let limits = Limits { fuel, ..Limits::SYSTEM };
        let failure = leaf.run(3, limits, over).0.expect_err("short of fuel");
        assert_eq!(failure.code(), Code::BudgetExceeded, "{fuel}");
    }
    // A byte short of the `reduce`'s list, made before its push.
    let limits = Limits {
        memory: spent.memory - 1,
        ..Limits::SYSTEM
    };
    let failure = leaf.run(3, limits, over).0.expect_err("short of memory");
    assert_eq!(failure.code(), Code::MemoryLimitExceeded);
    // An `init` that fails is the `reduce`'s operand, so it fails before the push.
    let init = Stacked::new(&four_deep(
        binary("div", local("a"), literal(0)),
        binary("add", local("s"), local("d")),
    ));
    let failure = init.run(3, Limits::SYSTEM, over).0.expect_err("the init");
    assert_eq!(failure.code(), Code::ArithmeticError);
    // An element that would fail is reached when the frames fit, and never when the push fails.
    let step = |extra: i64| {
        let sum = builtin("sum", &[builtin("range", &[literal(extra)])]);
        binary("add", local("s"), sum)
    };
    let cases = [
        (binary("div", local("s"), literal(0)), Code::ArithmeticError, false),
        (step(10_001), Code::SizeLimitExceeded, false),
        (step(10_000), Code::MemoryLimitExceeded, true),
    ];
    for (body, code, tight) in cases {
        let leaf = Stacked::new(&four_deep(binary("add", local("a"), local("b")), body));
        let (result, spent) = leaf.run(3, Limits::SYSTEM, over);
        assert_eq!(result.expect_err("the push").error, scratch_full(), "{code:?}");
        // Memory for all up to the push and a little more, not for the element's list.
        let limits = if tight {
            Limits {
                memory: spent.memory + 1_000,
                ..Limits::SYSTEM
            }
        } else {
            Limits::SYSTEM
        };
        let failure = leaf.run(3, limits, fits).0.expect_err("the element");
        assert_eq!(failure.code(), code);
        assert_eq!(failure.elements, vec![0, 0, 0, 0]);
        let failure = leaf.run(3, limits, over).0.expect_err("the push");
        assert_eq!(failure.error, scratch_full(), "{code:?}");
    }
}

// ---- local functions recursing through collection nodes ----

/// One backend for the recursive cases, with no disk cache (R-SBX-20).
static WASM: LazyLock<Arc<Wasm>> = LazyLock::new(|| Arc::new(Wasm::new(None)));

/// The leaf `G(n: Number) -> Number` whose body is `body`, on `n` through the differential harness: the same value or
/// diagnostic, fuel and memory on both backends, also one unit of fuel and one byte of memory short. On a thread with
/// the CLI's 64 MiB stack (R-RUN-25), since the interpreter recurses on the Rust stack.
fn recursive(body: Json, n: i64) -> Outcome {
    let thread = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let checked: Checked = program("language: velme/0.3\n\ngoal G(n: Number) -> Number:\n    plan: \"x\"\n");
        let goal: GoalId = goal_id(&checked, "G");
        let document = json!({
            "effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": "G", "types": {},
            "domains": {}, "inputs": [["n", number()]], "output": number(), "body": body,
        });
        let ir = valid_ir(&checked, &document.to_string());
        differential(&WASM, &checked, goal, &ir, &[Value::Number(n.into())]).unwrap_or_else(|e| panic!("{e}"))
    });
    thread
        .expect("a thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// The "at item" notes of a failure's diagnostic, and the note after them.
fn item_notes(notes: &[String]) -> (Vec<&str>, Option<&str>) {
    let items = notes
        .iter()
        .filter_map(|note| note.strip_prefix("this happened at item "))
        .filter_map(|note| note.split(' ').next())
        .collect();
    (items, notes.last().map(String::as_str))
}

/// AC-SBX-12, by recursion alone: a bill of materials whose every part is made of `n` parts, `part(k) = if k <= 0
/// then 0 else sum(map(range(n), i -> part(k - 1)))`, on lists of 10 000, nests a `map` frame of 240 064 bytes per
/// level until the 70th push takes the real 16 MiB past its budget, with nothing opened beforehand: `VL0610` "nested
/// too deeply" at that push on both backends, with the same fuel, memory and items, 69 frames below it each visiting
/// its first part, and with a unit of fuel or a byte of memory less, the same `VL0601` or `VL0604` before it.
#[test]
fn ac_sbx_12_a_recursive_bill_of_materials_meets_the_scratch_stack_at_the_same_push_on_both_backends() {
    let parts = collection(
        "map",
        &builtin("range", &[input("n")]),
        "i",
        apply("part", &[binary("sub", local("k"), literal(1))]),
    );
    let body = condition(
        binary("le", local("k"), literal(0)),
        literal(0),
        builtin("sum", &[parts]),
    );
    let bom = letfn(
        &[function("part", &[("k", number())], number(), body)],
        apply("part", &[input("n")]),
    );
    let (result, spent) = recursive(bom, 10_000);
    let failure = result.expect_err("past the stack");
    assert_eq!(failure.code, Code::NestingTooDeep);
    assert!(
        failure.message.contains("nested too deeply") && failure.message.contains("16 MiB"),
        "{}",
        failure.message
    );
    let fits = STACK_BYTES / LONG_FRAME;
    assert_eq!(fits, 69);
    let (items, last) = item_notes(&failure.notes);
    assert_eq!(items, vec!["0"; 8]);
    assert_eq!(last, Some(format!("and {} more enclosing lists", fits - 8).as_str()));
    // Each level made its list of 10 000 before its push.
    assert_eq!(spent.memory, u64::from(fits + 1) * (16 + 16 * 10_000));
}

/// AC-SBX-14: a failure inside a local function applied in the lambda of a `map` nested in another names the same
/// items on both backends, read on WASM through the frame walk: `walk(k) = if k <= 0 then 1 / 0 else
/// sum(map(range(k + 1), i -> sum(map([i], j -> if j < k then 0 else walk(k - 1)))))` on 6 fails 12 lists deep, the
/// innermost 8 named, outermost of them first, then "and 4 more enclosing lists" (D-196). The frame walk refuses a
/// link outside the region or not below its frame, and a `to_text` pointer off the chain, as `VL0607`
/// (`velme-wasm`'s `r_sbx_11_a_trap_the_module_does_not_explain_is_vl0607`).
#[test]
fn ac_sbx_14_a_failure_in_a_local_function_in_nested_maps_names_the_same_items_on_both_backends() {
    let recurse = condition(
        binary("lt", local("j"), local("k")),
        literal(0),
        apply("walk", &[binary("sub", local("k"), literal(1))]),
    );
    let inner = collection(
        "map",
        &json!({"kind": "list", "of": number(), "items": [local("i")]}),
        "j",
        recurse,
    );
    let outer = collection(
        "map",
        &builtin("range", &[binary("add", local("k"), literal(1))]),
        "i",
        builtin("sum", &[inner]),
    );
    let body = condition(
        binary("le", local("k"), literal(0)),
        binary("div", literal(1), literal(0)),
        builtin("sum", &[outer]),
    );
    let walk = letfn(
        &[function("walk", &[("k", number())], number(), body)],
        apply("walk", &[input("n")]),
    );
    let failure = recursive(walk, 6).0.expect_err("divides by zero");
    assert_eq!(failure.code, Code::ArithmeticError);
    // The lists are the inner `map` at 0 and the outer at k, for k from 1 to 6: the innermost 8, outermost of them
    // first.
    let (items, last) = item_notes(&failure.notes);
    assert_eq!(items, ["4", "0", "3", "0", "2", "0", "1", "0"]);
    assert_eq!(last, Some("and 4 more enclosing lists"));
}
