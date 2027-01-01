//! The frozen mutation catalogue and its screening (R-IR-39).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::fmt::Write;

use serde_json::{Value, json};
use velme_diagnostics::Code;
use velme_ir::mutate::{CATALOGUE, MAX_ATTEMPTS, Mutations, Outcome, enumerate};
use velme_ir::{Goal, Origin, Request, ReservedKeys, from_json_str, to_canonical_string};
use velme_sema::hir::{GoalId, Program};
use velme_sema::{LanguageVersion, SourceFile, analyze};
use velme_test_support::ir_json::{apply, binary, condition, function, input, letfn, literal, local, number};
use velme_test_support::wired_goal;

fn program(version: LanguageVersion, source: &str) -> Program {
    let source = format!("language: velme/{}\n\n{source}", version.as_str());
    let (program, diagnostics) = analyze(&SourceFile::new("mutate.velme", &source));
    assert!(diagnostics.iter().all(|d| !d.is_error()), "{diagnostics:#?}");
    program.expect("source analyzes")
}

fn fixture(program: &Program, id: GoalId, body: Value) -> Goal {
    let mut goal = wired_goal(program, id).expect("goal envelope");
    goal.body = from_json_str(&body.to_string(), ReservedKeys::Reject).expect("IR body parses");
    goal
}

fn request<'a>(program: &'a Program, id: GoalId, locked: &'a Goal) -> Request<'a> {
    Request {
        program,
        goal: id,
        calls: &locked.calls,
        origin: Origin::Complete,
    }
}

fn mutations(program: &Program, id: GoalId, locked: &Goal) -> Mutations {
    enumerate(locked, &request(program, id, locked)).expect("enumeration")
}

fn list(of: Value, items: Vec<Value>) -> Value {
    json!({"kind": "list", "of": of, "items": items})
}

fn constant(ty: &str, value: Value) -> Value {
    json!({"kind": "literal", "type": {"t": ty}, "value": value})
}

fn boolean(value: bool) -> Value {
    constant("Boolean", json!(value))
}

fn date_comparison(op: &str) -> Value {
    binary(
        op,
        constant("Date", json!("2026-12-10")),
        constant("Date", json!("2026-12-11")),
    )
}

#[test]
fn ac_ir_41_catalogue_03() {
    let output = catalogue_snapshot(LanguageVersion::V03);
    insta::assert_snapshot!("ac_ir_41_catalogue_0.3", output);
}

#[test]
fn ac_ir_41_catalogue_04() {
    let output = catalogue_snapshot(LanguageVersion::V04);
    insta::assert_snapshot!("ac_ir_41_catalogue_0.4", output);
}

#[test]
fn ac_ir_41_catalogue_table_order_is_frozen() {
    let tokens: Vec<_> = CATALOGUE.iter().map(|operator| operator.token).collect();
    assert_eq!(
        tokens,
        [
            "literal.bool_flip",
            "literal.zero_to_one",
            "literal.nonzero_to_zero",
            "binary.add_to_sub",
            "binary.sub_to_add",
            "binary.mul_to_div",
            "binary.div_to_mul",
            "binary.lt_to_le",
            "binary.le_to_lt",
            "binary.gt_to_ge",
            "binary.ge_to_gt",
            "binary.eq_to_ne",
            "binary.ne_to_eq",
            "binary.and_to_or",
            "binary.or_to_and",
            "if.swap_arms",
            "sort_by.descending_flip",
            "quant.all_to_any",
            "quant.any_to_all",
        ]
    );
}

