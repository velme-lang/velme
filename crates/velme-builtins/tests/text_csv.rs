//! Text, CSV, indexing and rounding builtin behaviour.
#![allow(clippy::expect_used)]
use velme_builtins::{Error, Function as F, Number, Value};

fn t(s: &str) -> Value {
    Value::text(s)
}
fn n(s: &str) -> Value {
    Value::Number(Number::parse(s).expect("number"))
}
fn list(xs: &[&str]) -> Value {
    Value::list(xs.iter().map(|s| t(s)).collect())
}
fn call(f: F, args: &[Value]) -> Value {
    f.call(args, u64::MAX, u64::MAX).expect("call").value
}

#[test]
fn d_233_split_and_csv_count_only_to_the_first_item_past_the_cap() {
    let cap = usize::try_from(velme_builtins::limits::MAX_LIST_SIZE).expect("cap fits");
    for fields in [cap - 1, cap, cap + 1, cap + 17] {
        for (f, args) in [
            (F::Split, vec![t(&"é::".repeat(fields - 1)), t("é::")]),
            (F::SplitCsv, vec![t(&vec!["\"é,λ\""; fields].join(","))]),
        ] {
            let result = f.call(&args, u64::MAX, u64::MAX);
            if fields > cap {
                assert_eq!(
                    result,
                    Err(Error::ListCountCapped {
                        max: velme_builtins::limits::MAX_LIST_SIZE
                    })
                );
            } else {
                let Value::List(items) = result.expect("within cap").value else {
                    panic!("list result");
                };
                assert_eq!(items.len(), fields);
            }
        }
    }
}

#[test]
fn ac_blt_37_whitespace_and_ascii_case() {
    for c in [
        '\u{9}', '\u{a}', '\u{b}', '\u{c}', '\u{d}', ' ', '\u{85}', '\u{a0}', '\u{1680}', '\u{2000}', '\u{2001}',
        '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}',
        '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}',
    ] {
        assert_eq!(call(F::Trim, &[t(&format!("{c}x{c}"))]), t("x"));
    }
    for c in ['\u{1c}', '\u{200b}'] {
        let text = format!("{c}x{c}");
        assert_eq!(call(F::Trim, &[t(&text)]), t(&text));
    }
    assert_eq!("ÉCOLE".len(), "École".len());
    assert_eq!("straße".len(), "STRAßE".len());
    assert_eq!(call(F::Lower, &[t("ÉCOLE")]), t("École"));
    assert_eq!(call(F::Upper, &[t("straße")]), t("STRAßE"));
}

#[test]
fn ac_blt_38_text_search_replace_and_join() {
    assert_eq!(call(F::Replace, &[t("aaa"), t("aa"), t("b")]), t("ba"));
    assert!(matches!(
        F::Replace.call(&[t("abc"), t(""), t("x")], 9, 0),
        Err(Error::Arithmetic { .. })
    ));
    for f in [F::StartsWith, F::EndsWith, F::Contains] {
        assert_eq!(call(f, &[t("abc"), t("")]), Value::Boolean(true));
    }
    assert_eq!(call(F::Contains, &[t("abc"), t("bc")]), Value::Boolean(true));
    assert_eq!(call(F::Join, &[list(&["a", "b"]), t(", ")]), t("a, b"));
    assert_eq!(call(F::Join, &[list(&[]), t(",")]), t(""));
    assert_eq!(call(F::ToText, &[t("same")]), t("same"));
}

#[test]
fn ac_blt_39_csv_state_machine_examples() {
    for (input, expected) in [
        ("", vec![""]),
        ("\n", vec![""]),
        ("a,", vec!["a", ""]),
        ("a,b\n", vec!["a", "b"]),
        ("a,b\r\n", vec!["a", "b"]),
        ("a,b\r", vec!["a", "b"]),
        ("a\nb", vec!["a\nb"]),
        ("\"ab\"cd", vec!["abcd"]),
        ("\"ab", vec!["ab"]),
        ("\"ab\"", vec!["ab"]),
        ("\"a\nb\"", vec!["a\nb"]),
        ("a\"b", vec!["a\"b"]),
        ("\"a\rb\"", vec!["a\rb"]),
        ("a,\"b, c\",\"say \"\"hi\"\"\",", vec!["a", "b, c", "say \"hi\"", ""]),
    ] {
        assert_eq!(call(F::SplitCsv, &[t(input)]), list(&expected), "{input:?}");
    }
}

