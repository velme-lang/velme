//! Source versions, Date types, and Date expressions.

#![allow(clippy::expect_used, clippy::panic)]

use velme_diagnostics::{Code, Diagnostic};
use velme_sema::hir::{Constraints, ExprKind, Program, Type};
use velme_sema::{SourceFile, analyze};

fn analyze_source(source: &str) -> (Option<Program>, Vec<Diagnostic>) {
    analyze(&SourceFile::new("dates.velme", source))
}

fn checked(source: &str) -> Program {
    let (program, diags) = analyze_source(source);
    program.unwrap_or_else(|| panic!("{diags:#?}"))
}

fn rejects(source: &str, code: Code) -> Diagnostic {
    let (_, diags) = analyze_source(source);
    let mut errors = diags.into_iter().filter(Diagnostic::is_error);
    let diag = errors.next().expect("one error");
    assert_eq!(diag.code, code, "{diag:#?}");
    assert!(errors.next().is_none(), "{diag:#?}");
    diag
}

#[test]
fn ac_typ_34_reservations_follow_the_header() {
    for name in ["Map", "Date"] {
        let legacy = format!("type {name}:\n    number: Number\n");
        checked(&legacy);
        checked(&format!("language: velme/0.3\n{legacy}"));
        let diag = rejects(&format!("language: velme/0.4\n{legacy}"), Code::DuplicateDeclaration);
        assert_eq!(diag.help.as_deref(), Some("choose a different name"));
    }
    checked("language: velme/0.4\ntype Entry:\n    number: Number\n");
    checked("language: velme/0.3\ntype Date:\n    day: Number\ngoal Read(day: Date) -> Date:\n    plan: \"Read.\"\n");
}

fn check(expr: &str) -> String {
    format!(
        "language: velme/0.4\ngoal Check(a: Date, b: Date, maybe_date: Date?) -> Boolean:\n    plan: \"Check.\"\n    check:\n        - {expr}\n"
    )
}

