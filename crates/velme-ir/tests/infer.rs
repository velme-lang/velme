//! Contextual list types use the validator's own typing (R-SYNTH-58).
#![allow(clippy::expect_used, clippy::indexing_slicing)]

use serde_json::{Value, json};
use velme_ir::{Node, Origin, Request, Type, infer_list_types, infer_types};
use velme_sema::SourceFile;

const SOURCE: &str = "language: velme/0.3

type Box:
    values: List<Number>

goal Lists(xs: List<Number>, opt: List<Number>?, c: Boolean) -> List<Number>:
    plan: \"Return lists.\"

goal Nested() -> List<List<Number>>:
    plan: \"Return nested lists.\"

type Age = Number where value >= 18

goal Ages(ages: List<Age>) -> List<List<Age>?>:
    plan: \"Return lists of ages.\"
";

fn empty() -> Value {
    json!({"kind":"list", "of":{"t":"Text"}, "items":[]})
}
fn input(name: &str) -> Value {
    json!({"kind":"input", "name":name})
}
fn number() -> Value {
    json!({"kind":"literal", "type":{"t":"Number"}, "value":1})
}
fn infer(value: Value, goal: usize) -> (Node, Vec<String>) {
    let (program, diagnostics) = velme_sema::analyze(&SourceFile::new("test.velme", SOURCE));
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let program = program.expect("program");
    let mut node = serde_json::from_value(value).expect("node");
    let untyped = infer_list_types(
        &mut node,
        &Request {
            program: &program,
            goal: velme_sema::hir::GoalId(goal),
            calls: &[],
            origin: Origin::Candidate,
        },
    );
    (node, untyped)
}

#[test]
fn ac_synth_59_every_expected_context_overrides_a_list_annotation() {
    for value in [
        empty(),
        json!({"kind":"let", "bind":[], "body":empty()}),
        json!({"kind":"if", "cond":input("c"), "then":empty(), "else":input("xs")}),
        json!({"kind":"binary", "op":"eq", "left":empty(), "right":input("xs")}),
        json!({"kind":"record", "type":"Box", "fields":{"values":empty()}}),
        json!({"kind":"builtin", "name":"sum", "args":[empty()]}),
        json!({"kind":"unwrap_or", "of":input("opt"), "default":empty()}),
        json!({"kind":"reduce", "list":input("xs"), "init":empty(), "fn":{"acc":"a", "param":"i", "body":{"kind":"local", "name":"a"}}}),
    ] {
        let (node, untyped) = infer(value.clone(), 0);
        assert!(untyped.is_empty(), "{value}: {untyped:?}");
        for node in node.preorder() {
            if let Node::List { of, .. } = node {
                assert_eq!(*of, Type::Number {}, "{value}");
            }
        }
    }
}

#[test]
fn ac_synth_59_siblings_items_and_unknown_types_follow_the_table() {
    let nonempty = json!({"kind":"list", "of":{"t":"Text"}, "items":[number()]});
    for value in [
        json!({"kind":"if", "cond":input("c"), "then":empty(), "else":nonempty}),
        json!({"kind":"binary", "op":"eq", "left":empty(), "right":nonempty}),
    ] {
        let (node, untyped) = infer(json!({"kind":"let", "bind":[["a",value]], "body":input("xs")}), 0);
        assert!(untyped.is_empty());
        for node in node.preorder() {
            if let Node::List { of, .. } = node {
                assert_eq!(*of, Type::Number {});
            }
        }
    }
    let nested = json!({"kind":"list", "of":{"t":"Text"}, "items":[empty(),nonempty]});
    let (node, untyped) = infer(nested, 1);
    assert!(untyped.is_empty());
    let lists: Vec<_> = node
        .preorder()
        .into_iter()
        .filter_map(|n| if let Node::List { of, .. } = n { Some(of) } else { None })
        .collect();
    assert_eq!(
        lists,
        [
            &Type::List {
                of: Box::new(Type::Number {})
            },
            &Type::Number {},
            &Type::Number {}
        ]
    );
    let (_, untyped) = infer(json!({"kind":"let", "bind":[["a",empty()]], "body":input("xs")}), 0);
    assert_eq!(untyped, ["/body/bind/0/1"]);
    let (_, untyped) = infer(json!({"kind":"local", "name":"unknown"}), 0);
    assert!(untyped.is_empty());
    let (node, untyped) = infer(
        json!({"kind":"let", "bind":[["a",{"kind":"list", "of":{"t":"Text"}, "items":[{"kind":"local", "name":"unknown"}]}]], "body":input("xs")}),
        0,
    );
    assert!(untyped.is_empty());
    assert!(node.preorder().iter().any(|n| matches!(
        n,
        Node::List {
            of: Type::Nothing {},
            ..
        }
    )));
}

