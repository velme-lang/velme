//! The IR validator (`compiler/21` §6–7): the golden accept/reject corpus and the criteria of `compiler/21` it owns.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};

use proptest::prelude::*;
use serde_json::{Value, json};
use velme_builtins::BUILTINS_VERSION;
use velme_builtins::limits::MAX_LIST_SIZE;
use velme_diagnostics::render::{JsonDiagnostic, LineIndex, render_human};
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::limits::{
    MAX_COLLECTION_NESTING, MAX_DEPTH, MAX_FN_DEPTH, MAX_IR_BYTES, MAX_LIST_ITEMS, MAX_MAP_PAIRS, MAX_NODES,
    MAX_TEXT_BYTES,
};
use velme_ir::{
    CallNode, CheckScope, Fingerprint, Goal, IR_VERSION, MAX_JSON_DEPTH, Node, Origin, Request, ReservedKeys, ValidIr,
    from_json_str, signature, validate, validate_detailed,
};
use velme_sema::hir::{GoalId, Program, Type as HirType};
use velme_sema::{SourceFile, analyze};
use velme_test_support::calls;

fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn program(text: &str) -> Program {
    let (program, diags) = analyze(&SourceFile::new("test.velme", text));
    assert!(diags.iter().all(|d| !d.is_error()), "{diags:#?}");
    program.expect("a program without errors")
}

/// The program of the golden IR corpus.
fn goals() -> Program {
    program(&read(&repo("tests/golden/ir/goals.velme")))
}

fn goal_id(program: &Program, name: &str) -> GoalId {
    GoalId(
        program
            .goals
            .iter()
            .position(|g| g.name == name)
            .unwrap_or_else(|| panic!("no goal {name}")),
    )
}

/// The compiler's call section of `goal` (R-CMP-08).
fn compiler_calls(program: &Program, goal: &str) -> Vec<CallNode> {
    calls(program, goal_id(program, goal)).expect("a checked goal has a call section")
}

fn run(program: &Program, goal: &str, origin: Origin, text: &str) -> Result<ValidIr, Vec<Diagnostic>> {
    let calls = compiler_calls(program, goal);
    let request = Request {
        program,
        goal: goal_id(program, goal),
        calls: &calls,
        origin,
    };
    validate(text, &request)
}

fn accepts(program: &Program, goal: &str, text: &str) -> ValidIr {
    run(program, goal, Origin::Complete, text).unwrap_or_else(|d| panic!("{d:#?}"))
}

/// The one diagnostic `text` is rejected with; its code must be `code`.
fn rejects(program: &Program, goal: &str, origin: Origin, text: &str, code: Code) -> Diagnostic {
    let diags = run(program, goal, origin, text).expect_err("rejected");
    assert_eq!(diags.len(), 1, "{diags:#?}");
    let diag = diags.into_iter().next().expect("one diagnostic");
    assert_eq!(diag.code, code, "{diag:#?}");
    diag
}

fn invalid(program: &Program, goal: &str, text: &str) -> Diagnostic {
    rejects(program, goal, Origin::Complete, text, Code::IRInvalid)
}

/// `diag` points at `path` (R-IR-19).
fn at(diag: &Diagnostic, path: &str) {
    assert!(
        diag.notes.first().is_some_and(|n| n == &format!("at `{path}`")),
        "{diag:#?}"
    );
}

fn golden(name: &str) -> Value {
    from_json_str(
        &read(&repo(&format!("tests/golden/ir/accept/{name}.json"))),
        ReservedKeys::Reject,
    )
    .expect("golden parses")
}

/// `value` with the member at `pointer` replaced by `with`.
fn edit(mut value: Value, pointer: &str, with: Value) -> String {
    *value.pointer_mut(pointer).unwrap_or_else(|| panic!("no {pointer}")) = with;
    value.to_string()
}

/// A goal document for the test programs below.
fn document(goal: &str, inputs: Value, output: Value, body: &str) -> String {
    format!(
        r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "{goal}", "types": {{}},
            "domains": {{}}, "inputs": {inputs}, "output": {output}, "body": {body}}}"#
    )
}

const NUMBER: &str = r#"{"kind": "literal", "type": {"t": "Number"}, "value": 1}"#;

// ---- golden corpus ----

#[test]
fn golden_ir_validates() {
    let program = goals();
    insta::glob!("../../../tests/golden/ir/accept", "*.json", |path| {
        let text = read(path);
        let goal: Goal = from_json_str(&text, ReservedKeys::Reject).expect("golden parses");
        let valid = accepts(&program, &goal.goal, &text);
        assert_eq!(valid.goal(), &goal);
        // The hash a back end keeps what it made of the goal by (D-133).
        assert_eq!(
            valid.fingerprint(),
            Some(Fingerprint::of(&goal).expect("a canonical form"))
        );
    });
}

#[test]
fn candidates_get_the_compiler_calls_joined_in() {
    // R-CMP-08: the reply is the tail only; the validated goal carries the compiler's call section.
    let program = goals();
    let mut candidate = golden("player_summary");
    candidate.as_object_mut().expect("object").remove("calls");
    let valid = run(
        &program,
        "BuildPlayerSummary",
        Origin::Candidate,
        &candidate.to_string(),
    )
    .expect("valid");
    assert_eq!(valid.into_goal().calls, compiler_calls(&program, "BuildPlayerSummary"));
}

/// Rejecting golden IR: each file is validated against the goal it names (or `FindBadge`), and its diagnostics are
/// snapshotted as rendered text and `--json` (R-QA-05).
#[test]
fn golden_ir_rejects() {
    let source = read(&repo("tests/golden/ir/goals.velme"));
    let program = goals();
    insta::glob!("../../../tests/golden/ir/reject", "*.json", |path| {
        let text = read(path);
        let named = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["goal"].as_str().map(str::to_owned))
            .filter(|g| program.goals.iter().any(|p| &p.name == g));
        let goal = named.as_deref().unwrap_or("FindBadge");
        let diags = run(&program, goal, Origin::Complete, &text).expect_err("rejected");
        let file = "tests/golden/ir/goals.velme";
        let lines = LineIndex::new(&source);
        let json: Vec<_> = diags.iter().map(|d| JsonDiagnostic::new(d, file, &lines)).collect();
        insta::assert_snapshot!(format!(
            "{}\n{}",
            render_human(&diags, file, Some(&source), false),
            serde_json::to_string_pretty(&json).expect("diagnostics serialize")
        ));
    });
}

// ---- compiler/21 criteria ----

/// AC-BLT-23, the builtin's side of AC-IR-26: IR `decode` whose `as` is optional at the top level yields `VL0402`, one
/// naming a Domain `VL0401`.
#[test]
fn ac_blt_23_decode_as_optional_or_a_domain_is_rejected() {
    let program = goals();
    let good = golden("parse_scores");
    let optional = edit(
        good.clone(),
        "/body/as",
        json!({"t": "Optional", "of": {"t": "Number"}}),
    );
    rejects(&program, "ParseScores", Origin::Complete, &optional, Code::IRInvalid);
    let domain = edit(good, "/body/as", json!({"t": "Domain", "name": "Age"}));
    rejects(
        &program,
        "ParseScores",
        Origin::Complete,
        &domain,
        Code::IRSchemaInvalid,
    );
}

/// AC-IR-26 and AC-BLT-23: a `decode` into a reachable record is a `T?`; an `as` that is optional at the top level
/// or names an unreachable record is `VL0402` at its path, a Domain `VL0401`, and `text` must be a `Text`.
#[test]
fn ac_ir_26_decode_validates_as_an_optional_of_a_reachable_record() {
    let program = goals();
    let good = golden("parse_scores");
    let valid = accepts(&program, "ParseScores", &good.to_string());
    assert!(matches!(valid.goal().body, velme_ir::Node::Decode { .. }));
    // Optional at the top level.
    let optional = edit(
        good.clone(),
        "/body/as",
        json!({"t": "Optional", "of": {"t": "Record", "name": "Scores"}}),
    );
    at(
        &rejects(&program, "ParseScores", Origin::Complete, &optional, Code::IRInvalid),
        "/body/as",
    );
    // A record the goal doesn't reach.
    let unreachable = edit(good.clone(), "/body/as", json!({"t": "Record", "name": "Player"}));
    at(
        &rejects(&program, "ParseScores", Origin::Complete, &unreachable, Code::IRInvalid),
        "/body/as/name",
    );
    // A Domain in `as` is not a body annotation (R-IR-25): the schema stage.
    let domain = edit(good.clone(), "/body/as", json!({"t": "Domain", "name": "Age"}));
    rejects(
        &program,
        "ParseScores",
        Origin::Complete,
        &domain,
        Code::IRSchemaInvalid,
    );
    // The text is a Text.
    let number_text = edit(good, "/body/text", serde_json::from_str(NUMBER).expect("JSON"));
    at(
        &rejects(&program, "ParseScores", Origin::Complete, &number_text, Code::IRInvalid),
        "/body/text",
    );
}

#[test]
fn ac_ir_02_calls_from_synthesized_ir_are_rejected() {
    calls_from_synthesized_ir_are_rejected();
}

/// The composite `BuildPlayerSummary`'s candidate sending calls is `VL0402` (D-138: the body of AC-IR-02).
#[test]
fn ac_goal_09_synthesized_ir_of_a_composite_goal_with_a_call_is_rejected() {
    calls_from_synthesized_ir_are_rejected();
}

/// A candidate's `calls` section, or a `call` node anywhere in a body, is `VL0402` at its path.
fn calls_from_synthesized_ir_are_rejected() {
    let program = goals();
    // A candidate that sends the call section itself.
    let with_calls = read(&repo("tests/golden/ir/accept/player_summary.json"));
    let diag = rejects(
        &program,
        "BuildPlayerSummary",
        Origin::Candidate,
        &with_calls,
        Code::IRInvalid,
    );
    at(&diag, "/calls");
    // A `call` node inside the body, from a candidate or in a complete goal (INV-6).
    let call = json!({"kind": "call", "binding": "b", "goal": "CalculateScore", "goal_signature": "b3:00",
                      "args": [{"kind": "input", "name": "player"}]});
    let text = edit(golden("find_badge"), "/body/then", call.clone());
    for origin in [Origin::Candidate, Origin::Complete] {
        let diag = rejects(&program, "FindBadge", origin, &text, Code::IRInvalid);
        at(&diag, "/body/then");
        assert!(diag.message.contains("`CalculateScore`"), "{diag:#?}");
    }
    let text = edit(golden("player_summary"), "/calls/0/args/0", call);
    at(&invalid(&program, "BuildPlayerSummary", &text), "/calls/0/args/0");
}

#[test]
fn ac_ir_03_body_type_must_be_the_output_type() {
    let program = goals();
    let text = edit(
        golden("find_badge"),
        "/body",
        serde_json::from_str(NUMBER).expect("JSON"),
    );
    let diag = invalid(&program, "FindBadge", &text);
    at(&diag, "/body");
    assert!(
        diag.message.contains("Number") && diag.message.contains("Text"),
        "{diag:#?}"
    );
}

#[test]
fn ac_ir_04_unknown_builtin_is_named() {
    let program = goals();
    let text = edit(golden("find_badge"), "/body/else/then/name", json!("sqrt"));
    let diag = invalid(&program, "FindBadge", &text);
    at(&diag, "/body/else/then/name");
    assert!(diag.message.contains("`sqrt`"), "{diag:#?}");
    // A collection primitive is a node of its own, not a `builtin` call.
    let text = edit(golden("find_badge"), "/body/else/then/name", json!("map"));
    invalid(&program, "FindBadge", &text);
}

#[test]
fn literal_over_the_item_limit_still_reports_a_wrong_item() {
    let program = program(LIMITS);
    // Above both the §7 literal limit and `max_list_size`, which the D-23 decoder checks after the items.
    let mut items = vec![json!(0); usize::try_from(MAX_LIST_SIZE).expect("small") + 1];
    items[0] = json!("x");
    let body = json!({"kind": "literal", "type": {"t": "List", "of": {"t": "Number"}}, "value": items});
    let text = limit_doc("Nested", json!({"t": "List", "of": {"t": "Number"}}), &body.to_string());
    let diags = run(&program, "Nested", Origin::Complete, &text).expect_err("rejected");
    let notes: Vec<&String> = diags.iter().flat_map(|d| &d.notes).collect();
    assert!(notes.iter().any(|n| *n == "at `/body/value/0`"), "{diags:#?}");
    assert!(diags.iter().any(|d| d.message.contains("isn't Number")), "{diags:#?}");
}

#[test]
fn ac_blt_08_ir_calling_an_unknown_builtin_is_ir_invalid() {
    let program = goals();
    let text = edit(golden("find_badge"), "/body/else/then/name", json!("median"));
    assert_eq!(invalid(&program, "FindBadge", &text).code, Code::IRInvalid);
}

const LIMITS: &str = "\
goal Nodes(xs: List<Number>) -> List<List<Number>>:\n    plan: \"Test.\"\n\n\
goal Deep(xs: List<Number>) -> List<Number?>:\n    plan: \"Test.\"\n\n\
goal Nested(xs: List<Number>) -> List<Number>:\n    plan: \"Test.\"\n\n\
goal Words(xs: List<Number>) -> Text:\n    plan: \"Test.\"\n";

fn limit_doc(goal: &str, output: Value, body: &str) -> String {
    document(
        goal,
        json!([["xs", {"t": "List", "of": {"t": "Number"}}]]),
        output,
        body,
    )
}

/// Accepted at `at`; one past it is `VL0402` naming the limit.
fn limit(program: &Program, goal: &str, doc: impl Fn(usize) -> String, at: usize) {
    accepts(program, goal, &doc(at));
    let diag = invalid(program, goal, &doc(at + 1));
    assert!(diag.message.contains(&at.to_string()), "{diag:#?}");
}

