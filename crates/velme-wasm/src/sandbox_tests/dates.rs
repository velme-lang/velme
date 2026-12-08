//! Date parity at the calendar, metering, and erased ABI boundaries.

use super::*;
use serde_json::{Value as Json, json};
use velme_builtins::Date;
use velme_builtins::execution::Spent;
use velme_test_support::interpret_measured;

fn ty(name: &str) -> Json {
    match name.strip_suffix('?') {
        Some(inner) => json!({"t":"Optional","of":ty(inner)}),
        None => match name.strip_prefix("List<").and_then(|s| s.strip_suffix('>')) {
            Some(inner) => json!({"t":"List","of":ty(inner)}),
            None => json!({"t":name}),
        },
    }
}

fn leaf(params: &[(&str, &str)], output: &str, body: &str) -> ValidDateIr {
    leaf_with_types("", params, output, body)
}

fn leaf_with_types(declared: &str, params: &[(&str, &str)], output: &str, body: &str) -> ValidDateIr {
    let args = params
        .iter()
        .map(|(name, kind)| format!("{name}: {kind}"))
        .collect::<Vec<_>>();
    let source = format!(
        "language: velme/0.4\n\n{declared}goal G({}) -> {output}:\n    plan: \"Dates.\"\n",
        args.join(", ")
    );
    let program = program(&source);
    let wired = velme_ir::wired_goal(&program, goal_id(&program, "G"), Vec::new()).expect("compiler envelope");
    let mut document = serde_json::to_value(wired).expect("IR");
    document["body"] = serde_json::from_str(body).expect("body");
    let ir = valid_ir(&program, &document.to_string());
    let module = emit(&ir).expect("Date emits");
    let loaded = sandbox().load(&module).expect("loads");
    ValidDateIr { ir, loaded }
}

struct ValidDateIr {
    ir: velme_ir::ValidIr,
    loaded: crate::Program,
}

impl ValidDateIr {
    fn check(&self, inputs: &[Value], limits: Limits) -> Run {
        let actual = self.loaded.run(inputs, limits, &unwatched());
        let (expected, spent) = interpret_measured(&self.ir, inputs.to_vec(), limits);
        assert_eq!(actual.backstop, None);
        assert!(actual.wasmtime_fuel.within_a_quarter(), "{actual:?}");
        // Setup copies the inputs before the first paid node. Measure it with the same inputs and no Velme fuel.
        let setup = self
            .loaded
            .run(inputs, Limits { fuel: 0, ..limits }, &unwatched())
            .wasmtime_fuel
            .used;
        assert!(
            actual.wasmtime_fuel.used <= setup + (spent.fuel + 1) * UNIT_INSTRUCTIONS,
            "{actual:?}"
        );
        assert_eq!(actual.result, expected, "{inputs:?}, {limits:?}");
        assert_eq!(actual.spent, spent, "{inputs:?}, {limits:?}");
        if let (Err(actual), Err(expected)) = (&actual.result, &expected) {
            assert_eq!(
                actual.diagnostic("G", Span::new(0, 1)),
                expected.diagnostic("G", Span::new(0, 1))
            );
        }
        actual
    }
}

fn text(s: &str) -> String {
    json!({"kind":"literal","type":ty("Text"),"value":s}).to_string()
}

fn date(s: &str) -> Value {
    Value::Date(Date::parse(s).expect("date"))
}

fn decimal(s: &str) -> Value {
    Value::Number(Number::parse(s).expect("number"))
}

