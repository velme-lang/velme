//! Local recursion and the scratch stack (`runtime/30` R-RUN-35–36, R-RUN-39, R-RUN-25; D-182): how deep `apply`
//! may go, in what order it pays, and where the frames of collection nodes run out.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value as Json, json};
use velme_builtins::execution::{Interrupt, MAX_ITEM_NOTES};
use velme_builtins::limits::{MAX_FUEL, MAX_RECURSION_DEPTH, SCRATCH_STACK_BYTES};
use velme_builtins::memory::charged_bytes;
use velme_builtins::{BUILTINS_VERSION, Number, Value};
use velme_diagnostics::render::{JsonDiagnostic, LineIndex, render_human};
use velme_diagnostics::{Code, Span};
use velme_interp::{Budget, Error, Evaluator, Failure, Limits, Output, run, run_measured};
use velme_ir::{CheckScope, IR_VERSION, Node, ReservedKeys, from_json_str};
use velme_test_support::differential::documents;
use velme_test_support::{goal_id, program, read, repo, valid_ir};

/// The goals the IR documents below implement.
const GOALS: &str = r#"language: velme/0.3

goal Depth(n: Number) -> Number:
    plan: "Something of n, recursively."

goal Nest(n: Number) -> Boolean:
    plan: "Whether lists nest n deep."

goal Every(xs: List<Number>) -> Boolean:
    plan: "Something of the numbers."

goal Total(xs: List<Number>) -> Number:
    plan: "Sum the numbers."
"#;

/// The CLI's stack, which every command runs on (`runtime/30` R-RUN-25).
const CLI_STACK: usize = 64 * 1024 * 1024;

/// `f` on a thread with the CLI's stack.
fn on_cli_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(CLI_STACK)
        .spawn(f)
        .expect("thread")
        .join()
        .expect("fits the stack")
}

fn num(n: i64) -> Json {
    json!({"kind": "literal", "type": {"t": "Number"}, "value": n})
}

fn local(name: &str) -> Json {
    json!({"kind": "local", "name": name})
}

fn input(name: &str) -> Json {
    json!({"kind": "input", "name": name})
}

fn binary(op: &str, left: Json, right: Json) -> Json {
    json!({"kind": "binary", "op": op, "left": left, "right": right})
}

fn cond(c: Json, then: Json, otherwise: Json) -> Json {
    json!({"kind": "if", "cond": c, "then": then, "else": otherwise})
}

fn apply(name: &str, args: Vec<Json>) -> Json {
    json!({"kind": "apply", "fn": name, "args": args})
}

fn builtin(name: &str, args: Vec<Json>) -> Json {
    json!({"kind": "builtin", "name": name, "args": args})
}

/// `kind` (`map`, `any`, …) over `list` with the lambda `param => body`.
fn collection(kind: &str, list: Json, param: &str, body: Json) -> Json {
    json!({"kind": kind, "list": list, "fn": {"param": param, "body": body}})
}

/// `1 / 0 == 0`: a Boolean that fails with `VL0602`.
fn divide_by_zero() -> Json {
    binary("eq", binary("div", num(1), num(0)), num(0))
}

/// The root `letfn` of one function `f(k: Number) -> output` with `body`, the goal's body applying `f(n)`.
fn letfn(output: &str, body: Json) -> Json {
    json!({"kind": "letfn",
           "fns": [{"name": "f", "params": [["k", {"t": "Number"}]], "output": {"t": output}, "body": body}],
           "body": apply("f", vec![input("n")])})
}

/// The IR document of a [`GOALS`] goal with `body`.
fn document(goal: &str, body: &Json) -> String {
    let (inputs, output) = match goal {
        "Depth" => (json!([["n", {"t": "Number"}]]), json!({"t": "Number"})),
        "Nest" => (json!([["n", {"t": "Number"}]]), json!({"t": "Boolean"})),
        "Total" => (
            json!([["xs", {"t": "List", "of": {"t": "Number"}}]]),
            json!({"t": "Number"}),
        ),
        _ => panic!("no goal {goal}"),
    };
    json!({"effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": goal, "types": {}, "domains": {},
           "inputs": inputs, "output": output, "body": body})
    .to_string()
}

/// `goal` with `body`, run on `n` within `limits`.
fn eval(goal: &str, body: &Json, n: i64, limits: Limits) -> Result<Output, Failure> {
    let program = program(GOALS);
    let ir = valid_ir(&program, &document(goal, body));
    run(&ir, vec![Value::Number(n.into())], Vec::new(), limits)
}

