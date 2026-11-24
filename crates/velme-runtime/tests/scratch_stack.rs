//! The scratch stack at its budget on both backends (`runtime/31` R-SBX-19, `runtime/30` R-RUN-39, D-182, D-184):
//! `VL0610` at the same push, with the same fuel, memory and items, and in D-88's order against the other limits.
//! The four collection nodes the validator nests open at most 960 256 bytes, far from 16 MiB, so each run opens the
//! rest first, the interpreter through `push_scratch` and the module through `velme-wasm`'s `test-hooks`; local
//! functions reach it on their own (P4h).
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use serde_json::{Value as Json, json};
use velme_builtins::execution::{Error, Failure, Interrupt, Limits, Spent};
use velme_builtins::limits::SCRATCH_STACK_BYTES;
use velme_builtins::{BUILTINS_VERSION, Value};
use velme_diagnostics::{Code, Span};
use velme_interp::Evaluator;
use velme_ir::{IR_VERSION, ValidIr};
use velme_test_support::ir_json::{binary, builtin, input, literal, local, number};
use velme_test_support::{program, valid_ir};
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
            "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": "G", "types": {},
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
