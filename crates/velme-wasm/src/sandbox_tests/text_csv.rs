//! Complete Text/CSV backend comparisons, including limits at every charging boundary.

use super::*;
use velme_builtins::memory::charged_bytes;

fn text(s: &str) -> String {
    serde_json::json!({"kind":"literal","type":{"t":"Text"},"value":s}).to_string()
}
fn decimal(s: &str) -> Value {
    Value::Number(Number::parse(s).expect("number"))
}

fn parity(signature: &str, body: &str, inputs: &[Value], sweep: bool) -> Run {
    let ir = goal_ir(signature, body);
    let loaded = sandbox().load(&emit(&ir).expect("emits")).expect("loads");
    let check = |limits| {
        let actual = loaded.run(inputs, limits, &unwatched());
        let expected = interpret(&ir, inputs.to_vec(), limits);
        assert_eq!(actual.backstop, None, "{body}: {actual:?}");
        assert!(actual.wasmtime_fuel.within_a_quarter(), "{body}: {actual:?}");
        if actual.result.is_ok() || actual.imports[Import::ScanWork.index() as usize] == 0 {
            assert_eq!(actual.wasmtime_fuel.terminal_scan_work, 0);
        }
        let spent = backstop_fuel(actual.spent.fuel, actual.spent.memory)
            .saturating_add(actual.wasmtime_fuel.map_allowance)
            .saturating_add(actual.wasmtime_fuel.terminal_scan_work);
        assert!(
            actual.wasmtime_fuel.used <= spent / 4,
            "{:?} over a quarter of {spent}, the backstop of {:?}",
            actual.wasmtime_fuel,
            actual.spent
        );
        match expected {
            Ok((value, spent)) => assert_eq!(
                (actual.result.clone(), actual.spent),
                (Ok(value), spent),
                "{signature}: {body}, {inputs:?}, {limits:?}"
            ),
            Err(expected) => {
                let failure = actual.result.as_ref().expect_err("interpreter failed");
                assert_eq!(failure, &expected, "{body}: {inputs:?}, {limits:?}");
                assert_eq!(
                    failure.diagnostic("G", Span::new(0, 1)),
                    expected.diagnostic("G", Span::new(0, 1))
                );
            }
        }
        actual
    };
    let full = check(Limits::SYSTEM);
    if sweep {
        let upper = full.spent.fuel + 1;
        for fuel in 0..=upper {
            check(Limits { fuel, ..Limits::SYSTEM });
        }
        let input: u64 = inputs.iter().map(charged_bytes).sum();
        let memory_limits = if full.spent.memory <= 1024 {
            (0..=full.spent.memory + 1).collect()
        } else {
            vec![
                0,
                input.saturating_sub(1),
                input,
                input + 1,
                full.spent.memory.saturating_sub(1),
                full.spent.memory,
                full.spent.memory + 1,
            ]
        };
        for memory in memory_limits {
            check(Limits {
                memory,
                ..Limits::SYSTEM
            });
        }
        // Fuel exhaustion must precede memory even when both limits are insufficient.
        check(Limits {
            fuel: upper.saturating_sub(2),
            memory: input,
        });
        check(Limits {
            fuel: full.spent.fuel,
            memory: 0,
        });
    }
    full
}

#[test]
fn slice_output_fuel_failure_skips_the_size_walk() {
    let xs = Value::list(vec![Value::text("text"); 10_000]);
    let limits = Limits {
        fuel: 20,
        ..Limits::SYSTEM
    };
    for end in [None, Some(number("10000"))] {
        let mut args = vec![input("xs"), input("start")];
        args.extend(end);
        let ir = goal_ir(
            "xs: List<Text>, start: Number -> List<Text>",
            &builtin("slice", &args.iter().map(String::as_str).collect::<Vec<_>>()),
        );
        let loaded = sandbox().load(&emit(&ir).expect("emits")).expect("loads");
        let run = |start| {
            let inputs = [xs.clone(), decimal(start)];
            let actual = loaded.run(&inputs, limits, &unwatched());
            let expected = interpret(&ir, inputs.to_vec(), limits).expect_err("interpreter failed");
            assert_eq!(actual.result, Err(expected));
            assert_eq!(actual.backstop, None);
            actual
        };
        let bad_bound = run("0.5");
        let underfunded = run("0");
        assert_eq!(
            bad_bound.result.expect_err("invalid bound").code(),
            velme_diagnostics::Code::ArithmeticError
        );
        assert_eq!(
            underfunded.result.expect_err("fuel exhausted").code(),
            velme_diagnostics::Code::BudgetExceeded
        );
        assert!(
            underfunded.wasmtime_fuel.used <= bad_bound.wasmtime_fuel.used + 1_000,
            "underfunded: {:?}, bad bound: {:?}",
            underfunded.wasmtime_fuel,
            bad_bound.wasmtime_fuel,
        );
    }
}

