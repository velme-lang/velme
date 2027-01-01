//! Parser: the golden corpus (R-SYN-20, D-70) and the `language/10` criteria it owns.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use velme_diagnostics::render::{self, JsonDiagnostic, LineIndex};
use velme_diagnostics::{Code, Diagnostic};
use velme_syntax::ast::{
    CallItem, Decl, DomainRule, Expr, ExprKind, GateBlock, GateForm, GoalDecl, LiteralKind, Program,
};
use velme_syntax::{Keyword, LanguageVersion, SourceFile, parse};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn parse_str(text: &str) -> (Program, Vec<Diagnostic>) {
    parse(&SourceFile::new("test.velme", text))
}

fn parse_path(path: &Path) -> (Program, Vec<Diagnostic>) {
    let bytes = std::fs::read(path).expect("golden file is readable");
    let file = SourceFile::from_bytes(path.display().to_string(), bytes).expect("golden file is UTF-8");
    parse(&file)
}

fn diagnostics_json(diags: &[Diagnostic]) -> Value {
    diags
        .iter()
        .map(|d| {
            json!({
                "code": d.code,
                "severity": d.severity,
                "message": d.message,
                "span": d.span,
                "help": d.help,
            })
        })
        .collect()
}

fn codes(diags: &[Diagnostic]) -> Vec<Code> {
    diags.iter().map(|d| d.code).collect()
}

