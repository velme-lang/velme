//! The page is a test double. Nothing here contacts or enables a live provider.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use velme_ir::{Synthesis, contract_key, synthesis_key};
use velme_sema::LanguageVersion;
use velme_synth::{
    Anthropic, AnthropicConfig, AttemptDiagnostic, AttemptFeedback, ProviderError, SynthLimits, SynthOptions,
    SynthProvider, SynthRequest, build_request, goal_input_version, render_with,
};
use velme_web::provider_exchange::{
    BrowserProvider, Code as Status, Codec, Credential, Limits, ProviderExchange, Scope as Grant, Screened, Tuple,
};

use super::*;

#[derive(Debug, Default)]
struct Timer(AtomicU64);

impl Clock for Timer {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::Relaxed))
    }
}

impl Timer {
    fn advance(&self, seconds: u64) {
        self.0.fetch_add(seconds, Ordering::Relaxed);
    }
}

fn poll<F: Future + ?Sized>(future: &mut Pin<Box<F>>) -> Poll<F::Output> {
    future.as_mut().poll(&mut Context::from_waker(Waker::noop()))
}

fn handshake(worker: u64) -> Value {
    serde_json::json!({"tag": "bind", "protocol": PROTOCOL, "release": BUILD_ID, "worker": worker.to_string()})
}

fn exchange(worker: u64, clock: Arc<dyn Clock>) -> ProviderExchange {
    ProviderExchange::bind(BUILD_ID, handshake(worker).to_string().as_bytes(), clock).expect("bound port")
}

fn scope() -> Grant {
    Grant {
        tuple: Tuple::default(),
        revision: 1,
        key_generation: 1,
        options: SynthOptions::default(),
        ceiling: Limits::default(),
    }
}

fn authorize(port: &mut ProviderExchange, scope: &Grant) -> BrowserProvider {
    let shown = port.disclose(scope.clone()).expect("disclosure");
    assert_eq!(shown.target, scope.tuple.target());
    assert_eq!(shown.data, "plan, types, checks and examples");
    assert!(shown.charge_notice.contains("charge"));
    assert_eq!(shown.limits, scope.limits());
    let provider = port
        .authorize(shown.clone(), LanguageVersion::DEFAULT)
        .expect("gesture");
    assert!(port.authorize(shown, LanguageVersion::DEFAULT).is_err());
    provider
}

fn sample(source: &str) -> (SynthRequest, SynthLimits) {
    let program = program(source);
    let goal = goal_id(&program, "Add");
    let request = build_request(&program, goal, source).expect("request");
    (
        request,
        SynthLimits::new(contract_key(&program, goal).expect("contract")),
    )
}

const RESPONSE: &str = r#"{"stop_reason":"tool_use","content":[{"type":"tool_use","name":"write_goal","input":{"body":"return a + b"}}],"usage":{"input_tokens":101,"output_tokens":11,"cache_read_input_tokens":23,"cache_creation_input_tokens":17}}"#;

fn success() -> Screened {
    Screened::Success(RESPONSE.as_bytes().to_vec())
}

fn success_for(tuple: Tuple) -> Screened {
    match tuple.target().codec {
        Codec::Messages => success(),
        Codec::Responses => controller(
            r#"{"status":"completed","output":[{"type":"reasoning"},{"type":"message","content":[{"type":"output_text","text":"{\"body\":\"return a + b\"}"}]}],"usage":{"input_tokens":101,"output_tokens":11}}"#,
        ),
    }
}

// Exercise the production R-SYNTH-46 handoff. Once Child changes, the cached
// Parent returns a literal from its descendant's authored send fixture.
fn protected_candidate(fixture: &str, tuples: &[Tuple]) {
    use velme_runtime::{BuildInput, Mode, Options, build};
    use velme_synth::{ReplyFormat, RetryHistory, Scripted};

    const SOURCE: &str = r#"language: velme/0.5

goal Child(flag: Boolean) -> Boolean:
    effects send
    plan: "Start with true."
    examples:
        - Child(true) == true given:
            request("dst", "POST", "{}", "{}") == HttpResponse(status: 200, headers: [], body: "cached-stub-sentinel")

goal Parent() -> Text:
    effects send
    call:
        value = Child(false)
    plan: "Use the child value."
    examples:
        - Parent() == "expected"
"#;
    const SENTINEL: &str = "cached-stub-sentinel";
    let dir = copy("add", fixture);
    let options = SynthOptions {
        reply_format: ReplyFormat::IrJson,
        retry_history: RetryHistory::All,
        ..SynthOptions::default()
    };
    let run = |source: &str, replies: Vec<Value>| {
        let provider = Scripted::replies(replies.into_iter().map(|body| json!({"body": body}).to_string()));
        let report = build(
            &BuildInput {
                mode: Mode::Build,
                program: &program(source),
                source,
                project: &dir,
                file: "send.velme",
                backend: Some(&provider),
                options: options.clone(),
                run: Options::default(),
            },
            &mut || {},
        );
        assert_eq!(report.goals.len(), 2, "{report:?}");
        provider.requests()
    };
    let text = |value: &str| json!({"kind":"literal","type":{"t":"Text"},"value":value});
    run(
        SOURCE,
        vec![
            json!({"kind":"literal","type":{"t":"Boolean"},"value":true}),
            json!({"kind":"if","cond":{"kind":"local","name":"value"},"then":text("expected"),"else":text(SENTINEL)}),
        ],
    );
    let changed = SOURCE.replace("Start with true.", "Use the input.");
    let requests = run(
        &changed,
        vec![json!({"kind":"input","name":"flag"}), text("wrong"), text("expected")],
    );
    let [_, initial, retry] = requests.as_slice() else {
        panic!("expected child, parent and parent retry")
    };
    assert_eq!(initial.goal, "Parent");
    assert_eq!(initial.attempts.len(), 1);
    assert_eq!(retry.attempts.len(), 2);
    assert_eq!(initial.attempts[0].diagnostics[0].code, Code::ExampleFailed.as_str());
    let mut port = exchange(8, Arc::new(Fixed));
    for &tuple in tuples {
        let scope = Grant {
            tuple,
            options: options.clone(),
            ..scope()
        };
        let provider = authorize(&mut port, &scope);
        for (attempt, request) in [(0, initial), (1, retry)] {
            let mut limits = SynthLimits::new(Fingerprint::of_bytes(b"cached parent"));
            limits.attempt = attempt;
            let mut call = provider.complete(request, &limits);
            assert!(poll(&mut call).is_pending());
            let sent = port.dispatch(&scope).expect("parent request");
            let body = std::str::from_utf8(&sent.body).expect("JSON");
            assert!(
                !body.contains(SENTINEL),
                "protected cached candidate leaked on attempt {attempt}"
            );
            assert!(body.contains("Verification case 1 failed"));
            assert!(request.attempts[0].reply.is_empty());
            port.receive(sent.id, success_for(tuple));
            assert!(matches!(poll(&mut call), Poll::Ready(Ok(_))));
            if attempt == 1 {
                assert!(port.finish(sent.id.build, &scope));
            }
        }
    }
}