#[test]
fn p6x_gate_r3_overflowing_sum_debits_the_full_list_scan_from_shared_fuel() {
    let ir = valid_ir(&program(GOALS), &document("Total", &builtin("sum", vec![input("xs")])));
    let max = Number::parse("79228162514264337593543950335").expect("largest Number");
    for (overflow_at, allowance) in [(10_000, 20_000), (2, 20_000), (10_000, 50)] {
        let mut items = vec![Value::from(Number::ONE); 10_000];
        items[overflow_at - 1] = Value::from(max);
        let inputs = vec![Value::list(items)];
        let budget = Budget::new(Limits::SYSTEM);
        let (ordinary, spent) = run_measured(&ir, inputs.clone(), Vec::new(), budget.clone());
        let expected_error = Number::from(i64::try_from(overflow_at - 1).expect("item count fits"))
            .checked_add(max)
            .expect_err("overflows");
        assert_eq!(
            ordinary.expect_err("sum overflows").error,
            Error::Builtin(expected_error.clone())
        );
        assert_eq!(
            spent.fuel, 2,
            "ordinary failure pays just the builtin and input entry units"
        );

        let remaining = Arc::new(AtomicU64::new(allowance));
        let read = Arc::clone(&remaining);
        let charge = Arc::clone(&remaining);
        let interrupt = Interrupt::new(|| false).with_fuel_meter(
            move || read.load(Ordering::Relaxed),
            move |fuel| {
                charge
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                        Some(left.saturating_sub(fuel))
                    })
                    .is_ok_and(|left| left >= fuel)
            },
        );
        let (replay, _) = run_measured(&ir, inputs, Vec::new(), budget.watched(Some(interrupt)));
        assert_eq!(
            replay.expect_err("sum overflows during replay").error,
            Error::Builtin(expected_error)
        );
        assert_eq!(remaining.load(Ordering::Relaxed), allowance.saturating_sub(10_002));
    }
}

/// `f(k) = if k == 0 then base else step(f(k - 1))`.
fn countdown(base: Json, step: impl FnOnce(Json) -> Json) -> Json {
    let recurse = apply("f", vec![binary("sub", local("k"), num(1))]);
    letfn("Number", cond(binary("eq", local("k"), num(0)), base, step(recurse)))
}

fn too_deep() -> Error {
    Error::TooDeep {
        max_depth: MAX_RECURSION_DEPTH,
    }
}

/// AC-RUN-35: a local function recursing 256 frames deep returns, and at 257 the run fails with `VL0610`; the 257th
/// body never runs, since a body that divides by zero at the bottom is reached at 256 frames and not at 257.
#[test]
fn ac_run_35_recursion_returns_at_256_frames_and_stops_before_the_257th_body() {
    on_cli_stack(|| {
        let plus_one = countdown(num(0), |rec| binary("add", rec, num(1)));
        let out = eval("Depth", &plus_one, 255, Limits::SYSTEM).expect("256 frames");
        assert_eq!(out.value, Value::Number(255i64.into()));
        let failure = eval("Depth", &plus_one, 256, Limits::SYSTEM).expect_err("257 frames");
        assert_eq!(failure.error, too_deep());
        assert_eq!(failure.code(), Code::NestingTooDeep);
        let bottom = countdown(binary("div", num(1), num(0)), |rec| rec);
        let at_256 = eval("Depth", &bottom, 255, Limits::SYSTEM).expect_err("the 256th body runs");
        assert_eq!(at_256.code(), Code::ArithmeticError);
        let at_257 = eval("Depth", &bottom, 256, Limits::SYSTEM).expect_err("the 257th body doesn't");
        assert_eq!(at_257.error, too_deep());
    });
}

