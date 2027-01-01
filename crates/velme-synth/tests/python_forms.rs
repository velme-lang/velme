//! The ordinary Python of notation grammar 6, run (`compiler/22` R-SYNTH-89).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::{Arc, LazyLock};

use proptest::prelude::*;
use serde_json::{Value as Json, json};
use velme_builtins::Value;
use velme_builtins::execution::{Interrupt, Limits};
use velme_diagnostics::Code;
use velme_ir::{Origin, Request, ReservedKeys, ValidIr, decode_str, encode_value, from_json_str, validate_detailed};
use velme_synth::{
    Outcome, ReplyFormat, Scripted, Session, Step, SynthOptions, Task, build_request, notation, synthesize,
};
use velme_test_support::differential::{RecordingEffects, Wasm, differential};
use velme_test_support::{Program, goal_id, interpret, program, read, repo};

static WASM: LazyLock<Arc<Wasm>> = LazyLock::new(|| Arc::new(Wasm::new(None)));

const SOURCE: &str = "language: velme/0.4

type Score = Number where value >= 0
type Age = Number where value >= 0 and value <= 150
type Order:
    score: Score
    n: Number?
    name: Text

type Group:
    ages: List<Age>

type Pair:
    left: Number
    right: List<Number>

goal N(x: Number, y: Number, c: Boolean, xs: List<Number>, ys: List<Number>, t: Text) -> Number:
    plan: \"Return a number.\"

goal L(x: Number, y: Number, c: Boolean, xs: List<Number>, ys: List<Number>, t: Text) -> List<Number>:
    plan: \"Return a list.\"

goal T(x: Number, y: Number, c: Boolean, xs: List<Number>, ys: List<Number>, t: Text) -> Text:
    plan: \"Return a Text.\"

goal B(x: Number, y: Number, c: Boolean, xs: List<Number>, ys: List<Number>, t: Text) -> Boolean:
    plan: \"Return a Boolean.\"

goal O(x: Number, y: Number, c: Boolean, xs: List<Number>, ys: List<Number>, t: Text) -> Number?:
    plan: \"Return a number or nothing.\"

goal Words(xs: List<Number>, t: Text) -> List<Text>:
    plan: \"Return a list.\"

goal P(x: Number, xs: List<Number>) -> Pair:
    plan: \"Return a Pair.\"

goal D(d: Date, e: Date) -> Date:
    plan: \"Return a Date.\"

goal Nested(rows: List<List<Number>>) -> List<List<Number>>:
    plan: \"Return the rows.\"

goal Pages(c: Boolean, url: Text) -> List<Text?>:
    effects fetch
    plan: \"Fetch the pages.\"
goal Pairs(x: Number?) -> Pair:
    plan: \"Build a pair.\"

goal Rates(x: Number?, y: Number?, s: Number) -> Number:
    plan: \"Compute the result.\"

goal Maybe(x: Number?) -> Number?:
    plan: \"Compute the result.\"

goal Orders(x: Order?) -> Number:
    plan: \"Compute the result.\"

goal Empty(x: Order?) -> Boolean:
    plan: \"Compute the result.\"

goal Amounts(xs: List<Number?>) -> List<Number>:
    plan: \"Compute the result.\"

goal Numbers(xs: List<Number>?, ys: List<Number>) -> List<Number>:
    plan: \"Compute the result.\"

goal Label(x: Text?) -> Text:
    plan: \"Compute the result.\"

goal Flag(x: Boolean?) -> Boolean:
    plan: \"Compute the result.\"

goal Day(d: Date?) -> Text:
    plan: \"Compute the result.\"

goal Rows(rows: List<Order?>) -> Number:
    plan: \"Sum the present numbers.\"

goal Groups(xs: List<Score?>, a: List<Age?>) -> Group:
    plan: \"Return a group.\"

goal Ages(xs: List<Score?>, a: List<Age?>) -> List<Age>:
    plan: \"Return ages.\"

goal Grades(x: Score?, a: Age) -> Age:
    plan: \"Compute the result.\"

goal Rating(x: Score?) -> Number:
    plan: \"Compute the result.\"

goal Amount(t: Text, a: Age, x: Age?, order: Order) -> Number:
    plan: \"Compute the result.\"

goal Calendar(a: Age, s: Score) -> Text:
    plan: \"Compute the date.\"

goal Quote(x: Number?) -> Text:
    plan: \"Compute the result.\"
";

static PROGRAM: LazyLock<Program> = LazyLock::new(|| program(SOURCE));

fn lowered(goal: &str, text: &str) -> Result<notation::Lowered, notation::Rejected> {
    let id = goal_id(&PROGRAM, goal);
    let request = build_request(&PROGRAM, id, SOURCE).expect("request");
    let ir = Request {
        program: &PROGRAM,
        goal: id,
        calls: &[],
        origin: Origin::Candidate,
    };
    notation::lower(text, &request, &ir)
}

fn valid(goal: &str, text: &str) -> ValidIr {
    let id = goal_id(&PROGRAM, goal);
    let request = build_request(&PROGRAM, id, SOURCE).expect("request");
    let ir = Request {
        program: &PROGRAM,
        goal: id,
        calls: &[],
        origin: Origin::Candidate,
    };
    let lowered = lowered(goal, text).unwrap_or_else(|e| panic!("{text}\n{e:?}"));
    let body = serde_json::to_value(&lowered.body).expect("body");
    validate_detailed(&request.assemble(&body).expect("assembly"), &ir).unwrap_or_else(|e| panic!("{text}\n{e:?}"))
}

fn inputs(goal: &str, values: &Json) -> Vec<Value> {
    let params = &PROGRAM.goals[goal_id(&PROGRAM, goal).0].params;
    let values = values.as_array().expect("inputs");
    assert_eq!(params.len(), values.len());
    let decode = |(p, v): (&velme_sema::hir::Param, &Json)| decode_str(&v.to_string(), &p.ty, &PROGRAM);
    params.iter().zip(values).map(|v| decode(v).expect("input")).collect()
}

/// What `text` gives on both backends, or the code it fails with.
fn run(goal: &str, text: &str, values: &Json) -> Result<Json, Code> {
    let ir = valid(goal, text);
    let (result, _) = differential(&WASM, &PROGRAM, goal_id(&PROGRAM, goal), &ir, &inputs(goal, values))
        .unwrap_or_else(|e| panic!("{text}\n{e}"));
    result
        .map(|value| from_json_str(&encode_value(&value).expect("encodes"), ReservedKeys::Reject).expect("JSON"))
        .map_err(|diagnostic| diagnostic.code)
}