#[test]
fn ac_sbx_35_calendar_fields_and_operations_match() {
    let a = input("a");
    let b = input("b");
    for field_name in ["year", "month", "day"] {
        let case = leaf(&[("a", "Date")], "Number", &field(&a, field_name));
        for s in [
            "0001-01-01",
            "1582-10-15",
            "1900-02-28",
            "2000-02-29",
            "1970-01-01",
            "9999-12-31",
        ] {
            case.check(&[date(s)], Limits::SYSTEM);
        }
    }
    for (name, out) in [("weekday", "Number"), ("end_of_month", "Date"), ("to_text", "Text")] {
        let case = leaf(&[("a", "Date")], out, &builtin(name, &[&a]));
        for s in [
            "0001-01-01",
            "1900-02-01",
            "1969-12-31",
            "1970-01-01",
            "2000-02-01",
            "9999-12-31",
        ] {
            let actual = case.check(&[date(s)], Limits::SYSTEM);
            assert_eq!(actual.imports[Import::ToText.index() as usize], 0);
        }
    }
    for name in ["days_between", "months_between", "years_between"] {
        let case = leaf(&[("a", "Date"), ("b", "Date")], "Number", &builtin(name, &[&a, &b]));
        for (a, b) in [
            ("0001-01-01", "9999-12-31"),
            ("2026-01-31", "2026-02-28"),
            ("2000-02-29", "2001-02-28"),
            ("2000-02-29", "2001-03-01"),
        ] {
            case.check(&[date(a), date(b)], Limits::SYSTEM);
            case.check(&[date(b), date(a)], Limits::SYSTEM);
        }
    }
    for name in ["add_days", "add_months", "add_years"] {
        let case = leaf(&[("a", "Date"), ("b", "Number")], "Date", &builtin(name, &[&a, &b]));
        for (d, n) in [
            ("0001-01-01", "-1"),
            ("9999-12-31", "1"),
            ("0001-01-01", "0"),
            ("9999-12-31", "0"),
            ("2024-01-31", "1"),
            ("2026-01-31", "1"),
            ("2024-02-29", "1"),
            ("2026-03-31", "-1"),
            ("2000-02-29", "-1"),
            ("1970-01-01", "-1.5"),
            ("1970-01-01", "1e27"),
            ("1970-01-01", "-1e27"),
        ] {
            case.check(&[date(d), decimal(n)], Limits::SYSTEM);
        }
    }
    let ctor = leaf(
        &[("a", "Number"), ("b", "Number"), ("c", "Number")],
        "Date",
        &builtin("date", &[&a, &b, &input("c")]),
    );
    for fields in [
        ["1", "1", "1"],
        ["9999", "12", "31"],
        ["2000", "2", "29"],
        ["1900", "2", "29"],
        ["2026", "2", "30"],
        ["99999", "0", "0"],
        ["2026", "1.5", "0"],
        ["2026", "1", "1.5"],
        ["-1", "-1", "-1"],
    ] {
        ctor.check(&fields.map(decimal), Limits::SYSTEM);
    }
}

#[test]
fn ac_sbx_35_date_shift_spans_and_wide_offsets_match() {
    // P6d3 L3a: the full supported span is accepted; larger offsets cannot wrap into range.
    let min = date("0001-01-01");
    let max = date("9999-12-31");
    let wide = (1_i64 << 32) + 1;
    for (name, span, last) in [
        ("add_days", i64::from(Date::MAX_DAY - Date::MIN_DAY), max.clone()),
        ("add_months", 9999 * 12 - 1, date("9999-12-01")),
        ("add_years", 9998, date("9999-01-01")),
    ] {
        let case = leaf(
            &[("a", "Date"), ("b", "Number")],
            "Date",
            &builtin(name, &[&input("a"), &input("b")]),
        );
        for (start, offset, expected) in [(&min, span, &last), (&last, -span, &min)] {
            assert_eq!(
                case.check(&[start.clone(), num(offset)], Limits::SYSTEM)
                    .result
                    .as_ref(),
                Ok(expected)
            );
        }
        for offset in [span + 1, -span - 1, wide, -wide] {
            let start = if offset > 0 { &min } else { &max };
            let run = case.check(&[start.clone(), num(offset)], Limits::SYSTEM);
            assert_eq!(
                run.result.expect_err("offset outside the span").code(),
                Code::ArithmeticError
            );
        }
    }
}

#[test]
fn ac_sbx_35_date_comparison_sort_extrema_and_map_share_number_paths() {
    let a = input("a");
    let b = input("b");
    for op in ["eq", "ne", "lt", "le", "gt", "ge"] {
        let case = leaf(&[("a", "Date"), ("b", "Date")], "Boolean", &binary(op, &a, &b));
        for (a, b) in [
            ("0001-01-01", "9999-12-31"),
            ("1970-01-01", "1969-12-31"),
            ("0001-01-01", "0001-01-01"),
        ] {
            case.check(&[date(a), date(b)], Limits::SYSTEM);
        }
    }
    let days = Value::list(vec![
        date("1970-01-01"),
        date("9999-12-31"),
        date("0001-01-01"),
        date("1969-12-31"),
    ]);
    for name in ["minimum", "maximum"] {
        let case = leaf(&[("a", "List<Date>")], "Date?", &builtin(name, &[&a]));
        case.check(std::slice::from_ref(&days), Limits::SYSTEM);
        case.check(&[Value::list(vec![])], Limits::SYSTEM);
    }
    for descending in [false, true] {
        let sorted = format!(
            r#"{{"kind":"sort_by","list":{a},"key":{{"param":"d","body":{}}},"descending":{descending}}}"#,
            local("d")
        );
        leaf(&[("a", "List<Date>")], "List<Date>", &sorted).check(std::slice::from_ref(&days), Limits::SYSTEM);
    }
    let map = format!(
        r#"{{"kind":"to_map","list":{a},"fn":{{"param":"d","key":{},"value":{}}}}}"#,
        local("d"),
        field(&local("d"), "year")
    );
    let body = format!(
        r#"{{"kind":"let","bind":[["m",{map}]],"body":{}}}"#,
        builtin("get", &[&local("m"), &b])
    );
    let case = leaf(&[("a", "List<Date>"), ("b", "Date")], "Number?", &body);
    for key in ["0001-01-01", "1969-12-31", "1970-01-01", "9999-12-30", "9999-12-31"] {
        case.check(&[days.clone(), date(key)], Limits::SYSTEM);
    }
}