/// AC-RUN-35: `apply` charges its entry fuel before its arguments, and evaluates them before the depth check.
#[test]
fn ac_run_35_apply_pays_its_entry_then_its_arguments_then_the_depth() {
    on_cli_stack(|| {
        // `letfn` (1), `apply` (1), then `1 / 0` (3): with fuel for the argument but not the entry too, it is
        // `VL0601`; with both, the argument's `VL0602`.
        let identity = json!({"kind": "letfn",
            "fns": [{"name": "f", "params": [["k", {"t": "Number"}]], "output": {"t": "Number"}, "body": local("k")}],
            "body": apply("f", vec![binary("div", num(1), num(0))])});
        let fuel = |fuel| Limits { fuel, memory: 1 << 20 };
        let short = eval("Depth", &identity, 0, fuel(4)).expect_err("out of fuel");
        assert_eq!(short.code(), Code::BudgetExceeded);
        let enough = eval("Depth", &identity, 0, fuel(5)).expect_err("divides by zero");
        assert_eq!(enough.code(), Code::ArithmeticError);
        // The 257th apply's argument fails before its depth is checked.
        let failing_argument = countdown(apply("f", vec![binary("div", num(1), num(0))]), |rec| rec);
        let failure = eval("Depth", &failing_argument, 255, Limits::SYSTEM).expect_err("fails");
        assert_eq!(failure.code(), Code::ArithmeticError);
        let fine_argument = countdown(apply("f", vec![num(0)]), |rec| rec);
        let failure = eval("Depth", &fine_argument, 255, Limits::SYSTEM).expect_err("fails");
        assert_eq!(failure.error, too_deep());
    });
}

/// AC-RUN-36: recursion that never stops runs out of fuel (`VL0601`), not stack; and 256 frames charge no memory:
/// the figure is the 0 of a Number result, and the fuel the nodes alone, 10 per frame and 5 for the last (R-RUN-36).
#[test]
fn ac_run_36_runaway_recursion_runs_out_of_fuel_and_frames_cost_no_memory() {
    on_cli_stack(|| {
        let twice = countdown(num(0), |rec| binary("add", rec.clone(), rec));
        let limits = Limits {
            fuel: 1_000_000,
            memory: 1 << 20,
        };
        let failure = eval("Depth", &twice, 200, limits).expect_err("never stops");
        assert_eq!(failure.error, Error::OutOfFuel { max_fuel: 1_000_000 });
        let plus_one = countdown(num(0), |rec| binary("add", rec, num(1)));
        let out = eval("Depth", &plus_one, 255, Limits::SYSTEM).expect("returns");
        assert_eq!((out.fuel, out.memory), (3 + 255 * 10 + 5, 0));
    });
}

/// `levels` nodes deep, `inner` at the bottom: a Number through `neg`s, an even count of which leaves it as it was.
fn negated(levels: usize, inner: Json) -> Json {
    (0..levels).fold(inner, |arg, _| json!({"kind": "unary", "op": "neg", "arg": arg}))
}

/// AC-RUN-37: the deepest local recursion — 256 frames, each a function body 64 levels deep down to its `apply`
/// through four nested lambdas and the kinds that take the most Rust stack per level, from a root body nested 127
/// levels down to its first `apply` — runs on the CLI's 64 MiB stack (R-RUN-25), in an unoptimized build too.
#[test]
fn ac_run_37_the_deepest_local_recursion_fits_the_cli_stack() {
    // P7b2a: browser host checks must leave room for this recursion on the native debug stack.
    // The function's body: `if` (1); `sum` and `map` for each of four levels (2–9), each lambda's body the next
    // `sum`; 52 `add`s (10–61) with the recursion in their left operand; `apply` (62) of `k - 1` (63) and its
    // operands (64).
    let recurse = apply("f", vec![binary("sub", local("k"), num(1))]);
    let added = (0..52).fold(recurse, |left, _| binary("add", left, num(0)));
    let inner = (1..=4).rev().fold(added, |body, level| {
        let list = builtin("range", vec![num(1)]);
        builtin("sum", vec![collection("map", list, &format!("x{level}"), body)])
    });
    let body = cond(binary("eq", local("k"), num(0)), num(0), inner);
    let root = json!({"kind": "letfn",
        "fns": [{"name": "f", "params": [["k", {"t": "Number"}]], "output": {"t": "Number"}, "body": body}],
        // `letfn` (1), 124 `neg`s (2–125), `apply` (126) of `n` (127).
        "body": negated(124, apply("f", vec![input("n")]))});
    let mut past = root.clone();
    past["fns"][0]["body"]["else"] = negated(1, past["fns"][0]["body"]["else"].clone());
    let one_more = document("Depth", &past);
    let outcome = on_cli_stack(move || {
        let program = program(GOALS);
        let calls = velme_test_support::calls(&program, goal_id(&program, "Depth")).expect("calls");
        let request = velme_ir::Request {
            program: &program,
            goal: goal_id(&program, "Depth"),
            calls: &calls,
            origin: velme_ir::Origin::Complete,
        };
        // One level more is past the 64 of a function's body.
        let rejected = velme_ir::validate(&one_more, &request)
            .is_err_and(|diags| diags.iter().any(|d| d.message.contains("local function's body")));
        let ir = valid_ir(&program, &document("Depth", &root));
        let output = run(&ir, vec![Value::Number(255i64.into())], Vec::new(), Limits::SYSTEM).expect("runs");
        let over = run(&ir, vec![Value::Number(256i64.into())], Vec::new(), Limits::SYSTEM).expect_err("257 frames");
        (rejected, output.value, over)
    });
    let (rejected, value, over) = outcome;
    assert_eq!(
        (rejected, value, &over.error),
        (true, Value::Number(0i64.into()), &too_deep())
    );
    // P4e review 1, D-196: the failure is inside 4 × 256 = 1 024 list items; its diagnostic names the innermost 8
    // and counts the rest in one note.
    assert_eq!(over.elements.len(), 1_024);
    let notes = over.diagnostic("Depth", Span::new(0, 1)).notes;
    assert_eq!(notes.len(), MAX_ITEM_NOTES + 1, "{notes:#?}");
    assert!(
        notes[..MAX_ITEM_NOTES]
            .iter()
            .all(|n| n == "this happened at item 0 of a list (counting from 0)"),
        "{notes:#?}"
    );
    assert_eq!(notes[MAX_ITEM_NOTES], "and 1016 more enclosing lists");
}

