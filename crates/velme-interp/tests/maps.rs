//! Map builders and their shared accounting (R-RUN-04, R-RUN-39).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use serde_json::{Value as Json, json};
use velme_builtins::limits::{MAX_FUEL, SCRATCH_STACK_BYTES};
use velme_builtins::{BUILTINS_VERSION, Function, Value};
use velme_diagnostics::Code;
use velme_interp::{Evaluator, Limits, Probe};
use velme_ir::{IR_VERSION, Node};
use velme_test_support::{goal_id, program, valid_ir};

const SOURCE: &str = "language: velme/0.3\n\ngoal Test(xs: List<Number>) -> Number:\n    plan: \"Test the numbers.\"\n";
fn number(n: i64) -> Json {
    json!({"kind":"literal", "type":{"t":"Number"}, "value":n})
}
fn local(name: &str) -> Json {
    json!({"kind":"local", "name":name})
}
fn input() -> Json {
    json!({"kind":"input", "name":"xs"})
}
fn call(name: &str, args: Vec<Json>) -> Json {
    json!({"kind":"builtin", "name":name, "args":args})
}
fn group(list: Json, key: Json) -> Json {
    json!({"kind":"group_by", "list":list, "fn":{"param":"x", "body":key}})
}
fn tomap(list: Json, key: Json, value: Json) -> Json {
    json!({"kind":"to_map", "list":list, "fn":{"param":"x", "key":key, "value":value}})
}
fn lit(entries: Vec<(Json, Json)>) -> Json {
    json!({"kind":"map_lit", "key":{"t":"Number"}, "value":{"t":"Number"}, "entries":entries})
}
fn doc(map: &Json) -> String {
    json!({"effects":[], "ir_version":IR_VERSION, "builtins_version":BUILTINS_VERSION, "goal":"Test", "types":{}, "domains":{},
        "inputs":[["xs",{"t":"List","of":{"t":"Number"}}]], "output":{"t":"Number"},
        "body":{"kind":"let", "bind":[["m", map]], "body":call("length",vec![local("m")])}}).to_string()
}
fn vals(items: &[i64]) -> Value {
    Value::list(items.iter().map(|n| Value::Number((*n).into())).collect())
}
fn evaluate(map: &Json, xs: Value, limits: Limits) -> (Result<Value, velme_interp::Failure>, velme_interp::Spent) {
    let p = program(SOURCE);
    let ir = valid_ir(&p, &doc(map));
    let mut eval = Evaluator::new(limits);
    eval.bind_input("xs", xs);
    let mut probe = Capture(None);
    let result = eval.eval_probed(ir.body(), &mut probe).map(|_| probe.0.expect("map"));
    let mut spent = eval.spent();
    if result.is_ok() {
        spent.fuel -= 3;
    } else {
        spent.fuel = spent.fuel.saturating_sub(1);
    }
    (result, spent)
}
struct Capture(Option<Value>);
impl Probe for Capture {
    fn value(&mut self, node: &Node, value: &Value) {
        if matches!(node, Node::GroupBy { .. } | Node::ToMap { .. } | Node::MapLit { .. }) {
            self.0 = Some(value.clone());
        }
    }
    fn element(&mut self, _: &Node, _: usize, _: &Value) {}
    fn failed(&mut self, _: &Node, _: &velme_interp::Failure) {}
}
fn entries(v: Value) -> Vec<(Value, Value)> {
    let Value::Map(m) = v else { panic!("map") };
    m.entries().iter().map(|e| (e.key.clone(), e.value.clone())).collect()
}
fn op(op: &str, a: Json, b: Json) -> Json {
    json!({"kind":"binary", "op":op, "left":a, "right":b})
}

