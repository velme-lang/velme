//! Map parity and representation checks (AC-SBX-24–29).

use super::*;
use serde_json::{Value as Json, json};
use velme_test_support::differential::{Leaf, Wasm, compare, differential};

fn literal(value: &str) -> Json {
    json!({"kind":"literal","type":{"t":"Number"},"value":serde_json::from_str::<Json>(value).expect("number")})
}
fn text(value: &str) -> Json {
    json!({"kind":"literal","type":{"t":"Text"},"value":value})
}
fn loc(name: &str) -> Json {
    json!({"kind":"local","name":name})
}
fn inp(name: &str) -> Json {
    json!({"kind":"input","name":name})
}
fn call(name: &str, args: Vec<Json>) -> Json {
    json!({"kind":"builtin","name":name,"args":args})
}
fn group(list: Json, key: Json) -> Json {
    json!({"kind":"group_by","list":list,"fn":{"param":"x","body":key}})
}
fn tomap(list: Json, key: Json, value: Json) -> Json {
    json!({"kind":"to_map","list":list,"fn":{"param":"x","key":key,"value":value}})
}
fn lit(key: Json, value: Json, entries: Vec<(Json, Json)>) -> Json {
    json!({"kind":"map_lit","key":key,"value":value,"entries":entries})
}
fn numbers(items: Vec<Json>) -> Json {
    json!({"kind":"list","of":{"t":"Number"},"items":items})
}
fn binding(map: Json, body: Json) -> Json {
    json!({"kind":"let","bind":[["m",map]],"body":body})
}
fn leaf(body: Json, output: &str) -> Leaf {
    let source =
        format!("language: velme/0.3\n\ngoal G(xs: List<Number>, ts: List<Text>) -> {output}:\n    plan: \"Maps.\"\n");
    let p = program(&source);
    let doc = json!({"effects":[],"ir_version":IR_VERSION,"builtins_version":BUILTINS_VERSION,"goal":"G","types":{},"domains":{},
        "inputs":[["xs",{"t":"List","of":{"t":"Number"}}],["ts",{"t":"List","of":{"t":"Text"}}]],
        "output":serde_json::from_str::<Json>(&ty_ir(output)).expect("type"),"body":body});
    let ir = valid_ir(&p, &doc.to_string());
    Leaf {
        name: "maps".into(),
        goal: goal_id(&p, "G"),
        program: p,
        ir,
        cases: vec![],
    }
}
fn inputs(ns: &[i64], texts: &[&str]) -> Vec<Value> {
    vec![
        Value::list(ns.iter().copied().map(num).collect()),
        Value::list(texts.iter().map(|s| Value::Text((*s).into())).collect()),
    ]
}
fn parity(wasm: &Arc<Wasm>, leaf: &Leaf, inputs: &[Value], expected: Value) -> velme_builtins::execution::Spent {
    let (result, spent) = differential(wasm, &leaf.program, leaf.goal, &leaf.ir, inputs).expect("map parity");
    assert_eq!(result.expect("success"), expected);
    spent
}

#[test]
fn ac_sbx_24_every_builder_and_reader_matches_value_diagnostic_fuel_and_memory() {
    let wasm = Arc::new(Wasm::new(None));
    let nt = json!({"t":"Number"});
    let builders = [
        group(inp("xs"), loc("x")),
        tomap(inp("xs"), loc("x"), loc("x")),
        lit(
            nt.clone(),
            nt,
            vec![
                (literal("3"), literal("3")),
                (literal("1"), literal("1")),
                (literal("3"), literal("3")),
                (literal("2"), literal("2")),
            ],
        ),
    ];
    let args = inputs(&[3, 1, 3, 2], &[]);
    for (index, map) in builders.iter().enumerate() {
        let grouped = index == 0;
        let readers = [
            (call("length", vec![loc("m")]), "3"),
            (call("contains", vec![loc("m"), literal("3")]), "true"),
            (call("contains", vec![loc("m"), literal("9")]), "false"),
            (
                call("get", vec![loc("m"), literal("3")]),
                if grouped { "[3,3]" } else { "3" },
            ),
            (call("get", vec![loc("m"), literal("9")]), "null"),
            (
                call(
                    "get",
                    vec![
                        loc("m"),
                        literal("9"),
                        if grouped {
                            numbers(vec![literal("99")])
                        } else {
                            literal("99")
                        },
                    ],
                ),
                if grouped { "[99]" } else { "99" },
            ),
            (call("keys", vec![loc("m")]), "[3,1,2]"),
            (
                call("values", vec![loc("m")]),
                if grouped { "[[3,3],[1],[2]]" } else { "[3,1,2]" },
            ),
            (
                json!({"kind":"map","list":call("entries",vec![loc("m")]),"fn":{"param":"e","body":numbers(vec![json!({"kind":"field","of":loc("e"),"field":"key"}),if grouped { call("length",vec![json!({"kind":"field","of":loc("e"),"field":"value"})]) } else { json!({"kind":"field","of":loc("e"),"field":"value"}) }])}}),
                if grouped {
                    "[[3,2],[1,1],[2,1]]"
                } else {
                    "[[3,3],[1,1],[2,2]]"
                },
            ),
        ];
        for (reader, expected) in readers {
            let case = leaf(binding(map.clone(), call("encode_json", vec![reader])), "Text");
            let spent = parity(&wasm, &case, &args, Value::Text(expected.into()));
            // Every fuel boundary and both sides of the result-memory boundary compare diagnostic and spent.
            for fuel in 0..=spent.fuel {
                let _ = compare(
                    &wasm,
                    &case.program,
                    case.goal,
                    &case.ir,
                    &args,
                    Limits { fuel, ..Limits::SYSTEM },
                )
                .expect("fuel boundary parity");
            }
        }
    }
}

