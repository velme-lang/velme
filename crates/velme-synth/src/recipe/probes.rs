//! Coupled rendering and identity goldens: a forgotten construction-id bump must fail CI (D-209).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use velme_ir::Fingerprint;

use crate::attempt::NotAReply;
use crate::{
    Anthropic, AnthropicConfig, AttemptDiagnostic, AttemptFeedback, AttemptPlace, LogCause, Ollama, OllamaConfig,
    Rejection, ReplyFormat, RetryHistory, SynthLimits, SynthOptions, build_request,
};

const SOURCE: &str = "language: velme/0.3

type Player:
    name: Text
    score: Number

goal Score(player: Player) -> Number:
    plan: \"Return the player's score.\"
    examples:
        - Score(Player(name: \"Lina\", score: 820)) == 820

goal Summary(player: Player) -> Text:
    call:
        score = Score(player)
    plan: \"Join the name and score.\"
    check:
        - result != \"\"
";

const DATE_SOURCE: &str = "language: velme/0.4

goal DateLabel(day: Date) -> Text:
    effects clock
    plan: \"Label the calendar day.\"
";

const DATE_PROBE_SOURCE: &str = "language: velme/0.4

goal DateProbe(d: Date, e: Date, s: Text, ds: List<Date>) -> Number:
    plan: \"Probe the Date hints.\"
";

/// One rejected Date body per hint-selection branch of the Date forms (P6d2 fix 5): lowering rejections (`delta_hint`,
/// `unsupported_call`, the order hint) and validator findings (`Form::Extremum`, `DateTimeField`, `DateSubtraction`,
/// the validator's own `types-15` help), with the hint each must carry.
const DATE_PROBES: [(&str, &str, &str); 12] = [
    ("date-delta-positional", "return timedelta(7)", "timedelta(days=7)"),
    ("date-delta-no-time", "return d + timedelta(hours=1)", "no time of day"),
    (
        "date-delta-first",
        "return timedelta(days=7) + d",
        "write the date first",
    ),
    (
        "date-delta-compare",
        "return e - d > timedelta(days=14)",
        "days_between(a, b) > 14",
    ),
    (
        "date-delta-shape",
        "return d + timedelta(days=1, weeks=1)",
        "use one keyword",
    ),
    ("date-clock", "return datetime.now()", "`today()` for the date"),
    ("date-isoweekday", "return d.isoweekday()", "weekday(d) + 1"),
    ("date-extremum", "return min(ds)", "unwrap_or(min(xs),"),
    ("date-time-field", "return d.hour", "no time of day"),
    ("date-subtraction", "return d - e", "(d1 - d2).days"),
    (
        "date-text-argument",
        "return add_days(s, 1)",
        "write `date(2026, 3, 20)`",
    ),
    ("date-boolean-text", "return str(True)", "pick the text with `if`"),
];

/// One rejected notation body per hint-selection branch of P6 (D-210, D-211): the golden covers the selection
/// logic, not only the hint texts, so an edit to a branch changes a render digest and asks for a bump (P6 gate F1).
const NOTATION_PROBES: [(&str, &str); 38] = [
    ("notation-other-literal-escape", r#"return "\q""#),
    (
        "notation-def-list",
        "def f(items: List<Number>) -> Number:\n    return 0\nreturn f(player)",
    ),
    ("notation-record-colon", "return Item(name: \"a\", score: 1)"),
    (
        "notation-function-colon",
        "def f(n: Number) -> Number:\n    return n\nreturn f(n: 1)",
    ),
    ("notation-builtin-colon", "return floor(n: 1)"),
    ("notation-float-text", "return float(player.name)"),
    ("notation-int-text", "s = '1'\nreturn int(s)"),
    ("notation-csv-reader", "return csv.reader(player.name)"),
    ("notation-text-strip", "return player.name.lstrip()"),
    ("notation-text-lower", "return player.name.title()"),
    ("notation-text-find", "return player.name.find('a')"),
    ("notation-text-padding", "return player.name.zfill(2)"),
    ("notation-decimal-quantize", "return Decimal(player.score).quantize(2)"),
    ("notation-slice-step", "return [1][0:1:2]"),
    ("notation-fstring-format", "return f\"{player.score:>8}\""),
    ("notation-counter", "return collections.Counter(player)"),
    ("notation-dotted-defaultdict", "return collections.defaultdict(player)"),
    ("notation-groupby", "return itertools.groupby(player)"),
    (
        "notation-binding",
        "def f(n: Number) -> Number:\n    return n\nf = 2\nreturn 0",
    ),
    (
        "notation-input-binding",
        "def player(n: Number) -> Number:\n    return n\nreturn 0",
    ),
    (
        "notation-duplicate-binding",
        "def f(n: Number, n: Number) -> Number:\n    return n\nreturn 0",
    ),
    (
        "notation-closure-binding",
        "def f(n: Number) -> Number:\n    return player.score\nplayer = 1\nreturn f(1)",
    ),
    (
        "notation-assign-branches",
        "if player.score > 1:\n    a = 1\nelse:\n    b = 1\nreturn 0",
    ),
    ("notation-missing-else", "if player.score > 1:\n    a = 1\nreturn a"),
    ("notation-max-three", "return max(1, 2, 3)"),
    ("notation-int-number", "return int(player.score)"),
    ("notation-escaped-twice", "a = 1\\nreturn a ** \\\"2\\\""),
    (
        "notation-long-binding",
        "def abcdefghijabcdefghijabcdefghijabcdefghijabcdefghij(n: Number) -> Number:\n    return n\nabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij = 2\nreturn 0",
    ),
    ("notation-next-shape", "return next((x for x in xs if c))"),
    ("notation-sum-shape", "return sum(x for x in xs, 0)"),
    ("notation-reduce-shape", "return reduce(lambda acc, x: acc + x, xs)"),
    ("notation-mixed-newlines", r#"x = "a\\n"\nreturn x + "\n""#),
    ("notation-literal-newline-appended", "return $ + \"\\n\""),
    ("notation-generic-character", "x = 1\nreturn \\x"),
    ("notation-real-break-escape", "x = \"a\\n\"\nreturn $"),
    ("notation-comment-literal-newline", "# \"total\"\\n\\treturn 1"),
    // Under velme/0.3 a Date hint never names a builtin the language lacks (P6d2 fix 9).
    ("notation-date-clock-03", "return datetime.now()"),
    ("notation-date-monthrange-03", "return calendar.monthrange(2026, 3)"),
];

fn attempts(format: ReplyFormat) -> Vec<AttemptFeedback> {
    let body = match format {
        ReplyFormat::IrJson => json!({"body": {"kind": "input", "name": "missing"}}),
        ReplyFormat::Notation => json!({"body": "return player.missing\n"}),
    };
    let replies = [
        body.to_string(),
        String::new(),
        json!({"question": "Which name?"}).to_string(),
        "not an object".to_owned(),
        String::new(),
    ];
    replies
        .iter()
        .enumerate()
        .map(|(n, reply)| {
            let mut rejected = Rejection::not_a_reply(reply, NotAReply::NoBody, LogCause::Reply("no-body"));
            rejected.diagnostics = vec![
                AttemptDiagnostic {
                    code: "VL0401".to_owned(),
                    message: format!("Probe diagnostic {}", n + 1),
                    path: Some("/body/name".to_owned()),
                    detail: Some("Use an allowed name; preserve {} literally.".to_owned()),
                    at: Some(AttemptPlace { line: 1, column: 15 }),
                    quote: vec!["return player.missing".to_owned()],
                },
                AttemptDiagnostic {
                    code: "VL0503".to_owned(),
                    message: "Probe secondary diagnostic".to_owned(),
                    path: None,
                    detail: None,
                    at: None,
                    quote: Vec::new(),
                },
            ];
            rejected.feedback()
        })
        .collect()
}

fn renders() -> (Value, Value) {
    let program = velme_test_support::program(SOURCE);
    let dates = velme_test_support::program(DATE_SOURCE);
    let mut versions = BTreeMap::new();
    let mut shown = BTreeMap::new();
    for provider in ["anthropic", "ollama"] {
        for format in [ReplyFormat::IrJson, ReplyFormat::Notation] {
            let key = format!("{provider}/{}", format.name());
            let options = SynthOptions {
                reply_format: format,
                ..SynthOptions::default()
            };
            let envelope = match provider {
                "anthropic" => crate::anthropic_codec::envelope(&options, velme_sema::LanguageVersion::DEFAULT),
                _ => crate::ollama::envelope(&options, velme_sema::LanguageVersion::DEFAULT),
            };
            let version = options.input_version_with_recipe(&envelope);
            let mut bodies = BTreeMap::new();
            let mut readable = BTreeMap::new();
            for history in [RetryHistory::Latest, RetryHistory::All] {
                let options = SynthOptions {
                    retry_history: history,
                    ..options.clone()
                };
                let mut a = AnthropicConfig::new("probe-model");
                a.options = options.clone();
                let anthropic = Anthropic::new(a);
                let mut o = OllamaConfig::new("probe-model");
                o.options = options;
                let ollama = Ollama::new(o);
                for goal in ["Score", "Summary"] {
                    let mut request = build_request(&program, velme_test_support::goal_id(&program, goal), SOURCE)
                        .expect("probe request");
                    let earlier = attempts(format);
                    // Prefixes exercise empty-only, object, question, text, and middle/trailing empty replies.
                    for count in [0, 1, 2, 3, 4, 5] {
                        request.attempts = crate::synthesize::carried(&earlier[..count], false, history, format);
                        let limits = SynthLimits::new(Fingerprint::of_bytes(b"recipe-probe"));
                        let body = match provider {
                            "anthropic" => anthropic.request_body(&request, &limits),
                            _ => ollama.request_body(&request, &limits),
                        }
                        .expect("probe render");
                        let mut body: Value = serde_json::from_str(&body).expect("request JSON");
                        let name = format!("{goal}/{history:?}/{count}");
                        bodies.insert(name.clone(), body.clone());
                        let messages = body["messages"].as_array_mut().expect("messages");
                        let first = messages.remove(0);
                        // Show repeated envelopes and first turns once; hash every complete request above.
                        if history == RetryHistory::Latest && count == 0 {
                            readable.insert(format!("{goal}/first"), first);
                        }
                        let retries = Value::Array(std::mem::take(messages));
                        if count > 0 {
                            readable.insert(name, retries);
                        }
                        if goal == "Score" && history == RetryHistory::Latest && count == 0 {
                            body.as_object_mut().expect("request").remove("messages");
                            readable.insert("envelope".to_owned(), body);
                        }
                    }
                    if goal == "Score" {
                        let ir = velme_ir::Request {
                            program: &program,
                            goal: velme_test_support::goal_id(&program, goal),
                            calls: &[],
                            origin: velme_ir::Origin::Candidate,
                        };
                        let (body, notation) = match format {
                            ReplyFormat::IrJson => (json!({"kind": "input", "name": "missing"}), None),
                            ReplyFormat::Notation => {
                                let text = "return player.missing";
                                let lowered = crate::notation::lower(text, &request, &ir).expect("lowered probe");
                                (
                                    serde_json::to_value(&lowered.body).expect("body"),
                                    Some((text, lowered.spans)),
                                )
                            }
                        };
                        let assembled = request.assemble(&body).expect("assembled probe");
                        let found = velme_ir::validate_detailed(&assembled, &ir).expect_err("invalid name probe");
                        let mut rejected = Rejection::invalid("{}", &found, &request, format);
                        if let Some((text, spans)) = notation {
                            rejected.notation_findings(text, &spans, &found, &request);
                        }
                        let mut feedback = vec![("validation", rejected.feedback())];
                        if format == ReplyFormat::Notation {
                            let text = "return player[0:1:2]";
                            let rejected =
                                crate::notation::lower(text, &request, &ir).expect_err("notation rejection probe");
                            feedback.push((
                                "notation-rejection",
                                Rejection::notation("{}", text, &rejected).feedback(),
                            ));
                            for (case, text) in NOTATION_PROBES {
                                let rejected = crate::notation::lower(text, &request, &ir).expect_err(case);
                                feedback.push((case, Rejection::notation("{}", text, &rejected).feedback()));
                            }
                            let probe_source = "language: velme/0.3\n\ntype Order:\n    items: List<Number>\n\ngoal Probe(order: Order) -> Number:\n    plan: \"Count.\"\n";
                            let probe_program = velme_test_support::program(probe_source);
                            let probe_goal = velme_test_support::goal_id(&probe_program, "Probe");
                            let probe_request =
                                build_request(&probe_program, probe_goal, probe_source).expect("probe request");
                            let probe_ir = velme_ir::Request {
                                program: &probe_program,
                                goal: probe_goal,
                                calls: &[],
                                origin: velme_ir::Origin::Candidate,
                            };
                            for (case, text, hint) in [
                                (
                                    "map-iteration",
                                    "m = {1: 2}\nreturn sum(i for i in m)",
                                    "iterate `m.keys()`",
                                ),
                                (
                                    "map-subscript",
                                    "return {1: 2}[1]",
                                    "use `m.get(k)` or `m.get(k, default)`",
                                ),
                                ("text-subscript", "return 'a'[0]", "Text can't be indexed"),
                                ("split-arity", "return 'a'.split()", "s.split"),
                                ("decimal-text", "return Decimal('1')", "parse_number"),
                                ("text-format", "return format(1, \".2f\")", "to_fixed"),
                                ("two-values", "return max('a', 1)", "take two Numbers or two Dates"),
                                ("operator-text", "return 'a' % 2", "`%` is for Numbers only"),
                                ("text-plus-number", "return 'a' + 1", "to_text"),
                                ("record-items", "return len(order.items())", "`items` is a field"),
                                (
                                    "enclosing-name",
                                    "def f(a: Number) -> Number:\n    return outer\nouter = 1\nreturn f(1)",
                                    "pass it as a parameter",
                                ),
                            ] {
                                let lowered =
                                    crate::notation::lower(text, &probe_request, &probe_ir).expect("probe lower");
                                let body = serde_json::to_value(&lowered.body).expect("probe body");
                                let assembled = probe_request.assemble(&body).expect("probe assembly");
                                let found = velme_ir::validate_detailed(&assembled, &probe_ir).expect_err(case);
                                let mut rejected = Rejection::invalid("{}", &found, &probe_request, format);
                                rejected.notation_findings(text, &lowered.spans, &found, &probe_request);
                                let attempt = rejected.feedback();
                                assert!(format!("{attempt:?}").contains(hint), "{case}: {attempt:?}");
                                feedback.push((case, attempt));
                            }
                        }
                        for (case, attempt) in feedback {
                            request.attempts = vec![attempt];
                            let limits = SynthLimits::new(Fingerprint::of_bytes(b"recipe-probe"));
                            let body = match provider {
                                "anthropic" => anthropic.request_body(&request, &limits),
                                _ => ollama.request_body(&request, &limits),
                            }
                            .expect("feedback render");
                            let body: Value = serde_json::from_str(&body).expect("request JSON");
                            let name = format!("{goal}/{history:?}/{case}");
                            readable.insert(name.clone(), body["messages"].clone());
                            bodies.insert(name, body);
                        }
                    }
                    // A wholly empty reply list adds feedback to the first turn itself.
                    request.attempts = crate::synthesize::carried(&earlier[1..2], false, history, format);
                    let limits = SynthLimits::new(Fingerprint::of_bytes(b"recipe-probe"));
                    let body = match provider {
                        "anthropic" => anthropic.request_body(&request, &limits),
                        _ => ollama.request_body(&request, &limits),
                    }
                    .expect("empty-only render");
                    let body: Value = serde_json::from_str(&body).expect("request JSON");
                    let name = format!("{goal}/{history:?}/empty-only");
                    readable.insert(name.clone(), body["messages"].clone());
                    bodies.insert(name, body);
                }
            }
            let mut request = build_request(&dates, velme_test_support::goal_id(&dates, "DateLabel"), DATE_SOURCE)
                .expect("Date probe request");
            let mut anthropic = AnthropicConfig::new("probe-model");
            anthropic.options = options.clone();
            let mut ollama = OllamaConfig::new("probe-model");
            ollama.options = options.clone();
            let limits = SynthLimits::new(Fingerprint::of_bytes(b"recipe-probe-date"));
            for (name, attempts) in [
                ("DateLabel/first", Vec::new()),
                ("DateLabel/retry", attempts(format).into_iter().take(2).collect()),
            ] {
                request.attempts = attempts;
                let body = match provider {
                    "anthropic" => Anthropic::new(anthropic.clone()).request_body(&request, &limits),
                    _ => Ollama::new(ollama.clone()).request_body(&request, &limits),
                }
                .expect("Date probe render");
                let body: Value = serde_json::from_str(&body).expect("Date probe JSON");
                readable.insert(name.to_owned(), body["messages"].clone());
                bodies.insert(name.to_owned(), body);
            }
            if format == ReplyFormat::Notation {
                let program = velme_test_support::program(DATE_PROBE_SOURCE);
                let goal = velme_test_support::goal_id(&program, "DateProbe");
                let mut request = build_request(&program, goal, DATE_PROBE_SOURCE).expect("Date probe request");
                let ir = velme_ir::Request {
                    program: &program,
                    goal,
                    calls: &[],
                    origin: velme_ir::Origin::Candidate,
                };
                for (case, text, hint) in DATE_PROBES {
                    let attempt = match crate::notation::lower(text, &request, &ir) {
                        Err(rejected) => Rejection::notation("{}", text, &rejected).feedback(),
                        Ok(lowered) => {
                            let body = serde_json::to_value(&lowered.body).expect("Date probe body");
                            let assembled = request.assemble(&body).expect("Date probe assembly");
                            let found = velme_ir::validate_detailed(&assembled, &ir).expect_err(case);
                            let mut rejected = Rejection::invalid("{}", &found, &request, format);
                            rejected.notation_findings(text, &lowered.spans, &found, &request);
                            rejected.feedback()
                        }
                    };
                    assert!(format!("{attempt:?}").contains(hint), "{case}: {attempt:?}");
                    request.attempts = vec![attempt];
                    let limits = SynthLimits::new(Fingerprint::of_bytes(b"recipe-probe-date"));
                    let body = match provider {
                        "anthropic" => Anthropic::new(anthropic.clone()).request_body(&request, &limits),
                        _ => Ollama::new(ollama.clone()).request_body(&request, &limits),
                    }
                    .expect("Date feedback render");
                    let body: Value = serde_json::from_str(&body).expect("Date feedback JSON");
                    let name = format!("DateProbe/{case}");
                    readable.insert(name.clone(), body["messages"].clone());
                    bodies.insert(name, body);
                }
            }
            if format == ReplyFormat::IrJson {
                // P6d2 fix 1: an `ir-json` Date goal names the Date builtins by their IR signatures.
                let first = bodies["DateLabel/first"].to_string();
                assert!(first.contains("add_days: (Date, Number) -> Date"), "{first}");
            }
            assert_eq!(
                bodies.len(),
                if format == ReplyFormat::Notation {
                    50 + 2 * (NOTATION_PROBES.len() + 3) + DATE_PROBES.len()
                } else {
                    32
                },
                "every probe must render"
            );
            versions.insert(
                key.clone(),
                json!({
                    "render_digest": Fingerprint::of(&json!(bodies)).expect("render digest").to_string(),
                    "input_version": version,
                }),
            );
            shown.insert(key, json!(readable));
        }
    }
    assert_eq!(versions.len(), 4, "both providers and formats are required");
    (json!(versions), json!(shown))
}

fn needs_bless(expected: &Value, actual: &Value, bless: bool) -> Result<bool, &'static str> {
    let mut identity_changed = false;
    let mut render_changed = false;
    for (key, actual) in actual.as_object().expect("golden entries") {
        let old = &expected[key];
        if old["render_digest"] != actual["render_digest"] {
            if old["input_version"] == actual["input_version"] {
                return Err("model-visible rendering changed: bump RECIPE_ID or prompt-N");
            }
            render_changed = true;
        }
        identity_changed |= old["input_version"] != actual["input_version"];
    }
    if !bless {
        if render_changed {
            return Err("recipe renders and identity changed: bless with VELME_BLESS_FIXTURES=1");
        }
        if identity_changed {
            return Err("identity changed: bless the golden with VELME_BLESS_FIXTURES=1");
        }
    }
    Ok(identity_changed || render_changed)
}

#[test]
fn ac_synth_91_probe_renders_require_a_recipe_or_prompt_bump() {
    assert_golden_comparison();
    assert_successive_golden_edits();
    let (actual, shown) = renders();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/recipe-golden.json");
    check_recipe_golden(&path, &actual, "VELME_BLESS_FIXTURES");
    insta::assert_json_snapshot!("recipe_probe_renders", shown);
}

#[test]
fn finding_f2_responses_render_changes_require_new_identity() {
    let program = velme_test_support::program(SOURCE);
    let mut versions = BTreeMap::new();
    for format in [ReplyFormat::IrJson, ReplyFormat::Notation] {
        let earlier = attempts(format);
        for history in [RetryHistory::Latest, RetryHistory::All] {
            let options = SynthOptions {
                reply_format: format,
                retry_history: history,
                max_output_tokens: Some(4096),
                ..SynthOptions::default()
            };
            let mut request =
                build_request(&program, velme_test_support::goal_id(&program, "Score"), SOURCE).expect("probe request");
            let mut bodies = Vec::new();
            for count in 0..=earlier.len() {
                request.attempts = crate::synthesize::carried(&earlier[..count], false, history, format);
                bodies.push(
                    crate::openai_codec::request_body("probe-model", &options, &request).expect("Responses render"),
                );
            }
            assert!(
                bodies.len() > 1 && bodies.first() != bodies.last(),
                "initial and retry must differ"
            );
            versions.insert(
                format!("responses/{}/{history:?}", format.name()),
                json!({
                    "render_digest": Fingerprint::of(&json!(bodies)).expect("render digest").to_string(),
                    "input_version": crate::openai_codec::input_version(&options),
                }),
            );
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/responses-recipe-golden.json");
    check_recipe_golden(&path, &json!(versions), "VELME_BLESS");
}

fn check_recipe_golden(path: &Path, actual: &Value, flag: &str) {
    let bless = std::env::var(flag).as_deref() == Ok("1");
    let expected: Value = std::fs::read(path)
        .ok()
        .map(|bytes| serde_json::from_slice(&bytes).expect("golden JSON"))
        .unwrap_or(Value::Null);
    if needs_bless(&expected, actual, bless)
        .unwrap_or_else(|why| panic!("{}", why.replace("VELME_BLESS_FIXTURES", flag)))
    {
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(actual).expect("golden JSON")),
        )
        .expect("write recipe golden");
    }
}

fn assert_successive_golden_edits() {
    let old = json!({"anthropic/notation": {"render_digest": "old", "input_version": "same"}});
    let mut identity_edit = old.clone();
    identity_edit["anthropic/notation"]["input_version"] = "new".into();
    assert_eq!(
        needs_bless(&old, &identity_edit, false),
        Err("identity changed: bless the golden with VELME_BLESS_FIXTURES=1")
    );
    assert_eq!(needs_bless(&old, &identity_edit, true), Ok(true));

    let refreshed = identity_edit.clone();
    let mut render_edit = identity_edit;
    render_edit["anthropic/notation"]["render_digest"] = "changed".into();
    for bless in [false, true] {
        assert_eq!(
            needs_bless(&refreshed, &render_edit, bless),
            Err("model-visible rendering changed: bump RECIPE_ID or prompt-N")
        );
    }
}

fn assert_golden_comparison() {
    let old = json!({"anthropic/notation": {"render_digest": "old", "input_version": "same"}});
    for bless in [false, true] {
        assert_eq!(needs_bless(&old, &old, bless), Ok(false));
    }
    let mut new = old.clone();
    new["anthropic/notation"]["render_digest"] = "changed".into();
    for bless in [false, true] {
        assert_eq!(
            needs_bless(&old, &new, bless),
            Err("model-visible rendering changed: bump RECIPE_ID or prompt-N")
        );
    }
    new["anthropic/notation"]["input_version"] = "new".into();
    assert_eq!(
        needs_bless(&old, &new, false),
        Err("recipe renders and identity changed: bless with VELME_BLESS_FIXTURES=1")
    );
    assert_eq!(needs_bless(&old, &new, true), Ok(true));
    new["anthropic/notation"]["render_digest"] = "old".into();
    assert_eq!(
        needs_bless(&old, &new, false),
        Err("identity changed: bless the golden with VELME_BLESS_FIXTURES=1")
    );
    assert_eq!(needs_bless(&old, &new, true), Ok(true));
}

#[test]
fn provider_token_limits_match_the_key_when_call_limits_differ() {
    let program = velme_test_support::program(SOURCE);
    let request = build_request(&program, velme_test_support::goal_id(&program, "Score"), SOURCE).expect("request");
    for max_output_tokens in [None, Some(300)] {
        let options = SynthOptions {
            max_output_tokens,
            ..SynthOptions::default()
        };
        let mut limits = SynthLimits::new(Fingerprint::of_bytes(b"split-options"));
        limits.max_output_tokens = 17;
        let mut config = AnthropicConfig::new("probe-model");
        config.options = options.clone();
        let body: Value =
            serde_json::from_str(&Anthropic::new(config).request_body(&request, &limits).expect("body")).expect("JSON");
        assert_eq!(
            body["max_tokens"],
            crate::anthropic_codec::envelope(&options, velme_sema::LanguageVersion::DEFAULT)["max_tokens"]
        );
        let mut config = OllamaConfig::new("probe-model");
        config.options = options.clone();
        let body: Value =
            serde_json::from_str(&Ollama::new(config).request_body(&request, &limits).expect("body")).expect("JSON");
        assert_eq!(
            body["options"],
            crate::ollama::envelope(&options, velme_sema::LanguageVersion::DEFAULT)["options"]
        );
    }
}

#[test]
fn finding_4_date_reply_schema_is_in_the_provider_envelope_hash() {
    use crate::SynthBackend;
    use velme_sema::LanguageVersion;

    let source = SOURCE.replacen("velme/0.3", "velme/0.4", 1);
    let program = velme_test_support::program(&source);
    let goal = velme_test_support::goal_id(&program, "Score");
    let request = build_request(&program, goal, &source).expect("request");
    let limits = SynthLimits::new(Fingerprint::of_bytes(b"date-envelope"));
    let options = SynthOptions {
        reply_format: ReplyFormat::IrJson,
        ..SynthOptions::default()
    };

    let mut config = AnthropicConfig::new("test");
    config.options = options.clone();
    let anthropic = Anthropic::new(config);
    let body: Value = serde_json::from_str(&anthropic.request_body(&request, &limits).expect("body")).expect("JSON");
    let mut sent = crate::anthropic_codec::envelope(&options, LanguageVersion::V03);
    sent["tools"] = body["tools"].clone();
    assert!(sent["tools"].to_string().contains(r#""const":"Date""#));
    assert_eq!(sent, crate::anthropic_codec::envelope(&options, program.version()));
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let identity = runtime
        .block_on(anthropic.identify_for_language(program.version()))
        .expect("identity");
    let legacy = runtime.block_on(anthropic.identify()).expect("legacy identity");
    assert_eq!(identity.input_version, options.input_version_with_recipe(&sent));
    assert_ne!(identity.input_version, legacy.input_version);

    let mut config = OllamaConfig::new("test");
    config.options = options.clone();
    let ollama = Ollama::new(config);
    let body: Value = serde_json::from_str(&ollama.request_body(&request, &limits).expect("body")).expect("JSON");
    let mut sent = crate::ollama::envelope(&options, LanguageVersion::V03);
    sent["format"] = body["format"].clone();
    assert!(sent["format"].to_string().contains(r#""const":"Date""#));
    assert_eq!(sent, crate::ollama::envelope(&options, program.version()));
    assert_ne!(
        options.input_version_with_recipe(&sent),
        options.input_version_with_recipe(&crate::ollama::envelope(&options, LanguageVersion::V03))
    );
}

#[test]
fn p7b3b_arch_6_each_paste_constant_rekeys_only_paste() {
    use crate::{SynthProvider, paste::Paste};
    // P7b3b arch #6. Every fixed part rekeys paste independently of either direct codec.
    let envelope = crate::paste::envelope();
    let options = SynthOptions {
        reply_format: ReplyFormat::Notation,
        ..Default::default()
    };
    let program = velme_test_support::program(SOURCE);
    let id = velme_test_support::goal_id(&program, "Score");
    let unaffected = || {
        (
            crate::anthropic_codec::input_version(&options, program.version()),
            crate::openai_codec::input_version(&options),
            velme_ir::contract_key(&program, id).expect("contract"),
        )
    };
    let baseline = unaffected();
    let version = Paste::new(options.clone(), |_| None).input_version().to_owned();
    assert_eq!(version, options.input_version_with_recipe(&envelope));
    assert_ne!(version, baseline.0);
    assert_ne!(version, baseline.1);
    super::assert_construction_rekeys(&options, &envelope);
    for (field, edit) in [
        ("instruction", json!("Return one body.")),
        ("retry", json!("Again: ")),
        ("diagnostics", json!(crate::paste::MAX_DIAGNOSTICS + 1)),
        ("format", json!("code@line/column,...")),
        ("schema", json!({"type":"object"})),
    ] {
        let mut changed = envelope.clone();
        changed["paste"][field] = edit;
        super::assert_rekeys(&options, &envelope, [changed]);
        assert_eq!(unaffected(), baseline);
    }
}

#[test]
fn paste_request_and_retry_goldens() {
    use crate::{
        SynthProvider,
        paste::{Paste, extract},
    };
    let body = r#"{"body":"return player.score"}"#;
    assert_eq!(extract(body).as_deref(), Some(body));
    let program = velme_test_support::program(SOURCE);
    // P7b3b review #9: backticks inside a body are literal data.
    let literal = r#"{"body":"return \"```\""}"#;
    assert_eq!(extract(literal).as_deref(), Some(literal));
    let fence = format!("```json\n{body}\n```");
    assert_eq!(extract(&format!("Here\n{fence}\nDone")).as_deref(), Some(body));
    for label in ["", "notation", "velme", "json"] {
        let fenced = format!("```{label}\r\n{literal}\r\n```");
        assert_eq!(extract(&fenced).as_deref(), Some(literal));
    }
    for bad in [
        format!("```python\n{body}\n```"),
        format!("```\n{body}"),
        format!("```\n{body}\n{body}\n```"),
        format!("{fence}\n{body}"),
        format!("inline{fence}"),
        format!("{fence}trailing"),
        // P7b3b review #5: batch framing without a colon.
        format!("BATCH 1 OF 2\n{fence}"),
        format!("{fence}\n{fence}"),
        format!("{body}{body}"),
        format!("{body}\n{fence}"),
        format!("[{body}]"),
        format!("```json\n{body}"),
        format!("Question: why?\n{fence}"),
        r#"{"question":"why?"}"#.into(),
        r#"{"body":"return 1","question":"why?"}"#.into(),
        r#"{"batch":[{"body":"return 1"}]}"#.into(),
        r#"{"body":{}}"#.into(),
        r#"{"body":"return 1","body":"return 2"}"#.into(),
    ] {
        assert!(extract(&bad).is_none(), "{bad}");
    }
    let mut versions = BTreeMap::new();
    let limits = SynthLimits::new(Fingerprint::of(&json!("paste")).expect("key"));
    for goal in ["Score", "Summary"] {
        for history in [RetryHistory::Latest, RetryHistory::All] {
            let paste = Paste::new(
                SynthOptions {
                    retry_history: history,
                    ..Default::default()
                },
                |_| None,
            );
            let mut request =
                build_request(&program, velme_test_support::goal_id(&program, goal), SOURCE).expect("request");
            let mut bodies = Vec::new();
            let initial = paste.render(&request, &limits).expect("initial").copy_text();
            // P7b3b review #8: neither the shared template nor full schema can offer questions.
            let shared = crate::prompt::render_with(&request, &SynthOptions::default().prompt())
                .expect("shared bytes")
                .first_turn();
            assert!(shared.contains("question"));
            assert!(!initial.contains("question"));
            assert!(
                initial.contains(
                    shared
                        .split_once("Notation:")
                        .expect("shared grammar and task")
                        .1
                        .trim_end()
                )
            );
            let full = Paste::new(
                SynthOptions {
                    schema_in_prompt: crate::options::SchemaInPrompt::Full,
                    ..Default::default()
                },
                |_| None,
            );
            let full = full.render(&request, &limits).expect("full").copy_text();
            assert!(!full.contains("question"));
            assert!(full.contains(r#""required":["body"]"#));
            bodies.push(initial);
            bodies.push(full);
            for mut feedback in attempts(ReplyFormat::Notation) {
                feedback.reply = "PROTECTED_SENTINEL".into();
                feedback.diagnostics[0].quote = vec!["PROTECTED_SENTINEL".into()];
                request.attempts.push(feedback);
                let rendered = paste.render(&request, &limits).expect("render");
                assert_eq!(rendered.feedback.to_string(), "VL0401@1:15,VL0503");
                assert_eq!(
                    rendered.copy_text(),
                    format!("{}\nRetry: VL0401@1:15,VL0503", bodies[0])
                );
                assert!(!rendered.copy_text().contains("PROTECTED_SENTINEL"));
                bodies.push(rendered.copy_text());
            }
            assert!(bodies.len() > 2 && bodies[0] != bodies[2]);
            // Changing either the initial task or a retry must fail even while blessing.
            let entry = |turns: &[String]| {
                json!({"paste": {
                    "render_digest": Fingerprint::of(&json!(turns)).expect("digest").to_string(),
                    "input_version": paste.input_version()
                }})
            };
            let original = entry(&bodies);
            for index in [0, 2] {
                let mut edited = bodies.clone();
                edited[index].push('!');
                assert_eq!(
                    needs_bless(&original, &entry(&edited), true),
                    Err("model-visible rendering changed: bump RECIPE_ID or prompt-N")
                );
            }
            versions.insert(format!("paste/{goal}/{history:?}"), original["paste"].clone());
        }
    }
    check_recipe_golden(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/paste-recipe-golden.json"),
        &json!(versions),
        "VELME_BLESS",
    );
}

#[cfg(feature = "provider-external")]
fn selection_probe(source: &str, name: &str) -> Value {
    let program = velme_test_support::program(source);
    let goal = velme_test_support::goal_id(&program, name);
    let request = build_request(&program, goal, source).expect("request");
    let key = velme_ir::contract_key(&program, goal).expect("key");
    let cases = crate::test_inputs(&program, goal, source, key, &[]).expect("cases");
    assert!(!cases.inputs.is_empty());
    let recipe = super::Recipe::for_language(program.version());
    let mut row = json!({
        "contract":key,
        "cases":cases.inputs.iter().map(|case| &case.json).collect::<Vec<_>>(),
        "grammar":recipe.grammar,
        "recipe":recipe.id,
        "prompt":crate::prompt::prompt_for(recipe),
    });
    let limits = SynthLimits::new(key);
    // Hash the actual wire bytes, including whitespace, before any JSON parsing.
    let digest = |wire: String| Fingerprint::of_bytes(wire.as_bytes()).hex();
    for format in [ReplyFormat::Notation, ReplyFormat::IrJson] {
        let mut request = request.clone();
        let options = SynthOptions {
            reply_format: format,
            ..Default::default()
        };
        let mut a = AnthropicConfig::new("probe-model");
        a.options = options.clone();
        let mut o = OllamaConfig::new("probe-model");
        o.options = options.clone();
        use crate::{External, ExternalConfig, ExternalUrl, SynthBackend};
        use velme_test_support::mock::{MockResponse, MockServer};

        let version = program.version();
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        let tags = MockServer::start([MockResponse::ollama_tags(&[("probe-model:latest", "sha256:1234")])]);
        o.url = Some(ExternalUrl::parse(tags.url()).expect("tags URL"));
        let ollama = Ollama::new(o);
        let describe = MockServer::start([MockResponse::ok(
            r#"{"backend":"probe","backend_version":"1","reply_formats":["notation","ir-json"]}"#,
        )]);
        let mut config = ExternalConfig::new(ExternalUrl::parse(describe.url()).expect("describe URL"));
        config.reply_format = format;
        let mut output = json!({});
        for (label, identity) in [
            (
                "anthropic",
                runtime
                    .block_on(Anthropic::new(a.clone()).identify_for_language(version))
                    .expect("anthropic"),
            ),
            (
                "ollama",
                runtime.block_on(ollama.identify_for_language(version)).expect("tags"),
            ),
            (
                "external_identity",
                runtime
                    .block_on(External::new(config).identify_for_language(version))
                    .expect("describe"),
            ),
            (
                "responses",
                crate::openai_codec::identity("probe-model", &options, version),
            ),
        ] {
            let input_version = crate::goal_input_version(&identity.input_version, &request.builtins_version);
            let synthesis = velme_ir::Synthesis {
                input_version: &input_version,
                compiler_version: "0.5.0",
                provider: &identity.provider,
                model: &identity.model,
            };
            output[label] = json!({"version":input_version,"provider":identity.provider,"model":identity.model,
                "key":velme_ir::synthesis_key(key,&synthesis).expect("synthesis")});
        }
        let render = |request: &crate::SynthRequest| {
            json!({
                "anthropic":digest(a.request_body(request,&limits).expect("messages")),
                "external":digest(velme_ir::to_canonical_string(&request.clone().for_external(format,version)).expect("external")),
                "ollama":digest(ollama.request_body(request,&limits).expect("chat")),
                "responses":digest(crate::openai_codec::request_body("probe-model",&options,request).expect("responses")),
            })
        };
        output["first"] = render(&request);
        output["external"] = output["first"]["external"].clone();
        let ir = velme_ir::Request {
            program: &program,
            goal,
            calls: &[],
            origin: velme_ir::Origin::Candidate,
        };
        let rejection = match format {
            ReplyFormat::Notation => {
                let text = "def f(x) -> Number:\n    return x\nreturn f(n)";
                let rejected = crate::notation::lower(text, &request, &ir).expect_err("missing annotation");
                assert_eq!(rejected.rule, crate::notation::Rule::Annotation);
                Rejection::notation(&json!({"body":text}).to_string(), text, &rejected)
            }
            ReplyFormat::IrJson => {
                let body = json!({"kind":"input","name":"missing"});
                let invalid = request.assemble(&body).expect("assemble");
                let errors = velme_ir::validate_detailed(&invalid, &ir).expect_err("unknown input");
                Rejection::invalid(&json!({"body":body}).to_string(), &errors, &request, format)
            }
        };
        request.attempts.push(rejection.feedback());
        let prompt = crate::render_with(&request, &options.prompt()).expect("retry");
        let retry = prompt.retries.iter().map(|turn| &turn.text).collect::<Vec<_>>();
        assert!(!retry.is_empty());
        if format == ReplyFormat::Notation {
            assert!(
                retry.iter().any(|s| s.contains("annotate every parameter")),
                "{retry:?}"
            );
        }
        output["retry"] = json!(retry);
        output["second"] = render(&request);
        for provider in ["anthropic", "ollama", "responses", "external"] {
            let first = output["first"][provider].as_str().expect("first digest");
            let second = output["second"][provider].as_str().expect("retry digest");
            assert_ne!(first, second);
        }
        row[format.name()] = output;
    }
    row
}

#[cfg(feature = "provider-external")]
#[test]
fn older_header_requests_and_cases() {
    let mut rows = BTreeMap::new();
    for (case, header, effects) in [
        ("default", "", ""),
        ("03", "language: velme/0.3\n", ""),
        ("04", "language: velme/0.4\n", ""),
        ("05", "language: velme/0.5\n", ""),
        ("send", "language: velme/0.5\n", "    effects send\n"),
    ] {
        let source = format!(
            "{header}goal Child(n: Number) -> Number:
    plan: \"Return n.\"
    check:
        - result == n

goal Parent(n: Number) -> Number:
{effects}    call:
        child = Child(n)
    plan: \"Return child.\"
    check:
        - result == n
"
        );
        for name in ["Child", "Parent"] {
            rows.insert(format!("{case}/{name}"), selection_probe(&source, name));
        }
    }
    let bytes = serde_json::to_string_pretty(&rows).expect("golden") + "\n";
    assert_eq!(bytes, include_str!("../../tests/older-requests.json"));
}

#[cfg(feature = "provider-external")]
#[test]
fn ac_synth_141_api_recipe_and_requests_are_pinned_separately() {
    older_header_requests_and_cases();
    let source = "language: velme/0.6\ngoal Child(n: Number) -> Number:\n    plan: \"Return n.\"\n";
    let row = selection_probe(source, "Child");
    assert_eq!(row["grammar"], "8");
    assert_eq!(row["recipe"], "recipe-12");
    assert!(row["prompt"].as_str().expect("prompt").starts_with("prompt-4:"));
    let hint = "annotate every parameter and the result: `def f(n: Number) -> Number:`; types are `Number`, `Text`, `Boolean`, `Date`, `Instant`, `list[T]`, `dict[K, V]`, `T | None` or a record name";
    assert!(
        row["notation"]["retry"]
            .as_array()
            .expect("turns")
            .iter()
            .any(|turn| turn.as_str().expect("turn").contains(hint))
    );
    assert!(!include_str!("../../tests/older-requests.json").contains("dict[K, V]"));
    let p = velme_test_support::program(source);
    let request = build_request(&p, velme_test_support::goal_id(&p, "Child"), source).expect("request");
    assert_eq!(request.ir_version, "0.5");
    let committed =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../velme-ir/schema/ir-0.5.json")).expect("IR schema");
    let schema: Value = serde_json::from_slice(&committed).expect("JSON");
    assert_eq!(request.output_schema, crate::schema::body_schema(&schema, &[]));
    let sending = selection_probe(&source.replace("    plan:", "    effects send\n    plan:"), "Child");
    let mut probes = json!({});
    for format in [ReplyFormat::Notation, ReplyFormat::IrJson] {
        let wire = &row[format.name()];
        for provider in ["anthropic", "ollama", "responses", "external"] {
            let label = if provider == "external" {
                "external_identity"
            } else {
                provider
            };
            let identity = &wire[label];
            let version = identity["version"].as_str().expect("identity");
            if provider != "external" {
                assert!(version.starts_with("prompt-4:"));
            }
            assert_eq!(version.ends_with("notation@8"), format == ReplyFormat::Notation);
            assert_eq!(identity["version"], sending[format.name()][label]["version"]);
            probes[format!("{provider}/{}", format.name())] = json!({
                "input_version":version,
                "identity":identity,
                "send_key":sending[format.name()][label]["key"],
                "render_digest":[wire["first"][provider],wire["second"][provider],
                    sending[format.name()]["first"][provider],sending[format.name()]["second"][provider]],
            });
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/recipe-06-golden.json");
    check_recipe_golden(&path, &probes, "VELME_BLESS_API_RECIPE");
    assert_eq!(
        probes,
        serde_json::from_slice::<Value>(&std::fs::read(path).expect("recipe")).expect("JSON")
    );
}

#[test]
fn pure_goals_cannot_use_send_even_with_the_api_catalog() {
    use velme_diagnostics::Code;
    for header in ["0.3", "0.4", "0.5", "0.6"] {
        let source = format!("language: velme/{header}\ngoal Pure() -> Boolean:\n    plan: \"Return true.\"\n");
        let p = velme_test_support::program(&source);
        let goal = velme_test_support::goal_id(&p, "Pure");
        let request = build_request(&p, goal, &source).expect("request");
        assert!(request.effect_operations.is_empty());
        for reply_format in [ReplyFormat::Notation, ReplyFormat::IrJson] {
            let options = SynthOptions {
                reply_format,
                ..Default::default()
            };
            let text = crate::render_with(&request, &options.prompt())
                .expect("prompt")
                .first_turn();
            assert!(!text.contains("notify"));
            assert!(!text.contains("post_json"));
        }
        let args = ["alerts", "{}", "event"].map(|value| json!({"kind":"literal","type":{"t":"Text"},"value":value}));
        let validation = velme_ir::Request {
            program: &p,
            goal,
            calls: &[],
            origin: velme_ir::Origin::Candidate,
        };
        let notation = crate::notation::lower(r#"return notify("alerts", "{}", "event")"#, &request, &validation)
            .expect("notation");
        for (format, body) in [
            (ReplyFormat::IrJson, json!({"kind":"effect","op":"notify","args":args})),
            (ReplyFormat::Notation, json!(notation.body)),
        ] {
            let ir = request.assemble(&body).expect("IR");
            let errors = velme_ir::validate_detailed(&ir, &validation).expect_err("send is undeclared");
            if header == "0.6" {
                assert_eq!(errors[0].stage, "capabilities");
                assert_eq!(errors[0].diagnostic.code, Code::CapabilityDenied, "{errors:?}");
                let rejection = Rejection::invalid(&json!({"body":body}).to_string(), &errors, &request, format);
                assert_eq!(
                    rejection.help(),
                    "add `send` to the goal's `effects` line, or take the need out of the plan"
                );
            } else {
                assert_eq!(errors[0].stage, "names");
                assert_eq!(errors[0].diagnostic.code, Code::IRInvalid);
                if format == ReplyFormat::IrJson {
                    assert!(
                        errors[0].diagnostic.message.contains("no effect operation called"),
                        "{errors:?}"
                    );
                }
            }
        }
        let definition = "def notify(x: Boolean) -> Boolean:\n    return x\nreturn notify(True)";
        let local = crate::notation::lower(definition, &request, &validation);
        let body = json!({"kind":"letfn","fns":[{"name":"notify","params":[["x",{"t":"Boolean"}]],
            "output":{"t":"Boolean"},"body":{"kind":"local","name":"x"}}],
            "body":{"kind":"apply","fn":"notify","args":[{"kind":"literal","type":{"t":"Boolean"},"value":true}]}});
        let function = velme_ir::validate_detailed(&request.assemble(&body).expect("IR"), &validation);
        if header == "0.6" {
            assert_eq!(
                local.expect_err("reserved operation").rule,
                crate::notation::Rule::Binding
            );
            let errors = function.expect_err("reserved operation");
            assert_eq!(errors[0].stage, "names");
            assert_eq!(errors[0].diagnostic.code, Code::IRInvalid);
            assert!(
                errors[0].diagnostic.message.contains("an effect operation"),
                "{errors:?}"
            );
        } else {
            local.expect("available function name");
            function.expect("available function name");
        }
    }
}

#[test]
fn api_send_goal_exposes_and_accepts_outbound_operations() {
    let source = "language: velme/0.6\ngoal Send() -> Boolean:\n    effects send\n    plan: \"Notify.\"\n";
    let p = velme_test_support::program(source);
    let goal = velme_test_support::goal_id(&p, "Send");
    let request = build_request(&p, goal, source).expect("request");
    for reply_format in [ReplyFormat::Notation, ReplyFormat::IrJson] {
        let options = SynthOptions {
            reply_format,
            ..Default::default()
        };
        let text = crate::render_with(&request, &options.prompt())
            .expect("prompt")
            .first_turn();
        assert!(text.contains("notify("));
        assert!(text.contains("post_json("));
    }
    let ir = velme_ir::Request {
        program: &p,
        goal,
        calls: &[],
        origin: velme_ir::Origin::Candidate,
    };
    crate::notation::lower(r#"return notify("alerts", "{}", "event")"#, &request, &ir).expect("send notation");
}