/// The AST as JSON with every `span` removed, to compare shapes across layouts.
fn without_spans(program: &Program) -> Value {
    fn strip(v: &mut Value) {
        match v {
            Value::Object(map) => {
                map.remove("span");
                map.values_mut().for_each(strip);
            }
            Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(program).expect("the AST serializes");
    strip(&mut v);
    v
}

fn only_goal(program: &Program) -> &GoalDecl {
    match program.decls.as_slice() {
        [Decl::Goal(goal)] => goal,
        other => panic!("expected one goal, got {other:#?}"),
    }
}

/// Parses `src` as the only check of a goal and returns it.
fn check_expr(src: &str) -> Expr {
    let text = format!("goal G(a: Boolean) -> Boolean:\n    plan: \"p\"\n    check:\n        - {src}\n");
    let (program, diags) = parse_str(&text);
    assert!(diags.is_empty(), "{src}: {diags:#?}");
    let check = only_goal(&program).check.as_ref().expect("a check block");
    check.items.first().expect("one check item").clone()
}

/// A compact rendering of an expression's tree shape.
fn shape(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Number { text } => text.clone(),
        ExprKind::Text { value } => format!("{value:?}"),
        ExprKind::Bool { value } => value.to_string(),
        ExprKind::Nothing => "nothing".into(),
        ExprKind::Result => "result".into(),
        ExprKind::Name { name } => name.clone(),
        ExprKind::Call { callee, args } => {
            let args: Vec<String> = args
                .iter()
                .map(|a| match &a.name {
                    Some(n) => format!("{}: {}", n.name, shape(&a.value)),
                    None => shape(&a.value),
                })
                .collect();
            format!("{}({})", callee.name, args.join(", "))
        }
        ExprKind::List { items } => format!("[{}]", items.iter().map(shape).collect::<Vec<_>>().join(", ")),
        ExprKind::Field { base, field } => format!("{}.{}", shape(base), field.name),
        ExprKind::Unary { op, operand } => format!("({op:?} {})", shape(operand)),
        ExprKind::Binary { op, lhs, rhs } => format!("({op:?} {} {})", shape(lhs), shape(rhs)),
        ExprKind::IsEmpty { operand, negated } => {
            format!("(IsEmpty{} {})", if *negated { "Not" } else { "" }, shape(operand))
        }
        ExprKind::IsWhole { operand, negated } => {
            format!("(IsWhole{} {})", if *negated { "Not" } else { "" }, shape(operand))
        }
        ExprKind::If { condition, then } => format!("(If {} {})", shape(condition), shape(then)),
        ExprKind::Quantified {
            quantifier,
            var,
            collection,
            body,
        } => format!("({quantifier:?} {} {} {})", var.name, shape(collection), shape(body)),
    }
}

// ---- golden corpus ----

#[test]
fn golden_accept() {
    insta::glob!("../../../tests/golden/parser/accept", "*.velme", |path| {
        let (program, diags) = parse_path(path);
        assert!(diags.is_empty(), "{}: {diags:#?}", path.display());
        insta::assert_json_snapshot!(program);
    });
}

#[test]
fn golden_reject() {
    insta::glob!("../../../tests/golden/parser/reject", "*.velme", |path| {
        let (_, diags) = parse_path(path);
        assert!(!diags.is_empty(), "{} produced no diagnostics", path.display());
        // Rendered by serde_json, not insta's serializer: with `arbitrary_precision` (unified in from `velme-ir`)
        // insta would print each number as serde_json's private token map.
        insta::assert_snapshot!(
            serde_json::to_string_pretty(&diagnostics_json(&diags)).expect("JSON value serializes")
        );
    });
}

/// Productions `language/10` §4 already has for a slice of the phase in progress that doesn't parse them yet, with that
/// slice (D-139's spec-first exception). The slice that adds golden files covering one removes its entry here.
const PENDING_PRODUCTIONS: &[(&str, &str)] = &[];

/// R-SYN-20: every EBNF production in `language/10` §4 is named by a `# covers:` line in an accepting and a
/// rejecting golden file.
#[test]
fn golden_corpus_covers_every_production() {
    let spec = std::fs::read_to_string(repo_root().join("docs/spec/language/10-syntax-grammar.md"))
        .expect("language/10 is readable");
    let grammar = spec
        .split("## 4. Grammar")
        .nth(1)
        .and_then(|s| s.split("```text").nth(1))
        .and_then(|s| s.split("```").next())
        .expect("language/10 §4 has an EBNF block");
    let productions: BTreeSet<&str> = grammar
        .lines()
        .filter_map(|l| l.split_once(" =").map(|(lhs, _)| lhs.trim()))
        .filter(|lhs| !lhs.is_empty() && lhs.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
        .collect();
    assert!(productions.len() > 30, "found only {productions:?}");
    for dir in ["accept", "reject"] {
        let mut covered = BTreeSet::new();
        for entry in std::fs::read_dir(repo_root().join("tests/golden/parser").join(dir)).expect("corpus dir") {
            let text = std::fs::read_to_string(entry.expect("dir entry").path()).expect("golden file");
            for line in text.lines().filter_map(|l| l.strip_prefix("# covers:")) {
                covered.extend(line.split(',').map(|s| s.trim().to_owned()));
            }
        }
        for (production, slice) in PENDING_PRODUCTIONS {
            assert!(
                productions.contains(production),
                "pending {production} ({slice}) isn't in §4"
            );
            assert!(
                !covered.contains(*production),
                "{dir}/ covers {production} now: remove it from PENDING_PRODUCTIONS"
            );
        }
        let missing: Vec<&&str> = productions
            .iter()
            .filter(|p| !covered.contains(**p) && !PENDING_PRODUCTIONS.iter().any(|(q, _)| q == *p))
            .collect();
        assert!(missing.is_empty(), "{dir}/ lacks a file covering {missing:?}");
        let unknown: Vec<&String> = covered.iter().filter(|c| !productions.contains(c.as_str())).collect();
        assert!(unknown.is_empty(), "{dir}/ names productions not in §4: {unknown:?}");
    }
}

// ---- acceptance criteria ----

#[test]
fn ac_syn_01_complete_program_parses_cleanly() {
    let spec = std::fs::read_to_string(repo_root().join("docs/spec/language/12-goals-calls.md"))
        .expect("language/12 is readable");
    let program = spec
        .split("### 8.1 Complete program")
        .nth(1)
        .and_then(|s| s.split("```text\n").nth(1))
        .and_then(|s| s.split("```").next())
        .expect("language/12 §8.1 has a program");
    let golden =
        std::fs::read_to_string(repo_root().join("tests/golden/parser/accept/spec_8_1_complete_program.velme"))
            .expect("golden file");
    let golden_body: String = golden
        .lines()
        .skip_while(|l| l.starts_with('#'))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_eq!(golden_body, program, "the golden file is the §8.1 program");
    let (ast, diags) = parse_str(program);
    assert!(diags.is_empty(), "{diags:#?}");
    assert_eq!(ast.decls.len(), 5);
}

#[test]
fn ac_syn_02_tab_does_not_stop_parsing() {
    let src = "type A:\n\tx: Number\n\ntype B:\n    y Number\n\ntype C:\n    z: Number\n";
    let (program, diags) = parse_str(src);
    assert_eq!(codes(&diags), [Code::TabIndentation, Code::UnexpectedToken]);
    // A declaration holding any error is excluded, the tab's included (D-76).
    assert_eq!(decl_names(&program), ["C"]);
    assert_eq!(program.failed.len(), 2);
}

fn decl_names(program: &Program) -> Vec<&str> {
    program.decls.iter().map(|d| d.name().name.as_str()).collect()
}

/// D-76: one mistake is one diagnostic, and the declaration holding it is excluded.
#[test]
fn ac_syn_07_one_error_per_root_cause() {
    let one = |src: &str, code: Code| {
        let (program, diags) = parse_str(src);
        assert_eq!(codes(&diags), [code], "{src}: {diags:#?}");
        assert!(program.decls.is_empty(), "{src}");
        assert_eq!(program.failed.len(), 1, "{src}");
    };
    one("type Résumé:\n    x: Number\n", Code::UnexpectedToken);
    one(
        "goal A() -> Text:\n    import:\n        - true\n    plan: \"x\"\n",
        Code::ReservedWord,
    );
    one("goal A() -> Text:\n    plan: @\n", Code::UnexpectedToken);
    one("goal A() -> Text:\n    plan: \"x\" @@@\n", Code::UnexpectedToken);
    one("goal A() -> Text:\n    plan: \"a\\qb\"\n", Code::UnexpectedToken);
    // A line between two indentation levels stays in its block, so `check:` isn't lost.
    let src = "goal A() -> Text:\n        plan: \"x\"\n    check:\n        - result is not empty\n";
    one(src, Code::InconsistentIndentation);
    // One line off in a block: the lines after it at the block's width are still its siblings.
    one(
        "type A:\n    x: Number\n  y: Number\n    z: Number\n",
        Code::InconsistentIndentation,
    );
    // Old line endings are one error, yet a real mistake after them is still reported.
    let (_, diags) = parse_str("type A:\r    x: Number\r\rtype B:\r    y Number\r");
    assert_eq!(
        codes(&diags),
        [Code::UnexpectedToken, Code::UnexpectedToken],
        "{diags:#?}"
    );
    // D-73: a plan line shallower than the first is VL0102, and the plan doesn't swallow it silently.
    one(
        "goal A() -> Text:\n    plan: |\n        Hi.\n      check:\n        - true\n",
        Code::InconsistentIndentation,
    );
}

#[test]
fn ac_syn_05_reserved_parameter_name() {
    let (_, diags) = parse_str("goal A(optional: Number) -> Number:\n    plan: \"p\"\n");
    assert_eq!(codes(&diags), [Code::ReservedWord]);
    let message = &diags.first().expect("one diagnostic").message;
    assert!(
        message.contains("`optional`") && message.contains("later Velme version"),
        "{message}"
    );

    // Using a keyword as a name is VL0101 (R-SYN-05, D-185).
    for kw in ["effects", "for", "when", "choose", "otherwise"] {
        let (_, diags) = parse_str(&format!("goal A({kw}: Number) -> Number:\n    plan: \"p\"\n"));
        assert_eq!(codes(&diags), [Code::UnexpectedToken], "param {kw}");

        let (_, diags) = parse_str(&format!("goal {kw}() -> Number:\n    plan: \"p\"\n"));
        assert_eq!(codes(&diags), [Code::UnexpectedToken], "goal {kw}");

        let (_, diags) = parse_str(&format!("type R:\n    {kw}: Number\n"));
        assert_eq!(codes(&diags), [Code::UnexpectedToken], "field {kw}");

        let (_, diags) = parse_str(&format!("type {kw}:\n    x: Number\n"));
        assert_eq!(codes(&diags), [Code::UnexpectedToken], "type {kw}");
    }
}

#[test]
fn ac_syn_07_three_errors_in_source_order() {
    let src = "type A:\n    x Number\n\ngoal B() -> Number:\n    plan: \"p\"\n    check:\n        - result >\n\n\
               goal C() -> Number\n    plan: \"p\"\n";
    let (program, diags) = parse_str(src);
    assert_eq!(codes(&diags), [Code::UnexpectedToken; 3], "{diags:#?}");
    assert!(diags.windows(2).all(|w| w[0].span.start < w[1].span.start));
    assert!(!codes(&diags).contains(&Code::UnknownGoal));
    assert_eq!(program.failed.len(), 3);
}

#[test]
fn ac_syn_08_header_version() {
    let (program, diags) = parse_str("language: velme/0.3\n");
    assert!(diags.is_empty() && program.header.is_some());
    assert_eq!(LanguageVersion::of(&program), LanguageVersion::V03);
    let (program, diags) = parse_str("type A:\n    x: Number\n");
    assert!(diags.is_empty() && program.header.is_none());
    assert_eq!(LanguageVersion::of(&program), LanguageVersion::V03);
    let (program, diags) = parse_str("language: velme/0.4\n");
    assert!(diags.is_empty() && program.header.is_some());
    assert_eq!(LanguageVersion::of(&program), LanguageVersion::V04);
    let (_, diags) = parse_str("language: velme/0.1\n");
    assert_eq!(codes(&diags), [Code::UnsupportedLanguageVersion]);
    assert_eq!(
        diags[0].help.as_deref(),
        Some("Change the header to `language: velme/0.4` and rebuild the lock.")
    );
    let (_, diags) = parse_str("language: velme/0.2\n");
    assert_eq!(codes(&diags), [Code::UnsupportedLanguageVersion]);
    assert_eq!(
        diags[0].help.as_deref(),
        Some("Change the header to `language: velme/0.4` and rebuild the lock.")
    );
    let (_, diags) = parse_str("language: velme/0.5\n");
    assert!(diags.is_empty(), "{diags:?}");
    let (_, diags) = parse_str("language: velme/0.7\n");
    assert_eq!(codes(&diags), [Code::UnsupportedLanguageVersion]);
    assert_eq!(diags[0].help, None);
}

#[test]
fn ac_syn_09_comparison_and_boolean_precedence() {
    let (_, diags) = parse_str("goal G() -> Boolean:\n    check:\n        - a < b < c\n");
    assert_eq!(codes(&diags), [Code::UnexpectedToken]);
    assert_eq!(shape(&check_expr("not a and b")), "(And (Not a) b)");
    assert_eq!(shape(&check_expr("a or b and c")), "(Or a (And b c))");
}

#[test]
fn ac_syn_10_if_and_quantifiers_extend_right() {
    assert_eq!(shape(&check_expr("if a then b or c")), "(If a (Or b c))");
    assert_eq!(
        shape(&check_expr("every x in xs has x > 0 and x < 9")),
        "(Every x xs (And (Gt x 0) (Lt x 9)))"
    );
}

#[test]
fn ac_syn_11_split_parameter_list() {
    let one = "goal G(a: Number, b: Text) -> Number:\n    plan: \"p\"\n";
    let split = "goal G(\n    a: Number,\n        b: Text\n) -> Number:\n    plan: \"p\"\n";
    let (one, d1) = parse_str(one);
    let (split, d2) = parse_str(split);
    assert!(d1.is_empty() && d2.is_empty(), "{d1:#?} {d2:#?}");
    assert_eq!(without_spans(&one), without_spans(&split));
}

#[test]
fn ac_syn_12_block_order_hint() {
    let (_, diags) = parse_str("goal G() -> Number:\n    check:\n        - result > 0\n    plan: \"p\"\n");
    assert_eq!(codes(&diags), [Code::UnexpectedToken]);
    let d = diags.first().expect("one diagnostic");
    assert!(d.message.contains("`plan:`"), "{}", d.message);
    let help = d.help.as_deref().unwrap_or_default();
    assert!(
        help.contains("`budget`, `call:`, `plan:`, `check:`, `examples:`"),
        "{help}"
    );
}

/// R-SYN-19 and D-71: nesting past the limit is a diagnostic, never a stack overflow, and nesting up to it parses.
#[test]
fn ac_syn_13_deep_nesting() {
    let deep = |n: usize| format!("{}a{}", "(".repeat(n), ")".repeat(n));
    // Inside a goal and its `check:` block, 2 levels of indentation, the bullet and the line leave 28.
    let _ = check_expr(&deep(28));
    let _ = check_expr(&format!("{}a", "not ".repeat(28)));
    let _ = check_expr(&format!("{}1", "- ".repeat(28)));
    let src = format!("goal G() -> Boolean:\n    check:\n        - {}\n", deep(10_000));
    let (_, diags) = parse_str(&src);
    assert_eq!(codes(&diags), [Code::UnexpectedToken]);
    assert!(diags.iter().any(|d| d.message.contains("nests too deeply")));

    // A staircase of ever-deeper lines: recovery recurses per indentation level.
    let mut stairs = String::from("type A:\n x: Number\n");
    for width in 2..2_000 {
        stairs.push_str(&format!("{}y\n", " ".repeat(width)));
    }
    let (_, diags) = parse_str(&stairs);
    assert!(
        diags.iter().any(|d| d.message.contains("nests too deeply")),
        "{:?}",
        diags.first()
    );

    // Past the limit, prefix forms and a type's `<` are rejected too.
    for src in [format!("{}a", "not ".repeat(40)), format!("{}1", "- ".repeat(40))] {
        let (_, diags) = parse_str(&format!("goal G() -> Boolean:\n    check:\n        - {src}\n"));
        assert!(diags.iter().any(|d| d.message.contains("nests too deeply")), "{src}");
    }
    let list = |n: usize| format!("{}Number{}", "List<".repeat(n), ">".repeat(n));
    let (_, diags) = parse_str(&format!("type A:\n    x: {}\n", list(29)));
    assert!(diags.is_empty(), "{diags:#?}");
    let (_, diags) = parse_str(&format!("type A:\n    x: {}\n", list(40)));
    assert!(diags.iter().any(|d| d.message.contains("nests too deeply")));
    // Flat forms don't nest: side by side, each ends before the next starts (D-71).
    let _ = check_expr(&vec!["a < 1"; 40].join(" and "));
    let _ = check_expr(&vec!["not a"; 40].join(" and "));
    let _ = check_expr(&format!("{} > 0", vec!["-a"; 40].join(" + ")));
    let _ = check_expr(&format!("{} > 0", vec!["(a)"; 40].join(" + ")));

    // A long operator chain builds a tree as deep as the chain.
    let _ = check_expr(&format!("{} > 0", vec!["a"; 250].join(" + ")));
    let chain = vec!["a"; 20_000].join(" + ");
    let (_, diags) = parse_str(&format!("goal G() -> Boolean:\n    check:\n        - {chain} > 0\n"));
    assert_eq!(codes(&diags), [Code::UnexpectedToken]);
    assert!(diags.iter().any(|d| d.message.contains("too many operators")));
}

#[test]
fn ac_syn_13_fuzz_corpus_replays_without_panic() {
    let dirs = [
        "fuzz/corpus/parse",
        "tests/golden/parser/accept",
        "tests/golden/parser/reject",
        "tests/golden/lexer",
    ];
    let mut count = 0;
    for dir in dirs {
        for entry in std::fs::read_dir(repo_root().join(dir)).expect("corpus dir") {
            let path = entry.expect("dir entry").path();
            let bytes = std::fs::read(&path).expect("corpus file");
            if let Ok(file) = SourceFile::from_bytes(path.display().to_string(), bytes) {
                // Like the fuzz target: the renderers are total too.
                let (_, diags) = parse(&file);
                let _ = render::render_human(&diags, &file.path, Some(&file.text), false);
                let lines = LineIndex::new(&file.text);
                let _: Vec<_> = diags
                    .iter()
                    .map(|d| JsonDiagnostic::new(d, &file.path, &lines))
                    .collect();
            }
            count += 1;
        }
    }
    assert!(count > 50, "only {count} corpus files");
}

mod totality {
    use proptest::prelude::*;

    /// Pieces of Velme, so random input reaches deep into the grammar.
    const FRAGMENTS: &[&str] = &[
        "language: velme/0.2\n",
        "type ",
        "goal ",
        "plan",
        "check",
        "examples",
        "call",
        "budget",
        ":",
        "|",
        " ",
        "\n",
        "    ",
        "\t",
        "\r",
        "(",
        ")",
        "[",
        "]",
        "<",
        ">",
        ",",
        ".",
        "?",
        "-",
        "->",
        "=",
        "==",
        "<=",
        "+",
        "*",
        "/",
        "\"",
        "\"text\"",
        "#",
        "a",
        "Player",
        "List",
        "result",
        "if ",
        "then ",
        "every ",
        "some ",
        "in ",
        "has ",
        "not ",
        "and ",
        "or ",
        "is ",
        "empty",
        "nothing",
        "true",
        "1",
        "2.5",
        "1_0",
        "5s",
        "when",
        "\\u{41}",
    ];

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn ac_syn_13_parser_is_total_on_any_text(text in "\\PC{0,200}") {
            let _ = super::parse_str(&text);
        }

        #[test]
        fn ac_syn_13_parser_is_total_on_velme_fragments(
            parts in prop::collection::vec(prop::sample::select(FRAGMENTS), 0..120)
        ) {
            let _ = super::parse_str(&parts.concat());
        }
    }
}

#[test]
fn ac_syn_14_bom_then_source() {
    let (program, diags) = parse_str("\u{feff}type A:\n    x: Number\n");
    assert!(diags.is_empty(), "{diags:#?}");
    assert_eq!(program.decls.len(), 1);
}

#[test]
fn ac_syn_15_crlf_parses_like_lf() {
    let lf = "type A:\n    x: Number\n\ngoal G(a: A) -> Number:\n    plan: |\n        Add one.\n\n        Done.\n";
    let crlf = lf.replace('\n', "\r\n");
    let (a, d1) = parse_str(lf);
    let (b, d2) = parse_str(&crlf);
    assert!(d1.is_empty() && d2.is_empty(), "{d1:#?} {d2:#?}");
    assert_eq!(without_spans(&a), without_spans(&b));
}

#[test]
fn ac_syn_16_number_range() {
    let fraction_29 = format!("0.{}", "1".repeat(29));
    let fraction_28 = format!("0.{}", "1".repeat(28));
    let (_, diags) = parse_str(&format!(
        "goal G() -> Boolean:\n    check:\n        - {fraction_29} > 0\n"
    ));
    assert_eq!(codes(&diags), [Code::UnexpectedToken]);
    assert!(diags.iter().any(|d| d.message.contains("too many decimal places")));
    let (_, diags) = parse_str("goal G() -> Boolean:\n    check:\n        - 79228162514264337593543950336 > 0\n");
    assert_eq!(codes(&diags), [Code::UnexpectedToken]);
    assert!(diags.iter().any(|d| d.message.contains("too big")));
    let _ = check_expr(&format!("{fraction_28} > 0"));
    let _ = check_expr("79_228_162_514_264_337_593_543_950_335 > 0");
    let _ = check_expr("7922816251426433759354395033.5 > 0");
}

#[test]
fn ac_syn_17_double_optional_and_version_text() {
    let (_, diags) = parse_str("type A:\n    p: Player??\n");
    assert_eq!(codes(&diags), [Code::UnexpectedToken]);
    let (_, diags) = parse_str("language: velme/0.30\n");
    assert_eq!(codes(&diags), [Code::UnsupportedLanguageVersion]);
    let (program, diags) = parse_str("language: velme/0.3\n");
    assert!(diags.is_empty() && program.header.is_some());
}

#[test]
fn legacy_header_migration_help() {
    let (_, diags) = parse_str("language: velme/0.1\n");
    assert_eq!(codes(&diags), [Code::UnsupportedLanguageVersion]);
    assert_eq!(
        diags[0].help.as_deref(),
        Some("Change the header to `language: velme/0.4` and rebuild the lock.")
    );
    let (_, diags) = parse_str("language: velme/0.2\n");
    assert_eq!(codes(&diags), [Code::UnsupportedLanguageVersion]);
    assert_eq!(
        diags[0].help.as_deref(),
        Some("Change the header to `language: velme/0.4` and rebuild the lock.")
    );
    let (_, diags) = parse_str("language: velme/0.30\n");
    assert_eq!(codes(&diags), [Code::UnsupportedLanguageVersion]);
    assert_eq!(diags[0].help, None);
    let (_, diags) = parse_str("language: velme/0.7\n");
    assert_eq!(codes(&diags), [Code::UnsupportedLanguageVersion]);
    assert_eq!(diags[0].help, None);
}

#[test]
fn ac_syn_18_calls_and_record_literals() {
    let (_, diags) = parse_str("goal G() -> Boolean:\n    check:\n        - result == Player(name: \"A\", 3)\n");
    assert_eq!(codes(&diags), [Code::UnexpectedToken]);
    assert_eq!(shape(&check_expr("sum(1, 2) > 0")), "(Gt sum(1, 2) 0)");
    assert_eq!(
        shape(&check_expr("result == Player(name: \"A\", jump_height: 3, score: 1)")),
        "(Eq result Player(name: \"A\", jump_height: 3, score: 1))"
    );
}

/// Parses `src` as one declaration and returns it.
fn only_decl(src: &str) -> Decl {
    let (program, diags) = parse_str(src);
    assert!(diags.is_empty(), "{src}: {diags:#?}");
    match program.decls.as_slice() {
        [decl] => decl.clone(),
        other => panic!("expected one declaration, got {other:#?}"),
    }
}

#[test]
fn ac_syn_19_domain_forms_parse_and_inline_conditions_do_not() {
    let Decl::Domain(risk) = only_decl("type Risk = Text one of \"DECLINE\", \"HIGH\", \"VERY LOW\"\n") else {
        panic!("a domain")
    };
    let DomainRule::OneOf { members } = &risk.rule else {
        panic!("a closed set")
    };
    let members: Vec<&LiteralKind> = members.iter().map(|m| &m.kind).collect();
    assert_eq!(
        members.last(),
        Some(&&LiteralKind::Text {
            value: "VERY LOW".into()
        })
    );
    assert_eq!(members.len(), 3);
    let Decl::Domain(age) = only_decl("type Age = Number where value >= 18 and value <= 120 and value is whole\n")
    else {
        panic!("a domain")
    };
    let DomainRule::Where { condition } = &age.rule else {
        panic!("a condition")
    };
    assert_eq!(
        shape(condition),
        "(And (And (GtEq value 18) (LtEq value 120)) (IsWhole value))"
    );
    assert!(matches!(
        only_decl("type Label = Text where value.length >= 1 and value.length <= 40\n"),
        Decl::Domain(_)
    ));
    let Decl::Type(offer) =
        only_decl("type Offer where value.discount <= value.price:\n    price: Number\n    discount: Number\n")
    else {
        panic!("a record")
    };
    let condition = offer.condition.as_ref().expect("a record condition");
    assert_eq!(shape(condition), "(LtEq value.discount value.price)");
    assert_eq!(offer.fields.len(), 2);

    for src in [
        "type P:\n    age: Number where value >= 18\n",
        "goal G(age: Number where value >= 18) -> Number:\n    plan: \"p\"\n",
        "type Risk = Text one of (\"A\", \"B\")\n",
        "type Risk = Text one of (\n    \"A\",\n    \"B\"\n)\n",
        "type Name = Text\n",
    ] {
        let (_, diags) = parse_str(src);
        assert_eq!(codes(&diags), [Code::UnexpectedToken], "{src}: {diags:#?}");
    }
}

#[test]
fn ac_syn_20_where_is_a_keyword_and_contextual_words_are_names() {
    let (_, diags) = parse_str("goal G(where: Number) -> Number:\n    plan: \"p\"\n");
    assert_eq!(codes(&diags), [Code::UnexpectedToken]);
    let src = "type Box:\n    value: Number\n\ngoal G(value: Box, one: Number, of: Number, whole: Number) -> Boolean:\n    \
               plan: \"p\"\n    check:\n        - value.value > one + of + whole\n";
    let (_, diags) = parse_str(src);
    assert!(diags.is_empty(), "{diags:#?}");
    assert_eq!(
        shape(&check_expr("x is whole and y is not whole")),
        "(And (IsWhole x) (IsWholeNot y))"
    );
    assert_eq!(shape(&check_expr("not x + 1 is whole")), "(Not (IsWhole (Add x 1)))");
    let (_, diags) = parse_str("goal G() -> Boolean:\n    check:\n        - x is whole == true\n");
    assert_eq!(codes(&diags), [Code::UnexpectedToken]);
}

#[test]
fn ac_syn_23_conditional_blocks_parse_as_in_the_golden_file() {
    let spec = std::fs::read_to_string(repo_root().join("docs/spec/language/10-syntax-grammar.md"))
        .expect("language/10 is readable");
    let example = spec
        .split("**R-SYN-26**")
        .nth(1)
        .and_then(|s| s.split("```text\n").nth(1))
        .and_then(|s| s.split("```").next())
        .expect("R-SYN-26 has an example");
    let golden = std::fs::read_to_string(repo_root().join("tests/golden/parser/accept/conditional_calls.velme"))
        .expect("golden file is readable");
    assert!(
        golden.contains(example),
        "the golden file holds the R-SYN-26 example verbatim"
    );
    let (program, diags) = parse_str(&format!("goal Checkout(order: Order) -> Receipt:\n{example}"));
    assert!(diags.is_empty(), "{diags:#?}");
    let items = &only_goal(&program).call.as_ref().expect("a call block").items;
    let gates: Vec<&GateBlock> = items
        .iter()
        .filter_map(|i| match i {
            CallItem::Gate(g) => Some(g),
            CallItem::Binding(_) => None,
        })
        .collect();
    let [when, choose] = gates.as_slice() else {
        panic!("two conditional blocks: {items:#?}")
    };
    assert_eq!(
        (when.form, when.when.len(), when.otherwise.is_some()),
        (GateForm::When, 1, true)
    );
    assert_eq!(
        (choose.form, choose.when.len(), choose.otherwise.is_some()),
        (GateForm::Choose, 2, false)
    );
    assert!(matches!(
        items.as_slice(),
        [
            CallItem::Binding(_),
            CallItem::Gate(_),
            CallItem::Gate(_),
            CallItem::Binding(_)
        ]
    ));
}

#[test]
fn ac_syn_24_nested_block_and_lone_otherwise_are_syntax_errors() {
    let nested = "goal A(p: P) -> Number:\n    call:\n        when p.ok:\n            when p.big:\n                \
                  x = S(p)\n            y = S(p)\n";
    let (_, diags) = parse_str(nested);
    assert_eq!(codes(&diags), [Code::UnexpectedToken], "{diags:#?}");
    assert!(diags[0].message.contains("can't go inside"), "{}", diags[0].message);
    let lone = "goal A(p: P) -> Number:\n    call:\n        x = S(p)\n        otherwise:\n            y = S(p)\n";
    let (_, diags) = parse_str(lone);
    assert_eq!(codes(&diags), [Code::UnexpectedToken], "{diags:#?}");
    assert_eq!(diags[0].message, "`otherwise:` needs a `when` arm right before it.");
}

/// AC-SYN-25: `reports = for c in cities: CityReport(c)` is a `for` binding; a second `for` after the `:` is `VL0101`,
/// since `for` lines don't nest (R-SYN-27).
#[test]
fn ac_syn_25_for_binding_parses_and_does_not_nest() {
    let (program, diags) = parse_str(
        "goal A(cities: List<Text>) -> Number:\n    call:\n        reports = for c in cities: CityReport(c)\n",
    );
    assert!(diags.is_empty(), "{diags:#?}");
    let items = &only_goal(&program).call.as_ref().expect("a call block").items;
    let [CallItem::Binding(binding)] = items.as_slice() else {
        panic!("one binding: {items:#?}")
    };
    let each = binding.each.as_ref().expect("a `for` binding");
    let list: Vec<&str> = each.list.segments.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        (
            binding.name.name.as_str(),
            each.item.name.as_str(),
            list.as_slice(),
            binding.callee.name.as_str()
        ),
        ("reports", "c", ["cities"].as_slice(), "CityReport")
    );
    let nested =
        "goal A(xs: List<Text>, ys: List<Text>) -> Number:\n    call:\n        x = for a in xs: for b in ys: F(b)\n";
    let (_, diags) = parse_str(nested);
    assert_eq!(codes(&diags), [Code::UnexpectedToken], "{diags:#?}");
    assert_eq!(
        diags[0].message,
        "I didn't expect `for` here — I was looking for a goal call."
    );
    assert_eq!(&nested[diags[0].span.start..diags[0].span.end], "for");
    assert!(
        nested[..diags[0].span.start].ends_with("xs: "),
        "the second `for` is the one reported"
    );
}

