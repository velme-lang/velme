//! A composite's conditional blocks and `for` lines in synthesis (`compiler/22` R-SYNTH-61, D-190): the prompt's
//! Locals render a block as its condition lines with each arm's bindings beneath and a `for` line with its `for`, the
//! external request carries them as `gates` and `LocalBinding.for`, and a backend whose `describe` lacks
//! `"call_forms": true` is never sent a goal that has one.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use velme_diagnostics::Code;
use velme_ir::{ReservedKeys, Type, contract_key, to_canonical_string};
use velme_synth::{
    External, ExternalConfig, ExternalUrl, GateForm, Outcome, PromptOptions, ProviderError, Recorder, Replay,
    ReplayIdentity, ReplyFormat, Session, SynthBackend, SynthOptions, SynthRequest, Task, build_request,
    read_replay_identity, render_with, reply_schema, request_schema, synthesize,
};
use velme_test_support::backend::{Config, Server};
use velme_test_support::{LeafRunner, RecordingSleeper, goal_id, program};

const SOURCE: &str = "language: velme/0.3

goal Subtotal(n: Number) -> Number:
    plan: \"Return n.\"

goal BigGift(total: Number) -> Number:
    plan: \"Return a big gift.\"

goal SmallGift(total: Number) -> Number:
    plan: \"Return a small gift.\"

goal Wrap(gift: Number) -> Number:
    plan: \"Return the gift.\"

goal Pick(n: Number, xs: List<Number>) -> Number:
    call:
        total = Subtotal(n)
        when every x in xs has x > 0:
            gift = BigGift(total)
        otherwise:
            gift = SmallGift(total)
        wrapped = Wrap(gift)
    plan: \"Return the wrapped gift.\"

goal Checkout(n: Number) -> Number?:
    call:
        total = Subtotal(n)
        choose:
            when total > 500:
                gift = BigGift(total)
            when total > 100:
                gift = SmallGift(total)
    plan: \"Return the gift.\"

goal Twice(n: Number) -> Number:
    call:
        when n > 0:
            a = BigGift(n)
        otherwise:
            a = SmallGift(n)
        when a > 5:
            b = BigGift(a)
        otherwise:
            b = SmallGift(a)
        total = Subtotal(b)
    plan: \"Return the total.\"

goal Labelled(n: Number, label: Text) -> Number:
    call:
        when (label != \"a  b#c\"   # not the default
              and   n > 0):
            gift = BigGift(n)
        otherwise:
            gift = SmallGift(n)
    plan: \"Return the gift.\"

goal Plain(n: Number) -> Number:
    call:
        total = Subtotal(n)
    plan: \"Return the total.\"

type Report:
    city: Text

goal CityReport(name: Text) -> Report:
    plan: \"Describe the city.\"

goal Reports(cities: List<Text>) -> List<Report>:
    call:
        reports = for c in cities: CityReport(c)
    plan: \"Keep the reports.\"

goal ArmLoop(n: Number, cities: List<Text>) -> Number:
    call:
        total = Subtotal(n)
        when n > 0:
            reports = for c in cities: CityReport(c)
    plan: \"Return the total.\"
";

fn request(goal: &str) -> SynthRequest {
    let program = program(SOURCE);
    build_request(&program, goal_id(&program, goal), SOURCE).expect("a request")
}

/// The Locals section of `goal`'s prompt.
fn locals(goal: &str) -> String {
    let options = PromptOptions {
        reply_format: ReplyFormat::IrJson,
        ..PromptOptions::default()
    };
    let prompt = render_with(&request(goal), &options).expect("rendered").first_turn();
    let (_, after) = prompt
        .split_once("Locals (`name: Type = Goal(args)`):\n")
        .expect("a Locals section");
    let (locals, _) = after.split_once("\n\nPlan:").expect("the Plan after it");
    assert!(!prompt.contains("#q"), "no lowered quantifier variable: {prompt}");
    locals.to_owned()
}