#[test]
fn nested_slices_do_not_rewalk_typed_arguments() {
    let mut body = input("xs");
    for _ in 0..32 {
        body = builtin("slice", &[&body, &number("0")]);
    }
    parity(
        "xs: List<Number> -> Number",
        &builtin("at", &[&body, &number("0")]),
        &[Value::list(vec![num(1), num(2)])],
        false,
    );
}

#[test]
fn ac_sbx_31_every_text_csv_overload_and_charge_point_matches() {
    for name in ["trim", "lower", "upper", "to_text"] {
        for s in ["", " \t\u{85}\u{2003}AéB\u{3000}\r\n", " A  b "] {
            parity(
                "s: Text -> Text",
                &builtin(name, &[&input("s")]),
                &[Value::text(s)],
                true,
            );
        }
    }
    for name in ["starts_with", "ends_with", "contains"] {
        for needle in ["", "A", "B", "é", "xyz", "AéB!"] {
            parity(
                "s: Text, p: Text -> Boolean",
                &builtin(name, &[&input("s"), &input("p")]),
                &[Value::text("AéB"), Value::text(needle)],
                true,
            );
        }
    }
    for (old, new) in [("aa", "é!"), ("x", ""), ("", "x"), ("z", "x")] {
        parity(
            "s: Text, p: Text, r: Text -> Text",
            &builtin("replace", &[&input("s"), &input("p"), &input("r")]),
            &[Value::text("aaaaa"), Value::text(old), Value::text(new)],
            true,
        );
    }
    for xs in [
        vec![],
        vec![Value::text("")],
        vec![Value::text("a"), Value::text("é"), Value::text("")],
    ] {
        parity(
            "xs: List<Text>, s: Text -> Text",
            &builtin("join", &[&input("xs"), &input("s")]),
            &[Value::list(xs), Value::text("--")],
            true,
        );
    }
    for s in ["", "a,\"b,c\",d\r\n", "\"a\"\"b\",,c"] {
        parity(
            "s: Text -> List<Text>",
            &builtin("split_csv", &[&input("s")]),
            &[Value::text(s)],
            true,
        );
    }
    for s in ["  +01.2500e+1 ", "invalid", "1e-29"] {
        parity(
            "s: Text -> Number?",
            &builtin("parse_number", &[&input("s")]),
            &[Value::text(s)],
            true,
        );
    }
    for i in ["-4", "-3", "-1", "0", "2", "3", "0.5", "79228162514264337593543950335"] {
        parity(
            "xs: List<Text>, i: Number -> Text",
            &builtin("at", &[&input("xs"), &input("i")]),
            &[
                Value::list(vec![Value::text("a"), Value::text("b"), Value::text("c")]),
                decimal(i),
            ],
            true,
        );
    }
    for end in [None, Some("1"), Some("-1"), Some("0.5")] {
        let mut args = vec![input("xs"), input("i")];
        if let Some(end) = end {
            args.push(number(end));
        }
        parity(
            "xs: List<Text>, i: Number -> List<Text>",
            &builtin("slice", &args.iter().map(String::as_str).collect::<Vec<_>>()),
            &[Value::list(vec![Value::text("a"), Value::text("é")]), decimal("-1")],
            true,
        );
    }
    parity(
        "xs: List<Number>, i: Number -> List<Number>",
        &builtin("slice", &[&input("xs"), &input("i")]),
        &[Value::list(vec![num(1)]), decimal("0.5")],
        true,
    );
    for (ty, values) in [
        ("Number?", vec![Value::Nothing, num(1)]),
        ("Boolean", vec![Value::Boolean(true)]),
        ("List<Text>", vec![Value::list(vec![Value::text("nested")])]),
    ] {
        for name in ["at", "slice"] {
            let output = if name == "at" {
                ty.to_owned()
            } else {
                format!("List<{ty}>")
            };
            parity(
                &format!("xs: List<{ty}>, i: Number -> {output}"),
                &builtin(name, &[&input("xs"), &input("i")]),
                &[Value::list_of(values.clone(), ty.ends_with('?')), num(0)],
                true,
            );
        }
    }
    parity(
        "s: Text -> Text",
        &builtin("join", &[&builtin("split_csv", &[&input("s")]), &text("")]),
        &[Value::text("a,b,c")],
        true,
    );
    for places in ["0", "2", "28", "29", "-1", "0.5"] {
        for name in ["round", "to_fixed"] {
            let output = if name == "round" { "Number" } else { "Text" };
            parity(
                &format!("x: Number, p: Number -> {output}"),
                &builtin(name, &[&input("x"), &input("p")]),
                &[decimal("-12.345"), decimal(places)],
                true,
            );
        }
    }
    for mode in ["half_up", "half_even", "half_down", "up", "down", "ceiling", "floor"] {
        parity(
            "x: Number, p: Number -> Number",
            &builtin("round", &[&input("x"), &input("p"), &text(mode)]),
            &[decimal("-1.25"), num(1)],
            true,
        );
    }
    parity(
        "a: Text, b: Text -> Text",
        &binary("add", &input("a"), &input("b")),
        &[Value::text("hello"), Value::text("é")],
        true,
    );
    // Errors inside collection frames must marshal operands in that frame and retain the visited item notes.
    for indices in [vec![num(0), num(2)], vec![num(0), decimal("0.5")]] {
        let body = collection("map", &input("xs"), "i", &builtin("at", &[&input("xs"), &local("i")]));
        parity("xs: List<Number> -> List<Number>", &body, &[Value::list(indices)], true);
    }
    for name in ["round", "to_fixed"] {
        let output = if name == "round" { "Number" } else { "Text" };
        let body = collection(
            "map",
            &input("xs"),
            "p",
            &builtin(name, &[&number("1.25"), &local("p")]),
        );
        parity(
            &format!("xs: List<Number> -> List<{output}>"),
            &body,
            &[Value::list(vec![num(1), num(29)])],
            true,
        );
    }
    // Text has no max_list_size check. CSV counts fields before output fuel or memory.
    let oversized = "x".repeat(MAX_LIST_SIZE as usize + 1);
    parity(
        "s: Text -> Text",
        &builtin("upper", &[&input("s")]),
        &[Value::text(&oversized)],
        false,
    );
    let csv = ",".repeat(MAX_LIST_SIZE as usize);
    let result = parity(
        "s: Text -> List<Text>",
        &builtin("split_csv", &[&input("s")]),
        &[Value::text(&csv)],
        true,
    );
    assert_eq!(result.result.expect_err("too long").code(), Code::SizeLimitExceeded);
}