#[test]
fn ac_sbx_25_duplicate_canonical_keys_keep_first_position_and_last_value() {
    let wasm = Arc::new(Wasm::new(None));
    let n = json!({"t":"Number"});
    let map = lit(
        n.clone(),
        n,
        vec![
            (literal("3"), literal("30")),
            (literal("2.5"), literal("1")),
            (literal("1"), literal("10")),
            (literal("2.50"), literal("2")),
        ],
    );
    let order = binding(map.clone(), call("encode_json", vec![call("keys", vec![loc("m")])]));
    parity(
        &wasm,
        &leaf(order, "Text"),
        &inputs(&[], &[]),
        Value::Text("[3,2.5,1]".into()),
    );
    let body = binding(
        map,
        call(
            "encode_json",
            vec![numbers(vec![
                call("length", vec![loc("m")]),
                json!({"kind":"unwrap_or","of":call("get",vec![loc("m"),literal("2.50")]),"default":literal("0")}),
                call("sum", vec![call("values", vec![loc("m")])]),
            ])],
        ),
    );
    parity(
        &wasm,
        &leaf(body, "Text"),
        &inputs(&[], &[]),
        Value::Text("[3,2,42]".into()),
    );
    let map = tomap(inp("ts"), loc("x"), call("length", vec![loc("x")]));
    let body = binding(map, call("encode_json", vec![call("keys", vec![loc("m")])]));
    parity(
        &wasm,
        &leaf(body, "Text"),
        &inputs(&[], &["é", "a", "é", "🦀", ""]),
        Value::Text("[\"é\",\"a\",\"🦀\",\"\"]".into()),
    );
}

#[test]
fn ac_sbx_26_nested_maps_and_empty_builders_match() {
    let wasm = Arc::new(Wasm::new(None));
    for map in [group(inp("xs"), loc("x")), tomap(inp("xs"), loc("x"), loc("x"))] {
        for reader in ["keys", "values"] {
            let body = binding(map.clone(), call("encode_json", vec![call(reader, vec![loc("m")])]));
            parity(&wasm, &leaf(body, "Text"), &inputs(&[], &[]), Value::Text("[]".into()));
        }
        let body = binding(map, call("contains", vec![loc("m"), literal("0")]));
        parity(&wasm, &leaf(body, "Boolean"), &inputs(&[], &[]), Value::Boolean(false));
    }
    let inner = json!({"kind":"group_by","list":inp("ts"),"fn":{"param":"y","body":loc("y")}});
    let nested = tomap(inp("xs"), loc("x"), inner);
    let body = binding(
        nested,
        call(
            "length",
            vec![call("get", vec![loc("m"), literal("2"), group(inp("ts"), loc("x"))])],
        ),
    );
    parity(
        &wasm,
        &leaf(body, "Number"),
        &inputs(&[2, 1, 2], &["z", "a", "z"]),
        num(2),
    );
    let optional = json!({"kind":"literal","type":{"t":"Optional","of":{"t":"Number"}},"value":null});
    let map = tomap(inp("xs"), loc("x"), optional);
    let body = binding(
        map,
        call(
            "encode_json",
            vec![call("get", vec![loc("m"), literal("1"), literal("9")])],
        ),
    );
    parity(
        &wasm,
        &leaf(body, "Text"),
        &inputs(&[1], &[]),
        Value::Text("null".into()),
    );
}

#[test]
fn ac_sbx_27_scratch_overflow_and_competing_failures_match() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(map_scratch_failures)
        .expect("scratch test thread")
        .join()
        .expect("scratch test");
}