#[test]
fn groups_preserve_order_and_empty() {
    let m = group(input(), op("sub", number(3), local("x")));
    let (v, _) = evaluate(&m, vals(&[1, 2, 1]), Limits::SYSTEM);
    assert_eq!(
        entries(v.expect("map")),
        vec![
            (Value::Number(2i64.into()), vals(&[1, 1])),
            (Value::Number(1i64.into()), vals(&[2]))
        ]
    );
    assert!(entries(evaluate(&m, vals(&[]), Limits::SYSTEM).0.expect("empty")).is_empty());
}

#[test]
fn duplicate_keys_keep_first_position_last_value() {
    let m = lit(vec![
        (number(2), number(1)),
        (number(1), number(2)),
        (number(2), number(3)),
    ]);
    assert_eq!(
        entries(evaluate(&m, vals(&[]), Limits::SYSTEM).0.expect("map")),
        vec![
            (Value::Number(2i64.into()), Value::Number(3i64.into())),
            (Value::Number(1i64.into()), Value::Number(2i64.into()))
        ]
    );
    let key = json!({"kind":"if", "cond":op("lt",local("x"),number(3)), "then":number(1), "else":number(2)});
    let m = tomap(input(), key, local("x"));
    assert_eq!(
        entries(evaluate(&m, vals(&[1, 3, 2]), Limits::SYSTEM).0.expect("map")),
        vec![
            (Value::Number(1i64.into()), Value::Number(2i64.into())),
            (Value::Number(2i64.into()), Value::Number(3i64.into()))
        ]
    );
}

#[test]
fn map_builders_charge_examples() {
    let m = lit(vec![(number(2), number(1)), (number(2), number(3))]);
    let (v, spent) = evaluate(&m, vals(&[]), Limits::SYSTEM);
    assert!(v.is_ok());
    assert_eq!((spent.fuel, spent.memory), (11, 56));
    let m = tomap(input(), local("x"), local("x"));
    let (v, spent) = evaluate(&m, vals(&[1, 1]), Limits::SYSTEM);
    assert!(v.is_ok());
    assert_eq!((spent.fuel, spent.memory), (14, 56));
    let m = group(input(), local("x"));
    let (v, spent) = evaluate(&m, vals(&[1, 1]), Limits::SYSTEM);
    assert!(v.is_ok());
    assert_eq!((spent.fuel, spent.memory), (12, 88));
    let (v, spent) = evaluate(&m, vals(&[]), Limits::SYSTEM);
    assert!(v.is_ok());
    assert_eq!((spent.fuel, spent.memory), (2, 16));
}

#[test]
fn readers_charge_entry_and_list_sizes() {
    let map = Value::map_of(vec![(Value::Number(1i64.into()), Value::Number(2i64.into()))], true).expect("map");
    for (f, fuel, bytes) in [
        (Function::Keys, 2, 32),
        (Function::Values, 2, 40),
        (Function::Entries, 2, 72),
    ] {
        let out = f.call(std::slice::from_ref(&map), 100, 1000).expect("reader");
        assert_eq!((out.fuel, out.bytes), (fuel, bytes));
    }
    for f in [Function::Get, Function::Contains] {
        let out = f
            .call(&[map.clone(), Value::Number(1i64.into())], 100, 1000)
            .expect("lookup");
        assert_eq!((out.fuel, out.bytes), (2, 0));
    }
    assert_eq!(Function::Length.call(&[map], 100, 1000).expect("length").bytes, 0);
}

#[test]
fn ten_thousand_and_literal_limit() {
    let xs = vals(&(0..10_000).collect::<Vec<_>>());
    for m in [group(input(), local("x")), tomap(input(), local("x"), local("x"))] {
        assert_eq!(
            entries(evaluate(&m, xs.clone(), Limits::SYSTEM).0.expect("10k")).len(),
            10_000
        );
    }
    let m = lit((0..1000).map(|n| (number(n), number(n))).collect());
    assert_eq!(
        entries(evaluate(&m, vals(&[]), Limits::SYSTEM).0.expect("1000")).len(),
        1000
    );
    let m = lit((0..1001).map(|n| (number(n), number(n))).collect());
    let p = program(SOURCE);
    let errors = velme_ir::validate(
        &doc(&m),
        &velme_ir::Request {
            program: &p,
            goal: goal_id(&p, "Test"),
            calls: &[],
            origin: velme_ir::Origin::Complete,
        },
    )
    .expect_err("1001 pairs");
    assert!(errors.iter().any(|e| e.code == Code::IRInvalid));
}