#[test]
fn ac_sbx_32_csv_states_rounding_parsing_and_list_bounds_match() {
    // All four states followed by comma, quote, other and end, plus every terminal newline form.
    for prefix in ["", "a", "\"a", "\"a\""] {
        for suffix in ["", ",", "\"", "z", "\r\n", "\n", "\r"] {
            parity(
                "s: Text -> List<Text>",
                &builtin("split_csv", &[&input("s")]),
                &[Value::text(&format!("{prefix}{suffix}"))],
                false,
            );
        }
    }
    for mode in ["half_up", "half_even", "half_down", "up", "down", "ceiling", "floor"] {
        for x in [
            "1.25",
            "-1.25",
            "1.35",
            "-1.35",
            "0.005",
            "-0.005",
            "1.2501",
            "-1.2501",
            "1.2499",
            "-1.2499",
            "7922816251426433759354395033.5",
            "-7922816251426433759354395033.5",
            "1844674407370955161.55",
            "-0.0000000000000000000000000001",
        ] {
            parity(
                "x: Number -> Number",
                &builtin("round", &[&input("x"), &number("1"), &text(mode)]),
                &[decimal(x)],
                false,
            );
        }
    }
    for s in [
        ".5",
        "1.",
        "+000.50",
        "-0",
        "1e28",
        "1e29",
        "1e-28",
        "1e-29",
        "10e-29",
        "79228162514264337593543950335",
        "79228162514264337593543950336",
        "7.9228162514264337593543950335e28",
        "0e9999",
        "0e10000",
        "1e00001",
        "1e0001",
        ".",
        "+.",
        "1e",
        "1_0",
        "NaN",
        "\u{200b}1",
        " \u{85}1\u{3000}",
        "0000000000000000000000000000000001",
    ] {
        parity(
            "s: Text -> Number?",
            &builtin("parse_number", &[&input("s")]),
            &[Value::text(s)],
            false,
        );
    }
    for n in [0, 1, 3] {
        let xs = Value::list((0..n).map(num).collect());
        for a in [
            "-9",
            "-3",
            "-1",
            "0",
            "1",
            "3",
            "9",
            "0.1",
            "79228162514264337593543950335",
            "-79228162514264337593543950335",
        ] {
            parity(
                "xs: List<Number>, i: Number -> Number",
                &builtin("at", &[&input("xs"), &input("i")]),
                &[xs.clone(), decimal(a)],
                false,
            );
            for b in ["-4", "-1", "0", "2", "5", "0.1"] {
                parity(
                    "xs: List<Number>, i: Number -> List<Number>",
                    &builtin("slice", &[&input("xs"), &input("i"), &number(b)]),
                    &[xs.clone(), decimal(a)],
                    false,
                );
            }
        }
    }
}