fn catalogue_snapshot(version: LanguageVersion) -> String {
    let source = include_str!("../../../tests/golden/mutate/goals.velme");
    let arithmetic = list(
        number(),
        // Mutable operands on both sides pin binary operand order in each golden.
        [literal(0), literal(-2), binary("add", literal(0), literal(2))]
            .into_iter()
            .chain(["sub", "mul", "div"].map(|op| binary(op, input("n"), input("n"))))
            .collect(),
    );
    let quantifier = |kind| json!({"kind": kind, "fn": {"param": "item", "body": input("flag")}, "list": input("xs")});
    let predicates = list(
        json!({"t": "Boolean"}),
        ["lt", "le", "gt", "ge", "eq", "ne"]
            .into_iter()
            .map(|op| binary(op, input("n"), input("n")))
            .chain(["and", "or"].map(|op| binary(op, input("flag"), input("flag"))))
            .chain([
                condition(input("flag"), boolean(true), boolean(false)),
                quantifier("all"),
                quantifier("any"),
            ])
            .collect(),
    );
    let sorting = json!({
        "kind": "sort_by", "descending": false, "key": {"param": "item", "body": local("item")}, "list": input("xs")
    });
    let screening = json!({
        "kind": "let",
        "bind": [["concat", binary("add", input("text"), input("text"))]],
        "body": condition(input("flag"), input("n"), input("n")),
    });
    let dates = date_comparison("lt");

    let program = program(version, source);
    let mut output = String::new();
    let mut operators = BTreeSet::new();
    let mut bodies = vec![&arithmetic, &predicates, &sorting, &screening];
    if version == LanguageVersion::V04 {
        bodies.push(&dates);
    }
    for (index, body) in bodies.into_iter().enumerate() {
        let id = GoalId(index);
        let locked = fixture(&program, id, body.clone());
        writeln!(output, "{}", locked.goal).expect("write to String");
        let result = mutations(&program, id, &locked);
        assert_eq!(result.omitted, 0);
        for mutation in result.entries {
            operators.insert(mutation.operator);
            let outcome = match mutation.outcome {
                Outcome::Candidate(candidate) => {
                    let canonical = to_canonical_string(&candidate.goal().body).expect("canonical candidate");
                    format!("Candidate {canonical}")
                }
                Outcome::Duplicate => "Duplicate".to_owned(),
                Outcome::Invalid => "Invalid".to_owned(),
            };
            writeln!(output, "{} {} {outcome}", mutation.path, mutation.operator).expect("write to String");
        }
    }
    assert_eq!(operators, CATALOGUE.iter().map(|operator| operator.token).collect());
    output
}

#[test]
fn ac_ir_42_duplicates_and_invalid_count_toward_the_cap() {
    let program = program(
        LanguageVersion::V03,
        "goal Probe(n: Number, flag: Boolean, text: Text) -> List<Number>:\n    plan: \"Return numbers.\"\n",
    );
    let id = GoalId(0);
    let locked = fixture(
        &program,
        id,
        json!({
            "kind": "let",
            "bind": [
                ["concat", binary("add", input("text"), input("text"))],
                ["same", condition(input("flag"), input("n"), input("n"))],
            ],
            "body": list(number(), vec![literal(0); MAX_ATTEMPTS]),
        }),
    );
    let result = mutations(&program, id, &locked);
    let entries = result.entries;
    assert_eq!(entries.len(), 64);
    assert_eq!(result.omitted, 2);
    assert_eq!(entries[0].path, "/body/bind/0/1");
    assert_eq!(entries[0].outcome, Outcome::Invalid);
    assert_eq!(entries[1].path, "/body/bind/1/1");
    assert_eq!(entries[1].outcome, Outcome::Duplicate);
    assert!(matches!(entries[63].outcome, Outcome::Candidate(_)));
    assert_eq!(entries[63].path, "/body/body/items/61");
}

#[test]
fn ac_ir_42_eligible_sites_past_the_cap_are_counted_without_entries() {
    let program = program(
        LanguageVersion::V03,
        "goal Probe() -> List<Number>:\n    plan: \"Return numbers.\"\n",
    );
    let id = GoalId(0);
    let locked = fixture(&program, id, list(number(), vec![literal(0); 256]));

    let result = mutations(&program, id, &locked);
    assert_eq!(result.entries.len(), 64);
    assert_eq!(result.omitted, 192);
}

#[test]
fn ac_ir_42_number_add_and_text_add() {
    let program = program(
        LanguageVersion::V04,
        "goal Probe(n: Number, text: Text) -> Number:\n    plan: \"Return a number.\"\n",
    );
    let id = GoalId(0);
    let locked = fixture(
        &program,
        id,
        json!({
            "kind": "let",
            "bind": [
                ["tagged_left", binary("add", constant("Text", json!("!")), input("text"))],
                ["tagged_right", binary("add", input("text"), constant("Text", json!("!")))],
                ["inferred", binary("add", input("text"), input("text"))],
            ],
            "body": binary("add", input("n"), input("n")),
        }),
    );
    let entries = mutations(&program, id, &locked).entries;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, "/body/bind/2/1");
    assert_eq!(entries[0].operator, "binary.add_to_sub");
    assert_eq!(entries[0].outcome, Outcome::Invalid);
    assert_eq!(entries[1].path, "/body/body");
    let Outcome::Candidate(candidate) = &entries[1].outcome else {
        panic!("Number add has a candidate");
    };
    let edited = serde_json::to_value(&candidate.goal().body).expect("edited body");
    assert_eq!(edited["body"], binary("sub", input("n"), input("n")));
}