/// D-196: up to 8 enclosing items each get a note, in the order they always had (outermost first); a ninth is
/// counted in one more note.
#[test]
fn d_196_item_notes_stop_at_the_innermost_eight() {
    let notes = |elements: Vec<usize>| {
        Failure {
            error: too_deep(),
            elements,
        }
        .diagnostic("Depth", Span::new(0, 1))
        .notes
    };
    let item = |i: usize| format!("this happened at item {i} of a list (counting from 0)");
    assert_eq!(notes((0..8).collect()), (0..8).rev().map(item).collect::<Vec<_>>());
    let mut nine: Vec<String> = (0..8).rev().map(item).collect();
    nine.push("and 1 more enclosing list".to_owned());
    assert_eq!(notes((0..9).collect()), nine);
}

/// The bytes of a list of `n` Numbers (§7.1).
fn list_bytes(n: i64) -> u64 {
    charged_bytes(&Value::list((0..n).map(|i| Value::Number(i.into())).collect()))
}

/// `f(k) = any(range(10000), x => if k == 1 then bad else f(k - 1))`: k frames of `any` open at once over 10 000
/// items, the innermost's first element `bad`.
fn nested_any(bad: Json) -> Json {
    let list = builtin("range", vec![num(10_000)]);
    let element = cond(
        binary("eq", local("k"), num(1)),
        bad,
        apply("f", vec![binary("sub", local("k"), num(1))]),
    );
    letfn("Boolean", collection("any", list, "x", element))
}

fn scratch_full() -> Error {
    Error::ScratchFull {
        max_bytes: SCRATCH_STACK_BYTES,
    }
}