#[test]
fn ac_sbx_33_shared_linear_search_stays_within_the_engine_backstop() {
    let s = format!("{}b", "a".repeat(100_000));
    for p in ["c".to_owned(), "ac".to_owned(), format!("{}c", "a".repeat(255))] {
        for (name, output, args) in [
            ("replace", "Text", vec![input("s"), input("p"), text("z")]),
            ("contains", "Boolean", vec![input("s"), input("p")]),
            ("split", "List<Text>", vec![input("s"), input("p")]),
        ] {
            let done = parity(
                &format!("s: Text, p: Text -> {output}"),
                &builtin(name, &args.iter().map(String::as_str).collect::<Vec<_>>()),
                &[Value::text(&s), Value::text(&p)],
                false,
            );
            assert!(done.wasmtime_fuel.within_a_quarter(), "{name}: {done:?}");
            assert!(
                done.wasmtime_fuel.used <= done.spent.fuel * UNIT_INSTRUCTIONS,
                "{name}: {done:?}"
            );
        }
    }
    for (name, output, raw, body) in matching_searches() {
        let done = parity(&format!("s: Text -> {output}"), &body, &[Value::text(&raw)], false);
        assert!(done.result.is_ok(), "{name}: {:?}", done.result);
        assert!(
            done.wasmtime_fuel.within_a_quarter(),
            "{name}: {:?}",
            done.wasmtime_fuel
        );
        assert!(
            done.wasmtime_fuel.used <= done.spent.fuel * UNIT_INSTRUCTIONS,
            "{name}: {:?}, {:?}",
            done.wasmtime_fuel,
            done.spent
        );
    }
}

