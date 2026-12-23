//! Checks that tested nothing on the cases a goal ran on (`language/13` R-CHK-18), and what their notices say
//! (`tooling/40` R-CLI-41).
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use velme_check::{GoalChecks, Invocation, NoticeSource, WeakCheck};
use velme_ir::decode_str;
use velme_test_support::{goal_id, program};

/// `[xs, rows, n]` of one case; the result is always `[]`.
type Case = [&'static str; 3];

/// No list has an element.
const EMPTY: Case = ["[]", "[]", "0"];
/// `xs` has one, `rows` doesn't.
const NUMBERS: Case = ["[1]", "[]", "0"];
/// A row whose own list is empty.
const HOLLOW: Case = ["[]", r#"[{"n": 1, "items": []}]"#, "0"];
/// A row whose own list has an element.
const FULL: Case = ["[]", r#"[{"n": 1, "items": [2]}]"#, "0"];
const BIG: Case = ["[]", "[]", "99"];

fn source(check: &str) -> String {
    format!(
        "language: velme/0.5

type Row:
    n: Number
    items: List<Number>

goal G(xs: List<Number>, rows: List<Row>, n: Number) -> List<Number>:
    plan: \"Anything.\"
    check:
        - {check}
"
    )
}

/// The weak checks of `source`'s goal `G` after `cases`, every check holding on each.
fn weak_in(source: &str, cases: &[Case]) -> Vec<WeakCheck> {
    looked_at(source, cases).expect("the checks were looked at")
}

/// [`weak_in`], or `None` if the checks weren't looked at.
fn looked_at(source: &str, cases: &[Case]) -> Option<Vec<WeakCheck>> {
    let program = program(source);
    let id = goal_id(&program, "G");
    let goal = &program.goals[id.0];
    let checks = GoalChecks::new(&program, id, source).expect("the checks lower");
    let mut strength = checks.strength();
    for case in cases {
        let decode = |text: &str, ty| decode_str(text, ty, &program).expect("decodes");
        let invocation = Invocation {
            inputs: goal.params.iter().zip(case).map(|(p, t)| decode(t, &p.ty)).collect(),
            bindings: Vec::new(),
            result: decode("[]", &goal.output),
            fuel: 7,
            memory: 11,
        };
        // Watching changes neither what the checks find nor what they spend (INV-3, R-CHK-08).
        let watched = checks.run_watching(&invocation, &mut strength);
        assert_eq!(watched, checks.run_measured(&invocation));
        let failures = watched.0.expect("the checks run").failures();
        assert!(failures.is_empty(), "{failures:?}");
    }
    checks.weak(&strength, cases.len() as u64)
}

/// [`weak_in`] a goal with the one item `check`: each entry's kind and the text it points at.
fn weak(check: &str, cases: &[Case]) -> Vec<(&'static str, String)> {
    let source = source(check);
    weak_in(&source, cases)
        .iter()
        .map(|w| (w.kind.as_str(), source[w.span.start..w.span.end].to_owned()))
        .collect()
}

/// The notices of a goal with the one item `check`.
fn notices(check: &str, cases: &[Case]) -> Vec<String> {
    let source = source(check);
    // P12 gate F5: one reading of the source serves every notice.
    let shared = NoticeSource::new(&source);
    weak_in(&source, cases)
        .iter()
        .map(|w| w.notice("G", &shared, &str::to_owned))
        .collect()
}

const CONDITION: &str = "condition_never_true";
const LIST: &str = "list_always_empty";

/// Each form is weak until one case tests it, and one is enough (AC-CHK-22).
#[test]
fn ac_chk_22_each_form_is_weak_until_one_case_tests_it() {
    // The check, the cases that leave it untested, one that tests it, and why it was weak.
    let table: [(&str, &[Case], Case, &str); 10] = [
        ("if n > 9 then result is empty", &[EMPTY, NUMBERS], BIG, CONDITION),
        ("every x in xs has x > 0", &[EMPTY, BIG], NUMBERS, LIST),
        ("not (some x in xs has x < 0)", &[EMPTY, BIG], NUMBERS, LIST),
        // Nested: the outer list or condition alone isn't enough.
        (
            "every r in rows has every i in r.items has i > 0",
            &[EMPTY, HOLLOW],
            FULL,
            LIST,
        ),
        (
            "every r in rows has if r.items is not empty then r.n > 0",
            &[EMPTY, HOLLOW],
            FULL,
            CONDITION,
        ),
        (
            "if rows is not empty then every x in xs has x > 0",
            &[NUMBERS, FULL],
            ["[1]", r#"[{"n": 1, "items": []}]"#, "0"],
            LIST,
        ),
        (
            "if n > 9 then if xs is not empty then n > 10",
            &[NUMBERS, BIG],
            ["[1]", "[]", "99"],
            CONDITION,
        ),
        (
            "every r in rows has not (some i in r.items has i < 0)",
            &[EMPTY, HOLLOW],
            FULL,
            LIST,
        ),
        // `and` below the top level: either side is enough, and the first one names the reason.
        (
            "if n >= 0 then (every x in xs has x > 0) and (if n > 9 then result is empty)",
            &[EMPTY],
            BIG,
            LIST,
        ),
        (
            "if n >= 0 then (if n > 9 then result is empty) and (every x in xs has x > 0)",
            &[EMPTY],
            NUMBERS,
            CONDITION,
        ),
    ];
    for (check, untested, tests, kind) in table {
        assert_eq!(weak(check, untested), [(kind, check.to_owned())], "{check}");
        let cases: Vec<Case> = untested.iter().copied().chain([tests]).collect();
        assert_eq!(weak(check, &cases), [], "{check}");
    }
}

/// The parts of a top-level `and`, parenthesised or not, are judged one by one and listed as written (AC-CHK-23).
#[test]
fn ac_chk_23_each_part_of_a_top_level_and_is_judged_on_its_own() {
    let check = "result is empty and ((every x in xs has x > 0) and (if n > 9 then n > 10)) and n >= 0";
    let (every, implication) = ("every x in xs has x > 0", "if n > 9 then n > 10");
    let texts = |cases: &[Case]| -> Vec<String> {
        weak(check, cases)
            .into_iter()
            .map(|(_, text)| text.trim_matches(['(', ')']).to_owned())
            .collect()
    };
    assert_eq!(texts(&[EMPTY]), [every, implication]);
    assert_eq!(texts(&[NUMBERS]), [implication]);
    assert_eq!(texts(&[EMPTY, BIG]), [every]);
    assert_eq!(texts(&[NUMBERS, BIG]), [""; 0]);
}

/// Every other form is tested by being evaluated, whatever it holds inside, and with no completed case nothing is weak
/// (AC-CHK-24).
#[test]
fn ac_chk_24_other_forms_and_a_goal_with_no_completed_case_are_not_weak() {
    for check in [
        "n <= 9 or result is empty",
        "xs is empty or (every x in xs has x > 0)",
        "not (every x in xs has x > 0) or xs is empty",
        "not (if n >= 0 then n > 9)",
        "result == xs",
        "result.length == 0",
    ] {
        assert_eq!(weak(check, &[EMPTY]), [], "{check}");
    }
    // Not looked at is not the same as nothing weak (P12b review M1).
    assert_eq!(looked_at(&source("every x in xs has x > 0"), &[]), None);
}

/// A goal with neither a check nor an example is reported at its name; either one is enough to leave it out (R-CLI-41).
#[test]
fn a_goal_with_no_check_or_example_is_reported_at_its_name() {
    let source = |more: &str| {
        format!(
            "language: velme/0.5\n\ngoal G(xs: List<Number>) -> List<Number>:\n    plan: \"Anything, as goal G says.\"\n{more}"
        )
    };
    let bare = source("");
    for cases in [&[EMPTY][..], &[]] {
        let found = weak_in(&bare, cases);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind.as_str(), "no_check_or_example");
        assert_eq!(found[0].span.start, bare.find("G(xs").expect("the name"));
        assert_eq!(found[0].span.end, found[0].span.start + 1);
        assert_eq!(
            found[0].notice("G", &NoticeSource::new(&bare), &str::to_owned),
            "G has no check or example, so nothing says which answers are right. Add an example."
        );
    }
    for more in [
        "    check:\n        - result is empty\n",
        "    examples:\n        - G([1]) == []\n",
    ] {
        assert_eq!(weak_in(&source(more), &[EMPTY]), []);
    }
}

/// A notice claims "all N cases" only for what every case evaluated; what is nested is named, and only said to have been
/// so whenever it was reached (R-CLI-41).
#[test]
fn a_notice_says_what_was_never_tested_and_why() {
    assert_eq!(
        notices("every x in xs has x > 0", &[EMPTY, BIG]),
        [
            "G: this check wasn't tested by any case: `every x in xs has x > 0` (line 10). The list was empty in all 2 cases. \
             Add an example where it isn't."
        ]
    );
    assert_eq!(
        notices("if n > 9 then result is empty", &[EMPTY]),
        [
            "G: this check wasn't tested by any case: `if n > 9 then result is empty` (line 10). The condition was false in the \
             only case. Add an example where it is true. If it should never be true, check that directly, without `if`."
        ]
    );
    assert_eq!(
        notices("every r in rows has every i in r.items has i > 0", &[EMPTY, HOLLOW]),
        [
            "G: this check wasn't tested by any case: `every r in rows has every i in r.items has i > 0` (line 10). The list \
             `r.items` inside it was empty every time the check reached it. Add an example where it isn't."
        ]
    );
    assert_eq!(
        notices("every r in rows has if r.n > 1 then r.items is empty", &[EMPTY, HOLLOW]),
        [
            "G: this check wasn't tested by any case: `every r in rows has if r.n > 1 then r.items is empty` (line 10). The \
             condition `r.n > 1` inside it was false every time the check reached it. Add an example where it is true. \
             If it should never be true, check that directly, without `if`."
        ]
    );
}

/// Two notices from one reading of the source quote their own part and line, whichever is asked for first (P12 gate F5).
#[test]
fn notices_from_one_source_dont_depend_on_each_other() {
    let source = source("(every x in xs has # é\n            x > 0)\n        - if n > 9 then \"# é\" == \"\"");
    let found = weak_in(&source, &[EMPTY]);
    let shared = NoticeSource::new(&source);
    let notice = |at: usize, source: &NoticeSource| found[at].notice("G", source, &str::to_owned);
    let alone: Vec<_> = (0..found.len())
        .map(|at| notice(at, &NoticeSource::new(&source)))
        .collect();
    assert!(
        alone[0].contains("`(every x in xs has x > 0)` (line 10)"),
        "{}",
        alone[0]
    );
    assert!(
        alone[1].contains("`if n > 9 then \"# é\" == \"\"` (line 12)"),
        "{}",
        alone[1]
    );
    assert_eq!(
        [notice(1, &shared), notice(0, &shared)],
        [alone[1].clone(), alone[0].clone()]
    );
}

/// A quoted check stays on one line and is cut like a long text value, after it is masked: a cut never leaves the start of
/// a credential (R-CLI-17, R-CLI-41).
#[test]
fn a_long_check_is_masked_then_cut_onto_one_line() {
    let long = format!(
        "if (n > 9 and\n            n > 10) then \"{}SECRETSECRET\" == \"\"",
        "a".repeat(35)
    );
    let source = source(&long);
    let found = weak_in(&source, &[EMPTY]);
    assert_eq!(found.len(), 1);
    let plain = found[0].notice("G", &NoticeSource::new(&source), &str::to_owned);
    let start = format!(
        "G: this check wasn't tested by any case: `if (n > 9 and n > 10) then \"{}",
        "a".repeat(35)
    );
    assert!(plain.starts_with(&start) && plain.contains("SECRET"), "{plain}");
    assert!(!plain.contains('\n') && plain.contains("…(+"), "{plain}");
    let masked = found[0].notice("G", &NoticeSource::new(&source), &|text| {
        text.replace("SECRETSECRET", "«key»")
    });
    assert!(masked.contains("«key»") && !masked.contains("SECRET"), "{masked}");
}

/// What "Checks that mislead" in `language/13` §6.4 says each form accepts, and whether a notice follows.
#[test]
fn the_forms_that_mislead_behave_as_the_spec_says() {
    let source = |check: &str| {
        format!(
            "language: velme/0.5\n\ngoal G(xs: List<Number>, total: Number) -> List<Number>:\n    plan: \"Anything.\"\n    \
             check:\n        - {check}\n"
        )
    };
    let holds = |check: &str, [xs, total, result]: [&str; 3]| -> (bool, bool) {
        let source = source(check);
        let program = program(&source);
        let id = goal_id(&program, "G");
        let goal = &program.goals[id.0];
        let checks = GoalChecks::new(&program, id, &source).expect("the checks lower");
        let decode = |text: &str, ty| decode_str(text, ty, &program).expect("decodes");
        let invocation = Invocation {
            inputs: goal
                .params
                .iter()
                .zip([xs, total])
                .map(|(p, t)| decode(t, &p.ty))
                .collect(),
            bindings: Vec::new(),
            result: decode(result, &goal.output),
            fuel: 0,
            memory: 0,
        };
        let mut strength = checks.strength();
        let checked = checks
            .run_watching(&invocation, &mut strength)
            .0
            .expect("the checks run");
        let weak = checks.weak(&strength, 1).expect("the checks were looked at");
        (checked.failures().is_empty(), !weak.is_empty())
    };
    let every = "every x in result has contains(xs, x)";
    assert_eq!(holds(every, ["[1, 2]", "0", "[]"]), (true, true));
    assert_eq!(holds(every, ["[1, 2]", "0", "[1]"]), (true, false));
    let implication = "if total > 100 then result.length == 1";
    assert_eq!(holds(implication, ["[]", "100", "[]"]), (true, true));
    assert_eq!(holds(implication, ["[]", "101", "[1]"]), (true, false));
    let written_out = "total <= 100 or result.length == 1";
    assert_eq!(holds(written_out, ["[]", "100", "[]"]), (true, false));
    // P12b review M2: weak on this implementation's answers, but a wrong one would have failed it.
    let never = "if result.length > 3 then total > 100";
    assert_eq!(holds(never, ["[]", "0", "[]"]), (true, true));
    assert!(!holds(never, ["[]", "0", "[1, 2, 3, 4]"]).0);
    // L4: a nested `and` hides an `if` that never held, and so does `some`.
    let hidden = "every x in xs has x > 0 and (if x > 100 then total > 0)";
    assert_eq!(holds(hidden, ["[1]", "0", "[]"]), (true, false));
    let some = "some x in xs has if x > 5 then x < 10";
    assert_eq!(holds(some, ["[1]", "0", "[]"]), (true, false));
    // L5: evaluating a condition that could have failed doesn't count as testing.
    assert_eq!(
        holds("if 10 / total > 100 then total > 0", ["[]", "1", "[]"]),
        (true, true)
    );
    let restated = "if total == 200 then result == [180]";
    assert_eq!(holds(restated, ["[]", "200", "[180]"]), (true, false));
    let rounded = "every x in result has round(x, 2) == round(total / 3, 2)";
    assert_eq!(holds(rounded, ["[]", "10", "[3.334]"]), (true, false));
    assert_eq!(holds(rounded, ["[]", "10", "[3.34]"]), (false, false));
    let back = "total / 3 * 3 == total";
    assert_eq!(holds(back, ["[]", "9", "[]"]), (true, false));
    assert_eq!(holds(back, ["[]", "1", "[]"]), (false, false));
}

/// P12b fix B2: a comment in the middle of a quoted check is dropped, while a `#` inside a text literal stays.
#[test]
fn b2_a_comment_in_a_quoted_check_is_dropped_and_a_hash_in_text_stays() {
    let check = "if (n > 9 and # big \"enough\"\n            # really\n            \"#1 # x\" != \"\") then n > 10";
    let found = notices(check, &[EMPTY]);
    assert_eq!(found.len(), 1);
    assert!(
        found[0].contains("`if (n > 9 and \"#1 # x\" != \"\") then n > 10` (line 10)"),
        "{}",
        found[0]
    );
}
