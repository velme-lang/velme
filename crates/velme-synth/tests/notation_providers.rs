//! Notation provider contracts and prompt budget (R-SYNTH-55..56).
#![allow(clippy::expect_used, clippy::indexing_slicing)]
#![cfg(all(
    feature = "provider-anthropic",
    feature = "provider-ollama",
    feature = "provider-external"
))]

use serde_json::{Value, json};
use velme_synth::{
    Anthropic, AnthropicConfig, External, ExternalConfig, ExternalUrl, Ollama, OllamaConfig, ReplyFormat,
    SchemaInPrompt, SynthBackend, SynthLimits, SynthOptions, build_request, render_with,
};
use velme_test_support::{goal_id, program, read, repo};

const MAX_REQUEST_BYTES: usize = 7_888;
const MAX_PREFIX_BYTES: usize = 6_492;
const SOURCE: &str = include_str!("notation/prompt.velme");

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(future)
}

fn anthropic(schema: SchemaInPrompt) -> Value {
    let program = program(SOURCE);
    let request = build_request(&program, goal_id(&program, "FindBadge"), SOURCE).expect("request");
    let mut config = AnthropicConfig::new("test");
    config.options = SynthOptions {
        reply_format: ReplyFormat::Notation,
        schema_in_prompt: schema,
        ..SynthOptions::default()
    };
    let text = Anthropic::new(config)
        .request_body(&request, &SynthLimits::new(velme_ir::Fingerprint::of_bytes(b"test")))
        .expect("request body");
    serde_json::from_str(&text).expect("JSON")
}