#[test]
fn anthropic_browser_codec_goldens() {
    protected_candidate("browser-codec", &[Tuple::Haiku, Tuple::Sonnet]);
    let (base, limits) = sample(&read(&repo("tests/fixtures/run/add/add.velme")));
    let mut port = exchange(7, Arc::new(Fixed));
    let mut hashes = Vec::new();
    for (tuple, model) in [(Tuple::Haiku, "claude-haiku-5-5"), (Tuple::Sonnet, "claude-sonnet-5-5")] {
        let scope = Grant { tuple, ..scope() };
        let provider = authorize(&mut port, &scope);
        let mut config = AnthropicConfig::new(model);
        config.options.max_output_tokens = Some(4096);
        let native = Anthropic::new(config);
        assert_eq!(provider.options().max_output_tokens, Some(4096));
        assert_eq!(provider.id(), "anthropic");
        assert_eq!(provider.model(), model);
        assert_eq!(provider.input_version(), native.input_version());
        let version = goal_input_version(provider.input_version(), &base.builtins_version);
        let key = synthesis_key(
            limits.synthesis_key,
            &Synthesis {
                input_version: &version,
                compiler_version: "0.4.0",
                provider: provider.id(),
                model: provider.model(),
            },
        )
        .expect("synthesis key");
        hashes.push(key.to_string());
        let mut request = base.clone();
        let mut limits = SynthLimits::new(key);
        for attempt in 0..=1 {
            limits.attempt = attempt;
            let mut call = provider.complete(&request, &limits);
            assert!(poll(&mut call).is_pending());
            let sent = port.dispatch(&scope).expect("request");
            let bytes = native.request_body(&request, &limits).expect("native");
            assert_eq!(&*sent.body, bytes.as_bytes());
            hashes.push(Fingerprint::of_bytes(&sent.body).to_string());
            let doc: Value = serde_json::from_str(&bytes).expect("body");
            let prompt = render_with(&request, &provider.options().prompt()).expect("recipe");
            let first = &doc["messages"][0]["content"];
            assert_eq!(first[0]["text"], prompt.prefix);
            assert_eq!(first[1]["text"], prompt.task);
            assert_eq!(first[0]["cache_control"]["type"], "ephemeral");
            assert_eq!(doc["model"], model);
            assert_eq!(doc["max_tokens"], 4096);
            assert_eq!(doc["system"], Anthropic::system_prompt());
            assert_eq!(doc["tool_choice"]["type"], "auto");
            assert!(doc.get("temperature").is_none());
            assert_eq!(doc["tools"][0]["name"], "write_goal");
            assert_eq!(doc["tools"][1]["name"], "ask_question");
            if attempt == 1 {
                assert_eq!(doc["messages"][1]["content"][0]["type"], "tool_use");
                assert_eq!(doc["messages"][2]["content"][0]["type"], "tool_result");
                assert_eq!(doc["messages"][2]["content"][0]["content"], prompt.retries[1].text);
            }
            port.receive(sent.id, success());
            let Poll::Ready(Ok(reply)) = poll(&mut call) else {
                panic!("decoded reply")
            };
            assert_eq!(reply.reply_json, r#"{"body":"return a + b"}"#);
            assert_eq!((reply.usage.input_tokens, reply.usage.output_tokens), (101, 11));
            assert_eq!(
                (reply.usage.cache_read_tokens, reply.usage.cache_write_tokens),
                (Some(23), Some(17))
            );
            assert_eq!(reply.meta.stop_reason.as_deref(), Some("tool_use"));
            drop(call);
            add_feedback(&mut request);
            if attempt == 1 {
                assert!(port.finish(sent.id.build, &scope));
            }
        }
    }
    // Synthesis key (including registry), initial body, retry body, in tuple order.
    assert_eq!(
        hashes,
        [
            "b3:21883f5c0b1072b8a9a931b7d40098387d36c988aebf5e281be75d08399ed351",
            "b3:770ed4132326783da0e9a6ede77827659dee1234b1face88f52b233c4f044467",
            "b3:c9b73b93dc4d4ec481bba0f6365c75d59dd9dc32993b797b4511aab8f6f6ce42",
            "b3:6cd14d132879fde14de3c01e2b3512840694e5c9c99a62b01f450861be1d9640",
            "b3:e3da4c0c72dafffa5c1b2fa2ab063103cbabffde721d6c63272480cee9211a70",
            "b3:a3f60709e72717e3f178b8fd2eefe67f8cf69ca5bd0ad81fcc725da7f521c2c7",
        ]
    );
}

const OPENAI: [(Tuple, &str); 2] = [(Tuple::Astra, "gpt-6.3-astra"), (Tuple::Sol, "gpt-6.1-sol")];

#[test]
fn openai_browser_codec_goldens() {
    protected_candidate("openai-browser-codec", &[Tuple::Astra, Tuple::Sol]);
    let (base, limits) = sample(&read(&repo("tests/fixtures/run/add/add.velme")));
    let mut hashes = Vec::new();
    for (tuple, model) in OPENAI {
        bounds(&base, &limits, tuple);
        streaming_overflow(&base, &limits, tuple);
        retries(&base, &limits, tuple);
        responses_errors(&base, &limits, tuple);
        let mut port = exchange(7, Arc::new(Fixed));
        let scope = Grant { tuple, ..scope() };
        let provider = authorize(&mut port, &scope);
        assert_eq!(provider.id(), "openai");
        assert_eq!(provider.model(), model);
        assert_eq!(provider.options().max_output_tokens, Some(4096));
        assert_eq!(
            provider.input_version(),
            "prompt-3:4185464a625a77e6b24c8ca91b77fc895dfd47a322acc80c8071d1d0800a40a4+b3:43fb12691ade62b4dad9366bab2a4698f6a52e0a72865de61eb99df415e39cdc+b3:38268f7517130262a8a7c44a614caf155f0a297bdeeaf6e1a7236c99f13adbe8+reply_format=notation@7"
        );
        let mut request = base.clone();
        let mut limits = SynthLimits::new(limits.synthesis_key);
        for attempt in 0..=1 {
            limits.attempt = attempt;
            let mut call = provider.complete(&request, &limits);
            assert!(poll(&mut call).is_pending());
            let sent = port.dispatch(&scope).expect("request");
            hashes.push(Fingerprint::of_bytes(&sent.body).to_string());
            let doc: Value = serde_json::from_slice(&sent.body).expect("request JSON");
            let prompt = render_with(&request, &provider.options().prompt()).expect("recipe");
            let mut input = vec![serde_json::json!({"role":"user","content":prompt.task})];
            if attempt == 1 {
                input.push(serde_json::json!({"role":"assistant","content":prompt.retries[0].text}));
                input.push(serde_json::json!({"role":"user","content":prompt.retries[1].text}));
            }
            assert_eq!(
                doc,
                serde_json::json!({"instructions":prompt.prefix,"input":input,"model":model,
                "max_output_tokens":4096,"store":false,"stream":false})
            );
            port.receive(sent.id, success_for(tuple));
            let Poll::Ready(Ok(reply)) = poll(&mut call) else {
                panic!("decoded Responses reply")
            };
            assert_eq!(reply.reply_json, r#"{"body":"return a + b"}"#);
            assert_eq!((reply.usage.input_tokens, reply.usage.output_tokens), (101, 11));
            drop(call);
            add_feedback(&mut request);
            if attempt == 1 {
                assert!(port.finish(sent.id.build, &scope));
            }
        }
        let mut lower = scope.clone();
        lower.options.max_output_tokens = Some(512);
        let smaller = authorize(&mut port, &lower);
        assert_ne!(provider.input_version(), smaller.input_version());
        let mut call = smaller.complete(&base, &limits);
        assert!(poll(&mut call).is_pending());
        let sent = port.dispatch(&lower).expect("lower cap");
        assert_eq!(
            serde_json::from_slice::<Value>(&sent.body).expect("body")["max_output_tokens"],
            512
        );
        port.invalidate();
    }
    // Initial and retry request bytes, in tuple order.
    assert_eq!(
        hashes,
        [
            "b3:d3dd4d809eeeb76de0c5b6cf35559a7423021e0de0c87c50f61d0c5ac3893e13",
            "b3:86a05d97879e06cb702030e296c187eb6ff675438e191714683deff59c99d54f",
            "b3:78bfa5bd53d1ffddc77dfa46c7bc55aeaa6ee41fe189b8c48a12623971409cc7",
            "b3:17f4807512c77cb7c472dcf9f7f3efc7fea18871625d15cf9a75931aab1a9989",
        ]
    );
}

fn responses_errors(request: &SynthRequest, limits: &SynthLimits, tuple: Tuple) {
    use velme_synth::MalformedReason;
    let scope = Grant { tuple, ..scope() };
    for (text, reason) in [
        ("invalid", MalformedReason::ResponseNotJson),
        (
            r#"{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}"#,
            MalformedReason::CutOff,
        ),
        (
            r#"{"status":"completed","output":[{"type":"message","content":[{"type":"refusal"}]}]}"#,
            MalformedReason::NoMessage,
        ),
        (r#"{"status":"completed","output":[]}"#, MalformedReason::NoMessage),
        (
            r#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"invalid"}]}]}"#,
            MalformedReason::ReplyNotJson,
        ),
        (
            r#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"[]"}]}]}"#,
            MalformedReason::ReplyNotObject,
        ),
    ] {
        let mut port = exchange(7, Arc::new(Fixed));
        let provider = authorize(&mut port, &scope);
        let mut call = provider.complete(request, limits);
        assert!(poll(&mut call).is_pending());
        let sent = port.dispatch(&scope).expect("request");
        port.receive(sent.id, Screened::Success(text.as_bytes().to_vec()));
        assert!(matches!(poll(&mut call),Poll::Ready(Err(ProviderError::Malformed(Some(why)))) if why == reason));
    }
    for status in [400, 401, 403, 404] {
        let mut port = exchange(7, Arc::new(Fixed));
        let provider = authorize(&mut port, &scope);
        let mut call = provider.complete(request, limits);
        assert!(poll(&mut call).is_pending());
        let sent = port.dispatch(&scope).expect("request");
        port.receive(
            sent.id,
            Screened::Http {
                status,
                retry_after: None,
            },
        );
        assert!(matches!(
            (status, poll(&mut call)),
            (400, Poll::Ready(Err(ProviderError::Rejected { .. })))
                | (401 | 403, Poll::Ready(Err(ProviderError::KeyRejected)))
                | (404, Poll::Ready(Err(ProviderError::NotConfigured)))
        ));
        assert!(port.dispatch(&scope).is_none());
    }
}

fn add_feedback(request: &mut SynthRequest) {
    request.attempts.push(AttemptFeedback {
        reply: r#"{"body":"return missing"}"#.into(),
        diagnostics: vec![AttemptDiagnostic {
            code: "VL0401".into(),
            message: "Unknown name.".into(),
            path: None,
            detail: None,
            at: None,
            quote: vec![],
        }],
    });
}

const KEY: &str = "sentinel-secret";

// Test double for the trusted page. The real page must screen before passing any bytes to Rust.
fn controller(text: &str) -> Screened {
    let decoded: Value = serde_json::from_str(text).expect("JSON");
    if text.contains(KEY) || decoded.to_string().contains(KEY) {
        Screened::CredentialEcho
    } else {
        Screened::Success(text.as_bytes().to_vec())
    }
}

#[test]
fn finding_1_malformed_provider_payload_permits_synthesis_retry() {
    let (request, mut limits) = sample(&read(&repo("tests/fixtures/run/add/add.velme")));
    let mut port = exchange(1, Arc::new(Fixed));
    let scope = scope();
    let provider = authorize(&mut port, &scope);
    let mut call = provider.complete(&request, &limits);
    assert!(poll(&mut call).is_pending());
    let first = port.dispatch(&scope).expect("initial attempt");
    let duplicate = br#"{"content":[{"type":"tool_use","name":"write_goal","input":{"body":"a","body":"b"}}]}"#;
    port.receive(first.id, Screened::Success(duplicate.to_vec()));
    assert!(matches!(
        poll(&mut call),
        Poll::Ready(Err(ProviderError::Malformed(Some(
            velme_synth::MalformedReason::ResponseNotJson
        ))))
    ));
    assert!(port.take_terminal().is_none());
    assert!(!port.finish(first.id.build, &scope));
    drop(call);
    limits.attempt = 1;
    let mut retry = provider.complete(&request, &limits);
    assert!(poll(&mut retry).is_pending());
    let next = port.dispatch(&scope).expect("synthesis retry");
    assert_eq!(next.id.stage, first.id.stage + 1);
    port.receive(next.id, success());
    assert!(matches!(poll(&mut retry), Poll::Ready(Ok(_))));
    assert!(port.finish(first.id.build, &scope));
}

#[test]
fn finding_2_stale_approval_preserves_current_disclosure() {
    let mut port = exchange(1, Arc::new(Fixed));
    let old = port.disclose(scope()).expect("old");
    let current = port.disclose(scope()).expect("current");
    assert_ne!(old.build, current.build);
    assert!(matches!(
        port.authorize(old, LanguageVersion::DEFAULT),
        Err(HostTag::StaleHandle)
    ));
    assert!(port.authorize(current.clone(), LanguageVersion::DEFAULT).is_ok());
    assert!(port.authorize(current, LanguageVersion::DEFAULT).is_err());
}

fn manifest() {
    assert_eq!(Tuple::default(), Tuple::Haiku);
    for (tuple, model) in OPENAI {
        let id = format!("openai-responses-{model}");
        assert_eq!(serde_json::to_value(tuple).expect("id"), id);
        assert_eq!(
            serde_json::from_value::<Tuple>(Value::String(id)).expect("tuple"),
            tuple
        );
        let target = tuple.target();
        assert_eq!(target.codec, Codec::Responses);
        assert_eq!(target.url, "https://api.openai.com/v1/responses");
        assert_eq!(target.headers, &[("content-type", "application/json")]);
        assert_eq!(target.credential, Credential::Bearer);
        assert!(
            serde_json::to_value(target)
                .expect("target")
                .get("credential")
                .is_none()
        );
    }
    for (tuple, id) in [
        (Tuple::Haiku, "anthropic-messages-haiku-5-5"),
        (Tuple::Sonnet, "anthropic-messages-sonnet-5-5"),
    ] {
        let target = tuple.target();
        assert_eq!(serde_json::to_value(tuple).expect("wire id"), id);
        assert_eq!(target.codec, Codec::Messages);
        assert_eq!(target.credential, Credential::ApiKey);
        assert_eq!(target.headers.len(), 3);
        let options = SynthOptions::default();
        let native = target.identity(&options, LanguageVersion::DEFAULT);
        let mut compatible = target;
        compatible.provider = "test-provider";
        let other = compatible.identity(&options, LanguageVersion::DEFAULT);
        assert_eq!(other.provider, "test-provider");
        assert_ne!(native.provider, other.provider);
        assert_eq!(native.model, other.model);
        assert_eq!(native.input_version, other.input_version);
    }
}

fn metadata(text: Result<String, HostTag>) -> Value {
    let text = text.expect("metadata");
    assert!(text.len() <= 4096);
    assert!(!text.contains(KEY) && !text.contains("credential"));
    serde_json::from_str(&text).expect("metadata object")
}

fn frame(port: &mut ProviderExchange, message: &Value, body: Vec<u8>) -> Option<BrowserProvider> {
    port.handle(message.to_string().as_bytes(), body, LanguageVersion::DEFAULT)
        .expect("bound controller frame")
}

#[test]
fn finding_f1_responses_wire_target_excludes_credential_policy() {
    let (request, limits) = sample(&read(&repo("tests/fixtures/run/add/add.velme")));
    for (tuple, model) in OPENAI {
        let mut port = exchange(1, Arc::new(Fixed));
        let scope = Grant { tuple, ..scope() };
        let shown = metadata(port.disclose(scope.clone()).expect("disclosure").metadata());
        let target = json!({"provider":"openai","url":"https://api.openai.com/v1/responses",
            "model":model,"codec":"responses","headers":[["content-type","application/json"]]});
        assert_eq!(shown["target"], target);
        assert_eq!(shown["tuple"], json!(tuple));
        let approval = json!({"tag":"approve", "build":shown["build"], "tuple":shown["tuple"],
            "revision":shown["revision"], "key_generation":shown["key_generation"]});
        let provider = frame(&mut port, &approval, vec![]).expect("approval");
        let mut call = provider.complete(&request, &limits);
        assert!(poll(&mut call).is_pending());
        let dispatch = metadata(port.dispatch(&scope).expect("dispatch").metadata());
        assert_eq!(dispatch["tag"], "dispatch");
        assert_eq!(dispatch["tuple"], shown["tuple"]);
        assert_eq!(dispatch["target"], target);
        for message in [shown, dispatch] {
            assert!(message.get("credential").is_none());
            assert!(!message.to_string().contains("Bearer"));
        }
    }
}

fn response_result(doc: Value) -> Result<velme_synth::Usage, ProviderError> {
    let (request, limits) = sample(&read(&repo("tests/fixtures/run/add/add.velme")));
    let mut port = exchange(1, Arc::new(Fixed));
    let scope = Grant {
        tuple: Tuple::Astra,
        ..scope()
    };
    let provider = authorize(&mut port, &scope);
    let mut call = provider.complete(&request, &limits);
    assert!(poll(&mut call).is_pending());
    let sent = port.dispatch(&scope).expect("dispatch");
    port.receive(sent.id, controller(&doc.to_string()));
    let Poll::Ready(result) = poll(&mut call) else {
        panic!("unexpected transport retry")
    };
    result.map(|reply| {
        assert_eq!(reply.reply_json, r#"{"body":"return a + b"}"#);
        reply.usage
    })
}

fn candidate_response() -> Value {
    let Screened::Success(bytes) = success_for(Tuple::Astra) else {
        panic!("candidate fixture")
    };
    serde_json::from_slice(&bytes).expect("response")
}

#[test]
fn finding_f3_unsuccessful_responses_never_yield_candidates() {
    use velme_synth::MalformedReason::{CutOff, NoMessage};
    for (status, reason, expected) in [
        ("failed", "error", NoMessage),
        ("cancelled", "cancelled", NoMessage),
        ("incomplete", "content_filter", NoMessage),
        ("incomplete", "max_output_tokens", CutOff),
        ("in_progress", "pending", NoMessage),
        ("unknown", "unknown", NoMessage),
        ("", "missing", NoMessage),
    ] {
        let mut doc = candidate_response();
        if status.is_empty() {
            doc.as_object_mut().expect("object").remove("status");
        } else {
            doc["status"] = json!(status);
        }
        doc["incomplete_details"] = json!({"reason":reason});
        assert!(
            matches!(response_result(doc), Err(ProviderError::Malformed(Some(why))) if why == expected),
            "{status}"
        );
    }
}

#[test]
fn finding_f4_commentary_is_not_part_of_the_final_answer() {
    let mut doc = candidate_response();
    doc["output"] = json!([
        {"type":"reasoning","content":[{"type":"output_text","text":"ignore"}]},
        {"type":"message","phase":"commentary","content":[{"type":"output_text","text":"working"}]},
        {"type":"message","phase":"final_answer","content":[
            {"type":"output_text","text":r#"{"body":"return "#},
            {"type":"output_text","text":r#"a + b"}"#}]}
    ]);
    response_result(doc).expect("ordered final answer");
}

#[test]
fn finding_f5_cached_input_is_not_counted_twice() {
    for (cached, input) in [(None, 101), (Some(0), 101), (Some(23), 78), (Some(120), 0)] {
        let mut doc = candidate_response();
        if let Some(count) = cached {
            doc["usage"]["input_tokens_details"] = json!({"cached_tokens":count});
        }
        let usage = response_result(doc).expect("completed");
        assert_eq!((usage.input_tokens, usage.output_tokens), (input, 11));
        assert_eq!((usage.cache_read_tokens, usage.cache_write_tokens), (cached, None));
    }
}

fn wire_contract(request: &SynthRequest, limits: &SynthLimits) {
    use serde_json::json;

    for (name, bad) in [
        ("protocol", json!("velme-web/2")),
        ("release", json!("another-build")),
        ("worker", json!(9007199254740993u64)),
        ("worker", json!("01")),
        ("worker", json!("18446744073709551616")),
        ("unexpected", json!(true)),
    ] {
        let mut bind = handshake(1);
        bind[name] = bad;
        assert!(matches!(
            ProviderExchange::bind(BUILD_ID, bind.to_string().as_bytes(), Arc::new(Fixed)),
            Err(HostTag::MalformedProtocol)
        ));
    }
    let mut bind = handshake(1).to_string();
    bind.push_str(&" ".repeat(4096 - bind.len()));
    assert!(ProviderExchange::bind(BUILD_ID, bind.as_bytes(), Arc::new(Fixed)).is_ok());
    bind.push(' ');
    assert!(matches!(
        ProviderExchange::bind(BUILD_ID, bind.as_bytes(), Arc::new(Fixed)),
        Err(HostTag::MalformedProtocol)
    ));

    let mut port = exchange(u64::MAX, Arc::new(Fixed));
    let mut scope = scope();
    scope.revision = (1 << 53) + 1;
    scope.key_generation = u64::MAX - 1;
    scope.ceiling.attempt = Duration::from_micros(1_234_999);
    scope.ceiling.build = Duration::from_micros(89_999_999);
    let shown = metadata(port.disclose(scope.clone()).expect("disclosure").metadata());
    assert_eq!(shown["tag"], "disclose");
    assert_eq!(shown["build"], json!(["18446744073709551615", "1"]));
    assert_eq!(shown["revision"], "9007199254740993");
    assert_eq!(shown["key_generation"], "18446744073709551614");
    assert_eq!(shown["attempt_ms"], 1234);
    assert_eq!(shown["build_ms"], 89999);
    assert_eq!(shown["attempts"], 6);
    assert_eq!(shown["max_calls_per_build"], scope.options.max_calls_per_build);
    let approval = json!({"tag":"approve", "build":shown["build"], "tuple":shown["tuple"],
        "revision":shown["revision"], "key_generation":shown["key_generation"]});
    let provider = frame(&mut port, &approval, vec![]).expect("approval");
    assert!(frame(&mut port, &approval, vec![]).is_none());
    let mut call = provider.complete(request, limits);
    assert!(poll(&mut call).is_pending());
    let sent = port.dispatch(&scope).expect("dispatch");
    let dispatch = metadata(sent.metadata());
    assert_eq!(dispatch["tag"], "dispatch");
    assert_eq!(dispatch["target"], shown["target"]);
    assert_eq!(dispatch["target"]["headers"], json!(sent.headers));
    assert_eq!(dispatch["target"]["codec"], "messages");
    assert_eq!(dispatch["method"], "POST");
    assert_eq!(dispatch["timeout_ms"], 1234);
    assert_eq!(dispatch["id"], json!([shown["build"], shown["revision"], 1, 1]));
    let reply = json!({"tag":"reply", "id":dispatch["id"], "outcome":{"kind":"success"}});
    assert!(frame(&mut port, &reply, RESPONSE.as_bytes().to_vec()).is_none());
    assert!(matches!(poll(&mut call), Poll::Ready(Ok(_))));
    assert!(port.finish(sent.id.build, &scope));

    let revoke = json!({"tag":"revoke", "build":shown["build"]});
    let provider = authorize(&mut port, &scope);
    let mut call = provider.complete(request, limits);
    assert!(poll(&mut call).is_pending());
    let sent = port.dispatch(&scope).expect("second build");
    assert!(frame(&mut port, &revoke, vec![]).is_none());
    assert!(port.admitted(&sent));
    let id = metadata(sent.metadata())["id"].clone();
    assert!(frame(&mut port, &json!({"tag":"revoke", "build":id[0]}), vec![]).is_none());
    let terminal = metadata(port.take_terminal().expect("revocation").metadata());
    assert_eq!(
        terminal,
        json!({"tag":"terminal", "build":id[0], "abort":id, "code":"cancelled"})
    );
    assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));

    for bad in [json!("unregistered"), json!(0)] {
        let shown = metadata(port.disclose(scope.clone()).expect("ticket").metadata());
        let mut changed = approval.clone();
        changed["build"] = shown["build"].clone();
        changed["tuple"] = bad;
        assert!(matches!(
            port.handle(changed.to_string().as_bytes(), vec![], LanguageVersion::DEFAULT),
            Err(HostTag::MalformedProtocol)
        ));
    }
    for (outcome, body) in [
        (json!({"kind":"other"}), vec![]),
        (json!({"kind":"success", "raw_error":"untrusted"}), vec![]),
        (json!({"kind":"http", "status":429,"retry_after_ms":30001}), vec![]),
        (json!({"kind":"reply_too_large"}), vec![0]),
    ] {
        let provider = authorize(&mut port, &scope);
        let mut call = provider.complete(request, limits);
        assert!(poll(&mut call).is_pending());
        let sent = port.dispatch(&scope).expect("active");
        let id = metadata(sent.metadata())["id"].clone();
        assert!(frame(&mut port, &json!({"tag":"reply", "id":id, "outcome":outcome}), body).is_none());
        assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));
        assert_eq!(port.take_terminal().expect("malformed").tag, HostTag::MalformedProtocol);
        assert!(port.take_terminal().is_none());
        assert!(!port.finish(sent.id.build, &scope));
    }
}

fn streaming_overflow(request: &SynthRequest, limits: &SynthLimits, tuple: Tuple) {
    let mut port = exchange(3, Arc::new(Fixed));
    for ceiling in [usize::MAX, 127] {
        let mut scope = Grant { tuple, ..scope() };
        scope.ceiling.reply_bytes = ceiling;
        let disclosure = port.disclose(scope.clone()).expect("limits");
        let shown = metadata(disclosure.metadata());
        assert_eq!(shown["reply_bytes"], ceiling.min(1024 * 1024));
        let provider = port.authorize(disclosure, LanguageVersion::DEFAULT).expect("approval");
        let mut call = provider.complete(request, limits);
        assert!(poll(&mut call).is_pending());
        let sent = port.dispatch(&scope).expect("fetch");
        let id = metadata(sent.metadata())["id"].clone();
        let overflow = serde_json::json!({"tag":"reply", "id":id, "outcome":{"kind":"reply_too_large"}});
        assert!(frame(&mut port, &overflow, vec![]).is_none());
        port.receive(sent.id, success_for(tuple));
        assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));
        assert_eq!(
            port.take_terminal().expect("stream stopped").tag,
            HostTag::BrowserResourceLimit
        );
        assert!(port.take_terminal().is_none());
        assert!(port.dispatch(&scope).is_none());
        assert!(!port.finish(sent.id.build, &scope));
    }
}

fn authority(request: &SynthRequest, limits: &SynthLimits) {
    let scope = scope();
    let mut port = exchange(9, Arc::new(Fixed));
    let mut changed = port.disclose(scope.clone()).expect("disclosure");
    changed.target.url = "https://other.invalid";
    assert!(port.authorize(changed, LanguageVersion::DEFAULT).is_err());
    for change in 0..5 {
        let provider = authorize(&mut port, &scope);
        let mut call = provider.complete(request, limits);
        assert!(poll(&mut call).is_pending());
        let mut current = scope.clone();
        match change {
            0 => current.revision += 1,
            1 => current.key_generation += 1,
            2 => current.tuple = Tuple::Sonnet,
            3 => current.ceiling.output_tokens -= 1,
            _ => port.invalidate(),
        }
        assert!(port.dispatch(&current).is_none());
        assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));
        assert_eq!(port.take_terminal().expect("revoked").tag, HostTag::Cancelled);
        assert_eq!(port.summaries().last().expect("aborted").attempts, 0);
    }
    let provider = authorize(&mut port, &scope);
    let mut call = provider.complete(request, limits);
    assert!(poll(&mut call).is_pending());
    let sent = port.dispatch(&scope).expect("first");
    assert_eq!(sent.id.build.worker, 9);
    assert_eq!((sent.id.revision, sent.id.stage, sent.id.attempt), (1, 1, 1));
    assert_eq!(sent.method, "POST");
    assert_eq!(sent.target.url, "https://api.anthropic.com/v1/messages");
    assert_eq!(
        sent.headers,
        [
            ("anthropic-version", "2023-06-01"),
            ("anthropic-dangerous-direct-browser-access", "true"),
            ("content-type", "application/json"),
        ]
    );
    assert!(!String::from_utf8_lossy(&sent.body).contains(KEY));
    assert!(port.admitted(&sent));
    for change in 0..7 {
        let mut bad = sent.clone();
        match change {
            0 => bad.headers = &[("x-api-key", "override")],
            1 => bad.target.url = "https://other.invalid",
            2 => bad.target.model = "override",
            3 => bad.method = "GET",
            4 => bad.headers = &sent.headers[..2],
            5 => bad.target.credential = Credential::Bearer,
            _ => bad.body = Arc::from(br#"{"max_tokens":8192,"model":"override"}"#.as_slice()),
        }
        assert!(!port.admitted(&bad));
    }
    assert!(port.dispatch(&scope).is_none());
    assert!(!port.finish(sent.id.build, &scope));
    let mut parallel = provider.complete(request, limits);
    assert!(matches!(poll(&mut parallel), Poll::Ready(Err(_))));
    let denied = *port.summaries().last().expect("refused call");
    assert_eq!((denied.code, denied.attempts), (Status::ProviderError, 0));
    for change in 0..4 {
        let mut stale = sent.id;
        match change {
            0 => stale.build.worker += 1,
            1 => stale.stage += 1,
            2 => stale.revision += 1,
            _ => stale.build.serial += 1,
        }
        port.receive(stale, success());
        assert!(poll(&mut call).is_pending());
    }
    port.invalidate();
    assert!(!port.admitted(&sent));
    assert_eq!(port.take_terminal().expect("abort").abort, Some(sent.id));
    port.receive(sent.id, Screened::Unavailable);
    assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));
    assert!(port.dispatch(&scope).is_none());
    assert!(!port.finish(sent.id.build, &scope));

    for bad in [
        controller(r#"{"body":"sentinel-secret"}"#),
        controller(r#"{"body":"sentinel\u002dsecret"}"#),
        Screened::Malformed,
        Screened::Http {
            status: 200,
            retry_after: None,
        },
    ] {
        let provider = authorize(&mut port, &scope);
        let mut call = provider.complete(request, limits);
        assert!(poll(&mut call).is_pending());
        let active = port.dispatch(&scope).expect("fresh authorization");
        port.receive(sent.id, success());
        assert!(poll(&mut call).is_pending());
        port.receive(active.id, bad);
        port.receive(active.id, success());
        assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));
        assert_eq!(port.take_terminal().expect("malformed").tag, HostTag::MalformedProtocol);
        assert!(port.take_terminal().is_none());
        assert!(!port.finish(active.id.build, &scope));
        assert!(!format!("{:?}", port.summaries()).contains(KEY));
    }
}