#[test]
fn ac_blt_40_parse_number_examples() {
    for (input, expected) in [
        (" +1.5 ", "1.5"),
        (".5", "0.5"),
        ("5.", "5"),
        ("1e3", "1000"),
        ("0e9999", "0"),
        ("10000000000000000000000000000000000000000e-40", "1"),
        ("-0", "0"),
    ] {
        assert_eq!(call(F::ParseNumber, &[t(input)]), n(expected), "{input}");
    }
    for input in [
        "1e-9999",
        "1e12345",
        "1_000",
        "1,000",
        "inf",
        "nan",
        "",
        "0.00000000000000000000000000001",
    ] {
        assert_eq!(call(F::ParseNumber, &[t(input)]), Value::Nothing, "{input}");
    }
    assert_eq!(call(F::ToNumber, &[t("+1")]), Value::Nothing);
}

#[test]
fn ac_blt_41_index_and_slice_boundaries() {
    let xs = list(&["a", "b", "c"]);
    for (i, expected) in [("-3", "a"), ("-1", "c"), ("0", "a"), ("2", "c")] {
        assert_eq!(call(F::At, &[xs.clone(), n(i)]), t(expected));
    }
    assert_eq!(
        F::At.call(&[xs.clone(), n("1.5")], 1, 0),
        Err(Error::Arithmetic {
            op: "a list index must be a whole number".into()
        })
    );
    assert!(matches!(
        F::At.call(&[xs.clone(), n("3")], 1, 0),
        Err(Error::Arithmetic { op }) if op.as_str() == "list index 3 is out of range for a list of 3 items"
    ));
    for i in ["-4", "3", "1.5"] {
        assert!(matches!(
            F::At.call(&[xs.clone(), n(i)], 1, 0),
            Err(Error::Arithmetic { .. })
        ));
    }
    assert!(matches!(
        F::At.call(&[list(&[]), n("0")], 1, 0),
        Err(Error::Arithmetic { .. })
    ));
    for (a, b, expected) in [
        ("-100", "100", vec!["a", "b", "c"]),
        ("-2", "-1", vec!["b"]),
        ("2", "1", vec![]),
        ("100", "200", vec![]),
    ] {
        assert_eq!(call(F::Slice, &[xs.clone(), n(a), n(b)]), list(&expected));
    }
    assert_eq!(call(F::Slice, &[xs.clone(), n("-2")]), list(&["b", "c"]));
    assert_eq!(call(F::Slice, &[list(&[]), n("-1"), n("1")]), list(&[]));
    assert!(matches!(
        F::Slice.call(&[xs.clone(), n("0"), n("1.5")], 1, 0),
        Err(Error::Arithmetic { .. })
    ));
    assert!(matches!(
        F::Slice.call(&[xs, n("1.5")], 1, 0),
        Err(Error::Arithmetic { .. })
    ));
}

#[test]
fn ac_blt_42_rounding_modes_places_and_maximum() {
    for (mode, plus, minus) in [
        ("half_up", "3", "-3"),
        ("half_even", "2", "-2"),
        ("half_down", "2", "-2"),
        ("up", "3", "-3"),
        ("down", "2", "-2"),
        ("ceiling", "3", "-2"),
        ("floor", "2", "-3"),
    ] {
        assert_eq!(call(F::Round, &[n("2.5"), n("0"), t(mode)]), n(plus));
        assert_eq!(call(F::Round, &[n("-2.5"), n("0"), t(mode)]), n(minus));
    }
    assert_eq!(call(F::Round, &[n("2.345"), n("2")]), n("2.35"));
    let max = "79228162514264337593543950335";
    assert_eq!(call(F::Round, &[n(max), n("28")]), n(max));
    for p in ["-1", "29", "1.5"] {
        assert!(matches!(
            F::Round.call(&[n("2"), n(p)], 1, 0),
            Err(Error::Arithmetic { .. })
        ));
    }
    for (x, p, expected) in [
        ("2.5", "0", "3"),
        ("1", "2", "1.00"),
        ("-0.001", "2", "0.00"),
        (max, "28", "79228162514264337593543950335.0000000000000000000000000000"),
    ] {
        assert_eq!(call(F::ToFixed, &[n(x), n(p)]), t(expected));
    }
}