/// AC-GOAL-37's syntax half: `result` in an arm of a block with no `otherwise`, and in a condition (R-GOAL-23).
#[test]
fn ac_goal_37_result_needs_otherwise_and_is_not_a_condition() {
    let arm = "goal A(p: P) -> Number:\n    call:\n        when p.ok:\n            result = S(p)\n";
    let (_, diags) = parse_str(arm);
    assert_eq!(codes(&diags), [Code::UnexpectedToken], "{diags:#?}");
    assert_eq!(
        diags[0].message,
        "`result` needs an `otherwise:` arm that binds it too."
    );
    let cond = "goal A(p: P) -> Number:\n    call:\n        when result.x > 0:\n            x = S(p)\n        \
                otherwise:\n            x = S(p)\n";
    let (_, diags) = parse_str(cond);
    assert_eq!(codes(&diags), [Code::UnexpectedToken], "{diags:#?}");
    assert_eq!(
        diags[0].message,
        "A condition can't use `result`: the goal hasn't made it yet."
    );
    let wired = "goal A(p: P) -> Number:\n    call:\n        when p.ok:\n            result = S(p)\n        \
                 otherwise:\n            result = T(p)\n";
    let (_, diags) = parse_str(wired);
    assert!(diags.is_empty(), "{diags:#?}");
}