fn bounds(request: &SynthRequest, limits: &SynthLimits, tuple: Tuple) {
    let mut port = exchange(1, Arc::new(Fixed));
    let mut scope = Grant { tuple, ..scope() };
    scope.options.max_output_tokens = Some(9000);
    scope.ceiling.output_tokens = 10000;
    let mut padded = request.clone();
    let base = {
        let provider = authorize(&mut port, &scope);
        let mut call = provider.complete(request, limits);
        assert!(poll(&mut call).is_pending());
        let sent = port.dispatch(&scope).expect("base request");
        port.receive(sent.id, success_for(tuple));
        assert!(matches!(poll(&mut call), Poll::Ready(Ok(_))));
        assert!(port.finish(sent.id.build, &scope));
        sent.body.len()
    };
    padded.plan.push_str(&"a".repeat(256 * 1024 - base));
    for extra in [false, true] {
        let provider = authorize(&mut port, &scope);
        assert_eq!(provider.options().max_output_tokens, Some(4096));
        let mut call = provider.complete(&padded, limits);
        assert!(poll(&mut call).is_pending());
        let sent = port.dispatch(&scope).expect("inclusive body ceiling");
        assert_eq!(sent.body.len(), 256 * 1024);
        let Screened::Success(mut bytes) = success_for(tuple) else {
            panic!("success fixture")
        };
        bytes.resize(1024 * 1024 + usize::from(extra), b' ');
        port.receive(sent.id, Screened::Success(bytes));
        if extra {
            assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));
            assert_eq!(
                port.take_terminal().expect("oversized").tag,
                HostTag::BrowserResourceLimit
            );
        } else {
            assert!(matches!(poll(&mut call), Poll::Ready(Ok(_))));
            assert!(port.finish(sent.id.build, &scope));
            assert!(!port.finish(sent.id.build, &scope));
        }
    }
    padded.plan.push('a');
    let provider = authorize(&mut port, &scope);
    let mut call = provider.complete(&padded, limits);
    assert!(poll(&mut call).is_pending());
    assert!(port.dispatch(&scope).is_none());
    assert_eq!(
        port.take_terminal().expect("oversized").tag,
        HostTag::BrowserResourceLimit
    );
    assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));
    scope.options.max_output_tokens = Some(2000);
    scope.ceiling.output_tokens = 1234;
    scope.ceiling.request_bytes = 1;
    scope.ceiling.attempt = Duration::from_secs(3);
    let tighter = authorize(&mut port, &scope);
    assert_ne!(provider.input_version(), tighter.input_version());
    assert_eq!(tighter.options().max_output_tokens, Some(1234));
    // Recipe cap (P7p2b): identity uses min(configured, 4,096) = 2000; the lower user
    // ceiling (1234) applies to the request only.
    if tuple == Tuple::Haiku {
        let mut config = AnthropicConfig::new(tuple.target().model);
        config.options.max_output_tokens = Some(2000);
        assert_eq!(tighter.input_version(), Anthropic::new(config).input_version());
    }
    let mut call = tighter.complete(request, limits);
    assert!(poll(&mut call).is_pending());
    assert!(port.dispatch(&scope).is_none());
    assert_eq!(
        port.take_terminal().expect("user limit").tag,
        HostTag::BrowserResourceLimit
    );
    scope.ceiling.output_tokens = 3000;
    assert_eq!(scope.limits().output_tokens, 2000);
}