#[test]
fn round_largest_coefficient_at_every_scale_stays_representable() {
    let digits = "79228162514264337593543950335";
    for scale in 1..=28 {
        let split = digits.len() - scale;
        let value = format!("{}.{}", digits.get(..split).unwrap(), digits.get(split..).unwrap());
        for sign in ["", "-"] {
            for places in 0..=28 {
                for mode in velme_builtins::ROUND_MODES {
                    assert!(
                        F::Round
                            .call(&[n(&format!("{sign}{value}")), n(&places.to_string()), t(mode)], 1, 0)
                            .is_ok()
                    );
                }
            }
        }
    }
}

fn entry_domain_output_fuel_and_memory_order() {
    let replace = [t("aaa"), t(""), t("x")];
    assert_eq!(F::Replace.call(&replace, 1, 0), Err(Error::OutOfFuel));
    assert!(matches!(F::Replace.call(&replace, 2, 0), Err(Error::Arithmetic { .. })));
    let replace = [t("aaa"), t("a"), t("x")];
    assert_eq!(F::Replace.call(&replace, 2, 0), Err(Error::OutOfFuel));
    assert_eq!(F::Replace.call(&replace, 3, 0), Err(Error::OutOfMemory));
    assert_eq!(
        F::Contains.call(&[t(&"a".repeat(65)), t("a")], 2, u64::MAX),
        Err(Error::OutOfFuel)
    );
    let csv = t(&",".repeat(usize::try_from(velme_builtins::limits::MAX_LIST_SIZE).expect("list limit fits usize")));
    let entry = 1 + u64::try_from(match &csv {
        Value::Text(s) => s.len(),
        _ => 0,
    })
    .expect("text length fits u64")
    .div_ceil(64);
    assert!(matches!(
        F::SplitCsv.call(&[csv], entry, 0),
        Err(Error::ListCountCapped {
            max: velme_builtins::limits::MAX_LIST_SIZE
        })
    ));
}

#[test]
fn ac_blt_44_text_csv_fuel_and_limit_precedence() {
    text_csv_catalog_fuel_formulas_and_limit_precedence();
    entry_domain_output_fuel_and_memory_order();
    slice_checks_list_size_before_output_fuel_and_memory();
}

#[test]
fn ac_run_53_text_csv_fuel_and_limit_precedence() {
    text_csv_catalog_fuel_formulas_and_limit_precedence();
    entry_domain_output_fuel_and_memory_order();
    slice_checks_list_size_before_output_fuel_and_memory();
}

fn text_csv_catalog_fuel_formulas_and_limit_precedence() {
    let cases: Vec<(F, Vec<Value>, u64, u64)> = vec![
        (F::Trim, vec![t(" a ")], 2, 0),
        (F::Lower, vec![t("A")], 2, 0),
        (F::Upper, vec![t("a")], 2, 0),
        (F::Replace, vec![t("aaa"), t("a"), t("b")], 2, 1),
        (F::StartsWith, vec![t("abc"), t("a")], 2, 0),
        (F::EndsWith, vec![t("abc"), t("c")], 2, 0),
        (F::Contains, vec![t("abc"), t("a")], 2, 0),
        (F::Join, vec![list(&["a", "b"]), t(",")], 3, 1),
        (F::SplitCsv, vec![t("a,b")], 2, 2),
        (F::ParseNumber, vec![t("1")], 2, 0),
        (F::At, vec![list(&["a"]), n("0")], 1, 0),
        (F::Slice, vec![list(&["a", "b"]), n("0")], 1, 2),
        (F::Round, vec![n("2.5"), n("0")], 1, 0),
        (F::Round, vec![n("2.5"), n("0"), t("half_even")], 1, 0),
        (F::ToFixed, vec![n("2.5"), n("0")], 1, 1),
        (F::ToText, vec![t("a")], 2, 0),
    ];
    for (f, args, entry, output) in cases {
        let result = f.call(&args, u64::MAX, u64::MAX).expect("success");
        assert_eq!(result.fuel, entry + output, "{f:?}");
        assert_eq!(f.call(&args, entry - 1, 0), Err(Error::OutOfFuel), "{f:?}");
        assert_eq!(
            f.call_text_order(&args, entry - 1, 0),
            Some(Err((Error::OutOfFuel, entry))),
            "{f:?}"
        );
        if output > 0 {
            assert_eq!(f.call(&args, entry + output - 1, 0), Err(Error::OutOfFuel), "{f:?}");
            assert_eq!(
                f.call_text_order(&args, entry + output - 1, 0),
                Some(Err((Error::OutOfFuel, entry + output))),
                "{f:?}"
            );
        }
        if result.bytes > 0 {
            assert_eq!(
                f.call(&args, entry + output, result.bytes - 1),
                Err(Error::OutOfMemory),
                "{f:?}"
            );
            assert_eq!(
                f.call_text_order(&args, entry + output, result.bytes - 1),
                Some(Err((Error::OutOfMemory, entry + output))),
                "{f:?}"
            );
        }
    }
}