/// AC-RUN-38: 69 frames of 64 + 24 × 10 000 bytes fit in 16 MiB and the 70th push fails with `VL0610`, after its
/// entry fuel and its operands and before any element: with fuel for the entry but not the list it is `VL0601`,
/// with memory for 69 lists and not the 70th it is `VL0604` (P4e review 2), a `reduce`'s failing `init` wins over
/// its push (D-195), and an element that would fail `VL0602`, `VL0606` or `VL0604` is never reached (R-RUN-39).
#[test]
fn ac_run_38_a_push_past_the_scratch_stack_fails_before_any_element() {
    on_cli_stack(|| {
        let frame = 64 + 24 * 10_000;
        assert!(69 * frame <= SCRATCH_STACK_BYTES && 70 * frame > SCRATCH_STACK_BYTES);
        let fine = nested_any(json!({"kind": "literal", "type": {"t": "Boolean"}, "value": true}));
        let fits = eval("Nest", &fine, 69, Limits::SYSTEM).expect("69 frames");
        assert_eq!(fits.value, Value::Boolean(true));
        let over = eval("Nest", &fine, 70, Limits::SYSTEM).expect_err("70 frames");
        assert_eq!(over.error, scratch_full());
        assert_eq!(over.code(), Code::NestingTooDeep);
        // The fuel `VL0610` reports covers the 70th node's list; one less fails on that list instead.
        let program = program(GOALS);
        let ir = valid_ir(&program, &document("Nest", &fine));
        let (result, spent) = velme_interp::run_measured(
            &ir,
            vec![Value::Number(70i64.into())],
            Vec::new(),
            velme_interp::Budget::new(Limits::SYSTEM),
        );
        assert_eq!(result.expect_err("70 frames").error, scratch_full());
        let short = Limits {
            fuel: spent.fuel - 1,
            memory: Limits::SYSTEM.memory,
        };
        assert_eq!(
            eval("Nest", &fine, 70, short).expect_err("short").code(),
            Code::BudgetExceeded
        );
        // P4e review 2: the 70th node's `list` is allocated before its push, so a memory limit one byte short of
        // 70 lists fails there, with `VL0604`, where a push before the list would give `VL0610`.
        let range = list_bytes(10_000);
        let lists = Limits {
            fuel: MAX_FUEL,
            memory: 70 * range - 1,
        };
        assert_eq!(
            eval("Nest", &fine, 69, lists).map(|o| o.value),
            Ok(Value::Boolean(true))
        );
        assert_eq!(
            eval("Nest", &fine, 70, lists).expect_err("the 70th list").code(),
            Code::MemoryLimitExceeded
        );
        // D-195: a `reduce` pushes after its `init` too, so the 70th node failing in `init` reports that.
        let reduce = |init: Json| {
            nested_any(
                json!({"kind": "reduce", "list": builtin("range", vec![num(10_000)]), "init": init,
                "fn": {"acc": "s", "param": "y", "body": local("s")}}),
            )
        };
        let truth = json!({"kind": "literal", "type": {"t": "Boolean"}, "value": true});
        assert_eq!(
            eval("Nest", &reduce(truth), 69, Limits::SYSTEM)
                .expect_err("push")
                .error,
            scratch_full()
        );
        assert_eq!(
            eval("Nest", &reduce(divide_by_zero()), 69, Limits::SYSTEM)
                .expect_err("init")
                .code(),
            Code::ArithmeticError
        );
        // Each element below fails at 69 frames, where it is reached, and isn't reached at 70.
        let twice_range = binary(
            "or",
            builtin("is_empty", vec![builtin("range", vec![num(10_000)])]),
            builtin("is_empty", vec![builtin("range", vec![num(10_000)])]),
        );
        let memory = Limits {
            fuel: MAX_FUEL,
            memory: 70 * range,
        };
        for (bad, limits, code) in [
            (divide_by_zero(), Limits::SYSTEM, Code::ArithmeticError),
            (
                builtin("is_empty", vec![builtin("range", vec![num(20_000)])]),
                Limits::SYSTEM,
                Code::SizeLimitExceeded,
            ),
            (twice_range, memory, Code::MemoryLimitExceeded),
        ] {
            let body = nested_any(bad);
            let reached = eval("Nest", &body, 69, limits).expect_err("reached");
            assert_eq!(reached.code(), code);
            let unreached = eval("Nest", &body, 70, limits).expect_err("not reached");
            assert_eq!(unreached.error, scratch_full(), "{code:?}");
        }
    });
}

/// P4e architect review 1, D-195: recursion through a `reduce`'s `init` holds no frame while it recurses, since the
/// push comes after `init`: 100 levels over 10 000 items return, where frames stacked under `init` would need 100 of
/// 240 064 bytes, past `SCRATCH_STACK_BYTES`.
#[test]
fn p4e_arch_1_recursion_through_reduce_init_stacks_no_frames() {
    on_cli_stack(|| {
        let step = |rec: Json| {
            json!({"kind": "reduce", "list": builtin("range", vec![num(10_000)]), "init": rec,
                "fn": {"acc": "s", "param": "y", "body": local("s")}})
        };
        const { assert!(100 * (64 + 24 * 10_000) > SCRATCH_STACK_BYTES) };
        let out = eval("Depth", &countdown(num(0), step), 100, Limits::SYSTEM).expect("returns");
        assert_eq!(out.value, Value::Number(0i64.into()));
    });
}

/// `depth` nested `any`s over `xs`, each lambda's body the next, the innermost's `a{depth} == 0`.
fn nested_check(depth: usize) -> Json {
    (1..=depth)
        .rev()
        .fold(binary("eq", local(&format!("a{depth}")), num(0)), |body, level| {
            collection("any", input("xs"), &format!("a{level}"), body)
        })
}