#[test]
fn frames_fail_before_elements_and_pop_after_failure() {
    let bad = op("div", number(1), number(0));
    for (m, width, count) in [
        (group(input(), bad.clone()), 32, 1),
        (tomap(input(), bad.clone(), number(0)), 48, 1),
        (lit(vec![(bad.clone(), number(0))]), 48, 1),
    ] {
        let p = program(SOURCE);
        let ir = valid_ir(&p, &doc(&m));
        let mut eval = Evaluator::new(Limits::SYSTEM);
        eval.bind_input("xs", vals(&[1]));
        let frame = 64 + width * count;
        eval.push_scratch(SCRATCH_STACK_BYTES - frame + 1).expect("reserve");
        assert_eq!(eval.eval(ir.body()).expect_err("overflow").code(), Code::NestingTooDeep);
        eval.pop_scratch(SCRATCH_STACK_BYTES - frame + 1);
        assert_eq!(eval.eval(ir.body()).expect_err("element").code(), Code::ArithmeticError);
        eval.push_scratch(SCRATCH_STACK_BYTES).expect("frame popped");
    }
}

#[test]
fn memory_precedes_remaining_fuel() {
    let m = lit(vec![(number(1), number(2))]);
    let limits = Limits { fuel: 4, memory: 0 };
    assert_eq!(
        evaluate(&m, vals(&[]), limits).0.expect_err("entry fuel").code(),
        Code::MemoryLimitExceeded
    );
    let limits = Limits { fuel: 4, memory: 56 };
    assert_eq!(
        evaluate(&m, vals(&[]), limits).0.expect_err("remaining fuel").code(),
        Code::BudgetExceeded
    );
    let limits = Limits { fuel: 0, memory: 0 };
    assert_eq!(
        evaluate(&m, vals(&[]), limits).0.expect_err("entry").code(),
        Code::BudgetExceeded
    );
}

fn text(s: &str) -> Json {
    json!({"kind":"literal", "type":{"t":"Text"}, "value":s})
}
fn text_lit(entries: Vec<(Json, Json)>) -> Json {
    json!({"kind":"map_lit", "key":{"t":"Text"}, "value":{"t":"Number"}, "entries":entries})
}

#[test]
fn text_key_fuel_and_unicode_equality() {
    let long = "é".repeat(33);
    let m = text_lit(vec![
        (text(""), number(1)),
        (text(&long), number(2)),
        (text(""), number(3)),
    ]);
    let (out, spent) = evaluate(&m, vals(&[]), Limits::SYSTEM);
    assert_eq!((spent.fuel, spent.memory), (22, 168));
    let map = out.expect("map");
    for (key, want) in [("", 3), (&long, 7)] {
        for f in [Function::Get, Function::Contains] {
            let result = f.call(&[map.clone(), Value::text(key)], 100, 1000).expect("lookup");
            assert_eq!((result.fuel, result.bytes), (want, 0));
        }
    }
    let m = text_lit(vec![(text("é"), number(1)), (text("e\u{301}"), number(2))]);
    assert_eq!(
        entries(evaluate(&m, vals(&[]), Limits::SYSTEM).0.expect("distinct")).len(),
        2
    );
}

