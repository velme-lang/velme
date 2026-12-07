//! IR 0.4 dictionary typing and the boundaries of its body-only types.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use serde_json::{Value, json};
use velme_builtins::BUILTINS_VERSION;
use velme_diagnostics::Code;
use velme_ir::{IR_VERSION, Origin, Request, goal_tables, ir_type, validate};
use velme_sema::hir::{GoalId, Program};
use velme_test_support::program;

const SOURCE: &str = "language: velme/0.3\n\n\
    type Age = Number where value >= 0\n\
    type Score = Number where value >= 0\n\n\
    type Label = Text where value.length >= 1\n\n\
    goal G(age: Age, score: Score, ages: List<Age>, c: Boolean) -> Number:\n    plan: \"x\"\n\n\
    goal Scores(age: Age, score: Score, ages: List<Age>, c: Boolean) -> List<Score>:\n    plan: \"x\"\n\n\
    goal Groups(age: Age, score: Score, ages: List<Age>, c: Boolean) -> List<List<Score>>:\n    plan: \"x\"\n\n\
    goal Maybe(age: Age, score: Score, ages: List<Age>, c: Boolean) -> Score?:\n    plan: \"x\"\n\n\
    goal LabelLength(label: Label) -> Number:\n    plan: \"x\"\n";

fn ty(name: &str) -> Value {
    json!({"t":name})
}
fn number() -> Value {
    json!({"kind":"literal", "type":ty("Number"), "value":1})
}
fn input(name: &str) -> Value {
    json!({"kind":"input", "name":name})
}
fn local(name: &str) -> Value {
    json!({"kind":"local", "name":name})
}
fn call(name: &str, args: Vec<Value>) -> Value {
    json!({"kind":"builtin", "name":name, "args":args})
}
fn map(value: Value) -> Value {
    json!({"kind":"map_lit", "key":ty("Number"), "value":ty("Number"), "entries":[[number(),value]]})
}
fn unused(expr: Value) -> Value {
    json!({"kind":"let", "bind":[["test",expr]], "body":number()})
}
fn list(of: Value, items: Vec<Value>) -> Value {
    json!({"kind":"list", "of":of, "items":items})
}
fn map_type(value: Value) -> Value {
    json!({"t":"Map", "key":ty("Number"), "value":value})
}
fn entry_type(value: Value) -> Value {
    json!({"t":"Entry", "key":ty("Number"), "value":value})
}
fn group(list: Value, key: Value) -> Value {
    json!({"kind":"group_by", "list":list, "fn":{"param":"x", "body":key}})
}
fn to_map(list: Value, key: Value, value: Value) -> Value {
    json!({"kind":"to_map", "list":list, "fn":{"param":"x", "key":key, "value":value}})
}
fn document(program: &Program, name: &str, body: Value) -> Value {
    let id = GoalId(program.goals.iter().position(|g| g.name == name).expect("goal"));
    let goal = &program.goals[id.0];
    let (types, domains) = goal_tables(program, id).expect("goal tables");
    let inputs: Vec<_> = goal
        .params
        .iter()
        .map(|p| (&p.name, ir_type(program, &p.ty).expect("type")))
        .collect();
    json!({"ir_version":IR_VERSION,"builtins_version":BUILTINS_VERSION,"goal":name,"effects":[],"types":types,"domains":domains,"inputs":inputs,"output":ir_type(program,&goal.output),"body":body})
}
fn check(name: &str, body: Value, expected: Option<Code>) {
    let program = program(SOURCE);
    let id = GoalId(program.goals.iter().position(|g| g.name == name).expect("goal"));
    let doc = document(&program, name, body);
    // ir_type's Option serializes as the contained annotation.
    let result = validate(
        &doc.to_string(),
        &Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Complete,
        },
    );
    match expected {
        None => {
            result.unwrap_or_else(|d| panic!("{d:#?}\n{doc}"));
        }
        Some(code) => {
            let errors = result.expect_err("rejected");
            assert!(errors.iter().all(|d| d.code == code), "{errors:#?}\n{doc}");
        }
    }
}

#[test]
fn ac_ir_36_at_and_slice_preserve_domain_identity() {
    check(
        "Maybe",
        call("at", vec![input("ages"), number()]),
        Some(Code::IRInvalid),
    );
    check(
        "Scores",
        call("slice", vec![input("ages"), number()]),
        Some(Code::IRInvalid),
    );
}