/// Review #5: `result` is the last line of its arm too; a line after it would run for nothing (R-GOAL-23, D-192).
#[test]
fn review_5_result_is_the_last_line_of_its_arm() {
    let early = "goal A(p: P) -> Number:\n    call:\n        when p.ok:\n            result = S(p)\n            \
                 x = S(p)\n        otherwise:\n            x = S(p)\n            result = T(p)\n";
    let (_, diags) = parse_str(early);
    assert_eq!(codes(&diags), [Code::UnexpectedToken], "{diags:#?}");
    assert_eq!(diags[0].message, "`result` can only name the last binding.");
    assert_eq!(
        diags[0].help.as_deref(),
        Some("rename this binding, or move it to the end of its arm")
    );
    assert_eq!(&early[diags[0].span.start..diags[0].span.end], "result");
    assert!(diags[0].span.start < early.find("x = S").expect("x"));
}

/// The parser half of AC-TYP-16; the JSON half is in `velme-ir`'s mapping tests.
#[test]
fn ac_typ_16_untyped_parameter_help_names_it() {
    for (params, found) in [("(count)", "`)`"), ("(count, b: Number)", "`,`")] {
        let (_, diags) = parse_str(&format!("goal A{params} -> Number:\n    plan: \"p\"\n"));
        let [diag] = diags.as_slice() else {
            panic!("one diagnostic for {params}: {diags:?}")
        };
        assert_eq!(diag.code, Code::UnexpectedToken);
        assert_eq!(
            diag.message,
            format!("I didn't expect {found} here — I was looking for `:`.")
        );
        assert_eq!(diag.help.as_deref(), Some("give `count` a type, like `count: Number`"));
    }
}