/// The number, compared by value: `4` and `4.0` are one.
fn same(left: &Json, right: &Json) -> bool {
    match (left, right) {
        (Json::Number(a), Json::Number(b)) => a.as_f64() == b.as_f64(),
        (Json::Array(a), Json::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
        _ => left == right,
    }
}

/// The goldens of each form; AC-SYNTH-58's and AC-SYNTH-51's tests compare every one of them with its IR or refusal.
#[test]
fn ac_synth_129_every_form_has_accepted_and_refused_goldens() {
    let forms: [(&str, &[&str], &[&str]); 10] = [
        (
            "rebinding",
            &["rebind", "rebind_input", "rebind_scopes", "rebind_items", "rebind_def"],
            &[
                "rebind_function_name",
                "duplicate_def_params",
                "duplicate_lambda_params",
                "reserved_target",
                "closure_rebound_input",
                "closure_unassigned_input",
                "closure_unassigned_branch",
            ],
        ),
        (
            "branches",
            &[
                "assign_if",
                "assign_if_one_line",
                "assign_if_elif",
                "assign_if_nested",
                "assign_if_two",
                "assign_if_two_elif",
            ],
            &[
                "assign_if_other_names",
                "assign_if_other_order",
                "assign_if_twice",
                "assign_if_returns",
                "assign_if_nested_two",
                "assign_if_unbound",
                "assign_if_unbound_two",
                "assign_if_last",
            ],
        ),
        ("% and //", &["modulo", "modulo_def", "floor_div"], &["power"]),
        (
            "min and max",
            &["max_two", "min_two_computed"],
            &["python_max", "min_key"],
        ),
        ("carriage return", &["carriage_return"], &["escape"]),
        ("next", &["next_first", "next_first_default"], &["next_item"]),
        ("reduce", &["reduce_def"], &["reduce_one_parameter", "reduce_unknown"]),
        (
            "record",
            &["record_colon"],
            &["record_colon_unknown", "record_colon_twice"],
        ),
        (
            "list +",
            &[
                "join_lists",
                "join_empty",
                "join_chain",
                "join_reduce",
                "join_def",
                "join_then_test",
            ],
            &["join_untyped"],
        ),
        (
            "escaped twice",
            &["escaped_twice", "escaped_text_changes", "escaped_text_breaks"],
            &["escaped_half", "escaped_mixed", "escaped_tab"],
        ),
    ];
    for (form, accepted, refused) in forms {
        for (dir, names) in [("accept", accepted), ("reject", refused)] {
            for name in names {
                let path = repo(&format!("crates/velme-synth/tests/notation/{dir}/{name}.notation"));
                assert!(path.is_file(), "{form}: {}", path.display());
            }
        }
    }
}

fn grammar_six_goal(goal: &str) -> bool {
    matches!(goal, "N" | "L" | "T" | "B" | "O")
}

#[test]
fn ac_synth_130_ordinary_python_gives_pythons_results() {
    python_results(grammar_six_goal, 76);
}

#[test]
fn ac_synth_138_tested_optionals_give_pythons_results() {
    python_results(|goal| !grammar_six_goal(goal) && goal != "Amounts", 44);
}

#[test]
fn ac_synth_139_filtered_lists_directly_and_through_names() {
    python_results(|goal| goal == "Amounts", 14);
}

/// Each result of `python_results.json` is CPython 3's for the same text, with exact fractions for numbers.
fn python_results(included: impl Fn(&str) -> bool, minimum: usize) {
    let table: Json =
        serde_json::from_str(&read(&repo("crates/velme-synth/tests/notation/python_results.json"))).expect("table");
    let rows = table.as_array().expect("rows");
    let mut tested = 0;
    for row in rows {
        let (goal, text) = (row["goal"].as_str().expect("goal"), row["text"].as_str().expect("text"));
        if !included(goal) {
            continue;
        }
        let cases = row["cases"].as_array().expect("cases");
        assert!(cases.len() >= 2, "{text}");
        for case in cases {
            let got = run(goal, text, &case[0]).unwrap_or_else(|e| panic!("{text}\n{case}: {e:?}"));
            assert!(same(&got, &case[1]), "{text}\n{case}: {got}");
        }
        tested += 1;
    }
    assert!(tested >= minimum);
}

#[test]
fn ac_synth_130_forms_python_has_no_literal_for_give_their_results() {
    for (goal, text, values, expected) in [
        (
            "P",
            "return Pair(left: x, right: xs + [x])",
            json!([1, [2]]),
            json!({"left":1,"right":[2,1]}),
        ),
        (
            "P",
            "return Pair(left=x, right: [] + xs)",
            json!([1, [2]]),
            json!({"left":1,"right":[2]}),
        ),
        (
            "D",
            "return max(d, e)",
            json!(["2026-01-02", "2026-01-03"]),
            json!("2026-01-03"),
        ),
        (
            "D",
            "return min(d, e)",
            json!(["2026-01-02", "2026-01-03"]),
            json!("2026-01-02"),
        ),
        (
            "D",
            "if d > e: d = e\nreturn d + timedelta(days=1)",
            json!(["2026-01-04", "2026-01-03"]),
            json!("2026-01-04"),
        ),
        ("Nested", "return rows + [[]]", json!([[[1]]]), json!([[1], []])),
        ("Nested", "return [[]] + rows", json!([[[1]]]), json!([[], [1]])),
        (
            "Nested",
            "return [r + [len(r)] for r in rows]",
            json!([[[1], []]]),
            json!([[1, 1], [0]]),
        ),
        ("Nested", "return [] + []", json!([[[1]]]), json!([])),
    ] {
        assert_eq!(run(goal, text, &values), Ok(expected), "{text}");
    }
}

// Unlike Python, Velme evaluates the default only if the generator finds nothing.
#[test]
fn ac_synth_130_next_has_a_lazy_default() {
    let text = "return next((q for q in xs), 1 / 0)";
    assert_eq!(run("N", text, &json!([0, 0, true, [7], [], ""])), Ok(json!(7)));
    let empty = json!([0, 0, true, [], [], ""]);
    let error = run("N", "return 1 / 0", &empty).expect_err("zero");
    assert_eq!(run("N", text, &empty), Err(error));
}

#[test]
fn a_tie_gives_the_first_of_min_and_max() {
    // Two equal Numbers can't be told apart, so the IR says which one is read.
    for (text, op) in [("return max(x, y)", "gt"), ("return min(x, y)", "lt")] {
        let body = serde_json::to_value(lowered("N", text).expect(text).body).expect("body");
        let input = |name: &str| json!({"kind":"input","name":name});
        assert_eq!(
            body,
            json!({"kind":"if","cond":{"kind":"binary","op":op,"left":input("y"),"right":input("x")},
                "then":input("y"),"else":input("x")})
        );
    }
}

#[test]
fn ac_synth_131_a_zero_divisor_is_the_division_error() {
    let zero = json!([7, 0, true, [], [], ""]);
    let plain = run("N", "return x / y", &zero).expect_err("zero");
    for text in [
        "return x % y",
        "return x // y",
        "return 0 % y",
        "return 0 // y",
        "return 1.5 // (x - x)",
    ] {
        assert_eq!(run("N", text, &zero), Err(plain), "{text}");
    }
}

/// The pages `text` fetches, in order.
fn fetched(text: &str, c: bool) -> Vec<String> {
    let ir = valid("Pages", text);
    let log = Arc::new(RecordingEffects::default());
    let values = inputs("Pages", &json!([c, "u"]));
    let run = WASM
        .run_with_effects(
            &ir,
            &values,
            Limits::SYSTEM,
            &Interrupt::new(|| false),
            (Some(log.clone()), Vec::new()),
        )
        .expect("runs");
    run.result.unwrap_or_else(|e| panic!("{text}\n{e:?}"));
    let _ = differential(&WASM, &PROGRAM, goal_id(&PROGRAM, "Pages"), &ir, &values)
        .unwrap_or_else(|e| panic!("{text}\n{e}"));
    let args = |args: &[Value]| encode_value(&args[0]).expect("url").trim_matches('"').to_owned();
    log.log().iter().map(|(_, _, _, sent, _)| args(sent)).collect()
}

#[test]
fn ac_synth_130_an_effect_runs_once_in_source_order_and_only_in_its_branch() {
    for (text, c, expected) in [
        // One name, one expression in each branch.
        (
            "if c:\n    a = fetch_text(\"1\")\nelse:\n    a = fetch_text(\"2\")\nreturn [a, a]",
            true,
            vec!["1"],
        ),
        (
            "if c:\n    a = fetch_text(\"1\")\nelse:\n    a = fetch_text(\"2\")\nreturn [a, a]",
            false,
            vec!["2"],
        ),
        // The condition runs once for two names; each branch's assignments run in order.
        (
            "if (fetch_text(\"0\") is None) == c:\n    a = fetch_text(\"1\")\n    b = fetch_text(\"2\")\nelse:\n    a = fetch_text(\"3\")\n    b = fetch_text(\"4\")\nreturn [b, a]",
            true,
            vec!["0"],
        ),
        // `elif` conditions run only when they are reached.
        (
            "a = None\nb = None\nif c:\n    a = fetch_text(\"1\")\n    b = a\nelif fetch_text(\"2\") is None:\n    a = fetch_text(\"3\")\n    b = a\nreturn [b, a]",
            true,
            vec!["1"],
        ),
        // Rebinding and joins evaluate each side once, left first.
        (
            "a = [fetch_text(\"1\")]\na = a + [fetch_text(\"2\")] + a\nreturn a + a",
            true,
            vec!["1", "2"],
        ),
        (
            "return [fetch_text(\"1\")] + [fetch_text(url) for i in range(2)] + [fetch_text(\"3\")]",
            true,
            vec!["1", "u", "u", "3"],
        ),
        // Both sides of `max`, `%` and `//` once, left first.
        (
            "n = max(len(unwrap_or(fetch_text(\"1\"), \"\")), len(unwrap_or(fetch_text(\"2\"), \"\")))\nreturn [None] if n > 0 else []",
            true,
            vec!["1", "2"],
        ),
        (
            "n = (len(unwrap_or(fetch_text(\"1\"), \"\")) + 7) % (len(unwrap_or(fetch_text(\"2\"), \"\")) + 2)\nreturn [None] if n // 1 > 0 else []",
            true,
            vec!["1", "2"],
        ),
        // `next` looks at the list once; `reduce` calls its function once an item.
        (
            "return [next((p for p in [fetch_text(\"1\"), fetch_text(\"2\")]), None)]",
            true,
            vec!["1", "2"],
        ),
    ] {
        let got = fetched(text, c);
        if expected == ["0"] {
            assert!(
                [vec!["0", "1", "2"], vec!["0", "3", "4"]].contains(&got.iter().map(String::as_str).collect()),
                "{text}: {got:?}"
            );
        } else {
            assert_eq!(got, expected, "{text}");
        }
    }
}

const WHOLE_LIMIT: u128 = 1 << 96;

/// `coefficient / 10^scale`, as the notation and JSON write it.
fn decimal(coefficient: i128, scale: u32) -> String {
    let digits = format!("{:0>1$}", coefficient.unsigned_abs(), scale as usize + 1);
    let (whole, fraction) = digits.split_at(digits.len() - scale as usize);
    let sign = if coefficient < 0 { "-" } else { "" };
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction}")
    }
}