fn map_scratch_failures() {
    let wasm = Arc::new(Wasm::new(None));
    for (kind, width, depth) in [("group_by", 32, 53), ("to_map", 48, 35), ("map_lit", 48, 175)] {
        let recur =
            json!({"kind":"apply","fn":"f","args":[{"kind":"binary","op":"sub","left":loc("k"),"right":literal("1")}]});
        let bad = json!({"kind":"binary","op":"div","left":literal("1"),"right":literal("0")});
        let key = json!({"kind":"if","cond":{"kind":"binary","op":"eq","left":loc("k"),"right":literal("1")},"then":bad,
            "else":{"kind":"if","cond":recur,"then":literal("1"),"else":literal("1")}});
        let list = call("range", vec![literal("10000")]);
        let map = match kind {
            "group_by" => group(list, key),
            "to_map" => tomap(list, key, literal("1")),
            _ => {
                // Two legal 1,000-pair frames per call reach scratch before the 256-call recursion bound.
                let mut pairs = vec![(literal("1"), literal("1")); 1000];
                pairs[0].0 = key;
                let inner = lit(json!({"t":"Number"}), json!({"t":"Number"}), pairs.clone());
                pairs[0].0 = call("length", vec![inner]);
                lit(json!({"t":"Number"}), json!({"t":"Number"}), pairs)
            }
        };
        let root = json!({"kind":"letfn","fns":[{"name":"f","params":[["k",{"t":"Number"}]],"output":{"t":"Boolean"},
            "body":{"kind":"binary","op":"eq","left":call("length",vec![map]),"right":literal("0")}}],
            "body":{"kind":"apply","fn":"f","args":[call("length",vec![inp("xs")])]}});
        let case = leaf(root, "Boolean");
        for (n, code) in [(depth - 1, Code::ArithmeticError), (depth, Code::NestingTooDeep)] {
            let args = inputs(&vec![0; n], &[]);
            let (result, _) =
                compare(&wasm, &case.program, case.goal, &case.ir, &args, Limits::SYSTEM).expect("scratch parity");
            assert_eq!(result.expect_err("failure").code, code, "{kind}: 64+{width}n depth {n}");
        }
    }
    for map in [group(inp("xs"), loc("x")), tomap(inp("xs"), loc("x"), loc("x"))] {
        let mut bad_operand = map.clone();
        bad_operand["list"] = call("range", vec![literal("10001")]);
        let oversized = leaf(call("length", vec![bad_operand]), "Number");
        let case = leaf(call("length", vec![map]), "Number");
        let (result, _) = compare(
            &wasm,
            &oversized.program,
            oversized.goal,
            &oversized.ir,
            &inputs(&[], &[]),
            Limits {
                memory: 0,
                ..Limits::SYSTEM
            },
        )
        .unwrap_or_else(|e| panic!("size parity:\n{e}"));
        assert_eq!(result.expect_err("size before memory").code, Code::SizeLimitExceeded);
        for (fuel, code) in [(0, Code::BudgetExceeded), (6, Code::MemoryLimitExceeded)] {
            let (result, _) = compare(
                &wasm,
                &case.program,
                case.goal,
                &case.ir,
                &inputs(&[1], &[]),
                Limits { fuel, memory: 0 },
            )
            .expect("competing parity");
            assert_eq!(result.expect_err("failure").code, code);
        }
    }
}

fn store32(f: &mut Func, at: i32, value: i32) {
    f.ops([I::I32Const(at), I::I32Const(value), I::I32Store(mem(0, 2))]);
}
fn store64(f: &mut Func, at: i32, value: i64) {
    f.ops([I::I32Const(at), I::I64Const(value), I::I64Store(mem(0, 3))]);
}
fn check32(f: &mut Func, ok: u32, at: i32, value: i32) {
    f.ops([
        I::LocalGet(ok),
        I::I32Const(at),
        I::I32Load(mem(0, 2)),
        I::I32Const(value),
        I::I32Eq,
        I::I32And,
        I::LocalSet(ok),
    ]);
}
fn bool_result(f: &mut Func, ok: u32) {
    f.ops([
        I::I32Const(RESULT.cast_signed()),
        I::LocalGet(ok),
        I::I32Store(mem(0, 2)),
        I::I32Const(RESULT.cast_signed()),
    ]);
}

#[test]
fn ac_sbx_28_layouts_fit_charges_and_lookup_uses_the_sorted_index() {
    use crate::ty::{Ty, Types};
    let case = leaf(literal("0"), "Number");
    let types = Types::new(case.ir.goal()).expect("types");
    let keys = [(Ty::Number, 16), (Ty::Text, 16)]; // Empty text is its smallest logical size.
    let values = [
        (Ty::Nothing, 0),
        (Ty::Number, 16),
        (Ty::Boolean, 8),
        (Ty::Text, 16),
        (Ty::List(Box::new(Ty::Number)), 16),
        (Ty::Map(Box::new(Ty::Number), Box::new(Ty::Number)), 16),
        (Ty::Number.optional(), 8),
        (Ty::Text.optional(), 8),
    ];
    for (key, kbytes) in keys {
        for (value, vbytes) in &values {
            let entry = Ty::Entry(Box::new(key.clone()), Box::new(value.clone()));
            let stride = u64::from(types.slot(&key).expect("slot") + types.slot(value).expect("slot"));
            for n in [0_u64, 1, 2, 17, 10000] {
                let actual = (u64::from(abi::MAP_PREFIX) + n * (stride + 4)).next_multiple_of(8);
                assert!(actual <= 16 + n * (8 + kbytes + vbytes), "{key:?}/{value:?}: {actual}");
            }
            assert!(u64::from(types.slot(&entry).expect("entry slot")) <= 16 + kbytes + vbytes);
        }
    }
    let like = goal(
        "x: Number -> Boolean",
        "",
        r#"{"kind":"literal","type":{"t":"Boolean"},"value":true}"#,
    );
    let bytes = hostile(|f| {
        let map = BOTTOM + 128;
        let wanted = map + 160;
        let index = map + 16 + 3 * 32;
        store64(f, map, 136);
        store32(f, map + 8, 3);
        for (i, key) in [3, 1, 2].into_iter().enumerate() {
            store64(f, map + 16 + i as i32 * 32, key);
            store64(f, map + 24 + i as i32 * 32, 0);
        }
        for (i, pos) in [1, 2, 0].into_iter().enumerate() {
            store32(f, index + i as i32 * 4, pos);
        }
        store64(f, wanted, 3);
        store64(f, wanted + 8, 0);
        f.ops([
            I::I32Const(map),
            I::I32Const(wanted),
            I::I32Const(32),
            I::I32Const(0),
            I::Call(Rt::MapFind.index()),
            I::I32Eqz,
        ]);
        let ok = f.local(V::I32);
        f.op(I::LocalSet(ok));
        // With an intentionally unsorted index, binary search misses 3. A linear entry scan would find it.
        for (i, pos) in [0, 1, 2].into_iter().enumerate() {
            store32(f, index + i as i32 * 4, pos);
        }
        f.ops([
            I::LocalGet(ok),
            I::I32Const(map),
            I::I32Const(wanted),
            I::I32Const(32),
            I::I32Const(0),
            I::Call(Rt::MapFind.index()),
            I::I32Const(-1),
            I::I32Eq,
            I::I32And,
            I::LocalSet(ok),
        ]);
        bool_result(f, ok);
    });
    let done = run_hostile(&bytes, &like, &[num(0)], Limits::SYSTEM);
    assert_eq!((done.result, done.backstop), (Ok(Value::Boolean(true)), None));
}