#[test]
fn ac_err_02_every_reserved_word_as_a_name() {
    for kw in Keyword::ALL.iter().filter(|k| k.is_reserved()) {
        let (_, diags) = parse_str(&format!("goal A({kw}: Number) -> Number:\n    plan: \"p\"\n"));
        assert_eq!(codes(&diags), [Code::ReservedWord], "{kw}");
        let (_, diags) = parse_str(&format!("type {kw}:\n    x: Number\n"));
        assert!(codes(&diags).contains(&Code::ReservedWord), "{kw}");
    }
}

#[test]
fn ac_syn_21_effects_line_and_order() {
    let (program, diags) = parse_str("goal G() -> Text:\n    effects fetch, write\n    plan: \"p\"\n");
    assert!(diags.is_empty(), "{diags:?}");
    let effects = only_goal(&program).effects.as_ref().expect("effects");
    assert_eq!(
        effects.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["fetch", "write"]
    );
    let (_, diags) = parse_str("goal G() -> Text:\n    budget fuel=1\n    effects fetch\n    plan: \"p\"\n");
    assert!(
        diags.iter().any(|d| d.code == Code::UnexpectedToken
            && d.help.as_deref()
                == Some(
                    "a goal's parts go in this order: `effects`, `budget`, `call:`, `plan:`, `check:`, `examples:`"
                )),
        "{diags:?}"
    );
}

#[test]
fn ac_syn_22_effect_keywords_and_contextual_names() {
    for word in ["effects", "for", "when", "choose", "otherwise"] {
        let (_, diags) = parse_str(&format!("goal G({word}: Text) -> Text:\n    plan: \"p\"\n"));
        assert!(
            diags.iter().any(|d| d.code == Code::UnexpectedToken),
            "{word}: {diags:?}"
        );
        assert!(!diags.iter().any(|d| d.code == Code::ReservedWord));
    }
    for word in ["clock", "random", "read", "fetch", "write", "given"] {
        let (_, diags) = parse_str(&format!("goal G({word}: Text) -> Text:\n    plan: \"p\"\n"));
        assert!(diags.is_empty(), "{word}: {diags:?}");
    }
}