fn retries(request: &SynthRequest, limits: &SynthLimits, tuple: Tuple) {
    let timer = Arc::new(Timer::default());
    let mut port = exchange(1, timer.clone());
    let scope = Grant { tuple, ..scope() };
    let provider = authorize(&mut port, &scope);
    for stage in 1..=2 {
        let mut previous = None;
        let mut call = provider.complete(request, limits);
        assert!(poll(&mut call).is_pending());
        for attempt in 1..=3 {
            let sent = port.dispatch(&scope).expect("retry");
            assert_eq!(sent.id.stage, u32::from(stage));
            assert_eq!(sent.id.attempt, (stage - 1) * 3 + attempt);
            if let Some(late) = previous {
                port.receive(late, success_for(tuple));
                assert!(
                    poll(&mut call).is_pending(),
                    "late HTTP attempt completed the current stage"
                );
                assert!(port.admitted(&sent));
            }
            previous = Some(sent.id);
            if attempt == 3 {
                port.receive(sent.id, success_for(tuple));
                port.receive(sent.id, Screened::Malformed);
                assert!(matches!(poll(&mut call), Poll::Ready(Ok(_))));
            } else {
                let id = metadata(sent.metadata())["id"].clone();
                let outcome = if attempt == 1 {
                    serde_json::json!({"kind":"http", "status":503})
                } else {
                    serde_json::json!({"kind":"http", "status":429, "retry_after_ms":1500})
                };
                let message = serde_json::json!({"tag":"reply", "id":id, "outcome":outcome});
                assert!(frame(&mut port, &message, vec![]).is_none());
                assert!(poll(&mut call).is_pending());
                assert!(port.dispatch(&scope).is_none());
                if attempt == 2 {
                    assert_eq!(port.tick(), Some(timer.now() + Duration::from_millis(1500)));
                }
                timer.advance(u64::from(attempt));
                assert!(poll(&mut call).is_pending());
            }
        }
    }
    assert_eq!(port.summaries().len(), 2);
    assert!(
        port.summaries()
            .iter()
            .all(|s| s.attempts == 3 && s.elapsed == Duration::from_secs(3))
    );
    assert!(matches!(
        poll(&mut provider.complete(request, limits)),
        Poll::Ready(Err(_))
    ));
    assert!(port.dispatch(&scope).is_none());
    assert_eq!(
        port.take_terminal().expect("seventh").tag,
        HostTag::BrowserResourceLimit
    );

    for total in [false, true] {
        let provider = authorize(&mut port, &scope);
        if total {
            timer.advance(86);
        }
        let mut call = provider.complete(request, limits);
        assert!(poll(&mut call).is_pending());
        let sent = port.dispatch(&scope).expect("timed attempt");
        let seconds = if total { 4 } else { 20 };
        assert_eq!(sent.timeout, Duration::from_secs(seconds));
        timer.advance(seconds);
        port.receive(sent.id, success_for(tuple));
        assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));
        let terminal = port.take_terminal().expect("deadline");
        assert_eq!((terminal.tag, terminal.abort), (HostTag::WatchdogStop, Some(sent.id)));
        assert!(!port.finish(sent.id.build, &scope));
    }
    let provider = authorize(&mut port, &scope);
    let mut call = provider.complete(request, limits);
    assert!(poll(&mut call).is_pending());
    let sent = port.dispatch(&scope).expect("first");
    port.receive(
        sent.id,
        Screened::Http {
            status: 429,
            retry_after: Some(Duration::from_secs(100)),
        },
    );
    assert!(poll(&mut call).is_pending());
    assert_eq!(port.tick(), Some(timer.now() + Duration::from_secs(30)));
    port.invalidate();
    timer.advance(30);
    assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));
    assert!(port.dispatch(&scope).is_none());
    assert!(!port.finish(sent.id.build, &scope));
}