#[test]
fn key_value_and_pair_failure_order() {
    let bad = op("div", number(1), number(0));
    let too_large = call("length", vec![call("range", vec![number(10_001)])]);
    let failure = |m: Json| evaluate(&m, vals(&[1]), Limits::SYSTEM).0.expect_err("failure").code();
    assert_eq!(
        failure(lit(vec![(bad.clone(), too_large.clone())])),
        Code::ArithmeticError
    );
    assert_eq!(
        failure(lit(vec![(too_large.clone(), bad.clone())])),
        Code::SizeLimitExceeded
    );
    assert_eq!(
        failure(lit(vec![(number(1), bad.clone()), (too_large.clone(), number(1))])),
        Code::ArithmeticError
    );
    assert_eq!(
        failure(tomap(input(), bad.clone(), too_large.clone())),
        Code::ArithmeticError
    );
    assert_eq!(
        failure(tomap(input(), too_large.clone(), bad.clone())),
        Code::SizeLimitExceeded
    );
    let conditional = |first: Json, second: Json| json!({"kind":"if", "cond":op("eq",local("x"),number(1)), "then":first, "else":second});
    let m = tomap(input(), conditional(number(1), too_large), conditional(bad, number(1)));
    assert_eq!(
        evaluate(&m, vals(&[1, 2]), Limits::SYSTEM)
            .0
            .expect_err("first value")
            .code(),
        Code::ArithmeticError
    );
}

#[test]
fn optional_group_items_are_charged() {
    let m = group(
        json!({"kind":"list", "of":{"t":"Optional","of":{"t":"Number"}}, "items":[number(1), number(2)]}),
        number(0),
    );
    let (out, spent) = evaluate(&m, vals(&[]), Limits::SYSTEM);
    assert_eq!(spent.memory, 64 + 16 + 8 + 16 + 64);
    let pair = entries(out.expect("group"));
    let Value::List(items) = &pair[0].1 else {
        panic!("group list")
    };
    assert!(items.optional_items());
}

#[test]
fn size_precedes_memory_and_last_fuel() {
    let xs = vals(&(0..10_001).collect::<Vec<_>>());
    for m in [group(input(), local("x")), tomap(input(), local("x"), local("x"))] {
        let limits = Limits {
            fuel: MAX_FUEL,
            memory: 0,
        };
        assert_eq!(
            evaluate(&m, xs.clone(), limits).0.expect_err("size").code(),
            Code::SizeLimitExceeded
        );
    }
}

#[test]
fn exact_frame_sizes_and_operand_precedence() {
    let bad = op("div", number(1), number(0));
    for (m, width, n) in [
        (group(input(), bad.clone()), 32, 3usize),
        (tomap(input(), bad.clone(), number(0)), 48, 3),
        (lit(vec![(bad.clone(), number(0)); 3]), 48, 3),
    ] {
        let p = program(SOURCE);
        let ir = valid_ir(&p, &doc(&m));
        let frame = 64 + width * n as u64;
        for (reserved, code) in [
            (SCRATCH_STACK_BYTES - frame, Code::ArithmeticError),
            (SCRATCH_STACK_BYTES - frame + 1, Code::NestingTooDeep),
        ] {
            let mut eval = Evaluator::new(Limits::SYSTEM);
            eval.bind_input("xs", vals(&[1, 2, 3]));
            eval.push_scratch(reserved).expect("reserve");
            assert_eq!(eval.eval(ir.body()).expect_err("failure").code(), code);
            eval.pop_scratch(reserved);
            eval.push_scratch(SCRATCH_STACK_BYTES).expect("frame popped");
        }
    }
    for m in [
        group(call("range", vec![number(10)]), number(0)),
        tomap(call("range", vec![number(10)]), number(0), number(0)),
    ] {
        let p = program(SOURCE);
        let ir = valid_ir(&p, &doc(&m));
        let mut eval = Evaluator::new(Limits {
            fuel: MAX_FUEL,
            memory: 0,
        });
        eval.bind_input("xs", vals(&[]));
        eval.push_scratch(SCRATCH_STACK_BYTES).expect("reserve");
        assert_eq!(
            eval.eval(ir.body()).expect_err("operand allocation").code(),
            Code::MemoryLimitExceeded
        );
    }
    for m in [
        group(call("range", vec![bad.clone()]), number(0)),
        tomap(call("range", vec![bad.clone()]), number(0), number(0)),
    ] {
        let p = program(SOURCE);
        let ir = valid_ir(&p, &doc(&m));
        let mut eval = Evaluator::new(Limits::SYSTEM);
        eval.bind_input("xs", vals(&[]));
        eval.push_scratch(SCRATCH_STACK_BYTES).expect("reserve");
        assert_eq!(eval.eval(ir.body()).expect_err("operand").code(), Code::ArithmeticError);
    }
}