/// The exact floored quotient and remainder of `a / 10^i` by `b / 10^j`, and whether the operands and
/// their sum fit a whole Number when they are written at the longer fraction of the two. `None` for a part that no
/// Number holds.
fn floored(a: i128, i: u32, b: i128, j: u32) -> (Option<String>, Option<String>, bool) {
    let shorten = |mut n: i128, mut scale: u32| {
        while scale > 0 && n % 10 == 0 {
            n /= 10;
            scale -= 1;
        }
        (n, scale)
    };
    let ((a, i), (b, j)) = (shorten(a, i), shorten(b, j));
    let scale = i.max(j);
    let held = |n: i128, by: u32| {
        10u128
            .checked_pow(by)
            .and_then(|by| n.unsigned_abs().checked_mul(by))
            .unwrap_or(WHOLE_LIMIT)
    };
    let fits = held(a, scale - i).saturating_add(held(b, scale - j)) < WHOLE_LIMIT;
    let negative = (a < 0) != (b < 0);
    let (x, mut y) = (a.unsigned_abs(), b.unsigned_abs());
    // Long division of the magnitudes: `x` grows a digit at a time, so nothing here is over 2^96 * 10.
    let (mut quotient, mut rest) = (Some(x / y), x % y);
    for _ in 0..scale - i {
        quotient = quotient.and_then(|q| q.checked_mul(10)?.checked_add(rest * 10 / y));
        rest = rest * 10 % y;
    }
    for _ in 0..scale - j {
        // A divisor this large is over any dividend.
        let Some(more) = y.checked_mul(10) else {
            return if negative && x != 0 {
                (Some("-1".to_owned()), None, false)
            } else {
                (Some("0".to_owned()), Some(decimal(a, i)), false)
            };
        };
        y = more;
        (quotient, rest) = (Some(x / y), x % y);
    }
    if negative && rest != 0 {
        quotient = quotient.and_then(|q| q.checked_add(1));
        rest = y - rest;
    }
    let sign = |n: u128, negative: bool| {
        let n = i128::try_from(n).ok()?;
        Some(if negative { -n } else { n })
    };
    (
        quotient
            .filter(|q| *q < WHOLE_LIMIT)
            .and_then(|q| sign(q, negative))
            .map(|q| decimal(q, 0)),
        sign(rest, b < 0).map(|r| decimal(r, scale)),
        fits,
    )
}

#[test]
fn the_exact_model_of_floored_division_is_pythons() {
    for (a, b, quotient, remainder) in [
        (7, 2, "3", "1"),
        (-7, 2, "-4", "1"),
        (7, -2, "-4", "-1"),
        (-7, -2, "3", "-1"),
        (-6, 2, "-3", "0"),
    ] {
        assert_eq!(
            floored(a, 0, b, 0),
            (Some(quotient.to_owned()), Some(remainder.to_owned()), true)
        );
    }
    // -7.5 // 0.02 and -7.5 % 0.02; 1 // 2.5.
    assert_eq!(floored(-751, 2, 2, 1), (Some("-38".into()), Some("0.09".into()), true));
    assert_eq!(floored(1, 0, 25, 1), (Some("0".into()), Some("1".into()), true));
}

static OPERATORS: LazyLock<[ValidIr; 2]> = LazyLock::new(|| [valid("N", "return x // y"), valid("N", "return x % y")]);

/// `//` and `%` of the operands give the exact answer, or `VL0602` where the scaled operands don't fit.
fn divides_exactly(a: i128, i: u32, b: i128, j: u32) -> Result<bool, String> {
    let (x, y) = (decimal(a, i), decimal(b, j));
    let number = |text: &str| decode_str(text, &velme_sema::hir::Type::Number, &PROGRAM).map_err(|e| format!("{e:?}"));
    let (quotient, remainder, fits) = floored(a, i, b, j);
    let mut answered = true;
    for (ir, op, expected) in [(&OPERATORS[0], "//", quotient), (&OPERATORS[1], "%", remainder)] {
        let mut values = inputs("N", &json!([0, 0, true, [], [], ""]));
        values[0] = number(&x)?;
        values[1] = number(&y)?;
        match interpret(ir, values, Limits::SYSTEM) {
            Ok((value, _)) => {
                let expected = expected.ok_or_else(|| format!("{x} {op} {y} has no Number but gave {value:?}"))?;
                if value != number(&expected)? {
                    return Err(format!("{x} {op} {y} is {expected}, not {value:?}"));
                }
            }
            Err(failure) => {
                let code = failure.diagnostic("N", velme_diagnostics::Span::default()).code;
                if code != Code::ArithmeticError || (fits && expected.is_some()) {
                    return Err(format!("{x} {op} {y} is {expected:?}, not {code:?}"));
                }
                answered = false;
            }
        }
    }
    Ok(answered)
}

#[test]
fn ac_synth_131_floored_division_is_exact_where_the_quotient_rounds_to_a_whole_number() {
    let top = i128::try_from(WHOLE_LIMIT - 1).expect("fits");
    for (a, i, b, j) in [
        // The quotient is just under a whole number, and `/` rounds it to that number.
        (top - 1, 0, top, 0),
        (-(top - 1), 0, -top, 0),
        (2 * (top / 2) - 1, 0, top / 2, 0),
        (3 * (top / 4) - 1, 0, top / 4, 0),
        // Just over one, on either side of zero.
        (top, 0, top - 1, 0),
        (-top, 0, top - 1, 0),
        (top, 0, 1 - top, 0),
        // A tiny quotient rounds to zero.
        (1, 0, top, 0),
        (-1, 0, top, 0),
        (1, 28, top, 28),
        (-1, 28, top, 28),
        (top, 28, 1, 28),
        (top, 0, 1, 0),
        (top, 10, 3, 9),
        (1, 28, 1, 0),
        (-1, 28, 1, 0),
    ] {
        assert_eq!(divides_exactly(a, i, b, j), Ok(true), "{a}e-{i} by {b}e-{j}");
    }
    // The operands don't fit at one scale: the ordinary error, never a wrong answer.
    assert_eq!(divides_exactly(10i128.pow(28), 0, 5, 1), Ok(false));
    assert_eq!(divides_exactly(1, 28, 10i128.pow(28), 0), Ok(false));
}

fn operand() -> impl Strategy<Value = (i128, u32)> {
    let top = i128::try_from(WHOLE_LIMIT - 1).expect("fits");
    let coefficient = prop_oneof![
        3 => -1000i128..=1000,
        2 => -10i128.pow(12)..=10i128.pow(12),
        2 => -top..=top,
        1 => top - 1000..=top,
    ];
    let scale = prop_oneof![3 => Just(0u32), 3 => 0u32..=3, 1 => 0u32..=28];
    (coefficient, scale)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2048, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn ac_synth_131_floored_division_is_exact_or_the_arithmetic_error((a, i) in operand(), (b, j) in operand()) {
        prop_assume!(b != 0);
        let result = divides_exactly(a, i, b, j);
        prop_assert!(result.is_ok(), "{:?}", result);
    }

    #[test]
    fn ac_synth_131_floored_division_is_exact_beside_a_multiple((b, scale) in operand(), k in -10_000i128..=10_000, by in -2i128..=2) {
        prop_assume!(b != 0);
        let most = i128::try_from(WHOLE_LIMIT - 3).expect("fits") / b.abs();
        let a = b * (k % (most + 1)) + by;
        let result = divides_exactly(a, scale, b, scale);
        prop_assert!(result.is_ok(), "{:?}", result);
    }
}

fn synthesized(goal: &str, bodies: &[&str]) -> (Outcome, Scripted) {
    synthesized_in(SOURCE, &PROGRAM, goal, bodies)
}

fn synthesized_in(source: &str, program: &Program, goal: &str, bodies: &[&str]) -> (Outcome, Scripted) {
    let id = goal_id(program, goal);
    let task = Task {
        program,
        goal: id,
        source,
        contract_key: velme_ir::contract_key(program, id).expect("contract"),
        synthesis_key: velme_ir::Fingerprint::of_bytes(b"python-forms"),
        feedback: Vec::new(),
    };
    let provider = Scripted::new(bodies.iter().map(|body| Step::Reply(json!({"body":body}).to_string())));
    let mut session = Session::new(SynthOptions {
        reply_format: ReplyFormat::Notation,
        max_retries: bodies.len().saturating_sub(1) as u32,
        stop_on_repeat: false,
        ..SynthOptions::default()
    });
    let outcome = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(synthesize(
            &mut session,
            &provider,
            &task,
            &velme_test_support::LeafRunner::new(),
        ));
    (outcome, provider)
}

/// The first diagnostic the retry after `text` carries.
fn retried(goal: &str, text: &str) -> velme_synth::AttemptDiagnostic {
    let (_, provider) = synthesized(goal, &[text, "return 1"]);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "{text} was accepted");
    requests[1].attempts[0].diagnostics[0].clone()
}

#[test]
fn ac_synth_133_a_diagnostic_names_what_the_author_wrote() {
    for (goal, text, shown) in [
        ("N", "x = t\nreturn x + 1", "x"),
        ("N", "a = 1\na = t\nreturn a * 2", "a"),
        ("N", "n = 1\nn = xs\nn = n + [t]\nreturn 1", ""),
        (
            "N",
            "if c:\n    a = 1\n    b = t\nelse:\n    a = 2\n    b = t\nreturn b",
            "",
        ),
        (
            "N",
            "def f(x: Number) -> Text:\n    x = x + 1\n    return x\nreturn 1",
            "",
        ),
        ("N", "return sum(t for t, x in {t: x}.items())", ""),
        ("N", "x = Nothing\nreturn x", "Nothing"),
        (
            "N",
            "def f(a: Number, b: Number) -> Number:\n    return a\nreturn reduce(f, xs, t)",
            "",
        ),
        ("N", "return max(t, 1)", ""),
        ("N", "return max(x, y) + max(t + 1, t)", ""),
        ("N", "return t % 2", "%"),
        ("N", "return x // t", "//"),
        ("N", "return len(xs + [t])", ""),
        (
            "N",
            "return len(t + xs)",
            "needs two Numbers, not Text and List<Number>",
        ),
        (
            "N",
            "return len(xs + t.split(\",\"))",
            "needs two Numbers, not List<Number> and List<Text>",
        ),
        ("L", "return xs + t", "needs two Numbers, not List<Number> and Text"),
        ("L", "x = [t]\nx = x + [t]\nreturn x", ""),
    ] {
        let diagnostic = retried(goal, text);
        let told = format!(
            "{} {}",
            diagnostic.message,
            diagnostic.detail.clone().unwrap_or_default()
        );
        assert!(!told.contains("__v"), "{text}\n{told}");
        assert!(told.contains(shown), "{text}\n{told}");
        assert!(diagnostic.at.is_some(), "{text}\n{told}");
    }
}