#[test]
fn ac_sbx_29_merge_sort_stays_in_its_frame_and_preserves_insertion_rows() {
    let like = goal(
        "x: Number -> Boolean",
        "",
        r#"{"kind":"literal","type":{"t":"Boolean"},"value":true}"#,
    );
    for row in [abi::GROUP_ROW, abi::MAP_ROW] {
        for n in [0, 1, 7, 8, 17] {
            let keys: Vec<i64> = (0..n).map(|i| i64::from((i * 7 + 3) % 5)).collect();
            let mut sorted: Vec<usize> = (0..keys.len()).collect();
            sorted.sort_by_key(|i| keys[*i]);
            let bytes = hostile(|f| {
                f.ops([
                    I::I32Const(n),
                    I::I32Const(row.cast_signed()),
                    I::Call(Rt::PushMap.index()),
                ]);
                let frame = f.local(V::I32);
                f.op(I::LocalSet(frame));
                let heap = f.local(V::I32);
                f.ops([I::GlobalGet(crate::code::G_HEAP), I::LocalSet(heap)]);
                let area = BOTTOM + abi::FRAME_AREA.cast_signed();
                let end = area + n * (row as i32 + 8);
                store32(f, area - 4, 0x12345678);
                store32(f, end, 0x76543210);
                for (i, key) in keys.iter().enumerate() {
                    let cell = area + i as i32 * row as i32;
                    store64(f, cell, *key);
                    store64(f, cell + 8, 0);
                    for offset in (16..row as i32).step_by(4) {
                        store32(f, cell + offset, 123 + i as i32);
                    }
                }
                f.ops([
                    I::I32Const(area),
                    I::I32Const(n),
                    I::I32Const(row.cast_signed()),
                    I::I32Const(0),
                    I::Call(Rt::MapSort.index()),
                ]);
                let ok = f.local(V::I32);
                f.ops([I::I32Const(1), I::LocalSet(ok)]);
                check32(f, ok, area - 4, 0x12345678);
                check32(f, ok, end, 0x76543210);
                for (i, key) in keys.iter().enumerate() {
                    let cell = area + i as i32 * row as i32;
                    check32(f, ok, cell, *key as i32);
                    check32(f, ok, cell + 8, 0);
                    for offset in (16..row as i32).step_by(4) {
                        check32(f, ok, cell + offset, 123 + i as i32);
                    }
                    check32(f, ok, area + n * row as i32 + i as i32 * 4, sorted[i] as i32);
                }
                f.ops([
                    I::LocalGet(ok),
                    I::LocalGet(heap),
                    I::GlobalGet(crate::code::G_HEAP),
                    I::I32Eq,
                    I::I32And,
                    I::LocalSet(ok),
                ]);
                check32(f, ok, abi::BASE_OPEN.cast_signed(), 64 + n * (row as i32 + 8));
                f.ops([I::LocalGet(frame), I::Call(Rt::Pop.index())]);
                check32(f, ok, abi::BASE_OPEN.cast_signed(), 0);
                check32(f, ok, abi::BASE_TOP.cast_signed(), 0);
                bool_result(f, ok);
            });
            let done = run_hostile(&bytes, &like, &[num(0)], Limits::SYSTEM);
            assert_eq!(
                (done.result, done.backstop),
                (Ok(Value::Boolean(true)), None),
                "row {row}, n {n}"
            );
        }
    }
}

#[test]
fn nothing_values_and_optional_entries_remain_usable_in_bodies() {
    let wasm = Arc::new(Wasm::new(None));
    let nothing = json!({"kind":"literal","type":{"t":"Nothing"},"value":null});
    let map = tomap(inp("xs"), loc("x"), nothing.clone());
    for reader in [
        call("values", vec![loc("m")]),
        call("get", vec![loc("m"), literal("2")]),
        call("get", vec![loc("m"), literal("9")]),
        call("get", vec![loc("m"), literal("2"), nothing]),
    ] {
        let expected = if reader["name"] == "values" {
            "[null,null]"
        } else {
            "null"
        };
        parity(
            &wasm,
            &leaf(binding(map.clone(), call("encode_json", vec![reader])), "Text"),
            &inputs(&[2, 1, 2], &[]),
            Value::Text(expected.into()),
        );
    }
    let map = tomap(inp("xs"), loc("x"), loc("x"));
    let entries = call("entries", vec![loc("m")]);
    let equal = json!({"kind":"map","list":entries.clone(),"fn":{"param":"e","body":{"kind":"binary","op":"eq","left":loc("e"),"right":loc("e")}}});
    parity(
        &wasm,
        &leaf(binding(map.clone(), call("encode_json", vec![equal])), "Text"),
        &inputs(&[2, 1], &[]),
        Value::Text("[true,true]".into()),
    );
    let find = |value| json!({"kind":"find","list":entries.clone(),"fn":{"param":"e","body":{"kind":"literal","type":{"t":"Boolean"},"value":value}}});
    let unequal = json!({"kind":"binary","op":"eq","left":find(true),"right":find(false)});
    parity(
        &wasm,
        &leaf(binding(map, unequal), "Boolean"),
        &inputs(&[2, 1], &[]),
        Value::Boolean(false),
    );
}