#[test]
fn text_domain_subscripts_use_the_text_hint() {
    let program = program(SOURCE);
    let name = "LabelLength";
    let goal = velme_test_support::goal_id(&program, name);
    for builtin in ["at", "slice"] {
        let body = call(builtin, vec![input("label"), number()]);
        let errors = validate(
            &document(&program, name, body).to_string(),
            &Request {
                program: &program,
                goal,
                calls: &[],
                origin: Origin::Complete,
            },
        )
        .expect_err("Text domain subscript");
        assert!(
            errors.iter().any(|d| d.code == Code::IRInvalid
                && d.help.as_deref() == Some("Text can't be indexed: use `split`, `startswith` or `replace`")),
            "{errors:#?}"
        );
    }
}

#[test]
fn ac_ir_31_invalid_keys_and_recursive_json_encoding_are_stage_four_errors() {
    for key in [
        ty("Boolean"),
        ty("Nothing"),
        json!({"t":"Optional","of":ty("Number")}),
        json!({"t":"List","of":ty("Number")}),
        map_type(ty("Number")),
        entry_type(ty("Number")),
    ] {
        // Even empty lists validate their recursive body annotations.
        check(
            "G",
            unused(list(json!({"t":"Map","key":key,"value":ty("Number")}), vec![])),
            Some(Code::IRInvalid),
        );
        check(
            "G",
            unused(list(json!({"t":"Entry","key":key,"value":ty("Number")}), vec![])),
            Some(Code::IRInvalid),
        );
    }
    let boolean = json!({"kind":"literal","type":ty("Boolean"),"value":true});
    for node in [
        group(input("ages"), boolean.clone()),
        to_map(input("ages"), boolean, local("x")),
    ] {
        check("G", unused(node), Some(Code::IRInvalid));
    }
    for annotation in [map_type(ty("Number")), entry_type(ty("Number"))] {
        for nested in [annotation.clone(), json!({"t":"Optional","of":annotation})] {
            check(
                "G",
                unused(call("encode_json", vec![list(nested, vec![])])),
                Some(Code::IRInvalid),
            );
        }
    }
    check(
        "G",
        unused(call("encode_json", vec![map(number())])),
        Some(Code::IRInvalid),
    );
    // Ordinary JSON encoding still accepts the old collection type.
    check(
        "G",
        unused(call("encode_json", vec![list(ty("Number"), vec![number()])])),
        None,
    );
}

#[test]
fn ac_ir_32_map_equality_is_rejected_recursively_with_literal_nothing_exception() {
    let nothing = json!({"kind":"literal","type":ty("Nothing"),"value":null});
    for annotation in [map_type(ty("Number")), entry_type(map_type(ty("Number")))] {
        for nested in [annotation.clone(), json!({"t":"Optional","of":annotation})] {
            let values = list(nested.clone(), vec![]);
            for op in ["eq", "ne"] {
                check(
                    "G",
                    unused(json!({"kind":"binary","op":op,"left":values,"right":values})),
                    Some(Code::IRInvalid),
                );
                for (left, right) in [(values.clone(), nothing.clone()), (nothing.clone(), values.clone())] {
                    check(
                        "G",
                        unused(json!({"kind":"binary","op":op,"left":left,"right":right})),
                        None,
                    );
                }
            }
            check(
                "G",
                unused(call(
                    "contains",
                    vec![list(json!({"t":"List","of":nested}), vec![]), values],
                )),
                Some(Code::IRInvalid),
            );
        }
    }
    // Entry equality itself is allowed, including inside list contains. The runtime's structural pair order is
    // exercised by velme-builtins::entry_equality_visits_key_before_value.
    let entries = call("entries", vec![map(number())]);
    let test = json!({"kind":"binary","op":"eq","left":local("x"),"right":local("x")});
    check(
        "G",
        unused(json!({"kind":"all","list":entries,"fn":{"param":"x","body":test}})),
        None,
    );
    check(
        "G",
        unused(
            json!({"kind":"all","list":entries,"fn":{"param":"x","body":call("contains",vec![entries.clone(),local("x")])}}),
        ),
        None,
    );
    let not_literal = json!({"kind":"let","bind":[["n",nothing]],"body":local("n")});
    check(
        "G",
        unused(json!({"kind":"binary","op":"eq","left":map(number()),"right":not_literal})),
        Some(Code::IRInvalid),
    );
}