/// The R-SYN-28 example accepts literal stubs, and rejects a path argument.
#[test]
fn ac_syn_26_given_is_contextual_and_arguments_are_literals() {
    let text = include_str!("../../../tests/golden/parser/accept/given.velme");
    let (ast, diagnostics) = parse_str(text);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let Decl::Goal(goal) = &ast.decls[0] else {
        panic!("goal")
    };
    assert_eq!(goal.examples.as_ref().expect("examples").items[0].given.len(), 1);
    let (_, diagnostics) = parse_str(include_str!("../../../tests/golden/parser/reject/given.velme"));
    assert!(diagnostics.iter().any(|d| d.code == Code::UnexpectedToken));
    let (_, diagnostics) = parse_str("goal Echo(given: Text) -> Text:\n    plan: \"Return given.\"\n");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn ac_syn_28_explicit_header_selects_features() {
    for (header, version, dates, send) in [
        ("", "0.3", false, false),
        ("language: velme/0.3\n", "0.3", false, false),
        ("language: velme/0.4\n", "0.4", true, false),
        ("language: velme/0.5\n", "0.5", true, true),
        ("language: velme/0.6\n", "0.6", true, true),
    ] {
        let (program, diagnostics) = parse_str(header);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let selected = LanguageVersion::of(&program);
        assert_eq!(selected.as_str(), version);
        let features = selected.features();
        assert_eq!(
            (features.dates, features.reserve_map_and_date, features.send),
            (dates, dates, send)
        );
        assert_eq!(
            LanguageVersion::parse_setting(&format!("velme/{version}")).is_some(),
            !send
        );
    }
    let (_, diagnostics) = parse_str("language: velme/0.60\n");
    assert_eq!(codes(&diagnostics), [Code::UnsupportedLanguageVersion]);
    assert!(diagnostics[0].message.contains("velme/0.6"));
    assert_eq!(diagnostics[0].help, None);
}

#[test]
fn ac_syn_29_word_fields() {
    for word in Keyword::ALL {
        let source = format!(
            "language: velme/0.6\ntype Event:\n    {word}: Text\ngoal G(event: Event) -> Event:\n    call:\n        result = Make(event.{word})\n    check:\n        - result.{word} == Event({word}: 'x').{word}\n"
        );
        let (p, d) = parse_str(&source);
        assert!(d.is_empty(), "{word}: {d:?}");
        assert_eq!(p.decls.len(), 2);
    }
    for h in [
        "",
        "language: velme/0.3\n",
        "language: velme/0.4\n",
        "language: velme/0.5\n",
    ] {
        for (word, code) in [("type", Code::UnexpectedToken), ("optional", Code::ReservedWord)] {
            let (_, d) = parse_str(&format!("{h}type Event:\n    {word}: Text\n"));
            assert_eq!(codes(&d), [code]);
            assert_eq!(
                d[0].help,
                Some(format!("fields can be called `{word}` from `language: velme/0.6`").into())
            );
        }
    }
    let (p, d) = parse_str(
        "language: velme/0.6\ntype Event:\n    first: Text\n    type as \"t\": Text\n    goal as \"g\": Text\n",
    );
    assert!(d.is_empty(), "aliased keyword fields after first: {d:?}");
    assert_eq!(p.decls.len(), 1);
    for (src, word) in [
        ("goal G(type: Text) -> Text:\n    plan: 'x'\n", "type"),
        ("goal G(a: A) -> Boolean:\n    check:\n        - a.is empty\n", "empty"),
    ] {
        let src = format!("language: velme/0.6\n{src}");
        let (_, d) = parse_str(&src);
        assert_eq!(codes(&d), [Code::UnexpectedToken]);
        assert!(src[d[0].span.start..].starts_with(word), "{d:?}");
    }
}

#[test]
fn ac_syn_30_word_field_recovery() {
    {
        let header = "language: velme/0.6\n";
        for bad in [
            "goal G() -> A:\n    check:\n        - A(\ntype: 1,\ngoal: a.\ngoal\n",
            "type A:\n    plan: |\n        not a scalar\n",
        ] {
            let (p, d) = parse_str(&format!("{header}{bad}goal Good() -> Text:\n    plan: \"ok\"\n"));
            assert!(!d.is_empty());
            assert_eq!(p.failed.len(), 1, "{header}: {p:?}");
            assert_eq!(only_goal(&p).name.name, "Good");
        }
    }
}

#[test]
fn ac_syn_32_text_delimiters() {
    let plan = |h: &str, lit: &str| parse_str(&format!("language: velme/{h}\ngoal G() -> Text:\n    plan: {lit}\n"));
    for (lit, value) in [
        (r##"'{"type":"#"}'"##, r##"{"type":"#"}"##),
        (r#"'\'\"'"#, "'\""),
        (r#""\'\"""#, "'\""),
    ] {
        let (p, d) = plan("0.6", lit);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(only_goal(&p).plan.as_ref().unwrap().text, value);
    }
    for (v, q) in [("0.6", "'"), ("0.6", "\""), ("0.5", "\""), ("0.4", "\""), ("0.3", "\"")] {
        let (_, d) = plan(v, q);
        assert_eq!(codes(&d), [Code::UnterminatedText]);
        assert_eq!(d[0].message, format!("This text starts with `{q}` but never ends."));
        assert_eq!(
            d[0].help.as_deref(),
            Some(format!("add a `{q}` at the end of the text").as_str())
        );
    }
    assert_eq!(
        plan("0.6", r#"'\q'"#).1[0].message,
        r"`\q` isn't an escape Velme knows."
    );
    let (_, quotes) = plan("0.5", "'x'");
    assert_eq!(codes(&quotes), [Code::UnexpectedToken, Code::UnexpectedToken]);
    assert!(
        quotes
            .iter()
            .all(|d| d.help.as_deref() == Some("single quotes need `language: velme/0.6`"))
    );
    for (v, lit) in [("0.5", r#""\'""#), ("0.6", r#"'\q'"#)] {
        assert_eq!(codes(&plan(v, lit).1), [Code::UnexpectedToken]);
    }
    assert_eq!(
        codes(&parse_str("language: velme/0.5\ntype A:\n    x as \"y\": Text\n").1),
        [Code::UnexpectedToken]
    );
}

#[test]
fn scalar_domain_does_not_start_record_fields() {
    let (_, d) = parse_str("type Age = Number where value > 0\n    check:\n");
    assert!(!d.is_empty());
    assert!(d.iter().all(|diag| {
        !diag
            .help
            .as_deref()
            .unwrap_or_default()
            .contains("fields can be called")
    }));
}

/// Review A F1: a line already in error gets no second error about fields, and a line has one gate.
#[test]
fn ac_syn_29_review_a_f1_no_field_gate_off_a_field_position() {
    let goal = "goal G(a: Text) -> Text:\n";
    for (body, at) in [
        (format!("{goal}    call:\n        x = H(a: a, type: a)\n"), ": a, type"),
        (
            "goal G(a: List(Text), type: Text) -> Text:\n    plan: \"x\"\n".to_owned(),
            "(Text)",
        ),
        (
            format!("{goal}    check:\n        - A(x \"a\", type: \"b\") == result\n"),
            "\"a\"",
        ),
        (
            format!("{goal}    budget: (fuel: 1, goal: 2)\n    plan: \"x\"\n"),
            ": (fuel",
        ),
    ] {
        let src = format!("language: velme/0.5\n{body}");
        let (_, d) = parse_str(&src);
        assert_eq!(codes(&d), [Code::UnexpectedToken], "{body}");
        assert!(src[d[0].span.start..].starts_with(at), "{d:?}");
        assert!(!d[0].help.as_deref().unwrap_or_default().contains("0.6"), "{d:?}");
    }
    // A field position reached before the line fails is its first error.
    for body in [
        "type A:\n    type: Text Text\n",
        "type A:\n    type as \"t\": Text\n",
        "goal G(a: A) -> Boolean:\n    check:\n        - A(type: 1, goal: 2) == a\n",
    ] {
        let (_, d) = parse_str(&format!("language: velme/0.5\n{body}"));
        assert_eq!(codes(&d), [Code::UnexpectedToken], "{body}");
        assert_eq!(
            d[0].help.as_deref(),
            Some("fields can be called `type` from `language: velme/0.6`")
        );
    }
}

/// Review A F2: `\'` in an unclosed `"` text is reported beside `VL0105`, not in place of it.
#[test]
fn ac_syn_32_review_a_f2_unclosed_text_keeps_its_message() {
    let (_, d) = parse_str("language: velme/0.5\ngoal G() -> Text:\n    plan: \"it\\'s\n");
    assert_eq!(codes(&d), [Code::UnterminatedText, Code::UnexpectedToken]);
    assert_eq!(d[0].message, "This text starts with `\"` but never ends.");
    assert_eq!(d[1].message, r"`\'` isn't an escape Velme knows.");
}

/// Review A F3: a `language` line that declares no supported version never tells the file to switch to 0.6.
#[test]
fn ac_syn_29_review_a_f3_no_switch_help_under_a_broken_header() {
    let body = "type A:\n    x as \"y\": Text\n    type: Text\n    pure: Text\ngoal G(a: A) -> Text:\n    plan: 'x'\n";
    for header in [
        " language: velme/0.6\n",
        "language velme/0.6\n",
        "language: velme/0.7\n",
    ] {
        let (_, d) = parse_str(&format!("{header}{body}"));
        assert!(d.iter().filter(|d| d.is_error()).count() > 1, "{header}: {d:?}");
        if header.contains("0.6") {
            assert!(
                d.iter()
                    .all(|d| !d.help.as_deref().unwrap_or_default().contains("velme/0.6"))
            );
        }
        let text = format!("{}{}", d[0].message, d[0].help.as_deref().unwrap_or_default());
        assert!(!text.contains("switch to") && !text.contains("need"), "{text}");
    }
}

/// Review A F4: an unfinished `a.` in an open bracket doesn't swallow the next declaration (R-SYN-17).
#[test]
fn ac_syn_30_review_a_f4_declaration_after_a_trailing_dot() {
    for header in [
        "",
        "language: velme/0.4\n",
        "language: velme/0.5\n",
        "language: velme/0.6\n",
    ] {
        let (p, d) = parse_str(&format!(
            "{header}goal G() -> Text:\n    check:\n        - result == (a.\n\ngoal Good() -> Text:\n    plan: \"ok\"\n\ngoal H() -> Text:\n    call:\n        result = Good()\n"
        ));
        assert_eq!(codes(&d), [Code::UnexpectedToken], "{header}");
        assert_eq!(decl_names(&p), ["Good", "H"], "{header}");
    }
}

/// D-412. Keep the diagnostics of d67375e1, allowing only the additional version hints.
#[test]
fn review_older_recovery() {
    let check = |case: &str, source: &str, expected: &[(Code, usize, usize, &str, Option<&str>)]| {
        let (_, diagnostics) = parse_str(source);
        let actual = diagnostics
            .iter()
            .map(|d| {
                let help = d.help.as_deref().filter(|h| !h.contains("velme/0.6"));
                (d.code, d.span.start, d.span.end, d.message.as_str(), help)
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected, "review {case}");
    };
    check(
        "2",
        "language: velme/0.5\ntype T:\n    a: Number\n goal G(t: T) -> Text:\n    plan: |\n        Don't round. Use $ for money.\n        Say \"hi.\n",
        &[
            (
                Code::InconsistentIndentation,
                42,
                43,
                "This line's indentation doesn't line up with the lines above it.",
                Some("indent it exactly as far as the line it belongs with"),
            ),
            (
                Code::UnexpectedToken,
                43,
                47,
                "I didn't expect `goal` here — I was looking for a name.",
                None,
            ),
        ],
    );
    check(
        "3a",
        "language: velme/0.5\ngoal G(o: T) -> Text:\n    call:\n        x = B(o.goal\n        y = B(\"k\")\n",
        &[(
            Code::UnexpectedToken,
            68,
            72,
            "I didn't expect `goal` here — I was looking for a name.",
            None,
        )],
    );
    check(
        "3b",
        "language: velme/0.5\ntype T:\n    a: Number\n  empty: List<>\n",
        &[
            (
                Code::InconsistentIndentation,
                42,
                44,
                "This line's indentation doesn't line up with the lines above it.",
                Some("indent it exactly as far as the line it belongs with"),
            ),
            (
                Code::UnexpectedToken,
                44,
                49,
                "I didn't expect `empty` here — I was looking for a name.",
                None,
            ),
        ],
    );
    check(
        "6",
        "language: velme/0.5\ntype T:\n    a as: Text\n",
        &[(
            Code::UnexpectedToken,
            34,
            36,
            "I didn't expect `as` here — I was looking for `:`.",
            None,
        )],
    );
    check(
        "7",
        "language: velme/0.5\ngoal G() -> I:\n    check:\n        - result == == I(module: \"a\")\n",
        &[
            (
                Code::UnexpectedToken,
                66,
                68,
                "I didn't expect `==` here — I was looking for an expression.",
                None,
            ),
            (
                Code::ReservedWord,
                71,
                77,
                "`module` is coming in a later Velme version — try another name.",
                None,
            ),
        ],
    );
    check(
        "8",
        "language: velme/0.5\ngoal B(x: Text) -> Text:\n    examples:\n        - B('a) == \"b\"\n        - B(\"c\") == \"d\"\n        - B(\"e\" == \"f\"\n",
        &[
            (Code::UnexpectedToken, 71, 72, "I didn't expect `'` here.", None),
            (
                Code::UnexpectedToken,
                122,
                124,
                "I didn't expect `==` here — I was looking for `)` or `,`.",
                None,
            ),
        ],
    );
    check(
        "9",
        " language: velme/0.5\ntype T:\n    optional: Text\n",
        &[
            (
                Code::InconsistentIndentation,
                1,
                1,
                "This line is indented more than I expected.",
                Some("line it up with the line above, or end the line above with `:` to start a block"),
            ),
            (
                Code::ReservedWord,
                33,
                41,
                "`optional` is coming in a later Velme version — try another name.",
                None,
            ),
        ],
    );
    check(
        "9late",
        "type T:\n    optional: Text\nlanguage: velme/0.5\n",
        &[
            (
                Code::ReservedWord,
                12,
                20,
                "`optional` is coming in a later Velme version — try another name.",
                None,
            ),
            (
                Code::UnexpectedToken,
                27,
                46,
                "The `language:` line has to be the first line of the file.",
                Some("move it to the top of the file"),
            ),
        ],
    );
    check(
        "F1",
        "language: velme/0.5\ngoal G(a: Text) -> Text:\n    call:\n        x = H(a: a, type: a)\n",
        &[(
            Code::UnexpectedToken,
            70,
            71,
            "I didn't expect `:` here — I was looking for `(`, `)`, `,` or `.`.",
            None,
        )],
    );
    check(
        "F1param",
        "language: velme/0.5\ngoal G(a: List(Text), type: Text) -> Text:\n    plan: \"x\"\n",
        &[(
            Code::UnexpectedToken,
            34,
            35,
            "I didn't expect `(` here — I was looking for `)`, `,`, `<`, `?` or `where`.",
            None,
        )],
    );
    check(
        "F2",
        "language: velme/0.5\ngoal G() -> Text:\n    plan: \"it\\'s\n",
        &[
            (
                Code::UnterminatedText,
                48,
                54,
                "This text starts with `\"` but never ends.",
                Some("add a `\"` at the end of the text"),
            ),
            (
                Code::UnexpectedToken,
                51,
                53,
                "`\\'` isn't an escape Velme knows.",
                Some("use `\\\"`, `\\\\`, `\\n`, `\\t` or `\\u{…}`, or write `\\\\` for a backslash"),
            ),
        ],
    );
    check(
        "F3",
        " language: velme/0.6\ngoal G() -> Text:\n    plan: 'x'\n",
        &[
            (
                Code::InconsistentIndentation,
                1,
                1,
                "This line is indented more than I expected.",
                Some("line it up with the line above, or end the line above with `:` to start a block"),
            ),
            (Code::UnexpectedToken, 49, 50, "I didn't expect `'` here.", None),
            (Code::UnexpectedToken, 51, 52, "I didn't expect `'` here.", None),
        ],
    );
    check(
        "F3colon",
        "language velme/0.6\ngoal G() -> Text:\n    plan: 'x'\n",
        &[
            (
                Code::UnexpectedToken,
                9,
                14,
                "I didn't expect `velme` here — I was looking for `:`.",
                None,
            ),
            (Code::UnexpectedToken, 47, 48, "I didn't expect `'` here.", None),
            (Code::UnexpectedToken, 49, 50, "I didn't expect `'` here.", None),
        ],
    );
    check(
        "F4",
        "language: velme/0.5\ngoal Bad(a: T) -> Text:\n    check:\n        - result == (a.\ngoal Good() -> Text:\n    plan: \"ok\"\n",
        &[(
            Code::UnexpectedToken,
            79,
            79,
            "I didn't expect the end of the line here — I was looking for a name.",
            None,
        )],
    );
}

#[test]
fn review_2_nested_goal_keeps_its_plan() {
    for indent in [" ", "    "] {
        let text = format!(
            "language: velme/0.6\ntype T:\n    a: Number\n{indent}goal G(t: T) -> Text:\n    plan: |\n        Don't round. Use $ for money.\n        Say \"hi.\n"
        );
        let (tokens, ds) = velme_syntax::lex(&SourceFile::new("test", &text));
        assert!(
            tokens
                .iter()
                .any(|t| matches!(&t.kind, velme_syntax::TokenKind::BlockText(body) if body.contains("Don't")))
        );
        assert!(
            ds.iter().all(|d| d.span.start < text.find("Don't").expect("plan")),
            "{ds:?}"
        );
    }
}

#[test]
fn review_6_missing_json_key() {
    let (_, ds) = parse_str("language: velme/0.6\ntype T:\n    a as: Text\n");
    assert_eq!(
        ds[0].message,
        "I didn't expect `:` here — I was looking for a quoted JSON key."
    );
}

#[test]
fn review_7_reserved_field_after_error() {
    let (_, ds) = parse_str("language: velme/0.6\ngoal G() -> I:\n    check:\n        - result == == I(module: 'a')\n");
    assert_eq!(codes(&ds), [Code::UnexpectedToken]);
}

#[test]
fn review3_domain_goal_field() {
    let (_, d) = parse_str("language: velme/0.6\ntype T where value.goal != '':\n    goal: Text\n    optional: Text\n");
    assert!(d.is_empty(), "{d:?}");
}

#[test]
fn review3_plan_sentinel() {
    for prefix in ["", "    goal as 'g': Text\n", "    type as 't': Text\n"] {
        let source = format!("language: velme/0.6\ntype T:\n{prefix}    plan: |\n        $bad\n");
        let (_, d) = parse_str(&source);
        assert!(
            d.iter()
                .any(|e| source[e.span.start..].starts_with('$') && e.message.contains('$')),
            "{prefix} {d:?}"
        );
    }
}

#[test]
fn review3_later_carriage_return() {
    let (_, d) = parse_str("language: velme/0.6\ntype T:\n    optional: Text\n# end\r");
    assert_eq!(codes(&d), [Code::UnexpectedToken]);
}

#[test]
fn review3_header_help() {
    for version in ["0.5", "0.60"] {
        let (_, d) = parse_str(&format!(
            "language: velme/{version}\ntype T:\n    optional: Text\ngoal G() -> Text:\n    plan: |\n        language 0.6\n"
        ));
        assert!(
            d.iter()
                .any(|e| e.help.as_deref() == Some("fields can be called `optional` from `language: velme/0.6`")),
            "{d:?}"
        );
    }
}

#[test]
fn review3_alias_help() {
    for (body, expected) in [
        ("type T:\n    x as 'y': Text", true),
        ("type T as 'y':\n    x: Text", false),
    ] {
        let (_, d) = parse_str(&format!("language: velme/0.5\n{body}\n"));
        assert_eq!(
            d.iter()
                .any(|e| e.help.as_deref() == Some("a JSON key needs `language: velme/0.6`")),
            expected,
            "{d:?}"
        );
    }
}

#[test]
fn review3_as_is_a_declaration_name() {
    for decl in [
        "type as:\n    x: Text",
        "goal as() -> Text:\n    plan: |\n        $prose",
    ] {
        let (program, d) = parse_str(&format!("language: velme/0.6\n{decl}\n"));
        assert_eq!(program.decls.len(), 1, "{d:?}");
    }
}

#[test]
fn review6_words() {
    for word in Keyword::ALL {
        for alias in ["", " as\"g\""] {
            for depth in [30, 31] {
                let source = |name: &str| {
                    format!(
                        "language: velme/0.6\ntype T where value.{name} == T({name}: true).{name}:\n    {name}{alias}: {}Text{}\ngoal G(t: T) -> Boolean:\n    call:\n        x = H(T({name}: true), t.{name})\n    plan: |\n        $literal\n    check:\n        - result == {}\n        - result == {}\n",
                        "List<".repeat(depth),
                        ">".repeat(depth),
                        vec![format!("t.{name}"); 30].join(" and "),
                        vec![format!("t.{name}"); 88].join(" or ")
                    )
                };
                let diagnostic = |name: &str| {
                    let text = source(name);
                    let (_, d) = parse_str(&text);
                    d.into_iter()
                        .map(|e| (e.code, e.message, text[e.span.start..e.span.end].to_owned()))
                        .collect::<Vec<_>>()
                };
                let plain = diagnostic("key");
                assert_eq!(plain.len(), depth - 30, "{plain:?}");
                assert_eq!(diagnostic(word.as_str()), plain, "{word} {depth}");
            }
        }
    }
}

#[test]
fn review6_budget() {
    for word in ["if", "some", "every", "and"] {
        let expr = vec![format!("t.{word}"); 88].join(" or ");
        let (_, d) = parse_str(&format!(
            "language: velme/0.6\ngoal G(t: T) -> Boolean:\n    check:\n        - result == {expr}\n"
        ));
        assert!(d.is_empty(), "{word} {d:?}");
    }
}

#[test]
fn review6_warning() {
    let (_, d) = parse_str("language: velme/0.6 # \u{202e}\ntype T:\n    optional: Text\n");
    assert_eq!(d.len(), 1, "{d:?}");
    assert!(!d[0].is_error());
}

#[test]
fn review6_indent() {
    let (p, d) = parse_str("language: velme/0.6\n    junk\ngoal G() -> Text:\n    effects send\n    plan: 'ok'\n");
    assert!(p.header.is_some() && !d.is_empty(), "{p:?} {d:?}");
}

#[test]
fn review6_header_candidate() {
    let (_, d) = parse_str(
        "language: velme/0.5\ntype T:\n    optional: Text\n    language: Number\ngoal G(velme: Number) -> T:\n    check:\n        - result == T(optional: \"x\",\n            language: velme/0.6,)\n",
    );
    assert!(
        d.iter().any(|e| e.help.as_deref().is_some_and(|s| s.contains("0.6"))),
        "{d:?}"
    );
}

#[test]
fn review6_cr() {
    let (_, d) = parse_str("## doc\rlanguage: velme/0.6\rtype T:\n    optional: Text\n");
    assert!(codes(&d).contains(&Code::ReservedWord), "{d:?}");
}

#[test]
fn review6_plan_suffix() {
    for line in ["call:\n        when t.plan", "check:\n        - t.plan"] {
        let s = format!("language: velme/0.6\ngoal G(t: T) -> Text:\n    {line}: |\n                    $bad\n");
        assert!(parse_str(&s).1.iter().any(|e| e.message.contains('$')), "{s}");
    }
}

#[test]
fn review6_nested() {
    for word in Keyword::ALL {
        let s = format!(
            "language: velme/0.6\ntype T:\n    goal G() -> Text:\n        plan: |\n            $ok\n    {word}: |\n        $bad\n"
        );
        let (_, d) = parse_str(&s);
        assert_eq!(
            d.iter()
                .filter(|e| e.message.contains('$'))
                .map(|e| e.span.start)
                .collect::<Vec<_>>(),
            [s.find("$bad").expect("quote")],
            "{s} {d:?}"
        );
        assert!(!codes(&d).contains(&Code::ReservedWord));
    }
}

#[test]
fn review6_positional() {
    for line in [
        "call:\n        result = H(type: x)",
        "examples:\n        - G(type: x) == x",
        "examples:\n        - G() == 1 given:\n            read_text(type: x) == 1",
        "check:\n        - (type: x)",
        "check:\n        - [type: x]",
    ] {
        let (_, d) = parse_str(&format!("language: velme/0.5\ngoal G() -> Text:\n    {line}\n"));
        assert!(
            !d.is_empty() && !d.iter().any(|e| e.help.as_deref().is_some_and(|s| s.contains("0.6"))),
            "{line} {d:?}"
        );
    }
}

#[test]
fn review6_nonrecord() {
    for body in [
        "type Age = Number where value > 0\n    optional: Text",
        "type T:\n    goal G(optional: Text) -> Text:\n        plan: \"x\"",
    ] {
        let (_, d) = parse_str(&format!("language: velme/0.5\n{body}\n"));
        assert!(
            !d.iter().any(|e| e.help.as_deref().is_some_and(|s| s.contains("0.6"))),
            "{body} {d:?}"
        );
    }
}

#[test]
fn review6_quotes() {
    for body in ["plan: '$'", "check:\n        - result == ''"] {
        let text = format!("language: velme/0.5\ngoal G() -> Text:\n    {body}\n");
        let (_, d) = parse_str(&text);
        assert!(
            d.iter().any(|e| e.span.start == text.find('\'').expect("quote")
                && e.help.as_deref() == Some("single quotes need `language: velme/0.6`")),
            "{d:?}"
        );
        assert!(parse_str(&text.replace("0.5", "0.6")).1.is_empty());
    }
}

#[test]
fn review6_upgrade_and_recovery() {
    for word in Keyword::ALL {
        for alias in ["", " as\"wire\""] {
            let body = format!(
                "type T:\n    {word}{alias}: Text\ngoal G(t: T) -> Text:\n    check:\n        - result == T({word}: t.{word}).{word}\n"
            );
            let modern = format!("language: velme/0.6\n{body}");
            assert!(parse_str(&modern).1.is_empty(), "{modern}");
            for minor in 1..=5 {
                let old = modern.replacen("0.6", &format!("0.{minor}"), 1);
                let errors = parse_str(&old).1;
                assert!(
                    errors
                        .iter()
                        .any(|e| e.help.as_deref().is_some_and(|h| h.contains("0.6"))),
                    "{old} {errors:?}"
                );
            }
            for indent in ["    ", "        "] {
                let diagnostics = |name: &str| {
                    let text = format!(
                        "language: velme/0.6\ntype T:\n    first: Text\n{indent}goal G() -> Text:\n        plan: |\n            $ok\n    {name}{alias}: Text\n"
                    );
                    let start = text.rfind(&format!("    {name}{alias}:")).expect("field") + 4;
                    let offset = |p: usize| if p > start { p + 3 - name.len() } else { p };
                    parse_str(&text)
                        .1
                        .into_iter()
                        .map(|e| (e.code, e.message, offset(e.span.start), offset(e.span.end)))
                        .collect::<Vec<_>>()
                };
                assert_eq!(diagnostics(word.as_str()), diagnostics("key"), "{word}");
            }
        }
    }
}
