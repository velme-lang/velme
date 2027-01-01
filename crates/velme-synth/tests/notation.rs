//! Reply notation and its places (`compiler/22` §4.2, D-157).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use serde_json::{Value, json};
use velme_builtins::{Value as RuntimeValue, execution::Limits};
use velme_check::calls;
use velme_ir::{Node, Origin, Request, ReservedKeys, Type, to_canonical_string, validate_detailed};
use velme_synth::{
    Outcome, ReplyFormat, Scripted, Session, Step, SynthOptions, Task, build_request, notation, synthesize,
};
use velme_test_support::{goal_id, interpret, program, read, repo};

#[test]
fn notation_pow_lowers_to_builtin_call_under_request_0_2() {
    let node = body("return pow(x, y)", "N");
    assert_eq!(
        node,
        Node::Builtin {
            name: "pow".to_owned(),
            args: vec![
                Node::Input { name: "x".to_owned() },
                Node::Input { name: "y".to_owned() },
            ],
        }
    );
}

const SOURCE: &str = include_str!("notation/goals.velme");

#[test]
fn ac_synth_77_effect_calls_lower_and_require_capability() {
    let source = "language: velme/0.3\n\ngoal Fetch(url: Text) -> Text?:\n    effects fetch\n    plan: \"p\"\n\ngoal Pure(url: Text) -> Text?:\n    plan: \"p\"\n";
    let program = program(source);
    for (goal, allowed) in [("Fetch", true), ("Pure", false)] {
        let id = goal_id(&program, goal);
        let request = build_request(&program, id, source).expect("request");
        let ir = Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        };
        let lowered = notation::lower("return fetch_text(url)", &request, &ir).expect("lower");
        assert!(matches!(&lowered.body, Node::Effect { op, .. } if op == "fetch_text"));
        let assembled = request
            .assemble(&serde_json::to_value(&lowered.body).expect("body"))
            .expect("assembly");
        let result = validate_detailed(&assembled, &ir);
        if allowed {
            assert!(result.is_ok(), "{result:?}");
        } else {
            assert_eq!(
                result.expect_err("denied")[0].diagnostic.code,
                velme_diagnostics::Code::CapabilityDenied
            );
        }
    }
}

fn lowered(text: &str, goal: &str) -> Result<notation::Lowered, notation::Rejected> {
    let program = program(SOURCE);
    let id = goal_id(&program, goal);
    let request = build_request(&program, id, SOURCE).expect("request");
    notation::lower(
        text,
        &request,
        &Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        },
    )
}

fn body(text: &str, goal: &str) -> Node {
    lowered(text, goal).unwrap_or_else(|e| panic!("{text}: {e:?}")).body
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(future)
}

fn run(goal: &str, replies: Vec<Value>) -> (Outcome, Scripted, Session) {
    run_source(SOURCE, goal, replies)
}

fn run_source(source: &str, goal: &str, replies: Vec<Value>) -> (Outcome, Scripted, Session) {
    let program = program(source);
    let id = goal_id(&program, goal);
    let task = Task {
        program: &program,
        goal: id,
        source,
        contract_key: velme_ir::contract_key(&program, id).expect("contract"),
        synthesis_key: velme_ir::Fingerprint::of_bytes(b"notation-test"),
        feedback: Vec::new(),
    };
    let provider = Scripted::new(replies.iter().map(|v| Step::Reply(v.to_string())));
    let mut session = Session::new(SynthOptions {
        reply_format: ReplyFormat::Notation,
        max_retries: replies.len().saturating_sub(1) as u32,
        stop_on_repeat: false,
        ..SynthOptions::default()
    });
    let outcome = block_on(synthesize(
        &mut session,
        &provider,
        &task,
        &velme_test_support::LeafRunner::new(),
    ));
    (outcome, provider, session)
}

#[test]
fn ac_synth_50_loan_bodies_lower_to_the_committed_ir_and_validate() {
    let dir = repo("crates/velme-synth/tests/notation/loan");
    let source = read(&dir.join("loan.velme"));
    let program = program(&source);
    let mut count = 0;
    for (i, goal) in program.goals.iter().enumerate() {
        let id = velme_sema::hir::GoalId(i);
        let request = build_request(&program, id, &source).expect("request");
        let calls = calls(&program, id).expect("calls");
        let ir = Request {
            program: &program,
            goal: id,
            calls: &calls,
            origin: Origin::Candidate,
        };
        let text = read(&dir.join(format!("{}.notation", goal.name)));
        let lowered = notation::lower(&text, &request, &ir).unwrap_or_else(|e| panic!("{}: {e:?}", goal.name));
        let expected: Value =
            velme_ir::from_json_str(&read(&dir.join(format!("{}.json", goal.name))), ReservedKeys::Reject)
                .expect("golden IR");
        let actual = serde_json::to_value(&lowered.body).expect("body JSON");
        assert_eq!(
            actual, expected["body"],
            "{}: changed lowering requires GRAMMAR_VERSION bumped",
            goal.name
        );
        let assembled = request.assemble(&actual).expect("assembly");
        assert!(validate_detailed(&assembled, &ir).is_ok(), "{}", goal.name);
        count += 1;
    }
    assert_eq!(count, 10);
}

#[test]
fn ac_synth_58_accepted_golden_bodies_match_their_ir() {
    let dir = repo("crates/velme-synth/tests/notation/accept");
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .expect("goldens")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "notation"))
        .collect();
    entries.sort();
    assert!(!entries.is_empty());
    for path in entries {
        let text = read(&path);
        let expected: Value =
            velme_ir::from_json_str(&read(&path.with_extension("json")), ReservedKeys::Reject).expect("expected");
        let goal = expected["goal"].as_str().expect("goal");
        let actual = body(&text, goal);
        let program = program(SOURCE);
        let id = goal_id(&program, goal);
        let request = build_request(&program, id, SOURCE).expect("request");
        let assembled = request
            .assemble(&serde_json::to_value(&actual).expect("body"))
            .expect("assembly");
        let ir = Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        };
        match (validate_detailed(&assembled, &ir), expected["reject_rule"].as_str()) {
            (Ok(_), None) => {}
            (Err(found), Some(rule)) => assert_eq!(found[0].rule, rule, "{}", path.display()),
            (found, _) => panic!("{}: {found:?}", path.display()),
        }
        assert_eq!(
            to_canonical_string(&serde_json::to_value(&actual).expect("JSON")).expect("canonical"),
            to_canonical_string(&expected["body"]).expect("canonical golden"),
            "{}: changed lowering requires GRAMMAR_VERSION bumped",
            path.display()
        );
        let again = body(&text, goal);
        assert_eq!(
            to_canonical_string(&serde_json::to_value(actual).expect("JSON")).expect("canonical"),
            to_canonical_string(&serde_json::to_value(again).expect("JSON")).expect("canonical")
        );
    }
}

#[test]
fn ac_synth_51_rejected_goldens_have_the_rule_and_place() {
    let dir = repo("crates/velme-synth/tests/notation/reject");
    let expected: Value =
        velme_ir::from_json_str(&read(&dir.join("expected.json")), ReservedKeys::Reject).expect("expectations");
    for (name, expected) in expected.as_object().expect("cases") {
        let text = read(&dir.join(format!("{name}.notation")));
        let rejected = lowered(&text, expected["goal"].as_str().unwrap_or("N")).expect_err(name);
        assert_eq!(rejected.rule.id(), expected["rule"], "{name}: {rejected:?}");
        let (line, column) = notation::locate(&text, rejected.span.start);
        assert_eq!(json!([line, column]), expected["at"], "{name}: {rejected:?}");
        if let Some(hint) = expected["hint"].as_str() {
            assert!(
                rejected.hint.as_deref().unwrap_or_default().contains(hint),
                "{name}: {rejected:?}"
            );
        }
        let (_, provider, mut session) = run(
            expected["goal"].as_str().unwrap_or("N"),
            vec![json!({"body":text}), json!({"body":"return 1"})],
        );
        let requests = provider.requests();
        let diagnostic = &requests[1].attempts[0].diagnostics[0];
        assert_eq!(
            diagnostic.code,
            velme_diagnostics::Code::IRSchemaInvalid.as_str(),
            "{name}"
        );
        assert!(diagnostic.message.contains(rejected.rule.id()));
        let place = diagnostic.at.as_ref().expect("place");
        assert_eq!(json!([place.line, place.column]), expected["at"], "{name}");
        assert_eq!(
            session.take_records()[0].cause.expect("cause").token(),
            rejected.rule.id()
        );
    }
}

#[test]
fn ac_synth_52_lists_take_only_the_specified_contexts() {
    for (text, goal) in [
        ("return []", "L"),
        ("return [] if c else xs", "L"),
        ("return xs == []", "L"),
        ("return Box(values=[])", "Boxed"),
        ("return sum([])", "N"),
        ("return unwrap_or(opt, [])", "L"),
        ("return reduce(lambda acc, i: acc, xs, [])", "L"),
        ("return [[], [1]]", "Nested"),
        ("a = [] if c else [1]\nreturn 1", "N"),
    ] {
        let lowered = lowered(text, goal).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        for node in lowered.body.preorder() {
            if let Node::List { of, .. } = node {
                assert_ne!(*of, velme_ir::Type::Nothing {}, "{text}");
            }
        }
    }
    for text in ["a = []\nreturn 1", "return len([])", "return contains([], 1)"] {
        assert_eq!(lowered(text, "N").expect_err(text).rule, notation::Rule::ListType);
    }
    let lowered = lowered("a = [unknown]\nreturn 1", "N").expect("the validator owns unknown names");
    let program = program(SOURCE);
    let id = goal_id(&program, "N");
    let request = build_request(&program, id, SOURCE).expect("request");
    let text = request
        .assemble(&serde_json::to_value(lowered.body).expect("body"))
        .expect("assembly");
    let found = validate_detailed(
        &text,
        &Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        },
    )
    .expect_err("unknown");
    assert_eq!(found[0].rule, "names-8");
}

#[test]
fn ac_synth_53_caps_and_determinism_on_a_two_mib_debug_stack() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            for text in [
                format!("return {}1{}", "(".repeat(129), ")".repeat(129)),
                format!("{}return 1", "#".repeat(65_537)),
                format!("if c: return 1\n{}else: return 0", "elif c: return 1\n".repeat(127)),
                format!("return {}x", "-".repeat(128)),
                format!("return {}True", "not ".repeat(128)),
                // The parameter list's `(` and each annotation `list[` count a nesting level (R-SYNTH-57).
                format!(
                    "def f(n: {}Number{}) -> Number:\n    return 1\nreturn 1",
                    "list[".repeat(128),
                    "]".repeat(128)
                ),
                {
                    let mut text = String::from("def f(n: Number) -> Number:\n");
                    for depth in 0..128 {
                        text.push_str(&format!("{}if c:\n", " ".repeat(depth + 1)));
                    }
                    text.push_str(&format!("{}return 1\n", " ".repeat(129)));
                    for depth in (0..128).rev() {
                        text.push_str(&format!("{}else: return 0\n", " ".repeat(depth + 1)));
                    }
                    text + "return f(x)"
                },
                // Chains held in chains of another precedence count toward the nesting (R-SYNTH-57).
                format!("return {}x{}", "c or c and x == x + x * (".repeat(70), ")".repeat(70)),
            ] {
                let rejected = lowered(&text, "N").expect_err("cap");
                assert_eq!(rejected.rule, notation::Rule::Limit);
                assert_eq!(notation::locate(&text, rejected.span.start), (1, 1));
            }
            let chains = format!("return {}x{}", "c or c and x == x + x * (".repeat(70), ")".repeat(70));
            assert_eq!(lowered(&chains, "B").expect_err("cap").rule, notation::Rule::Limit);
            for text in [
                format!("return {}1{}", "(".repeat(128), ")".repeat(128)),
                format!("return {}x", "-".repeat(127)),
                format!("return {}True", "not ".repeat(127)),
                format!("return {}x{}", "c or c and x == x + x * (".repeat(25), ")".repeat(25)),
            ] {
                let one = body(&text, "N");
                let two = body(&text, "N");
                assert_eq!(one, two);
            }
        })
        .expect("thread")
        .join()
        .expect("no panic");
}

#[test]
fn ac_synth_53_a_def_header_nests_to_the_cap_exactly() {
    let header = |lists: usize| {
        format!(
            "def f(n: {}Number{}) -> Number:\n    return 1\nreturn 1",
            "list[".repeat(lists),
            "]".repeat(lists)
        )
    };
    assert!(lowered(&header(126), "N").is_ok());
    assert_eq!(lowered(&header(128), "N").expect_err("cap").rule, notation::Rule::Limit);
}

#[test]
fn ac_synth_61_caps_are_exact_and_lowered_chains_are_bounded() {
    let exact = format!("#{}\nreturn 1", "a".repeat(65_536 - 10));
    assert_eq!(exact.len(), 65_536);
    assert!(lowered(&exact, "N").is_ok());
    assert_eq!(
        lowered(&(exact + " "), "N").expect_err("size").rule,
        notation::Rule::Limit
    );
    for (items, accepted) in [(9_999, true), (10_000, false)] {
        let text = format!("return [{}]", vec!["1"; items].join(","));
        let result = lowered(&text, "L");
        assert_eq!(result.is_ok(), accepted);
        if let Err(rejected) = result {
            assert_eq!(rejected.rule, notation::Rule::Limit);
        }
    }
    let mut expr = "1".to_owned();
    for _ in 0..11 {
        expr = format!("0 < ({expr}) < 2");
    }
    assert_eq!(
        lowered(&format!("return {expr}"), "N")
            .expect_err("copies exceed node cap")
            .rule,
        notation::Rule::Limit
    );
    for (branches, accepted) in [(127, true), (128, false)] {
        let text = format!(
            "if c: return 1\n{}else: return 0",
            "elif c: return 1\n".repeat(branches - 1)
        );
        let result = lowered(&text, "N");
        assert_eq!(result.is_ok(), accepted, "{branches}");
    }
}

#[test]
fn ac_synth_53_validator_feedback_has_notation_places_and_hints() {
    for (goal, text, rule, hint, place) in [
        ("N", "return unknown", "names-8", "by its name", [1, 8]),
        ("N", "return text + 1", "types-15", "to_text", [1, 8]),
        ("N", "return x is None", "types-14", "only an optional", [1, 8]),
        (
            "OptionalRecord",
            "return value.from",
            "types-12",
            "this may be `None` here",
            [1, 8],
        ),
        ("N", "return opt or 0", "types-15", "unwrap_or", [1, 8]),
        ("Composite", "return Child(x)", "names-11", "`child`", [1, 8]),
    ] {
        let (_, provider, mut session) = run(goal, vec![json!({"body":text}), json!({"body":"return 1"})]);
        let requests = provider.requests();
        let diagnostic = &requests[1].attempts[0].diagnostics[0];
        assert!(diagnostic.path.is_none(), "{text}: {diagnostic:?}");
        let at = diagnostic.at.as_ref().expect("place");
        assert_eq!([at.line, at.column], place);
        assert!(
            diagnostic.detail.as_deref().unwrap_or_default().contains(hint),
            "{text}: {diagnostic:?}"
        );
        assert_eq!(session.take_records()[0].cause.expect("cause").token(), rule);
        if rule == "types-12" {
            assert!(!diagnostic.detail.as_deref().unwrap_or_default().contains("`is_empty`"));
        }
    }
    let source = "language: velme/0.3\n\ntype Order:\n    score: Number\n\ngoal Score(rows: List<Order?>) -> Number:\n    plan: \"Read the score.\"\n";
    // Validate the repair directly because generated inputs include empty lists.
    let program = program(source);
    let goal = goal_id(&program, "Score");
    let request = build_request(&program, goal, source).expect("request");
    let ir = Request {
        program: &program,
        goal,
        calls: &[],
        origin: Origin::Candidate,
    };
    let fixed = "r = rows[0]\nif r is None: return 0\nreturn r.score";
    let lowered = notation::lower(fixed, &request, &ir).expect("lower");
    let body = serde_json::to_value(&lowered.body).expect("body");
    validate_detailed(&request.assemble(&body).expect("assemble"), &ir).expect("named item narrows");

    let text = "if rows[0] is None: return 0\nreturn rows[0].score";
    let (_, provider, mut session) =
        run_source(source, "Score", vec![json!({"body":text}), json!({"body":"return 0"})]);
    assert_eq!(session.take_records()[0].cause.expect("cause").token(), "types-12");
    let requests = provider.requests();
    let diagnostic = &requests[1].attempts[0].diagnostics[0];
    assert!(
        diagnostic
            .detail
            .as_deref()
            .unwrap_or_default()
            .contains("name a call's result or an item `xs[i]` first"),
        "{diagnostic:?}"
    );

    // The names hint leaves out an empty list of inputs or call results, as R-SYNTH-49's does.
    for (goal, inputs, calls) in [
        ("TextValue", false, false),
        ("N", true, false),
        ("Composite", true, true),
    ] {
        let (_, provider, _) = run(goal, vec![json!({"body":"return unknown"}), json!({"body":"return 1"})]);
        let requests = provider.requests();
        let detail = requests[1].attempts[0].diagnostics[0]
            .detail
            .clone()
            .unwrap_or_default();
        assert!(
            detail.starts_with("an input or call result is read by its name"),
            "{detail}"
        );
        assert_eq!(detail.contains("the goal's inputs are: "), inputs, "{goal}: {detail}");
        assert_eq!(detail.contains("call results: "), calls, "{goal}: {detail}");
        assert!(!detail.ends_with(": "), "{detail}");
    }
}