#[test]
fn map_get_evaluates_its_default_even_when_the_key_is_present() {
    let wasm = Arc::new(Wasm::new(None));
    let bad = json!({"kind":"binary","op":"div","left":literal("1"),"right":literal("0")});
    let case = leaf(
        binding(
            tomap(inp("xs"), loc("x"), loc("x")),
            call("get", vec![loc("m"), literal("1"), bad]),
        ),
        "Number",
    );
    let (result, _) =
        differential(&wasm, &case.program, case.goal, &case.ir, &inputs(&[1], &[])).expect("eager default parity");
    assert_eq!(result.expect_err("default fails").code, Code::ArithmeticError);
}

#[test]
fn long_text_keys_reach_memory_failure_before_the_instruction_backstop() {
    let wasm = Arc::new(Wasm::new(None));
    let case = leaf(call("length", vec![tomap(inp("ts"), loc("x"), loc("x"))]), "Number");
    let prefix = "a".repeat(65536);
    let texts: Vec<String> = (0..64).rev().map(|i| format!("{prefix}{i:03}")).collect();
    let args = vec![
        Value::list(vec![]),
        Value::list(texts.iter().map(|s| Value::Text(s.as_str().into())).collect()),
    ];
    let (result, _) = compare(
        &wasm,
        &case.program,
        case.goal,
        &case.ir,
        &args,
        Limits { fuel: 195, memory: 0 },
    )
    .unwrap_or_else(|e| panic!("long-key parity:\n{e}"));
    assert_eq!(result.expect_err("memory").code, Code::MemoryLimitExceeded);
}

#[test]
fn shared_long_literal_keys_keep_memory_failure_ahead_of_the_backstop() {
    let wasm = Arc::new(Wasm::new(None));
    let prefix = "a".repeat(65535);
    let key = json!({"kind":"if","cond":{"kind":"binary","op":"lt","left":loc("x"),"right":literal("128")},
        "then":text(&format!("{prefix}z")),"else":text(&format!("{prefix}a"))});
    let case = leaf(call("length", vec![group(inp("xs"), key)]), "Number");
    let args = inputs(&(0..256).collect::<Vec<_>>(), &[]);
    let (result, _) = compare(
        &wasm,
        &case.program,
        case.goal,
        &case.ir,
        &args,
        Limits { fuel: 10000, memory: 0 },
    )
    .unwrap_or_else(|e| panic!("shared-key parity:\n{e}"));
    assert_eq!(result.expect_err("memory").code, Code::MemoryLimitExceeded);
}

fn checked_map_run(case: &Leaf, args: &[Value], limits: Limits) -> Run {
    let wasm = Arc::new(Wasm::new(None));
    let (_, spent) = compare(&wasm, &case.program, case.goal, &case.ir, args, limits).expect("full map parity");
    let module = crate::emit(&case.ir).expect("emits");
    let image = crate::codec::Image::new(&module.signature, args).expect("input image");
    let base = backstop_fuel(
        limits.fuel,
        memory_limit(limits.memory, image.len(), module.data_bytes()),
    );
    let run = sandbox().load(&module).expect("loads").run(args, limits, &unwatched());
    assert_eq!(run.spent, spent);
    assert_eq!(run.backstop, None);
    assert!(run.wasmtime_fuel.within_a_quarter(), "{:?}", run.wasmtime_fuel);
    assert_eq!(run.wasmtime_fuel.given, base + run.wasmtime_fuel.map_allowance);
    run
}

#[test]
fn backstop_disabled_by_memory_factor_120_and_224_byte_counterexample() {
    // Identical scalar metadata needs different diagnostics: comparison must precede memory and final fuel.
    for (distinct, code, memory, fuel) in [
        (false, Code::BudgetExceeded, 120, 10),
        (true, Code::MemoryLimitExceeded, 128, 6),
    ] {
        let first = "a".repeat(64);
        let second = if distinct {
            format!("{}b", "a".repeat(63))
        } else {
            first.clone()
        };
        let map = lit(
            json!({"t":"Text"}),
            json!({"t":"Number"}),
            vec![(text(&first), literal("1")), (text(&second), literal("2"))],
        );
        let case = leaf(call("length", vec![map]), "Number");
        let run = checked_map_run(&case, &inputs(&[], &[]), Limits { fuel: 10, memory: 128 });
        assert_eq!(run.result.expect_err("terminal").code(), code);
        assert_eq!((run.spent.fuel, run.spent.memory), (fuel, memory));
        assert_eq!(run.wasmtime_fuel.map_allowance, FUEL_FACTOR * (12 - 4));
        assert_eq!(run.imports[Import::MapWork.index() as usize], 1);
    }
}