#[test]
fn gate_review_f1_mixed_lists_take_date_context_in_both_orders() {
    for op in ["==", "!="] {
        for (left, right) in [
            (r#"["2026-01-01", a]"#, "[b, b]"),
            ("[b, b]", r#"["2026-01-01", a]"#),
            (r#"["2026-01-01", a]"#, r#"[b, "2026-01-02"]"#),
            (r#"["2026-01-01", maybe_date]"#, "[maybe_date, nothing]"),
        ] {
            checked(&check(&format!("{left} {op} {right}")));
        }
    }
}

#[test]
fn gate_review_f1_nested_lists_take_date_context() {
    checked(&check(r#"[[], ["2026-01-01", a]] == [[b], [b, b]]"#));
    checked(&check(r#"[[b], [b, b]] == [[], ["2026-01-01", a]]"#));
}

#[test]
fn gate_review_f1_when_condition_takes_date_list_context() {
    checked(
        r#"language: velme/0.4
goal Later(due: Date) -> Date:
    plan: "Read the date."
goal Schedule(due: Date) -> Date:
    call:
        when ["2026-01-01", due] == [due, due]:
            result = Later(due)
        otherwise:
            result = Later(due)
"#,
    );
}

#[test]
fn gate_review_f1_malformed_mixed_list_literal_reports_calendar_reason() {
    for expr in [r#"["2026-02-30", a] == [b, b]"#, r#"[b, b] == ["2026-02-30", a]"#] {
        let diag = rejects(&check(expr), Code::TypeMismatch);
        assert!(diag.message.contains("February 2026 has 28 days"), "{diag:#?}");
    }
}

#[test]
fn gate_review_f1_malformed_domain_list_literal_preserves_calendar_reason() {
    let diag = rejects(
        r#"language: velme/0.4
type Current where ["2026-02-30", value.due] == [value.due, value.due]:
    due: Date
"#,
        Code::InvalidDomain,
    );
    assert!(diag.message.contains("February 2026 has 28 days"), "{diag:#?}");
}

#[test]
fn gate_review_f1_incompatible_list_operands_report_invalid_operand_type() {
    for expr in [r#"["2026-01-01", a] == [1, 1]"#, "[a] == [1]"] {
        rejects(&check(expr), Code::InvalidOperandType);
    }
}

#[test]
fn gate_review_f1_lists_without_date_evidence_stay_text() {
    let program = checked(&check(r#"["2026-02-30", "text"] == ["2026-01-01"]"#));
    let ExprKind::Binary { lhs, rhs, .. } = &program.goals[0].checks[0].kind else {
        panic!("expected comparison");
    };
    let expected = Type::List(Box::new(Type::Text));
    assert_eq!(lhs.ty, expected);
    assert_eq!(rhs.ty, expected);
}

#[test]
fn ac_typ_35_date_types_fields_and_operators() {
    for op in ["==", "!=", "<", "<=", ">", ">="] {
        checked(&check(&format!("a {op} b")));
    }
    checked(&check("a.year + a.month + a.day > 0"));
    checked(&check("maybe_date is empty or maybe_date.year > 0"));
    rejects(&check("a.hour == 1"), Code::UnknownField);
    for (expr, hint) in [("a + 1 == 1", "add_days"), ("a - b == 0", "days_between")] {
        let diag = rejects(&check(expr), Code::InvalidOperandType);
        assert!(
            diag.help.as_deref().is_some_and(|text| text.contains(hint)),
            "{diag:#?}"
        );
    }
    for expr in ["a is empty", "-a == 0", "a * 1 == 1", "a / 1 == 1"] {
        rejects(&check(expr), Code::InvalidOperandType);
    }
    for header in ["", "language: velme/0.3\n"] {
        let diag = rejects(
            &format!("{header}goal Check(a: Date) -> Boolean:\n    plan: \"Check.\"\n"),
            Code::UnknownType,
        );
        assert_eq!(diag.help.as_deref(), Some("Dates need `language: velme/0.4`"));
    }
}

#[test]
fn ac_typ_37_dates_in_source_literals_and_conditions() {
    let source = r#"language: velme/0.4
type Schedule:
    due: Date?
    dates: List<Date>
type Current where value.due >= "2026-01-01":
    due: Date
goal Later(due: Date) -> Date:
    plan: "Read the date."
    examples:
        - Later("2024-02-29") == "2026-01-02"
goal ScheduleFor(input: Schedule, due: Date) -> Schedule:
    call:
        when due >= "2026-01-01":
            later = Later("2026-01-02")
    plan: "Make a schedule."
    check:
        - result.due == "2026-01-01"
        - if input.due is not empty then result.due == add_days(input.due, 1)
        - "2026-01-01" != due
        - "2026-01-01" < due
        - due <= "2026-01-02"
        - result.dates == ["2026-01-01"]
        - ["2026-01-01"] == result.dates
        - contains(result.dates, "2026-01-01")
        - concat("2026", "-03-20") == "2026-03-20"
        - every d in result.dates has d >= "2026-01-01"
        - result == Schedule(due: "2026-01-01", dates: ["2026-01-02"])
        - if result.due is not empty then result.due >= "2026-01-01"
    examples:
        - ScheduleFor(Schedule(due: "2026-01-01", dates: []), "2026-01-01") == Schedule(due: "2026-01-01", dates: ["2026-01-02"])
"#;
    let program = checked(source);
    let domain = program
        .domains
        .iter()
        .find(|domain| domain.name == "Current")
        .expect("Current");
    assert_eq!(domain.constraints, Constraints::default());
    let later = program.goals.iter().find(|goal| goal.name == "Later").expect("Later");
    let example = later.examples.first().expect("example");
    assert_eq!(example.expected.ty, Type::Date);
    assert!(matches!(&example.expected.kind, ExprKind::Date { value, .. } if value == "2026-01-02"));
    for expr in [
        "a == \"2026-02-30\"",
        "\"2026-02-30\" <= a",
        "a == concat(\"2026\", \"-03-20\")",
    ] {
        let code = if expr.contains("concat") {
            Code::InvalidOperandType
        } else {
            Code::TypeMismatch
        };
        let diag = rejects(&check(expr), code);
        if code == Code::TypeMismatch {
            assert!(diag.message.contains("February 2026 has 28 days"), "{diag:#?}");
        }
    }
    let diag = rejects(
        "language: velme/0.4\ntype Workday = Date where value is not empty\n",
        Code::InvalidDomain,
    );
    assert_eq!(diag.help.as_deref(), Some("Date domains aren't in Velme yet"));
}

#[test]
fn date_check_builtin_signatures_and_version_gate() {
    for expr in [
        "a == date(2026, 3, 20)",
        "a == add_days(b, 1)",
        "a == add_months(b, 1)",
        "a == add_years(b, 1)",
        "days_between(a, b) <= months_between(a, b)",
        "years_between(a, b) >= 18",
        "weekday(a) == 4 and end_of_month(a).day >= 28",
        "a == parse_date(\"2026-01-01\")",
        "a == parse_date(\"01/01/2026\", \"%m/%d/%Y\")",
        "format_date(a, \"%Y\") == \"2026\"",
        "decode_json(\"2026-01-01\", Date) == a",
    ] {
        checked(&check(expr));
    }
    rejects(
        &check("format_date(a, concat(\"%\", \"Y\")) == \"2026\""),
        Code::TypeMismatch,
    );
    rejects(
        &check("parse_date(\"2026-01-01\", concat(\"%\", \"Y\")) == a"),
        Code::TypeMismatch,
    );
    rejects(
        "goal Check(a: Text) -> Boolean:\n    plan: \"Check.\"\n    check:\n        - add_days(a, 1) == a\n",
        Code::UnknownName,
    );
}

#[test]
fn date_list_comparison_types_the_independent_operand_first() {
    for (literal, typed) in [
        (r#"["2026-01-01"]"#, "[date(2026, 1, 1)]"),
        (r#"[["2026-01-01"]]"#, "[[date(2026, 1, 1)]]"),
    ] {
        checked(&check(&format!("{literal} == {typed}")));
        checked(&check(&format!("{typed} == {literal}")));
    }
}

#[test]
fn f1_declared_date_parameter_supplies_the_literal_type() {
    checked(&check(r#"a == add_days("2026-01-01", 1)"#));
    let diag = rejects(&check(r#"a == add_days("2026-02-30", 1)"#), Code::TypeMismatch);
    assert!(diag.message.ends_with("February 2026 has 28 days"), "{diag:#?}");
}

#[test]
fn f3_invalid_date_diagnostic_quotes_the_source_literal() {
    let diag = rejects(&check(r#"a == "2026-02-30""#), Code::TypeMismatch);
    assert_eq!(
        diag.message,
        "`\"2026-02-30\"` isn't a valid Date: February 2026 has 28 days"
    );
}

#[test]
fn f4_legacy_goal_named_like_date_builtin_keeps_call_help() {
    let diag = rejects(
        "language: velme/0.3\ngoal add_days(a: Text, b: Number) -> Text:\n    plan: \"Move.\"\n\
         goal Check(a: Text) -> Boolean:\n    plan: \"Check.\"\n    check:\n        - add_days(a, 1) == a\n",
        Code::InvalidCall,
    );
    assert_eq!(
        diag.help.as_deref(),
        Some("a check looks at one run; list the call in `call:` and use its name here")
    );
}

#[test]
fn ac_blt_52_bad_or_dynamic_patterns_are_rejected_in_checks() {
    let dynamic =
        check("format_date(a, pattern) == \"2026\"").replace("maybe_date: Date?", "maybe_date: Date?, pattern: Text");
    let diag = rejects(&dynamic, Code::TypeMismatch);
    assert!(diag.help.as_deref().is_some_and(|help| help.contains("%-m")));
    for pattern in ["%b", "%y", "%", &"a".repeat(65)] {
        let diag = rejects(
            &check(&format!("format_date(a, \"{pattern}\") == \"\"")),
            Code::TypeMismatch,
        );
        assert!(diag.help.as_deref().is_some_and(|help| help.contains("%-m")));
    }
    for pattern in ["%Y-%m", "%Y-%m-%m-%d"] {
        rejects(
            &check(&format!("parse_date(\"2026-03-20\", \"{pattern}\") == a")),
            Code::TypeMismatch,
        );
    }
}

#[test]
fn ac_chk_20_checks_reject_clock_effects_and_legacy_date_calls() {
    let diag = rejects(&check("today() == a"), Code::UnknownName);
    assert!(diag.help.as_deref().is_some_and(|help| help.contains("clock")));
    for call in ["date(2026, 3, 20)", "today()", "add_days(1, 1)"] {
        let source = format!("goal Check() -> Boolean:\n    plan: \"Check.\"\n    check:\n        - {call} == 0\n");
        let diag = rejects(&source, Code::UnknownName);
        assert!(!diag.help.as_deref().is_some_and(|help| help.contains("clock")));
    }
}

#[test]
fn ac_typ_38_date_domains_and_number_conversion_are_refused() {
    let diag = rejects(
        "language: velme/0.4\ntype Workday = Date where value.day < 6\n",
        Code::InvalidDomain,
    );
    assert!(diag.help.as_deref().is_some_and(|help| help.contains("yet")));
    rejects(&check("to_number(a) is empty"), Code::TypeMismatch);
}

#[test]
fn ac_goal_39_givens_have_one_consistent_utc_date() {
    let source = |givens: &str| {
        format!(
            "language: velme/0.4\ngoal Stamp() -> Date:\n    effects clock\n    plan: \"Time.\"\n    examples:\n        - Stamp() == \"2026-03-20\" given:\n{givens}"
        )
    };
    let today = "            today() == \"2026-03-20\"\n";
    let clock = "            now_ms() == 1774051200000\n";
    // AC-TYP-37: given stubs contextualize Text literals as Dates.
    let p = checked(&source(today));
    assert!(matches!(
        p.goals[0].examples[0].given[0].result.kind,
        ExprKind::Date { .. }
    ));
    checked(&source(&format!("{today}            now_ms() == 1773964800000\n")));
    // Finding 6: agreement uses the Velme Number literal syntax.
    checked(&source(&format!("{today}            now_ms() == 01773964800000\n")));
    // Finding 5: fractional readings agree with the UTC day before the epoch.
    checked(&source(&format!("{today}            now_ms() == -0.1\n")).replace("2026-03-20", "1969-12-31"));
    for stubs in [format!("{today}{clock}"), format!("{clock}{today}")] {
        let source = source(&stubs);
        let diag = rejects(&source, Code::TypeMismatch);
        assert_eq!(
            velme_diagnostics::render::LineIndex::new(&source)
                .locate(diag.span)
                .line,
            8
        );
    }
    rejects(&source(&today.replace("03-20", "02-30")), Code::TypeMismatch);
    rejects(&source(&format!("{today}{today}")), Code::DuplicateDeclaration);
}

#[test]
fn f9_legacy_date_names_keep_unknown_goal_and_invalid_effect_diagnostics() {
    rejects(
        r#"goal Probe() -> Number:
    call:
        x = weekday(1)
    plan: "Return x."
"#,
        Code::UnknownGoal,
    );
    let diag = rejects(
        r#"goal Probe() -> Number:
    effects clock
    plan: "Return the clock."
    examples:
        - Probe() == 1 given:
            today() == 1
"#,
        Code::InvalidEffects,
    );
    assert!(!diag.help.as_deref().is_some_and(|help| help.contains("today")));
}

#[test]
fn r_typ_37_date_arguments_use_fixed_or_previously_bound_types() {
    for (source, index, expected) in [
        (r#"weekday("2026-03-20") == 4"#, 0, Type::Date),
        (r#"add_days("2026-01-31", 1) == a"#, 0, Type::Date),
        (r#"to_text("2026-03-20") == "2026-03-20""#, 0, Type::Text),
        (r#"contains([a], "2026-03-20") == true"#, 1, Type::Date),
    ] {
        let p = checked(&check(source));
        let ExprKind::Binary { lhs, .. } = &p.goals[0].checks[0].kind else {
            panic!("{source}");
        };
        let ExprKind::Builtin { args, .. } = &lhs.kind else {
            panic!("{source}");
        };
        assert_eq!(args[index].ty, expected, "{source}");
    }
}