fn tightened_limits(request: &SynthRequest, limits: &SynthLimits) {
    let timer = Arc::new(Timer::default());
    let mut port = exchange(10, timer.clone());
    let mut scope = scope();
    scope.ceiling.attempts = 1;
    scope.ceiling.reply_bytes = RESPONSE.len() - 1;
    scope.ceiling.build = Duration::from_secs(8);
    scope.ceiling.attempt = Duration::from_secs(4);
    for (reply, configured, seconds) in [(Screened::Unavailable, None, 4), (success(), Some(3), 3)] {
        scope.options.timeout_secs = configured;
        let provider = authorize(&mut port, &scope);
        let mut call = provider.complete(request, limits);
        assert!(poll(&mut call).is_pending());
        assert_eq!(port.tick(), Some(timer.now() + Duration::from_secs(8)));
        let sent = port.dispatch(&scope).expect("tightened limits");
        assert_eq!(
            sent.timeout,
            Duration::from_secs(seconds),
            "effective per-attempt ceiling"
        );
        port.receive(sent.id, reply);
        assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));
        assert!(port.dispatch(&scope).is_none());
        assert_eq!(
            port.take_terminal().expect("user ceiling").tag,
            HostTag::BrowserResourceLimit
        );
        assert!(!port.finish(sent.id.build, &scope));
    }

    // Replacement after the reply was queued but before the future was polled.
    scope.ceiling.reply_bytes = RESPONSE.len();
    let provider = authorize(&mut port, &scope);
    let mut call = provider.complete(request, limits);
    assert!(poll(&mut call).is_pending());
    let sent = port.dispatch(&scope).expect("queued success");
    port.receive(sent.id, success());
    port.invalidate();
    assert!(matches!(poll(&mut call), Poll::Ready(Err(_))));
    assert!(!port.finish(sent.id.build, &scope));
    assert_eq!(port.take_terminal().expect("invalidated").abort, None);

    let provider = authorize(&mut port, &scope);
    let mut call = provider.complete(request, limits);
    assert!(poll(&mut call).is_pending());
    let sent = port.dispatch(&scope).expect("before edit");
    port.receive(sent.id, success());
    assert!(matches!(poll(&mut call), Poll::Ready(Ok(_))));
    scope.revision += 1;
    assert!(!port.finish(sent.id.build, &scope));
    assert_eq!(port.take_terminal().expect("edit").tag, HostTag::Cancelled);
}