#[test]
fn backstop_disabled_by_memory_factor_alternating_shared_keys_get_one_exact_terminal_grant() {
    let prefix = "a".repeat(65535);
    let key = json!({"kind":"if","cond":{"kind":"binary","op":"eq","left":loc("x"),"right":literal("0")},
        "then":text(&format!("{prefix}z")),"else":text(&format!("{prefix}a"))});
    let args = inputs(&(0..256).map(|i| i % 2).collect::<Vec<_>>(), &[]);
    let builders = [
        group(inp("xs"), key.clone()),
        tomap(inp("xs"), key, loc("x")),
        json!({"kind":"let","bind":[["ka",text(&format!("{prefix}z"))],["kb",text(&format!("{prefix}a"))]],
            "body":lit(json!({"t":"Text"}), json!({"t":"Number"}),
                (0..256).map(|i| (loc(if i % 2 == 0 { "ka" } else { "kb" }), literal("1"))).collect())}),
    ];
    let cost = 10 * 256 * 1025;
    for map in builders {
        let case = leaf(call("length", vec![map]), "Number");
        let full = checked_map_run(&case, &args, Limits::SYSTEM);
        assert_eq!(full.wasmtime_fuel.map_allowance, 0);
        assert_eq!(full.result, Ok(num(2)));
        // Only `length`'s entry precedes the builder; the shared comparison charge is its final fuel charge.
        let evaluated = full.spent.fuel - cost;
        let fuel = evaluated + 4;
        for (memory, code) in [
            (0, Code::MemoryLimitExceeded),
            (Limits::SYSTEM.memory, Code::BudgetExceeded),
        ] {
            let run = checked_map_run(&case, &args, Limits { fuel, memory });
            assert_eq!(run.result.expect_err("terminal").code(), code);
            assert_eq!(run.wasmtime_fuel.map_allowance, FUEL_FACTOR * (cost - 4));
            assert_eq!(run.imports[Import::MapWork.index() as usize], 1);
            assert_eq!(run.spent.fuel, if memory == 0 { evaluated } else { fuel });
            assert_eq!(run.spent.memory, if memory == 0 { 0 } else { full.spent.memory });
        }
    }
}

#[test]
fn backstop_disabled_by_memory_factor_payable_and_nested_builders_do_not_accumulate_grants() {
    let inner = lit(
        json!({"t":"Number"}),
        json!({"t":"Number"}),
        vec![(literal("1"), literal("1")), (literal("2"), literal("2"))],
    );
    let case = leaf(call("length", vec![tomap(inp("xs"), loc("x"), inner)]), "Number");
    let args = inputs(&[1, 2], &[]);
    let full = checked_map_run(&case, &args, Limits::SYSTEM);
    assert_eq!(full.result, Ok(num(2)));
    assert_eq!(full.wasmtime_fuel.map_allowance, 0);
    assert_eq!(full.imports[Import::MapWork.index() as usize], 3);
    let tight = checked_map_run(
        &case,
        &args,
        Limits {
            fuel: full.spent.fuel - 1,
            ..Limits::SYSTEM
        },
    );
    assert_eq!(tight.result.expect_err("fuel").code(), Code::BudgetExceeded);
    assert_eq!(tight.wasmtime_fuel.map_allowance, FUEL_FACTOR);
    assert_eq!(tight.imports[Import::MapWork.index() as usize], 3);
    // The same compiled program starts with a fresh protocol state on every invocation.
    let module = crate::emit(&case.ir).expect("emits");
    let loaded = sandbox().load(&module).expect("loads");
    for fuel in [full.spent.fuel - 1, Limits::SYSTEM.fuel, full.spent.fuel - 1] {
        let run = loaded.run(&args, Limits { fuel, ..Limits::SYSTEM }, &unwatched());
        if fuel == Limits::SYSTEM.fuel {
            assert_eq!(run.result, Ok(num(2)));
            assert_eq!(run.wasmtime_fuel.map_allowance, 0);
        } else {
            assert_eq!(run.result.expect_err("fuel").code(), Code::BudgetExceeded);
            assert_eq!(run.wasmtime_fuel.map_allowance, FUEL_FACTOR);
        }
    }
}