#[test]
fn ac_ir_42_date_comparisons_require_source_04() {
    let source = "goal Probe() -> List<Boolean>:\n    plan: \"Compare dates.\"\n";
    let id = GoalId(0);
    let current = program(LanguageVersion::V04, source);
    let date_ops = ["lt", "le", "gt", "ge", "eq", "ne"];
    let locked = fixture(
        &current,
        id,
        list(json!({"t": "Boolean"}), date_ops.map(date_comparison).to_vec()),
    );
    let entries = mutations(&current, id, &locked).entries;
    assert_eq!(entries.len(), date_ops.len());
    for (index, (entry, op)) in entries.iter().zip(["le", "lt", "ge", "gt", "ne", "eq"]).enumerate() {
        assert_eq!(entry.path, format!("/body/items/{index}"));
        let Outcome::Candidate(candidate) = &entry.outcome else {
            panic!("Date comparison has a candidate");
        };
        let edited = serde_json::to_value(&candidate.goal().body).expect("edited body");
        assert_eq!(edited["items"][index], date_comparison(op));
    }

    let legacy = program(LanguageVersion::V03, source);
    let rejected = enumerate(&locked, &request(&legacy, id, &locked)).expect_err("legacy source rejects Dates");
    assert_eq!(rejected.code, Code::IRInvalid);
    assert_eq!(rejected.help.as_deref(), Some(LanguageVersion::dates_help().as_str()));
}

#[test]
fn ac_ir_42_nested_bodies_and_source_owned_calls() {
    let program = program(
        LanguageVersion::V03,
        "goal Child(n: Number) -> Number:\n    plan: \"Return n.\"\n\
         \ngoal Probe(n: Number) -> List<Number>:\n    call:\n        when n > 0:\n            child = Child(9)\n        otherwise:\n            child = Child(8)\n    plan: \"Return a list.\"\n\
         \ngoal Wired() -> Number:\n    call:\n        result = Child(7)\n",
    );
    let id = GoalId(1);
    let locked = fixture(
        &program,
        id,
        letfn(
            &[function("compute", &[], number(), literal(4))],
            json!({
                "kind": "map",
                "list": list(number(), vec![literal(3), local("child")]),
                "fn": {"param": "item", "body": binary("add", local("item"), apply("compute", &[]))},
            }),
        ),
    );
    let calls = serde_json::to_value(&locked.calls).expect("compiler-owned calls");
    assert_eq!(calls[0]["arms"][0]["cond"]["kind"], "binary");
    assert_eq!(calls[0]["arms"][0]["calls"][0]["args"][0], literal(9));
    let entries = mutations(&program, id, &locked).entries;
    let paths: Vec<_> = entries.iter().map(|entry| entry.path.as_str()).collect();
    assert_eq!(
        paths,
        ["/body/body/fn/body", "/body/body/list/items/0", "/body/fns/0/body"]
    );
    for entry in entries {
        let Outcome::Candidate(candidate) = entry.outcome else {
            panic!("nested site has a candidate");
        };
        assert_eq!(candidate.goal().calls, locked.calls);
    }
    let wired = wired_goal(&program, GoalId(2)).expect("compiler-produced goal");
    assert_eq!(mutations(&program, GoalId(2), &wired), Mutations::default());
}

#[test]
fn ac_ir_42_typed_preorder_sorts_record_keys_and_preserves_canonical_noops() {
    let program = program(
        LanguageVersion::V03,
        "type Report:\n    zed: Number\n    apple: Number\n\
         \ngoal Probe(flag: Boolean) -> Report:\n    plan: \"Return a report.\"\n",
    );
    let id = GoalId(0);
    let negative_zero: Value = from_json_str("-0.0", ReservedKeys::Reject).expect("noncanonical zero");
    let locked = fixture(
        &program,
        id,
        json!({
            "kind": "record",
            "type": "Report",
            "fields": {
                "zed": literal(2),
                "apple": condition(input("flag"), constant("Number", negative_zero), literal(0)),
            },
        }),
    );
    let entries = mutations(&program, id, &locked).entries;
    let paths: Vec<_> = entries.iter().map(|entry| entry.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/body/fields/apple",
            "/body/fields/apple/else",
            "/body/fields/apple/then",
            "/body/fields/zed"
        ]
    );
    assert_eq!(entries[0].outcome, Outcome::Duplicate);
    assert_eq!(entries[1].operator, entries[2].operator);
    for entry in &entries[1..] {
        assert!(matches!(entry.outcome, Outcome::Candidate(_)));
    }
}

#[test]
fn ac_ir_42_literal_payloads_are_opaque() {
    let program = program(
        LanguageVersion::V03,
        "type Operand:\n    kind: Text\n    name: Text\n\
         \ntype Payload:\n    kind: Text\n    op: Text\n    left: Operand\n    right: Operand\n\
         \ngoal Probe() -> Payload:\n    plan: \"Return a payload.\"\n",
    );
    let id = GoalId(0);
    let locked = fixture(
        &program,
        id,
        json!({
            "kind": "literal", "type": {"t": "Record", "name": "Payload"},
            "value": binary("add", input("n"), input("n")),
        }),
    );
    assert_eq!(mutations(&program, id, &locked), Mutations::default());
}
