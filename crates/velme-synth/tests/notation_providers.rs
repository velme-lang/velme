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
use velme_test_support::{goal_id, program};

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
        "- `def f(n: Number) -> Number:` blocks come first, every parameter and the result typed; prefer comprehensions, `def` only for recursion."
    ));
    assert!(flat.contains(
        "Types: `Number`, `Text`, `Boolean`, `list[T]` (never `List<T>`), `dict[K, V]`, `T | None`, or record names."
    ));
    assert!(flat.contains("use `Type(field=value)`, never `field: value`"));
    // One example, a recursive `def` whose body is the one string.
    assert!(
        flat.contains(r#"{"body":"def f(k: Number) -> Number:\n return 1 if k <= 1 else k * f(k - 1)\nreturn f(n)"}"#)
    );
    // Grammar 1 said no `def`, and the budgets of AC-SYNTH-55 still hold.
    assert!(!flat.contains("No loops, `def`"));
    let body = anthropic(SchemaInPrompt::Summary);
    assert!(body.to_string().len() <= 7_168);
    let fixed = body["system"].to_string().len() + body["tools"].to_string().len() + prompt.prefix.len();
    assert!(fixed <= 5_795, "{fixed}");
}

#[test]
fn ac_synth_55_leaf_prompt_and_fixed_prefix_meet_the_byte_budgets() {
    let body = anthropic(SchemaInPrompt::Summary);
    assert!(body.to_string().len() <= 7_168, "{}", body.to_string().len());
    let program = program(SOURCE);
    let request = build_request(&program, goal_id(&program, "FindBadge"), SOURCE).expect("request");
    let options = SynthOptions {
        reply_format: ReplyFormat::Notation,
        ..SynthOptions::default()
    };
    let prompt = render_with(&request, &options.prompt()).expect("prompt");
    let fixed = body["system"].to_string().len() + body["tools"].to_string().len() + prompt.prefix.len();
    assert!(fixed <= 5_795, "{fixed}");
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
            assert_eq!(identity.expect("identity").input_version, "0.2+reply_format=notation@4");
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
        (ReplyFormat::Notation, 6309, 6814, 5184, 5679),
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
                505
            } else {
                550
            }
        );
        assert_eq!(
            prefix_after - prefix_before,
            if reply_format == ReplyFormat::Notation {
                495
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
                "`if len(fields) < 4: return …`",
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
            assert!(fixed <= 5795);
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
