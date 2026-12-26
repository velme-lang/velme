//! Stub identities, whole requests and bounded learner prompts (D-203).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use serde_json::json;
use velme_ir::{Fingerprint, contract_key};
use velme_synth::{Given, Verdict, build_request, goal_inputs, render, verify};
use velme_test_support::{LeafRunner, goal_id, program, valid_ir, wired_goal};

fn source(result: &str) -> String {
    format!(
        "language: velme/0.3\n\ngoal Read(p: Text) -> Text?:\n    effects read\n    plan: \"Return nothing.\"\n    examples:\n        - Read(\"x\") == nothing given:\n            read_text(\"x\") == {result}\n        - Read(\"plain\") == nothing\n"
    )
}

#[test]
fn ac_art_20_stub_keys_and_input_set_have_canonical_identities() {
    let src = source("nothing");
    let p = program(&src);
    let id = goal_id(&p, "Read");
    let key = contract_key(&p, id).expect("key");
    let changed = program(&source("\"changed\""));
    assert_ne!(key, contract_key(&changed, goal_id(&changed, "Read")).expect("key"));
    let normalized = program(&source("\"\\u{78}\""));
    let literal = program(&source("\"x\""));
    assert_eq!(
        contract_key(&normalized, goal_id(&normalized, "Read")).expect("key"),
        contract_key(&literal, goal_id(&literal, "Read")).expect("key")
    );
    let inputs = goal_inputs(&p, id, &src, key).expect("inputs");
    assert_eq!(
        inputs.inputs[0].json,
        r#"{"given":[{"args":["x"],"op":"read_text","result":null}],"inputs":{"p":"x"}}"#
    );
    assert_eq!(inputs.inputs[1].json, r#"{"p":"plain"}"#);
    assert!(
        inputs.inputs[2..]
            .iter()
            .all(|i| !i.json.contains("given") && i.args != inputs.inputs[0].args)
    );
    let mut ir = serde_json::to_value(wired_goal(&p, id).expect("shell")).expect("json");
    ir["body"] = json!({"kind":"literal","type":{"t":"Nothing"},"value":null});
    let ir = valid_ir(&p, &ir.to_string());
    let Verdict::Accepted(verified) = verify(&p, id, &src, &inputs, &ir, &LeafRunner::new()) else {
        panic!("must verify")
    };
    assert_eq!(
        verified.input_set,
        Fingerprint::of(&inputs.inputs.iter().map(|i| i.json.clone()).collect::<Vec<_>>()).expect("hash")
    );
    // The key with a stub is frozen independently of layout and Text escape spelling.
    assert_eq!(
        key.to_string(),
        "b3:dce49d744e8b97461bc1fe160b2f7251abbdcd34121e87d7c659fd56fc292693"
    );
}

#[test]
fn ac_synth_82_whole_stubs_are_external_and_only_bounded_stubs_enter_the_prompt() {
    let value = "é".repeat(1024);
    let src = source(&velme_builtins::effect::text_literal(&value));
    let p = program(&src);
    let mut request = build_request(&p, goal_id(&p, "Read"), &src).expect("request");
    assert_eq!(request.examples[0].source, "Read(\"x\") == nothing");
    assert_eq!(request.examples[0].given[0].result, value);
    let external = serde_json::to_value(&request).expect("external");
    assert_eq!(external["examples"][0]["given"][0]["result"], value);
    let id = goal_id(&p, "Read");
    let inputs = goal_inputs(&p, id, &src, contract_key(&p, id).expect("key")).expect("inputs");
    let mut ir = serde_json::to_value(wired_goal(&p, id).expect("shell")).expect("json");
    ir["body"] = json!({"kind":"literal","type":{"t":"Nothing"},"value":null});
    let candidate = valid_ir(&p, &ir.to_string());
    let Verdict::Rejected(failure) = verify(&p, id, &src, &inputs, &candidate, &Missing) else {
        panic!("missing answer")
    };
    let retry = serde_json::to_string(&failure.diagnostics).expect("feedback");
    assert!(!retry.contains(&value), "whole identity must not bypass the prompt cap");
    assert!(retry.contains("…"));
    let text = render(&request).expect("prompt").task;
    assert!(!text.contains(&value));
    assert!(text.contains(&format!("read_text(\"x\") == \"{}…", "é".repeat(511))));
    // Exactly 1024 bytes of canonical JSON is not cut.
    request.examples[0].given[0].result = json!("a".repeat(1022));
    let text = render(&request).expect("prompt").task;
    assert!(text.contains(&format!("== \"{}\"", "a".repeat(1022))));
    assert!(!text.contains("more given"));
    request.examples[0].given = (0..20)
        .map(|i| Given {
            op: "read_text".into(),
            args: vec![json!(i.to_string())],
            result: json!(null),
        })
        .collect();
    let text = render(&request).expect("prompt").task;
    assert!(text.contains("… and 4 more given"));
    assert!(!text.contains("read_text(\"16\")"));
    request.examples[0]
        .given
        .iter_mut()
        .for_each(|s| s.result = json!("x".repeat(2048)));
    let text = render(&request).expect("prompt").task;
    assert!(text.contains("… and 17 more given"));
    // A long argument is never cut to squeeze it into the display budget.
    request.examples[0].given = vec![Given {
        op: "read_text".into(),
        args: vec![json!("x".repeat(4096))],
        result: json!(null),
    }];
    let text = render(&request).expect("prompt").task;
    assert!(text.contains("… and 1 more given"));
    send_catalog_and_private_givens_are_goal_scoped();
}

struct Offered {
    script: velme_synth::Scripted,
    effects: bool,
}
#[async_trait::async_trait]
impl velme_synth::SynthProvider for Offered {
    fn id(&self) -> &str {
        "external"
    }
    fn model(&self) -> &str {
        "backend@1"
    }
    fn input_version(&self) -> &str {
        "0.2"
    }
    fn effects(&self) -> bool {
        self.effects
    }
    async fn complete(
        &self,
        request: &velme_synth::SynthRequest,
        limits: &velme_synth::SynthLimits,
    ) -> Result<velme_synth::SynthReply, velme_synth::ProviderError> {
        velme_synth::SynthProvider::complete(&self.script, request, limits).await
    }
}

// AC-SYNTH-83: the external describe Boolean is tested in external::tests; pure byte identity is pinned by the
// existing leaf/composite request snapshots and the omission assertions here.
#[test]
fn ac_synth_83_effects_require_the_flag_and_pure_requests_omit_all_effect_members() {
    use velme_synth::{Outcome, Session, SynthOptions, Task, synthesize};
    let src = source("nothing")
        .replace("effects read", "effects fetch")
        .replace("read_text(", "fetch_text(");
    let p = program(&src);
    let goal = goal_id(&p, "Read");
    let request = serde_json::to_value(
        build_request(&p, goal, &src)
            .expect("request")
            .for_external(velme_synth::ReplyFormat::Notation, p.version()),
    )
    .expect("json");
    assert_eq!(request["effects"], json!(["fetch"]));
    assert_eq!(request["effect_operations"][0]["name"], "fetch");
    assert_eq!(request["examples"][0]["given"][0]["result"], json!(null));
    let task = Task {
        program: &p,
        goal,
        source: &src,
        contract_key: contract_key(&p, goal).expect("key"),
        synthesis_key: Fingerprint::of_bytes(b"effects"),
        feedback: vec![],
    };
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    for flag in [false, true] {
        let provider = Offered {
            effects: flag,
            script: velme_synth::Scripted::replies([
                json!({"body":{"kind":"literal","type":{"t":"Nothing"},"value":null}}).to_string(),
            ]),
        };
        let mut session = Session::new(SynthOptions {
            reply_format: velme_synth::ReplyFormat::IrJson,
            ..SynthOptions::default()
        });
        let outcome = runtime.block_on(synthesize(&mut session, &provider, &task, &LeafRunner::new()));
        if flag {
            assert!(matches!(outcome, Outcome::Built(_)), "{outcome:#?}");
            assert_eq!(provider.script.calls(), 1);
        } else {
            assert!(
                matches!(outcome,Outcome::Failed(ref failure) if failure.diagnostic.code == velme_diagnostics::Code::BackendFailed && failure.diagnostic.message.contains("goals with effects")),
                "{outcome:#?}"
            );
            assert_eq!(provider.script.calls(), 0);
        }
    }
    let pure = src
        .replace("    effects fetch\n", "")
        .replace(" given:\n            fetch_text(\"x\") == nothing", "");
    let p = program(&pure);
    let plain = serde_json::to_value(
        build_request(&p, goal_id(&p, "Read"), &pure)
            .expect("request")
            .for_external(velme_synth::ReplyFormat::Notation, p.version()),
    )
    .expect("json");
    assert!(plain.get("effects").is_none() && plain.get("effect_operations").is_none());
    assert!(
        plain["examples"]
            .as_array()
            .expect("examples")
            .iter()
            .all(|e| e.get("given").is_none())
    );
    send_catalog_and_private_givens_are_goal_scoped();
}

struct Missing;
impl velme_synth::ChildRunner for Missing {
    fn run(
        &self,
        _: &velme_ir::ValidIr,
        _: Vec<velme_builtins::Value>,
        _: &velme_synth::VerificationEffects,
    ) -> Result<velme_check::Invocation, Vec<velme_diagnostics::Diagnostic>> {
        Err(vec![
            velme_builtins::execution::Failure::from(velme_builtins::execution::Error::EffectNotGiven {
                call: "read_text(\"other\")".into(),
            })
            .diagnostic("Read", Default::default()),
        ])
    }
    fn admit(&self, _: &[velme_synth::TestInput]) -> Result<(), velme_diagnostics::Diagnostic> {
        Ok(())
    }
}

#[test]
fn ac_ir_43_send_body_and_prompt_reach_http_response_types() {
    let source = "language: velme/0.5
goal Send() -> Text:
    effects send
    plan: \"Return the response body.\"
    examples:
        - Send() == \"fixture body\" given:
            request(\"test\", \"POST\", \"{}\", \"{}\") == HttpResponse(status: 201, headers: [], body: \"fixture body\")
";
    let program = program(source);
    let goal = goal_id(&program, "Send");
    let request = build_request(&program, goal, source).expect("request");
    assert_eq!(request.ir_version, "0.4");
    assert_eq!(request.builtins_version, "0.5");
    let args = ["test", "POST", "{}", "{}"].map(|text| json!({"kind":"literal","type":{"t":"Text"},"value":text}));
    let effect = json!({"kind":"effect","op":"request","args":args});
    let mut shell = serde_json::to_value(wired_goal(&program, goal).expect("shell")).expect("json");
    shell["body"] = json!({"kind":"field","of": effect,"field":"body"});
    let ir = valid_ir(&program, &shell.to_string());
    for name in ["HttpResponse", "HttpHeader"] {
        assert!(ir.goal().types.contains_key(name), "{name}");
        assert!(render(&request).expect("prompt").first_turn().contains(name), "{name}");
    }
}

fn send_catalog_and_private_givens_are_goal_scoped() {
    let source = "language: velme/0.5
goal Plain() -> Text:
    plan: \"Return text.\"
goal Parent() -> Text:
    effects send
    call:
        text = Plain()
    plan: \"Return text.\"
    examples:
        - Parent() == \"yes\" given:
            notify(\"test\", \"{}\", \"PRIVATE-FIXTURE\") == true
";
    let program = program(source);
    let plain = build_request(&program, goal_id(&program, "Plain"), source).expect("plain request");
    assert_eq!(plain.builtins_version, "0.4");
    assert!(plain.effect_operations.is_empty());
    let send = build_request(&program, goal_id(&program, "Parent"), source).expect("send request");
    assert_eq!(send.builtins_version, "0.5");
    assert_eq!(
        send.effect_operations
            .iter()
            .map(|op| op.name.as_str())
            .collect::<Vec<_>>(),
        ["post_json", "notify", "put_json", "patch_json", "delete", "request"]
    );
    assert!(send.examples[0].given.is_empty());
    assert!(
        !serde_json::to_string(&send)
            .expect("serialize request")
            .contains("PRIVATE-FIXTURE")
    );
    let external = send
        .clone()
        .for_external(velme_synth::ReplyFormat::Notation, program.version());
    assert!(
        !serde_json::to_string(&external)
            .expect("external")
            .contains("PRIVATE-FIXTURE")
    );
    assert!(!render(&send).expect("prompt").first_turn().contains("PRIVATE-FIXTURE"));
    assert!(!render(&plain).expect("prompt").first_turn().contains("post_json"));
    // Captured on pre-slice 207d5df for the standalone velme/0.4 Plain goal; the prompt's again with the revised grammar-6 reference.
    assert_eq!(
        blake3::hash(&serde_json::to_vec(&plain).expect("plain"))
            .to_hex()
            .as_str(),
        "cb32f813627846cefcd766485d54f36a44546a7bd6e59d1d3b175996ced09d99"
    );
    let prompt = render(&plain).expect("plain prompt");
    assert_eq!(
        blake3::hash(prompt.first_turn().as_bytes()).to_hex().as_str(),
        "80355f1abb29d874daddf0f29cb7c4295176e9d16d7bdb2c8b009c3e95c5ae4d"
    );
    let send_prompt = render(&send).expect("send prompt");
    assert_ne!(send_prompt.first_turn(), prompt.first_turn());
}