// D-233: size failures stop counting before unpaid scanning can exhaust the backstop.
#[test]
fn d_234_long_separator_sizing_is_paid_or_terminal() {
    let p = "a".repeat(4096);
    let scan = (p.len() as u64 * 10_000).div_ceil(TEXT_BLOCK_BYTES);
    let ir = goal_ir(
        "s: Text, p: Text -> List<Text>",
        &builtin("split", &[&input("s"), &input("p")]),
    );
    let loaded = sandbox().load(&emit(&ir).expect("emits")).expect("loads");
    for (matches, limits) in [
        (10_000, Limits { fuel: 3, memory: 0 }),
        (
            10_000,
            Limits {
                fuel: scan + 2,
                memory: 0,
            },
        ),
        (
            10_000,
            Limits {
                fuel: scan + 3,
                memory: 0,
            },
        ),
        (
            10_000,
            Limits {
                fuel: scan + 4,
                memory: 0,
            },
        ),
        (
            9_999,
            Limits {
                fuel: 3_000_000_000,
                ..Limits::SYSTEM
            },
        ),
    ] {
        let inputs = [Value::text(&p.repeat(matches)), Value::text(&p)];
        let expected = interpret(&ir, inputs.to_vec(), limits);
        let actual = loaded.run(&inputs, limits, &unwatched());
        assert_eq!(actual.backstop, None, "{actual:?}");
        match expected {
            Ok((value, spent)) => {
                assert_eq!((actual.result.clone(), actual.spent), (Ok(value), spent));
                assert!(spent.fuel >= (p.len() * matches) as u64 / TEXT_BLOCK_BYTES);
                assert_eq!(actual.wasmtime_fuel.scan_allowance, 0);
                assert_eq!(actual.wasmtime_fuel.terminal_scan_work, 0);
                assert!(actual.wasmtime_fuel.used <= spent.fuel * UNIT_INSTRUCTIONS);
            }
            Err(failure) => {
                assert_eq!(failure.code(), Code::SizeLimitExceeded);
                assert_eq!(actual.result, Err(failure.clone()));
                assert_eq!(actual.spent, velme_builtins::execution::Spent { fuel: 3, memory: 0 });
                assert_eq!(
                    actual.wasmtime_fuel.scan_allowance,
                    scan.saturating_sub(limits.fuel - 3) * FUEL_FACTOR
                );
                assert_eq!(actual.wasmtime_fuel.terminal_scan_work, scan * FUEL_FACTOR);
                assert_eq!(
                    actual
                        .result
                        .as_ref()
                        .expect_err("over cap")
                        .diagnostic("G", Span::new(0, 1)),
                    failure.diagnostic("G", Span::new(0, 1))
                );
            }
        }
        assert_eq!(actual.imports[Import::ScanWork.index() as usize], 1);
        assert!(actual.wasmtime_fuel.within_a_quarter(), "{actual:?}");
        assert!(
            actual.wasmtime_fuel.used
                <= actual.spent.fuel * UNIT_INSTRUCTIONS + actual.wasmtime_fuel.terminal_scan_work / 4
        );
    }
}

#[test]
fn d_234_positive_scan_grant_preserves_split_memory_before_output_fuel() {
    let ir = goal_ir(
        "s: Text, p: Text -> List<Text>",
        &builtin("split", &[&input("s"), &input("p")]),
    );
    let inputs = [Value::text(&"a".repeat(4096)), Value::text(",")];
    let limits = Limits { fuel: 3, memory: 0 };
    let expected = interpret(&ir, inputs.to_vec(), limits).expect_err("memory before output fuel");
    let actual = sandbox()
        .load(&emit(&ir).expect("emits"))
        .expect("loads")
        .run(&inputs, limits, &unwatched());
    assert_eq!(expected.code(), Code::MemoryLimitExceeded);
    assert_eq!(actual.result, Err(expected.clone()));
    assert_eq!(
        actual
            .result
            .as_ref()
            .expect_err("memory")
            .diagnostic("G", Span::new(0, 1)),
        expected.diagnostic("G", Span::new(0, 1))
    );
    assert_eq!(actual.spent, velme_builtins::execution::Spent { fuel: 3, memory: 0 });
    assert_eq!(actual.wasmtime_fuel.scan_allowance, 64 * FUEL_FACTOR);
    assert_eq!(actual.wasmtime_fuel.terminal_scan_work, 64 * FUEL_FACTOR);
    assert_eq!(actual.backstop, None);
    assert!(actual.wasmtime_fuel.within_a_quarter());
}

#[test]
fn d_234_paid_sizing_keeps_the_existing_spent_bound_on_later_failure() {
    let done = parity(
        "s: Text -> Text",
        &builtin("at", &[&builtin("split", &[&input("s"), &text(",")]), &number("1")]),
        &[Value::text(&"a".repeat(4096))],
        false,
    );
    assert_eq!(
        done.result.expect_err("bad index after paid split").code(),
        Code::ArithmeticError
    );
    assert_eq!(done.wasmtime_fuel.scan_allowance, 0);
    assert_eq!(done.wasmtime_fuel.terminal_scan_work, 0);
    let csv = parity(
        "s: Text -> List<Text>",
        &builtin("split_csv", &[&input("s")]),
        &[Value::text(&",".repeat(10_000))],
        false,
    );
    assert_eq!(
        csv.result.expect_err("too many fields after prepaid bytes").code(),
        Code::SizeLimitExceeded
    );
    assert_eq!(csv.wasmtime_fuel.scan_allowance, 0);
    assert_eq!(csv.wasmtime_fuel.terminal_scan_work, 0);
}