/// `text` as a JSON string holds it, without the quotes: what a body escaped twice is.
fn escaped(text: &str) -> String {
    let json = serde_json::to_string(text).expect("JSON");
    json[1..json.len() - 1].to_owned()
}

#[test]
fn ac_synth_132_a_body_escaped_twice_is_read_with_one_level_undone() {
    for (goal, text) in [
        ("N", "if c:\n    return x # \"yes\"\nreturn len(\"a\\nb\")"),
        ("N", "a = x\na = a % 2\nreturn a"),
        ("N", "# first\nreturn x"),
        ("T", "return t + \"\\r\\n\" + \"\\\\n\""),
        ("T", "return 'plain' + \"é\\\"\""),
        ("T", "s = 'it' + \"'s\"\nreturn f\"{s}\\t{t}\""),
        ("L", "\nreturn [\n    1,\n    2,\n]\n"),
    ] {
        let plain = lowered(goal, text).expect(text);
        let sent = escaped(text);
        assert_ne!(sent, text);
        let undone = lowered(goal, &sent).expect(&sent);
        assert_eq!(undone.body, plain.body, "{sent}");
        assert_eq!(undone.text.as_deref(), Some(text), "{sent}");
        assert_eq!(plain.text, None, "{text}");
    }
    // `\/` and `\uXXXX` are JSON's too; a surrogate pair is one character.
    let undone = lowered("T", r#"# a\/b\nreturn \"\u00e9\ud83d\ude00\""#).expect("undone");
    assert_eq!(undone.text.as_deref(), Some("# a/b\nreturn \"é😀\""));
}

#[test]
fn ac_synth_132_a_body_that_may_not_be_escaped_twice_keeps_its_own_reading() {
    // Accepted as sent: never touched, whatever its comment or Text holds.
    for (goal, text) in [
        ("N", r"return 1 # total\nreturn 2"),
        ("T", r"return 'a\nb'"),
        ("T", r#"return "a\\nb""#),
    ] {
        assert_eq!(lowered(goal, text).expect(text).text, None, "{text}");
    }
    for (text, rule) in [
        // Exactly one level: escaped three times stays refused.
        (escaped(&escaped("a = 1\nreturn a")), "notation-1"),
        // A real line break: the body isn't a JSON string's inside.
        ("a = 1\nb = 2\\nreturn b".to_owned(), "notation-1"),
        // Only a Text holds an escape: that isn't an escaped body.
        (r"return 'a\nb' +".to_owned(), "notation-13"),
        // Not JSON escapes.
        (r"a = 1\nreturn len('\q')".to_owned(), "notation-1"),
        (r"a = 1\nreturn len(\'a\')".to_owned(), "notation-1"),
        (r"a = 1\nreturn len('\ud83d')".to_owned(), "notation-1"),
        ("a = 1\\nreturn a\\".to_owned(), "notation-1"),
    ] {
        let rejected = lowered("N", &text).expect_err(&text);
        assert_eq!((rejected.rule.id(), rejected.text), (rule, None), "{text}");
    }
}

#[test]
fn escaped_lines_preserve_literal_contents_and_plain_ir() {
    for value in [
        r#""today""#,
        r#""a\nb""#,
        r"'a\nb'",
        r"'\u0041'",
        r"f'{x}\t'",
        r#""\r\n\"é\"""#,
        r#"f"{'a' if c else 'b'}\n""#,
        r#"f'{"a" if c else "b"}\n'"#,
    ] {
        for start in ["", "# a comment with a \"\n", "if c:\n    return t\n"] {
            let text = format!("{start}s = {value}\nreturn s");
            let sent = text.replace('\n', "\\n");
            let plain = lowered("T", &text).expect(&text);
            let undone = lowered("T", &sent).expect(&sent);
            assert_eq!(undone.text.as_deref(), Some(text.as_str()), "{sent}");
            assert_eq!(plain.body, undone.body, "{sent}");
        }
    }
    for text in [
        "if c:\n    return x\nreturn len(\"a\")",
        "if c:\n    return x\nreturn len('a\\nb')",
        "def when(d: Number) -> Text:\n    return \"today\"\nx1 = 1\nreturn len(when(x1))",
        "parts = split(t, \",\")\nreturn 0",
        "# \"total\"\nreturn 1",
    ] {
        let sent = text.replace('\n', "\\n");
        assert_eq!(
            lowered("N", &sent).expect(&sent).body,
            lowered("N", text).expect(text).body
        );
    }
    let text = r#"return "a\\nb" # comment\nreturn t"#;
    let kept = lowered("T", text).expect(text);
    assert_eq!(kept.text, None);
    assert_eq!(kept.body, lowered("T", r#"return "a\\nb""#).expect("plain").body);
}

#[test]
fn ac_synth_140_doubled_newlines_lower_to_the_plain_ir() {
    for (sent, plain) in [
        (
            r#"s = 'a\\nb'\nreturn s + \"a\\tb\""#,
            "s = 'a\\nb'\nreturn s + \"a\\tb\"",
        ),
        (r"a = 1\nreturn 'C:\\new'", "a = 1\nreturn 'C:\\new'"),
        (
            r#"s = "today"\nreturn "UNKNOWN\\nERROR""#,
            "s = \"today\"\nreturn \"UNKNOWN\\nERROR\"",
        ),
        (r#"s = "today"\nreturn f'{s}\\n'"#, "s = \"today\"\nreturn f'{s}\\n'"),
        (
            r#"s = "é\\n"\nreturn f"{s}\\n\\n""#,
            "s = \"é\\n\"\nreturn f\"{s}\\n\\n\"",
        ),
        (r"s = 'é\\n'\nreturn f'{s}\\n'", "s = 'é\\n'\nreturn f'{s}\\n'"),
        (r#"s = "x"\nreturn f"{'a\\nb'}""#, "s = \"x\"\nreturn f\"{'a\\nb'}\""),
        (r#"s = '\"\\n\u00e9'\nreturn s"#, "s = '\"\\né'\nreturn s"),
    ] {
        let expected = lowered("T", plain).expect(plain);
        let actual = lowered("T", sent).expect(sent);
        assert_eq!(actual.text.as_deref(), Some(plain), "{sent}");
        assert_eq!(actual.body, expected.body, "{sent}");
    }
    let sent = "s = \"a\\\\nb\"\nreturn s";
    assert_eq!(lowered("T", sent).expect(sent).text, None);
}

#[test]
fn ac_synth_140_a_backslash_in_the_goal_keeps_both_paths_ambiguous() {
    use serde_json::json;
    use velme_synth::{CheckItem, Example, Given};
    let source = r#"language: velme/0.4

goal T(t: Text) -> Text:
    plan: "Return a Text."
    check:
        - result != "a\u{5C}nb"
"#;
    let program = program(source);
    let id = goal_id(&program, "T");
    let mut request = build_request(&program, id, source).expect("request");
    let ir = Request {
        program: &program,
        goal: id,
        calls: &[],
        origin: Origin::Candidate,
    };
    request.examples = vec![Example {
        source: String::new(),
        args: vec![json!({"field": ["a\nb"]})],
        expected: json!("a\nb"),
        given: vec![Given {
            op: "read".into(),
            args: vec![],
            result: json!("a\nb"),
        }],
    }];
    let decoded = request.checks.pop().expect("Unicode check");
    request.checks = vec![CheckItem {
        source: r#"result == "a\nb""#.into(),
        ir: json!(null),
    }];
    for sent in [r#"s = "a\\nb"\nreturn s"#, r"s = 'a\\nb'\nreturn s"] {
        assert!(notation::lower(sent, &request, &ir).expect(sent).text.is_some());
        for location in ["input", "result", "given", "check", "Unicode check"] {
            let mut guarded = request.clone();
            let example = &mut guarded.examples[0];
            match location {
                "input" => example.args[0]["field"][0] = json!(r"a\nb"),
                "result" => example.expected = json!(r"a\nb"),
                "given" => example.given[0].result = json!(r"a\nb"),
                "Unicode check" => guarded.checks[0] = decoded.clone(),
                _ => guarded.checks[0].source = r#"result == "a\\nb""#.into(),
            }
            for result in [
                notation::lower(sent, &guarded, &ir),
                notation::lower_untyped(sent, &guarded, program.version()),
            ] {
                let err = result.expect_err(location);
                assert_eq!((err.rule.id(), err.text), ("notation-1", None), "{location}: {sent}");
            }
        }
    }
    request.examples[0].expected = json!(r"x\ny");
    let sent = r#"return \"x\\ny\""#;
    let actual = notation::lower(sent, &request, &ir).expect(sent);
    assert_eq!(actual.text.as_deref(), Some(r#"return "x\ny""#));
}

#[test]
fn ac_synth_140_escaped_lines_refuse_ambiguous_or_mixed_escapes() {
    for sent in [
        r#"s = "a\\nb"\nreturn 'a\nb'"#,
        r#"s = "a\tb"\nreturn 'a\\nb'"#,
        r#"s = "a\\nb"\nreturn 'a\"b'"#,
        r"s = 'a\\nb'\nreturn 'a\nb'",
        r"s = 'a\\nb'\u000areturn s",
        r"s = 'a\\nb'\nreturn 'a\\tb'",
        r"s = 'a\\nb'\nreturn 'a\\rb'",
        r"s = 'a\\nb'\nreturn 'a\\u0041'",
        r"s = 'a\\nb'\nreturn 'a\\\\b'",
        r#"s = "a\\nb"\n# \\n\nreturn s"#,
    ] {
        let err = lowered("T", sent).expect_err(sent);
        assert_eq!((err.rule.id(), err.text), ("notation-1", None), "{sent}");
    }
    for sent in [
        r#"s = "today"\nreturn "a\\t""#,
        r#"s = "today"\nreturn f"{s}\\t""#,
        r#"s = "today"\nreturn "a\\r""#,
        r#"s = "today"\nreturn f"{s}\\r""#,
        r#"s = "today"\nreturn "a\\u0041""#,
        r#"s = "today"\nreturn f"{s}\\u0041""#,
        r#"s = "today"\nreturn 'a\\"b'"#,
        r#"s = "today"\nreturn f"{s}\\\\b""#,
        r#"s = "today"\n\treturn s"#,
        r#"s = "today"\nreturn s\r"#,
        r#"s = "today"\n# \t\nreturn s"#,
        "s = \"today\"\n\\nreturn s",
        "s = \"today\"\r\\nreturn s",
    ] {
        let err = lowered("T", sent).expect_err(sent);
        assert_eq!((err.rule.id(), err.text), ("notation-1", None), "{sent}");
        assert!(err.hint.is_some(), "{sent}");
    }
}

#[test]
fn escaped_lines_report_later_places_in_the_plain_body() {
    let d = retried("N", r#"s = "é\n"\nif c:\n    return x ** 2\nreturn 0"#);
    let at = d.at.expect("place");
    assert_eq!((at.line, at.column), (3, 14));
    assert_eq!(d.quote, ["    return x ** 2"]);
    let d = retried("N", r#"a = 1\nreturn a + "2""#);
    let at = d.at.expect("place");
    assert_eq!((at.line, at.column), (2, 8));
    assert_eq!(d.quote, ["return a + \"2\""]);
}

#[test]
fn ac_synth_132_a_refusal_of_an_escaped_body_points_into_the_text_the_retry_prints() {
    // The mistake under the escaping is reported, at its line of the readable text.
    let sent = escaped("a = 1\nif c:\n    a = x ** \"2\"\nreturn a");
    let diagnostic = retried("N", &sent);
    assert!(diagnostic.message.contains("notation-7"), "{}", diagnostic.message);
    let at = diagnostic.at.expect("place");
    assert_eq!((at.line, at.column), (3, 11));
    assert_eq!(diagnostic.quote, ["    a = x ** \"2\""]);
    // A type mistake that validation finds has its place there too.
    let diagnostic = retried("N", &escaped("a = 1\nreturn a + \"2\""));
    let at = diagnostic.at.expect("place");
    assert_eq!((at.line, diagnostic.quote), (2, vec!["return a + \"2\"".to_owned()]));
    // The learner's build succeeds with nothing said.
    let (outcome, provider) = synthesized("N", &[&escaped("a = 1\nreturn a")]);
    assert!(matches!(outcome, Outcome::Built(_)));
    assert_eq!(provider.requests().len(), 1);
}

/// The best time of lowering `text`, with its list types when `typed`.
fn timed(text: &str, typed: bool) -> std::time::Duration {
    let request = build_request(&PROGRAM, goal_id(&PROGRAM, "N"), SOURCE).expect("request");
    let once = |_| {
        let start = std::time::Instant::now();
        let result = if typed {
            lowered("N", text)
        } else {
            notation::lower_untyped(text, &request, PROGRAM.version())
        };
        let took = start.elapsed();
        assert!(result.is_ok(), "{:?}", result.err());
        took
    };
    (0..7).map(once).min().expect("a run")
}

#[test]
fn ac_synth_134_long_chains_lower_in_linear_time() {
    type Case = (&'static str, usize, fn(usize) -> String);
    let cases: [Case; 6] = [
        ("rebinding", 600, |n| format!("{}return x", "x = x + 1\n".repeat(n))),
        ("%", 600, |n| format!("{}return x", "x = x % 3\n".repeat(n))),
        ("list +", 100, |n| {
            format!("{}return len(xs)", "xs = xs + [1]\n".repeat(n))
        }),
        ("max", 200, |n| format!("{}return x", "x = max(x * 2, y)\n".repeat(n))),
        ("branches", 125, |n| {
            format!("{}return x", "if c:\n    x = y\n    y = x + 1\n".repeat(n))
        }),
        ("shadowing", 300, |n| {
            format!("{}return x", "x = sum(x for x in xs if x > 1)\n".repeat(n))
        }),
    ];
    // Four times the text: linear takes 4 times as long and quadratic 16. Other tests share the machine, so one of a few
    // tries has to show it.
    for (name, n, text) in cases {
        let typed = name == "list +";
        let linear = |_| timed(&text(4 * n), typed) < timed(&text(n), typed).mul_f64(9.0);
        assert!(
            (0..6).any(linear),
            "{name}: {} takes over 9 times as long as {n}",
            4 * n
        );
    }
}

#[test]
fn ac_synth_134_every_form_keeps_the_limits() {
    // Nested as deep as a body may be, on a test thread's 2 MiB stack; deeper is `notation-12`.
    for (open, close) in [
        ("max(1, ", ")"),
        ("min(x, -", ")"),
        ("[1] + (", ")"),
        ("(1 + 1) % (", ")"),
        ("(", " + [2])"),
    ] {
        let nested = |n: usize| {
            let inner = if open.starts_with('[') || close.contains('[') {
                "[3]"
            } else {
                "1"
            };
            let value = format!("{}{inner}{}", open.repeat(n), close.repeat(n));
            if inner == "[3]" {
                format!("return len({value})")
            } else {
                format!("return {value}")
            }
        };
        let deepest = (1..=140).take_while(|n| lowered("N", &nested(*n)).is_ok()).count();
        assert!(deepest >= 20, "{open}: {deepest}");
        for n in deepest + 1..=140 {
            let rejected = lowered("N", &nested(n)).expect_err("deeper");
            assert_eq!(rejected.rule.id(), "notation-12", "{open}: {n}");
        }
    }
    // More nodes than a body may have.
    for line in [
        "xs = xs + [1]\n",
        "x = max(x * 2, y)\n",
        "x = x % 3 + 1\n",
        "if c:\n    x = y\n    y = x + 1\n",
    ] {
        let rejected = lowered("N", &format!("{}return x", line.repeat(2100))).expect_err("too many nodes");
        assert_eq!(rejected.rule.id(), "notation-12", "{line}");
    }
    // A body escaped twice is as long as it was sent.
    let long = escaped(&format!("{}return x", "# comment\n".repeat(6000)));
    assert_eq!(lowered("N", &long).expect_err("too long").rule.id(), "notation-12");
}

/// P14h review, finding 1: an escape the lexer can't place outside a Text is never undone.
#[test]
fn p14h_f1_an_escape_past_a_character_the_lexer_refuses_is_not_undone() {
    for (text, rule, quote) in [
        (r"return x ** 2 + 'a\nb'", "notation-7", r"return x ** 2 + 'a\nb'"),
        (r"return $ + 'a\nb'", "notation-1", r"return $ + 'a\nb'"),
        (r"return $ + 'C:\\new'", "notation-1", r"return $ + 'C:\\new'"),
        (r"a = 1\nreturn $ + 'a\nb'", "notation-1", r"a = 1\nreturn $ + 'a\nb'"),
    ] {
        let rejected = lowered("N", text).expect_err(text);
        assert_eq!((rejected.rule.id(), &rejected.text), (rule, &None), "{text}");
        let diagnostic = retried("N", text);
        assert_eq!(diagnostic.quote, [quote], "{text}");
    }
    let hint = lowered("N", r"return $ + 'a\nb'")
        .expect_err("character")
        .hint
        .expect("hint");
    assert!(hint.contains("or, if the body holds literal"), "{hint}");
    // Every escape stands before the mistake, outside a Text: undone, and the mistake is reported in the plain text.
    let rejected = lowered("N", r"a = 1\nreturn a + $").expect_err("character");
    assert_eq!(
        (rejected.rule.id(), rejected.text.as_deref().map(String::as_str)),
        ("notation-1", Some("a = 1\nreturn a + $"))
    );
}

/// Where `text` is refused, and by which rule.
fn refused(goal: &str, text: &str) -> (&'static str, (usize, usize)) {
    let rejected = lowered(goal, text).expect_err(text);
    (rejected.rule.id(), notation::locate(text, rejected.span.start))
}

/// Finding 2: a `def` whose block only assigns has no `return`, which parsing says before lowering looks at anything.
#[test]
fn p14h_f2_a_def_that_only_assigns_is_refused_while_parsing() {
    let f = "def f(n: Number) -> Number:";
    for (rest, place) in [
        ("\n    a = max(1, 2, 3)\nreturn 0", (1, 1)),
        ("\n    a = 1\nreturn )", (1, 1)),
        ("\n    if n > 1: n = 2\nreturn 0", (1, 1)),
        (" a = 1\nreturn 0", (1, 29)),
    ] {
        let text = format!("{f}{rest}");
        assert_eq!(refused("N", &text), ("notation-5", place), "{text}");
    }
}

/// `body` as goal `G` of a program that declares `types`: its result for `x`.
fn with_types(types: &str, body: &str, x: i64) -> Json {
    let source =
        format!("language: velme/0.4\n\n{types}\ngoal G(x: Number) -> Number:\n    plan: \"Return a number.\"\n");
    let program = program(&source);
    let id = goal_id(&program, "G");
    let request = build_request(&program, id, &source).expect("request");
    let ir = Request {
        program: &program,
        goal: id,
        calls: &[],
        origin: Origin::Candidate,
    };
    let lowered = notation::lower(body, &request, &ir).unwrap_or_else(|e| panic!("{source}{body}\n{e:?}"));
    let body = serde_json::to_value(&lowered.body).expect("body");
    let ir = validate_detailed(&request.assemble(&body).expect("assembly"), &ir)
        .unwrap_or_else(|e| panic!("{source}{body}\n{e:?}"));
    let x = decode_str(&x.to_string(), &velme_sema::hir::Type::Number, &program).expect("input");
    let (value, _) = interpret(&ir, vec![x], Limits::SYSTEM).expect("runs");
    from_json_str(&encode_value(&value).expect("encodes"), ReservedKeys::Reject).expect("JSON")
}

/// Finding 3: the functions of `%` and `//` call builtins, whatever the program or the body gives their names to.
#[test]
fn p14h_f3_a_program_name_never_reaches_the_operators_functions() {
    for name in ["floor", "to_text", "pow", "len", "length", "__v0"] {
        let types = format!("type {name}:\n    v: Number\n\ngoal Uses(r: {name}) -> Number:\n    plan: \"p\"\n");
        assert_eq!(with_types(&types, "return x % 2", -7), json!(1), "{name}");
        assert_eq!(with_types(&types, "return x // 2", -7), json!(-4), "{name}");
    }
    let domain = "type __v0 = Number where value >= 0\n";
    assert_eq!(with_types(domain, "return x % 2", 7), json!(1));
    // A `def` with a builtin's name is refused for that name, and for nothing the operators' functions do.
    for name in ["floor", "to_text", "pow"] {
        let body = format!("def {name}(n: Number) -> Number:\n    return 100\nreturn x % 2 + x // 2");
        assert_eq!(found("N", &body), ["names-16"], "{name}");
    }
}

/// Finding 3, the names in scope: a record type reachable from the goal is in its request too.
#[test]
fn p14h_f3_a_type_of_the_request_never_reaches_the_operators_functions() {
    for name in ["floor", "to_text", "pow", "__v0", "__v1"] {
        let source = format!(
            "language: velme/0.4\n\ntype {name}:\n    v: Number\n\ngoal G(x: Number, r: {name}) -> Number:\n    plan: \"p\"\n"
        );
        let program = program(&source);
        let id = goal_id(&program, "G");
        let request = build_request(&program, id, &source).expect("request");
        assert!(request.types.iter().any(|t| t.name == name));
        let ir = Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        };
        for text in ["return x % 2", "return x // 2 + r.v", "x = x + 1\nreturn x % 2"] {
            let lowered = notation::lower(text, &request, &ir).unwrap_or_else(|e| panic!("{name}: {text}: {e:?}"));
            let body = serde_json::to_value(&lowered.body).expect("body");
            let checked = validate_detailed(&request.assemble(&body).expect("assembly"), &ir);
            assert!(checked.is_ok(), "{name}: {text}: {checked:?}");
        }
    }
}

/// Finding 6: only a name lowering made is shown as what the author wrote.
#[test]
fn p14h_f6_a_name_the_author_wrote_is_shown_as_written() {
    for (goal, text, shown) in [
        ("N", "x = x + 1\nreturn a__v0", "`a__v0`"),
        (
            "P",
            "x = x + 1\np = Pair(left=x, right=xs)\nreturn Pair(left=p.__v0, right=xs)",
            "`__v0`",
        ),
        ("P", "x = x + 1\nreturn Pair(left=x, right=xs, __v0=1)", "`__v0`"),
        ("N", "x = x + 1\nreturn __v0(x)", "`__v0`"),
        ("N", "x = x + 1\nreturn len(f\"{__v0(x)}\")", "`__v0`"),
    ] {
        let diagnostic = retried(goal, text);
        assert!(diagnostic.message.contains(shown), "{text}\n{}", diagnostic.message);
    }
    // A name lowering made is still shown as the author's.
    let diagnostic = retried("N", "x = t\nreturn len(x) + max(x, 1) + __v0(1)");
    assert!(!diagnostic.message.contains("__v1"), "{}", diagnostic.message);
}

/// The rules validation finds in `text`, in order.
fn found(goal: &str, text: &str) -> Vec<&'static str> {
    let id = goal_id(&PROGRAM, goal);
    let request = build_request(&PROGRAM, id, SOURCE).expect("request");
    let ir = Request {
        program: &PROGRAM,
        goal: id,
        calls: &[],
        origin: Origin::Candidate,
    };
    let body = serde_json::to_value(lowered(goal, text).expect(text).body).expect("body");
    let findings = validate_detailed(&request.assemble(&body).expect("assembly"), &ir).expect_err(text);
    findings.iter().map(|finding| finding.rule).collect()
}

/// Finding 7: a wrong item in a joined list is that item's mistake alone.
#[test]
fn p14h_f7_a_wrong_item_of_a_joined_list_is_the_only_finding() {
    for (text, rules) in [
        ("return [1] + [1, \"a\"]", vec!["types-11"]),
        ("return [1, \"a\"] + [1]", vec!["types-11"]),
        ("return xs + [1, \"a\"] + ys", vec!["types-11"]),
        ("a = [1, \"a\"]\nreturn a + xs", vec!["types-11"]),
        ("return xs + [nope]", vec!["names-8"]),
        ("return [nope] + xs", vec!["names-8"]),
        ("return [] + [nope]", vec!["names-8"]),
        ("return xs + [i * t for i in xs]", vec!["types-15"]),
        ("return xs + [nope for i in xs]", vec!["names-8"]),
    ] {
        assert_eq!(found("L", text), rules, "{text}");
    }
    assert_eq!(found("N", "return len([1] + [1, \"a\"])"), ["types-11"]);
}

/// Finding 8: an `if` that assigns is lowered in text order, and a condition that is no Boolean is said once, where it is.
#[test]
fn p14h_f8_an_assigning_if_reports_in_text_order_and_once() {
    let f = "def f(n: Number) -> Number:\n    return n\n";
    for (text, expected) in [
        (
            "if max(1, 2, 3) > 0:\n    f = 1\nelse:\n    f = 2\nreturn 0",
            ("notation-10", (3, 4)),
        ),
        (
            "if max(1, 2, 3) > 0:\n    a = 1\n    f = 1\nelse:\n    a = 1\n    f = 2\nreturn 0",
            ("notation-10", (3, 4)),
        ),
        (
            "if c:\n    a = max(1, 2, 3)\n    f = 1\nelse:\n    a = 1\n    f = 2\nreturn 0",
            ("notation-10", (4, 9)),
        ),
        (
            "if c:\n    f = max(1, 2, 3)\nelse:\n    f = 2\nreturn 0",
            ("notation-6", (4, 5)),
        ),
    ] {
        assert_eq!(refused("N", &format!("{f}{text}")), expected, "{text}");
    }
    let (_, provider) = synthesized(
        "N",
        &[
            "if 1:\n    a = 1\n    b = 2\nelse:\n    a = 3\n    b = 4\nreturn a + b",
            "return 1",
        ],
    );
    let diagnostics = &provider.requests()[1].attempts[0].diagnostics;
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    let at = diagnostics[0].at.as_ref().expect("place");
    assert_eq!((at.line, at.column), (1, 4));
    assert_eq!(diagnostics[0].quote, ["if 1:"]);
}

/// Finding 5: list joins behind and among many other bindings.
#[test]
fn p14h_f5_joins_among_many_bindings_lower_in_linear_time() {
    let text = |n: usize| {
        format!(
            "{}{}return len(xs)",
            "a = 1\n".repeat(10 * n),
            "xs = xs + xs\n".repeat(n)
        )
    };
    // Six times the text: linear is 6 times as long, and this was about 37.
    let linear = |_| timed(&text(300), true) < timed(&text(50), true).mul_f64(14.0);
    assert!((0..6).any(linear), "3300 bindings take over 14 times as long as 550");
}

/// The rules and places of what the first retry after `text` says.
fn told(goal: &str, text: &str) -> Vec<(String, (usize, usize))> {
    let (_, provider) = synthesized(goal, &[text, "return 1"]);
    let diagnostics = &provider.requests()[1].attempts[0].diagnostics;
    let place = |d: &velme_synth::AttemptDiagnostic| d.at.as_ref().map_or((0, 0), |at| (at.line, at.column));
    diagnostics.iter().map(|d| (d.message.clone(), place(d))).collect()
}

/// Round 2, finding 1: a comprehension with a fault in it still has the items the validator will read, so a join with
/// a list of another type stays the author's `+`, never an `if` nobody wrote.
#[test]
fn p14h_r2_f1_a_known_mismatch_beside_a_fault_stays_an_add() {
    for (goal, text, rules) in [
        (
            "N",
            "return len([i * t for i in xs] + t.split(\",\"))",
            vec!["types-15", "types-15", "types-26"],
        ),
        (
            "N",
            "return len([i * t for i in xs] + [\"b\"])",
            vec!["types-15", "types-11"],
        ),
        (
            "N",
            "b = t * 2\nreturn len([b for i in xs] + t.split(\",\"))",
            vec!["types-15", "types-15", "types-26"],
        ),
        (
            "N",
            "return len([t * 2] + t.split(\",\"))",
            vec!["types-15", "types-11"],
        ),
        ("N", "return len([i * t for i in xs] + xs)", vec!["types-15"]),
        (
            "Words",
            "return [i * t for i in xs] + [\"b\"]",
            vec!["types-15", "types-15", "types-2"],
        ),
    ] {
        let mut found = found(goal, text);
        found.sort_unstable();
        let mut rules = rules;
        rules.sort_unstable();
        assert_eq!(found, rules, "{text}");
    }
}

/// Round 2, finding 2: two faults that begin at one place and end at two are both said.
#[test]
fn p14h_r2_f2_an_outer_fault_that_starts_with_an_inner_one_is_said() {
    for (goal, text, count) in [
        ("B", "return max(t, t) > \"x\"", 2),
        ("N", "return len([\n    1\n    - t\n    - t\n])", 2),
    ] {
        let told = told(goal, text);
        assert_eq!(told.len(), count, "{text}\n{told:?}");
        assert!(told.iter().all(|(_, at)| *at == told[0].1), "{text}\n{told:?}");
    }
}

/// Round 2, finding 3: the type a join gives a list of unknown items reaches it through names, other joins and lists.
#[test]
fn p14h_r2_f3_an_unknown_item_is_the_only_finding_however_its_list_is_reached() {
    // `x.v`, a field of a Number, has no type (`types-13`); a wrong name would hide every finding about types.
    for (goal, text) in [
        ("L", "a = [x.v]\nreturn a + xs"),
        ("L", "a = [x.v]\nreturn xs + a"),
        ("L", "a = [x.v]\nb = a\nc = b + [y.v]\nreturn c + xs"),
        ("N", "a = [x.v]\nreturn len(a + a + xs)"),
        ("N", "return len(([x.v] + [y.v]) + xs)"),
        ("N", "return len(xs + ([x.v] + [y.v]))"),
        ("N", "return len([[x.v]] + [[1]])"),
        ("N", "return len([[1]] + [[x.v]])"),
        ("N", "return len([[x.v] for i in xs] + [[1]])"),
        ("N", "return len([i for i in [x.v] if c] + xs)"),
        ("N", "a = [x.v] if c else [y.v]\nreturn len(a + xs)"),
        ("Nested", "a = [[rows.v]]\nreturn a + rows"),
    ] {
        let found = found(goal, text);
        assert!(found.iter().all(|rule| *rule == "types-13"), "{text}: {found:?}");
    }
    // Many names between the list and its join.
    let mut body = "a = [x.v]\n".to_owned();
    for _ in 0..1000 {
        body.push_str("a = a\n");
    }
    assert_eq!(found("N", &format!("{body}return len(a + xs)")), ["types-13"]);
}

/// Round 2, finding 4: only a name of lowering's own is shown as the author's, never a Text or a record's field.
#[test]
fn p14h_r2_f4_a_text_or_field_spelled_like_an_added_name_is_shown_as_it_is() {
    let source = "language: velme/0.4

type Tag = Text one of \"no\", \"ok\"

type Rec:
    __v0: Number
    a: Number

goal B(x: Number, tag: Tag) -> Boolean:
    plan: \"p\"

goal R(x: Number) -> Rec:
    plan: \"p\"
";
    let program = program(source);
    for (goal, text, shown) in [
        (
            "B",
            "x = x + 1\nreturn tag == \"__v0\"",
            "`\"__v0\"` isn't a valid `Tag`",
        ),
        (
            "B",
            "return x % 2 == 0 and tag == \"__v0\"",
            "`\"__v0\"` isn't a valid `Tag`",
        ),
        ("R", "x = x + 1\nreturn Rec(a=x)", "needs the fields `__v0`"),
        ("R", "return Rec(a=x % 2)", "needs the fields `__v0`"),
    ] {
        let (_, provider) = synthesized_in(source, &program, goal, &[text, "return 1"]);
        let diagnostics = &provider.requests()[1].attempts[0].diagnostics;
        assert!(
            diagnostics.iter().any(|d| d.message.contains(shown)),
            "{text}\n{diagnostics:?}"
        );
    }
}

/// Round 2, finding 5: a line break the lexer has passed is read, and an f-string's expressions are code.
#[test]
fn p14h_r2_f5_escapes_before_the_mistake_or_in_an_expression_are_undone() {
    for (text, undone) in [
        (r"return (\n    $)", "return (\n    $)"),
        (r"a = 1\n# note\n$", "a = 1\n# note\n$"),
        (r"a = 1\n\n$", "a = 1\n\n$"),
    ] {
        let rejected = lowered("N", text).expect_err(text);
        assert_eq!(
            (rejected.rule.id(), rejected.text.as_deref().map(String::as_str)),
            ("notation-1", Some(undone)),
            "{text}"
        );
    }
    for plain in [
        "a = 1\nreturn f'{t.replace(\"\\n\", \" \")}'",
        "return f'{t.replace(\"a\", \"b\")}'",
        "return f'é {t.replace(\"a\", \"b\")} b'",
    ] {
        let sent = escaped(plain);
        let lowered_sent = lowered("T", &sent).unwrap_or_else(|e| panic!("{sent}: {e:?}"));
        assert_eq!(lowered_sent.text.as_deref(), Some(plain));
        assert_eq!(lowered_sent.body, lowered("T", plain).expect("plain").body);
    }
    // The f-string's own text still keeps the body as sent, and so does an escape the lexer never reaches.
    for text in [
        r#"return f'a\n{t.replace(\"a\", \"b\")}'"#,
        r#"return f'{t.replace(\"a\", \"b\")}\n'"#,
        r"# a\tb",
        r"return $\n",
    ] {
        let rejected = lowered("T", text).expect_err(text);
        assert_eq!(rejected.text, None, "{text}");
    }
}

// D-388. Keep the validator independent of all the inference pass's proofs (INV-1).
fn raw(goal: &str, text: &str) -> (velme_ir::Node, Request<'static>) {
    let id = goal_id(&PROGRAM, goal);
    let request = build_request(&PROGRAM, id, SOURCE).expect("request");
    let ir = Request {
        program: &PROGRAM,
        goal: id,
        calls: &[],
        origin: Origin::Candidate,
    };
    let mut body = notation::lower_untyped(text, &request, PROGRAM.version())
        .expect("raw")
        .body;
    velme_ir::infer_list_types(&mut body, &ir);
    (body, ir)
}

#[test]
fn a_test_in_ir_never_authorizes_a_bare_read() {
    let text = "if x is None: return 0\nreturn x.score";
    let (body, ir) = raw("Orders", text);
    let request = build_request(&PROGRAM, ir.goal, SOURCE).expect("request");
    let assembled = request
        .assemble(&serde_json::to_value(body).expect("json"))
        .expect("assembly");
    assert_eq!(
        validate_detailed(&assembled, &ir).expect_err("bare field")[0].rule,
        "types-12"
    );
    valid("Orders", text);
}

// AC-SYNTH-136: every golden and sampled recorded body. The golden tests compare canonical
// bodies directly. These neutral examples pin the serialized body from grammar 6 (75e12375).
#[test]
fn ac_synth_136_accepted_reads_keep_their_bytes() {
    #[derive(serde::Deserialize)]
    struct Sample {
        goal: String,
        text: String,
        blake3: String,
    }

    let samples: Vec<Sample> = serde_json::from_str(include_str!("notation/grammar6.json")).expect("grammar 6 bodies");
    assert_eq!(samples.len(), 24);
    for Sample { goal, text, blake3 } in samples {
        valid(&goal, &text);
        let body = lowered(&goal, &text).expect(&text).body;
        let bytes = serde_json::to_vec(&body).expect("bytes");
        assert_eq!(blake3::hash(&bytes).to_hex().as_str(), blake3, "{text}");
    }

    for (goal, text) in [
        ("Rates", "if x is None: return 1\nreturn unwrap_or(x, 2)"),
        ("Rates", "if x is None: return 1\nreturn 2 if x is None else 0"),
        ("Rates", "if x is None: return 1\nreturn 2 if x == 3 else 0"),
        (
            "Rates",
            "def f(n: Number | None) -> Number:\n    return unwrap_or(n, 2)\nif x is None: return 1\nreturn f(x)",
        ),
        ("Maybe", "return None if x is None else x"),
        (
            "Orders",
            "n = min([3])\nif n is None: return 0\na = Order(score=1, n=n, name=\"\")\nreturn a.score",
        ),
        ("Rates", "if x is None: return 1\nreturn len([x, y])"),
        (
            "Rates",
            "if x is None: return 1\nreturn len([a for a in [x] if a is not None])",
        ),
    ] {
        valid(goal, text);
        let (original, _) = raw(goal, text);
        assert_eq!(
            serde_json::to_vec(&original).expect("bytes"),
            serde_json::to_vec(&lowered(goal, text).expect(text).body).expect("bytes"),
            "{text}"
        );
    }
}

#[test]
fn inserted_nodes_cover_just_the_read() {
    let text = "return 0 if x is None else x";
    let lower = lowered("Rates", text).expect("lower");
    for suffix in [
        "",
        "/of",
        "/default",
        "/default/args/0",
        "/default/args/1",
        "/default/args/1/args/0",
    ] {
        assert_eq!(
            lower.spans.exact(&format!("/body/else{suffix}")),
            Some(notation::Span {
                start: text.len() - 1,
                end: text.len()
            }),
            "{suffix}"
        );
    }
}

// AC-SYNTH-135 with the positive corpus, inserted-node spans and caps below.
#[test]
fn ac_synth_135_narrowing_requires_proof_of_this_read() {
    for (goal, text) in [
        ("Rates", "a = x + 1\nreturn 0 if x is None else a"),
        ("Rates", "return x + 1 if x is None else 0"),
        ("Rates", "return 2 if x is not None or x > 0 else 1"),
        ("Rates", "if x is None: return 0\nx = y\nreturn x + 1"),
        ("Rates", "if x is None: return 0\nif s > 0:\n    x = y\nreturn x + 1"),
        ("Rates", "if x is None: return 0\nreturn sum(x + 1 for x in [y])"),
        (
            "Rates",
            "def f(n: Number) -> Number:\n    return x + n\nif x is None: return 0\nreturn f(1)",
        ),
        ("Rates", "return 1 if min([s]) is None else min([s]) + 2"),
        ("Rates", "return 0 if x != 3 else x + 1"),
        ("Rates", "return x + 1 if x is not None or s == 200 else 0"),
        ("Rates", "return 1 if x > 0 and x is not None else 0"),
        ("Rates", "if x is None: return 0\nreturn x + \"bad\""),
        (
            "Rates",
            "if x is None: return 0\nreturn unwrap_or(reduce(lambda a, b: a + b, [1], x), 0)",
        ),
        ("Grades", "return a if x is None else x"),
    ] {
        unchanged_refusal(goal, text);
    }

    fn unchanged_refusal(goal: &str, text: &str) {
        let (original, ir) = raw(goal, text);
        let body = lowered(goal, text).expect(text).body;
        assert_eq!(body, original, "{text}");
        let request = build_request(&PROGRAM, ir.goal, SOURCE).expect("request");
        let diagnostics = |lowered: notation::Lowered| {
            let assembled = request
                .assemble(&serde_json::to_value(lowered.body).expect("json"))
                .expect("assembly");
            validate_detailed(&assembled, &ir)
                .expect_err(text)
                .into_iter()
                .map(|finding| (finding.rule, lowered.spans.at(&finding.path).expect("place").start))
                .collect::<Vec<_>>()
        };
        let mut before = notation::lower_untyped(text, &request, PROGRAM.version()).expect(text);
        before.body = original;
        assert_eq!(
            diagnostics(lowered(goal, text).expect(text)),
            diagnostics(before),
            "{text}"
        );
    }
    let scores = "[x for x in xs if x is not None]";
    let ages = "[y for y in a if y is not None]";
    let choice = format!("{scores} if len(xs) > 0 else {ages}");
    for text in [
        format!("return {choice}"),
        format!("s = {scores}\nb = {ages}\nreturn s if len(xs) > 0 else b"),
        format!("s = {choice}\nreturn s"),
        format!("return {scores} if len(xs) > 0 else [1]"),
        format!("s = {scores} if len(xs) > 0 else [1]\nreturn s"),
        format!("s = [1] if len(xs) > 0 else {scores}\nreturn s"),
        format!("return sorted(({scores} if len(xs) > 0 else [1]), key=lambda x: 1)"),
        format!("return sorted(({choice}), key=lambda x: 1)"),
        format!("return ({choice})[:1]"),
        format!("b = [1]\ns = {scores} if len(xs) > 0 else b\nreturn s"),
        format!("b = [1]\ns = {scores} + b\nreturn s"),
        format!("return {scores} + [1]"),
    ] {
        unchanged_refusal("Ages", &text);
    }
    unchanged_refusal("Groups", &format!("return Group(ages={choice})"));

    // A local signature checks base types (R-SYNTH-69), for plain and tested arguments alike.
    for text in [
        "def f(s: Score) -> Number:\n    return s + 1\nreturn f(a)",
        "def f(s: Score) -> Number:\n    return s + 1\nif x is None: return 0\nreturn f(x)",
        "def f(v: Age | None) -> Score:\n    if v is None: return 0\n    return v\nreturn f(x)",
    ] {
        valid("Amount", text);
    }
    for text in [
        format!("def f(v: list[Age]) -> list[Age]:\n    return v\nreturn f({choice})"),
        format!("def f(v: Number) -> list[Age]:\n    return {choice}\nreturn f(1)"),
        format!("def f(v: list[list[Age]]) -> list[Age]:\n    return []\nreturn f([{choice}])"),
        format!("def f(v: dict[Number, list[Age]]) -> list[Age]:\n    return []\nreturn f({{1: {choice}}})"),
        format!("b = [1]\ns = {ages} if len(xs) > 0 else b\nreturn s"),
        format!("b = [1]\ns = {ages} + b\nreturn s"),
        format!("def f(v: list[Age]) -> list[Age]:\n    return v\nreturn f({ages})"),
        "def f(v: list[Age | None]) -> list[Age]:\n    return [y for y in v if y is not None]\nreturn f(a)".to_owned(),
    ] {
        valid("Ages", &text);
    }

    // The list join still lowers as in grammar 6. Only its item unwrap must be absent.
    for text in [
        format!("return {scores} + {ages}"),
        format!("s = {scores} + [1]\nreturn s"),
        format!("s = [1] + {scores}\nreturn s"),
    ] {
        let (mut body, ir) = raw("Ages", &text);
        let inferred = velme_ir::infer_types(&mut body, &ir, []);
        assert!(matches!(inferred.rewrites.as_slice(), [velme_ir::Rewrite::Join(_)]));
        assert!(!found("Ages", &text).is_empty());
    }

    assert_eq!(
        found(
            "Orders",
            "a = [o for o in [x] if o is not None and o.n is not None]\nreturn sum(o.n + 1 for o in a)"
        ),
        ["types-15"]
    );
    assert_eq!(
        found("Rates", "if x is None: return 0\nreturn x + missing"),
        ["names-8"]
    );
}

#[test]
fn narrowing_caps_include_the_unreachable_nodes() {
    let list = |n| {
        format!(
            "if xs is None: return []\nx = min(xs)\nif x is None: return []\nreturn [{}]",
            vec!["x"; n].join(",")
        )
    };
    assert!(lowered("Numbers", &list(1663)).is_ok());
    assert_eq!(
        lowered("Numbers", &list(1666)).expect_err("cap").rule.id(),
        "notation-12"
    );
    for n in [64, 128] {
        let tests = format!("{}return x", "if x is None: return 0\n".repeat(n));
        let and = format!("return x if {} else 1", vec!["x is not None"; n].join(" and "));
        for text in [tests, and] {
            if n == 64 {
                lowered("Rates", &text).expect("within caps");
            } else {
                assert_eq!(lowered("Rates", &text).expect_err("depth cap").rule.id(), "notation-12");
            }
        }
    }
    let arms = "elif x > 0:\n    a = x\n    b = x + 2\n".repeat(90);
    lowered(
        "Rates",
        &format!("if x is None:\n    a = 1\n    b = 2\n{arms}else:\n    a = x\n    b = x\nreturn a + b"),
    )
    .expect("long chain");
}

#[test]
fn present_reads_in_records_dicts_and_defaults() {
    let pair = "if x is None: return Pair(left=0, right=[])\nreturn Pair(left=x, right=[x])";
    assert_eq!(
        run("Pairs", pair, &json!([3])).expect("runs"),
        json!({"left":3,"right":[3]})
    );
    for text in [
        "if x is None: return 0\nreturn unwrap_or(y, x)",
        "def f(m: dict[Number, Number]) -> Number:\n    return sum(m.values())\nreturn 0 if x is None else f({1: x})",
        "def f(m: dict[Number, Number]) -> Number:\n    return sum(m.values())\nreturn 0 if x is None else f({k: x for k in [1]})",
        "if x is None: return 0\nreturn sum([x for k in [1]])",
        "if x is None: return 0\nreturn x if [x] == [s] else x",
    ] {
        for x in [json!(null), json!(3)] {
            let output = run("Rates", text, &json!([x, null, 4])).expect("runs");
            assert!(same(&output, &json!(x.as_i64().unwrap_or(0))), "{text}");
        }
    }
}