#[test]
fn ac_synth_51_retries_quote_only_the_failing_span_and_summaries_never_do() {
    let text = "# SENTINEL-UNRELATED\nreturn x ** 2\n";
    let (outcome, _, mut session) = run("N", vec![json!({"body":text})]);
    let Outcome::Failed(failure) = outcome else {
        panic!("must fail")
    };
    let learner = format!("{:?}", failure);
    assert!(learner.contains("the body used an operator the notation doesn't have (notation-7)"));
    assert!(!learner.contains("SENTINEL") && !learner.contains("x ** 2") && !learner.contains("column"));
    assert_eq!(session.take_records()[0].cause.expect("cause").token(), "notation-7");
    let (_, provider, _) = run("N", vec![json!({"body":text}), json!({"body":"return 1"})]);
    let requests = provider.requests();
    let prompt = velme_synth::render_with(
        &requests[1],
        &SynthOptions {
            reply_format: ReplyFormat::Notation,
            ..SynthOptions::default()
        }
        .prompt(),
    )
    .expect("prompt");
    let feedback = &prompt.retries.last().expect("feedback").text;
    assert!(feedback.contains("VL0401 at line 2, column 10:"));
    assert!(feedback.contains("  | return x ** 2"));
    assert!(!feedback.contains("SENTINEL"));
    assert!(feedback.ends_with("Return the corrected {\"body\": \"<code>\"}, with nothing else.\n"));
    insta::assert_snapshot!("notation_retry", feedback);
}