#[test]
fn d_234_csv_sizing_requests_once_before_prepaid_byte_work() {
    let done = parity(
        "s: Text -> List<Text>",
        &builtin("split_csv", &[&input("s")]),
        &[Value::text(&"é".repeat(4096))],
        true,
    );
    assert!(done.result.is_ok());
    assert_eq!(done.wasmtime_fuel.scan_allowance, 0);
    assert_eq!(done.wasmtime_fuel.terminal_scan_work, 0);
    assert_eq!(done.imports[Import::ScanWork.index() as usize], 1);
}

#[test]
fn d_234_scan_allowance_rejects_invalid_metadata_repeated_requests_and_normal_return() {
    let like = goal("x: Number -> Number", "", &input("x"));
    let request = |f: &mut Func, bytes| f.ops([I::I32Const(bytes), I::Call(Import::ScanWork.index())]);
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
    for bytes in [-1, i32::MAX] {
        let module = hostile(|f| {
            request(f, bytes);
            returned(f);
        });
        let done = run_hostile(&module, &like, &[num(1)], limits);
        assert_eq!(done.result, internal());
        assert_eq!(done.wasmtime_fuel.scan_allowance, 0);
        assert_eq!(done.backstop, None);
    }
    let control = hostile(|f| {
        request(f, 0);
        request(f, 0);
        returned(f);
    });
    let control = run_hostile(&control, &like, &[num(1)], limits);
    assert_eq!(control.result, Ok(num(1)));
    assert_eq!(control.wasmtime_fuel.scan_allowance, 0);
    for next in [None, Some(Import::ScanWork), Some(Import::MapWork)] {
        let module = hostile(|f| {
            request(f, 64);
            match next {
                Some(Import::ScanWork) => request(f, 0),
                Some(Import::MapWork) => f.ops([I::I32Const(0), I::I64Const(0), I::Call(Import::MapWork.index())]),
                _ => {}
            }
            returned(f);
        });
        let done = run_hostile(&module, &like, &[num(1)], limits);
        assert_eq!(done.result, internal());
        assert_eq!(done.wasmtime_fuel.scan_allowance, FUEL_FACTOR);
        assert_eq!(done.wasmtime_fuel.given, control.wasmtime_fuel.given + FUEL_FACTOR);
        assert_eq!(done.spent, control.spent);
        assert_eq!(done.backstop, None);
        assert!(done.wasmtime_fuel.within_a_quarter());
    }
}

#[test]
fn d_233_text_list_counts_stop_at_the_cap() {
    let count = usize::try_from(MAX_LIST_SIZE + 17).expect("fits");
    // CSV has a fixed comma separator; its multibyte case uses quoted fields containing a comma.
    for (name, sep) in [
        ("split", ","),
        ("split", "::"),
        ("split", "é::"),
        ("split", "λλλλ"),
        ("split_csv", ","),
        ("split_csv", "\"é,λ\","),
    ] {
        let args = if name == "split" {
            vec![input("s"), text(sep)]
        } else {
            vec![input("s")]
        };
        let raw = sep.repeat(count);
        let fuel = if name == "split_csv" {
            2 + u64::try_from(raw.len()).expect("fits").div_ceil(TEXT_BLOCK_BYTES)
        } else {
            3
        };
        let done = parity(
            "s: Text -> List<Text>",
            &builtin(name, &args.iter().map(String::as_str).collect::<Vec<_>>()),
            &[Value::text(&raw)],
            true,
        );
        assert_eq!(done.spent, velme_builtins::execution::Spent { fuel, memory: 0 });
        let failure = done.result.expect_err("an oversized list");
        assert_eq!(failure.code(), Code::SizeLimitExceeded);
        assert_eq!(
            failure.error,
            velme_builtins::execution::Error::Builtin(velme_builtins::Error::ListCountCapped)
        );
        assert_eq!(
            failure.diagnostic("G", Span::new(0, 1)).notes,
            vec![format!(
                "it asked for a list of more than {MAX_LIST_SIZE} items; at most {MAX_LIST_SIZE} are allowed"
            )]
        );
    }
}

// Retained 100k-comma regression: the bound is based on the three fuel units actually spent.
#[test]
fn d_233_oversized_split_stays_within_the_spent_backstop() {
    parity(
        "s: Text -> List<Text>",
        &builtin("split", &[&input("s"), &text(",")]),
        &[Value::text(&",".repeat(100_000))],
        false,
    );
}