#[test]
fn golden_map_builder_ir_per_criterion() {
    let cases = [
        ("ac_run_46_ir", group(input(), local("x"))),
        (
            "ac_run_47_ir",
            lit(vec![(number(1), number(2)), (number(1), number(3))]),
        ),
        ("ac_run_48_ir", text_lit(vec![(text(""), number(1))])),
        ("ac_run_49_ir", tomap(input(), local("x"), local("x"))),
        ("ac_run_50_ir", group(input(), local("x"))),
        ("ac_run_51_ir", lit(vec![(number(1), number(2))])),
        ("ac_run_52_ir", tomap(input(), local("x"), local("x"))),
    ];
    let p = program(SOURCE);
    for (name, body) in cases {
        let source = doc(&body);
        let _ir = valid_ir(&p, &source);
        let json: Json = serde_json::from_str(&source).expect("json");
        insta::assert_snapshot!(name, serde_json::to_string_pretty(&json).expect("pretty"));
    }
}

#[test]
fn optional_map_values_use_inferred_types() {
    let nothing = json!({"kind":"literal", "type":{"t":"Nothing"}, "value":null});
    let optional =
        json!({"kind":"if", "cond":op("eq",local("x"),number(1)), "then":nothing.clone(), "else":local("x")});
    let m = tomap(input(), local("x"), optional);
    let (v, spent) = evaluate(&m, vals(&[1, 2]), Limits::SYSTEM);
    let Value::Map(map) = v.expect("map") else {
        panic!("map")
    };
    assert!(map.optional_values());
    assert_eq!(spent.memory, 96);
    let m = json!({"kind":"map_lit", "key":{"t":"Number"}, "value":{"t":"Optional","of":{"t":"Number"}},
        "entries":[[number(1),nothing],[number(2),number(2)]]});
    let (v, spent) = evaluate(&m, vals(&[]), Limits::SYSTEM);
    let Value::Map(map) = v.expect("map") else {
        panic!("map")
    };
    assert!(map.optional_values());
    assert_eq!(spent.memory, 96);
}

#[test]
fn long_keys_and_empty_maps_all_builders_and_readers() {
    let long = "x".repeat(129);
    for (m, expected_fuel) in [
        (group(input(), text(&long)), 30),
        (tomap(input(), text(&long), local("x")), 32),
    ] {
        let (v, spent) = evaluate(&m, vals(&[1, 1]), Limits::SYSTEM);
        assert!(v.is_ok());
        assert_eq!(spent.fuel, expected_fuel);
        let (v, spent) = evaluate(&m, vals(&[]), Limits::SYSTEM);
        assert_eq!(spent.fuel, 2);
        let empty = v.expect("empty");
        for f in [Function::Get, Function::Contains] {
            let out = f
                .call(&[empty.clone(), Value::text(&long)], 100, 1000)
                .expect("empty lookup");
            assert_eq!((out.fuel, out.bytes), (1, 0));
        }
        for f in [Function::Length, Function::Keys, Function::Values, Function::Entries] {
            let out = f.call(std::slice::from_ref(&empty), 100, 1000).expect("empty reader");
            assert_eq!(out.fuel, 1);
        }
    }
}