#[test]
fn ac_synth_119_a_carriage_return_is_an_escape_of_the_notation() {
    let source = "goal Line() -> Text:\n    plan: \"Return a carriage return.\"\n";
    let initial = include_str!("notation/carriage-return-first-request.txt");
    let options = SynthOptions {
        reply_format: ReplyFormat::Notation,
        ..SynthOptions::default()
    };
    for text in [r#"return "\r""#, r#"return "\u000D""#, r#"return f"\r""#] {
        let (outcome, provider, _) = run_source(source, "Line", vec![json!({"body":text})]);
        let Outcome::Built(built) = outcome else {
            panic!("{text}: {outcome:?}")
        };
        assert_eq!(
            serde_json::to_value(&built.ir.goal().body).expect("literal"),
            json!({"kind":"literal", "type":{"t":"Text"}, "value":"\r"}),
            "{text}"
        );
        let first = velme_synth::render_with(&provider.requests()[0], &options.prompt()).expect("first prompt");
        assert_eq!(first.first_turn(), initial, "{text}");
    }
    let (_, provider, mut session) = run_source(
        source,
        "Line",
        vec![json!({"body":r#"return "\q""#}), json!({"body":r#"return "\r""#})],
    );
    assert_eq!(
        session.take_records()[0].cause.expect("rejected escape").token(),
        "notation-3"
    );
    let detail = provider.requests()[1].attempts[0].diagnostics[0].detail.clone();
    assert!(!detail.expect("hint").contains(r"\u000D"));
}

#[test]
fn ac_synth_60_request_schema_places_history_and_nonstring_body() {
    assert_eq!(ReplyFormat::from_name("notation"), Some(ReplyFormat::Notation));
    let schema = velme_synth::request_schema();
    assert_eq!(schema["$defs"]["AttemptPlace"]["properties"]["line"]["minimum"], 1);
    assert_eq!(schema["$defs"]["AttemptPlace"]["properties"]["column"]["minimum"], 1);
    assert_eq!(schema["$defs"]["AttemptPlace"]["additionalProperties"], false);
    assert_eq!(
        schema["$defs"]["AttemptDiagnostic"]["properties"]["quote"]["maxItems"],
        3
    );
    assert_eq!(
        schema["$defs"]["AttemptDiagnostic"]["properties"]["quote"]["items"]["maxLength"],
        160
    );
    let (_, provider, mut session) = run(
        "N",
        vec![
            json!({"body":{}}),
            json!({"body":"return x ** 2"}),
            json!({"body":"return unknown"}),
            json!({"body":"return 1"}),
        ],
    );
    let requests = provider.requests();
    assert!(requests[2].attempts[1].diagnostics[0].at.is_some());
    assert!(requests[3].attempts[1].diagnostics[0].at.is_none());
    assert!(requests[3].attempts[1].diagnostics[0].quote.is_empty());
    let records = session.take_records();
    assert_eq!(records[0].cause.expect("cause").token(), "body-not-string");
    assert_eq!(records[0].reply_format, "notation");
    assert_eq!(records[0].shape.as_ref().expect("shape").keys, vec!["body".to_owned()]);
    assert_eq!(
        requests[1].attempts[0].diagnostics[0].code,
        velme_diagnostics::Code::IRSchemaInvalid.as_str()
    );
    assert_eq!(
        notation::quote(&"é".repeat(200), notation::Span { start: 0, end: 400 })[0]
            .chars()
            .count(),
        160
    );
    assert_eq!(
        notation::quote("a\nb\nc\nd", notation::Span { start: 0, end: 7 }).len(),
        3
    );
    assert_eq!(
        notation::quote("é\nSENTINEL-OTHER", notation::Span { start: 0, end: 2 }),
        ["é"]
    );
}

#[test]
fn ac_synth_61_a_chain_node_and_copied_list_keep_their_places() {
    let chain = lowered("return 1 < x < 2", "N").expect("chain");
    assert_eq!(chain.spans.exact("/body"), Some(notation::Span { start: 7, end: 16 }));
    let rejected = lowered("return a == [] == b", "N").expect_err("list type");
    assert_eq!(notation::locate("return a == [] == b", rejected.span.start), (1, 13));
    let chain = lowered("return x + y + 1", "N").expect("arithmetic chain");
    assert_eq!(chain.spans.at("/body/left"), Some(notation::Span { start: 7, end: 12 }));
    let chain = lowered("return 0 < x < 2", "N").expect("comparison chain");
    assert_eq!(chain.spans.at("/body/left"), Some(notation::Span { start: 7, end: 12 }));
    assert_eq!(
        chain.spans.at("/body/right"),
        Some(notation::Span { start: 11, end: 16 })
    );
    assert_eq!(chain.spans.at("/body/left/right"), chain.spans.at("/body/right/left"));
    let (_, provider, _) = run(
        "N",
        vec![json!({"body":"return 0 < x < 2"}), json!({"body":"return 1"})],
    );
    let requests = provider.requests();
    let at = requests[1].attempts[0].diagnostics[0]
        .at
        .as_ref()
        .expect("chain root finding");
    assert_eq!((at.line, at.column), (1, 8));
}

#[test]
fn ac_synth_53_replay_the_notation_fuzz_corpus_on_stable() {
    let source = include_str!("../../../tests/golden/ir/goals.velme");
    let program = program(source);
    let mut entries: Vec<_> = std::fs::read_dir(repo("fuzz/corpus/notation"))
        .expect("corpus")
        .map(|e| e.expect("entry").path())
        .collect();
    entries.sort();
    for path in entries {
        let bytes = std::fs::read(&path).expect("seed");
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        for (i, _) in program.goals.iter().enumerate() {
            let id = velme_sema::hir::GoalId(i);
            let Ok(request) = build_request(&program, id, source) else {
                continue;
            };
            let calls = calls(&program, id).expect("calls");
            let ir = Request {
                program: &program,
                goal: id,
                calls: &calls,
                origin: Origin::Candidate,
            };
            if let Ok(mut fresh) = notation::lower_untyped(text, &request, ir.program.version()) {
                assert_node_spans(&serde_json::to_value(&fresh.body).expect("body"), &fresh.spans);
                for pointer in velme_ir::infer_list_types(&mut fresh.body, &ir) {
                    assert!(fresh.spans.exact(&pointer).is_some(), "{pointer}");
                }
            }
            if let Ok(lowered) = notation::lower(text, &request, &ir) {
                let second = notation::lower(text, &request, &ir).expect("deterministic");
                assert_eq!(lowered.body, second.body);

                let assembled = request
                    .assemble(&serde_json::to_value(lowered.body).expect("body"))
                    .expect("assembly");
                if let Err(found) = validate_detailed(&assembled, &ir) {
                    for finding in found {
                        if finding.path.starts_with("/body") {
                            assert!(
                                lowered.spans.at(&finding.path).is_some(),
                                "{}: {}",
                                path.display(),
                                finding.path
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn ac_synth_53_every_recursive_form_and_flat_fields_fit_a_two_mib_stack() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let mut blocks = String::new();
            for depth in 0..128 {
                blocks.push_str(&format!("{}if c:\n", " ".repeat(depth)));
            }
            blocks.push_str(&format!("{}return 1\n", " ".repeat(128)));
            for depth in (0..128).rev() {
                blocks.push_str(&format!("{}else: return 0\n", " ".repeat(depth)));
            }
            for text in [
                format!("return x{}", ".f".repeat(10_000)),
                format!("return {}x{}", "floor(".repeat(128), ")".repeat(128)),
                format!("return {}1", "1 if c else ".repeat(128)),
                format!("return {}1{}", "[".repeat(128), "]".repeat(128)),
                format!("return {}xs{}", "[i for i in ".repeat(128), "]".repeat(128)),
                blocks,
            ] {
                let result = lowered(&text, "N");
                assert_eq!(result.expect_err("IR cap").rule, notation::Rule::Limit);
            }
        })
        .expect("thread")
        .join()
        .expect("no panic");
}

#[test]
fn ac_synth_53_whole_document_limits_keep_their_json_path() {
    // R-SYNTH-59's unplaced finding: copies can exceed the envelope byte cap within the notation's own caps.
    let mut expression = format!("'{}'", "a".repeat(1_000));
    for _ in 0..10 {
        expression = format!("0 < ({expression}) < 2");
    }
    let text = format!("return {expression}");
    assert!(lowered(&text, "N").is_ok());
    let (_, provider, mut session) = run("N", vec![json!({"body":text}), json!({"body":"return 1"})]);
    let requests = provider.requests();
    let finding = &requests[1].attempts[0].diagnostics[0];
    assert_eq!(session.take_records()[0].cause.expect("cause").token(), "structure-1");
    assert!(finding.at.is_none() && finding.quote.is_empty());
    assert!(finding.path.is_none());
    assert!(finding.detail.as_deref().unwrap_or_default().contains("whole program"));
}

fn assert_node_spans(body: &serde_json::Value, spans: &notation::Spans) {
    let mut pending = vec![("/body".to_owned(), body)];
    while let Some((path, value)) = pending.pop() {
        match value {
            serde_json::Value::Object(fields) => {
                if fields.contains_key("kind") {
                    assert!(spans.exact(&path).is_some(), "missing node span: {path}");
                }
                for (key, value) in fields {
                    if !(fields.get("kind").and_then(serde_json::Value::as_str) == Some("literal") && key == "value") {
                        pending.push((format!("{path}/{}", key.replace('~', "~0").replace('/', "~1")), value));
                    }
                }
            }
            serde_json::Value::Array(items) => {
                pending.extend(items.iter().enumerate().map(|(i, v)| (format!("{path}/{i}"), v)));
            }
            _ => {}
        }
    }
}

#[test]
fn ac_synth_51_review_rejections_keep_phase_order_places_and_hints() {
    for (text, rule, at, hint) in [
        ("return filter(xs)", "notation-10", (1, 8), "comprehension"),
        ("return map(xs)", "notation-10", (1, 8), "comprehension"),
        (
            "x = 1\nx = 2\nreturn sum(1 + (y for y in xs))",
            "notation-8",
            (3, 19),
            "",
        ),
        (
            "return next((v for v in xs if v > 0), (w for w in xs))",
            "notation-8",
            (1, 42),
            "",
        ),
        (
            "return [max(1, 2, 3) for xs in xs]",
            "notation-10",
            (1, 9),
            "max(max(a, b), c)",
        ),
        (
            "return all(max(1, 2, 3) for xs in xs)",
            "notation-10",
            (1, 12),
            "max(max(a, b), c)",
        ),
        ("return concat(\"a\" \"b\")", "notation-3", (1, 19), "f-string"),
        ("return f(1,\n", "notation-13", (1, 12), ""),
        (
            "return [a for a, b in xs]",
            "notation-8",
            (1, 16),
            "write a list `[a, b]`",
        ),
        (
            "if a, b:\n    return 1\nreturn 2",
            "notation-8",
            (1, 5),
            "write a list `[a, b]`",
        ),
        (
            "return x in (1, 2) + ys",
            "notation-8",
            (1, 13),
            "write a list `[a, b]`",
        ),
        (
            "return x in (1, 2) == c",
            "notation-8",
            (1, 13),
            "write a list `[a, b]`",
        ),
        // A form the notation lacks inside a call of a Python built-in gets that built-in's hint.
        (
            "return max(v.a for v in xs)",
            "notation-8",
            (1, 16),
            "`max(xs)` takes a list",
        ),
        (
            "return max(xs, key=lambda v: v)",
            "notation-8",
            (1, 20),
            "`max(xs)` takes a list",
        ),
        (
            "return int(xs, key=lambda v: v)",
            "notation-8",
            (1, 20),
            "round(x, 0, \"down\")",
        ),
        (
            "return float(xs, key=lambda v: v)",
            "notation-8",
            (1, 22),
            "parse_number",
        ),
        ("return f(v for v in xs)", "notation-8", (1, 12), "next(…)"),
        // A nested non-built-in call settled the rejection first: the outer built-in's hint doesn't replace it.
        ("return max(f(v for v in xs))", "notation-8", (1, 16), "next(…)"),
        // A bare generator with other arguments is the form in the wrong shape.
        (
            "return all(v > 0 for v in xs, 1)",
            "notation-9",
            (1, 8),
            "all(c for x in xs)",
        ),
        (
            "return sum(v for v in xs, 0)",
            "notation-9",
            (1, 8),
            "sum(e for x in xs)",
        ),
        // A lex error after a keyword doesn't beat the syntax error at it.
        ("return f(in $)", "notation-13", (1, 10), ""),
    ] {
        let error = lowered(text, "N").expect_err(text);
        assert_eq!(error.rule.id(), rule, "{text}: {error:?}");
        assert_eq!(notation::locate(text, error.span.start), at, "{text}");
        assert!(
            error.hint.as_deref().unwrap_or_default().contains(hint),
            "{text}: {error:?}"
        );
    }
}

#[test]
fn ac_synth_50_keyword_followed_by_text_is_not_a_string_prefix() {
    assert_eq!(body("return\"a\"", "TextValue"), body("return \"a\"", "TextValue"));
}

#[test]
fn ac_synth_61_exact_spans_include_untyped_lists_and_each_node() {
    let program = program(SOURCE);
    let request = build_request(&program, goal_id(&program, "N"), SOURCE).expect("request");
    let fresh = notation::lower_untyped("return a == [] == b", &request, program.version()).expect("raw lowering");
    assert_node_spans(&serde_json::to_value(&fresh.body).expect("body"), &fresh.spans);
    assert!(fresh.spans.exact("/body/missing").is_none());
    let ir = Request {
        program: &program,
        goal: goal_id(&program, "N"),
        calls: &[],
        origin: Origin::Candidate,
    };
    let mut node = fresh.body;
    let untyped = velme_ir::infer_list_types(&mut node, &ir);
    assert!(!untyped.is_empty());
    for path in untyped {
        assert!(fresh.spans.exact(&path).is_some(), "{path}");
    }
}

#[test]
fn ac_synth_53_comprehension_scope_growth_is_linear() {
    let program = program(SOURCE);
    let request = build_request(&program, goal_id(&program, "N"), SOURCE).expect("request");
    let measure = |n| {
        let text = (0..n).map(|i| format!("a{i}=[v for v in xs]\n")).collect::<String>() + "return 1";
        let mut times = Vec::new();
        for _ in 0..5 {
            let start = std::time::Instant::now();
            let result = notation::lower_untyped(&text, &request, program.version()).expect("lowered");
            times.push(start.elapsed());
            drop(result);
        }
        times.sort();
        times[2]
    };
    let small = measure(1450);
    let large = measure(2900);
    assert!(large < small.mul_f64(3.3), "1450: {small:?}; 2900: {large:?}");
}

/// The function group and body of a golden `def` body.
fn group(node: &Node) -> (&[velme_ir::LocalFn], &Node) {
    let Node::LetFn { fns, body } = node else {
        panic!("not a letfn: {node:?}")
    };
    (fns, body)
}

#[test]
fn dict_annotations_lower_to_map_types() {
    let node = body(
        "def f(m: dict[Text, list[Number]]) -> dict[Text, list[Number]]:\n    return m\nreturn f(m)",
        "N",
    );
    let (fns, _) = group(&node);
    let expected = Type::Map {
        key: Box::new(Type::Text {}),
        value: Box::new(Type::List {
            of: Box::new(Type::Number {}),
        }),
    };
    assert_eq!(fns[0].params[0].1, expected);
    assert_eq!(fns[0].output, expected);
}

fn applies(node: &Node) -> Vec<&str> {
    node.preorder()
        .into_iter()
        .filter_map(|n| match n {
            Node::Apply { func, .. } => Some(func.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn ac_synth_75_def_goldens_lower_to_one_root_letfn_whose_calls_are_apply() {
    let dir = repo("crates/velme-synth/tests/notation/accept");
    let golden = |name: &str| -> Node {
        let text = read(&dir.join(format!("def_{name}.notation")));
        let expected: Value =
            velme_ir::from_json_str(&read(&dir.join(format!("def_{name}.json"))), ReservedKeys::Reject).expect("IR");
        let node = body(&text, expected["goal"].as_str().expect("goal"));
        assert_eq!(serde_json::to_value(&node).expect("JSON"), expected["body"], "{name}");
        node
    };
    // One recursive `def`: it applies itself, and the body applies it once.
    let recursive = golden("recursive");
    let (fns, root) = group(&recursive);
    assert_eq!(fns.len(), 1);
    assert_eq!(applies(&fns[0].body), ["fact"]);
    assert_eq!(applies(root), ["fact"]);
    // Two mutually recursive `def`s, in source order, each applying the other.
    let mutual = golden("mutual");
    let (fns, _) = group(&mutual);
    assert_eq!(fns.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["even", "odd"]);
    assert_eq!(applies(&fns[0].body), ["odd"]);
    assert_eq!(applies(&fns[1].body), ["even"]);
    // Each annotation form, as the parameter's and the result's type.
    let number = || Type::Number {};
    let list = |of| Type::List { of: Box::new(of) };
    for (name, param, output) in [
        ("recursive", number(), number()),
        ("text", Type::Text {}, Type::Text {}),
        ("boolean", Type::Boolean {}, Type::Boolean {}),
        ("list", list(number()), list(number())),
        ("optional", list(number()), Type::Optional { of: Box::new(number()) }),
        ("record", number(), Type::Record { name: "T".to_owned() }),
    ] {
        let node = golden(name);
        let (fns, root) = group(&node);
        assert_eq!(fns.len(), 1, "{name}");
        assert_eq!(fns[0].params[0].1, param, "{name}");
        assert_eq!(fns[0].output, output, "{name}");
        assert!(!applies(root).is_empty(), "{name}");
    }
    // A domain annotation, bare or in a list, is the domain's base (R-SYNTH-69).
    let domain = golden("domain");
    let (fns, _) = group(&domain);
    assert_eq!(fns[0].params[0].1, number());
    assert_eq!(fns[0].params[1].1, list(number()));
}

#[test]
fn ac_synth_75_a_def_is_judged_by_the_validator_and_lists_take_their_type_from_annotations() {
    let check = |text: &str, goal: &str| {
        let program = program(SOURCE);
        let id = goal_id(&program, goal);
        let request = build_request(&program, id, SOURCE).expect("request");
        let ir = Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        };
        let lowered = notation::lower(text, &request, &ir).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        let assembled = request
            .assemble(&serde_json::to_value(&lowered.body).expect("body"))
            .expect("assembly");
        (validate_detailed(&assembled, &ir), lowered.spans)
    };
    // `[]` is typed by a parameter's and by a result annotation.
    assert!(
        check(
            "def f(items: list[Number]) -> Number:\n    return len(items)\nreturn f([])",
            "N"
        )
        .0
        .is_ok()
    );
    assert!(
        check(
            "def g(n: Number) -> list[Number]:\n    return []\nreturn len(g(x))",
            "N"
        )
        .0
        .is_ok()
    );
    // An annotation naming no type is a record name the validator rejects, at the annotation.
    let text = "def f(n: Numbr) -> Number:\n    return 1\nreturn f(x)";
    let (result, spans) = check(text, "N");
    let found = result.expect_err("unknown type");
    assert_eq!(found[0].rule, "names-6", "{found:?}");
    assert!(found[0].diagnostic.message.contains("`Numbr`"), "{found:?}");
    let place = spans.at(&found[0].path).expect("place");
    assert_eq!(notation::locate(text, place.start), (1, 10));
    let (result, _) = check("def f(n: Bnd) -> Number:\n    return 1\nreturn f(x)", "N");
    let found = result.expect_err("unknown type");
    assert!(
        found[0].diagnostic.help.as_deref().is_some_and(|h| h.contains("Bond")),
        "{found:?}"
    );
    // A function named like a record type or domain is the validator's (D-195).
    let (result, _) = check("def T(n: Number) -> Number:\n    return n\nreturn x", "N");
    assert_eq!(result.expect_err("record name")[0].rule, "structure-12");
    // A wrong argument count or type is the validator's too.
    let (result, _) = check("def f(n: Number) -> Number:\n    return n\nreturn f(x, y)", "N");
    assert_eq!(result.expect_err("arity")[0].rule, "types-31");
    let (result, _) = check("def f(n: Number) -> Number:\n    return n\nreturn f(c)", "N");
    assert_eq!(result.expect_err("argument type")[0].rule, "types-32");
    // A function reads inputs but not the body's own assignments, which come after it.
    let (result, _) = check(
        "def f(n: Number) -> Number:\n    return n + x\ny2 = 1\nreturn f(y2)",
        "N",
    );
    assert!(result.is_ok());
    let (result, _) = check(
        "def f(n: Number) -> Number:\n    return n + y2\ny2 = 1\nreturn f(y2)",
        "N",
    );
    assert_eq!(result.expect_err("later assignment")[0].rule, "names-8");
}

#[test]
fn ac_synth_76_defs_without_every_annotation_are_notation_15_and_a_def_elsewhere_is_notation_4() {
    for (text, rule, at, hint) in [
        (
            "def f(n):\n    return n\nreturn f(x)",
            "notation-15",
            (1, 1),
            "def f(n: Number) -> Number:",
        ),
        (
            "def f(n: Number):\n    return n\nreturn f(x)",
            "notation-15",
            (1, 1),
            "`list[T]`",
        ),
        (
            "def f(n: Number, m) -> Number:\n    return n\nreturn x",
            "notation-15",
            (1, 1),
            "record name",
        ),
        ("def f(n: Number,) -> Number: return n\nreturn f(x)", "", (0, 0), ""),
        // An annotation with nothing in its place is `notation-15` at the `def`, not a syntax error.
        (
            "def f(n: ) -> Number:\n    return n\nreturn x",
            "notation-15",
            (1, 1),
            "annotate every parameter",
        ),
        (
            "def f(n: Number) -> :\n    return n\nreturn x",
            "notation-15",
            (1, 1),
            "annotate every parameter",
        ),
        // Keyword arguments to a local function are `notation-8` at the keyword's name.
        (
            "def f(n: Number) -> Number:\n    return n\nreturn f(n=x)",
            "notation-8",
            (3, 10),
            "a function's arguments are positional",
        ),
        // A name is judged where the text reaches it: the first body's error beats the second `def f`.
        (
            "def f(n: Number) -> Number:\n    return print(n)\ndef f(m: Number) -> Number:\n    return m\nreturn x",
            "notation-10",
            (2, 12),
            "",
        ),
        // After another statement, and inside a function's or a branch's block.
        (
            "y = 1\ndef f(n: Number) -> Number:\n    return n\nreturn x",
            "notation-4",
            (2, 1),
            "at the top of the body",
        ),
        (
            "def f(n: Number) -> Number:\n    def g(m: Number) -> Number:\n        return m\n    return g(n)\nreturn f(x)",
            "notation-4",
            (2, 5),
            "only for recursion",
        ),
        (
            "if c:\n    def f(n: Number) -> Number:\n        return n\n    return 1\nreturn 2",
            "notation-4",
            (2, 5),
            "first",
        ),
        // A leading `def` with no name, and `class`, keep grammar 1's behaviour.
        (
            "def (n: Number) -> Number:\n    return n\nreturn x",
            "notation-4",
            (1, 1),
            "first",
        ),
        ("class A:\n    return 1", "notation-4", (1, 1), "write only the body"),
        // `while` and `for` stay `notation-4`.
        ("while c:\n    return 1\nreturn 2", "notation-4", (1, 1), ""),
        ("for v in xs:\n    return v\nreturn 2", "notation-4", (1, 1), ""),
        (
            "def f(n: Number) -> Number:\n    for v in xs:\n        return v\n    return n\nreturn x",
            "notation-4",
            (2, 5),
            "",
        ),
        // `->` is read only in a header.
        ("return x -> 1", "notation-13", (1, 10), ""),
        (
            "def f(n: Number) -> Number\n    return n\nreturn x",
            "notation-13",
            (1, 27),
            "",
        ),
        // `|` is read only before `None` in an annotation.
        (
            "def f(n: Number | Text) -> Number:\n    return 1\nreturn x",
            "notation-7",
            (1, 17),
            "",
        ),
        ("return x | None", "notation-7", (1, 10), ""),
    ] {
        let result = lowered(text, "N");
        if rule.is_empty() {
            // A trailing comma in the parameters, and a one-line `def`, are accepted.
            result.unwrap_or_else(|e| panic!("{text}: {e:?}"));
            continue;
        }
        let error = result.expect_err(text);
        assert_eq!(error.rule.id(), rule, "{text}: {error:?}");
        assert_eq!(notation::locate(text, error.span.start), at, "{text}");
        assert!(
            error.hint.as_deref().unwrap_or_default().contains(hint),
            "{text}: {error:?}"
        );
    }
}

/// D-195: a `def` named like one of the notation's own call forms is `notation-6` at its name.
#[test]
fn ac_synth_76_a_def_named_like_a_call_form_is_notation_6_at_its_name() {
    for name in [
        "len",
        "unwrap_or",
        "sum",
        "all",
        "any",
        "next",
        "sorted",
        "reduce",
        "decode_json",
        "encode_json",
        "split",
        "to_number",
        "header",
        "get",
        "keys",
        "values",
        "entries",
        "group_by",
    ] {
        let text = format!("def {name}(n: Number) -> Number:\n    return n\nreturn x");
        let error = lowered(&text, "N").expect_err(name);
        assert_eq!(error.rule.id(), "notation-6", "{name}");
        assert_eq!(notation::locate(&text, error.span.start), (1, 5), "{name}");
        assert_eq!(
            error.hint.as_deref(),
            Some(format!("use another name: `{name}` is a function, a call form or reserved.").as_str()),
            "{name}"
        );
    }
}

#[test]
fn effect_operation_names_are_reserved_for_notation_calls() {
    for op in velme_builtins::EFFECT_OPERATIONS
        .iter()
        .filter(|op| op.signature.available(false))
    {
        let text = format!("def {}() -> Number:\n    return 1\nreturn x", op.name);
        let error = lowered(&text, "N").expect_err(op.name);
        assert_eq!(error.rule.id(), "notation-6", "{}", op.name);
        assert_eq!(notation::locate(&text, error.span.start), (1, 5));
    }
}

/// Review finding: a `decode_json` in the wrong shape is `notation-9` over the whole call through its `)`, a missing
/// type is that shape error and not `notation-15`, and an unclosed `(` is a syntax error (`notation-13`).
#[test]
fn review_decode_json_shape_errors_span_the_call() {
    for (text, call) in [
        ("return decode_json()", "decode_json()"),
        ("return decode_json(text)", "decode_json(text)"),
        ("return decode_json(text, )", "decode_json(text, )"),
        ("return decode_json(text, T, 1)", "decode_json(text, T, 1)"),
    ] {
        let rejected = lowered(text, "N").expect_err(text);
        assert_eq!(rejected.rule.id(), "notation-9", "{text}");
        assert_eq!(&text[rejected.span.start..rejected.span.end], call, "{text}");
    }
    assert_eq!(
        lowered("return decode_json(text, T", "N")
            .expect_err("unclosed")
            .rule
            .id(),
        "notation-13"
    );
}

fn assert_retry_hint(text: &str, rule: &str, hint: &str) {
    let rejected = lowered(text, "N").expect_err(text);
    assert_eq!(rejected.rule.id(), rule, "{text}");
    assert_eq!(rejected.hint.as_deref(), Some(hint), "{text}");
}

#[test]
fn ac_synth_92_def_list_spelling_gets_a_syntax_hint() {
    for annotation in ["List<Number>", "List[Number]", "list[List<Number>]"] {
        let text = format!("def f(items: {annotation}) -> Number:\n    return 0\nreturn f(xs)");
        assert_retry_hint(
            &text,
            "notation-13",
            "write `list[T]`, never `List<T>` or `List[T]`, in a `def` header. Types are `Number`, `Text`, `Boolean`, `list[T]`, `T | None` or a record name; annotate every parameter and the result.",
        );
    }
    assert_retry_hint(
        "def f(n: Number) -> List[Number]:\n    return [n]\nreturn 0",
        "notation-13",
        "write `list[T]`, never `List<T>` or `List[T]`, in a `def` header. Types are `Number`, `Text`, `Boolean`, `list[T]`, `T | None` or a record name; annotate every parameter and the result.",
    );
    let rejected = lowered("return decode_json(text, List[Number])", "N").expect_err("syntax");
    assert_eq!(rejected.rule.id(), "notation-13");
    assert_eq!(rejected.hint, None);
}

#[test]
fn record_colon_fields_are_record_fields() {
    let expected = body("return T(from=x)", "R");
    for text in ["return T(from: x)", "return T(from : x)"] {
        assert_eq!(body(text, "R"), expected, "{text}");
    }
    let expected = body("return Bond(yield=x, if_value=1)", "N");
    for text in [
        "return Bond(yield: x, if_value: 1)",
        "return Bond(yield: x, if_value=1)",
        "return Bond(yield=x, if_value: 1)",
    ] {
        assert_eq!(body(text, "N"), expected, "{text}");
    }
    assert_retry_hint("return Unknown(from: x)", "notation-13", RECORD_COLON);
}

#[test]
fn ac_synth_92_binding_hint_names_the_clashing_function_or_reserved_name() {
    for (text, name) in [
        ("def f(n: Number) -> Number:\n    return n\nf = 2\nreturn 0", "f"),
        ("__v1 = 1\nreturn __v1", "__v1"),
        ("def sum(n: Number) -> Number:\n    return n\nreturn 0", "sum"),
    ] {
        assert_retry_hint(
            text,
            "notation-6",
            &format!("use another name: `{name}` is a function, a call form or reserved."),
        );
    }
}

#[test]
fn ac_synth_92_binding_hint_identifies_an_input_name_of_a_def() {
    assert_retry_hint(
        "def x(n: Number) -> Number:\n    return n\nreturn 0",
        "notation-6",
        "use another name: `x` is an input, and a function can't have its name.",
    );
}

#[test]
fn ac_synth_92_reduce_shape_hint_suggests_counting_brackets_and_binding_parts() {
    assert_retry_hint(
        "return reduce(lambda acc, x: acc + x, xs)",
        "notation-9",
        "reduce(lambda acc, x: e, xs, init); count the brackets; bind parts to names first. Keep the two-parameter lambda, list and initial value as three separate arguments, and close each nested call before the next argument.",
    );
}

#[test]
fn next_first_item_with_true_filter_lowers() {
    lowered("return next((x for x in xs if True), None)", "Found").expect("first item lowers");
}

#[test]
fn ac_synth_92_next_shape_hint_suggests_counting_brackets_and_binding_parts() {
    assert_retry_hint(
        "return next((x for x in xs if c))",
        "notation-9",
        "next((x for x in xs if c), None); count the brackets; bind parts to names first. Parenthesize the generator, return its own variable, and pass the default as the second argument outside those parentheses.",
    );
}

#[test]
fn next_without_if_is_the_first_item() {
    for text in [
        "return next((y for y in xs), None)",
        "first = next((y for y in xs), None)\nreturn first",
    ] {
        assert!(lowered(text, "Found").is_ok(), "{text}");
    }
    assert_retry_hint(
        "return next(y for y in xs)",
        "notation-9",
        "next((x for x in xs if c), None); count the brackets; bind parts to names first. Parenthesize the generator, return its own variable, and pass the default as the second argument outside those parentheses.",
    );
}

#[test]
fn ac_synth_93_literal_backslash_n_hint_live_gate() {
    // An escaped tab outside a Text still prevents recovery.
    assert_retry_hint(
        r#"parts = split(text, ",")\n\treturn 0"#,
        "notation-1",
        "the body holds literal `\\n` sequences; send real line breaks in the JSON string.",
    );
    assert_retry_hint(
        r"return 0\x",
        "notation-1",
        "names are ASCII letters, digits and `_`; indent with spaces; no Markdown fences",
    );
    assert!(lowered("return \"a\\n\"", "TextValue").is_ok());
}

#[test]
fn ac_synth_93_double_escaped_body_hint_p6q3_rerun_live_gate() {
    for (text, alone) in [
        // The first rejected character is the `\` of the `\n` after the header's colon: the literal-`\n` hint alone.
        (
            r#"def clean(t: Text) -> Text:\n    return split(t, "x\\t")\nreturn clean(line)"#,
            true,
        ),
        (r#"parts = split("a", \"x\")\nreturn parts"#, false),
        (r#"return "a" + \"x\n\""#, false),
    ] {
        let hint = if alone {
            "the body holds literal `\\n` sequences; send real line breaks in the JSON string.".to_owned()
        } else {
            literal_newline_appended()
        };
        assert_retry_hint(text, "notation-1", &hint);
        let rejected = lowered(text, "N").expect_err(text);
        let start = text.find('\\').expect("bad character");
        assert_eq!(rejected.span.start, start, "{text}");
        assert_eq!(rejected.span.end, start + 1, "{text}");
        assert_eq!(rejected.text, None);
    }
}

/// P6 gate R1: a body that neither reading recovers and that holds a literal `\n`
/// inside a `#` comment, is rejected as notation-1 at that `\` with the literal-`\n` hint alone (D-211).
#[test]
fn p6_gate_r1_double_escaped_body_starting_with_comment_gets_newline_hint() {
    let hint = "the body holds literal `\\n` sequences; send real line breaks in the JSON string.";
    for text in [
        r#"# "total"\n\treturn 1"#,
        r#"# only "a" comment\n\t"#,
        r#"x = 1 # "a"\n\tb"#,
        r#"return ) # "a"\n\tb"#,
        r#"def f(n: Number) -> Number: # "a"\n\t    return n"#,
    ] {
        assert_retry_hint(text, "notation-1", hint);
        let rejected = lowered(text, "N").expect_err(text);
        let start = text.find('\\').expect("backslash");
        assert_eq!((rejected.span.start, rejected.span.end), (start, start + 1), "{text}");
    }
    // The first comment's `\n` wins over a later one.
    let rejected = lowered(r#"# "\n # b\n\t"#, "N").expect_err("two");
    assert_eq!(rejected.span.start, 3);
}

/// What notation accepted stays accepted: the comment swallows the rest of the line (D-208).
#[test]
fn p6_gate_r1_accepted_one_line_comment_body_stays_accepted() {
    assert!(lowered(r"return 1 # total\nreturn 2", "N").is_ok());
}

/// A real line break keeps comments' `\n` text harmless, and a rejection there keeps its own rule.
#[test]
fn p6_gate_r1_real_line_break_body_keeps_comment_text_and_rule() {
    assert!(lowered("# total\\n\nreturn 1", "N").is_ok());
    assert!(lowered("return 1 # a\\nb\n", "N").is_ok());
    let rejected = lowered("# total\\n\nx = 1", "N").expect_err("no return");
    assert_ne!(rejected.span.start, 8);
}

const GENERIC_CHARACTER_HINT: &str = "names are ASCII letters, digits and `_`; indent with spaces; no Markdown fences";

fn literal_newline_appended() -> String {
    format!(
        "{GENERIC_CHARACTER_HINT}; or, if the body holds literal `\\n` sequences, send real line breaks in the JSON string."
    )
}

/// P6 gate F3: with no real line break and a `\n` somewhere, a rejected character that does not itself start `\n`
/// (a `$`, a tab, a control character beside a legitimate Text escape) keeps its own generic hint and gains the
/// literal-`\n` one, since the `\n` may be a valid escape.
#[test]
fn p6_gate_f3_literal_newline_hint_is_appended_to_the_generic_one() {
    for text in [
        r#"return $ + "\n""#,
        "\treturn \"\\n\"",
        "#\t\\n",
        "return \"\t\\n\"",
        "return concat(\"a\\n\", text)$",
    ] {
        assert_retry_hint(text, "notation-1", &literal_newline_appended());
    }
    // The rejected character starting `\n` is the literal-`\n` case itself: its hint stays alone.
    assert_retry_hint(
        r#"parts = split(text, ",")\n\treturn 0"#,
        "notation-1",
        "the body holds literal `\\n` sequences; send real line breaks in the JSON string.",
    );
    // A real line break anywhere keeps the generic hint alone.
    assert_retry_hint("x = 0\nreturn $ + \"\\n\"", "notation-1", GENERIC_CHARACTER_HINT);
}

#[test]
fn ac_synth_93_real_line_break_keeps_generic_character_hint() {
    for text in [
        "x = 0\nreturn \\x + \"\\n\"",
        "return \\x + \"\\n\"\r",
        r#"return "a" + \"x\""#,
    ] {
        assert_retry_hint(
            text,
            "notation-1",
            "names are ASCII letters, digits and `_`; indent with spaces; no Markdown fences",
        );
    }
    assert_retry_hint(
        "x = 0\nreturn 0\\n",
        "notation-1",
        "the body holds literal `\\n` sequences; send real line breaks in the JSON string.",
    );
}

#[test]
fn ac_synth_92_sum_shape_hint_suggests_counting_brackets_and_binding_parts() {
    assert_retry_hint(
        "return sum(x for x in xs, 0)",
        "notation-9",
        "sum(e for x in xs); count the brackets; bind parts to names first. Keep the generator inside this call and give sum only one argument; put any starting value outside the sum call.",
    );
}

#[test]
fn ac_synth_92_targeted_notation_hints_are_carried_only_on_retry_turns() {
    for text in [
        "def f(items: List<Number>) -> Number:\n    return 0\nreturn f(xs)",
        "return Unknown(from: x)",
        "def x(n: Number) -> Number:\n    return n\nreturn 0",
        "def f(n: Number) -> Number:\n    return n + x\nx = 1\nreturn f(1)",
        "if c:\n    a = 1\nelse:\n    b = 1\nreturn 1",
        "if c:\n    a = 1\nreturn a",
        "return max(x, y, 1)",
        "return reduce(lambda acc, x: acc + x, xs)",
        "return next((x for x in xs if c))",
        r#"parts = split(text, ",")\n\treturn 0"#,
        r#"if c:\n    return x ** \"2\"\nreturn 1"#,
        "return sum(x for x in xs, 0)",
    ] {
        let expected = lowered(text, "N").expect_err(text).hint.expect("hint");
        let (outcome, provider, _) = run("N", vec![json!({"body": text}), json!({"body": "return 0"})]);
        assert!(matches!(outcome, Outcome::Built(_)), "{outcome:?}");
        let requests = provider.requests();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].attempts.is_empty());
        assert_eq!(
            requests[1].attempts[0].diagnostics[0].detail.as_deref(),
            Some(&*expected)
        );
    }
}

#[test]
fn ac_synth_92_binding_hint_caps_a_long_clashing_name() {
    let name = "a".repeat(200);
    let text = format!("def {name}(n: Number) -> Number:\n    return n\n{name} = 2\nreturn 0");
    let shortened = format!("{}…", "a".repeat(40));
    assert_retry_hint(
        &text,
        "notation-6",
        &format!("use another name: `{shortened}` is a function, a call form or reserved."),
    );
}

#[test]
fn ac_synth_92_record_colon_hint_does_not_override_a_keyword_rejection() {
    let rejected = lowered("return f(lambda: 0)", "N").expect_err("expression");
    assert_eq!(rejected.rule.id(), "notation-8");
    assert_eq!(
        rejected.hint.as_deref(),
        Some("items are found with `next(…)` and picked with comprehensions")
    );
}

const RECORD_COLON: &str =
    "no record type has this name: a record is `Type(field=value)`, with a type of this goal and each field once.";
const FUNCTION_POSITIONAL: &str = "a function's arguments are positional";
const BUILTIN_POSITIONAL: &str = "a builtin's arguments are positional";

/// P6 gate F4: the `NAME :` hint in a call follows the callee, one case per callee shape.
#[test]
fn p6_gate_f4_colon_hint_follows_the_callee() {
    // A capitalized name that is no type of the request and no `def` reads as a record.
    assert_retry_hint("return Unknown(a: 1)", "notation-13", RECORD_COLON);
    // A `def` read so far: lowercase, capitalized (it is a function, not a record), and its own name in recursion.
    for text in [
        "def helper(n: Number) -> Number:\n    return n\nreturn helper(n: 1)",
        "def Helper(n: Number) -> Number:\n    return n\nreturn Helper(n: 1)",
        "def loop(n: Number) -> Number:\n    return loop(n: n)\nreturn loop(1)",
    ] {
        assert_retry_hint(text, "notation-13", FUNCTION_POSITIONAL);
    }
    // A `def` referenced before its own `def` has been read, and a name that is nothing, are not built-ins.
    for text in [
        "def a(n: Number) -> Number:\n    return b(n: n)\ndef b(n: Number) -> Number:\n    return n\nreturn a(1)",
        "return foo(n: 1)",
        "return max(a: 1)",
    ] {
        assert_retry_hint(text, "notation-13", FUNCTION_POSITIONAL);
    }
    // A built-in or call form of the notation.
    for text in [
        "return floor(x: 1)",
        "return len(x: xs)",
        "return unwrap_or(x: opt)",
        "return sum(x: xs)",
        "return next(x: xs)",
        "return all(x: xs)",
        "return reduce(f: xs)",
    ] {
        assert_retry_hint(text, "notation-13", BUILTIN_POSITIONAL);
    }
    // `sorted` names its `key` and `reverse`: the rule's own hint, none.
    let rejected = lowered("return sorted(xs, key: lambda v: v)", "N").expect_err("sorted");
    assert_eq!(rejected.rule.id(), "notation-13");
    assert_eq!(rejected.hint, None);
    // A `def` shadowing a built-in's name is the `def`.
    assert_retry_hint(
        "def floor(n: Number) -> Number:\n    return n\nreturn floor(n: 1)",
        "notation-13",
        FUNCTION_POSITIONAL,
    );
}

/// P6 gate F9: the `next` first-item spelling the hint gives builds and runs: the first item, `None` for `[]`.
#[test]
fn p6_gate_f9_hinted_next_first_item_spelling_builds_and_runs() {
    use velme_builtins::{Number, Value};
    let (outcome, _, _) = run(
        "Found",
        vec![json!({"body": "return next((x for x in xs if True), None)"})],
    );
    let Outcome::Built(built) = outcome else {
        panic!("not built: {outcome:?}");
    };
    let list = |items: &[i64]| Value::list(items.iter().map(|n| Value::from(Number::from(*n))).collect());
    let limits = velme_builtins::execution::Limits::SYSTEM;
    let (first, _) = velme_test_support::interpret(&built.ir, vec![list(&[7, 8])], limits).expect("run");
    assert_eq!(first, Value::from(Number::from(7_i64)));
    let (none, _) = velme_test_support::interpret(&built.ir, vec![list(&[])], limits).expect("run");
    assert_eq!(none, Value::Nothing);
}

#[test]
fn ac_synth_94_map_pairs_and_comprehensions() {
    let actual = serde_json::to_value(body("return len({1: 2, 3: 4})", "N")).expect("json");
    assert_eq!(
        actual["args"][0]["entries"],
        json!([[{"kind":"literal","type":{"t":"Number"},"value":1},{"kind":"literal","type":{"t":"Number"},"value":2}],[{"kind":"literal","type":{"t":"Number"},"value":3},{"kind":"literal","type":{"t":"Number"},"value":4}]])
    );
    for (source, filtered) in [
        ("return len({i: i for i in xs})", false),
        ("return len({i: i for i in xs if i > 0})", true),
    ] {
        let actual = serde_json::to_value(body(source, "N")).expect("json");
        assert_eq!(actual["args"][0]["kind"], "to_map");
        assert_eq!(actual["args"][0]["list"]["kind"] == "filter", filtered);
    }
}

#[test]
fn ac_synth_95_items_generators_share_bindings() {
    for source in [
        "return len([a + b for a, b in {1: 2}.items() if a > 0])",
        "return sum(a + b for a, b in {1: 2}.items() if a > 0)",
        "return len({a: b for a, b in {1: 2}.items() if a > 0})",
        "return 1 if all(a > 0 for a, b in {1: 2}.items() if b > 0) else 0",
        "return 1 if any(a > 0 for a, b in {1: 2}.items() if b > 0) else 0",
    ] {
        let lowered = lowered(source, "N").expect("lower");
        let node = lowered.body;
        assert_node_spans(&serde_json::to_value(&node).expect("json"), &lowered.spans);
        let program = program(SOURCE);
        let id = goal_id(&program, "N");
        let request = build_request(&program, id, SOURCE).expect("request");
        let assembled = request
            .assemble(&serde_json::to_value(&node).expect("json"))
            .expect("assemble");
        let ir = Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        };
        assert!(validate_detailed(&assembled, &ir).is_ok(), "{source}");
        let text = serde_json::to_string(&node).expect("json");
        assert!(text.contains("\"name\":\"entries\""), "{source}: {text}");
        assert!(text.matches("\"param\":\"__v0\"").count() >= 2, "{source}: {text}");
        assert!(
            text.contains("\"field\":\"key\"") && text.contains("\"field\":\"value\""),
            "{source}: {text}"
        );
    }
}

#[test]
fn ac_synth_96_map_readers_membership_length_and_grouping() {
    for (source, name) in [
        ("return {1: 2}.get(1)", "get"),
        ("return {1: 2}.get(1, 0)", "get"),
        ("return {1: 2}.keys()", "keys"),
        ("return {1: 2}.values()", "values"),
        ("return {1: 2}.items()", "entries"),
        ("return 1 in {1: 2}", "contains"),
        ("return 1 not in {1: 2}", "contains"),
        ("return len({1: 2})", "length"),
        ("return group_by(xs, lambda i: i)", "group_by"),
    ] {
        let text = serde_json::to_string(&body(source, "N")).expect("json");
        assert!(text.contains(&format!("\"{name}\"")), "{source}: {text}");
    }
}

#[test]
fn ac_synth_97_annotations_and_map_default_lists() {
    let source = "def f(m: dict[Number, list[Number]]) -> list[Number]:\n    return m.get(1, [])\nreturn len(f({1: [1], 2: []}))";
    let node = body(source, "N");
    let text = serde_json::to_string(&node).expect("json");
    assert!(text.contains("\"t\":\"Map\""), "{text}");
    for n in node.preorder() {
        if let Node::List { of, .. } = n {
            assert_eq!(*of, Type::Number {});
        }
    }
}

#[test]
fn ac_synth_98_map_shape_errors_and_rejected_places() {
    for (source, rule, column, hint) in [
        ("return {}", "notation-8", 8, "dict forms"),
        ("return {1, 2}", "notation-8", 8, "dict forms"),
        ("return dict(x)", "notation-8", 8, "dict forms"),
        ("return {**x}", "notation-8", 9, "dict forms"),
        ("return {1: 2 ** 3}", "notation-8", 14, "dict forms"),
        ("return {1: max(**x)}", "notation-8", 16, "dict forms"),
        ("return x.foo()", "notation-8", 13, ""),
        ("return x[0:1:2]", "notation-8", 13, "no step"),
        ("return [a for a,b in xs]", "notation-8", 16, "list"),
        ("return group_by(xs, x)", "notation-9", 8, "group_by"),
        ("return group_by(xs, lambda: x)", "notation-9", 8, "group_by"),
        ("return group_by(xs, lambda a, b: a)", "notation-9", 8, "group_by"),
        (
            "return next((a for a,b in {1:2}.items() if a > 0), None)",
            "notation-9",
            8,
            "build",
        ),
    ] {
        let rejection = lowered(source, "N").expect_err(source);
        assert_eq!(rejection.rule.id(), rule, "{source}: {rejection:?}");
        assert_eq!(
            notation::locate(source, rejection.span.start),
            (1, column),
            "{source}: {rejection:?}"
        );
        assert!(
            rejection.hint.as_deref().unwrap_or_default().contains(hint),
            "{source}: {rejection:?}"
        );
    }
}

#[test]
fn review_p6m3a_map_method_depth_is_capped_on_two_mib_stack() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let source = format!("return x{}", ".get(0)".repeat(200));
            let rejected = lowered(&source, "N").expect_err("depth cap");
            assert_eq!(rejected.rule, notation::Rule::Limit);
            assert_eq!(notation::locate(&source, rejected.span.start), (1, 1));
        })
        .expect("thread")
        .join()
        .expect("no stack overflow");
}

#[test]
fn review_p6m3a_three_target_generator_rejects_first_comma() {
    let source = "return [a for a,b,c in xs]";
    let rejected = lowered(source, "N").expect_err("unsupported target");
    assert_eq!(rejected.rule, notation::Rule::Expression);
    assert_eq!(notation::locate(source, rejected.span.start), (1, 16));
    assert!(rejected.hint.unwrap().contains("write a list"));
}

#[test]
fn review_p6m3a_tuple_receiver_cannot_use_map_methods() {
    let source = "return 1 in (1, 2).keys()";
    let rejected = lowered(source, "N").expect_err("tuple receiver");
    assert_eq!(rejected.rule, notation::Rule::Expression);
    assert_eq!(notation::locate(source, rejected.span.start), (1, 13));
    assert!(rejected.hint.unwrap().contains("write a list"));
}

#[test]
fn review_p6t2_tuple_receiver_cannot_use_subscripts() {
    // P6t2 review: tuple receiver of a subscript
    for source in ["return 1 in (1, 2)[0]", "return 1 in (1, 2)[0:1]"] {
        let rejected = lowered(source, "N").expect_err("tuple receiver");
        assert_eq!(rejected.rule, notation::Rule::Expression);
        assert_eq!(notation::locate(source, rejected.span.start), (1, 13));
        assert!(rejected.hint.unwrap().contains("write a list"));
    }
}

#[test]
fn review_p6m3a_fuzz_workflow_passes_notation_dictionary() {
    let workflow = include_str!("../../../.github/workflows/ci.yml");
    assert!(workflow.contains("if [ \"$target\" = notation ]; then set -- -dict=fuzz/notation.dict; else set --; fi"));
    assert!(workflow.contains("-rss_limit_mb=\"$rss\" \"$@\""));
    assert!(!include_str!("../../../fuzz/notation.dict").is_empty());
}

#[test]
fn review_p6m3a_subscripts_lower_without_guessing_the_receiver_type() {
    for source in [
        "return x[0]",
        "return x[-1]",
        "return x[1:]",
        "return x[id:]",
        "return x[id]",
        "return x[f(1)]",
    ] {
        assert!(lowered(source, "N").is_ok(), "{source}");
    }
}

#[test]
fn ac_synth_104_grouping_helpers_get_group_by_hint() {
    for text in [
        "return collections.Counter(xs)",
        "return collections.defaultdict(xs)",
        "return itertools.groupby(xs)",
        "return defaultdict(xs)",
    ] {
        let (_, provider, _) = run("N", vec![json!({"body": text}), json!({"body": "return 1"})]);
        let requests = provider.requests();
        let detail = requests[1].attempts[0].diagnostics[0]
            .detail
            .as_deref()
            .unwrap_or_default();
        assert!(detail.contains("use `group_by(xs, lambda x: key)`"), "{text}: {detail}");
    }
}

#[test]
fn ac_synth_102_direct_map_iteration_hint() {
    for text in [
        "m = {1: 2}\nreturn sum(i for i in m)",
        "return sum(i for i in {1: 2})",
        "def f(m: dict[Number, Number]) -> Number:\n    return sum(i for i in m)\nreturn f({1: 2})",
        "return sum(i for i in group_by(xs, lambda i: i))",
        "return sum(i for i in {k: k for k in xs})",
        "return sum(i for i in {1: 2} if i > 0)",
        "return [i for i in {1: 2}]",
        "return any(i > 0 for i in {1: 2})",
    ] {
        let (_, provider, _) = run("N", vec![json!({"body":text}), json!({"body":"return 1"})]);
        let requests = provider.requests();
        let detail = requests[1].attempts[0].diagnostics[0]
            .detail
            .as_deref()
            .unwrap_or_default();
        assert!(detail.contains("iterate `m.keys()` or `m.items()`"), "{text}: {detail}");
    }
}

#[test]
fn ac_synth_103_record_items_call_hint() {
    let (_, provider, mut session) = run(
        "OrderCount",
        vec![json!({"body":"return len(order.items())"}), json!({"body":"return 1"})],
    );
    let requests = provider.requests();
    let detail = requests[1].attempts[0].diagnostics[0]
        .detail
        .as_deref()
        .unwrap_or_default();
    assert!(
        detail.contains("`items` is a field; drop the `()`"),
        "{:?} {:?}",
        requests[1].attempts[0].diagnostics,
        session.take_records()[0].cause
    );
    let (_, provider, _) = run(
        "N",
        vec![json!({"body":"return len(bond.items())"}), json!({"body":"return 1"})],
    );
    let requests = provider.requests();
    assert!(
        !requests[1].attempts[0].diagnostics[0]
            .detail
            .as_deref()
            .unwrap_or_default()
            .contains("drop the `()`")
    );
}

// gate review R1: request types for the annotated collections used below.
const GATE_REVIEW_R1_SOURCE: &str = "language: velme/0.3\n\ntype Order:\n    items: List<Number>\n\ntype Plain:\n    value: Number\n\ntype Basket:\n    orders: List<Order>\n\ngoal Probe(xs: List<Order>, order: Order, plain: Plain, basket: Basket) -> Number:\n    plan: \"Count.\"\n";

#[test]
// gate review R1: calls retain their def's return annotation for hint selection.
fn ac_synth_102_gate_review_r1_def_return_map_hint() {
    for text in [
        "def f() -> dict[Number, Number]:\n    return {1: 2}\nreturn sum(k for k in f())",
        "def f() -> dict[Number, Number]:\n    return {1: 2}\nm = f()\nreturn sum(k for k in m)",
        "def g() -> Number:\n    return sum(k for k in f())\ndef f() -> dict[Number, Number]:\n    return {1: 2}\nreturn g()",
        "def f() -> dict[Number, Number]:\n    return {1: 2}\nreturn len([k for k in f()])",
        "def f() -> dict[Number, Number]:\n    return {1: 2}\nreturn len({k: k for k in f()})",
        "def f() -> dict[Number, Number]:\n    return {1: 2}\nreturn 1 if all(k > 0 for k in f()) else 0",
        "def f() -> dict[Number, Number]:\n    return {1: 2}\nreturn 1 if any(k > 0 for k in f()) else 0",
        "def f() -> dict[Number, Number]:\n    return {1: 2}\nreturn unwrap_or(next((k for k in f() if k > 0), None), 0)",
    ] {
        let (_, provider, mut session) = run("N", vec![json!({"body":text}), json!({"body":"return 1"})]);
        let requests = provider.requests();
        let diagnostic = &requests[1].attempts[0].diagnostics[0];
        assert_eq!(
            session.take_records()[0].cause.expect("cause").token(),
            "types-21",
            "{text}"
        );
        assert_eq!(diagnostic.code, velme_diagnostics::Code::IRInvalid.as_str());
        assert!(
            diagnostic
                .detail
                .as_deref()
                .unwrap_or_default()
                .contains("iterate `m.keys()` or `m.items()`"),
            "{text}: {diagnostic:?}"
        );
    }
}

#[test]
// gate review R1: known record elements scope over each body and predicate.
fn ac_synth_103_gate_review_r1_record_elements_and_returns_hint() {
    for text in [
        "return sum(len(o.items()) for o in xs)",
        "return len([len(o.items()) for o in xs])",
        "return len({len(o.items()): 1 for o in xs})",
        "return sum(1 for o in xs if len(o.items()) > 0)",
        "return len({1: 1 for o in xs if len(o.items()) > 0})",
        "return 1 if all(len(o.items()) > 0 for o in xs) else 0",
        "return 1 if any(len(o.items()) > 0 for o in xs) else 0",
        "return len(next((o for o in xs if len(o.items()) > 0), order).items)",
        "os = xs\nreturn sum(len(o.items()) for o in os)",
        "return sum(len(o.items()) for o in basket.orders)",
        "def f(os: list[Order]) -> Number:\n    return sum(len(o.items()) for o in os)\nreturn f(xs)",
        "def f(os: list[Order]) -> list[Order]:\n    return os\nreturn sum(len(o.items()) for o in f(xs))",
        "def f(o: Order) -> Order:\n    return o\nreturn len(f(order).items())",
        "def f(b: Basket) -> Basket:\n    return b\nreturn sum(len(o.items()) for o in f(basket).orders)",
    ] {
        let (_, provider, mut session) = run_source(
            GATE_REVIEW_R1_SOURCE,
            "Probe",
            vec![json!({"body":text}), json!({"body":"return 1"})],
        );
        let requests = provider.requests();
        let diagnostic = &requests[1].attempts[0].diagnostics[0];
        assert_eq!(
            session.take_records()[0].cause.expect("cause").token(),
            "types-26",
            "{text}"
        );
        assert_eq!(diagnostic.code, velme_diagnostics::Code::IRInvalid.as_str());
        assert!(
            diagnostic
                .detail
                .as_deref()
                .unwrap_or_default()
                .contains("`items` is a field; drop the `()`"),
            "{text}: {diagnostic:?}"
        );
    }
}

#[test]
// gate review R1: list and two-name items targets retain map or record element types.
fn ac_synth_102_gate_review_r1_typed_iteration_targets_hint() {
    // AC-SYNTH-103: record values receive the record-field hint.
    for (text, hint) in [
        (
            "def f(ms: list[dict[Number, Number]]) -> Number:\n    return sum(sum(k for k in m) for m in ms)\nreturn f([{1: 2}])",
            "iterate `m.keys()` or `m.items()`",
        ),
        (
            "def f(ms: dict[Number, dict[Number, Number]]) -> Number:\n    return sum(sum(k for k in m) for key, m in ms.items())\nreturn f({1: {2: 3}})",
            "iterate `m.keys()` or `m.items()`",
        ),
        (
            "def f(os: dict[Number, Order]) -> Number:\n    return sum(len(o.items()) for key, o in os.items())\nreturn f({1: order})",
            "`items` is a field; drop the `()`",
        ),
        (
            "def f(os: dict[Number, Order]) -> Number:\n    return len({key: 1 for key, o in os.items() if len(o.items()) > 0})\nreturn f({1: order})",
            "`items` is a field; drop the `()`",
        ),
        (
            "def f(os: dict[Number, list[Order]]) -> Number:\n    return sum(sum(len(o.items()) for o in orders) for key, orders in os.items())\nreturn f({1: xs})",
            "`items` is a field; drop the `()`",
        ),
    ] {
        let (_, provider, mut session) = run_source(
            GATE_REVIEW_R1_SOURCE,
            "Probe",
            vec![json!({"body":text}), json!({"body":"return 1"})],
        );
        let requests = provider.requests();
        let diagnostic = &requests[1].attempts[0].diagnostics[0];
        let rule = if hint.starts_with("iterate") {
            "types-21"
        } else {
            "types-26"
        };
        assert_eq!(session.take_records()[0].cause.expect("cause").token(), rule, "{text}");
        assert_eq!(diagnostic.code, velme_diagnostics::Code::IRInvalid.as_str());
        assert!(
            diagnostic.detail.as_deref().unwrap_or_default().contains(hint),
            "{text}: {diagnostic:?}"
        );
    }
}

#[test]
// gate review R1: shadowing and records without items never acquire these hints.
fn ac_synth_103_gate_review_r1_no_false_map_or_record_hint() {
    // AC-SYNTH-102: a list return is not a map; a comprehension variable hides a map of the same name.
    for (text, message) in [
        (
            "def f(m: dict[Number, Number], ns: list[Number]) -> Number:\n    return sum(sum(k for k in m) for m in ns)\nreturn f({1: 2}, [1])",
            "types-21",
        ),
        (
            "def f(os: list[Order]) -> list[Order]:\n    return os\nreturn sum(o for o in f(xs))",
            "types-26",
        ),
        ("return len(plain.items())", "types-26"),
    ] {
        let (_, provider, mut session) = run_source(
            GATE_REVIEW_R1_SOURCE,
            "Probe",
            vec![json!({"body":text}), json!({"body":"return 1"})],
        );
        let requests = provider.requests();
        let diagnostic = &requests[1].attempts[0].diagnostics[0];
        assert_eq!(diagnostic.code, velme_diagnostics::Code::IRInvalid.as_str(), "{text}");
        assert_eq!(
            session.take_records()[0].cause.expect("cause").token(),
            message,
            "{text}"
        );
        let detail = diagnostic.detail.as_deref().unwrap_or_default();
        assert!(
            !detail.contains("iterate `m.keys()` or `m.items()`"),
            "{text}: {detail}"
        );
        assert!(
            !detail.contains("`items` is a field; drop the `()`"),
            "{text}: {detail}"
        );
    }
    let (outcome, provider, _) = run(
        "N",
        vec![json!({"body":"def f() -> list[Number]:\n    return [1, 2]\nreturn sum(k for k in f())"})],
    );
    assert!(matches!(outcome, Outcome::Built(_)), "{outcome:?}");
    assert_eq!(provider.requests().len(), 1);
}

#[test]
fn ac_synth_99_invalid_generators_reserved_names_and_enclosing_scope() {
    for name in ["get", "keys", "values", "entries", "group_by"] {
        let text = format!("def {name}(a: Number) -> Number:\n    return a\nreturn 1");
        assert_eq!(lowered(&text, "N").expect_err(&text).rule.id(), "notation-6");
    }
    for text in [
        "return group_by(xs, x)",
        "return next((a for a,b in {1:2}.items() if a > 0), None)",
    ] {
        assert_eq!(lowered(text, "N").expect_err(text).rule.id(), "notation-9");
    }
    let text = "def f(a: Number) -> Number:\n    return outer\nouter = 1\nreturn f(1)";
    let (_, provider, _) = run("N", vec![json!({"body":text}), json!({"body":"return 1"})]);
    let requests = provider.requests();
    let detail = requests[1].attempts[0].diagnostics[0]
        .detail
        .as_deref()
        .unwrap_or_default();
    assert!(detail.contains("pass it as a parameter"), "{detail}");
}

#[test]
fn review_p6m3b_record_ctor_not_map() {
    for (body, expected, unexpected) in [
        (
            "return sum(i for i in to_map(items=[1]))",
            None,
            "iterate `m.keys()` or `m.items()`",
        ),
        (
            "return len(to_map(items=[1]).items())",
            Some("`items` is a field; drop the `()`"),
            "iterate `m.keys()` or `m.items()`",
        ),
    ] {
        let (_, provider, _) = run(
            "RecordConstructor",
            vec![json!({"body":body}), json!({"body":"return 1"})],
        );
        let requests = provider.requests();
        let detail = requests[1].attempts[0].diagnostics[0]
            .detail
            .as_deref()
            .unwrap_or_default();
        assert!(!detail.contains(unexpected), "{body}: {detail}");
        if let Some(expected) = expected {
            assert!(detail.contains(expected), "{body}: {detail}");
        }
    }
}

fn text_csv_valid(text: &str, goal: &str) -> Value {
    let lowered = lowered(text, goal).unwrap_or_else(|e| panic!("{text}: {e:?}"));
    let program = program(SOURCE);
    let id = goal_id(&program, goal);
    let request = build_request(&program, id, SOURCE).expect("request");
    let body = serde_json::to_value(lowered.body).expect("body");
    validate_detailed(
        &request.assemble(&body).expect("assemble"),
        &Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        },
    )
    .unwrap_or_else(|e| panic!("{text}: {e:?}"));
    body
}

#[test]
fn ac_synth_105_text_rows_have_canonical_golden_ir() {
    let mut golden = Vec::new();
    for (goal, expression, canonical) in [
        ("TextValue", "' A '.strip()", "trim(' A ')"),
        ("TextValue", "'A'.lower()", "lower('A')"),
        ("TextValue", "'a'.upper()", "upper('a')"),
        ("TextValue", "'a'.replace('a', 'b')", "replace('a', 'a', 'b')"),
        ("B", "'abc'.startswith('a')", "starts_with('abc', 'a')"),
        ("B", "'abc'.endswith('c')", "ends_with('abc', 'c')"),
        (
            "TextValue",
            "','.join('a,b'.split(','))",
            "join(split('a,b', ','), ',')",
        ),
        ("JoinOrder", "sep.join(rows[1])", "join(rows[1], sep)"),
        ("B", "'b' in 'abc'", "contains('abc', 'b')"),
        ("B", "'z' not in 'abc'", "not contains('abc', 'z')"),
        ("N", "xs[0]", "at(xs, 0)"),
        ("L", "xs[1:2]", "slice(xs, 1, 2)"),
        ("L", "xs[1:]", "slice(xs, 1)"),
        ("L", "xs[:2]", "slice(xs, 0, 2)"),
        ("L", "xs[:]", "slice(xs, 0)"),
        ("N", "(xs if c else [1])[0]", "at(xs if c else [1], 0)"),
        ("N", "sorted(xs)[0]", "at(sorted(xs), 0)"),
        ("TextValue", "'a' + 'b'", "'a' + 'b'"),
        ("N", "round(x, 2)", "round(x, 2)"),
        ("TextValue", "f'name: {1:.2f}'", "concat('name: ', to_fixed(1, 2))"),
    ] {
        let text = format!("return {expression}");
        let actual = text_csv_valid(&text, goal);
        assert_eq!(
            actual,
            serde_json::to_value(body(&format!("return {canonical}"), goal)).expect("canonical"),
            "{text}"
        );
        golden.push(json!({"notation": text, "body": actual}));
    }
    let program = program(SOURCE);
    let goal = goal_id(&program, "JoinOrder");
    let request = build_request(&program, goal, SOURCE).expect("request");
    let context = Request {
        program: &program,
        goal,
        calls: &[],
        origin: Origin::Candidate,
    };
    for (notation, index) in [
        ("return seps[0].join(rows[1])", 0),
        ("return join(rows[1], seps[0])", 1),
    ] {
        let body = text_csv_valid(notation, "JoinOrder");
        let ir = validate_detailed(&request.assemble(&body).expect("assemble"), &context).expect("valid IR");
        let failure = interpret(
            &ir,
            vec![
                RuntimeValue::list(vec![]),
                RuntimeValue::list(vec![]),
                RuntimeValue::text(","),
            ],
            Limits::SYSTEM,
        )
        .expect_err("index out of range");
        let diagnostic = failure.diagnostic("JoinOrder", velme_diagnostics::Span::default());
        assert_eq!(diagnostic.code, velme_diagnostics::Code::ArithmeticError);
        assert!(
            diagnostic
                .message
                .contains(&format!("list index {index} is out of range")),
            "{diagnostic:?}"
        );
        if index == 0 {
            golden.push(json!({"notation": notation, "body": body}));
        }
    }
    let run = |notation| {
        let body = text_csv_valid(notation, "JoinOrder");
        let ir = validate_detailed(&request.assemble(&body).expect("assemble"), &context).expect("valid IR");
        interpret(
            &ir,
            vec![
                RuntimeValue::list(vec![]),
                RuntimeValue::list(vec![RuntimeValue::list(vec![
                    RuntimeValue::text("a"),
                    RuntimeValue::text("b"),
                ])]),
                RuntimeValue::text("X"),
            ],
            Limits::SYSTEM,
        )
        .expect("joins the row")
    };
    let (direct, direct_spent) = run("return join(rows[0], sep.lower())");
    let (ordered, ordered_spent) = run("return sep.lower().join(rows[0])");
    assert_eq!(direct, RuntimeValue::text("axb"));
    assert_eq!(ordered, direct);
    assert_eq!(ordered_spent.fuel, direct_spent.fuel + 2);
    assert_eq!(ordered_spent.memory, direct_spent.memory);

    let Node::Let { bind, .. } = body("return ''.lower().join(__v0)", "TextValue") else {
        panic!("computed receiver needs a binding");
    };
    assert_ne!(bind[0].0, "__v0");
    assert_eq!(
        body("sep = ','\nreturn sep.join([])", "TextValue"),
        body("sep = ','\nreturn join([], sep)", "TextValue"),
    );
    assert_eq!(
        body("return f','.join([])", "TextValue"),
        body("return join([], ',')", "TextValue"),
    );
    assert_eq!(
        body(
            "def f(sep: Text) -> Text:\n    return sep.join([])\nreturn f(',')",
            "TextValue"
        ),
        body(
            "def f(sep: Text) -> Text:\n    return join([], sep)\nreturn f(',')",
            "TextValue"
        ),
    );
    insta::assert_snapshot!("text_csv_rows", serde_json::to_string_pretty(&golden).expect("golden"));
}

#[test]
fn fstring_expression_errors_use_lexical_spans_and_parser_precedence() {
    for (text, code, token) in [
        (r#"return f"{x $ y}""#, "notation-1", "$"),
        (r#"return f"{trim(*x) $ y}""#, "notation-8", "*"),
    ] {
        let rejected = lowered(text, "TextValue").expect_err(text);
        assert_eq!(rejected.rule.id(), code);
        assert_eq!(&text[rejected.span.start..rejected.span.end], token);
    }
}

#[test]
fn ac_synth_106_fstrings_literals_formats_rejections_and_caps() {
    for (expression, canonical) in [
        (r#"f"""#, "''"),
        (r#"f"{{}}""#, "'{}'"),
        (r#"f"\u007b""#, "'{'"),
        (r#"f"{1}""#, "to_text(1)"),
        (r#"f"{1 if 1 != 2 else 2}""#, "to_text(1 if 1 != 2 else 2)"),
        (r#"f"{'text'}""#, "to_text('text')"),
        (r#"f"{1:.2f}""#, "to_fixed(1, 2)"),
        (r#"f"{1:.00f}""#, "to_fixed(1, 0)"),
        (
            r#"f"a{1}b{2:.2f}""#,
            "concat(concat(concat('a', to_text(1)), 'b'), to_fixed(2, 2))",
        ),
        (r#"f"{1 if 1 == 1 else 2}""#, "to_text(1 if 1 == 1 else 2)"),
    ] {
        assert_eq!(
            text_csv_valid(&format!("return {expression}"), "TextValue"),
            serde_json::to_value(body(&format!("return {canonical}"), "TextValue")).expect("canonical")
        );
    }
    for expression in [
        r#"f"{""#,
        r#"f"}""#,
        r#"f"{}""#,
        r#"f"{:.2f}""#,
        r#"f"{1 +}""#,
        r#"f"{f'x'}""#,
        r#"rb"x""#,
    ] {
        assert_eq!(
            lowered(&format!("return {expression}"), "TextValue")
                .expect_err(expression)
                .rule,
            notation::Rule::Literal
        );
    }
    for spec in [":>8", ":,", "!r", "=", ":.100f", ":.f"] {
        let text = format!("return f\"{{1{spec}}}\"");
        let rejected = lowered(&text, "TextValue").expect_err(&text);
        assert_eq!(rejected.rule, notation::Rule::Expression);
        assert!(rejected.hint.expect("hint").contains(".Nf"));
    }
    for text in [
        format!("return f\"{}\"", "{1}".repeat(130)),
        format!("return [{}]", vec!["f'{1}'"; 5001].join(",")),
        format!("return f\"{{{}1{}}}\"", "[".repeat(129), "]".repeat(129)),
    ] {
        assert_eq!(
            lowered(&text, "TextValue").expect_err("cap").rule,
            notation::Rule::Limit
        );
    }
    let lowered = lowered("return f'a{1:.2f}'", "TextValue").expect("fstring");
    for path in ["/body", "/body/args/0", "/body/args/1", "/body/args/1/args/1"] {
        assert_eq!(lowered.spans.exact(path).expect(path).start, 7);
    }
}

#[test]
fn ac_synth_106_a_local_to_text_is_refused_before_interpolation_can_run() {
    let program = program(SOURCE);
    let goal = goal_id(&program, "TextValue");
    let request = build_request(&program, goal, SOURCE).expect("request");
    let context = Request {
        program: &program,
        goal,
        calls: &[],
        origin: Origin::Candidate,
    };
    let text = "def to_text(x: Number) -> Text:\n    return 'changed'\nreturn f\"{1}\"";
    let lowered = notation::lower(text, &request, &context).expect("notation parses");
    let body = serde_json::to_value(lowered.body).expect("body");
    let assembled = request.assemble(&body).expect("assemble");
    let found = validate_detailed(&assembled, &context).expect_err("builtin name is reserved in IR");
    assert_eq!(found[0].rule, "names-16", "{found:?}");
    assert!(found[0].diagnostic.message.contains("`to_text`"), "{found:?}");
}

#[test]
fn ac_synth_106_interpolation_uses_builtins_when_records_have_the_converter_names() {
    let source = "language: velme/0.3\n\ntype to_text:\n    value: Text\n\ntype to_fixed:\n    value: Text\n\ngoal G(plain: to_text, fixed: to_fixed) -> Text:\n    plan: \"p\"\n";
    let program = program(source);
    let goal = goal_id(&program, "G");
    let request = build_request(&program, goal, source).expect("request");
    for name in ["to_text", "to_fixed"] {
        assert!(request.types.iter().any(|ty| ty.name == name), "missing type {name}");
    }
    let context = Request {
        program: &program,
        goal,
        calls: &[],
        origin: Origin::Candidate,
    };
    let text = "return f\"{1} and {2:.2f}\"";
    let actual = notation::lower(text, &request, &context).expect("interpolation");
    let body = serde_json::to_value(actual.body).expect("body");
    validate_detailed(&request.assemble(&body).expect("assemble"), &context).expect("valid body");
    let expected = lowered(text, "TextValue").expect("interpolation without records");
    assert_eq!(body, serde_json::to_value(expected.body).expect("body"));
}

#[test]
fn ac_synth_107_methods_and_subscripts_use_builtins_when_a_record_has_that_name() {
    for (name, params, output, text) in [
        ("trim", "value: Text", "Text", "return value.strip()"),
        ("join", "sep: Text, xs: List<Text>", "Text", "return sep.join(xs)"),
        ("get", "value: Number", "Number", "return {'a': value}.get('a', 0)"),
        ("at", "xs: List<Number>", "Number", "return xs[0]"),
        ("slice", "xs: List<Number>", "List<Number>", "return xs[0:1]"),
    ] {
        let source = format!(
            "language: velme/0.3\n\ntype {name}:\n    value: Text\n\ngoal G(record: {name}, {params}) -> {output}:\n    plan: \"p\"\n\ngoal Make() -> {name}:\n    plan: \"p\"\n"
        );
        let program = program(&source);
        let lower = |goal, text| {
            let goal = goal_id(&program, goal);
            let request = build_request(&program, goal, &source).expect("request");
            assert!(request.types.iter().any(|ty| ty.name == name), "missing type {name}");
            let context = Request {
                program: &program,
                goal,
                calls: &[],
                origin: Origin::Candidate,
            };
            let lowered = notation::lower(text, &request, &context).unwrap_or_else(|e| panic!("{text}: {e:?}"));
            let body = serde_json::to_value(&lowered.body).expect("body");
            let assembled = request.assemble(&body).expect("assemble");
            validate_detailed(&assembled, &context).unwrap_or_else(|e| panic!("{text}: {e:?}"));
            lowered.body
        };
        assert!(matches!(lower("G", text), Node::Builtin { name: builtin, .. } if builtin == name));
        let explicit = format!("return {name}(value='record')");
        assert!(matches!(lower("Make", &explicit), Node::Record { ty, .. } if ty == name));
    }
}

#[test]
fn ac_synth_107_subscript_validation_places_steps_and_reserved_names() {
    let rejected = lowered("return xs[0:1:2]", "N").expect_err("step");
    assert_eq!(rejected.rule, notation::Rule::Expression);
    assert!(rejected.hint.expect("hint").contains("no step"));
    for (text, hint) in [
        ("return {1:2}[1]", "use `m.get(k)` or `m.get(k, default)`"),
        ("return text[0]", "Text can't be indexed"),
        ("return text[0:1]", "Text can't be indexed"),
    ] {
        let (_, provider, _) = run("N", vec![json!({"body":text}), json!({"body":"return 1"})]);
        let requests = provider.requests();
        let diagnostic = &requests[1].attempts[0].diagnostics[0];
        let at = diagnostic.at.as_ref().expect("place");
        assert_eq!((at.line, at.column), (1, 8), "{diagnostic:?}");
        assert!(
            diagnostic.detail.as_deref().unwrap_or_default().contains(hint),
            "{diagnostic:?}"
        );
    }
    for name in [
        "trim",
        "lower",
        "upper",
        "replace",
        "starts_with",
        "ends_with",
        "join",
        "split_csv",
        "parse_number",
        "at",
        "slice",
        "to_fixed",
    ] {
        let text = format!("def {name}(n: Number) -> Number:\n    return n\nreturn 1");
        assert_eq!(lowered(&text, "N").expect_err(name).rule, notation::Rule::Binding);
    }
    text_csv_valid("def strip(n: Number) -> Number:\n    return n\nreturn strip(x)", "N");
}

#[test]
fn text_arithmetic_retry_preserves_the_operator() {
    for (operator, hint) in [
        (
            "+",
            "`+` joins two Texts or two lists; use `to_text` or an f-string for a Number",
        ),
        ("-", "`-` is for Numbers only"),
        ("*", "`*` is for Numbers only"),
        ("/", "`/` is for Numbers only"),
    ] {
        let text = format!("return '4' {operator} 1");
        let (_, provider, _) = run("N", vec![json!({"body":text}), json!({"body":"return 1"})]);
        let requests = provider.requests();
        let detail = requests[1].attempts[0].diagnostics[0]
            .detail
            .as_deref()
            .expect("detail");
        assert!(detail.contains(hint), "{detail}");
    }
}

#[test]
fn ac_synth_108_subscripts_slices_join_infer_empty_lists() {
    for (goal, text) in [
        ("N", "return [][0]"),
        ("L", "return [][0] if c else []"),
        ("L", "return [][:]"),
        ("L", "return [][0:1] if c else []"),
        ("TextValue", "return ', '.join([])"),
        ("TextValue", "return [][0].join([])"),
        ("TextValue", "return ([][0] if True else [][1]).join([])"),
    ] {
        text_csv_valid(text, goal);
    }
    for text in [
        "__value = [][0]\nreturn join([], __value)",
        "__value = [][0]\nreturn __value.join([])",
    ] {
        assert_eq!(
            lowered(text, "TextValue").expect_err(text).rule,
            notation::Rule::ListType
        );
    }
    let source = "language: velme/0.3\n\ntype Money = Number where value >= 0\n\ngoal G(xs: List<Money>, c: Boolean) -> List<Money>:\n    plan: \"p\"\n";
    let program = program(source);
    let id = goal_id(&program, "G");
    let request = build_request(&program, id, source).expect("request");
    for text in [
        "return [][0] if c else []",
        "return [][:]",
        "return [xs[0]]",
        "return xs[:]",
    ] {
        let lowered = notation::lower(
            text,
            &request,
            &Request {
                program: &program,
                goal: id,
                calls: &[],
                origin: Origin::Candidate,
            },
        )
        .expect("lower");
        let body = serde_json::to_value(lowered.body).expect("body");
        validate_detailed(
            &request.assemble(&body).expect("assemble"),
            &Request {
                program: &program,
                goal: id,
                calls: &[],
                origin: Origin::Candidate,
            },
        )
        .expect("valid");
    }
}

#[test]
fn ac_synth_109_text_csv_hints_by_form() {
    for (text, hint) in [
        ("return float(text)", "parse_number(s)"),
        ("return int(text)", "parse_number(s)"),
        ("s = '1'\nreturn int(s)", "parse_number(s)"),
        ("return int(x)", "round(x, 0, \"down\")"),
        ("return Decimal(text)", "parse_number(s)"),
        ("return csv.reader(text)", "split_csv(line)"),
        ("return csv.DictReader(text)", "split_csv(line)"),
        ("return text.lstrip()", "s.strip()"),
        ("return text.rstrip()", "s.strip()"),
        ("return text.title()", "s.lower()"),
        ("return text.capitalize()", "s.lower()"),
        ("return text.casefold()", "s.lower()"),
        ("return text.find('a')", "p in s"),
        ("return text.index('a')", "p in s"),
        ("return text.zfill(2)", "not in Velme"),
        ("return text.rjust(2)", "not in Velme"),
        ("return format(x, '.2f')", "to_fixed(x, 2)"),
        ("return Decimal(x).quantize(2)", "half_even"),
        ("return text.split()", "s.split(\" \")"),
    ] {
        let (_, provider, _) = run("N", vec![json!({"body":text}), json!({"body":"return 1"})]);
        let requests = provider.requests();
        let detail = requests[1].attempts[0].diagnostics[0]
            .detail
            .as_deref()
            .unwrap_or_default();
        assert!(detail.contains(hint), "{text}: {detail}");
    }
}

#[test]
fn ac_synth_111_text_csv_fuzz_seeds_and_dictionary_replay() {
    let dictionary = read(&repo("fuzz/notation.dict"));
    for name in ["text_methods", "subscripts", "slices", "fstrings"] {
        let text = read(&repo(&format!("fuzz/corpus/notation/{name}")));
        assert!(!text.is_empty());
        assert_eq!(
            serde_json::to_value(body(&text, "N")).expect("first"),
            serde_json::to_value(body(&text, "N")).expect("second")
        );
    }
    for form in [".strip()", "[0]", "[1:]", "f\\\""] {
        assert!(dictionary.contains(form), "{form}");
    }
}

#[test]
fn f1b_date_names_follow_the_language() {
    let lower = |version: &str, text: &str| {
        let source = format!("language: velme/{version}\ngoal Probe() -> Number:\n    plan: \"Return a number.\"\n");
        let program = program(&source);
        let goal = goal_id(&program, "Probe");
        let request = build_request(&program, goal, &source).expect("request");
        notation::lower(
            text,
            &request,
            &Request {
                program: &program,
                goal,
                calls: &[],
                origin: Origin::Candidate,
            },
        )
    };
    let text = "def today() -> Number:\n    return 1\ndef weekday(x: Number) -> Number:\n    return x\nreturn weekday(today())";
    let legacy = lower("0.3", text).expect("legacy local functions");
    let body = serde_json::to_value(&legacy.body).expect("lowered body");
    assert_eq!(
        body["body"],
        json!({"kind":"apply","fn":"weekday","args":[{"kind":"apply","fn":"today","args":[]}]})
    );
    for name in ["date", "today", "weekday"] {
        for text in [
            format!("def {name}() -> Number:\n    return 1\nreturn 1"),
            format!("{name} = 1\nreturn {name}"),
        ] {
            lower("0.3", &text).expect("name available in 0.3");
            assert_eq!(lower("0.4", &text).expect_err("reserved").rule.id(), "notation-6");
        }
    }
    let call = "return weekday(day: 1)";
    let legacy = lower("0.3", call).expect_err("positional function arguments");
    let modern = lower("0.4", call).expect_err("positional builtin arguments");
    assert!(legacy.hint.expect("function hint").contains("function's"));
    assert!(modern.hint.expect("builtin hint").contains("positional"));
    let legacy = lower("0.3", "return today()").expect("unrecognized call");
    let modern = lower("0.4", "return today()").expect("effect call");
    assert!(matches!(legacy.body, Node::Builtin { name, .. } if name == "today"));
    assert!(matches!(modern.body, Node::Effect { op, .. } if op == "today"));
}

#[test]
fn finding_1_grammar_4_keeps_a_generic_list_untyped_in_velme_03() {
    let source = "language: velme/0.3\ngoal Probe() -> Boolean:\n    plan: \"Search the list.\"\n";
    let program = program(source);
    let goal = goal_id(&program, "Probe");
    let request = build_request(&program, goal, source).expect("request");
    let ir = Request {
        program: &program,
        goal,
        calls: &[],
        origin: Origin::Candidate,
    };
    let error = notation::lower("return contains([[1]], [])", &request, &ir).expect_err("untyped list");
    assert_eq!(error.rule.id(), "notation-11");
}

#[test]
fn finding_3_empty_sorted_identity_key_infers_numbers_without_an_expected_list() {
    for version in ["0.3", "0.4"] {
        let source =
            format!("language: velme/{version}\ngoal Probe() -> Boolean:\n    plan: \"Search the sorted list.\"\n");
        let program = program(&source);
        let goal = goal_id(&program, "Probe");
        let request = build_request(&program, goal, &source).expect("request");
        let ir = Request {
            program: &program,
            goal,
            calls: &[],
            origin: Origin::Candidate,
        };
        let lowered =
            notation::lower("return contains(sorted([], key=lambda item: item), 1)", &request, &ir).expect("lower");
        let body = serde_json::to_value(&lowered.body).expect("body");
        assert_eq!(
            body["args"][0]["list"],
            json!({"kind":"list","of":{"t":"Number"},"items":[]})
        );
        let assembled = request.assemble(&body).expect("assembly");
        validate_detailed(&assembled, &ir).expect("the inferred Number key validates");
    }
}

const DATE_SOURCE: &str = include_str!("notation/dates/goals.velme");

#[test]
fn ac_synth_118_date_fuzz_seeds_reach_the_lowerer() {
    let seed = read(&repo("fuzz/corpus/notation/accept_dates"));
    assert_eq!(seed, include_str!("notation/dates/forms.notation"));
    let program = program(DATE_SOURCE);
    let goal = goal_id(&program, "Forms");
    let request = build_request(&program, goal, DATE_SOURCE).expect("request");
    let ir = Request {
        program: &program,
        goal,
        calls: &[],
        origin: Origin::Candidate,
    };
    let accepted = notation::lower(&seed, &request, &ir).expect("accepted Date seed");
    let again = notation::lower(&seed, &request, &ir).expect("deterministic Date seed");
    assert_eq!(accepted.body, again.body);
    for (name, hint) in [("reject_date_pattern", "%Y"), ("reject_date_delta", "timedelta(days=")] {
        let seed = read(&repo(&format!("fuzz/corpus/notation/{name}")));
        let rejected = notation::lower(&seed, &request, &ir).expect_err(name);
        assert!(
            rejected.hint.as_deref().is_some_and(|found| found.contains(hint)),
            "{name}: {rejected:?}"
        );
    }
}

#[test]
fn ac_synth_112_date_forms_lower_to_canonical_ir() {
    assert_eq!(notation::GRAMMAR_VERSION, "7");
    let program = program(DATE_SOURCE);
    let id = goal_id(&program, "Forms");
    let request = build_request(&program, id, DATE_SOURCE).expect("request");
    let ir = Request {
        program: &program,
        goal: id,
        calls: &[],
        origin: Origin::Candidate,
    };
    let lowered = notation::lower(include_str!("notation/dates/forms.notation"), &request, &ir).expect("lower");
    let body = serde_json::to_value(&lowered.body).expect("body");
    let assembled = request.assemble(&body).expect("assembly");
    assert!(
        validate_detailed(&assembled, &ir).is_ok(),
        "{:?}",
        validate_detailed(&assembled, &ir).err()
    );
    let golden = include_str!("notation/dates/forms.json");
    assert_eq!(
        to_canonical_string(&json!([body["bind"], body["body"]])).expect("canonical"),
        to_canonical_string(&serde_json::from_str::<serde_json::Value>(golden).expect("golden")).expect("canonical"),
    );
}

const DAYS_ORDER_SOURCE: &str =
    "language: velme/0.4\n\ngoal Days() -> Number:\n    effects read\n    plan: \"Compare the dates.\"\n";

#[test]
fn gate_arch_f1_days_reports_the_left_operand_error_first() {
    use velme_test_support::differential::{compare, effect_backend};

    let program = program(DAYS_ORDER_SOURCE);
    let id = goal_id(&program, "Days");
    let request = build_request(&program, id, DAYS_ORDER_SOURCE).expect("request");
    let ir = Request {
        program: &program,
        goal: id,
        calls: &[],
        origin: Origin::Candidate,
    };
    let lowered = notation::lower("return (date(0, 1, 1) - date(2026, 13, 1)).days", &request, &ir).expect("lower");
    let assembled = request
        .assemble(&serde_json::to_value(lowered.body).expect("body"))
        .expect("assembly");
    let ir = validate_detailed(&assembled, &ir).expect("valid IR");
    let (result, _) = compare(&effect_backend(), &program, id, &ir, &[], Limits::SYSTEM).expect("backends agree");
    let error = result.expect_err("invalid left date");
    assert_eq!(error.code, velme_diagnostics::Code::ArithmeticError);
    assert!(
        error.message.contains("the year must be from 0001 to 9999"),
        "{error:?}"
    );
}

#[test]
fn gate_arch_f1_days_evaluates_effects_once_in_written_order() {
    use velme_test_support::differential::{RecordingEffects, compare, effect_backend, interpreted_effects};

    let program = program(DAYS_ORDER_SOURCE);
    let id = goal_id(&program, "Days");
    let request = build_request(&program, id, DAYS_ORDER_SOURCE).expect("request");
    let ir = Request {
        program: &program,
        goal: id,
        calls: &[],
        origin: Origin::Candidate,
    };
    let lower = |text: &str| {
        let lowered = notation::lower(text, &request, &ir).expect("lower");
        serde_json::to_value(lowered.body).expect("body")
    };
    let locals = "a = date(2026, 1, 2)\nb = date(2026, 1, 4)\n";
    assert_eq!(
        lower(&format!("{locals}return (b - a).days")),
        lower(&format!("{locals}return days_between(a, b)"))
    );
    assert_eq!(
        lower(&format!("{locals}return (1 - a).days")),
        lower(&format!("{locals}return days_between(a, 1)"))
    );
    let validate =
        |text: &str| validate_detailed(&request.assemble(&lower(text)).expect("assembly"), &ir).expect("valid IR");
    let left = "(date(2026, 1, 1) if read_text('left') is None else date(2026, 1, 4))";
    let right = "(date(2026, 1, 1) if read_text('right') is None else date(2026, 1, 2))";
    let effects_ir = validate(&format!("return ({left} - {right}).days"));
    let (result, _) =
        compare(&effect_backend(), &program, id, &effects_ir, &[], Limits::SYSTEM).expect("backends agree");
    assert_eq!(result.expect("difference"), RuntimeValue::Number(2_i64.into()));
    let handler = RecordingEffects::default();
    let (result, _) = interpreted_effects(&effects_ir, &handler);
    assert_eq!(result.expect("difference"), RuntimeValue::Number(2_i64.into()));
    assert_eq!(
        handler
            .log()
            .into_iter()
            .map(|(_, ordinal, op, args, _)| (ordinal, op, args))
            .collect::<Vec<_>>(),
        [
            (0, "read_text".into(), vec![RuntimeValue::text("left")]),
            (1, "read_text".into(), vec![RuntimeValue::text("right")]),
        ],
    );
}

#[test]
fn gate_arch_f2_isoformat_requires_a_resolved_date() {
    let program = program(DATE_SOURCE);
    for (goal, text, hint) in [
        ("Forms", "return s.isoformat()", "Use `str(s)` for Text or Number"),
        (
            "Forms",
            "return (n + w).isoformat()",
            "Use `str((n + w))` for Text or Number",
        ),
        ("Forms", "return True.isoformat()", "`.isoformat()` takes a Date"),
        ("NumberResult", "return o.isoformat()", "`.isoformat()` takes a Date"),
        ("Forms", "return missing.isoformat()", "`.isoformat()` takes a Date"),
    ] {
        let id = goal_id(&program, goal);
        let request = build_request(&program, id, DATE_SOURCE).expect("request");
        let ir = Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        };
        let diagnostic = notation::lower(text, &request, &ir).expect_err(text);
        assert_eq!(diagnostic.rule.id(), "notation-8", "{text}");
        assert_eq!(diagnostic.hint.as_deref(), Some(hint), "{text}");
    }

    let id = goal_id(&program, "Forms");
    let request = build_request(&program, id, DATE_SOURCE).expect("request");
    let ir = Request {
        program: &program,
        goal: id,
        calls: &[],
        origin: Origin::Candidate,
    };
    for (notation, canonical) in [
        ("return a.isoformat()", "return to_text(a)"),
        (
            "return (a + timedelta(days=n)).isoformat()",
            "return to_text(add_days(a, n))",
        ),
        (
            "def label(d: Date) -> Text:\n    return d.isoformat()\nreturn label(a)",
            "def label(d: Date) -> Text:\n    return to_text(d)\nreturn label(a)",
        ),
    ] {
        let actual = notation::lower(notation, &request, &ir).expect("Date");
        let expected = notation::lower(canonical, &request, &ir).expect("canonical");
        assert_eq!(actual.body, expected.body);
        let assembled = request
            .assemble(&serde_json::to_value(actual.body).expect("body"))
            .expect("assembly");
        validate_detailed(&assembled, &ir).expect("valid Date conversion");
    }
    let explicit_arg = notation::lower("return a.isoformat(1)", &request, &ir).expect_err("arguments");
    assert_eq!(explicit_arg.rule.id(), "notation-8");
}

#[test]
fn gate_arch_f3_strptime_version_and_local_name() {
    let legacy = "goal Parse(s: Text) -> Text:\n    plan: \"Return text.\"\n";
    for source in [legacy.to_owned(), format!("language: velme/0.3\n\n{legacy}")] {
        let program = program(&source);
        let id = goal_id(&program, "Parse");
        let request = build_request(&program, id, &source).expect("request");
        let ir = Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        };
        // gate_arch_f2: isoformat reaches the Date gate even for a legacy Text receiver.
        for text in ["return date.strptime(s, '%Y-%m-%d')", "return s.isoformat()"] {
            let error = notation::lower(text, &request, &ir).expect_err("requires Dates");
            assert_eq!(error.rule.id(), "notation-8");
            assert_eq!(
                error.hint.as_deref(),
                Some("Dates need `language: velme/0.4`; this goal is velme/0.3"),
            );
        }
        let generic = notation::lower("return s.strptime(s, '%Y-%m-%d')", &request, &ir).expect_err("unknown method");
        for text in [
            "date = s\nreturn date.strptime(s, '%Y-%m-%d')",
            "def date(value: Text) -> Text:\n    return value\nreturn date.strptime(s, '%Y-%m-%d')",
        ] {
            let local = notation::lower(text, &request, &ir).expect_err("local name");
            assert_eq!(local.rule, generic.rule);
            assert_eq!(local.hint, generic.hint);
        }
    }
    let source = "language: velme/0.4\n\ngoal Parse(s: Text) -> Date?:\n    plan: \"Parse a date.\"\n\ngoal Shadow(date: Date, s: Text) -> Date?:\n    plan: \"Use the date input.\"\n";
    let program = program(source);
    let id = goal_id(&program, "Parse");
    let request = build_request(&program, id, source).expect("request");
    let ir = Request {
        program: &program,
        goal: id,
        calls: &[],
        origin: Origin::Candidate,
    };
    let actual = notation::lower("return date.strptime(s, '%Y-%m-%d')", &request, &ir).expect("grammar 5");
    let expected = notation::lower("return parse_date(s, '%Y-%m-%d')", &request, &ir).expect("canonical");
    assert_eq!(actual.body, expected.body);
    let assembled = request
        .assemble(&serde_json::to_value(actual.body).expect("body"))
        .expect("assembly");
    validate_detailed(&assembled, &ir).expect("valid parse");
    for (text, hint) in [
        ("return date.strptime(s)", "unwrap_or(parse_date(s),"),
        ("return date.strptime(s, '%H')", "patterns take `%Y`"),
    ] {
        let error = notation::lower(text, &request, &ir).expect_err("invalid strptime");
        assert_eq!(error.rule.id(), "notation-8");
        assert!(
            error.hint.as_deref().is_some_and(|found| found.contains(hint)),
            "{error:?}"
        );
    }

    let id = goal_id(&program, "Shadow");
    let request = build_request(&program, id, source).expect("request");
    let ir = Request { goal: id, ..ir };
    let text = "return date.strptime(s, '%Y-%m-%d')";
    let shadowed = notation::lower(text, &request, &ir).expect_err("input shadows the namespace");
    let generic = notation::lower("return s.strptime(s, '%Y-%m-%d')", &request, &ir).expect_err("unknown method");
    assert_eq!(shadowed.rule, generic.rule);
    assert_eq!(shadowed.hint, generic.hint);
}

#[test]
fn ac_synth_113_date_ambiguities_keep_the_expected_precedence() {
    for (goal, text, rule, hint) in [
        (
            "NumberResult",
            "return timedelta(days=1)",
            "notation-8",
            "days_between(a, b)",
        ),
        (
            "NumberResult",
            "return d + timedelta(7)",
            "notation-8",
            "timedelta(days=7)",
        ),
        (
            "NumberResult",
            "return (d - timedelta(days=1)).days",
            "types-13",
            "Date has no field `days`",
        ),
        ("Shadow", "return date.today()", "notation-8", "items are found"),
        ("NumberResult", "return max(n, 2, 3)", "notation-10", "max(a, b)"),
        (
            "NumberResult",
            "return n + timedelta(days=1)",
            "types-15",
            "`add_days` takes a Date",
        ),
    ] {
        assert_date_rejection(goal, text, rule, hint);
    }
}

fn assert_date_rejection(goal: &str, text: &str, rule: &str, hint: &str) {
    let (_, provider, mut session) = run_source(
        DATE_SOURCE,
        goal,
        vec![json!({"body":text}), json!({"body":"return 1"})],
    );
    let requests = provider.requests();
    let diagnostic = &requests[1].attempts[0].diagnostics[0];
    assert_eq!(
        session.take_records()[0].cause.expect("cause").token(),
        rule,
        "{text}: {diagnostic:?}"
    );
    assert!(
        diagnostic.message.contains(hint) || diagnostic.detail.as_deref().is_some_and(|d| d.contains(hint)),
        "{text}: {diagnostic:?}",
    );
}

#[test]
fn ac_synth_114_date_hints_follow_the_form() {
    for (text, rule, hint) in [
        ("date.fromisoformat(s)", "notation-8", "unwrap_or(parse_date(s),"),
        ("datetime.fromisoformat(s)", "notation-8", "unwrap_or(parse_date(s),"),
        ("datetime.strptime(s)", "notation-8", "unwrap_or(parse_date(s),"),
        ("datetime.strptime(s, '%Y-%m-%d')", "notation-8", "add `.date()`"),
        ("datetime.now()", "notation-8", "`now_ms()` for the clock"),
        ("datetime.utcnow()", "notation-8", "`now_ms()` for the clock"),
        ("time.time()", "notation-8", "`now_ms()` for the clock"),
        ("d + timedelta(hours=1)", "notation-8", "no time of day"),
        ("d + timedelta(seconds=1)", "notation-8", "no time of day"),
        ("d.hour", "types-13", "no time of day"),
        ("d.minute", "types-13", "no time of day"),
        ("datetime(2026, 3, 20)", "notation-8", "no time of day"),
        ("d.isoweekday()", "notation-8", "weekday(d) + 1"),
        ("d.replace(day=1)", "notation-8", "date(d.year, d.month, 1)"),
        (
            "calendar.monthrange(2026, 3)",
            "notation-8",
            "end_of_month(date(y, m, 1)).day",
        ),
        ("relativedelta(day=31)", "notation-8", "end_of_month(d)"),
        ("relativedelta(b, a).years", "notation-8", "years_between(a, b)"),
        ("relativedelta(b, a).months", "notation-8", "months_between(a, b)"),
        ("d.strftime(s)", "notation-8", "patterns take"),
        ("d.strftime('%B')", "notation-8", "patterns take"),
        ("datetime.strptime(s, n).date()", "notation-8", "patterns take"),
        ("datetime.strptime(s, '%Y/%m/%B').date()", "notation-8", "patterns take"),
        ("f'{d:%H}'", "notation-8", "patterns take"),
        ("f'{n:%Y}'", "types-15", "`format_date` takes a Date"),
        // The validator's help reaches the retry (P6d2 fix 2).
        ("str(True)", "types-15", "pick the text with `if`"),
        ("add_days(s, 1)", "types-15", "write `date(2026, 3, 20)`"),
        // Every Date parameter, not four builtins (P6d2 fix 3), and a `Date?` is told to unwrap (fix 4).
        ("weekday(s)", "types-15", "write `date(2026, 3, 20)`"),
        ("days_between(s, d)", "types-15", "write `date(2026, 3, 20)`"),
        ("(b - s).days", "types-15", "write `date(2026, 3, 20)`"),
        (
            "parse_date(s, '%d/%m/%Y') + timedelta(days=30)",
            "types-15",
            "`unwrap_or` it first",
        ),
        // A delta written first is not a form (P6d2 fix 8).
        ("timedelta(days=7) + d", "notation-8", "write the date first"),
        ("timedelta(7)", "notation-8", "timedelta(days=7)"),
        ("b - a > timedelta(days=14)", "notation-8", "days_between(a, b) > 14"),
        (
            "parse_date('2026-03-20T10:00:00Z')",
            "notation-8",
            "parse_date(s.split(\"T\")[0])",
        ),
        ("b - a", "types-15", "(d1 - d2).days"),
        ("min(ds)", "types-2", "unwrap_or(min(xs),"),
        ("max(ds)", "types-2", "unwrap_or(min(xs),"),
    ] {
        assert_date_rejection("NumberResult", &format!("return {text}"), rule, hint);
    }
}

/// P6d2 fix 7: a local `def timedelta` or `relativedelta` is an ordinary call everywhere, after `+` and `-` too.
#[test]
fn p6d2_fix7_a_local_def_named_like_a_delta_is_a_call() {
    let legacy = "language: velme/0.3\n\ngoal Probe(x: Number) -> Number:\n    plan: \"p\"\n";
    let program_03 = program(legacy);
    let modern = program(DATE_SOURCE);
    let legacy_request = build_request(&program_03, goal_id(&program_03, "Probe"), legacy).expect("request");
    let modern_request = build_request(&modern, goal_id(&modern, "NumberResult"), DATE_SOURCE).expect("request");
    for (request, version, input) in [
        (&legacy_request, program_03.version(), "x"),
        (&modern_request, modern.version(), "n"),
    ] {
        for name in ["timedelta", "relativedelta"] {
            for operator in ["+", "-"] {
                let body =
                    format!("def {name}(k: Number) -> Number:\n    return k\nreturn {input} {operator} {name}(3)\n");
                let lowered = notation::lower_untyped(&body, request, version).expect(&body);
                let json = serde_json::to_string(&lowered.body).expect("body");
                assert!(
                    json.contains(r#""kind":"apply""#) && !json.contains("add_days"),
                    "{body}: {json}"
                );
            }
        }
    }
}

/// P6d2 fix 9: under velme/0.3 a Date hint never names a builtin the language lacks (D-248).
#[test]
fn p6d2_fix9_date_hints_are_gated_by_the_language() {
    let legacy = "language: velme/0.3\n\ngoal Probe(x: Number) -> Number:\n    plan: \"p\"\n";
    let program_03 = program(legacy);
    let request = build_request(&program_03, goal_id(&program_03, "Probe"), legacy).expect("request");
    for text in [
        "return datetime.now()",
        "return datetime.utcnow()",
        "return time.time()",
        "return datetime.fromisoformat(s)",
        "return datetime.strptime(s)",
        "return datetime.strptime(s, '%Y-%m-%d')",
        "return x.isoweekday()",
        "return x.replace(day=1)",
        "return calendar.monthrange(2026, 3)",
        "return relativedelta(day=31)",
        "return relativedelta(b, a).years",
        "return relativedelta(b, a).months",
        "return x - x > timedelta(days=14)",
    ] {
        let found = notation::lower_untyped(text, &request, program_03.version()).expect_err(text);
        let hint = found.hint.as_deref().unwrap_or_default();
        assert!(!hint.is_empty(), "{text}: {found:?}");
        for name in [
            "today(",
            "parse_date",
            "end_of_month",
            "weekday(",
            "date(",
            "years_between",
            "months_between",
            "days_between",
        ] {
            assert!(!hint.contains(name), "{text}: {hint}");
        }
    }
    let clock = notation::lower_untyped("return datetime.now()", &request, program_03.version()).expect_err("clock");
    assert!(
        clock.hint.as_deref().is_some_and(|h| h.contains("now_ms()")),
        "{clock:?}"
    );
    let needs = notation::lower_untyped("return calendar.monthrange(2026, 3)", &request, program_03.version())
        .expect_err("monthrange");
    assert!(
        needs.hint.as_deref().is_some_and(|h| h.contains("velme/0.4")),
        "{needs:?}"
    );
}

#[test]
fn ac_synth_114_date_names_and_annotations_follow_the_language() {
    let legacy = "language: velme/0.3\n\ngoal Probe(x: Number) -> Number:\n    plan: \"p\"\n";
    let program_03 = program(legacy);
    let modern = program(DATE_SOURCE);
    let legacy_request = build_request(&program_03, goal_id(&program_03, "Probe"), legacy).expect("request");
    let modern_request = build_request(&modern, goal_id(&modern, "NumberResult"), DATE_SOURCE).expect("request");
    for name in [
        "date",
        "parse_date",
        "format_date",
        "add_days",
        "add_months",
        "add_years",
        "days_between",
        "months_between",
        "years_between",
        "weekday",
        "end_of_month",
        "today",
    ] {
        for body in [
            format!("def {name}(value: Number) -> Number:\n    return value\nreturn {name}(1)"),
            format!("{name} = 1\nreturn {name}"),
        ] {
            let found = notation::lower_untyped(&body, &modern_request, modern.version()).expect_err(name);
            assert_eq!(found.rule.id(), "notation-6");
            notation::lower_untyped(&body, &legacy_request, program_03.version()).expect(name);
        }
    }
    for (version, types, name, field) in [
        ("0.3", "type Date:\n    custom: Number\n\n", "Date", "custom"),
        ("0.3", "type date:\n    custom: Number\n\n", "date", "custom"),
        ("0.4", "", "Date", "day"),
        ("0.4", "", "date", "day"),
    ] {
        let source = format!("language: velme/{version}\n\n{types}goal Probe(d: {name}) -> Number:\n    plan: \"p\"\n");
        // A lowercase annotation is a notation alias, while the source language calls the primitive Date.
        let source = if types.is_empty() {
            source.replace("d: date", "d: Date")
        } else {
            source
        };
        let program = program(&source);
        let id = goal_id(&program, "Probe");
        let request = build_request(&program, id, &source).expect("request");
        let ir = Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        };
        let text = format!("def f(xs: list[{name}]) -> Number:\n    v = [d]\n    return d.{field}\nreturn f([d])");
        let body = notation::lower(&text, &request, &ir).expect("lower").body;
        let assembled = request
            .assemble(&serde_json::to_value(body).expect("body"))
            .expect("assembly");
        assert!(
            validate_detailed(&assembled, &ir).is_ok(),
            "{source}: {:?}",
            validate_detailed(&assembled, &ir).err()
        );
    }
}

#[test]
fn ac_synth_143_json_api_calls_and_request() {
    for (name, expr, output, arity) in [
        ("json_items", "json_items(s)", "List<Text>?", 1),
        ("json_field", "json_field(s, k)", "Text?", 2),
        ("encode_json", r#"encode_json(s, "omit_nothing")"#, "Text", 2),
    ] {
        let source = format!("language: velme/0.6\ngoal G(s: Text, k: Text) -> {output}:\n    plan: \"Read JSON.\"\n");
        let p = program(&source);
        let goal = goal_id(&p, "G");
        let request = build_request(&p, goal, &source).expect("request");
        let sig = request.builtins.iter().find(|b| b.name == name).expect("catalog");
        if name == "encode_json" {
            assert_eq!(sig.signatures.len(), 2);
        }
        let lowered = notation::lower(
            &format!("return {expr}"),
            &request,
            &Request {
                program: &p,
                goal,
                calls: &[],
                origin: Origin::Candidate,
            },
        )
        .expect("lower");
        assert!(matches!(lowered.body,Node::Builtin{name:ref n,ref args} if n==name && args.len()==arity));
        // The request as each provider path reads it (R-SYNTH-92).
        for reply_format in [velme_synth::ReplyFormat::Notation, velme_synth::ReplyFormat::IrJson] {
            let options = velme_synth::SynthOptions {
                reply_format,
                ..Default::default()
            };
            let text = velme_synth::render_with(&request, &options.prompt())
                .expect("prompt")
                .first_turn();
            // Review finding P16d1 2: the line says both readers can give nothing, as `None`.
            for shown in [
                r#"encode_json(v, "omit_nothing")"#,
                "json_items(s)",
                "json_field(s,k)",
                "as JSON text, or None",
            ] {
                assert!(text.contains(shown), "{reply_format:?} {shown}: {text}");
            }
            if reply_format == velme_synth::ReplyFormat::IrJson {
                for row in [
                    "- encode_json: (T) -> Text | (T, Text) -> Text",
                    "- json_items: (Text) -> List<Text>?",
                    "- json_field: (Text, Text) -> Text?",
                ] {
                    assert_eq!(text.matches(row).count(), 1, "{row}: {text}");
                }
            }
        }
    }
}

/// Review finding P16d1 3: the 0.6 readers give inference their argument types, as the shared rows do (R-SYNTH-58).
#[test]
fn p16d1_review_3_the_json_readers_type_an_empty_list_item() {
    for (output, text) in [
        ("List<Text>?", "return json_items([][0])"),
        ("Text?", "return json_field([][0], k)"),
        ("Text?", "return json_field(k, [][0])"),
    ] {
        let source = format!("language: velme/0.6\ngoal G(k: Text) -> {output}:\n    plan: \"Read JSON.\"\n");
        let p = program(&source);
        let goal = goal_id(&p, "G");
        let request = build_request(&p, goal, &source).expect("request");
        let candidate = Request {
            program: &p,
            goal,
            calls: &[],
            origin: Origin::Candidate,
        };
        let lowered = notation::lower(text, &request, &candidate).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        let body = serde_json::to_value(lowered.body).expect("body");
        validate_detailed(&request.assemble(&body).expect("assemble"), &candidate)
            .unwrap_or_else(|e| panic!("{text}: {e:?}"));
    }
}