#[test]
fn short_search_windows_match_at_unaligned_offsets_and_tails() {
    for needle in (1..=8)
        .map(|n| "a".repeat(n))
        .chain(["é::".to_owned(), "λλλλ".to_owned()])
    {
        for raw in [
            String::new(),
            needle.clone(),
            format!("x{needle}y{needle}z"),
            format!("{needle}tail"),
        ] {
            for (name, output, args) in [
                ("split", "List<Text>", vec![input("s"), text(&needle)]),
                ("contains", "Boolean", vec![input("s"), text(&needle)]),
                ("replace", "Text", vec![input("s"), text(&needle), text("ü")]),
            ] {
                parity(
                    &format!("s: Text -> {output}"),
                    &builtin(name, &args.iter().map(String::as_str).collect::<Vec<_>>()),
                    &[Value::text(&raw)],
                    false,
                );
            }
        }
    }
}

fn matching_searches() -> Vec<(&'static str, &'static str, String, String)> {
    vec![
        (
            "replace growing matches",
            "Text",
            "a".repeat(100_000),
            builtin("replace", &[&input("s"), &text("a"), &text("zz")]),
        ),
        (
            "replace repeated pairs",
            "Text",
            "ab".repeat(50_000),
            builtin("replace", &[&input("s"), &text("ab"), &text("x")]),
        ),
        (
            "replace overlapping candidates",
            "Text",
            "a".repeat(100_000),
            builtin("replace", &[&input("s"), &text("aa"), &text("b")]),
        ),
        (
            "contains final match",
            "Boolean",
            format!("{}b", "a".repeat(100_000)),
            builtin("contains", &[&input("s"), &text(&format!("{}b", "a".repeat(255)))]),
        ),
        // MAX_LIST_SIZE includes the trailing item, even when every item is empty.
        (
            "split repeated separators",
            "List<Text>",
            "a,".repeat(usize::try_from(MAX_LIST_SIZE - 1).expect("fits")),
            builtin("split", &[&input("s"), &text(",")]),
        ),
        (
            "split long items",
            "List<Text>",
            "aaaaaaaaa,".repeat(usize::try_from(MAX_LIST_SIZE - 1).expect("fits")),
            builtin("split", &[&input("s"), &text(",")]),
        ),
        (
            "split empty items",
            "List<Text>",
            "a".repeat(usize::try_from(MAX_LIST_SIZE - 1).expect("fits")),
            builtin("split", &[&input("s"), &text("a")]),
        ),
    ]
}

/// Worst linear scans, included in the enforced byte bound alongside JSON and split.
pub(super) fn costs() -> Vec<(&'static str, u64)> {
    let mut measured = Vec::new();
    for (name, output, sample) in [
        ("trim", "Text", "a"),
        ("trim", "Text", " "),
        ("trim", "Text", "é"),
        ("trim", "Text", "\u{2003}"),
        ("trim", "Text", "🙂"),
        ("lower", "Text", "A"),
        ("upper", "Text", "a"),
        ("split_csv", "List<Text>", "x"),
        ("split_csv", "List<Text>", "\""),
        ("split_csv", "List<Text>", "a\""),
        ("parse_number", "Number?", "0"),
    ] {
        let raw = sample.repeat(100_000 / sample.len());
        let module = goal(&format!("s: Text -> {output}"), "", &builtin(name, &[&input("s")]));
        measured.push((name, per_byte(&module, &raw, true)));
    }
    for pattern in ["c", "ac", "aaac"] {
        let raw = "a".repeat(100_000);
        for (name, output) in [("replace", "Text"), ("contains", "Boolean"), ("split", "List<Text>")] {
            let mut args = vec![input("s"), text(pattern)];
            if name == "replace" {
                args.push(text("x"));
            }
            let module = goal(
                &format!("s: Text -> {output}"),
                "",
                &builtin(name, &args.iter().map(String::as_str).collect::<Vec<_>>()),
            );
            measured.push((name, per_byte(&module, &raw, true)));
        }
    }
    for (name, output, raw, body) in matching_searches() {
        let module = goal(&format!("s: Text -> {output}"), "", &body);
        measured.push((name, per_byte(&module, &raw, true)));
    }
    measured
}