/// A `when`/`otherwise` block renders as its condition lines with each arm's bindings beneath, each name typed by its
/// join, and a quantifier in the condition as written; a `choose` block without `otherwise` types its name `T?`.
/// Blocks render where they stand among the other bindings, in source order (D-193): finding A-F1 had `wrapped`, which
/// reads the block's `gift`, render above the block.
#[test]
fn ac_synth_84_the_locals_render_a_gate_block_typed_by_its_join() {
    assert_eq!(
        locals("Pick"),
        "total: Number = Subtotal(n)
when every x in xs has x > 0:
    gift: Number = BigGift(total)
otherwise:
    gift: Number = SmallGift(total)
wrapped: Number = Wrap(gift)"
    );
    assert_eq!(
        locals("Checkout"),
        "total: Number = Subtotal(n)
choose:
    when total > 500:
        gift: Number? = BigGift(total)
    when total > 100:
        gift: Number? = SmallGift(total)"
    );
    assert_eq!(
        locals("Twice"),
        "when n > 0:
    a: Number = BigGift(n)
otherwise:
    a: Number = SmallGift(n)
when a > 5:
    b: Number = BigGift(a)
otherwise:
    b: Number = SmallGift(a)
total: Number = Subtotal(b)"
    );
    assert_eq!(locals("Plain"), "total: Number = Subtotal(n)");
}

/// Each block's `after` is the number of `locals` before it in source order, never more than there are; two blocks in
/// a row share it and keep their order in `gates` (D-193, finding A-F1).
#[test]
fn ac_synth_84_a_gate_carries_its_place_among_the_locals() {
    let place = |goal: &str| {
        let request = request(goal);
        assert!(
            request.gates.iter().all(|g| g.after as usize <= request.locals.len()),
            "{goal}"
        );
        let afters: Vec<u32> = request.gates.iter().map(|g| g.after).collect();
        let names: Vec<String> = request.locals.iter().map(|l| l.name.clone()).collect();
        (afters, names)
    };
    assert_eq!(place("Pick"), (vec![1], vec!["total".to_owned(), "wrapped".to_owned()]));
    assert_eq!(place("Checkout"), (vec![1], vec!["total".to_owned()]));
    assert_eq!(place("Twice"), (vec![0, 0], vec!["total".to_owned()]));
    let twice = request("Twice");
    let conds: Vec<&str> = twice.gates.iter().map(|g| g.arms[0].cond.as_str()).collect();
    assert_eq!(conds, ["n > 0", "a > 5"], "a tie keeps source order");
}

/// A condition written over several lines with a comment is sent as one line: the comment stripped and each run of
/// whitespace outside a Text literal one space, a Text literal's own spaces and `#` kept (finding A-F4).
#[test]
fn ac_synth_84_a_condition_is_one_line_without_comments() {
    let request = request("Labelled");
    assert_eq!(request.gates[0].arms[0].cond, "(label != \"a  b#c\" and n > 0)");
    assert!(locals("Labelled").starts_with("when (label != \"a  b#c\" and n > 0):\n"));
}

/// The request carries each block in `gates`, with its form, each arm's condition as source text (never the lowered
/// node, so no `#q` variable) and its bindings typed by their join; a gate's bindings are absent from `locals`.
#[test]
fn ac_synth_84_the_request_carries_gates_and_their_bindings_leave_locals() {
    let pick = request("Pick");
    let names: Vec<&str> = pick.locals.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["total", "wrapped"]);
    let [gate] = pick.gates.as_slice() else {
        panic!("one gate: {:?}", pick.gates);
    };
    assert_eq!(gate.form, GateForm::When);
    let [arm] = gate.arms.as_slice() else {
        panic!("one when arm: {:?}", gate.arms);
    };
    assert_eq!(arm.cond, "every x in xs has x > 0");
    let shown = |l: &velme_synth::LocalBinding| (l.name.clone(), l.child.name.clone(), l.args.join(", "));
    assert_eq!(
        arm.locals.iter().map(shown).collect::<Vec<_>>(),
        [("gift".to_owned(), "BigGift".to_owned(), "total".to_owned())]
    );
    let otherwise = gate.otherwise.as_ref().expect("an otherwise arm");
    assert_eq!(
        otherwise.iter().map(shown).collect::<Vec<_>>(),
        [("gift".to_owned(), "SmallGift".to_owned(), "total".to_owned())]
    );
    let text = to_canonical_string(&pick).expect("canonical");
    assert!(!text.contains("#q"), "{text}");
    let value: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(value["gates"][0]["form"], json!("when"));
    assert_eq!(otherwise[0].ty, Type::Number {}, "typed by the join");

    let checkout = request("Checkout");
    assert_eq!(checkout.locals.len(), 1);
    let [gate] = checkout.gates.as_slice() else {
        panic!("one gate: {:?}", checkout.gates);
    };
    assert_eq!(gate.form, GateForm::Choose);
    let conds: Vec<&str> = gate.arms.iter().map(|a| a.cond.as_str()).collect();
    assert_eq!(conds, ["total > 500", "total > 100"]);
    for arm in &gate.arms {
        assert_eq!(
            arm.locals[0].ty,
            Type::Optional {
                of: Box::new(Type::Number {})
            },
            "typed by the join, optional without `otherwise`"
        );
    }
    let value = serde_json::to_value(&checkout).expect("json");
    assert_eq!(value["gates"][0]["form"], json!("choose"));
    assert!(
        value["gates"][0].get("otherwise").is_none(),
        "absent, not null: {value}"
    );
}