fn summaries(request: &SynthRequest, limits: &SynthLimits) {
    let timer = Arc::new(Timer::default());
    let mut port = exchange(1, timer.clone());
    let scope = scope();
    for n in 0..34 {
        let provider = authorize(&mut port, &scope);
        let mut call = provider.complete(request, limits);
        assert!(poll(&mut call).is_pending());
        let sent = port.dispatch(&scope).expect("one per call");
        timer.advance(u64::from(n == 2));
        match n {
            0 => drop(call),
            1 => {
                port.receive(sent.id, Screened::Timeout);
                assert!(matches!(poll(&mut call), Poll::Ready(Err(ProviderError::Timeout))));
            }
            2 => {
                port.receive(
                    sent.id,
                    Screened::Http {
                        status: 401,
                        retry_after: None,
                    },
                );
                assert!(matches!(poll(&mut call), Poll::Ready(Err(ProviderError::KeyRejected))));
            }
            _ => {
                port.receive(sent.id, success());
                assert!(matches!(poll(&mut call), Poll::Ready(Ok(_))));
            }
        }
        assert_eq!(port.summaries().len(), (n + 1).min(32));
        if n < 3 {
            port.invalidate();
            assert!(port.take_terminal().is_some());
        } else {
            assert!(port.finish(sent.id.build, &scope));
        }
    }
    let ring = port.summaries();
    assert_eq!(ring[0].code, Status::ProviderError);
    assert_eq!(ring[0].elapsed, Duration::from_secs(1));
    assert!(
        ring[1..]
            .iter()
            .all(|summary| summary.code == Status::Ok && summary.attempts == 1)
    );
}