#[test]
fn ac_ir_05_each_limit_is_inclusive() {
    let program = program(LIMITS);
    let numbers = json!({"t": "List", "of": {"t": "Number"}});
    // Nodes: an outer list of ten lists of literals, `n` nodes in all.
    let nodes = |n: usize| {
        let inner = |len: usize| {
            format!(
                r#"{{"kind": "list", "of": {{"t": "Number"}}, "items": [{}]}}"#,
                vec![NUMBER; len].join(",")
            )
        };
        let mut left = n - 11;
        let lists: Vec<String> = (0..10)
            .map(|_| {
                let len = left.min(MAX_LIST_ITEMS - 1);
                left -= len;
                inner(len)
            })
            .collect();
        assert_eq!(left, 0);
        let body = format!(r#"{{"kind": "list", "of": {numbers}, "items": [{}]}}"#, lists.join(","));
        limit_doc("Nodes", json!({"t": "List", "of": numbers}), &body)
    };
    limit(&program, "Nodes", nodes, MAX_NODES);
    // Depth: `let`s around a literal, the shape that nests JSON deepest per expression.
    let deep = |depth: usize| {
        let mut body =
            r#"{"kind": "literal", "type": {"t": "List", "of": {"t": "Optional", "of": {"t": "Number"}}}, "value": [1]}"#
                .to_owned();
        for _ in 1..depth {
            body = format!(r#"{{"kind": "let", "bind": [["x", {body}]], "body": {{"kind": "local", "name": "x"}}}}"#);
        }
        limit_doc(
            "Deep",
            json!({"t": "List", "of": {"t": "Optional", "of": {"t": "Number"}}}),
            &body,
        )
    };
    limit(&program, "Deep", deep, MAX_DEPTH);
    // Collection nesting (D-79): a `filter` whose lambda holds `all`s, each inside the last one's lambda.
    let nested = |n: usize| {
        let mut body = format!(
            r#"{{"kind": "binary", "op": "gt", "left": {{"kind": "local", "name": "p{}"}}, "right": {NUMBER}}}"#,
            n - 1
        );
        for i in (0..n).rev() {
            let kind = if i == 0 { "filter" } else { "all" };
            body = format!(
                r#"{{"kind": "{kind}", "list": {{"kind": "input", "name": "xs"}}, "fn": {{"param": "p{i}", "body": {body}}}}}"#
            );
        }
        limit_doc("Nested", numbers.clone(), &body)
    };
    limit(&program, "Nested", nested, MAX_COLLECTION_NESTING);
    // Items of a `list` node, and elements of a literal's array.
    let items = |n: usize| {
        let body = format!(
            r#"{{"kind": "list", "of": {{"t": "Number"}}, "items": [{}]}}"#,
            vec![NUMBER; n].join(",")
        );
        limit_doc("Nested", numbers.clone(), &body)
    };
    limit(&program, "Nested", items, MAX_LIST_ITEMS);
    let array = |n: usize| {
        let body = format!(
            r#"{{"kind": "literal", "type": {numbers}, "value": [{}]}}"#,
            vec!["2"; n].join(",")
        );
        limit_doc("Nested", numbers.clone(), &body)
    };
    limit(&program, "Nested", array, MAX_LIST_ITEMS);
    // Text literal bytes: two-byte characters, so bytes, not characters, are counted.
    let words = |bytes: usize| {
        let text = "é".repeat(bytes / 2) + &"a".repeat(bytes % 2);
        let body = format!(r#"{{"kind": "literal", "type": {{"t": "Text"}}, "value": "{text}"}}"#);
        limit_doc("Words", json!({"t": "Text"}), &body)
    };
    limit(&program, "Words", words, MAX_TEXT_BYTES);
    // Document size: a small goal padded with spaces.
    let small = items(1);
    let sized = |bytes: usize| format!("{small}{}", " ".repeat(bytes - small.len()));
    limit(&program, "Nested", sized, MAX_IR_BYTES);
}

/// AC-IR-06: the validator is total on arbitrary JSON and on mutations of valid IR (R-IR-18). The fuzz target is
/// `fuzz/fuzz_targets/validate.rs`; its corpus is replayed here on stable.
#[test]
fn ac_ir_06_fuzz_corpus_replays_without_panic() {
    let program = goals();
    let mut count = 0;
    for dir in [
        "fuzz/corpus/validate",
        "tests/golden/ir/accept",
        "tests/golden/ir/reject",
    ] {
        for entry in std::fs::read_dir(repo(dir)).expect("corpus dir") {
            let bytes = std::fs::read(entry.expect("dir entry").path()).expect("corpus file");
            let text = String::from_utf8_lossy(&bytes);
            for goal in &program.goals {
                let _ = run(&program, &goal.name, Origin::Complete, &text);
                let _ = run(&program, &goal.name, Origin::Candidate, &text);
            }
            count += 1;
        }
    }
    assert!(count > 20, "{count}");
}

/// The deepest IR the JSON guard lets through validates without exhausting the stack (R-IR-18): on 8 MiB, since a
/// debug build takes about 1.6 MiB for it, too near a default test thread's 2 MiB to hold on every platform.
#[test]
fn deepest_parsable_ir_is_rejected_without_overflow() {
    let diags = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let program = program(LIMITS);
            let depth = MAX_JSON_DEPTH - 3;
            let chain = r#"{"kind": "unary", "op": "not", "arg": "#.repeat(depth)
                + r#"{"kind": "input", "name": "xs"}"#
                + &"}".repeat(depth);
            run(
                &program,
                "Words",
                Origin::Complete,
                &limit_doc("Words", json!({"t": "Text"}), &chain),
            )
        })
        .expect("thread")
        .join()
        .expect("fits the stack")
        .expect_err("too deep");
    // Stage 4 (a `not` of a list) comes before stage 7 (depth).
    assert!(
        diags
            .iter()
            .all(|d| d.code == Code::IRInvalid && !d.message.contains("deep")),
        "{diags:#?}"
    );
}

/// R-IR-18: valid IR as deep as the JSON limit lets a literal nest validates — decoding, type-checking and measuring
/// its canonical form — within the 2 MiB stack the parser is held to.
#[test]
fn deepest_valid_literal_validates_on_a_small_stack() {
    // The literal's type sits 8 levels into the document, under `body`, `cond`, `left` and the node itself.
    let depth = MAX_JSON_DEPTH - 10;
    let ty = (0..depth).fold(r#"{"t": "Number"}"#.to_owned(), |of, _| {
        format!(r#"{{"t": "List", "of": {of}}}"#)
    });
    let value = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
    let literal = format!(r#"{{"kind": "literal", "type": {ty}, "value": {value}}}"#);
    let text = |t: &str| format!(r#"{{"kind": "literal", "type": {{"t": "Text"}}, "value": "{t}"}}"#);
    let body = format!(
        r#"{{"kind": "if", "cond": {{"kind": "binary", "op": "eq", "left": {literal}, "right": {literal}}},
            "then": {}, "else": {}}}"#,
        text("same"),
        text("different")
    );
    let doc = limit_doc("Words", json!({"t": "Text"}), &body);
    let valid = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let program = program(LIMITS);
            run(&program, "Words", Origin::Complete, &doc).is_ok()
        })
        .expect("thread")
        .join()
        .expect("fits the stack");
    assert!(valid);
}

#[test]
fn ac_ir_09_newer_ir_version_names_both_versions() {
    let program = goals();
    let diag = invalid(
        &program,
        "FindBadge",
        &edit(golden("find_badge"), "/ir_version", json!("0.5")),
    );
    at(&diag, "/ir_version");
    assert!(diag.message.contains("0.5") && diag.message.contains(IR_VERSION) && diag.message.contains("newer"));
    let diag = invalid(
        &program,
        "FindBadge",
        &edit(golden("find_badge"), "/ir_version", json!("1.0")),
    );
    assert!(
        diag.message.contains("1.0") && diag.message.contains(IR_VERSION),
        "{diag:#?}"
    );
}

const COLLECTIONS: &str = "\
type Player:\n    name: Text\n    score: Number\n\n\
goal Check(xs: List<Number>) -> Boolean:\n    plan: \"Test.\"\n\n\
goal Rank(players: List<Player>) -> List<Player>:\n    plan: \"Test.\"\n\n\
goal Empty(xs: List<Number>?, t: Text?) -> Boolean:\n    plan: \"Test.\"\n\n\
goal Same(a: Number, b: Number?) -> Boolean:\n    plan: \"Test.\"\n";

fn check_doc(body: &str) -> String {
    document(
        "Check",
        json!([["xs", {"t": "List", "of": {"t": "Number"}}]]),
        json!({"t": "Boolean"}),
        body,
    )
}

#[test]
fn ac_ir_10_all_and_any_need_boolean_bodies() {
    let program = program(COLLECTIONS);
    let empty = r#"{"kind": "literal", "type": {"t": "List", "of": {"t": "Number"}}, "value": []}"#;
    let positive = r#"{"kind": "binary", "op": "gt", "left": {"kind": "local", "name": "p"}, "right": {"kind": "literal", "type": {"t": "Number"}, "value": 0}}"#;
    for kind in ["all", "any"] {
        let node = |list: &str, body: &str| {
            format!(r#"{{"kind": "{kind}", "list": {list}, "fn": {{"param": "p", "body": {body}}}}}"#)
        };
        accepts(&program, "Check", &check_doc(&node(empty, positive)));
        let diag = invalid(
            &program,
            "Check",
            &check_doc(&node(
                r#"{"kind": "input", "name": "xs"}"#,
                r#"{"kind": "local", "name": "p"}"#,
            )),
        );
        at(&diag, "/body/fn/body");
        assert!(diag.message.contains("Boolean"), "{diag:#?}");
    }
}

#[test]
fn ac_ir_11_sort_by_key_is_a_number() {
    let program = program(COLLECTIONS);
    let sort = |field: &str| {
        let body = format!(
            r#"{{"kind": "sort_by", "list": {{"kind": "input", "name": "players"}}, "descending": false,
                "key": {{"param": "p", "body": {{"kind": "field", "of": {{"kind": "local", "name": "p"}}, "field": "{field}"}}}}}}"#
        );
        let player = json!({"t": "Record", "name": "Player"});
        format!(
            r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "Rank",
                "types": {{"Player": {{"fields": [["name", {{"t": "Text"}}], ["score", {{"t": "Number"}}]]}}}},
                "domains": {{}}, "inputs": [["players", {{"t": "List", "of": {player}}}]], "output": {{"t": "List", "of": {player}}},
                "body": {body}}}"#
        )
    };
    accepts(&program, "Rank", &sort("score"));
    let diag = invalid(&program, "Rank", &sort("name"));
    at(&diag, "/body/key/body");
    assert!(diag.message.contains("text"), "{diag:#?}");
}

#[test]
fn ac_ir_12_is_empty_on_optional_collections() {
    let program = program(COLLECTIONS);
    let body = r#"{"kind": "binary", "op": "and",
        "left": {"kind": "unary", "op": "is_empty", "arg": {"kind": "input", "name": "xs"}},
        "right": {"kind": "unary", "op": "is_empty", "arg": {"kind": "input", "name": "t"}}}"#;
    let inputs = json!([["xs", {"t": "Optional", "of": {"t": "List", "of": {"t": "Number"}}}],
                        ["t", {"t": "Optional", "of": {"t": "Text"}}]]);
    accepts(
        &program,
        "Empty",
        &document("Empty", inputs.clone(), json!({"t": "Boolean"}), body),
    );
    // `is_empty` on a Number is not.
    let number =
        r#"{"kind": "unary", "op": "is_empty", "arg": {"kind": "literal", "type": {"t": "Number"}, "value": 1}}"#;
    invalid(
        &program,
        "Empty",
        &document("Empty", inputs, json!({"t": "Boolean"}), number),
    );
}