#[test]
fn backstop_disabled_by_memory_factor_rejects_repeated_requests_malformed_metadata_and_normal_return() {
    let like = goal("x: Number -> Number", "", &input("x"));
    let request = |f: &mut Func, n, weights| {
        f.ops([I::I32Const(n), I::I64Const(weights), I::Call(Import::MapWork.index())]);
    };
    let returned = |f: &mut Func| {
        f.ops([
            I::I32Const(abi::RESULT as i32),
            I::LocalGet(0),
            I::I32Const(16),
            runtime::COPY,
            I::I32Const(abi::RESULT as i32),
        ]);
    };
    let limits = Limits {
        fuel: 0,
        ..Limits::SYSTEM
    };
    for (n, weights) in [
        (-1, 0),
        (10_001, 10_001),
        (0, 1),
        (1, 0),
        (2, 1),
        (2, -1),
        (2, i64::MAX),
    ] {
        let bytes = hostile(|f| {
            request(f, n, weights);
            returned(f);
        });
        let run = run_hostile(&bytes, &like, &[num(1)], limits);
        assert_eq!(run.result, internal(), "n={n}, W={weights}");
        assert_eq!(run.wasmtime_fuel.map_allowance, 0);
        assert_eq!(run.backstop, None);
    }
    let control = hostile(|f| {
        request(f, 0, 0);
        returned(f);
    });
    let control = run_hostile(&control, &like, &[num(1)], limits);
    assert_eq!(control.result, Ok(num(1)));
    for second in [None, Some((2, 2)), Some((0, 0))] {
        let bytes = hostile(|f| {
            request(f, 2, 2);
            if let Some((n, weights)) = second {
                request(f, n, weights);
            }
            returned(f);
        });
        let run = run_hostile(&bytes, &like, &[num(1)], limits);
        assert_eq!(run.result, internal());
        assert_eq!(run.wasmtime_fuel.map_allowance, 6 * FUEL_FACTOR);
        assert_eq!(run.backstop, None);
        assert!(run.wasmtime_fuel.used > 0);
        if second.is_none() {
            // Identical emitted instructions and setup: a grant must not erase any pre-call engine work.
            assert_eq!(run.wasmtime_fuel.used, control.wasmtime_fuel.used);
        }
        assert!(run.wasmtime_fuel.within_a_quarter());
        // Adding to the current balance preserves instructions spent before the grant.
        assert_eq!(
            run.wasmtime_fuel.given,
            backstop_fuel(0, memory_limit(limits.memory, 16, 0)) + 6 * FUEL_FACTOR
        );
    }
    // The maximum legitimate scalar weight must not be clipped; one unit above it must be refused.
    for extra in [0, 1] {
        let bytes = hostile(|f| {
            f.ops([
                I::I32Const(10_000),
                I::MemorySize(0),
                I::I64ExtendI32U,
                I::I64Const(1024),
                I::I64Mul,
                I::I64Const(1),
                I::I64Add,
                I::I64Const(10_000),
                I::I64Mul,
                I::I64Const(extra),
                I::I64Add,
                I::Call(Import::MapWork.index()),
                I::I64Const(1),
                I::Call(Rt::ChargeFuel.index()),
            ]);
            returned(f);
        });
        let run = run_hostile(&bytes, &like, &[num(1)], limits);
        if extra == 0 {
            assert_eq!(run.result, Err(Error::OutOfFuel { max_fuel: 0 }.into()));
            // This hostile module initially has just its scratch region, rounded to pages.
            let h = u64::from(abi::SCRATCH_BYTES).next_multiple_of(65_536);
            assert_eq!(
                run.wasmtime_fuel.map_allowance,
                FUEL_FACTOR * 15 * 10_000 * (1 + h.div_ceil(64))
            );
        } else {
            assert_eq!(run.result, internal());
            assert_eq!(run.wasmtime_fuel.map_allowance, 0);
        }
        assert_eq!(run.backstop, None);
    }
    for (n, weights) in [(0, 0), (1, 1)] {
        let bytes = hostile(|f| {
            request(f, n, weights);
            returned(f);
        });
        let run = run_hostile(&bytes, &like, &[num(1)], limits);
        assert_eq!(run.result, Ok(num(1)));
        assert_eq!(run.wasmtime_fuel.map_allowance, 0);
    }
}

#[test]
fn map_vs_literal_nothing_uses_presence_after_evaluating_both_operands() {
    let wasm = Arc::new(Wasm::new(None));
    let nothing = json!({"kind":"literal","type":{"t":"Nothing"},"value":null});
    let map = lit(
        json!({"t":"Number"}),
        json!({"t":"Number"}),
        vec![(literal("1"), literal("2"))],
    );
    let nested = tomap(inp("xs"), loc("x"), map.clone());
    let optional_map = call("get", vec![nested, literal("1")]);
    let optional_value = json!({"kind":"if","cond":{"kind":"binary","op":"eq","left":loc("x"),"right":literal("0")},
        "then":nothing,"else":map});
    let nested_optional = tomap(inp("xs"), loc("x"), optional_value);
    for (value, args, absent) in [
        (map, inputs(&[], &[]), false),
        (optional_map.clone(), inputs(&[1], &[]), false),
        (optional_map, inputs(&[], &[]), true),
        (
            call("get", vec![nested_optional.clone(), literal("1")]),
            inputs(&[1], &[]),
            false,
        ),
        (
            call("get", vec![nested_optional, literal("0")]),
            inputs(&[0], &[]),
            true,
        ),
    ] {
        for op in ["eq", "ne"] {
            for (left, right) in [(value.clone(), nothing.clone()), (nothing.clone(), value.clone())] {
                let case = leaf(json!({"kind":"binary","op":op,"left":left,"right":right}), "Boolean");
                let spent = parity(&wasm, &case, &args, Value::Boolean(absent == (op == "eq")));
                // Both orders still evaluate the map and each literal. Every interruption matches in full.
                for fuel in 0..=spent.fuel {
                    let _ = compare(
                        &wasm,
                        &case.program,
                        case.goal,
                        &case.ir,
                        &args,
                        Limits { fuel, ..Limits::SYSTEM },
                    )
                    .expect("presence fuel parity");
                }
                let _ = compare(
                    &wasm,
                    &case.program,
                    case.goal,
                    &case.ir,
                    &args,
                    Limits {
                        memory: 0,
                        ..Limits::SYSTEM
                    },
                )
                .expect("presence memory parity");
            }
        }
    }
}