#[test]
fn intermediate_text_is_not_limited_by_goal_output_bytes() {
    let n = usize::try_from(velme_builtins::limits::MAX_OUTPUT_BYTES).unwrap() + 1;
    let value = t(&"a".repeat(n));
    let result = F::Upper.call(&[value], u64::MAX, u64::MAX).expect("intermediate text");
    assert_eq!(result.value, t(&"A".repeat(n)));
    assert_eq!(
        F::Upper.call(&[t(&"a".repeat(n))], u64::MAX, result.bytes - 1),
        Err(Error::OutOfMemory)
    );
}

fn slice_checks_list_size_before_output_fuel_and_memory() {
    let items = Value::list(vec![
        n("0");
        usize::try_from(velme_builtins::limits::MAX_LIST_SIZE)
            .expect("list limit fits usize")
            + 1
    ]);
    let args = [items, n("0")];
    assert!(matches!(
        F::Slice.call_text_order(&args, 1, 0),
        Some(Err((Error::ListTooLong { .. }, 1)))
    ));
    let args = [args[0].clone(), n("0.5")];
    assert!(matches!(
        F::Slice.call_text_order(&args, 1, 0),
        Some(Err((Error::Arithmetic { .. }, 1)))
    ));
}

#[test]
fn result_write_waits_for_output_charge_and_can_be_interrupted() {
    let args = [t("aaa"), t("a"), t("x")];
    let mut calls = Vec::new();
    let result = F::Replace.call_text_order_before_write(&args, 3, u64::MAX, &mut |fuel, bytes| {
        calls.push((fuel, bytes));
        false
    });
    assert!(matches!(result, Some(Err((Error::Internal, 3)))));
    assert_eq!(calls.len(), 1);
    assert_eq!(calls.first().unwrap().0, 1);
    assert!(calls.first().unwrap().1 > 0);
    calls.clear();
    let result = F::Replace.call_text_order_before_write(&args, 2, 0, &mut |fuel, bytes| {
        calls.push((fuel, bytes));
        true
    });
    assert_eq!(result, Some(Err((Error::OutOfFuel, 3))));
    assert!(calls.is_empty());
}

#[test]
fn ac_run_54_domain_errors_follow_entry_fuel_and_precede_output_limits() {
    let cases = [
        (F::Replace, vec![t("abc"), t(""), t("x")], 2),
        (F::At, vec![list(&["a"]), n("3")], 1),
        (F::Slice, vec![list(&["a"]), n("0.5")], 1),
        (F::Round, vec![n("1"), n("29")], 1),
        (F::ToFixed, vec![n("1"), n("29")], 1),
    ];
    for (function, args, entry) in cases {
        assert_eq!(function.call(&args, entry - 1, 0), Err(Error::OutOfFuel));
        assert!(matches!(function.call(&args, entry, 0), Err(Error::Arithmetic { .. })));
    }
}

#[test]
fn ac_blt_43_fixed_rendering() {
    let max = "79228162514264337593543950335";
    for (x, p, expected) in [
        ("2.5", "0", "3"),
        ("1", "2", "1.00"),
        ("-0.001", "2", "0.00"),
        (max, "28", "79228162514264337593543950335.0000000000000000000000000000"),
    ] {
        assert_eq!(call(F::ToFixed, &[n(x), n(p)]), t(expected));
    }
    assert_eq!("79228162514264337593543950335.0000000000000000000000000000".len(), 58);
}