#[test]
fn overflow_suppresses_element_size_and_memory_failures() {
    let too_large = call("length", vec![call("range", vec![number(10_001)])]);
    let memory = call("length", vec![call("range", vec![number(100)])]);
    for (bad, code, limit) in [
        (too_large, Code::SizeLimitExceeded, Limits::SYSTEM),
        (
            memory,
            Code::MemoryLimitExceeded,
            Limits {
                fuel: MAX_FUEL,
                memory: 0,
            },
        ),
    ] {
        for m in [
            group(input(), bad.clone()),
            tomap(input(), bad.clone(), number(1)),
            lit(vec![(bad.clone(), number(1))]),
        ] {
            let p = program(SOURCE);
            let ir = valid_ir(&p, &doc(&m));
            let mut fits = Evaluator::new(limit);
            fits.bind_input("xs", vals(&[1]));
            assert_eq!(fits.eval(ir.body()).expect_err("element").code(), code);
            let mut over = Evaluator::new(limit);
            over.bind_input("xs", vals(&[1]));
            over.push_scratch(SCRATCH_STACK_BYTES).expect("reserve");
            assert_eq!(over.eval(ir.body()).expect_err("push").code(), Code::NestingTooDeep);
        }
    }
}

#[test]
fn number_keys_use_canonical_equality() {
    let first = Value::Number(velme_builtins::Number::parse("2.50").expect("number"));
    let same = Value::Number(velme_builtins::Number::parse("2.5").expect("number"));
    let map = Value::map_of(
        vec![
            (first, Value::Number(1i64.into())),
            (same.clone(), Value::Number(2i64.into())),
        ],
        false,
    )
    .expect("map");
    assert_eq!(entries(map.clone()).len(), 1);
    let Value::Map(map) = map else { panic!("map") };
    assert_eq!(map.get(&same).expect("key"), Some(&Value::Number(2i64.into())));
}

#[test]
fn field_reads_entry_keys_and_values() {
    let map = lit(vec![(number(1), number(7))]);
    let mut source: Json = serde_json::from_str(&doc(&map)).expect("json");
    source["body"]["body"] = call(
        "sum",
        vec![json!({"kind":"map", "list":call("entries",vec![local("m")]),
        "fn":{"param":"e", "body":{"kind":"field", "of":local("e"), "field":"value"}}})],
    );
    let p = program(SOURCE);
    let ir = valid_ir(&p, &source.to_string());
    assert_eq!(
        velme_interp::run(&ir, vec![vals(&[])], vec![], Limits::SYSTEM)
            .expect("runs")
            .value,
        Value::Number(7i64.into())
    );
    source["body"]["body"]["args"][0]["fn"]["body"]["field"] = json!("key");
    let ir = valid_ir(&p, &source.to_string());
    assert_eq!(
        velme_interp::run(&ir, vec![vals(&[])], vec![], Limits::SYSTEM)
            .expect("runs")
            .value,
        Value::Number(1i64.into())
    );
}