#[test]
fn ac_ir_33_map_shapes_limits_domain_widening_and_nesting() {
    let empty = list(ty("Number"), vec![]);
    for node in [
        group(empty.clone(), local("x")),
        to_map(empty.clone(), local("x"), local("x")),
        map(number()),
    ] {
        check("G", unused(node.clone()), None);
        let mut unknown = node.clone();
        unknown["extra"] = json!(true);
        check("G", unused(unknown), Some(Code::IRSchemaInvalid));
        let mut missing = node;
        missing.as_object_mut().expect("node").remove("kind");
        check("G", unused(missing), Some(Code::IRSchemaInvalid));
    }
    for field in ["key", "value"] {
        let mut node = to_map(empty.clone(), local("x"), local("x"));
        node["fn"][field] = local("missing");
        check("G", unused(node), Some(Code::IRInvalid));
    }
    for pairs in [0, 1, 1000, 1001] {
        let mut node = map(number());
        node["entries"] = json!(vec![vec![number(), number()]; pairs]);
        check(
            "G",
            unused(node),
            match pairs {
                0 => Some(Code::IRSchemaInvalid),
                1001 => Some(Code::IRInvalid),
                _ => None,
            },
        );
    }
    for pair in [
        json!([number()]),
        json!([number(), number(), number()]),
        json!({"key":number(),"value":number()}),
    ] {
        let mut node = map(number());
        node["entries"] = json!([pair]);
        check("G", unused(node), Some(Code::IRSchemaInvalid));
    }
    let mut wrong = map(number());
    wrong["value"] = ty("Text");
    check("G", unused(wrong), Some(Code::IRInvalid));
    // A domain key widens; to_map erases V, whereas literal pairs, group_by and readers retain it.
    let mapped = to_map(input("ages"), local("x"), local("x"));
    check("Scores", call("values", vec![mapped.clone()]), None);
    check("Maybe", call("get", vec![mapped, number()]), None);
    check("Scores", call("values", vec![map(input("age"))]), Some(Code::IRInvalid));
    check(
        "Maybe",
        call("get", vec![map(input("age")), number()]),
        Some(Code::IRInvalid),
    );
    check(
        "Groups",
        call("values", vec![group(input("ages"), local("x"))]),
        Some(Code::IRInvalid),
    );
    let mut joined = map(input("age"));
    joined["entries"]
        .as_array_mut()
        .expect("pairs")
        .push(json!([number(), input("score")]));
    check("Scores", call("values", vec![joined]), None);
    let entries = call("entries", vec![map(input("age"))]);
    check(
        "Scores",
        json!({"kind":"map","list":entries,"fn":{"param":"e","body":{"kind":"field","of":local("e"),"field":"value"}}}),
        Some(Code::IRInvalid),
    );
    check("G", unused(to_map(empty.clone(), input("age"), input("score"))), None);
    for kind in ["group_by", "to_map"] {
        let mut nested = number();
        for depth in 1..=5 {
            let mut node = if kind == "group_by" {
                group(empty.clone(), nested)
            } else {
                to_map(empty.clone(), number(), nested)
            };
            node["fn"]["param"] = json!(format!("p{depth}"));
            nested = call("length", vec![node]);
            check("G", nested.clone(), (depth > 4).then_some(Code::IRInvalid));
        }
        // Collections on list operands are pipelines; their lambdas never enclose each other.
        let mut pipeline = empty.clone();
        for _ in 0..6 {
            pipeline = call(
                "keys",
                vec![if kind == "group_by" {
                    group(pipeline, local("x"))
                } else {
                    to_map(pipeline, local("x"), local("x"))
                }],
            );
        }
        check("G", unused(pipeline), None);
    }
    let mut nested = number();
    for _ in 0..6 {
        nested = call("length", vec![map(nested)]);
    }
    check("G", nested, None);
}

#[test]
fn map_goldens_validate_and_round_trip_without_backend_execution() {
    use velme_test_support::{read, repo, valid_ir};
    let source = program(&read(&repo("tests/golden/ir/goals.velme")));
    for name in ["group_by", "to_map", "map_lit"] {
        let ir = valid_ir(&source, &read(&repo(&format!("tests/golden/ir/maps/{name}.json"))));
        let canonical = velme_ir::to_canonical_string(ir.goal()).expect("canonical map IR");
        assert_eq!(valid_ir(&source, &canonical).fingerprint(), ir.fingerprint());
    }
}