fn draft_line_allowed(file: &str, line: &str) -> bool {
    let allowed = [
        "domain_passes(",
        "source_contradictions(",
        "paste::MAX_REPLY;",
        "prompt::fenced;",
        "request::",
    ];
    let code = line.split("//").next().unwrap_or_default();
    !code.contains(if file == "mod.rs" { "super::" } else { "super::super" })
        && code
            .split("crate::")
            .skip(1)
            .all(|used| allowed.iter().any(|name| used.starts_with(name)))
}

#[test]
fn ac_web_19_draft_imports_stay_inside_the_module() {
    assert!(!draft_line_allowed("mod.rs", "use super::provider::X;"));
    assert!(!draft_line_allowed("mod.rs", "use crate::provider::X;"));
    assert!(draft_line_allowed("marks.rs", "use super::Y;"));
}

// The execution Worker runs the drafting module, so nothing in it may lead to a provider, a transport or a key.
fn drafting_is_text_only() {
    let sources = tree(&repo("crates/velme-synth/src/draft"));
    assert!(sources.contains_key("mod.rs"));
    for (file, bytes) in sources {
        for line in std::str::from_utf8(&bytes).expect("Rust source").lines() {
            assert!(
                draft_line_allowed(&file, line),
                "drafting reaches outside its text helpers in {file}: {line}"
            );
        }
    }
}