#[test]
fn ac_ir_13_equality_needs_assignability_one_way() {
    let program = program(COLLECTIONS);
    let inputs = json!([["a", {"t": "Number"}], ["b", {"t": "Optional", "of": {"t": "Number"}}]]);
    let eq = |op: &str, right: &str| {
        let body = format!(
            r#"{{"kind": "binary", "op": "{op}", "left": {{"kind": "input", "name": "a"}}, "right": {right}}}"#
        );
        document("Same", inputs.clone(), json!({"t": "Boolean"}), &body)
    };
    accepts(&program, "Same", &eq("eq", r#"{"kind": "input", "name": "b"}"#));
    accepts(&program, "Same", &eq("ne", r#"{"kind": "input", "name": "b"}"#));
    let text = r#"{"kind": "literal", "type": {"t": "Text"}, "value": "1"}"#;
    let diag = invalid(&program, "Same", &eq("eq", text));
    assert!(
        diag.message.contains("Number") && diag.message.contains("Text"),
        "{diag:#?}"
    );
}

#[test]
fn ac_ir_14_versions_must_equal_the_request() {
    let program = goals();
    for (pointer, own) in [("/ir_version", IR_VERSION), ("/builtins_version", BUILTINS_VERSION)] {
        let older = edit(golden("find_badge"), pointer, json!("0.0"));
        let diag = rejects(&program, "FindBadge", Origin::Candidate, &older, Code::IRInvalid);
        at(&diag, pointer);
        assert!(diag.message.contains("0.0") && diag.message.contains(own), "{diag:#?}");
        // R-IR-22, D-85: while MAJOR is 0, MAJOR.MINOR is the compatibility unit, so a complete goal, such as a stored
        // artifact, of an older minor isn't read either.
        at(&invalid(&program, "FindBadge", &older), pointer);
        let diag = invalid(
            &program,
            "FindBadge",
            &edit(golden("find_badge"), pointer, json!("1.0")),
        );
        at(&diag, pointer);
    }
}

// ---- other validator rules ----

/// R-CHK-11, INV-1: a lowered check or example is evaluated only once it passes stages 2–4 in its goal's check
/// scope — inputs, call bindings and `result`, and every record type — with a type that fits where it is used.
#[test]
fn check_scope_validates_names_and_types() {
    let program = goals();
    let goal = &program.goals[goal_id(&program, "BuildPlayerSummary").0];
    let scope = CheckScope::new(&program, goal).expect("scope");
    let node = |json: Value| from_json_str::<Node>(&json.to_string(), ReservedKeys::Reject).expect("a node");
    let local = |name: &str| json!({"kind": "local", "name": name});
    let field = |of: Value, name: &str| json!({"kind": "field", "of": of, "field": name});
    let eq = |left: Value, right: Value| json!({"kind": "binary", "op": "eq", "left": left, "right": right});
    // `result.score == score`: `result` is the output, `score` a call binding.
    let check = scope
        .validate(
            node(eq(field(local("result"), "score"), local("score"))),
            &HirType::Boolean,
        )
        .expect("valid");
    assert!(matches!(check.node(), Node::BinaryOp { .. }));
    // A literal is decoded as it is validated, so no back end decodes it again (D-83).
    let literal = json!({"kind": "literal", "type": {"t": "Number"}, "value": 1e2});
    let valid = scope.validate(node(literal), &HirType::Number).expect("valid");
    let Node::Literal { value, .. } = valid.node() else {
        panic!("a literal")
    };
    assert_eq!(value.decoded(), Some(&velme_builtins::Value::Number(100i64.into())));
    for (bad, expected) in [
        (eq(local("nope"), local("score")), HirType::Boolean),
        (json!({"kind": "input", "name": "players"}), HirType::Boolean),
        (field(local("result"), "score"), HirType::Boolean),
        (eq(local("result"), local("score")), HirType::Boolean),
        // Nothing a lowering makes: a goal call, or a name bound twice (stage 2).
        (
            json!({"kind": "call", "binding": "b", "goal": "FindBadge", "goal_signature": "b3:00", "args": []}),
            HirType::Text,
        ),
        (
            json!({"kind": "let", "bind": [["score", {"kind": "literal", "type": {"t": "Number"}, "value": 1}]],
                   "body": {"kind": "literal", "type": {"t": "Boolean"}, "value": true}}),
            HirType::Boolean,
        ),
    ] {
        let diags = scope.validate(node(bad.clone()), &expected).expect_err("invalid");
        assert!(diags.iter().all(|d| d.code == Code::IRInvalid), "{bad}: {diags:#?}");
    }
}

#[test]
fn schema_failures_are_vl0401() {
    // R-IR-11; an unknown node kind or field fails here, so "kinds known" (R-IR-12) never reaches stage 2 (D-63).
    let program = goals();
    for (text, note) in [
        ("{".to_owned(), None),
        (edit(golden("find_badge"), "/body/kind", json!("loop")), None),
        (
            {
                let mut ir = golden("find_badge");
                ir["body"]["host"] = json!("fs");
                ir.to_string()
            },
            None,
        ),
        (
            read(&repo("tests/golden/ir/accept/find_badge.json")).replacen(
                r#""goal": "#,
                r#""goal": "X", "goal": "#,
                1,
            ),
            Some("at `/goal`: this key appears twice"),
        ),
    ] {
        let diag = rejects(&program, "FindBadge", Origin::Complete, &text, Code::IRSchemaInvalid);
        if let Some(note) = note {
            assert_eq!(diag.notes, [note]);
        }
    }
}

#[test]
fn earliest_failing_stage_is_the_one_reported() {
    let program = program(LIMITS);
    // An unknown name (stage 3) and a type error (stage 4) inside a too-deep body (stage 7): only stage 3.
    let mut body = r#"{"kind": "binary", "op": "add", "left": {"kind": "local", "name": "nope"}, "right": {"kind": "literal", "type": {"t": "Text"}, "value": ""}}"#.to_owned();
    for _ in 0..MAX_DEPTH {
        body = format!(r#"{{"kind": "unary", "op": "neg", "arg": {body}}}"#);
    }
    let body = format!(r#"{{"kind": "builtin", "name": "to_text", "args": [{body}]}}"#);
    let diag = invalid(&program, "Words", &limit_doc("Words", json!({"t": "Text"}), &body));
    assert!(diag.message.contains("`nope`"), "{diag:#?}");
    // Every finding of the failing stage is reported.
    let two = r#"{"kind": "builtin", "name": "concat", "args": [{"kind": "local", "name": "a"}, {"kind": "local", "name": "b"}]}"#;
    let diags = run(
        &program,
        "Words",
        Origin::Complete,
        &limit_doc("Words", json!({"t": "Text"}), two),
    )
    .expect_err("rejected");
    assert_eq!(diags.len(), 2, "{diags:#?}");
}

#[test]
fn goal_signature_and_types_must_match_the_program() {
    let program = goals();
    let diag = invalid(
        &program,
        "FindBadge",
        &edit(golden("find_badge"), "/goal", json!("FindMedal")),
    );
    at(&diag, "/goal");
    let diag = invalid(
        &program,
        "FindBadge",
        &edit(golden("find_badge"), "/types/Player/fields/2/1", json!({"t": "Text"})),
    );
    at(&diag, "/types/Player");
    let mut extra = golden("find_badge");
    extra["inputs"]
        .as_array_mut()
        .expect("inputs")
        .push(json!(["bonus", {"t": "Number"}]));
    let diag = invalid(&program, "FindBadge", &extra.to_string());
    at(&diag, "/inputs");
    let diag = invalid(
        &program,
        "FindBadge",
        &edit(golden("find_badge"), "/inputs/0/1/name", json!("Players")),
    );
    at(&diag, "/inputs/0/1/name");
    assert_eq!(diag.help.as_deref(), Some("did you mean `Player`?"));
}

#[test]
fn names_resolve_and_never_shadow() {
    let program = goals();
    let jumper = golden("find_highest_jumper");
    let diag = invalid(
        &program,
        "FindHighestJumpingPlayer",
        &edit(jumper.clone(), "/body/bind/0/0", json!("p")),
    );
    // `p` is bound by the `let` and again by the lambda of its body (R-IR-12).
    at(&diag, "/body/body/fn/param");
    let diag = invalid(
        &program,
        "FindHighestJumpingPlayer",
        &edit(jumper.clone(), "/body/body/fn/body/right/of/name", json!("bets")),
    );
    assert_eq!(diag.help.as_deref(), Some("did you mean `best`?"));
    let diag = invalid(
        &program,
        "FindHighestJumpingPlayer",
        &edit(jumper, "/body/body/fn/body/left/field", json!("height")),
    );
    at(&diag, "/body/body/fn/body/left/field");
    let team = golden("team_stats");
    let diag = invalid(
        &program,
        "SummarizeTeam",
        &edit(team, "/body/bind/1/1/fn/acc", json!("p")),
    );
    at(&diag, "/body/bind/1/1/fn/param");
}

#[test]
fn optionals_are_narrowed_explicitly() {
    // R-IR-05: `field` on a `Player?` is invalid; `find` gives one.
    let program = goals();
    let top = json!({"kind": "field", "field": "score", "of": golden("team_stats")["body"]["body"]["fields"]["top"]});
    let text = edit(golden("team_stats"), "/body/body/fields/total", top);
    let diag = invalid(&program, "SummarizeTeam", &text);
    at(&diag, "/body/body/fields/total");
    assert!(diag.message.contains("Player?"), "{diag:#?}");
}

#[test]
fn literals_decode_as_their_type() {
    let program = goals();
    for (value, path) in [
        (json!("100"), "/body/cond/right/value"),
        (serde_json::from_str("1e40").expect("JSON"), "/body/cond/right/value"),
    ] {
        at(
            &invalid(
                &program,
                "FindBadge",
                &edit(golden("find_badge"), "/body/cond/right/value", value),
            ),
            path,
        );
    }
    let player = json!({"kind": "literal", "type": {"t": "Record", "name": "Player"},
                        "value": {"name": "Ana", "score": 3}});
    let text = edit(golden("find_badge"), "/body/cond/left/of", player);
    let diag = invalid(&program, "FindBadge", &text);
    assert!(diag.message.contains("`jump_height`"), "{diag:#?}");
}

#[test]
fn calls_must_equal_the_compiler_calls() {
    // R-IR-16, stage 6.
    let program = goals();
    let summary = golden("player_summary");
    let diag = invalid(
        &program,
        "BuildPlayerSummary",
        &edit(summary.clone(), "/calls/1/goal_signature", json!("b3:ff")),
    );
    at(&diag, "/calls/1");
    // A call the `call` block doesn't have, even one no expression uses.
    let mut extra = summary;
    let mut call = extra["calls"][0].clone();
    call["binding"] = json!("again");
    extra["calls"].as_array_mut().expect("calls").push(call);
    let diag = invalid(&program, "BuildPlayerSummary", &extra.to_string());
    at(&diag, "/calls/3");
    assert!(diag.message.contains("`again`"), "{diag:#?}");
}

/// D-84: what `types` may hold follows the compiler's calls, so a stored goal that drops a call is named at stage 6,
/// not as describing a record type only that call reaches.
#[test]
fn a_dropped_call_is_a_call_graph_error_not_an_unused_type() {
    let program = program(
        "language: velme/0.3\n\n\
         type Inner:\n    v: Number\n\n\
         goal Child(x: Number) -> Inner:\n    plan: \"Wrap x.\"\n\n\
         goal Parent(x: Number) -> Number:\n    call:\n        i = Child(x)\n    plan: \"Unwrap it.\"\n",
    );
    let mut ir = json!({
        "effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": "Parent",
        "types": {"Inner": {"fields": [["v", {"t": "Number"}]]}},
        "domains": {}, "inputs": [["x", {"t": "Number"}]], "output": {"t": "Number"},
        "calls": serde_json::to_value(compiler_calls(&program, "Parent")).expect("calls"),
        "body": {"kind": "input", "name": "x"},
    });
    accepts(&program, "Parent", &ir.to_string());
    ir["calls"] = json!([]);
    let diag = invalid(&program, "Parent", &ir.to_string());
    assert!(diag.message.contains("leaves out the call `i`"), "{diag:#?}");
}

/// R-IR-09: every argument form R-GOAL-08 allows, lowered in source order; a stored goal with these calls validates.
#[test]
fn compiler_calls_lower_every_argument_form() {
    let program = program(
        "language: velme/0.3\n\n\
         type Player:\n    name: Text\n    score: Number\n\n\
         goal Pick(players: List<Player>, best: Player?, tags: List<Text>, n: Number) -> Player:\n    plan: \"Test.\"\n\n\
         goal Label(name: Text, scores: List<Number>, flag: Boolean, p: Player) -> Text:\n    plan: \"Test.\"\n\n\
         goal Show(players: List<Player>) -> Text:\n    call:\n\
         \x20       top = Pick(players, nothing, [\"a\"], 0820.50)\n\
         \x20       label = Label(top.name, players.score, true, Player(score: 1, name: \"Ada\"))\n\
         \x20   plan: \"Test.\"\n",
    );
    let sig = |name: &str| {
        signature(&program, goal_id(&program, name))
            .expect("signature")
            .to_string()
    };
    let input = |name: &str| json!({"kind": "input", "name": name});
    let literal = |t: &str, value: Value| json!({"kind": "literal", "type": {"t": t}, "value": value});
    let expected = json!([
        {"kind": "call", "binding": "top", "goal": "Pick", "goal_signature": sig("Pick"), "args": [
            input("players"),
            literal("Nothing", Value::Null),
            {"kind": "list", "of": {"t": "Text"}, "items": [literal("Text", json!("a"))]},
            literal("Number", json!(820.5)),
        ]},
        {"kind": "call", "binding": "label", "goal": "Label", "goal_signature": sig("Label"), "args": [
            {"kind": "field", "of": {"kind": "local", "name": "top"}, "field": "name"},
            {"kind": "map", "list": input("players"),
             "fn": {"param": "#0", "body": {"kind": "field", "of": {"kind": "local", "name": "#0"}, "field": "score"}}},
            literal("Boolean", json!(true)),
            {"kind": "record", "type": "Player",
             "fields": {"name": literal("Text", json!("Ada")), "score": literal("Number", json!(1))}},
        ]},
    ]);
    let calls = compiler_calls(&program, "Show");
    assert_eq!(serde_json::to_value(&calls).expect("serializes"), expected);
    let player = json!({"fields": [["name", {"t": "Text"}], ["score", {"t": "Number"}]]});
    let doc = json!({"effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": "Show",
                     "types": {"Player": player},
                     "domains": {}, "inputs": [["players", {"t": "List", "of": {"t": "Record", "name": "Player"}}]],
                     "output": {"t": "Text"}, "calls": calls, "body": {"kind": "local", "name": "label"}});
    accepts(&program, "Show", &doc.to_string());
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        (-1000i64..1000).prop_map(Value::from),
        "[a-z_]{0,8}".prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 24, 5, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..5).prop_map(Value::Array),
            proptest::collection::btree_map("[a-z_]{1,6}", inner, 0..5)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

/// Every JSON Pointer inside `value`.
fn pointers(value: &Value, at: String, out: &mut Vec<String>) {
    match value {
        Value::Object(members) => members.iter().for_each(|(k, v)| pointers(v, format!("{at}/{k}"), out)),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .for_each(|(i, v)| pointers(v, format!("{at}/{i}"), out)),
        _ => {}
    }
    out.push(at);
}

proptest! {
    /// AC-IR-06: arbitrary JSON, and golden IR with one member replaced by arbitrary JSON or by another part of the
    /// same file (which keeps most mutations schema-valid), never make the validator panic.
    #[test]
    fn ac_ir_06_validator_is_total(value in json_value(), pick in any::<prop::sample::Index>(),
                                   from in any::<prop::sample::Index>(), swap in any::<bool>()) {
        let program = goals();
        let _ = run(&program, "FindBadge", Origin::Complete, &value.to_string());
        for name in ["find_badge", "player_summary", "team_stats", "find_highest_jumper"] {
            let ir = golden(name);
            let mut all = Vec::new();
            pointers(&ir, String::new(), &mut all);
            let target = pick.get(&all).clone();
            let with = if swap { ir.pointer(from.get(&all)).cloned().unwrap_or(Value::Null) } else { value.clone() };
            let text = if target.is_empty() { with.to_string() } else { edit(ir.clone(), &target, with) };
            let goal = ir["goal"].as_str().unwrap_or_default().to_owned();
            let _ = run(&program, &goal, Origin::Complete, &text);
            let _ = run(&program, &goal, Origin::Candidate, &text);
        }
    }
}

#[test]
fn candidate_calls_resolve_against_the_goal_signature() {
    // The joined-in calls use the goal's own input names, so a candidate that renames an input is told about its
    // inputs, not about calls it never wrote.
    let program = goals();
    let mut candidate = golden("player_summary");
    candidate.as_object_mut().expect("object").remove("calls");
    candidate["inputs"][0][0] = json!("p");
    let diag = rejects(
        &program,
        "BuildPlayerSummary",
        Origin::Candidate,
        &candidate.to_string(),
        Code::IRInvalid,
    );
    at(&diag, "/inputs");
}

#[test]
fn nested_optional_types_are_one_optional() {
    // §2.1: `Number??` is `Number?`.
    let program = program("goal Maybe(xs: List<Number>) -> Number?:\n    plan: \"Test.\"\n");
    let twice = json!({"t": "Optional", "of": {"t": "Optional", "of": {"t": "Number"}}});
    let body = format!(r#"{{"kind": "literal", "type": {twice}, "value": null}}"#);
    accepts(&program, "Maybe", &limit_doc("Maybe", twice, &body));
}

#[test]
fn types_list_the_record_types_of_called_goals() {
    // R-IR-01: reachable from `calls` too.
    let program = program(
        "type Player:\n    name: Text\n\ntype Badge:\n    label: Text\n\n\
         goal Award(player: Player) -> Badge:\n    plan: \"Test.\"\n\n\
         goal Show(player: Player) -> Text:\n    call:\n        badge = Award(player)\n    plan: \"Test.\"\n",
    );
    let calls: Vec<CallNode> = serde_json::from_value(json!([{"kind": "call", "binding": "badge", "goal": "Award",
        "goal_signature": "b3:00", "args": [{"kind": "input", "name": "player"}]}]))
    .expect("calls");
    let doc = |types: Value| {
        json!({"effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": "Show", "types": types,
               "domains": {}, "inputs": [["player", {"t": "Record", "name": "Player"}]], "output": {"t": "Text"}, "calls": calls,
               "body": {"kind": "field", "of": {"kind": "local", "name": "badge"}, "field": "label"}})
        .to_string()
    };
    let request = Request {
        program: &program,
        goal: goal_id(&program, "Show"),
        calls: &calls,
        origin: Origin::Complete,
    };
    let player = json!({"fields": [["name", {"t": "Text"}]]});
    let badge = json!({"fields": [["label", {"t": "Text"}]]});
    validate(&doc(json!({"Player": player, "Badge": badge})), &request).expect("valid");
    let diags = validate(&doc(json!({"Player": player})), &request).expect_err("rejected");
    assert_eq!(diags.len(), 1, "{diags:#?}");
    at(&diags[0], "/types");
    assert!(diags[0].message.contains("`Badge`"), "{diags:#?}");
}

#[test]
fn oversized_documents_are_rejected_before_parsing() {
    let program = goals();
    let text = format!("{{{}", " ".repeat(MAX_IR_BYTES));
    let diag = invalid(&program, "FindBadge", &text);
    assert!(diag.message.contains(&MAX_IR_BYTES.to_string()), "{diag:#?}");
}

/// The size limit holds for the canonical form a store keeps too: `1e27` written in 4 bytes is 28 digits there.
#[test]
fn documents_whose_canonical_form_is_too_long_are_rejected() {
    let program =
        program("language: velme/0.3\n\ngoal Big(x: Number) -> List<List<Number>>:\n    plan: \"Many big numbers.\"\n");
    let numbers = vec!["1e27"; MAX_LIST_ITEMS].join(",");
    let item =
        format!(r#"{{"kind": "literal", "type": {{"t": "List", "of": {{"t": "Number"}}}}, "value": [{numbers}]}}"#);
    let doc = |items: usize| {
        format!(
            r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "Big", "types": {{}},
                "domains": {{}}, "inputs": [["x", {{"t": "Number"}}]], "output": {{"t": "List", "of": {{"t": "List", "of": {{"t": "Number"}}}}}},
                "body": {{"kind": "list", "of": {{"t": "List", "of": {{"t": "Number"}}}}, "items": [{}]}}}}"#,
            vec![item.as_str(); items].join(",")
        )
    };
    accepts(&program, "Big", &doc(30));
    let long = doc(40);
    assert!(long.len() < MAX_IR_BYTES);
    let diag = invalid(&program, "Big", &long);
    assert!(diag.message.contains("canonical form"), "{diag:#?}");
}

#[test]
fn flat_pipelines_do_not_nest() {
    // D-79: ops in `list` position run once each, so a long pipeline is within the collection-nesting limit.
    let program = program(LIMITS);
    let mut body = r#"{"kind": "input", "name": "xs"}"#.to_owned();
    for _ in 0..(MAX_COLLECTION_NESTING + 3) {
        body = format!(
            r#"{{"kind": "map", "list": {body}, "fn": {{"param": "p", "body": {{"kind": "local", "name": "p"}}}}}}"#
        );
    }
    accepts(
        &program,
        "Nested",
        &limit_doc("Nested", json!({"t": "List", "of": {"t": "Number"}}), &body),
    );
}

/// P4e architect review 8, D-195: a `reduce`'s `init` is an operand, like its `list`, and runs before the node's
/// frame is pushed, so a chain of `reduce`s through `init` is within the collection-nesting limit (§7, D-79).
#[test]
fn p4e_arch_8_reduce_init_does_not_nest() {
    let program = program(LIMITS);
    let mut body = r#"{"kind": "input", "name": "xs"}"#.to_owned();
    for _ in 0..(MAX_COLLECTION_NESTING + 3) {
        body = format!(
            r#"{{"kind": "reduce", "list": {{"kind": "input", "name": "xs"}}, "init": {body},
                "fn": {{"acc": "s", "param": "y", "body": {{"kind": "local", "name": "s"}}}}}}"#
        );
    }
    accepts(
        &program,
        "Nested",
        &limit_doc("Nested", json!({"t": "List", "of": {"t": "Number"}}), &body),
    );
}

// ---- conditional calls (R-IR-29) ----

const GATES: &str = "language: velme/0.3

goal Big(t: Number) -> Number:
    plan: \"Double t.\"

goal Small(t: Number) -> Number:
    plan: \"Add one to t.\"

goal Pick(n: Number) -> Number?:
    call:
        choose:
            when n > 10:
                g = Big(n)
            when n > 5:
                g = Small(n)
    plan: \"Return g.\"

goal Both(n: Number) -> Number:
    call:
        when n > 0:
            g = Big(n)
        otherwise:
            g = Small(n)
    plan: \"Return g.\"
";

/// The complete IR of `Pick` or `Both` of [`GATES`], with the compiler's calls and `output`.
fn gated(program: &Program, goal: &str, output: &str) -> Value {
    let mut doc: Value = from_json_str(
        &document(
            goal,
            json!([["n", {"t": "Number"}]]),
            from_json_str(output, ReservedKeys::Reject).expect("a type"),
            r#"{"kind": "local", "name": "g"}"#,
        ),
        ReservedKeys::Reject,
    )
    .expect("a document");
    doc["calls"] = serde_json::to_value(compiler_calls(program, goal)).expect("calls");
    doc
}

/// A block is stored in `calls` as one `gate` node: its `when` arms in source order with their lowered conditions,
/// `otherwise` last and omitted when absent; its names are bound for the body, `T?` without an `otherwise`.
#[test]
fn a_gate_block_is_one_call_node_with_its_arms() {
    let program = program(GATES);
    let pick = gated(&program, "Pick", r#"{"t": "Optional", "of": {"t": "Number"}}"#);
    let gate = &pick["calls"][0];
    assert_eq!(
        (gate["kind"].as_str(), gate["form"].as_str()),
        (Some("gate"), Some("choose"))
    );
    assert_eq!(gate["arms"].as_array().map(Vec::len), Some(2));
    assert_eq!(gate["arms"][1]["calls"][0]["goal"], "Small");
    assert_eq!(gate["arms"][0]["cond"]["kind"], "binary");
    assert_eq!(gate.get("otherwise"), None);
    accepts(&program, "Pick", &pick.to_string());
    let both = gated(&program, "Both", r#"{"t": "Number"}"#);
    assert_eq!(both["calls"][0]["form"], "when");
    assert_eq!(both["calls"][0]["otherwise"][0]["goal"], "Small");
    accepts(&program, "Both", &both.to_string());
    // A candidate omits `calls`, and gets the compiler's gate joined in.
    let mut candidate = both.clone();
    candidate.as_object_mut().expect("object").remove("calls");
    let valid = run(&program, "Both", Origin::Candidate, &candidate.to_string()).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(valid.goal().calls, compiler_calls(&program, "Both"));
    // With no `otherwise`, `g` is `Number?`: a body returning it as `Number` doesn't type.
    let narrow = gated(&program, "Pick", r#"{"t": "Number"}"#);
    assert!(run(&program, "Pick", Origin::Complete, &narrow.to_string()).is_err());
}

/// A `calls` whose gate differs from the compiler's in a condition or an arm is `VL0402` (R-IR-29, R-IR-16).
#[test]
fn a_gate_unlike_the_compilers_is_rejected() {
    let program = program(GATES);
    let pick = gated(&program, "Pick", r#"{"t": "Optional", "of": {"t": "Number"}}"#);
    let mut cond = pick["calls"][0]["arms"][0]["cond"].clone();
    cond["right"] = json!({"kind": "literal", "type": {"t": "Number"}, "value": 11});
    invalid(&program, "Pick", &edit(pick.clone(), "/calls/0/arms/0/cond", cond));
    let arms = pick["calls"][0]["arms"].as_array().expect("arms");
    let swapped = json!([arms[1], arms[0]]);
    invalid(&program, "Pick", &edit(pick.clone(), "/calls/0/arms", swapped));
    let small = pick["calls"][0]["arms"][1]["calls"].clone();
    invalid(&program, "Pick", &edit(pick.clone(), "/calls/0/arms/0/calls", small));
    let mut form = pick.clone();
    form["calls"][0]["form"] = json!("when");
    invalid(&program, "Pick", &form.to_string());
    // A condition that isn't `Boolean` is refused too.
    let text = edit(
        pick,
        "/calls/0/arms/0/cond",
        from_json_str(NUMBER, ReservedKeys::Reject).expect("a node"),
    );
    let diag = invalid(&program, "Pick", &text);
    assert!(
        diag.message.contains("Boolean") || diag.notes.iter().any(|n| n.contains("Boolean")),
        "{diag:#?}"
    );
}

/// Review #3 / arch F2: a `when` arm's narrowed argument over a domain is `unwrap_or(path, placeholder)`, and the
/// placeholder (`""` for a `Text one of …`, `0` for a `Number where 1..100`, a record holding one) is exempt from R-IR-25's literal checks,
/// so the compiler's own IR validates (D-192).
#[test]
fn f2_a_narrowed_arm_argument_over_a_domain_validates() {
    let source = "language: velme/0.3

type Risk = Text one of \"LOW\", \"HIGH\"
type Score = Number where value >= 1 and value <= 100

type Coupon:
    risk: Risk

type Order:
    risk: Risk?
    score: Score?
    coupon: Coupon?

goal Rate(r: Risk) -> Number:
    plan: \"x\"

goal Weigh(s: Score) -> Number:
    plan: \"x\"

goal Zero(o: Order) -> Number:
    plan: \"x\"

goal Redeem(c: Coupon) -> Number:
    plan: \"x\"

goal G(order: Order) -> Number:
    call:
        when order.risk is not empty:
            result = Rate(order.risk)
        otherwise:
            result = Zero(order)

goal H(order: Order) -> Number:
    call:
        when order.score is not empty:
            result = Weigh(order.score)
        otherwise:
            result = Zero(order)

goal K(order: Order) -> Number:
    call:
        when order.coupon is not empty:
            result = Redeem(order.coupon)
        otherwise:
            result = Zero(order)
";
    let program = program(source);
    for goal in ["G", "H", "K"] {
        let ir = velme_test_support::wired_goal(&program, goal_id(&program, goal)).expect("a wired goal");
        let text = serde_json::to_string(&ir).expect("JSON");
        accepts(&program, goal, &text);
    }
}

/// Arch F1: a condition's quantifier variable is named by its nesting depth in the stored `calls`, so renaming it
/// changes neither `calls` nor `contract_key` and a lock stays loadable (D-192).
#[test]
fn f1_a_renamed_quantifier_variable_leaves_calls_unchanged() {
    let text = |var: &str| {
        format!(
            "language: velme/0.3

type Item:
    qty: Number

goal Big(t: Number) -> Number:
    plan: \"Double t.\"

goal Pick(items: List<Item>, n: Number) -> Number?:
    call:
        when every {var} in items has (some j in items has j.qty > {var}.qty or {var}.qty > 0):
            g = Big(n)
    plan: \"Return g.\"
"
        )
    };
    let (x, i) = (program(&text("x")), program(&text("i")));
    assert_eq!(compiler_calls(&x, "Pick"), compiler_calls(&i, "Pick"));
    assert_eq!(
        velme_ir::contract_key(&x, goal_id(&x, "Pick")).expect("key"),
        velme_ir::contract_key(&i, goal_id(&i, "Pick")).expect("key")
    );
    let calls = serde_json::to_string(&compiler_calls(&x, "Pick")).expect("JSON");
    assert!(calls.contains("\"#q0\"") && calls.contains("\"#q1\""), "{calls}");
}

/// Arch F3: `otherwise` is omitted when a block has none; `null` is not one of its spellings (R-IR-24, R-IR-29).
#[test]
fn f3_a_null_otherwise_is_a_schema_error() {
    let program = program(GATES);
    let mut pick = gated(&program, "Pick", r#"{"t": "Optional", "of": {"t": "Number"}}"#);
    pick["calls"][0]["otherwise"] = Value::Null;
    rejects(
        &program,
        "Pick",
        Origin::Complete,
        &pick.to_string(),
        Code::IRSchemaInvalid,
    );
}

/// Arch F4: a gate's shape is checked before stage 6: one arm for `when`, at least one for `choose`, a call in every
/// arm and in `otherwise`, the same names in every arm (`structure-7`).
#[test]
fn f4_a_misshapen_gate_is_structure_7() {
    let program = program(GATES);
    let both = gated(&program, "Both", r#"{"t": "Number"}"#);
    let pick = gated(&program, "Pick", r#"{"t": "Optional", "of": {"t": "Number"}}"#);
    let structure = |goal: &str, doc: &Value, at: &str| {
        let diags = run(&program, goal, Origin::Complete, &doc.to_string()).expect_err("rejected");
        let diag = diags.first().expect("a diagnostic");
        assert_eq!(diag.code, Code::IRInvalid, "{diags:#?}");
        at_path(diag, at);
    };
    // A `when` block with two `when` arms.
    let mut two = both.clone();
    let arm = two["calls"][0]["arms"][0].clone();
    two["calls"][0]["arms"].as_array_mut().expect("arms").push(arm);
    structure("Both", &two, "/calls/0/arms");
    // A `choose` block with none.
    let mut none = pick.clone();
    none["calls"][0]["arms"] = json!([]);
    structure("Pick", &none, "/calls/0/arms");
    // An arm, or an `otherwise`, with no call.
    let mut empty = pick.clone();
    empty["calls"][0]["arms"][1]["calls"] = json!([]);
    structure("Pick", &empty, "/calls/0/arms/1/calls");
    let mut empty = both.clone();
    empty["calls"][0]["otherwise"] = json!([]);
    structure("Both", &empty, "/calls/0/otherwise");
    // An arm binding another name.
    let mut other = both;
    other["calls"][0]["otherwise"][0]["binding"] = json!("h");
    structure("Both", &other, "/calls/0/otherwise");
}

/// `diag` points at `path`, wherever its note list puts it.
fn at_path(diag: &Diagnostic, path: &str) {
    let note = format!("at `{path}`");
    assert!(diag.notes.contains(&note), "{diag:#?}");
}

// ---- `for` bindings (R-IR-30) ----

const FORS: &str = "language: velme/0.3

goal Small(t: Number) -> Number:
    plan: \"Add one to t.\"

goal Each(ns: List<Number>, ms: List<Number>) -> List<Number>:
    call:
        rs = for c in ns: Small(c)
    plan: \"Return rs.\"
";

/// The complete IR of `Each` of [`FORS`], with the compiler's calls, returning `rs`.
fn looped(program: &Program) -> Value {
    let inputs = json!([["ns", {"t": "List", "of": {"t": "Number"}}], ["ms", {"t": "List", "of": {"t": "Number"}}]]);
    let mut doc: Value = from_json_str(
        &document(
            "Each",
            inputs,
            json!({"t": "List", "of": {"t": "Number"}}),
            r#"{"kind": "local", "name": "rs"}"#,
        ),
        ReservedKeys::Reject,
    )
    .expect("a document");
    doc["calls"] = serde_json::to_value(compiler_calls(program, "Each")).expect("calls");
    doc
}

/// A `for` binding is one `call` node with `"for": {"item", "list"}`, its `args` reading the item as the `local`
/// `#item`, whatever the source calls it; the binding is a list of the child's output (R-IR-30, D-194).
#[test]
fn a_for_binding_is_a_call_with_its_item_and_list() {
    let program = program(FORS);
    let each = looped(&program);
    let call = &each["calls"][0];
    assert_eq!(call["kind"], "call");
    assert_eq!(
        call["for"],
        json!({"item": "#item", "list": {"kind": "input", "name": "ns"}})
    );
    assert_eq!(call["args"], json!([{"kind": "local", "name": "#item"}]));
    accepts(&program, "Each", &each.to_string());
    // A candidate gets the compiler's `for` call joined in.
    let mut candidate = each.clone();
    candidate.as_object_mut().expect("object").remove("calls");
    let valid = run(&program, "Each", Origin::Candidate, &candidate.to_string()).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(valid.goal().calls, compiler_calls(&program, "Each"));
    let (item, _) = valid.call_each(0).expect("a `for` call");
    assert_eq!(item, velme_ir::FOR_ITEM);
    // `rs` is a list: a body returning it as a `Number` doesn't type.
    let mut number = each.clone();
    number["output"] = json!({"t": "Number"});
    assert!(run(&program, "Each", Origin::Complete, &number.to_string()).is_err());
    // A `for` that is `null` is a schema error, not an absent one.
    let null = edit(each, "/calls/0/for", Value::Null);
    rejects(&program, "Each", Origin::Complete, &null, Code::IRSchemaInvalid);
}

/// IR whose `calls` differ from the compiler's in a gate condition, an arm's bindings or order, or a `for` binding's
/// list or item name is `VL0402`, and so is a synthesized candidate holding any of them (R-IR-29–30, R-IR-16).
#[test]
fn ac_ir_28_calls_unlike_the_compilers_are_rejected() {
    let gates = program(GATES);
    let pick = gated(&gates, "Pick", r#"{"t": "Optional", "of": {"t": "Number"}}"#);
    let mut cond = pick["calls"][0]["arms"][0]["cond"].clone();
    cond["right"] = json!({"kind": "literal", "type": {"t": "Number"}, "value": 11});
    invalid(&gates, "Pick", &edit(pick.clone(), "/calls/0/arms/0/cond", cond));
    let arms = pick["calls"][0]["arms"].as_array().expect("arms").clone();
    invalid(
        &gates,
        "Pick",
        &edit(pick.clone(), "/calls/0/arms", json!([arms[1], arms[0]])),
    );
    let small = pick["calls"][0]["arms"][1]["calls"].clone();
    invalid(&gates, "Pick", &edit(pick.clone(), "/calls/0/arms/0/calls", small));
    rejects(&gates, "Pick", Origin::Candidate, &pick.to_string(), Code::IRInvalid);

    let fors = program(FORS);
    let each = looped(&fors);
    let list = edit(
        each.clone(),
        "/calls/0/for/list",
        json!({"kind": "input", "name": "ms"}),
    );
    invalid(&fors, "Each", &list);
    // The item name isn't part of AC-IR-28 since D-194 (the compiler always stores `#item`), but a candidate's other
    // name still isn't the compiler's.
    let mut item = each.clone();
    item["calls"][0]["for"]["item"] = json!("c");
    item["calls"][0]["args"] = json!([{"kind": "local", "name": "c"}]);
    invalid(&fors, "Each", &item.to_string());
    // A plain call where the compiler has a `for` one, whatever the body's type says.
    let mut plain = each.clone();
    plain["calls"][0].as_object_mut().expect("object").remove("for");
    plain["calls"][0]["args"] = json!([NUMBER.parse::<Value>().expect("a node")]);
    invalid(&fors, "Each", &plain.to_string());
    rejects(&fors, "Each", Origin::Candidate, &each.to_string(), Code::IRInvalid);
}

/// P4d1 review F3: the IR stores a `for` item as `#item` and the contract document leaves its name out, so renaming
/// the source's item (`for c` → `for city`) changes neither `calls` nor `contract_key` (R-IR-30, R-ART-23, D-194).
#[test]
fn p4d1_f3_a_renamed_for_item_leaves_calls_and_contract_key_unchanged() {
    let renamed = program(&FORS.replace("for c in ns: Small(c)", "for city in ns: Small(city)"));
    let fors = program(FORS);
    assert_eq!(compiler_calls(&fors, "Each"), compiler_calls(&renamed, "Each"));
    assert_eq!(
        velme_ir::contract_key(&fors, goal_id(&fors, "Each")).expect("key"),
        velme_ir::contract_key(&renamed, goal_id(&renamed, "Each")).expect("key")
    );
    // The list still enters the key.
    let other = program(&FORS.replace("for c in ns:", "for c in ms:"));
    assert_ne!(
        velme_ir::contract_key(&fors, goal_id(&fors, "Each")).expect("key"),
        velme_ir::contract_key(&other, goal_id(&other, "Each")).expect("key")
    );
}

/// P4d1 review F4: a `for` list a `when` arm narrows is stored as `unwrap_or(path, d)` like a narrowed argument, and the
/// compiler's IR validates, a candidate getting the same calls joined in (R-IR-29–30, D-194).
#[test]
fn p4d1_f4_a_narrowed_for_list_is_stored_as_unwrap_or() {
    let program = program(
        "language: velme/0.3

goal Small(t: Number) -> Number:
    plan: \"Add one to t.\"

goal Each(ns: List<Number>?) -> List<Number>?:
    call:
        when ns is not empty:
            rs = for c in ns: Small(c)
    plan: \"Return rs.\"
",
    );
    let calls = serde_json::to_value(compiler_calls(&program, "Each")).expect("calls");
    let call = &calls[0]["arms"][0]["calls"][0];
    assert_eq!(call["for"]["item"], "#item");
    assert_eq!(
        call["for"]["list"],
        json!({
            "kind": "unwrap_or",
            "of": {"kind": "input", "name": "ns"},
            "default": {"kind": "literal", "type": {"t": "List", "of": {"t": "Number"}}, "value": []}
        })
    );
    let mut doc: Value = from_json_str(
        &document(
            "Each",
            json!([["ns", {"t": "Optional", "of": {"t": "List", "of": {"t": "Number"}}}]]),
            json!({"t": "Optional", "of": {"t": "List", "of": {"t": "Number"}}}),
            r#"{"kind": "local", "name": "rs"}"#,
        ),
        ReservedKeys::Reject,
    )
    .expect("a document");
    doc["calls"] = calls;
    accepts(&program, "Each", &doc.to_string());
    let mut candidate = doc.clone();
    candidate.as_object_mut().expect("object").remove("calls");
    let valid = run(&program, "Each", Origin::Candidate, &candidate.to_string()).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(valid.goal().calls, compiler_calls(&program, "Each"));
}

/// A tampered `for` is told what is wrong with it: a list that isn't one; and its item is in scope for its arguments
/// only (R-IR-30).
#[test]
fn a_misshapen_for_is_rejected_where_it_is() {
    let program = program(FORS);
    let each = looped(&program);
    let text = edit(
        each.clone(),
        "/calls/0/for/list",
        from_json_str(NUMBER, ReservedKeys::Reject).expect("a node"),
    );
    let diags = run(&program, "Each", Origin::Complete, &text).expect_err("rejected");
    at_path(&diags[0], "/calls/0/for/list");
    assert!(
        diags[0].message.contains("`for` needs a list, not Number"),
        "{diags:#?}"
    );
    // Its arguments read the item, and nothing else does: the body can't.
    let body = edit(each, "/body", json!({"kind": "local", "name": "c"}));
    let diags = run(&program, "Each", Origin::Complete, &body).expect_err("rejected");
    at_path(&diags[0], "/body/name");
}

// ---- local functions (R-IR-31–32) ----

/// A `letfn` group of one function `name(k: Number) -> Number` with `body`, whose own body is `then`.
fn group(name: &str, body: Value, then: Value) -> Value {
    json!({"kind": "letfn",
           "fns": [{"name": name, "params": [["k", {"t": "Number"}]], "output": {"t": "Number"}, "body": body}],
           "body": then})
}

fn apply(name: &str, args: Vec<Value>) -> Value {
    json!({"kind": "apply", "fn": name, "args": args})
}

fn local_k() -> Value {
    json!({"kind": "local", "name": "k"})
}

/// `CountWays` with `body`.
fn ways_with(body: Value) -> String {
    edit(golden("count_ways"), "/body", body)
}

/// The one `VL0402` of `CountWays` with `body`, of the rule worded `rule`, at `path`.
fn ways_rejects(body: Value, rule: &str, path: &str) {
    let program = goals();
    let diag = invalid(&program, "CountWays", &ways_with(body));
    assert!(diag.message.contains(rule), "{diag:#?}");
    at(&diag, path);
}

/// AC-IR-27: a `letfn` at the body's root with two mutually recursive functions validates, and a lambda applies one
/// of them; a `letfn` anywhere else, an `apply` naming no function of the group, a function named like an input, a
/// call binding, built-in or effect operation, and two functions of one name are `VL0402` (R-IR-31–32, R-IR-12).
#[test]
fn ac_ir_27_letfn_stands_at_the_root_and_its_names_are_its_own() {
    let program = goals();
    accepts(&program, "NameParity", &golden("name_parity").to_string());
    let twice = json!({"kind": "binary", "op": "mul", "left": local_k(), "right": from_json_str::<Value>(NUMBER, ReservedKeys::Reject).expect("a node")});
    let root = |name: &str| {
        group(
            name,
            twice.clone(),
            apply(name, vec![json!({"kind": "input", "name": "n"})]),
        )
    };
    accepts(&program, "CountWays", &ways_with(root("twice")));
    let elsewhere = "local functions (`letfn`) somewhere other than the root of the body";
    // Under a binary, and inside a function's own body.
    ways_rejects(
        json!({"kind": "binary", "op": "add", "left": root("twice"), "right": from_json_str::<Value>(NUMBER, ReservedKeys::Reject).expect("a node")}),
        elsewhere,
        "/body/left",
    );
    let mut inner = root("twice");
    inner["fns"][0]["params"][0][0] = json!("j");
    inner["fns"][0]["body"] = json!({"kind": "local", "name": "j"});
    ways_rejects(
        group(
            "outer",
            inner,
            apply("outer", vec![json!({"kind": "input", "name": "n"})]),
        ),
        elsewhere,
        "/body/fns/0/body",
    );
    // No group, or a name the group doesn't have.
    ways_rejects(
        apply("ways", vec![json!({"kind": "input", "name": "n"})]),
        "there's no local function called `ways` here",
        "/body/fn",
    );
    ways_rejects(
        group(
            "twice",
            twice.clone(),
            apply("thrice", vec![json!({"kind": "input", "name": "n"})]),
        ),
        "there's no local function called `thrice` here",
        "/body/body/fn",
    );
    // Named like an input or a built-in.
    for (name, what) in [("n", "an input"), ("sum", "a built-in")] {
        ways_rejects(
            root(name),
            &format!("the local function `{name}` has the name of {what}"),
            "/body/fns/0/name",
        );
    }
    for op in velme_builtins::EFFECT_OPERATIONS
        .iter()
        .filter(|op| op.signature.available(false))
    {
        ways_rejects(
            root(op.name),
            &format!("the local function `{}` has the name of an effect operation", op.name),
            "/body/fns/0/name",
        );
    }
    // Named like a call binding.
    let summary = edit(
        golden("player_summary"),
        "/body",
        group(
            "score",
            twice.clone(),
            apply("score", vec![json!({"kind": "local", "name": "rank"})]),
        ),
    );
    let diag = invalid(&program, "BuildPlayerSummary", &summary);
    assert!(
        diag.message
            .contains("the local function `score` has the name of a call's result"),
        "{diag:#?}"
    );
    // Two of one name.
    let mut two = root("twice");
    let first = two["fns"][0].clone();
    two["fns"].as_array_mut().expect("fns").push(first);
    ways_rejects(two, "it has two local functions called `twice`", "/body/fns/1/name");
}

#[test]
fn fetch_capability_reaches_http_prelude_records() {
    let p = program(
        "goal Fetch() -> Text:\n    effects fetch\n    plan: \"p\"\ngoal Read() -> Text:\n    effects read\n    plan: \"p\"\n",
    );
    let (fetch, _) = velme_ir::goal_tables(&p, goal_id(&p, "Fetch")).expect("tables");
    assert!(fetch.contains_key("HttpResponse"));
    assert!(fetch.contains_key("HttpHeader"));
    let (read, _) = velme_ir::goal_tables(&p, goal_id(&p, "Read")).expect("tables");
    assert!(!read.contains_key("HttpResponse"));
    assert!(!read.contains_key("HttpHeader"));
}

fn effect_document(program: &Program, name: &str, body: Value) -> Value {
    let goal = velme_ir::wired_goal(program, goal_id(program, name), Vec::new()).expect("compiler envelope");
    let mut document = serde_json::to_value(goal).expect("JSON");
    document["body"] = body;
    document
}

#[test]
fn ac_ir_22_effects_are_required_sorted_and_match_the_source() {
    let p = program(
        "goal Pure() -> Text:\n    plan: \"p\"\ngoal Effects() -> Text:\n    effects read, fetch\n    plan: \"p\"\n",
    );
    let body = json!({"kind":"literal", "type":{"t":"Text"}, "value":"ok"});
    let pure = effect_document(&p, "Pure", body.clone());
    assert_eq!(pure["effects"], json!([]));
    accepts(&p, "Pure", &pure.to_string());
    let mut effects = effect_document(&p, "Effects", body);
    assert_eq!(effects["effects"], json!(["fetch", "read"]));
    accepts(&p, "Effects", &effects.to_string());
    effects["effects"] = json!(["read", "fetch"]);
    rejects(&p, "Effects", Origin::Complete, &effects.to_string(), Code::IRInvalid);
    effects.as_object_mut().expect("object").remove("effects");
    rejects(
        &p,
        "Effects",
        Origin::Complete,
        &effects.to_string(),
        Code::IRSchemaInvalid,
    );
}

#[test]
fn ac_ir_23_effect_operations_check_names_types_and_capabilities() {
    let p =
        program("goal Fetch() -> Text?:\n    effects fetch\n    plan: \"p\"\ngoal Pure() -> Text?:\n    plan: \"p\"\n");
    let arg = json!({"kind":"literal", "type":{"t":"Text"}, "value":"https://example.test"});
    let body = json!({"kind":"effect", "op":"fetch_text", "args":[arg]});
    let valid = effect_document(&p, "Fetch", body.clone());
    accepts(&p, "Fetch", &valid.to_string());
    // Names (stage 3) and types (stage 4) come before capabilities (stage 5): in the pure goal too, they are VL0402.
    for goal in ["Fetch", "Pure"] {
        let mut unknown = effect_document(&p, goal, body.clone());
        unknown["body"]["op"] = json!("missing");
        let diag = invalid(&p, goal, &unknown.to_string());
        assert!(
            diag.message.contains("there's no effect operation called `missing`"),
            "{diag:#?}"
        );
        at(&diag, "/body/op");
        let mut wrong = effect_document(&p, goal, body.clone());
        wrong["body"]["args"][0] = json!({"kind":"literal", "type":{"t":"Number"}, "value":1});
        let diag = invalid(&p, goal, &wrong.to_string());
        assert!(
            diag.message.contains("`fetch_text` can't take those inputs"),
            "{diag:#?}"
        );
    }
    let pure = effect_document(&p, "Pure", body);
    let diag = rejects(&p, "Pure", Origin::Complete, &pure.to_string(), Code::CapabilityDenied);
    assert_eq!(
        diag.message,
        "`Pure` tried to use `fetch`, which goals aren't allowed to use."
    );
    at(&diag, "/body/op");
}

/// AC-IR-22: IR that claims an effect the goal doesn't declare is `VL0402` even when its body uses it: stage 5 checks
/// the body against `effects`, and stage 6 holds `effects` to HIR's (R-IR-15, R-IR-16).
#[test]
fn effects_claimed_beyond_the_source_are_rejected() {
    let p = program("goal Pure() -> Text?:\n    plan: \"p\"\n");
    let arg = json!({"kind":"literal", "type":{"t":"Text"}, "value":"https://example.test"});
    let mut document = effect_document(&p, "Pure", json!({"kind":"effect", "op":"fetch_text", "args":[arg]}));
    document["effects"] = json!(["fetch"]);
    let diag = invalid(&p, "Pure", &document.to_string());
    assert!(
        diag.message.contains("its declared effects differ from the goal's"),
        "{diag:#?}"
    );
    at(&diag, "/effects");
}

/// P4k review R1: a candidate's capabilities come from the source, as its calls do, so a candidate for a pure goal
/// that claims `fetch` in its envelope is still refused its `fetch_text` at stage 5 (`VL0801`), and a candidate that
/// leaves out a declared capability still has it.
#[test]
fn p4k_r1_candidate_effects_come_from_the_source() {
    let p =
        program("goal Pure() -> Text?:\n    plan: \"p\"\ngoal Fetch() -> Text?:\n    effects fetch\n    plan: \"p\"\n");
    let arg = json!({"kind":"literal", "type":{"t":"Text"}, "value":"https://example.test"});
    let body = json!({"kind":"effect", "op":"fetch_text", "args":[arg]});
    let mut claims = effect_document(&p, "Pure", body.clone());
    claims["effects"] = json!(["fetch"]);
    let diag = rejects(
        &p,
        "Pure",
        Origin::Candidate,
        &claims.to_string(),
        Code::CapabilityDenied,
    );
    at(&diag, "/body/op");
    let mut omits = effect_document(&p, "Fetch", body);
    omits["effects"] = json!([]);
    let valid = run(&p, "Fetch", Origin::Candidate, &omits.to_string()).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(valid.goal().effects, ["fetch"]);
}

/// P4k architect review F1: a lowered check, example or `when` condition is validated with no capabilities (INV-2,
/// INV-4, INV-6), so an `effect` node in one is `VL0801` even in a goal that declares the capability; a domain's
/// condition likewise.
#[test]
fn p4k_f1_checks_examples_and_conditions_hold_no_effect() {
    let p = program("type Age = Number where value >= 0\ngoal Now() -> Number:\n    effects clock\n    plan: \"p\"\n");
    let goal = &p.goals[goal_id(&p, "Now").0];
    let scope = CheckScope::new(&p, goal).expect("scope");
    let now =
        || from_json_str::<Node>(r#"{"kind":"effect","op":"now_ms","args":[]}"#, ReservedKeys::Reject).expect("a node");
    let diags = scope.validate(now(), &HirType::Number).expect_err("refused");
    assert!(diags.iter().any(|d| d.code == Code::CapabilityDenied), "{diags:#?}");
    let positive = from_json_str::<Node>(
        r#"{"kind":"binary","op":"gt","left":{"kind":"effect","op":"now_ms","args":[]},"right":{"kind":"literal","type":{"t":"Number"},"value":0}}"#, ReservedKeys::Reject
    )
    .expect("a node");
    let diags = scope
        .validate(positive.clone(), &HirType::Boolean)
        .expect_err("refused");
    assert!(diags.iter().any(|d| d.code == Code::CapabilityDenied), "{diags:#?}");
    let domain = p.domains.iter().position(|d| d.name == "Age").expect("domain");
    let diags =
        velme_ir::validate_condition(&p, velme_sema::hir::DomainId(domain), positive, "value").expect_err("refused");
    assert!(diags.iter().any(|d| d.code == Code::CapabilityDenied), "{diags:#?}");
}

/// AC-BLT-31's IR half: an `effect` node whose `op` isn't in the catalog's §6 is `VL0402`, like an unknown builtin
/// (R-BLT-01); the prompt half is `velme-synth`'s `ac_synth_74_…`.
#[test]
fn ac_blt_31_an_operation_outside_the_catalog_is_vl0402() {
    let p = program("goal Now() -> Number:\n    effects clock\n    plan: \"p\"\n");
    for op in ["now", "random", "length", "write_text"] {
        let document = effect_document(&p, "Now", json!({"kind":"effect", "op":op, "args":[]}));
        let diag = invalid(&p, "Now", &document.to_string());
        assert!(
            diag.message
                .contains(&format!("there's no effect operation called `{op}`")),
            "{diag:#?}"
        );
    }
    let document = effect_document(&p, "Now", json!({"kind":"effect", "op":"now_ms", "args":[]}));
    accepts(&p, "Now", &document.to_string());
}

#[test]
fn ac_ir_25_fetch_reaches_response_types() {
    let p = program("goal Fetch() -> Number:\n    effects fetch\n    plan: \"p\"\n");
    let body = json!({"kind":"field", "field":"status", "of":{"kind":"effect", "op":"fetch", "args":[{"kind":"literal", "type":{"t":"Text"}, "value":"https://example.test"}]}});
    let mut document = effect_document(&p, "Fetch", body);
    accepts(&p, "Fetch", &document.to_string());
    document["types"].as_object_mut().expect("types").remove("HttpResponse");
    invalid(&p, "Fetch", &document.to_string());
}

/// P4e architect review 5, D-195: a `letfn` holds at least one function; an empty group is `VL0402` at `fns`, and a
/// zero-parameter function validates.
#[test]
fn p4e_arch_5_a_letfn_holds_at_least_one_function() {
    ways_rejects(
        json!({"kind": "letfn", "fns": [], "body": {"kind": "input", "name": "n"}}),
        "it has a `letfn` with no functions",
        "/body/fns",
    );
    let mut nullary = group(
        "one",
        from_json_str::<Value>(NUMBER, ReservedKeys::Reject).expect("a node"),
        apply("one", vec![]),
    );
    nullary["fns"][0]["params"] = json!([]);
    accepts(&goals(), "CountWays", &ways_with(nullary));
}

/// P4e architect review 6, D-195: a local function may not take the name of a record type or a domain (stage 2,
/// `VL0402`), since the notation's annotations name both.
#[test]
fn p4e_arch_6_a_local_function_is_not_named_like_a_type() {
    let program = program(
        "language: velme/0.3

type Risk = Text one of \"LOW\", \"HIGH\"

type Coupon:
    risk: Risk

goal G(n: Number) -> Number:
    plan: \"x\"
",
    );
    let twice = json!({"kind": "binary", "op": "mul", "left": local_k(), "right": from_json_str::<Value>(NUMBER, ReservedKeys::Reject).expect("a node")});
    let body = |name: &str| {
        group(
            name,
            twice.clone(),
            apply(name, vec![json!({"kind": "input", "name": "n"})]),
        )
    };
    let text = |name: &str| {
        document(
            "G",
            json!([["n", {"t": "Number"}]]),
            json!({"t": "Number"}),
            &body(name).to_string(),
        )
    };
    accepts(&program, "G", &text("twice"));
    for (name, what) in [("Coupon", "a record type"), ("Risk", "a domain type")] {
        let diag = invalid(&program, "G", &text(name));
        assert!(
            diag.message
                .contains(&format!("the local function `{name}` has the name of {what}")),
            "{diag:#?}"
        );
        at(&diag, "/body/fns/0/name");
    }
}

/// AC-IR-27: a function body nested 64 levels deep validates, and 65 is `VL0402` (R-IR-17, §7).
#[test]
fn ac_ir_27_a_function_body_nests_at_most_64_levels() {
    let program = goals();
    let nested = |levels: usize| {
        (1..levels).fold(
            local_k(),
            |inner, _| json!({"kind": "unary", "op": "neg", "arg": inner}),
        )
    };
    let body = |levels: usize| {
        group(
            "deep",
            nested(levels),
            apply("deep", vec![json!({"kind": "input", "name": "n"})]),
        )
    };
    accepts(&program, "CountWays", &ways_with(body(MAX_FN_DEPTH)));
    ways_rejects(
        body(MAX_FN_DEPTH + 1),
        "it nests a local function's body more than 64 deep",
        &format!("/body/fns/0/body{}", "/arg".repeat(MAX_FN_DEPTH)),
    );
}

/// R-IR-31–32: no name bound in the body reuses a function name of the group; `apply` takes one argument of its
/// parameter's type per parameter, and a function's body is assignable to its output and sees only the inputs, the
/// call bindings and its parameters.
#[test]
fn applies_and_function_bodies_are_typed_and_scoped() {
    let n = || json!({"kind": "input", "name": "n"});
    let one = || from_json_str::<Value>(NUMBER, ReservedKeys::Reject).expect("a node");
    // A `let` or a parameter named like a function of the group.
    ways_rejects(
        group(
            "twice",
            local_k(),
            json!({"kind": "let", "bind": [["twice", n()]], "body": apply("twice", vec![n()])}),
        ),
        "the name `twice` is already the name of a local function",
        "/body/body/bind/0/0",
    );
    let mut param = group("twice", local_k(), apply("twice", vec![n()]));
    param["fns"][0]["params"][0][0] = json!("twice");
    param["fns"][0]["body"] = json!({"kind": "local", "name": "twice"});
    ways_rejects(
        param,
        "the name `twice` is already the name of a local function",
        "/body/fns/0/params/0/0",
    );
    ways_rejects(
        group("twice", local_k(), apply("twice", vec![n(), one()])),
        "the local function `twice` takes 1 inputs, not 2",
        "/body/body",
    );
    ways_rejects(
        group(
            "twice",
            local_k(),
            apply(
                "twice",
                vec![json!({"kind": "literal", "type": {"t": "Text"}, "value": "x"})],
            ),
        ),
        "input 0 of the local function `twice` is Text, but it takes Number",
        "/body/body/args/0",
    );
    ways_rejects(
        group(
            "twice",
            json!({"kind": "literal", "type": {"t": "Boolean"}, "value": true}),
            apply("twice", vec![n()]),
        ),
        "the local function `twice` gives Boolean, but it says it gives Number",
        "/body/fns/0/body",
    );
    // A function body can't read the name of the lambda it is applied from.
    let map = json!({"kind": "builtin", "name": "sum", "args": [{"kind": "map",
        "list": {"kind": "builtin", "name": "range", "args": [n()]},
        "fn": {"param": "x", "body": apply("peek", vec![json!({"kind": "local", "name": "x"})])}}]});
    ways_rejects(
        group("peek", json!({"kind": "local", "name": "x"}), map),
        "there's no name `x` here",
        "/body/fns/0/body/name",
    );
}

/// R-IR-01: the prelude records are listed like any record when reached, through fields too, and `types` lists
/// exactly those: a goal that reaches `HttpResponse` reaches `HttpHeader`, and one that doesn't lists neither.
#[test]
fn prelude_records_are_listed_in_the_ir_types_when_reached() {
    let program = program(
        "language: velme/0.3\n\n\
         goal Pick(r: HttpResponse) -> Text?:\n    plan: \"The body.\"\n\n\
         goal Save(t: Text) -> List<OutputFile>:\n    plan: \"A file.\"\n\n\
         goal Plain(t: Text) -> Text:\n    plan: \"Echo.\"\n",
    );
    let types = |goal: &str| -> Vec<String> {
        let (types, _) = velme_ir::goal_tables(&program, goal_id(&program, goal)).expect("the compiler's tables");
        types.keys().cloned().collect()
    };
    assert_eq!(types("Pick"), ["HttpHeader", "HttpResponse"]);
    assert_eq!(types("Save"), ["OutputFile"]);
    assert!(types("Plain").is_empty());
    // A document that leaves out what is reached, or lists what isn't, is `VL0402` at `/types`.
    let header = r#""HttpHeader": {"fields": [["name", {"t": "Text"}], ["value", {"t": "Text"}]]}"#;
    let response = r#""HttpResponse": {"fields": [["status", {"t": "Number"}],
        ["headers", {"t": "List", "of": {"t": "Record", "name": "HttpHeader"}}], ["body", {"t": "Text"}]]}"#;
    let doc = |types: &str| {
        format!(
            r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "Pick",
              "types": {{{types}}}, "domains": {{}}, "inputs": [["r", {{"t": "Record", "name": "HttpResponse"}}]],
              "output": {{"t": "Optional", "of": {{"t": "Text"}}}},
              "body": {{"kind": "field", "of": {{"kind": "input", "name": "r"}}, "field": "body"}}}}"#
        )
    };
    accepts(&program, "Pick", &doc(&format!("{header}, {response}")));
    rejects(&program, "Pick", Origin::Complete, &doc(response), Code::IRInvalid);
}

#[test]
fn ac_ir_30_map_and_entry_annotation_boundaries_are_recursive() {
    let program = goals();
    let base = golden("parse_scores");
    for tag in ["Map", "Entry"] {
        let annotation = json!({"t":"List", "of":{"t":"Optional", "of": {
            "t":tag, "key":{"t":"Text"}, "value":{"t":"Number"}
        }}});
        for path in ["/output", "/inputs/0/1", "/types/Scores/fields/0/1", "/body/as"] {
            let document = edit(base.clone(), path, annotation.clone());
            rejects(
                &program,
                "ParseScores",
                Origin::Complete,
                &document,
                Code::IRSchemaInvalid,
            );
        }
        let literal = json!({"kind":"literal", "type": annotation, "value": []});
        let document = edit(base.clone(), "/body", literal);
        rejects(
            &program,
            "ParseScores",
            Origin::Complete,
            &document,
            Code::IRSchemaInvalid,
        );
    }
    let body: Node = from_json_str(r#"{"kind":"list","of":{"t":"Map","key":{"t":"Text"},"value":{"t":"Entry","key":{"t":"Number"},"value":{"t":"Text"}}},"items":[]}"#, ReservedKeys::Reject).expect("body annotations allow maps and entries");
    assert!(matches!(body, Node::List { .. }));
    let schema = velme_ir::schema();
    for name in ["SignatureType", "LiteralType"] {
        let text = schema["$defs"][name].to_string();
        assert!(
            !text.contains("\"Map\"") && !text.contains("\"Entry\""),
            "{name}: {text}"
        );
        assert!(text.contains(name), "{name} must recurse through itself: {text}");
    }
    let body = schema["$defs"]["BodyType"].to_string();
    assert!(body.contains("\"Map\"") && body.contains("\"Entry\""));
}

#[test]
fn map_nodes_validate_shapes_keys_and_names() {
    let program = goals();
    let base = golden("parse_scores");
    let literal = json!({"kind":"literal", "type":{"t":"Number"}, "value":1});
    let map = json!({"kind":"map_lit", "key":{"t":"Number"}, "value":{"t":"Number"}, "entries":[[literal.clone(),literal.clone()]]});
    let wrap = |node: Value| {
        edit(
            base.clone(),
            "/body",
            json!({"kind":"let", "bind":[["m",node]], "body":base["body"]}),
        )
    };
    accepts(&program, "ParseScores", &wrap(map.clone()).to_string());
    let mut bad = map.clone();
    bad["key"] = json!({"t":"Boolean"});
    bad["entries"][0][0] = json!({"kind":"literal", "type":{"t":"Boolean"}, "value":true});
    rejects(&program, "ParseScores", Origin::Complete, &wrap(bad), Code::IRInvalid);
    let mut empty = map.clone();
    empty["entries"] = json!([]);
    rejects(
        &program,
        "ParseScores",
        Origin::Complete,
        &wrap(empty),
        Code::IRSchemaInvalid,
    );
    let mut many = map;
    many["entries"] = Value::Array(vec![json!([literal.clone(), literal]); MAX_MAP_PAIRS + 1]);
    rejects(&program, "ParseScores", Origin::Complete, &wrap(many), Code::IRInvalid);
    let missing = json!({"kind":"to_map", "list":{"kind":"list", "of":{"t":"Number"}, "items":[]},
        "fn":{"param":"x", "key":{"kind":"local","name":"x"}, "value":{"kind":"local","name":"missing"}}});
    rejects(
        &program,
        "ParseScores",
        Origin::Complete,
        &wrap(missing),
        Code::IRInvalid,
    );
}

#[test]
fn a1_map_lit_pair_limit_is_checked_at_stage_2() {
    let program = goals();
    let base = golden("parse_scores");
    let literal = json!({"kind":"literal", "type":{"t":"Number"}, "value":1});
    let pair = json!([literal.clone(), literal]);
    let mut map = json!({"kind":"map_lit", "key":{"t":"Number"}, "value":{"t":"Number"},
        "entries":vec![pair.clone(); MAX_MAP_PAIRS]});
    let at_limit = edit(
        base.clone(),
        "/body",
        json!({"kind":"let", "bind":[["m", map.clone()]], "body":base["body"]}),
    );
    accepts(&program, "ParseScores", &at_limit);

    map["entries"].as_array_mut().expect("pairs").push(pair);
    let over_limit = edit(base, "/body", map);
    from_json_str::<Goal>(&over_limit, ReservedKeys::Reject).expect("the pair cap is not a schema limit");
    let calls = compiler_calls(&program, "ParseScores");
    let request = Request {
        program: &program,
        goal: goal_id(&program, "ParseScores"),
        calls: &calls,
        origin: Origin::Complete,
    };
    let findings = validate_detailed(&over_limit, &request).expect_err("too many pairs");
    assert_eq!(findings.len(), 1, "{findings:#?}");
    let finding = &findings[0];
    assert_eq!(finding.diagnostic.code, Code::IRInvalid);
    assert_eq!(finding.stage, "structure");
    assert_eq!(finding.path, "/body/entries");
    assert!(finding.diagnostic.message.contains(&MAX_MAP_PAIRS.to_string()));

    let schema: Value =
        serde_json::from_str(&read(&repo("crates/velme-ir/schema/ir-0.4.json"))).expect("committed schema");
    let map_schema = schema["$defs"]["Node"]["oneOf"]
        .as_array()
        .expect("node alternatives")
        .iter()
        .find(|node| node["properties"]["kind"]["const"] == "map_lit")
        .expect("map literal schema");
    let entries = &map_schema["properties"]["entries"];
    assert_eq!(entries["minItems"], json!(1));
    assert!(entries.get("maxItems").is_none(), "{entries}");
}

#[test]
fn map_equality_and_encoding_are_rejected() {
    let program = goals();
    let base = golden("parse_scores");
    let map = json!({"kind":"map_lit", "key":{"t":"Text"}, "value":{"t":"Number"},
        "entries":[[{"kind":"literal","type":{"t":"Text"},"value":"x"}, {"kind":"literal","type":{"t":"Number"},"value":1}]]});
    let local = json!({"kind":"local","name":"m"});
    let wrap = |test: Value| {
        edit(
            base.clone(),
            "/body",
            json!({"kind":"let", "bind":[["m",map], ["test",test]], "body":base["body"]}),
        )
    };
    let equality = json!({"kind":"binary", "op":"eq", "left":local, "right":local});
    let diag = rejects(
        &program,
        "ParseScores",
        Origin::Complete,
        &wrap(equality),
        Code::IRInvalid,
    );
    assert!(diag.help.as_deref().unwrap_or_default().contains("m.keys()"));
    let encode = json!({"kind":"builtin","name":"encode_json","args":[local]});
    rejects(
        &program,
        "ParseScores",
        Origin::Complete,
        &wrap(encode),
        Code::IRInvalid,
    );
}

#[test]
fn map_collection_nodes_bind_their_lambdas() {
    let program = goals();
    let base = golden("parse_scores");
    let list = json!({"kind":"list", "of":{"t":"Number"}, "items":[]});
    let x = json!({"kind":"local", "name":"x"});
    let nodes = [
        json!({"kind":"group_by", "list":list, "fn":{"param":"x", "body":x}}),
        json!({"kind":"to_map", "list":list, "fn":{"param":"x", "key":x, "value":x}}),
    ];
    for node in nodes {
        let doc = edit(
            base.clone(),
            "/body",
            json!({"kind":"let", "bind":[["m",node]], "body":base["body"]}),
        );
        accepts(&program, "ParseScores", &doc.to_string());
    }
}

#[test]
fn ac_ir_34_text_add_is_valid_and_mixed_add_has_conversion_help() {
    let program = goals();
    let base = golden("parse_scores");
    let text = json!({"kind":"literal", "type":{"t":"Text"}, "value":"a"});
    let number = json!({"kind":"literal", "type":{"t":"Number"}, "value":1});
    let body = |right: Value| json!({"kind":"let", "bind":[["joined", {"kind":"binary", "op":"add", "left":text, "right":right}]], "body":base["body"]});
    accepts(
        &program,
        "ParseScores",
        &edit(base.clone(), "/body", body(text.clone())),
    );
    let diag = invalid(&program, "ParseScores", &edit(base.clone(), "/body", body(number)));
    assert!(
        diag.help
            .as_deref()
            .is_some_and(|help| help.contains("to_text") && help.contains("f-string"))
    );
}

#[test]
fn ac_ir_35_round_modes_are_literals_and_listed_in_help() {
    let program = goals();
    let base = golden("parse_scores");
    let num = json!({"kind":"literal", "type":{"t":"Number"}, "value":1});
    let text = |s: &str| json!({"kind":"literal", "type":{"t":"Text"}, "value":s});
    let call = |mode: Value| json!({"kind":"builtin", "name":"round", "args":[num,num,mode]});
    let wrap = |node: Value| {
        edit(
            base.clone(),
            "/body",
            json!({"kind":"let", "bind":[["rounded",node]], "body":base["body"]}),
        )
    };
    for mode in velme_builtins::ROUND_MODES {
        accepts(&program, "ParseScores", &wrap(call(text(mode))));
    }
    for mode in [text("nearest"), json!({"kind":"input", "name":"raw"})] {
        let diag = invalid(&program, "ParseScores", &wrap(call(mode)));
        let help = diag.help.unwrap_or_default();
        for mode in velme_builtins::ROUND_MODES {
            assert!(help.contains(mode), "{help}");
        }
    }
}

#[test]
fn ac_ir_37_text_overloads_and_subscript_hints() {
    let program = goals();
    let base = golden("parse_scores");
    let text = json!({"kind":"literal", "type":{"t":"Text"}, "value":"abc"});
    let boolean = json!({"kind":"literal", "type":{"t":"Boolean"}, "value":true});
    let num = json!({"kind":"literal", "type":{"t":"Number"}, "value":0});
    let map =
        json!({"kind":"map_lit", "key":{"t":"Number"}, "value":{"t":"Number"}, "entries":[[num.clone(),num.clone()]]});
    let list = json!({"kind":"list", "of":{"t":"Text"}, "items":[text.clone()]});
    let call = |name: &str, args: Vec<Value>| json!({"kind":"builtin", "name":name, "args":args});
    let wrap = |node: Value| {
        edit(
            base.clone(),
            "/body",
            json!({"kind":"let", "bind":[["test",node]], "body":base["body"]}),
        )
    };
    for node in [
        call("to_text", vec![text.clone()]),
        call("contains", vec![text.clone(), text.clone()]),
        call("contains", vec![list, text.clone()]),
        call("contains", vec![map.clone(), num.clone()]),
    ] {
        accepts(&program, "ParseScores", &wrap(node));
    }
    for name in ["at", "slice"] {
        let diag = invalid(
            &program,
            "ParseScores",
            &wrap(call(name, vec![text.clone(), num.clone()])),
        );
        assert!(diag.help.unwrap_or_default().contains("Text can't be indexed"));
        let diag = invalid(
            &program,
            "ParseScores",
            &wrap(call(name, vec![map.clone(), num.clone()])),
        );
        assert_eq!(diag.help.as_deref(), Some("use `m.get(k)` or `m.get(k, default)`"));
    }
    let diag = invalid(&program, "ParseScores", &wrap(call("to_text", vec![boolean])));
    assert!(diag.help.unwrap_or_default().contains("if"));
    let optional = call("to_number", vec![text]);
    let diag = invalid(&program, "ParseScores", &wrap(call("to_text", vec![optional])));
    assert!(diag.help.unwrap_or_default().contains("unwrap_or"));
}

fn date_literal(value: &str) -> Value {
    json!({"kind":"literal", "type":{"t":"Date"}, "value":value})
}

fn date_document(output: Value, body: &Value) -> String {
    document("Probe", json!([]), output, &body.to_string())
}

#[test]
fn ac_ir_38_date_schema_and_literal_values() {
    use velme_test_support::ir_json::builtin;

    let schema = velme_ir::schema();
    let date = json!({"t":"Date"});
    let defs = &schema["$defs"];
    let branch = |ty: &str, tag: &str, name: &str| {
        defs[ty]["oneOf"]
            .as_array()
            .expect("schema alternatives")
            .iter()
            .find(|s| s["properties"][tag]["const"] == name)
            .expect("schema branch")
    };
    let ref_at = |schema: &Value, path: &str, ty: &str| {
        assert_eq!(schema.pointer(path), Some(&json!(format!("#/$defs/{ty}"))));
        let leaf = branch(ty, "t", "Date");
        assert!(velme_test_support::schema::violations(leaf, &date).is_empty());
    };
    ref_at(&schema, "/properties/inputs/items/prefixItems/1/$ref", "SignatureType");
    ref_at(&schema, "/properties/output/$ref", "SignatureType");
    ref_at(
        &defs["RecordType"],
        "/properties/fields/items/prefixItems/1/$ref",
        "SignatureType",
    );
    ref_at(
        branch("Node", "kind", "literal"),
        "/properties/type/$ref",
        "LiteralType",
    );
    ref_at(branch("Node", "kind", "decode"), "/properties/as/$ref", "LiteralType");
    ref_at(branch("Node", "kind", "list"), "/properties/of/$ref", "BodyType");
    ref_at(branch("BodyType", "t", "Map"), "/properties/key/$ref", "BodyType");

    let text_literal = json!({"kind":"literal","type":{"t":"Text"},"value":"2026-03-20"});
    let checked = program("language: velme/0.4\ngoal Probe() -> Date:\n    plan: \"Return a date.\"\n");
    accepts(
        &checked,
        "Probe",
        &date_document(date.clone(), &date_literal("2026-03-20")),
    );
    for bad in ["2026-02-30", "20260320"] {
        invalid(&checked, "Probe", &date_document(date.clone(), &date_literal(bad)));
    }
    let checked = program("language: velme/0.4\ngoal Probe() -> Number:\n    plan: \"Return the weekday.\"\n");
    let ir = date_document(json!({"t":"Number"}), &builtin("weekday", &[text_literal]));
    let diags = run(&checked, "Probe", Origin::Complete, &ir).expect_err("Text is not a Date");
    assert!(
        diags
            .iter()
            .any(|d| d.code == Code::IRInvalid && d.help.as_deref().is_some_and(|h| h.contains("date(2026, 3, 20)"))),
        "{diags:#?}"
    );
}

// AC-BLT-52: the IR validates the same literal pattern contract as check expressions.
#[test]
fn ac_ir_39_date_operators_fields_and_patterns() {
    use velme_test_support::ir_json::{binary, builtin, literal};

    let number = json!({"t":"Number"});
    let boolean = json!({"t":"Boolean"});
    let d = date_literal("2026-03-20");
    let numbers = program("language: velme/0.4\ngoal Probe() -> Number:\n    plan: \"Return a number.\"\n");
    let booleans = program("language: velme/0.4\ngoal Probe() -> Boolean:\n    plan: \"Compare two dates.\"\n");
    for name in ["year", "month", "day", "hour"] {
        let ir = date_document(number.clone(), &json!({"kind":"field","of":d,"field":name}));
        if name == "hour" {
            let diag = invalid(&numbers, "Probe", &ir);
            assert!(diag.message.contains("hour"), "{diag:#?}");
        } else {
            accepts(&numbers, "Probe", &ir);
        }
    }
    for op in ["lt", "eq"] {
        accepts(
            &booleans,
            "Probe",
            &date_document(boolean.clone(), &binary(op, d.clone(), d.clone())),
        );
        let raw_date = json!({"kind":"literal","type":{"t":"Text"},"value":"2026-03-20"});
        let diag = invalid(
            &booleans,
            "Probe",
            &date_document(boolean.clone(), &binary(op, d.clone(), raw_date)),
        );
        assert!(diag.help.as_deref().is_some_and(|h| h.contains("date(2026, 3, 20)")));
    }
    invalid(
        &booleans,
        "Probe",
        &date_document(boolean, &binary("eq", d.clone(), literal(0))),
    );
    for (body, hint) in [
        (binary("add", d.clone(), literal(1)), Some("add_days")),
        (binary("sub", d.clone(), d.clone()), Some("days_between")),
        (json!({"kind":"unary","op":"neg","arg":d}), None),
    ] {
        let diag = invalid(&numbers, "Probe", &date_document(number.clone(), &body));
        if let Some(hint) = hint {
            assert!(diag.help.as_deref().is_some_and(|h| h.contains(hint)), "{diag:#?}");
        }
    }

    let texts = program("language: velme/0.4\ngoal Probe() -> Text:\n    plan: \"Return a string.\"\n");
    let text = json!({"t":"Text"});
    let string = |value: &str| json!({"kind":"literal","type":text,"value":value});
    for bad in [
        string("%b"),
        string("%y"),
        string("%"),
        string(&"x".repeat(65)),
        builtin("concat", &[string("%"), string("Y")]),
    ] {
        let diag = invalid(
            &texts,
            "Probe",
            &date_document(text.clone(), &builtin("format_date", &[d.clone(), bad])),
        );
        assert!(diag.help.as_deref().is_some_and(|h| h.contains("%-d")), "{diag:#?}");
    }
    let date = json!({"t":"Optional","of":{"t":"Date"}});
    let dates = program("language: velme/0.4\ngoal Probe() -> Date?:\n    plan: \"Parse a date.\"\n");
    for bad in ["%Y-%m", "%Y-%m-%m-%d"] {
        let diag = invalid(
            &dates,
            "Probe",
            &date_document(
                date.clone(),
                &builtin("parse_date", &[string("2026-03-20"), string(bad)]),
            ),
        );
        assert!(diag.help.as_deref().is_some_and(|h| h.contains("%-d")), "{diag:#?}");
    }
}

/// P6d2 fix 3, 4 and 10: a Text where the catalog fixes a parameter to Date is `types-15` with the `date(…)` help for
/// every such parameter (not a name list), a `Date?` is told to unwrap, `b - s` reads like the builtins, and
/// `to_text`'s help names Date.
#[test]
fn p6d2_fix3_every_date_parameter_reads_a_text_as_a_date() {
    use velme_test_support::ir_json::{binary, builtin, literal};

    let p = program(
        "language: velme/0.4\ngoal Probe(s: Text, d: Date, o: Date?, flag: Boolean) -> Number:\n    plan: \"Probe.\"\n",
    );
    let inputs = json!([["s", {"t":"Text"}], ["d", {"t":"Date"}], ["o", {"t":"Optional","of":{"t":"Date"}}], ["flag", {"t":"Boolean"}]]);
    let input = |name: &str| json!({"kind":"input","name":name});
    let check = |body: &Value| {
        invalid(
            &p,
            "Probe",
            &document("Probe", inputs.clone(), json!({"t":"Number"}), &body.to_string()),
        )
    };
    for body in [
        builtin("weekday", &[input("s")]),
        builtin("end_of_month", &[input("s")]),
        builtin("days_between", &[input("s"), input("d")]),
        builtin("years_between", &[input("d"), input("s")]),
        builtin("months_between", &[input("s"), input("s")]),
        builtin("add_days", &[input("s"), literal(1)]),
        builtin(
            "format_date",
            &[
                input("s"),
                json!({"kind":"literal","type":{"t":"Text"},"value":"%Y-%m-%d"}),
            ],
        ),
        binary("sub", input("d"), input("s")),
        binary("sub", input("s"), input("d")),
    ] {
        let diag = check(&body);
        assert!(
            diag.help.as_deref().is_some_and(|h| h.contains("date(2026, 3, 20)")),
            "{body}: {diag:#?}"
        );
    }
    // A `Date?` argument is told to unwrap it (finding 4), not only that the builtin "takes a Date".
    for body in [
        builtin("add_days", &[input("o"), literal(1)]),
        builtin("weekday", &[input("o")]),
        builtin("days_between", &[input("d"), input("o")]),
    ] {
        let diag = check(&body);
        assert!(diag.message.contains("takes a Date"), "{diag:#?}");
        assert!(
            diag.help.as_deref().is_some_and(|h| h.contains("unwrap_or")),
            "{diag:#?}"
        );
    }
    // A Number is not a Text: no `date(…)` help, still one finding.
    let diag = check(&builtin("weekday", &[literal(3)]));
    assert!(diag.help.is_none(), "{diag:#?}");
    // Finding 10: the `to_text` help names Date on 0.4 only.
    let diag = check(&builtin("to_text", &[input("flag")]));
    assert!(
        diag.help.as_deref().is_some_and(|h| h.contains("Number, Text or Date")),
        "{diag:#?}"
    );
    let old = program("language: velme/0.3\ngoal Probe(flag: Boolean) -> Text:\n    plan: \"Probe.\"\n");
    let diag = invalid(
        &old,
        "Probe",
        &document(
            "Probe",
            json!([["flag", {"t":"Boolean"}]]),
            json!({"t":"Text"}),
            &builtin("to_text", &[input("flag")]).to_string(),
        ),
    );
    assert!(
        diag.help.as_deref().is_some_and(|h| h.contains("a Number or Text")),
        "{diag:#?}"
    );
}

#[test]
fn ac_ir_40_date_tag_builtins_and_clock_require_source_04() {
    use velme_test_support::ir_json::{binary, builtin, literal};

    let source = "goal Probe() -> Boolean:\n    effects clock\n    plan: \"Return a flag.\"\n";
    let legacy = program(source);
    let current = program(&format!("language: velme/0.4\n{source}"));
    let d = date_literal("2026-03-20");
    let is_empty = |arg| json!({"kind":"unary","op":"is_empty","arg":arg});
    let body_cases = [
        binary("eq", d.clone(), d),
        binary(
            "eq",
            builtin("date", &[literal(2026), literal(3), literal(20)]),
            builtin("date", &[literal(2026), literal(3), literal(20)]),
        ),
        is_empty(builtin(
            "minimum",
            &[json!({"kind":"list","of":{"t":"Date"},"items":[]})],
        )),
        binary(
            "eq",
            json!({"kind":"effect","op":"today","args":[]}),
            json!({"kind":"effect","op":"today","args":[]}),
        ),
    ];
    for body in body_cases {
        let text = date_document(json!({"t":"Boolean"}), &body).replace("\"effects\": []", "\"effects\":[\"clock\"]");
        accepts(&current, "Probe", &text);
        let diags = run(&legacy, "Probe", Origin::Complete, &text).expect_err("gated");
        assert!(
            diags
                .iter()
                .any(|d| d.code == Code::IRInvalid && d.help.as_deref() == Some("Dates need `language: velme/0.4`")),
            "{diags:#?}"
        );
    }
}

// AC-BLT-55's capability check. The live, replay and clock-range cases live in velme-runtime.
#[test]
fn today_without_clock_is_denied_like_now_ms() {
    let p = program(
        "language: velme/0.4\ngoal Day() -> Date:\n    plan: \"Return today.\"\ngoal Now() -> Number:\n    plan: \"Return the clock reading.\"\n",
    );
    for (goal, op) in [("Day", "today"), ("Now", "now_ms")] {
        let body = json!({"kind":"effect", "op":op, "args":[]});
        let doc = effect_document(&p, goal, body);
        let diag = rejects(&p, goal, Origin::Candidate, &doc.to_string(), Code::CapabilityDenied);
        at(&diag, "/body/op");
    }
}

#[test]
fn finding_1_local_date_names_are_reserved_only_when_available() {
    use velme_test_support::ir_json::literal;

    let source = "goal Probe() -> Number:\n    plan: \"Return a number.\"\n";
    let legacy = program(source);
    let modern = program(&format!("language: velme/0.4\n{source}"));
    let request = Request {
        program: &modern,
        goal: goal_id(&modern, "Probe"),
        calls: &[],
        origin: Origin::Complete,
    };
    for name in ["weekday", "date", "today"] {
        let body = group(name, local_k(), apply(name, vec![literal(1)]));
        let ir = date_document(json!({"t":"Number"}), &body);
        accepts(&legacy, "Probe", &ir);
        let findings = validate_detailed(&ir, &request).expect_err("reserved name");
        assert!(
            findings
                .iter()
                .any(|f| f.rule == "names-16" && f.path == "/body/fns/0/name"),
            "{findings:#?}"
        );
    }
}

#[test]
fn finding_7_generic_date_argument_has_a_literal_hint() {
    use velme_test_support::ir_json::builtin;

    let p = program("language: velme/0.4\ngoal Probe() -> Boolean:\n    plan: \"Read the dates.\"\n");
    let dates = json!({"kind":"list","of":{"t":"Date"},"items":[date_literal("2026-03-20")]});
    let text = json!({"kind":"literal","type":{"t":"Text"},"value":"2026-03-20"});
    let ir = date_document(json!({"t":"Boolean"}), &builtin("contains", &[dates, text]));
    let diag = invalid(&p, "Probe", &ir);
    assert!(diag.help.as_deref().is_some_and(|h| h.contains("date(2026, 3, 20)")));
}

#[test]
fn f10_date_literal_and_sort_diagnostics() {
    use velme_test_support::ir_json::{binary, builtin};

    let p = program("language: velme/0.4\ngoal Probe() -> Boolean:\n    plan: \"Read the dates.\"\n");
    let request = Request {
        program: &p,
        goal: goal_id(&p, "Probe"),
        calls: &[],
        origin: Origin::Complete,
    };
    let text = json!({"kind":"literal","type":{"t":"Text"},"value":"2026-03-20"});
    let local = json!({"kind":"local","name":"x"});
    let boolean = json!({"t":"Boolean"});
    let list = json!({"kind":"list","of":{"t":"Date"},"items":[text]});
    let wrap = |bind: Value| {
        date_document(
            boolean.clone(),
            &json!({
                "kind":"let","bind":[["xs",bind]],"body":{"kind":"literal","type":boolean,"value":true}
            }),
        )
    };
    let findings = validate_detailed(&wrap(list), &request).expect_err("Text is not a Date");
    assert_eq!(
        findings.iter().map(|f| f.rule).collect::<Vec<_>>(),
        ["types-15"],
        "{findings:#?}"
    );

    let compare = binary("eq", builtin("parse_date", std::slice::from_ref(&text)), text.clone());
    let diag = invalid(&p, "Probe", &date_document(boolean.clone(), &compare));
    assert!(diag.help.as_deref().is_some_and(|h| h.contains("date(2026, 3, 20)")));

    let sorted = json!({
        "kind":"sort_by","list":{"kind":"list","of":{"t":"Text"},"items":[text]},
        "key":{"param":"x","body":local},"descending":false
    });
    let ir = wrap(sorted);
    let legacy = program("goal Probe() -> Boolean:\n    plan: \"Read the dates.\"\n");
    assert!(invalid(&p, "Probe", &ir).message.contains("a Number or a Date"));
    assert!(!invalid(&legacy, "Probe", &ir).message.contains("a Number or a Date"));
}

#[test]
fn f11_date_list_date_map_key_and_year_comparison_validate() {
    let p = program("language: velme/0.4\ngoal Probe() -> Boolean:\n    plan: \"Read the dates.\"\n");
    let dates = json!({"kind":"list","of":{"t":"Date"},"items":[date_literal("2026-03-20")]});
    let map = json!({
        "kind":"to_map","list":dates,"fn":{"param":"x","key":{"kind":"local","name":"x"},"value":{"kind":"local","name":"x"}}
    });
    let ir = date_document(
        json!({"t":"Boolean"}),
        &json!({
            "kind":"let","bind":[["by_date",map]],"body":{"kind":"literal","type":{"t":"Boolean"},"value":true}
        }),
    );
    accepts(&p, "Probe", &ir);
    accepts(
        &p,
        "Probe",
        include_str!("../../../tests/golden/ir/dates/date_year_before.json"),
    );
}

#[test]
fn f11_date_record_signature_keeps_canonical_fingerprint_bytes() {
    let p = program(
        "language: velme/0.4\ntype Event:\n    day: Date\ngoal Probe(event: Event) -> Date:\n    plan: \"Read the date.\"\n",
    );
    let id = goal_id(&p, "Probe");
    let expected = r#"{"goal":"Probe","inputs":[["event",{"name":"Event","t":"Record"}]],"output":{"t":"Date"},"types":{"Event":{"fields":[["day",{"t":"Date"}]]}}}"#;
    let doc = velme_ir::signature_document(&p, id).expect("signature document");
    assert_eq!(velme_ir::to_canonical_string(&doc).expect("signature bytes"), expected);
    assert_eq!(
        signature(&p, id).expect("fingerprint"),
        velme_ir::Fingerprint::of_bytes(expected.as_bytes())
    );
}

#[test]
fn trusted_expressions_keep_the_owning_goals_versions() {
    use velme_ir::Versions;

    for header in ["0.5", "0.6"] {
        let p = program(&format!(
            r#"language: velme/{header}
type Age = Number where value >= 0
goal Child(n: Number) -> Number:
    plan: "Return n."
goal Parent(n: Number, ns: List<Number>) -> Number:
    effects send
    call:
        items = for x in ns: Child(x)
        when n > 0:
            g = Child(n)
        otherwise:
            g = Child(0)
    plan: "Return g."
"#
        ));
        let predicate = validate_predicate(&p);
        for name in ["Child", "Parent"] {
            let id = goal_id(&p, name);
            let goal = &p.goals[id.0];
            let versions = Versions::select(p.version(), &goal.effects);
            let expected = match (header, name) {
                ("0.5", "Parent") => ("0.4", "0.5"),
                ("0.5", _) => ("0.4", "0.4"),
                _ => ("0.5", "0.6"),
            };
            assert_eq!((versions.ir, versions.builtins), expected);
            let scope = CheckScope::new(&p, goal).expect("scope");
            let literal = || {
                from_json_str(
                    r#"{"kind":"literal","type":{"t":"Boolean"},"value":true}"#,
                    ReservedKeys::Reject,
                )
                .expect("literal")
            };
            for expr in [
                scope.validate(literal(), &HirType::Boolean).expect("check"),
                CheckScope::validate_literal(&p, goal, versions, literal(), &HirType::Boolean).expect("literal"),
            ] {
                assert_eq!(expr.versions(), versions);
                assert_eq!(expr.trusted().versions(), versions);
            }
            assert_eq!(predicate.trusted(versions).versions(), versions);
            let calls = compiler_calls(&p, name);
            let validated = velme_ir::validate_calls(&p, id, calls.clone()).expect("calls");
            let mut doc = velme_ir::wired_goal(&p, id, calls).expect("envelope");
            doc.body = Node::Input { name: "n".into() };
            let valid = run(&p, name, Origin::Complete, &serde_json::to_string(&doc).expect("IR")).expect("complete");
            assert_eq!(valid.versions(), versions);
            assert_eq!(valid.body().versions(), versions);
            for wired in [&validated, valid.as_ref()] {
                assert_eq!(wired.versions(), versions);
                if name == "Parent" {
                    assert_eq!(wired.call_each(0).expect("each").1.versions(), versions);
                    assert_eq!(wired.call_args(0)[0].versions(), versions);
                    assert_eq!(wired.condition(0, 0).expect("gate").versions(), versions);
                }
            }
        }
        assert_eq!(
            predicate.trusted(Versions::for_domain_probe(&p)).versions(),
            Versions::select(p.version(), &[])
        );
    }

    fn validate_predicate(p: &Program) -> velme_ir::TrustedCondition {
        let node = from_json_str(
            r#"{"kind":"literal","type":{"t":"Boolean"},"value":true}"#,
            ReservedKeys::Reject,
        )
        .expect("predicate");
        velme_ir::validate_condition(p, velme_sema::hir::DomainId(0), node, "value").expect("condition")
    }
}

/// AC-IR-45: IR 0.5 mixes `[name, type, key]` triples (including explicit key == name) with `[name, type]` pairs,
/// constructs/reads by Velme name, uses effective keys in JSON literals, and rejects triples in IR 0.4 on read.
#[test]
fn ac_ir_45_record_field_triples_and_json_literals() {
    let source = r#"language: velme/0.6

type Post:
    likes as "+1": Number
    x: Text
    y as "y": Text

goal Echo(p: Post) -> Post:
    plan: "Return p."
"#;
    let p = program(source);
    let id = goal_id(&p, "Echo");
    let (types, domains) = velme_ir::goal_tables(&p, id).expect("tables");
    let post = &types["Post"];
    assert_eq!(post.fields[0].json_key.as_deref(), Some("+1"));
    assert_eq!(post.fields[1].json_key, None);
    assert_eq!(post.fields[2].json_key.as_deref(), Some("y"));
    let serialized = velme_ir::to_canonical_string(post).expect("serializes");
    assert_eq!(
        serialized,
        r#"{"fields":[["likes",{"t":"Number"},"+1"],["x",{"t":"Text"}],["y",{"t":"Text"},"y"]]}"#
    );

    // Construct and read `likes` by Velme name, and read a JSON literal keyed by `"+1"`.
    let ir = json!({
        "ir_version": "0.5",
        "builtins_version": "0.6",
        "goal": "Echo",
        "effects": [],
        "types": {
            "Post": {
                "fields": [
                    ["likes", {"t": "Number"}, "+1"],
                    ["x", {"t": "Text"}],
                    ["y", {"t": "Text"}, "y"]
                ]
            }
        },
        "domains": domains,
        "inputs": [["p", {"t": "Record", "name": "Post"}]],
        "output": {"t": "Record", "name": "Post"},
        "body": {
            "kind": "record",
            "type": "Post",
            "fields": {
                "likes": {
                    "kind": "field",
                    "field": "likes",
                    "of": {
                        "kind": "literal",
                        "type": {"t": "Record", "name": "Post"},
                        "value": {"+1": 7, "x": "hi", "y": "same"}
                    }
                },
                "x": {"kind": "field", "field": "x", "of": {"kind": "input", "name": "p"}},
                "y": {"kind": "field", "field": "y", "of": {"kind": "input", "name": "p"}}
            }
        }
    });
    let valid = run(&p, "Echo", Origin::Candidate, &ir.to_string()).expect("IR 0.5 validates");
    // Explicit key == name stays a triple after round-trip.
    assert!(
        velme_ir::to_canonical_string(valid.goal())
            .expect("canonical")
            .contains(r#"["y",{"t":"Text"},"y"]"#)
    );

    // A JSON literal using the Velme name `likes` instead of wire key `+1` fails validation.
    let mut bad_lit = ir.clone();
    bad_lit["body"]["fields"]["likes"]["of"]["value"] = json!({"likes": 7, "x": "hi", "y": "same"});
    let err_codes = |diags: Vec<Diagnostic>| diags.into_iter().map(|d| d.code).collect::<Vec<_>>();
    assert_eq!(
        err_codes(run(&p, "Echo", Origin::Candidate, &bad_lit.to_string()).expect_err("wrong key")),
        [Code::IRInvalid]
    );

    // Dropping an explicit key in IR 0.5 `types` fails `types-3`.
    let mut bad_types = ir.clone();
    bad_types["types"]["Post"]["fields"][2] = json!(["y", {"t": "Text"}]);
    assert_eq!(
        err_codes(run(&p, "Echo", Origin::Candidate, &bad_types.to_string()).expect_err("missing explicit key")),
        [Code::IRInvalid]
    );

    // A triple in IR 0.4 is refused on read (`from_json_str` and `validate`).
    let mut ir04 = ir.clone();
    ir04["ir_version"] = json!("0.4");
    ir04["builtins_version"] = json!("0.4");
    assert!(velme_ir::from_json_str::<velme_ir::Goal>(&ir04.to_string(), ReservedKeys::Reject).is_err());

    // Untrusted `{"$serde_json::private::Number": "5"}` in a Number literal is rejected, never forged as a Number.
    let mut forged = ir;
    forged["body"]["fields"]["likes"] = json!({
        "kind": "literal",
        "type": {"t": "Number"},
        "value": {"$serde_json::private::Number": "5"}
    });
    assert_eq!(
        err_codes(run(&p, "Echo", Origin::Candidate, &forged.to_string()).expect_err("forged number")),
        [Code::IRInvalid]
    );
}

#[test]
fn ac_blt_58_ir_takes_only_the_literal_encode_mode() {
    let p = program("language: velme/0.6\ngoal G(s: Text) -> Text:\n    plan: \"Show.\"\n");
    let input = json!({"kind":"input","name":"s"});
    for mode in [
        input.clone(),
        json!({"kind":"literal","type":{"t":"Text"},"value":"unknown"}),
    ] {
        let document = json!({"ir_version":"0.5","builtins_version":"0.6","goal":"G","inputs":[["s",{"t":"Text"}]],"types":{},"domains":{},"effects":[],"output":{"t":"Text"},"body":{"kind":"builtin","name":"encode_json","args":[input,mode]}});
        let error = invalid(&p, "G", &document.to_string());
        assert!(error.message.contains("omit_nothing"), "{error:?}");
    }
}