#[test]
fn ac_blt_53_sort_by_keeps_equal_date_keys_in_input_order() {
    // P6d3 R2: use distinguishable records so the order of an equal-key pair is observable.
    let entry = |label: &str, due| {
        Value::record(
            "Entry",
            vec![("due".into(), date(due)), ("label".into(), Value::text(label))],
        )
    };
    let first = entry("first", "2024-02-29");
    let second = entry("second", "2024-02-29");
    let early = entry("early", "2024-02-28");
    let late = entry("late", "2024-03-01");
    let entries = Value::list(vec![first.clone(), late.clone(), early.clone(), second.clone()]);
    for (descending, before, after) in [(false, &early, &late), (true, &late, &early)] {
        let body = format!(
            r#"{{"kind":"sort_by","list":{},"key":{{"param":"e","body":{}}},"descending":{descending}}}"#,
            input("a"),
            field(&local("e"), "due"),
        );
        let case = leaf_with_types(
            "type Entry:\n    due: Date\n    label: Text\n\n",
            &[("a", "List<Entry>")],
            "List<Entry>",
            &body,
        );
        let sorted = case.check(std::slice::from_ref(&entries), Limits::SYSTEM);
        assert_eq!(
            sorted.result,
            Ok(Value::list(vec![
                before.clone(),
                first.clone(),
                second.clone(),
                after.clone()
            ]))
        );
    }
}