#[test]
fn ac_synth_79_the_notation_prompt_carries_the_def_lines_and_keeps_the_budgets() {
    let program = program(SOURCE);
    let request = build_request(&program, goal_id(&program, "FindBadge"), SOURCE).expect("request");
    let options = SynthOptions {
        reply_format: ReplyFormat::Notation,
        ..SynthOptions::default()
    };
    let prompt = render_with(&request, &options.prompt()).expect("prompt");
    let flat = prompt.prefix.split_whitespace().collect::<Vec<_>>().join(" ");
    // The form line, with every annotation form named.
    assert!(flat.contains(
        "- `def f(n: Number) -> Number:` blocks come first, every parameter and the result typed; prefer comprehensions, `def` only for recursion or repeated work."
    ));
    assert!(flat.contains(
        "Types: `Number`, `Text`, `Boolean`, `list[T]` (never `List<T>`), `dict[K, V]`, `T | None`, or record names."
    ));
    assert!(flat.contains("a record as `Type(field=expr, ...)` with every field."));
    // One example, a recursive `def` whose body is the one string.
    assert!(
        flat.contains(r#"{"body":"def f(k: Number) -> Number:\n return 1 if k <= 1 else k * f(k - 1)\nreturn f(n)"}"#)
    );
    // Grammar 1 said no `def`, and the budgets of AC-SYNTH-55 still hold.
    assert!(!flat.contains("No loops, `def`"));
    let body = anthropic(SchemaInPrompt::Summary);
    assert!(body.to_string().len() <= MAX_REQUEST_BYTES);
    let fixed = body["system"].to_string().len() + body["tools"].to_string().len() + prompt.prefix.len();
    assert!(fixed <= MAX_PREFIX_BYTES, "{fixed}");
}

#[test]
fn ac_synth_55_leaf_prompt_and_fixed_prefix_meet_the_byte_budgets() {
    let body = anthropic(SchemaInPrompt::Summary);
    assert!(
        body.to_string().len() <= MAX_REQUEST_BYTES,
        "{}",
        body.to_string().len()
    );
    let program = program(SOURCE);
    let request = build_request(&program, goal_id(&program, "FindBadge"), SOURCE).expect("request");
    let options = SynthOptions {
        reply_format: ReplyFormat::Notation,
        ..SynthOptions::default()
    };
    let prompt = render_with(&request, &options.prompt()).expect("prompt");
    let fixed = body["system"].to_string().len() + body["tools"].to_string().len() + prompt.prefix.len();
    assert!(fixed <= MAX_PREFIX_BYTES, "{fixed}");
    insta::assert_snapshot!(
        "notation_leaf_prompt",
        prompt
            .first_turn()
            .replace(&velme_synth::prompt_version(), "<prompt_version>")
    );
    let composite = build_request(&program, goal_id(&program, "Summary"), SOURCE).expect("composite");
    let prompt = render_with(&composite, &options.prompt()).expect("prompt");
    assert!(prompt.task.contains("each result below is a name the\nbody reads"));
    insta::assert_snapshot!(
        "notation_composite_prompt",
        prompt
            .first_turn()
            .replace(&velme_synth::prompt_version(), "<prompt_version>")
    );
}

#[test]
fn ac_synth_56_both_providers_constrain_only_a_text_body_or_question() {
    for schema in [SchemaInPrompt::Summary, SchemaInPrompt::Full] {
        let anthropic = anthropic(schema);
        assert_eq!(
            anthropic["tools"][0]["input_schema"]["properties"]["body"],
            json!({"type":"string"})
        );
        let mut config = OllamaConfig::new("test");
        config.options = SynthOptions {
            reply_format: ReplyFormat::Notation,
            schema_in_prompt: schema,
            ..SynthOptions::default()
        };
        let backend = Ollama::new(config);
        let program = program(SOURCE);
        let request = build_request(&program, goal_id(&program, "FindBadge"), SOURCE).expect("request");
        let text = backend
            .request_body(&request, &SynthLimits::new(velme_ir::Fingerprint::of_bytes(b"test")))
            .expect("request body");
        let ollama: Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(
            ollama["format"]["anyOf"][0]["properties"]["body"],
            json!({"type":"string"})
        );
        for body in [anthropic, ollama] {
            let text = body.to_string();
            assert!(!text.contains("$defs"));
            for definition in velme_ir::schema()["$defs"].as_object().expect("definitions").keys() {
                assert!(!text.contains(&format!("\\\"{definition}\\\"")), "{definition}");
            }
        }
    }
}

#[test]
fn ac_synth_60_external_notation_requires_advertising_and_uses_the_grammar_version() {
    use velme_test_support::backend::{Config, Server};
    for supported in [false, true] {
        let server = Server::start(if supported {
            Config::default().listing(json!(["ir-json", "notation"]))
        } else {
            Config::default()
        });
        let mut config = ExternalConfig::new(ExternalUrl::parse(server.url()).expect("URL"));
        config.reply_format = ReplyFormat::Notation;
        let identity = block_on(External::new(config).identify());
        if supported {
            assert_eq!(identity.expect("identity").input_version, "0.2+reply_format=notation@7");
        } else {
            let error = identity.expect_err("unlisted");
            assert_eq!(
                velme_synth::provider_diagnostic(&error, "test", "FindBadge", Default::default()).code,
                velme_diagnostics::Code::BackendFailed
            );
        }
    }
}

#[test]
fn gate_arch_f4_headerless_external_input_version_depends_on_reply_format() {
    use velme_test_support::backend::{Config, Server};

    let source = "goal Hello() -> Text:\n    plan: \"Say hello.\"\n";
    let version = program(source).version();
    let server = Server::start(Config::default().listing(json!(["ir-json", "notation"])));
    for (format, expected) in [
        (ReplyFormat::IrJson, "0.2"),
        (ReplyFormat::Notation, "0.2+reply_format=notation@7"),
    ] {
        let mut config = ExternalConfig::new(ExternalUrl::parse(server.url()).expect("URL"));
        config.reply_format = format;
        let identity = block_on(External::new(config).identify_for_language(version)).expect("identity");
        assert_eq!(identity.input_version, expected);
    }
}

#[test]
fn ac_synth_100_map_prompt_lines_and_token_measure() {
    let program = program(SOURCE);
    let request = build_request(&program, goal_id(&program, "FindBadge"), SOURCE).expect("request");
    let options = SynthOptions {
        reply_format: ReplyFormat::Notation,
        ..SynthOptions::default()
    };
    let prompt = render_with(&request, &options.prompt()).expect("prompt");
    let flat = prompt.prefix.split_whitespace().collect::<Vec<_>>().join(" ");
    for line in [
        "`dict[K, V]`",
        "`{k: v}`, `{k: v for x in xs}`, `m.get(k, default)`, `m.keys()`, `m.values()`, `m.items()`; `group_by(xs, lambda x: key)`",
        "`len(m)` and `k in m` work on dicts; build a dict once with `group_by` or a comprehension and pass it to a `def` as a parameter instead of filtering inside recursion",
    ] {
        assert!(flat.contains(line), "{line}");
    }
    let builtins = prompt.prefix.split_once("Allowed builtins:\n").expect("builtins").1;
    assert!(builtins.contains("- group_by: group_by(xs, lambda x: key)"));
    for omitted in ["- get:", "- keys:", "- values:", "- entries:"] {
        assert!(!builtins.contains(omitted));
    }
    assert!(
        !builtins
            .lines()
            .any(|line| line.starts_with("- ") && line.contains(" | "))
    );
    // Isolate the grammar-3 map additions so later grammar revisions do not change this measurement.
    let text = include_str!("../prompts/notation.txt");
    let annotation = "`dict[K, V]`, ";
    let start = text.find("- Dicts:").expect("map start");
    let end = text[start..].find("- Text:").expect("map end") + start;
    let added = annotation.len() + text[start..end].len();
    // Grammar 3 also shortened the former no-methods restriction.
    let removed = "No methods (`x.f()`), f-strings, subscripts, dicts, sets".len()
        - "No other methods, f-strings, subscripts, sets".len();
    assert_eq!(added - removed, 308);
}

#[test]
fn ac_synth_101_added_ir_schema_token_measure() {
    let schema = velme_ir::schema();
    let defs = &schema["$defs"];
    let mut bytes = 0;
    for (def, names) in [
        ("BodyType", &["Map", "Entry"][..]),
        ("Node", &["group_by", "to_map", "map_lit"][..]),
    ] {
        let variants = defs[def]["oneOf"].as_array().expect("variants");
        for name in names {
            let fragment = variants
                .iter()
                .find(|v| v["properties"][if def == "Node" { "kind" } else { "t" }]["const"] == *name)
                .expect("variant");
            bytes += fragment.to_string().len();
        }
    }
    bytes += defs["MapLambda"].to_string().len();
    // The five variants and their new MapLambda definition are 2,070 bytes, about 518 tokens.
    assert_eq!(bytes, 2070);
}

#[test]
fn ac_synth_110_text_csv_prompt_lines_builtins_and_byte_costs() {
    let program = program(SOURCE);
    let request = build_request(&program, goal_id(&program, "FindBadge"), SOURCE).expect("request");
    for (reply_format, before, after, prefix_before, prefix_after) in [
        // Compare the rewritten grammar-6 reference with the original grammar-6 one (R-SYNTH-89).
        (ReplyFormat::Notation, 6795, 7515, 5660, 6357),
        (ReplyFormat::IrJson, 25936, 26486, 24538, 25076),
    ] {
        let mut config = AnthropicConfig::new("test");
        config.options.reply_format = reply_format;
        let prompt = render_with(&request, &config.options.prompt()).expect("prompt");
        let flat = prompt.prefix.split_whitespace().collect::<Vec<_>>().join(" ");
        let body = Anthropic::new(config)
            .request_body(&request, &SynthLimits::new(velme_ir::Fingerprint::of_bytes(b"test")))
            .expect("body");
        let json: Value = serde_json::from_str(&body).expect("json");
        let fixed = json["system"].to_string().len() + json["tools"].to_string().len() + prompt.prefix.len();
        assert_eq!(json.to_string().len(), after);
        assert_eq!(fixed, prefix_after);
        assert_eq!(
            after - before,
            if reply_format == ReplyFormat::Notation {
                720
            } else {
                550
            }
        );
        assert_eq!(
            prefix_after - prefix_before,
            if reply_format == ReplyFormat::Notation {
                697
            } else {
                538
            }
        );
        let builtins = prompt.prefix.split_once("Allowed builtins:\n").expect("builtins").1;
        for name in ["split_csv", "parse_number", "to_fixed"] {
            assert!(builtins.contains(&format!("- {name}:")), "{name}");
        }
        let methods = [
            "trim",
            "lower",
            "upper",
            "replace",
            "starts_with",
            "ends_with",
            "join",
            "at",
            "slice",
        ];
        if reply_format == ReplyFormat::Notation {
            for line in [
                "`s.strip()`",
                "`s.lower()`",
                "`s.upper()`",
                "`s.replace(a, b)`",
                "`s.startswith(p)`",
                "`s.endswith(p)`",
                "`s.split(sep)`",
                "`sep.join(xs)`",
                "`p in s`",
                "`xs[i]`",
                "`xs[a:b]`",
                "`xs[a:]`",
                "`xs[:b]`",
                "`xs[:]`",
                "`if len(fields) < 4: return ...`",
                "`parse_number(s)` gives Number or None",
                "`f\"{name}: {x:.2f}\"`",
                "`{{` and `}}`",
                "`round(x, 2)` rounds ties away from zero",
                "`\"half_even\"` and the other `decimal` names",
            ] {
                assert!(flat.contains(line), "{line}");
            }
            for name in methods {
                assert!(!builtins.contains(&format!("- {name}:")), "{name}");
            }
            assert!(
                !builtins
                    .lines()
                    .any(|line| line.starts_with("- contains:") && line.contains("(Text"))
            );
            assert!(
                !builtins
                    .lines()
                    .any(|line| line.starts_with("- to_text:") && line.contains("(Text"))
            );
            assert!(fixed <= MAX_PREFIX_BYTES);
        } else {
            for name in methods {
                assert!(builtins.contains(&format!("- {name}:")), "{name}");
            }
            assert!(
                builtins
                    .lines()
                    .any(|line| line.starts_with("- contains:") && line.contains("Text"))
            );
            assert!(
                builtins
                    .lines()
                    .any(|line| line.starts_with("- to_text:") && line.contains("Text"))
            );
        }
    }
}

#[test]
fn ac_synth_115_date_reference_and_clock_row_are_uncached_and_bounded() {
    const MODERN: &str = "language: velme/0.4

type Event:
    due: Date

goal Plain(x: Number) -> Number:
    plan: \"Return x.\"

goal Dates(xs: List<Event>) -> Text:
    plan: \"Return a label.\"

goal NextDay() -> Date:
    plan: \"Return a date.\"

goal DateLabel() -> Text:
    call:
        next_day = NextDay()
    plan: \"Return the date's label.\"

goal Clock() -> Number:
    effects clock
    plan: \"Read the clock.\"

goal DateAndClock(d: Date) -> Date:
    effects clock
    plan: \"Read the clock and compare with d.\"
";
    let modern = program(MODERN);
    let legacy_source = "language: velme/0.3\n\ngoal Plain(x: Number) -> Number:\n    plan: \"Return x.\"\n\ngoal Clock() -> Number:\n    effects clock\n    plan: \"Read the clock.\"\n";
    let legacy = program(legacy_source);
    let limits = SynthLimits::new(velme_ir::Fingerprint::of_bytes(b"date-prompt"));
    for format in [ReplyFormat::Notation, ReplyFormat::IrJson] {
        let mut config = AnthropicConfig::new("test");
        config.options.reply_format = format;
        let backend = Anthropic::new(config);
        let render = |program, source, goal| {
            let request = build_request(program, goal_id(program, goal), source).expect("request");
            let serialized = backend.request_body(&request, &limits).expect("body");
            let json: Value = serde_json::from_str(&serialized).expect("JSON");
            assert_eq!(json.to_string().len(), serialized.len());
            json
        };
        let dated = render(&modern, MODERN, "Dates");
        let plain = render(&modern, MODERN, "Plain");
        let old_plain = render(&legacy, legacy_source, "Plain");
        let clock = render(&modern, MODERN, "Clock");
        let old_clock = render(&legacy, legacy_source, "Clock");
        let child_date = render(&modern, MODERN, "DateLabel");
        let date_and_clock = render(&modern, MODERN, "DateAndClock");
        let content = |envelope: &Value| envelope["messages"][0]["content"].clone();
        for body in [
            &plain,
            &old_plain,
            &clock,
            &old_clock,
            &dated,
            &child_date,
            &date_and_clock,
        ] {
            assert_eq!(content(body)[0], content(&dated)[0]);
            assert!(content(body)[0].get("cache_control").is_some());
            assert!(content(body)[1].get("cache_control").is_none());
        }
        let date_content = content(&dated);
        let task = date_content[1]["text"].as_str().expect("Date task");
        let first = task.find("`Date`: a calendar day").expect("Date type line");
        let block = task.get(first..).expect("Date block");
        // The block is the last of the Types section, which a blank line ends.
        let end = block.find("\n\n").expect("Types section end") + 1;
        let block = block.get(..end).expect("Date block");
        let shared: &[&str] = &["YYYY-MM-DD", "d.year", "d.month", "d.day", "<", "=="];
        let by_format: &[&str] = match format {
            ReplyFormat::Notation => &[
                "timedelta(days=n)",
                "(b - a).days",
                "add_months(d, n)",
                "years_between(a, b)",
                "d.weekday()",
                "- date:",
                "- parse_date:",
                "- end_of_month:",
                "- months_between:",
                "parse_date(s, \"%d/%m/%Y\")",
                "format_date(d,",
                "d.strftime(",
            ],
            // P6d2 fix 1: an `ir-json` goal gets every Date builtin by its IR signature, and none of the Python lines.
            ReplyFormat::IrJson => &[
                "- date: (Number, Number, Number) -> Date",
                "- parse_date: (Text) -> Date? | (Text, Text) -> Date?",
                "- format_date: (Date, Text) -> Text",
                "- add_days: (Date, Number) -> Date",
                "- add_months:",
                "- add_years:",
                "- days_between: (Date, Date) -> Number",
                "- months_between:",
                "- years_between:",
                "- weekday: (Date) -> Number",
                "- end_of_month: (Date) -> Date",
                "- minimum: (List<Date>) -> Date?",
                "- maximum: (List<Date>) -> Date?",
                "- sort_by: (List<T>, (T) -> Date, Boolean)",
                "- to_text: (Date) -> Text",
            ],
        };
        for required in shared.iter().chain(by_format) {
            assert!(block.contains(required), "{required}: {block}");
        }
        if format == ReplyFormat::IrJson {
            for python in ["timedelta", "strftime", "(b - a).days"] {
                assert!(!block.contains(python), "{python}: {block}");
            }
        }
        let mut before = dated.clone();
        before["messages"][0]["content"][1]["text"] = task.replacen(block, "", 1).into();
        let block_bytes = dated.to_string().len() - before.to_string().len();
        let schema_bytes = plain.to_string().len() - old_plain.to_string().len();
        let clock_bytes = clock.to_string().len() - old_clock.to_string().len();
        assert_eq!(content(&plain), content(&old_plain));
        // gate_arch_f5_date_block_and_today_row_have_independent_triggers
        assert!(!content(&clock)[1]["text"].as_str().expect("task").contains(block));
        assert!(!task.contains("- today() -> Date\n"));
        assert!(content(&child_date)[1]["text"].as_str().expect("task").contains(block));
        assert!(
            content(&date_and_clock)[1]["text"]
                .as_str()
                .expect("task")
                .contains(block)
        );
        assert!(
            content(&date_and_clock)[1]["text"]
                .as_str()
                .expect("task")
                .contains("- today() -> Date\n")
        );
        let clock_task = content(&clock);
        let clock_task = clock_task[1]["text"].as_str().expect("clock task");
        assert!(clock_task.contains("- now_ms() -> Number\n- today() -> Date\n"));
        assert!(
            !content(&old_clock)[1]["text"]
                .as_str()
                .expect("task")
                .contains("today()")
        );
        assert_eq!(
            block_bytes,
            if format == ReplyFormat::Notation { 576 } else { 733 },
            "{format:?} Date block"
        );
        assert_eq!(schema_bytes, if format == ReplyFormat::Notation { 0 } else { 370 });
        assert_eq!(clock_bytes - schema_bytes, 19, "{format:?} clock row");
        if format == ReplyFormat::Notation {
            assert!(dated.to_string().len() <= MAX_REQUEST_BYTES + 576);
            assert!(clock.to_string().len() <= MAX_REQUEST_BYTES + 19);
            assert!(date_and_clock.to_string().len() <= MAX_REQUEST_BYTES + 576 + 19);
            let prefix = content(&dated)[0]["text"].as_str().expect("prefix").len();
            assert!(dated["system"].to_string().len() + dated["tools"].to_string().len() + prefix <= MAX_PREFIX_BYTES);
        }
    }
}

#[test]
fn ac_synth_117_renewals_notation_requests_and_generated_inputs_keep_their_bytes() {
    let source = read(&repo("examples/probe/renewals/renewals.velme"));
    let program = program(&source);
    let mut config = AnthropicConfig::new("test");
    config.options.reply_format = ReplyFormat::Notation;
    let backend = Anthropic::new(config);
    let mut observations = Vec::new();
    for goal in &program.goals {
        let id = goal_id(&program, &goal.name);
        let key = velme_ir::contract_key(&program, id).expect("contract key");
        let inputs = velme_synth::test_inputs(&program, id, &source, key, &[]).expect("generated inputs");
        let inputs: Vec<_> = inputs.inputs.iter().map(|input| &input.json).collect();
        let generated = blake3::hash(&serde_json::to_vec(&inputs).expect("input bytes"));
        let notation = if goal.kind == velme_sema::hir::GoalKind::Wired {
            "wired".to_owned()
        } else {
            let request = build_request(&program, id, &source).expect("request");
            let body = backend.request_body(&request, &SynthLimits::new(key)).expect("body");
            if goal.effects.iter().any(|effect| effect == "clock") {
                assert!(body.contains("now_ms()"), "{}", goal.name);
                assert!(!body.contains("today()"), "{}", goal.name);
            }
            blake3::hash(body.as_bytes()).to_string()
        };
        observations.push(format!("{} {key} {generated} {notation}", goal.name));
    }
    assert_eq!(
        observations.join("\n"),
        include_str!("notation/renewals-0.3.hashes").trim_end()
    );
}

#[test]
fn notation_prompt_lowers_every_form() {
    use velme_ir::{Origin, Request, validate_detailed};
    use velme_synth::{build_request, notation};
    let source = r#"language: velme/0.3

type Item:
    title: Text
    stock: Number
    price: Number

type Row:
    field: Number
    f: Number

goal Inline(a: Number, b: Number, c: Boolean, xs: List<Number>, opt: Number?, s: Text, p: Text, rows: List<Row>, row: Row, maybe: Row?, words: List<Text>, sep: Text, x: Number, e: Number, k: Number, v: Number, key: Number, init: Number, default: Number, i: Number, name: Text, line: Text, text: Text, expr: Number) -> Number:
    plan: "Test."

goal Describe(item: Item) -> Text:
    plan: "Describe."

goal ReadItem(line: Text) -> Item:
    plan: "Read."

goal Total(items: List<Item>) -> Number:
    plan: "Total."

goal Fact(n: Number) -> Number:
    plan: "Multiply."
"#;
    let program = program(source);
    let check = |goal, text: &str| {
        let id = goal_id(&program, goal);
        let request = build_request(&program, id, source).expect("request");
        let ir = Request {
            program: &program,
            goal: id,
            calls: &[],
            origin: Origin::Candidate,
        };
        let lowered = notation::lower(text, &request, &ir).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        let assembled = request
            .assemble(&serde_json::to_value(lowered.body).expect("body"))
            .expect("assembly");
        validate_detailed(&assembled, &ir).unwrap_or_else(|e| panic!("{text}: {e:?}"));
    };
    let prompt = include_str!("../prompts/notation.txt");
    assert_eq!(prompt.len(), 4_761);
    // The reference also quotes keywords, forbidden syntax and fragments. Supply the
    // placeholders and their types, leaving each complete expression as printed.
    let mut forms = 0;
    for form in prompt.split('`').skip(1).step_by(2) {
        let setup = match form {
            "result" | "def" | "reduce" | "if" | "elif" | "else" | "return" | "import" | "Number" | "Text"
            | "Boolean" | "list[T]" | "List<T>" | "dict[K, V]" | "T | None" | "**" | "unwrap_or" | "group_by"
            | "decimal" | "T" => continue,
            "s.replace(a, b)" => "a = s\nb = p",
            "group_by(xs, lambda x: x.field).keys()" => "xs = rows",
            "x.field" => "x = row",
            "x is None" | "unwrap_or(x, default)" => "x = opt",
            "unwrap_or(x, d).f" => "x = maybe\nd = row",
            "sep.join(xs)" => "xs = words",
            "m.get(k, default)" | "m.keys()" | "m.values()" | "m.items()" | "len(m)" | "k in m" => "m = {k: v}",
            _ => "",
        };
        let code = match form {
            "name = expr" => format!("{form}\nreturn 0"),
            "return expr" => form.to_owned(),
            "def f(n: Number) -> Number:" => format!("{form}\n    return n\nreturn f(x)"),
            "if x is None: return ..." => format!("x = opt\n{}\nreturn 0", form.replace("...", "1")),
            "if len(fields) < 4: return ..." => format!("fields = words\n{}\nreturn 0", form.replace("...", "1")),
            "Type(field=expr, ...)" => "value = Row(field=expr, f=x)\nreturn 0".to_owned(),
            "+ - * / // %" => "return a + b - a * b / 2 // 2 % 2".to_owned(),
            "+" | "/" => format!("return a {form} b"),
            "and" | "or" => format!("return a if c {form} c else b"),
            "not" => "return a if not c else b".to_owned(),
            "{{" | "}}" => format!("value = f\"{form}\"\nreturn 0"),
            "decode_json(text, T)" => "value = decode_json(text, Row)\nreturn 0".to_owned(),
            _ => format!("{setup}\nvalue = {form}\nreturn 0"),
        };
        check("Inline", &code);
        forms += 1;
    }
    assert!(forms >= 50);
    let examples: Vec<_> = prompt.lines().filter(|line| line.starts_with("{\"body\":")).collect();
    assert_eq!(examples.len(), 4);
    for (goal, line) in ["Describe", "Total", "ReadItem", "Fact"].into_iter().zip(examples) {
        let reply: Value = serde_json::from_str(line).expect("example");
        check(goal, reply["body"].as_str().expect("body"));
    }
}