/// The committed schema has `gates` as an optional member of the shape D-190 names, and a gated request is accepted by
/// the committed request types and comes back unchanged; `request_version` stays `0.2`.
#[test]
fn ac_synth_84_a_gated_request_matches_the_committed_schema() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema/synth-request-0.2.json");
    let committed: Value = serde_json::from_str(&fs::read_to_string(path).expect("schema")).expect("json");
    assert_eq!(committed, request_schema());
    let required = committed["required"].as_array().expect("required");
    assert!(!required.contains(&json!("gates")));
    assert_eq!(committed["properties"]["gates"]["items"]["$ref"], json!("#/$defs/Gate"));
    let gate = &committed["$defs"]["Gate"];
    assert_eq!(gate["required"], json!(["form", "after", "arms"]));
    assert_eq!(gate["properties"]["after"]["type"], json!("integer"));
    assert_eq!(gate["additionalProperties"], json!(false));
    assert_eq!(
        gate["properties"]["otherwise"]["items"]["$ref"],
        json!("#/$defs/LocalBinding")
    );
    assert_eq!(gate["properties"]["otherwise"]["type"], json!("array"), "never null");
    let forms: Vec<&Value> = committed["$defs"]["GateForm"]["oneOf"]
        .as_array()
        .expect("one of")
        .iter()
        .map(|form| &form["const"])
        .collect();
    assert_eq!(forms, [&json!("when"), &json!("choose")]);
    let arm = &committed["$defs"]["GateArm"];
    assert_eq!(arm["required"], json!(["cond", "locals"]));
    assert_eq!(arm["properties"]["cond"]["type"], json!("string"));
    for goal in ["Pick", "Checkout"] {
        let request = request(goal);
        assert_eq!(request.request_version, "0.2");
        let text = to_canonical_string(&request).expect("canonical");
        let back: SynthRequest =
            velme_ir::from_json_str(&text, ReservedKeys::Reject).expect("the committed request types accept it");
        assert_eq!(back, request);
    }
}