/// AC-SYNTH-59 (D3): a list where a domain list is expected is annotated with the recursive base, never a Domain
/// (R-IR-25), while its items still take the domain as their expected type.
#[test]
fn ac_synth_59_domain_list_annotations_are_their_bases() {
    let inner = json!({"kind":"list", "of":{"t":"Text"}, "items":[number()]});
    let (node, untyped) = infer(json!({"kind":"list", "of":{"t":"Text"}, "items":[empty(), inner]}), 2);
    assert!(untyped.is_empty(), "{untyped:?}");
    let Node::List { of, items } = node else {
        panic!("a list")
    };
    let number = Type::Number {};
    let base = Type::Optional {
        of: Box::new(Type::List {
            of: Box::new(number.clone()),
        }),
    };
    assert_eq!(of, base);
    for item in items {
        let Node::List { of, .. } = item else { panic!("a list") };
        assert_eq!(of, number);
    }
}

#[test]
fn map_pair_and_get_default_contexts_type_lists() {
    let list_type = json!({"t":"List","of":{"t":"Number"}});
    let map_type = json!({"t":"Map","key":{"t":"Number"},"value":list_type});
    let nonempty = json!({"kind":"list","of":{"t":"Text"},"items":[number()]});
    let map = json!({"kind":"map_lit","key":{"t":"Nothing"},"value":{"t":"Nothing"},"entries":[[number(),empty()],[number(),empty()]]});
    let local = json!({"kind":"local","name":"m"});
    let doc = json!({"kind":"letfn","fns":[{"name":"f","params":[["m",map_type]],"output":list_type,"body":{"kind":"builtin","name":"get","args":[local,number(),empty()]}}],"body":{"kind":"builtin","name":"length","args":[{"kind":"apply","fn":"f","args":[map]}]}});
    let (node, untyped) = infer(doc, 0);
    assert!(untyped.is_empty(), "{untyped:?}");
    let lists: Vec<_> = node
        .preorder()
        .into_iter()
        .filter_map(|node| {
            if let Node::List { of, .. } = node {
                Some(of)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(lists, [&Type::Number {}, &Type::Number {}, &Type::Number {}]);
    let standalone = json!({"kind":"let","bind":[["m",{"kind":"map_lit","key":{"t":"Text"},"value":{"t":"Text"},"entries":[[number(),nonempty],[number(),empty()]]}]],"body":input("xs")});
    let (node, untyped) = infer(standalone, 0);
    assert!(untyped.is_empty(), "{untyped:?}");
    for node in node.preorder() {
        if let Node::List { of, .. } = node {
            assert_eq!(*of, Type::Number {});
        }
    }
}

#[test]
fn text_subscript_and_slice_contexts_use_validator_list_inference() {
    for value in [
        json!({"kind":"builtin", "name":"at", "args":[empty(), number()]}),
        json!({"kind":"builtin", "name":"slice", "args":[empty(), number()]}),
        json!({"kind":"builtin", "name":"slice", "args":[empty(), number(), number()]}),
    ] {
        let (node, untyped) = infer(value.clone(), 0);
        assert!(untyped.is_empty(), "{value}: {untyped:?}");
        let Node::Builtin { name, args } = node else {
            panic!("builtin")
        };
        let Node::List { of, .. } = &args[0] else {
            panic!("list")
        };
        assert_eq!(
            *of,
            if name == "at" {
                Type::List {
                    of: Box::new(Type::Number {}),
                }
            } else {
                Type::Number {}
            }
        );
    }
    let (node, untyped) = infer(
        json!({"kind":"builtin", "name":"join", "args":[empty(), {"kind":"literal", "type":{"t":"Text"}, "value":","}]}),
        0,
    );
    assert!(untyped.is_empty());
    let Node::Builtin { args, .. } = node else {
        panic!("builtin")
    };
    let Node::List { of, .. } = &args[0] else {
        panic!("list")
    };
    assert_eq!(*of, Type::Text {});
}

// AC-BLT-53 and AC-TYP-38: Number still wins when the list supplies no evidence for the Date overload.
#[test]
fn date_overloads_keep_the_number_empty_list_golden() {
    use velme_test_support::{program, valid_ir};

    let golden = include_str!("../../../tests/golden/ir/dates/minimum_empty.json");
    for version in ["0.3", "0.4"] {
        let source = format!("language: velme/{version}\ngoal Empty() -> Number?:\n    plan: \"Find the minimum.\"\n");
        let p = program(&source);
        let ir: Value = serde_json::from_str(golden).expect("golden");
        let mut body = ir["body"].clone();
        body["args"][0] = empty();
        let mut node = serde_json::from_value(body).expect("untyped body");
        let request = Request {
            program: &p,
            goal: velme_sema::hir::GoalId(0),
            calls: &[],
            origin: Origin::Candidate,
        };
        assert!(infer_list_types(&mut node, &request).is_empty());
        assert_eq!(serde_json::to_value(node).expect("typed minimum"), ir["body"]);
        valid_ir(&p, golden);
        // Finding 10: explicit List<Nothing> also resolves to Number in stage 4.
        let mut nothing = ir.clone();
        nothing["body"]["args"][0]["of"] = json!({"t":"Nothing"});
        valid_ir(&p, &nothing.to_string());
    }
}

// AC-TYP-38: the goal output cannot choose the Date overload for an identity key.
#[test]
fn finding_3_empty_sorted_identity_key_ignores_a_date_list_output() {
    let p = velme_test_support::program(
        "language: velme/0.4\ngoal Empty() -> List<Date>:\n    plan: \"Return a sorted list.\"\n",
    );
    let request = Request {
        program: &p,
        goal: velme_sema::hir::GoalId(0),
        calls: &[],
        origin: Origin::Candidate,
    };
    let golden = include_str!("../../../tests/golden/ir/dates/minimum_empty.json");
    let mut ir: Value = serde_json::from_str(golden).expect("golden");
    ir["output"] = json!({"t":"List","of":{"t":"Date"}});
    let mut node = serde_json::from_value(json!({
        "kind":"sort_by", "list":empty(),
        "key":{"param":"item","body":{"kind":"local","name":"item"}}, "descending":false
    }))
    .expect("untyped sort");
    assert!(infer_list_types(&mut node, &request).is_empty());
    ir["body"] = serde_json::to_value(node).expect("typed sort");
    assert_eq!(ir["body"]["list"]["of"], json!({"t":"Number"}));
    let findings = velme_ir::validate_detailed(&ir.to_string(), &request).expect_err("Date output mismatch");
    assert!(findings.iter().any(|f| f.rule == "types-2"));
}

#[test]
fn date_extrema_infer_the_type_of_a_nonempty_list() {
    let p = velme_test_support::program(
        "language: velme/0.4\ngoal First() -> Date?:\n    plan: \"Find the earliest date.\"\n",
    );
    let request = Request {
        program: &p,
        goal: velme_sema::hir::GoalId(0),
        calls: &[],
        origin: Origin::Candidate,
    };
    let mut node = serde_json::from_value(json!({"kind":"builtin","name":"minimum","args":[
        {"kind":"list","of":{"t":"Nothing"},"items":[
            {"kind":"literal","type":{"t":"Date"},"value":"2026-03-20"}
        ]}
    ]}))
    .expect("untyped Date list");
    assert!(infer_list_types(&mut node, &request).is_empty());
    let inferred = serde_json::to_value(&node).expect("typed body");
    assert_eq!(inferred["args"][0]["of"], json!({"t":"Date"}));
}

/// R-SYNTH-89: an `add` of two lists of one type is a join for lowering to rewrite, an operand's before its own; any
/// other `add` isn't, and in IR to check it stays a type error.
#[test]
fn an_add_of_two_lists_of_one_type_is_a_join() {
    let p = velme_test_support::program(
        "goal G(xs: List<Number>, ts: List<Text>, n: Number) -> List<Number>:\n    plan: \"Join.\"\n",
    );
    let request = Request {
        program: &p,
        goal: velme_sema::hir::GoalId(0),
        calls: &[],
        origin: Origin::Candidate,
    };
    let add = |left: Value, right: Value| json!({"kind":"binary","op":"add","left":left,"right":right});
    let joins = |body: Value| {
        let mut node: Node = serde_json::from_value(body).expect("node");
        let inferred = infer_types(&mut node, &request, []);
        (
            inferred
                .rewrites
                .into_iter()
                .map(|r| match r {
                    velme_ir::Rewrite::Join(p) => p,
                    _ => panic!("unexpected {r:?}"),
                })
                .collect::<Vec<_>>(),
            inferred.untyped,
            serde_json::to_value(node).expect("json"),
        )
    };
    let of = json!({"t":"Number"});
    let (found, untyped, body) = joins(add(add(empty(), input("xs")), empty()));
    assert_eq!(found, ["/body/left", "/body"]);
    assert!(untyped.is_empty());
    assert_eq!((&body["left"]["left"]["of"], &body["right"]["of"]), (&of, &of));
    let (found, _, body) = joins(add(
        json!({"kind":"list","of":{"t":"Text"},"items":[number()]}),
        input("xs"),
    ));
    assert_eq!((found.len(), &body["left"]["of"]), (1, &of));
    for (left, right) in [("xs", "ts"), ("xs", "n"), ("n", "xs"), ("n", "n")] {
        assert_eq!(joins(add(input(left), input(right))).0, [""; 0], "{left} + {right}");
    }
}

#[test]
fn an_add_of_two_lists_is_no_ir() {
    let p = velme_test_support::program(
        "language: velme/0.4\ngoal Empty() -> List<Number>:\n    plan: \"Return a list.\"\n",
    );
    let request = Request {
        program: &p,
        goal: velme_sema::hir::GoalId(0),
        calls: &[],
        origin: Origin::Candidate,
    };
    let mut ir: Value =
        serde_json::from_str(include_str!("../../../tests/golden/ir/dates/minimum_empty.json")).expect("golden");
    ir["output"] = json!({"t":"List","of":{"t":"Number"}});
    let list = json!({"kind":"list","of":{"t":"Number"},"items":[]});
    ir["body"] = json!({"kind":"binary","op":"add","left":list,"right":list});
    let findings = velme_ir::validate_detailed(&ir.to_string(), &request).expect_err("no such add");
    assert_eq!(findings[0].rule, "types-15");
}