#[test]
fn ac_sbx_35_date_json_is_emitted_and_matches() {
    let encode = leaf(&[("a", "List<Date>")], "Text", &builtin("encode_json", &[&input("a")]));
    let days = vec![date("0001-01-01"), date("1970-01-01"), date("9999-12-31")];
    let inputs = &[Value::list(days.clone())];
    let full = encode.check(inputs, Limits::SYSTEM);
    let encoded = full.result.expect("encoded");
    for fuel in 0..full.spent.fuel {
        assert!(encode.check(inputs, Limits { fuel, ..Limits::SYSTEM }).result.is_err());
    }
    let short = Limits {
        memory: full.spent.memory - 1,
        ..Limits::SYSTEM
    };
    assert!(encode.check(inputs, short).result.is_err());
    assert_eq!(
        encoded,
        Value::Text(r#"["0001-01-01","1970-01-01","9999-12-31"]"#.into())
    );
    for kind in ["Date", "List<Date>"] {
        let body = json!({"kind":"decode","text":{"kind":"input","name":"s"},"as":ty(kind)});
        let out = format!("{kind}?");
        let decoder = leaf(&[("s", "Text")], &out, &body.to_string());
        for s in [
            r#""2000-02-29""#,
            r#""1900-02-29""#,
            r#""0000-01-01""#,
            r#""2000-2-29""#,
            r#""\u0032\u003000-02-29""#,
            r#"" 2000-02-29 ""#,
            r#""2000-02-29\uD800""#,
            r#""🙂🙂🙂""#,
            "42",
            r#"["0001-01-01","9999-12-31"]"#,
            r#"["0000-01-01"]"#,
        ] {
            decoder.check(&[Value::Text(s.into())], Limits::SYSTEM);
        }
        if kind == "List<Date>" {
            let inputs = std::slice::from_ref(&encoded);
            let full = decoder.check(inputs, Limits::SYSTEM);
            assert_eq!(full.result, Ok(Value::list(days.clone())));
            for fuel in 0..full.spent.fuel {
                assert!(decoder.check(inputs, Limits { fuel, ..Limits::SYSTEM }).result.is_err());
            }
            let short = Limits {
                memory: full.spent.memory - 1,
                ..Limits::SYSTEM
            };
            assert!(decoder.check(inputs, short).result.is_err());
        }
    }
}

#[test]
fn ac_blt_53_json_round_trips_date_record_fields_and_rejects_invalid_days() {
    // P6d3 R3: exercise the Date parser inside a record, including failure of the enclosing decode.
    let declared = "type Task:\n    due: Date\n\n";
    let task = Value::record("Task", vec![("due".into(), date("2024-02-29"))]);
    let encode = leaf_with_types(
        declared,
        &[("a", "Task")],
        "Text",
        &builtin("encode_json", &[&input("a")]),
    );
    let body = json!({"kind":"decode","text":{"kind":"input","name":"s"},"as":{"t":"Record","name":"Task"}});
    let decode = leaf_with_types(declared, &[("s", "Text")], "Task?", &body.to_string());
    let encoded = encode
        .check(std::slice::from_ref(&task), Limits::SYSTEM)
        .result
        .expect("encoded Task");
    assert_eq!(encoded, Value::text(r#"{"due":"2024-02-29"}"#));
    assert_eq!(decode.check(&[encoded], Limits::SYSTEM).result, Ok(task));
    assert_eq!(
        decode
            .check(&[Value::text(r#"{"due":"2026-02-30"}"#)], Limits::SYSTEM)
            .result,
        Ok(Value::Nothing)
    );
}

#[test]
fn ac_sbx_35_date_fuel_backstop_covers_maximum_pattern_and_escaped_json() {
    // P6d3 L3b: each case runs through the per-run engine bound in `check`.
    let format = leaf(
        &[("a", "Date")],
        "Text",
        &builtin("format_date", &[&input("a"), &text(&"%Y".repeat(32))]),
    );
    assert_eq!(
        format.check(&[date("2024-02-29")], Limits::SYSTEM).result,
        Ok(Value::text(&"2024".repeat(32)))
    );
    let body = json!({"kind":"decode","text":{"kind":"input","name":"s"},"as":ty("List<Date>")});
    let decode = leaf(&[("s", "Text")], "List<Date>?", &body.to_string());
    let escaped = Value::text(r#"["\u0032\u0030\u0032\u0034\u002d\u0030\u0032\u002d\u0032\u0039"]"#);
    assert_eq!(
        decode.check(&[escaped], Limits::SYSTEM).result,
        Ok(Value::list(vec![date("2024-02-29")]))
    );
}

#[test]
fn ac_sbx_37_date_readback_accepts_only_in_range_scale_zero() {
    let case = leaf(&[("a", "Date")], "Date", &input("a"));
    for (s, expected) in [("0001-01-01", -719_162), ("1970-01-01", 0), ("9999-12-31", 2_932_896)] {
        let value = date(s);
        assert!(matches!(value, Value::Date(d) if d.day_number() == expected));
        assert_eq!(
            case.check(std::slice::from_ref(&value), Limits::SYSTEM).result,
            Ok(value)
        );
    }
    let module = emit(&case.ir).expect("emits");
    for (low, high) in [(719_163, i64::MIN), (2_932_897, 0), (15, 1i64 << 32), (1, 1)] {
        let bytes = hostile(|f| {
            f.ops([
                I::I32Const(RESULT.cast_signed()),
                I::I64Const(low),
                I::I64Store(mem(0, 3)),
                I::I32Const(RESULT.cast_signed()),
                I::I64Const(high),
                I::I64Store(mem(8, 3)),
                I::I32Const(RESULT.cast_signed()),
            ])
        });
        let actual = run_hostile(&bytes, &module, &[date("1970-01-01")], Limits::SYSTEM);
        assert_eq!(
            actual
                .result
                .expect_err("invalid Date read-back")
                .diagnostic("G", Span::new(0, 1))
                .code,
            Code::InternalError
        );
    }
}

#[test]
fn ac_blt_51_every_supported_wasm_day_round_trips() {
    const FIRST: i32 = -719_162;
    const LAST: i32 = 2_932_896;
    assert_eq!(LAST - FIRST + 1, 3_652_059);
    let case = leaf(&[("a", "Date")], "Date", &input("a"));
    let module = emit(&case.ir).expect("emits");
    let bytes = hostile(|f| {
        let day = f.local(V::I32);
        f.ops([I::I32Const(FIRST), I::LocalSet(day), I::Loop(Empty), I::LocalGet(day)]);
        f.call(Rt::DateCivil.index());
        f.call(Rt::DateDay.index());
        f.ops([
            I::LocalGet(day),
            I::I32Ne,
            I::If(Empty),
            I::Unreachable,
            I::End,
            I::LocalGet(day),
            I::I32Const(1),
            I::I32Add,
            I::LocalTee(day),
            I::I32Const(LAST),
            I::I32LeS,
            I::BrIf(0),
            I::End,
            I::I32Const(RESULT.cast_signed()),
            I::I64Const(0),
            I::I64Store(mem(0, 3)),
            I::I32Const(RESULT.cast_signed()),
            I::I64Const(0),
            I::I64Store(mem(8, 3)),
            I::I32Const(RESULT.cast_signed()),
        ]);
    });
    let actual = run_hostile(&bytes, &module, &[date("1970-01-01")], Limits::SYSTEM);
    assert_eq!(actual.result, Ok(date("1970-01-01")));
}

#[test]
fn ac_blt_54_date_pattern_and_failure_counters_match() {
    let input_text = input("s");
    let iso = leaf(&[("s", "Text")], "Date?", &builtin("parse_date", &[&input_text]));
    let padded = format!("{}2000-02-29\u{2003}", " ".repeat(64));
    for s in [
        "0001-01-01",
        "9999-12-31",
        "1900-02-29",
        "2000-02-29",
        "2000-2-29",
        "٢٠٠٠-02-29",
        &padded,
    ] {
        iso.check(&[Value::Text(s.into())], Limits::SYSTEM);
    }
    let inputs = &[Value::Text(padded.into())];
    let full = iso.check(inputs, Limits::SYSTEM);
    assert_eq!(full.result, Ok(date("2000-02-29")));
    assert_eq!(full.spent, Spent { fuel: 4, memory: 0 });
    let short = iso.check(
        inputs,
        Limits {
            fuel: 3,
            ..Limits::SYSTEM
        },
    );
    assert_eq!(short.spent, Spent { fuel: 3, memory: 0 });
    assert!(short.result.is_err());
    for (pattern, cases) in [
        ("%Y/%-m/%-d", ["2000/2/29", "2000/02/29", "2000/2/30"]),
        ("%d.%m.%Y", ["01.02.0001", "1.2.0001", "01.13.0001"]),
        ("%Y%m%d", ["20000229", "2000229", "19000229"]),
        ("%Y%-m%%%d", ["200002%29", "20002%29", "200002%9"]),
        ("%Y年%m月%d日", ["2000年02月29日", "2000年2月29日", "2000年02月30日"]),
    ] {
        let parse = leaf(
            &[("s", "Text")],
            "Date?",
            &builtin("parse_date", &[&input_text, &text(pattern)]),
        );
        for s in cases {
            parse.check(&[Value::Text(s.into())], Limits::SYSTEM);
        }
        let format = leaf(
            &[("a", "Date")],
            "Text",
            &builtin("format_date", &[&input("a"), &text(pattern)]),
        );
        for s in ["0001-01-01", "2000-02-29", "9999-12-31"] {
            format.check(&[date(s)], Limits::SYSTEM);
        }
    }
    let pattern = format!("%Y%m%d{}", "x".repeat(58));
    let parse = leaf(
        &[("s", "Text")],
        "Date?",
        &builtin("parse_date", &[&input_text, &text(&pattern)]),
    );
    let raw = Value::Text(format!("{}20000229{}", " ".repeat(66), "x".repeat(58)).into());
    let format = leaf(
        &[("a", "Date")],
        "Text",
        &builtin("format_date", &[&input("a"), &text(&pattern)]),
    );
    let inputs = &[raw];
    let full = parse.check(inputs, Limits::SYSTEM);
    assert_eq!(full.result, Ok(date("2000-02-29")));
    assert_eq!(full.spent, Spent { fuel: 7, memory: 0 });
    for fuel in 0..7 {
        let short = parse.check(inputs, Limits { fuel, ..Limits::SYSTEM });
        assert_eq!(short.spent, Spent { fuel, memory: 0 });
        assert!(short.result.is_err());
    }

    let inputs = &[date("2000-02-29")];
    let full = format.check(inputs, Limits::SYSTEM);
    assert_eq!(
        full.result,
        Ok(Value::Text(format!("20000229{}", "x".repeat(58)).into()))
    );
    assert_eq!(full.spent, Spent { fuel: 6, memory: 88 });
    for fuel in 0..6 {
        let short = format.check(inputs, Limits { fuel, ..Limits::SYSTEM });
        assert_eq!(short.spent, Spent { fuel, memory: 0 });
        assert!(short.result.is_err());
    }
    let short = format.check(inputs, Limits { fuel: 6, memory: 87 });
    assert_eq!(short.spent, Spent { fuel: 6, memory: 87 });
    assert!(short.result.is_err());
}