// Gate arch P1: inferred map values, including wider annotations, must agree in both backends.
#[test]
fn gate_arch_p1_map_lit_value_shapes_match_value_diagnostic_fuel_and_memory() {
    let wasm = Arc::new(Wasm::new(None));
    let number = json!({"t":"Number"});
    let optional = json!({"t":"Optional","of":number});
    let nothing = json!({"kind":"literal","type":{"t":"Nothing"},"value":null});
    let typed_absent = json!({"kind":"literal","type":optional,"value":null});
    for (annotation, values, expected_values, expected_get) in [
        (optional.clone(), vec![literal("7")], "[7]", "7"),
        (optional.clone(), vec![nothing.clone()], "[null]", "null"),
        (optional.clone(), vec![literal("7"), nothing.clone()], "[7,null]", "7"),
        (
            optional.clone(),
            vec![json!({"kind":"literal","type":optional,"value":7})],
            "[7]",
            "7",
        ),
        (optional.clone(), vec![typed_absent], "[null]", "null"),
        (number.clone(), vec![literal("7")], "[7]", "7"),
    ] {
        let count = values.len();
        let map = lit(
            number.clone(),
            annotation,
            values
                .into_iter()
                .enumerate()
                .map(|(i, value)| (literal(&(i + 1).to_string()), value))
                .collect(),
        );
        for (reader, output, expected) in [
            (call("length", vec![loc("m")]), "Number", num(count as i64)),
            (
                call("encode_json", vec![call("values", vec![loc("m")])]),
                "Text",
                Value::Text(expected_values.into()),
            ),
            (
                call("encode_json", vec![call("get", vec![loc("m"), literal("1")])]),
                "Text",
                Value::Text(expected_get.into()),
            ),
        ] {
            parity(
                &wasm,
                &leaf(binding(map.clone(), reader), output),
                &inputs(&[], &[]),
                expected,
            );
        }
    }
    let absent = lit(number.clone(), optional.clone(), vec![(literal("1"), nothing.clone())]);
    for key in ["1", "9"] {
        let body = binding(
            absent.clone(),
            call(
                "encode_json",
                vec![call("get", vec![loc("m"), literal(key), nothing.clone()])],
            ),
        );
        parity(
            &wasm,
            &leaf(body, "Text"),
            &inputs(&[], &[]),
            Value::Text("null".into()),
        );
    }
    // ToMap already derives its value type from the lambda rather than an annotation.
    for (value, expected) in [(literal("7"), "[7]"), (nothing, "[null]")] {
        let body = binding(
            tomap(inp("xs"), loc("x"), value),
            call("encode_json", vec![call("values", vec![loc("m")])]),
        );
        parity(
            &wasm,
            &leaf(body, "Text"),
            &inputs(&[1], &[]),
            Value::Text(expected.into()),
        );
    }
}

// Gate arch P1: nested map literals retain the actual value types of their children.
#[test]
fn gate_arch_p1_nested_map_lit_matches_value_diagnostic_fuel_and_memory() {
    let wasm = Arc::new(Wasm::new(None));
    let number = json!({"t":"Number"});
    let inner = lit(
        number.clone(),
        json!({"t":"Optional","of":number}),
        vec![(literal("1"), literal("7"))],
    );
    let nested = lit(
        number.clone(),
        json!({"t":"Map","key":number,"value":number}),
        vec![(literal("1"), inner.clone())],
    );
    let body = binding(
        nested,
        call(
            "encode_json",
            vec![call("values", vec![call("get", vec![loc("m"), literal("1"), inner])])],
        ),
    );
    parity(&wasm, &leaf(body, "Text"), &inputs(&[], &[]), Value::Text("[7]".into()));
}

// Gate arch P1: joins that the validator accepts propagate the actual inner value type.
#[test]
fn gate_arch_p1_present_maps_in_consumers_match_value_diagnostic_fuel_and_memory() {
    let wasm = Arc::new(Wasm::new(None));
    let number = json!({"t":"Number"});
    let map = |value| {
        lit(
            number.clone(),
            json!({"t":"Optional","of":number}),
            vec![(literal("1"), literal(value))],
        )
    };
    for selected in [true, false] {
        let joined = json!({"kind":"if","cond":{"kind":"literal","type":{"t":"Boolean"},"value":selected},"then":map("7"),"else":map("8")});
        let body = binding(joined, call("encode_json", vec![call("values", vec![loc("m")])]));
        parity(
            &wasm,
            &leaf(body, "Text"),
            &inputs(&[], &[]),
            Value::Text(if selected { "[7]" } else { "[8]" }.into()),
        );
    }
    let maps = json!({"kind":"list","of":{"t":"Map","key":number,"value":number},"items":[map("7"),map("8")]});
    let body = json!({"kind":"map","list":maps,"fn":{"param":"m","body":call("encode_json",vec![call("values",vec![loc("m")])])}});
    parity(
        &wasm,
        &leaf(body, "List<Text>"),
        &inputs(&[], &[]),
        Value::list(vec![Value::Text("[7]".into()), Value::Text("[8]".into())]),
    );
}