// The execution adapter and its helpers can use domain checks and the clock, but only
// the dedicated build module may reference the exchange or other synthesis APIs.
fn no_contact() {
    let sources = tree(&repo("crates/velme-web/src"));
    let root = std::str::from_utf8(&sources["lib.rs"]).expect("adapter source");
    assert!(root.contains("pub struct Adapter") && root.contains("pub mod provider_exchange;"));
    assert!(sources.contains_key("provider_exchange.rs"));
    for (file, bytes) in sources {
        if !file.ends_with(".rs") || file == "provider_exchange.rs" || file.starts_with("provider_exchange/") {
            continue;
        }
        for line in std::str::from_utf8(&bytes).expect("Rust source").lines() {
            if file == "lib.rs" && line.trim() == "pub mod provider_exchange;" {
                continue;
            }
            // Drafting is text in, text out (R-WEB-19); `drafting_is_text_only` holds what it may use.
            if file == "draft.rs" && line == "use velme_synth::draft::{" {
                continue;
            }
            let code = line
                .split("//")
                .next()
                .unwrap_or_default()
                .replace("velme_synth::domain_passes(", "")
                .replace("velme_synth::source_contradictions(", "")
                .replace("velme_synth::WallClock ", "");
            assert!(
                !code.contains("provider_exchange") && !code.contains("velme_synth"),
                "execution code reaches provider authority in {file}: {line}"
            );
        }
    }
    let mut adapter = Adapter::new(Arc::new(Fixed), BUILD_ID);
    let files = Files::new(&repo("tests/fixtures/run/add"), ADD);
    let artifacts = files.artifacts();
    let project = files.project(ADD, &artifacts);
    assert_codes(request(&mut adapter, 1, Operation::Check(project)), &[]);
    let handle = loaded(request(
        &mut adapter,
        1,
        Operation::LoadLocked {
            project,
            goal: "Add",
            purpose: HandlePurpose::Run,
        },
    ));
    let input = br#"{"a":2,"b":3}"#;
    assert_codes(
        request(
            &mut adapter,
            1,
            Operation::Run {
                handle: &handle,
                input: Some(input),
                options: RunOptions::default(),
            },
        ),
        &[],
    );
    let handle = preview_root(&mut adapter, project, "Add");
    let ticket = displayed(request(&mut adapter, 1, inspect(&handle, input, Scope::default(), &[])));
    assert_codes(request(&mut adapter, 1, Operation::Accept(ticket)), &[]);
}

#[test]
fn browser_provider_exchange_contract() {
    let (request, limits) = sample(&read(&repo("tests/fixtures/run/add/add.velme")));
    manifest();
    wire_contract(&request, &limits);
    streaming_overflow(&request, &limits, Tuple::Haiku);
    authority(&request, &limits);
    bounds(&request, &limits, Tuple::Haiku);
    retries(&request, &limits, Tuple::Haiku);
    tightened_limits(&request, &limits);
    summaries(&request, &limits);
    no_contact();
    drafting_is_text_only();
}