/// A composite without a conditional block keeps 0.2's request bytes: the committed snapshot of the golden composite,
/// written before `gates` existed, is the request's canonical JSON byte for byte, with no `gates` member.
#[test]
fn ac_synth_84_a_composite_without_gates_keeps_its_request_bytes() {
    const COMPOSITE: &str = "language: velme/0.3

type Player:
    name: Text
    score: Number

goal CalculateScore(player: Player) -> Number:
    plan: \"Return the player's score.\"

goal FindBadge(player: Player) -> Text:
    plan: |
        Give the player Gold for a score of at least 1000,
        Silver for a score of at least 500, Bronze otherwise.
    check:
        - result == \"Gold\" or result == \"Silver\" or result == \"Bronze\"
    examples:
        - FindBadge(Player(name: \"Lina\", score: 820)) == \"Silver\"

goal Summary(player: Player) -> Text:
    call:
        score = CalculateScore(player)
        badge = FindBadge(player)
    plan: \"Join the badge and the score.\"
    check:
        - result != \"\"

goal Wired(player: Player) -> Number:
    call:
        result = CalculateScore(player)
";
    let program = program(COMPOSITE);
    let request = build_request(&program, goal_id(&program, "Summary"), COMPOSITE).expect("a request");
    let snapshot = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/request__composite_request.snap");
    let snapshot = fs::read_to_string(snapshot).expect("the snapshot");
    let (_, body) = snapshot.split_once("\n---\n").expect("an insta header");
    let mut golden: Value = serde_json::from_str(body).expect("the snapshot is JSON");
    golden["output_schema"] = reply_schema();
    let text = to_canonical_string(&request).expect("canonical");
    assert_eq!(text, to_canonical_string(&golden).expect("canonical"));
    assert!(!text.contains("\"gates\""), "{text}");
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime")
        .block_on(future)
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("call_forms").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch directory");
    dir
}

/// Builds `goal` with the external backend `server`: its outcome and the provider calls counted, after `describe` and at
/// most one request.
fn build(server: &Server, goal: &str) -> (Outcome, usize) {
    build_with(&external(server), goal)
}

/// A client of the external backend `server`, asking for `ir-json`.
fn external(server: &Server) -> External {
    let mut config = ExternalConfig::new(ExternalUrl::parse(server.url()).expect("a URL"));
    config.reply_format = ReplyFormat::IrJson;
    External::new(config).with_sleeper(Arc::new(RecordingSleeper::default()))
}

/// Builds `goal` with `backend`, its identity step first.
fn build_with(backend: &dyn SynthBackend, goal: &str) -> (Outcome, usize) {
    let identity = block_on(backend.identify()).expect("an identity");
    let provider = backend.open(&identity).expect("a provider");
    let program = program(SOURCE);
    let id = goal_id(&program, goal);
    let task = Task {
        program: &program,
        goal: id,
        source: SOURCE,
        contract_key: contract_key(&program, id).expect("a key"),
        synthesis_key: velme_ir::Fingerprint::of_bytes(b"synthesis"),
        feedback: Vec::new(),
    };
    let mut session = Session::new(SynthOptions {
        max_retries: 0,
        reply_format: ReplyFormat::IrJson,
        ..SynthOptions::default()
    });
    let outcome = block_on(synthesize(&mut session, provider.as_ref(), &task, &LeafRunner::new()));
    (outcome, session.calls())
}

/// Against a backend whose `describe` lacks `"call_forms": true`, a goal with a gate or a `for` line, at the top level
/// or in an arm (AC-SYNTH-85), ends with `VL0406` before any `synthesize` request, while a goal without one is still sent; a backend that says `true` gets the gated request,
/// `gates` and all.
#[test]
fn ac_synth_84_a_gated_goal_is_sent_only_to_a_backend_with_call_forms() {
    for (case, call_forms) in [("absent", None), ("false", Some(json!(false)))] {
        let dir = scratch(case);
        let log = dir.join("log.txt");
        let mut config = Config::replying(&dir).logging(&log);
        if let Some(value) = call_forms {
            config = config.calling_forms(value);
        }
        let server = Server::start(config);
        for goal in ["Pick", "Checkout", "Reports", "ArmLoop"] {
            let (Outcome::Failed(failure), calls) = build(&server, goal) else {
                panic!("{case}: {goal} was built");
            };
            assert_eq!(calls, 0, "{case}: {goal}: no provider call is counted (finding R3)");
            let d = &failure.diagnostic;
            assert_eq!(d.code, Code::BackendFailed, "{case}: {d:?}");
            assert_eq!(
                d.message,
                format!(
                    "The backend `velme-test-support` couldn't build `{goal}`: it doesn't take `when`, `choose` or `for` \
                     lines."
                )
            );
            assert_eq!(
                d.help.as_deref(),
                Some("use a backend whose `describe` says `\"call_forms\": true`")
            );
        }
        assert_eq!(
            fs::read_to_string(&log).expect("log"),
            "describe\n".repeat(4),
            "{case}: no synthesize request"
        );
        let (_, calls) = build(&server, "Plain");
        assert_eq!(calls, 1, "{case}");
        assert!(
            fs::read_to_string(&log)
                .expect("log")
                .ends_with("describe\nsynthesize Plain\n"),
            "{case}: a goal without a gate is still sent"
        );
    }

    let dir = scratch("true");
    let (log, capture) = (dir.join("log.txt"), dir.join("request.json"));
    let server = Server::start(
        Config::replying(&dir)
            .logging(&log)
            .capturing(&capture)
            .calling_forms(json!(true)),
    );
    let _ = build(&server, "Checkout");
    assert_eq!(
        fs::read_to_string(&log).expect("log"),
        "describe\nsynthesize Checkout\n"
    );
    let sent: Value = serde_json::from_str(&fs::read_to_string(&capture).expect("capture")).expect("json");
    assert_eq!(
        sent["gates"],
        serde_json::to_value(&request("Checkout").gates).expect("json")
    );
    let locals: Vec<&str> = sent["locals"]
        .as_array()
        .expect("locals")
        .iter()
        .map(|l| l["name"].as_str().expect("a name"))
        .collect();
    assert_eq!(locals, ["total"]);
}

/// A `describe` whose `call_forms` is not `true` or `false` is a backend that failed, as a malformed `reply_formats` is.
#[test]
fn ac_synth_84_a_malformed_call_forms_is_a_backend_failure() {
    for value in [json!("true"), json!(1), json!(null), json!(["when"])] {
        let server = Server::start(Config::default().calling_forms(value.clone()));
        let mut config = ExternalConfig::new(ExternalUrl::parse(server.url()).expect("a URL"));
        config.reply_format = ReplyFormat::IrJson;
        let backend = External::new(config);
        match block_on(backend.identify()) {
            Err(error @ ProviderError::BackendFailed { .. }) => {
                let d = velme_synth::provider_diagnostic(&error, "velme-test-support", "Pick", Default::default());
                assert_eq!(d.code, Code::BackendFailed, "{value}: VL0406");
                assert!(d.message.contains("`call_forms`"), "{value}: {}", d.message);
            }
            other => panic!("{value}: {other:?}"),
        }
    }
}

/// A recording keeps what `describe` said of call forms in `replay.json`, and its replay refuses a gated goal with
/// `VL0406` before reading any fixture, as the recorded build did (finding R1: a replay took call forms whatever the
/// recorded backend said). A recording whose backend said `true` replays as one that takes them; a `replay.json`
/// without the member takes them only for a provider other than `external`.
#[test]
fn ac_synth_84_a_replay_refuses_call_forms_as_the_recording_did() {
    let options = SynthOptions {
        reply_format: ReplyFormat::IrJson,
        ..SynthOptions::default()
    };
    for (case, said) in [("record-absent", None), ("record-true", Some(true))] {
        let dir = scratch(case);
        let fixtures = dir.join("fixtures");
        let mut config = Config::replying(&dir);
        if let Some(value) = said {
            config = config.calling_forms(json!(value));
        }
        let server = Server::start(config);
        let recorder = Recorder::new(Box::new(external(&server)), &fixtures).with_options(&options);
        let (recorded, _) = build_with(&recorder, "Pick");
        let identity = read_replay_identity(&fixtures).expect("readable").expect("replay.json");
        assert_eq!(identity.call_forms, Some(said.unwrap_or(false)), "{case}");
        let replay = Replay::new(&fixtures);
        let (replayed, calls) = build_with(&replay, "Pick");
        let code = |outcome: &Outcome| match outcome {
            Outcome::Failed(failure) => failure.diagnostic.message.clone(),
            Outcome::Built(_) => "built".to_owned(),
        };
        if said.is_none() {
            assert_eq!(code(&replayed), code(&recorded), "{case}");
            assert!(
                code(&replayed).contains("doesn't take `when`, `choose` or `for` lines"),
                "{case}"
            );
            assert_eq!(calls, 0, "{case}");
        } else {
            let provider = replay
                .open(&block_on(replay.identify()).expect("identity"))
                .expect("a provider");
            assert!(provider.call_forms(), "{case}");
        }
    }
    let legacy = |provider: &str| ReplayIdentity {
        provider: provider.to_owned(),
        model_version: "m".to_owned(),
        input_version: "v".to_owned(),
        backend: None,
        retry_history: None,
        reply_format: None,
        call_forms: None,
        effects: None,
        ir_versions: None,
    };
    assert!(!legacy("external").call_forms());
    assert!(legacy("anthropic").call_forms());
}

/// A `for` binding renders on its Locals line as `reports: List<Report> = for c in cities: CityReport(c)`, in a gate's
/// arm too, typed there by its join (AC-SYNTH-85, R-SYNTH-61, D-190).
#[test]
fn ac_synth_85_the_locals_render_a_for_binding() {
    assert_eq!(
        locals("Reports"),
        "reports: List<Report> = for c in cities: CityReport(c)"
    );
    assert_eq!(
        locals("ArmLoop"),
        "total: Number = Subtotal(n)
when n > 0:
    reports: List<Report>? = for c in cities: CityReport(c)"
    );
}

/// The request's `LocalBinding` of a `for` binding carries `for: {item, list}` and the bound `List<Report>`, in a gate's
/// arm too; the committed schema has `for` as an optional member, and the request comes back unchanged through the
/// committed types (AC-SYNTH-85, R-SYNTH-61, D-190).
#[test]
fn ac_synth_85_the_request_carries_for_with_the_list_type() {
    let reports = request("Reports");
    let [local] = reports.locals.as_slice() else {
        panic!("one local: {:?}", reports.locals);
    };
    let report = Type::Record {
        name: "Report".to_owned(),
    };
    assert_eq!(
        local.ty,
        Type::List {
            of: Box::new(report.clone())
        }
    );
    assert_eq!(local.args, ["c"]);
    let value = serde_json::to_value(local).expect("json");
    assert_eq!(value["for"], json!({"item": "c", "list": "cities"}));
    assert!(reports.gates.is_empty());
    let text = to_canonical_string(&reports).expect("canonical");
    let back: SynthRequest =
        velme_ir::from_json_str(&text, ReservedKeys::Reject).expect("the committed request types accept it");
    assert_eq!(back, reports);
    let arm = request("ArmLoop");
    let looped = &arm.gates[0].arms[0].locals[0];
    assert_eq!(
        serde_json::to_value(looped).expect("json")["for"],
        json!({"item": "c", "list": "cities"})
    );
    assert_eq!(
        looped.ty,
        Type::Optional {
            of: Box::new(Type::List { of: Box::new(report) })
        }
    );
    // Any other binding has no `for` member at all.
    let plain = serde_json::to_value(request("Plain")).expect("json");
    assert!(plain["locals"][0].get("for").is_none(), "{plain}");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema/synth-request-0.2.json");
    let committed: Value = serde_json::from_str(&fs::read_to_string(path).expect("schema")).expect("json");
    let binding = &committed["$defs"]["LocalBinding"];
    assert!(
        !binding["required"]
            .as_array()
            .expect("required")
            .contains(&json!("for"))
    );
    assert_eq!(binding["properties"]["for"]["$ref"], json!("#/$defs/ForEach"));
    let each = &committed["$defs"]["ForEach"];
    assert_eq!(each["required"], json!(["item", "list"]));
    assert_eq!(each["additionalProperties"], json!(false));
}

/// A backend whose `describe` says `"call_forms": true` is sent a `for` goal, its `LocalBinding` with `for`.
#[test]
fn ac_synth_85_a_for_goal_is_sent_to_a_backend_with_call_forms() {
    let dir = scratch("for-true");
    let (log, capture) = (dir.join("log.txt"), dir.join("request.json"));
    let server = Server::start(
        Config::replying(&dir)
            .logging(&log)
            .capturing(&capture)
            .calling_forms(json!(true)),
    );
    let _ = build(&server, "Reports");
    assert_eq!(fs::read_to_string(&log).expect("log"), "describe\nsynthesize Reports\n");
    let sent: Value = serde_json::from_str(&fs::read_to_string(&capture).expect("capture")).expect("json");
    assert_eq!(sent["locals"][0]["for"], json!({"item": "c", "list": "cities"}));
    assert_eq!(
        sent["locals"][0]["type"],
        json!({"t": "List", "of": {"t": "Record", "name": "Report"}})
    );
}

/// AC-SYNTH-63 (D-411): a `velme/0.6` goal is written in IR `0.5`, so it is sent only to a backend whose `describe`
/// lists `0.5` in `ir_versions`; absent means `["0.4"]`. An older goal is sent either way, and a replay refuses as the
/// recorded build did.
#[test]
fn ac_synth_63_a_0_6_goal_needs_a_backend_that_reads_ir_0_5() {
    let source =
        |version: &str| format!("language: velme/{version}\n\ngoal Echo(t: Text) -> Text:\n    plan: \"Return t.\"\n");
    let options = SynthOptions {
        max_retries: 0,
        reply_format: ReplyFormat::IrJson,
        ..SynthOptions::default()
    };
    let build = |backend: &dyn SynthBackend, version: &str| {
        let source = source(version);
        let program = program(&source);
        let identity = block_on(backend.identify_for_language(program.version())).expect("an identity");
        let provider = backend.open(&identity).expect("a provider");
        let id = goal_id(&program, "Echo");
        let task = Task {
            program: &program,
            goal: id,
            source: &source,
            contract_key: contract_key(&program, id).expect("a key"),
            synthesis_key: velme_ir::Fingerprint::of_bytes(version.as_bytes()),
            feedback: Vec::new(),
        };
        let mut session = Session::new(options.clone());
        let outcome = block_on(synthesize(&mut session, provider.as_ref(), &task, &LeafRunner::new()));
        (outcome, session.calls())
    };
    let refusal = "The backend `velme-test-support` couldn't build `Echo`: it doesn't read IR `0.5`, which \
                   `velme/0.6` goals use.";
    for (case, said, reads) in [
        ("ir-absent", None, false),
        ("ir-single", Some(json!(["0.5"])), true),
        ("ir-duplicate", Some(json!(["0.5", "0.5"])), true),
        ("ir-reversed", Some(json!(["0.5", "0.4"])), true),
        ("ir-unknown", Some(json!(["0.9"])), false),
        ("ir-old", Some(json!(["0.4"])), false),
        ("ir-both", Some(json!(["0.4", "0.5"])), true),
    ] {
        let dir = scratch(case);
        let (log, fixtures) = (dir.join("log.txt"), dir.join("fixtures"));
        let mut config = Config::replying(&dir).logging(&log);
        fs::write(dir.join("Echo.json"), r#"{"kind":"input","name":"t"}"#).expect("identity reply");
        if let Some(value) = said {
            config = config.reading_ir(value);
        }
        let server = Server::start(config);
        let recorder = Recorder::new(Box::new(external(&server)), &fixtures).with_options(&options);
        let (recorded, calls) = build(&recorder, "0.6");
        assert_eq!(calls, usize::from(reads), "{case}");
        let identity = read_replay_identity(&fixtures).expect("readable").expect("replay.json");
        assert_eq!(
            identity.ir_versions,
            reads.then(|| vec![String::from("0.4"), String::from("0.5")]),
            "{case}"
        );
        let (replayed, replayed_calls) = build(&Replay::new(&fixtures), "0.6");
        for outcome in [&recorded, &replayed] {
            let message = match outcome {
                Outcome::Failed(failure) => failure.diagnostic.message.as_str(),
                Outcome::Built(_) => "built",
            };
            assert_eq!(message == refusal, !reads, "{case}: {message}");
        }
        if !reads {
            let Outcome::Failed(failure) = &recorded else {
                panic!("{case}: built");
            };
            assert_eq!(failure.diagnostic.code, Code::BackendFailed);
            assert_eq!(
                failure.diagnostic.help.as_deref(),
                Some("use a backend whose `describe` lists `\"0.5\"` in `ir_versions`")
            );
            assert_eq!(replayed_calls, 0, "{case}");
            assert_eq!(
                fs::read_to_string(&log).expect("log"),
                "describe\n",
                "{case}: no synthesize request"
            );
        }
        if reads {
            assert_eq!(
                fs::read_to_string(&log).expect("log"),
                "describe\nsynthesize Echo\n",
                "{case}"
            );
            assert!(
                matches!(recorded, Outcome::Built(_)) && matches!(replayed, Outcome::Built(_)),
                "{case}"
            );
        }
        let before = fs::read_to_string(&log).expect("log");
        let (outcome, older) = build(&external(&server), "0.5");
        assert_eq!(
            fs::read_to_string(&log).expect("log"),
            format!("{before}describe\nsynthesize Echo\n"),
            "{case}"
        );
        assert!(matches!(outcome, Outcome::Built(_)), "{case}");
        assert_eq!(older, 1, "{case}: an older goal is sent either way");
    }
    for (case, value) in [
        ("ir-text", json!("0.5")),
        ("ir-number", json!([0.5])),
        ("ir-null", json!(null)),
    ] {
        let server = Server::start(Config::replying(scratch(case)).reading_ir(value));
        let Err(ProviderError::BackendFailed { reason, .. }) = block_on(external(&server).identify()) else {
            panic!("{case}: accepted");
        };
        assert!(reason.contains("`ir_versions`"), "{case}: {reason}");
    }
}