#[test]
fn recursive_map_frames_reach_the_scratch_boundary() {
    std::thread::Builder::new().stack_size(64 * 1024 * 1024).spawn(|| {
        const NEST: &str = "language: velme/0.3\n\ngoal Nest(n: Number) -> Boolean:\n    plan: \"Nested map builders.\"\n";
        for (kind, depth) in [("group_by",53i64),("to_map",35i64)] {
            let recur=json!({"kind":"apply", "fn":"f", "args":[op("sub",local("k"),number(1))]});
            let key=json!({"kind":"if", "cond":op("eq",local("k"),number(1)), "then":op("div",number(1),number(0)),
                "else":{"kind":"if", "cond":recur, "then":number(1), "else":number(1)}});
            let list=call("range",vec![number(10_000)]);
            let map=if kind == "group_by" {group(list,key)} else {tomap(list,key,number(1))};
            let body=op("eq",call("length",vec![map]),number(0));
            let root=json!({"kind":"letfn", "fns":[{"name":"f", "params":[["k",{"t":"Number"}]], "output":{"t":"Boolean"}, "body":body}],
                "body":{"kind":"apply", "fn":"f", "args":[{"kind":"input","name":"n"}]}});
            let document=json!({"effects":[],"ir_version":IR_VERSION,"builtins_version":BUILTINS_VERSION,"goal":"Nest","types":{},"domains":{},
                "inputs":[["n",{"t":"Number"}]],"output":{"t":"Boolean"},"body":root}).to_string();
            let p=program(NEST); let ir=valid_ir(&p,&document);
            for (n,code) in [(depth-1,Code::ArithmeticError),(depth,Code::NestingTooDeep)] {
                let err=velme_interp::run(&ir,vec![Value::Number(n.into())],vec![],Limits::SYSTEM).expect_err("failure");
                assert_eq!(err.code(),code,"{kind} depth {n}");
            }
        }
    }).expect("thread").join().expect("stack");
}

#[test]
fn all_builders_follow_budget_order() {
    for (m, xs) in [
        (group(input(), local("x")), vals(&[1])),
        (tomap(input(), local("x"), local("x")), vals(&[1])),
        (lit(vec![(number(1), number(1))]), vals(&[])),
    ] {
        let (_, spent) = evaluate(&m, xs.clone(), Limits::SYSTEM);
        let p = program(SOURCE);
        let ir = valid_ir(&p, &doc(&m));
        let run = |limits| {
            let mut eval = Evaluator::new(limits);
            eval.bind_input("xs", xs.clone());
            eval.eval(ir.body()).expect_err("budget").code()
        };
        assert_eq!(run(Limits { fuel: 1, memory: 0 }), Code::BudgetExceeded);
        assert_eq!(
            run(Limits {
                fuel: MAX_FUEL,
                memory: 0
            }),
            Code::MemoryLimitExceeded
        );
        assert_eq!(
            run(Limits {
                fuel: spent.fuel - 2 + 1,
                memory: spent.memory
            }),
            Code::BudgetExceeded
        );
        assert_eq!(
            run(Limits {
                fuel: spent.fuel - 2 + 1,
                memory: spent.memory - 1
            }),
            Code::MemoryLimitExceeded
        );
    }
}

#[test]
fn ac_run_46_grouping_order_and_empty_input() {
    groups_preserve_order_and_empty();
}
#[test]
fn ac_run_47_order_evaluation_and_duplicate_keys() {
    duplicate_keys_keep_first_position_last_value();
    key_value_and_pair_failure_order();
    number_keys_use_canonical_equality();
    text_key_fuel_and_unicode_equality();
}
#[test]
fn ac_run_48_fuel_for_builders_and_readers() {
    map_builders_charge_examples();
    readers_charge_entry_and_list_sizes();
    text_key_fuel_and_unicode_equality();
    long_keys_and_empty_maps_all_builders_and_readers();
}
#[test]
fn ac_run_49_memory_for_maps_entries_and_readers() {
    map_builders_charge_examples();
    readers_charge_entry_and_list_sizes();
    optional_group_items_are_charged();
    optional_map_values_use_inferred_types();
}
#[test]
fn ac_run_50_builder_and_literal_limits() {
    ten_thousand_and_literal_limit();
}
#[test]
fn ac_run_51_map_builder_scratch_frames() {
    recursive_map_frames_reach_the_scratch_boundary();
    exact_frame_sizes_and_operand_precedence();
    frames_fail_before_elements_and_pop_after_failure();
    overflow_suppresses_element_size_and_memory_failures();
}
#[test]
fn ac_run_52_map_builder_failure_order() {
    all_builders_follow_budget_order();
    size_precedes_memory_and_last_fuel();
    key_value_and_pair_failure_order();
    exact_frame_sizes_and_operand_precedence();
    overflow_suppresses_element_size_and_memory_failures();
}