/// AC-RUN-39: every 0.2 golden program's fuel and memory figures are those committed before the scratch stack (its
/// `golden_ir_runs` snapshots), and a check nested 32 levels deep over 10 000-item lists — what a lowered check line
/// can reach (D-71), past the collection nesting a goal body may have — stays within `SCRATCH_STACK_BYTES`; 70
/// levels don't.
#[test]
fn ac_run_39_scratch_frames_change_no_0_2_figure_and_hold_a_32_level_check() {
    let golden = program(&read(&repo("tests/golden/ir/goals.velme")));
    let mut compared = 0;
    for path in documents(&repo("tests/golden/ir/accept")) {
        let text = read(&path);
        // The `effect` golden runs with a stub host in the interpreter's unit test, not on the run cases.
        if text.contains("\"letfn\"") || text.contains("\"effect\"") {
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).expect("a file name");
        let snapshot = read(&repo(&format!(
            "crates/velme-interp/tests/snapshots/interp__golden_ir_runs@{name}.snap"
        )));
        let ir = valid_ir(&golden, &text);
        let goal = &golden.goals[goal_id(&golden, &ir.goal().goal).0];
        let cases: Json = from_json_str(
            &read(&repo(&format!("tests/golden/ir/run/{name}"))),
            ReservedKeys::Reject,
        )
        .expect("cases");
        for case in cases.as_array().expect("a list of cases") {
            let decode = |json: &Json, ty| velme_ir::decode_str(&json.to_string(), ty, &golden).expect("decodes");
            let inputs = goal
                .params
                .iter()
                .map(|p| decode(&case["inputs"][&p.name], &p.ty))
                .collect();
            let bindings = goal
                .names()
                .map(|(i, b)| decode(&case["bindings"][&b.name], goal.name_type(i).expect("a name")))
                .collect();
            let limits = Limits {
                fuel: MAX_FUEL,
                memory: u64::MAX,
            };
            let Output { fuel, memory, .. } = run(&ir, inputs, bindings, limits).expect("runs");
            let figures = format!("(fuel {fuel}, memory {memory})");
            assert!(
                snapshot
                    .lines()
                    .any(|l| l.starts_with(&case["inputs"].to_string()) && l.ends_with(&figures)),
                "{name}: {} {figures}",
                case["inputs"]
            );
            compared += 1;
        }
    }
    // Every case of the six 0.2 files.
    assert!(compared >= 13, "{compared}");
    let program = program(GOALS);
    let goal = &program.goals[goal_id(&program, "Every").0];
    let scope = CheckScope::new(&program, goal).expect("a check scope");
    let xs = Value::list((0..10_000i64).map(|i| Value::Number(i.into())).collect());
    let check = |depth: usize| {
        let node: Node = from_json_str(&nested_check(depth).to_string(), ReservedKeys::Reject).expect("a node");
        let lowered = scope.validate(node, &goal.output).expect("a valid check");
        let mut evaluator = Evaluator::new(Limits::SYSTEM);
        evaluator.bind_input("xs", xs.clone());
        evaluator.eval(lowered.trusted())
    };
    assert_eq!(check(32), Ok(Value::Boolean(true)));
    assert_eq!(check(70).expect_err("past the stack").error, scratch_full());
}

/// `VL0610` in both of `reference/90`'s wordings, rendered for a person and as `--json` (AC-QA-04).
#[test]
fn vl0610_reads_as_reference_90_words_it() {
    const SOURCE: &str = "goal Depth(n: Number) -> Number:\n    plan: \"Something of n, recursively.\"\n";
    let span = Span::new(0, SOURCE.len() - 1);
    let lines = LineIndex::new(SOURCE);
    for (name, error) in [("recursion", too_deep()), ("scratch", scratch_full())] {
        let diagnostic = Failure::from(error).diagnostic("Depth", span);
        let diagnostics = [diagnostic];
        let json: Vec<_> = diagnostics
            .iter()
            .map(|d| JsonDiagnostic::new(d, "depth.velme", &lines))
            .collect();
        insta::assert_snapshot!(
            format!("vl0610_{name}_human"),
            render_human(&diagnostics, "depth.velme", Some(SOURCE), false)
        );
        insta::assert_snapshot!(
            format!("vl0610_{name}_json"),
            serde_json::to_string_pretty(&json).expect("diagnostics serialize")
        );
    }
}
