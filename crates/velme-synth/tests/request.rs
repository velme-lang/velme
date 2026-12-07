//! The synthesis request, its schema and the reply schema (`compiler/22` §3.1, §4, R-SYNTH-10).
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::Path;

use serde_json::{Value, json};
use velme_diagnostics::Code;
use velme_synth::{
    REQUEST_VERSION, SynthRequest, TaskKind, build_request, reply_schema, request_schema, schema_summary,
};
use velme_test_support::{goal_id, program, read, repo};

/// The golden goals: a leaf with a check and examples, and a composite over two children.
const SOURCE: &str = "language: velme/0.3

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

fn request(goal: &str) -> SynthRequest {
    let program = program(SOURCE);
    build_request(&program, goal_id(&program, goal), SOURCE).expect("a request")
}

#[test]
fn date_reply_schema_and_catalog_follow_the_language_version() {
    let source = SOURCE.replacen("velme/0.3", "velme/0.4", 1);
    let program = program(&source);
    let goal = goal_id(&program, "FindBadge");
    let mut modern = build_request(&program, goal, &source).expect("request");
    let legacy = request("FindBadge");
    assert!(modern.builtins.iter().any(|builtin| builtin.name == "date"));
    assert!(!legacy.builtins.iter().any(|builtin| builtin.name == "date"));
    assert!(modern.output_schema.to_string().contains(r#""const":"Date""#));
    assert!(!legacy.output_schema.to_string().contains(r#""const":"Date""#));
    // F4: the type gate comes from the language version, even without advertised builtins.
    modern.builtins.clear();
    for (request, version) in [(legacy, velme_sema::LanguageVersion::V03), (modern, program.version())] {
        let round_trip = request
            .clone()
            .for_external(velme_synth::ReplyFormat::Notation, version)
            .for_external(velme_synth::ReplyFormat::IrJson, version);
        assert_eq!(round_trip, request);
    }
}

/// P6d1a: pin the 0.3 contract, the IR JSON request (which carries no notation or recipe id),
/// and every generated input in order.
#[test]
fn velme_03_stability() {
    let program = program(SOURCE);
    let goal = goal_id(&program, "FindBadge");
    let key = velme_ir::contract_key(&program, goal).expect("contract key");
    let request = build_request(&program, goal, SOURCE).expect("request");
    let request = serde_json::to_vec(&request).expect("request bytes");
    let generated = velme_synth::test_inputs(&program, goal, SOURCE, key, &[]).expect("generated inputs");
    let inputs: Vec<_> = generated.inputs.iter().map(|input| &input.json).collect();
    let inputs = serde_json::to_vec(&inputs).expect("input bytes");
    assert_eq!(
        [
            key.to_string(),
            blake3::hash(&request).to_hex().to_string(),
            blake3::hash(&inputs).to_hex().to_string(),
        ],
        [
            "b3:1313faaff8237c34eb9122c7e84f9ef2ae7cec2e34009e2d1f86c5821272f4ec",
            "45213a1cc22801da35a85dbd19555a57a7950ee63cbec87cb8cb8e1cad4db8de",
            "f6ff9a7fde243c6622dd7fd7b4a0722a3ecaeb29e6aefb31a576915b20d1c362",
        ],
    );
}

/// The request, with the reply schema (checked on its own) left out of the snapshot.
fn shown(request: &SynthRequest) -> Value {
    let mut shown = serde_json::to_value(request).expect("serializes");
    shown["output_schema"] = json!("<reply schema>");
    shown
}

fn pretty(request: &SynthRequest) -> String {
    serde_json::to_string_pretty(&shown(request)).expect("prints")
}

/// A leaf request holds the signature, reachable types, plan, checks with their lowered IR, examples with literal
/// values, the budget and the builtins (`compiler/22` §4); a composite one adds the call bindings, with the children's
/// signatures and never their IR.
#[test]
fn a_request_is_the_structured_form_of_the_prompt_table() {
    insta::assert_snapshot!("leaf_request", pretty(&request("FindBadge")));
    insta::assert_snapshot!("composite_request", pretty(&request("Summary")));
    let leaf = request("FindBadge");
    assert_eq!(
        (leaf.task, leaf.request_version.as_str()),
        (TaskKind::Leaf, REQUEST_VERSION)
    );
    assert_eq!(request("Summary").task, TaskKind::Composite);
    assert_eq!(leaf.output_schema, reply_schema());
}

/// Nothing is synthesized for a wired goal (D-4).
#[test]
fn a_wired_goal_has_no_request() {
    let program = program(SOURCE);
    let error = build_request(&program, goal_id(&program, "Wired"), SOURCE).expect_err("no request");
    assert_eq!(error.code, Code::InternalError);
}

/// The request hash is the BLAKE3 of the canonical JSON: the same for the same request, different for another (R-SYNTH-43).
#[test]
fn the_request_hash_follows_the_request() {
    let first = request("FindBadge");
    assert_eq!(first.hash().expect("hash"), request("FindBadge").hash().expect("hash"));
    let mut edited = first.clone();
    edited.plan.push_str(" Also, be kind.");
    assert_ne!(first.hash().expect("hash"), edited.hash().expect("hash"));
    assert!(first.hash().expect("hash").to_string().starts_with("b3:"));
}

#[test]
fn text_csv_prompting_includes_the_catalog_and_overloads() {
    use velme_builtins::{CATALOG, Function};

    let request = request("FindBadge");
    for function in [
        Function::Trim,
        Function::Lower,
        Function::Upper,
        Function::Replace,
        Function::StartsWith,
        Function::EndsWith,
        Function::Join,
        Function::SplitCsv,
        Function::ParseNumber,
        Function::At,
        Function::Slice,
        Function::ToFixed,
    ] {
        let builtin = CATALOG
            .iter()
            .find(|b| b.function == Some(function))
            .expect("catalog entry");
        assert!(
            request.builtins.iter().any(|b| b.name == builtin.name),
            "{} is prompted (R-SYNTH-81)",
            builtin.name
        );
    }
    for (function, signatures) in [
        (
            Function::Contains,
            vec![
                "(List<T>, T) -> Boolean",
                "(Text, Text) -> Boolean",
                "(Map<T, U>, T) -> Boolean",
            ],
        ),
        (
            Function::Round,
            vec![
                "(Number) -> Number",
                "(Number, Number) -> Number",
                "(Number, Number, Text) -> Number",
            ],
        ),
        (Function::ToText, vec!["(Number) -> Text", "(Text) -> Text"]),
    ] {
        let builtin = CATALOG
            .iter()
            .find(|b| b.function == Some(function))
            .expect("catalog entry");
        let prompted = request
            .builtins
            .iter()
            .find(|b| b.name == builtin.name)
            .expect("old builtin");
        assert_eq!(prompted.signatures, signatures, "{} overloads", builtin.name);
    }
}

/// The committed `velme-synth-request` schema is the generated one (`compiler/22` §3.2, like AC-IR-01), and a message
/// round-trips through it.
#[test]
fn the_committed_request_schema_matches_the_generated_one() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema/synth-request-0.2.json");
    let generated = serde_json::to_string_pretty(&request_schema()).expect("schema serializes") + "\n";
    if std::env::var_os("VELME_BLESS").is_some() {
        std::fs::write(&path, &generated).expect("schema file is writable");
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == generated,
        "{} is stale: regenerate it with `VELME_BLESS=1 cargo test -p velme-synth --test request` and review the diff",
        path.display()
    );
    let request = request("FindBadge");
    let text = velme_ir::to_canonical_string(&request).expect("canonical");
    let back: SynthRequest = velme_ir::from_json_str(&text).expect("parses");
    assert_eq!(back, request);
    assert_eq!(request.request_version, REQUEST_VERSION);
}

/// A2: body-only types cannot enter any request signature position, even through lists and optionals (R-IR-33).
#[test]
fn a2_request_signatures_exclude_body_only_types_recursively() {
    // No JSON Schema validator is a workspace dependency; follow the committed type alternatives and their refs.
    fn schema_accepts_type(schema: &Value, shape: &Value, ty: &Value) -> bool {
        let reference = shape["$ref"].as_str().expect("a type reference");
        let definition = schema
            .pointer(reference.strip_prefix('#').expect("a local reference"))
            .expect("the referenced definition");
        let alternatives = definition["oneOf"].as_array().expect("closed type alternatives");
        let Some(alternative) = alternatives
            .iter()
            .find(|item| item["properties"]["t"]["const"] == ty["t"])
        else {
            return false;
        };
        match alternative.pointer("/properties/of") {
            Some(inner) => schema_accepts_type(schema, inner, &ty["of"]),
            None => true,
        }
    }

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema/synth-request-0.2.json");
    let schema: Value = serde_json::from_str(&read(&path)).expect("committed schema");
    for (path, target) in [
        ("/properties/signature/$ref", "Signature"),
        ("/$defs/Signature/properties/params/items/$ref", "Param"),
        ("/properties/types/items/$ref", "RecordType"),
        ("/$defs/RecordType/properties/fields/items/$ref", "Param"),
        ("/properties/locals/items/$ref", "LocalBinding"),
        ("/$defs/LocalBinding/properties/child/$ref", "Signature"),
    ] {
        assert_eq!(
            schema.pointer(path),
            Some(&json!(format!("#/$defs/{target}"))),
            "{path}"
        );
    }

    let base = serde_json::to_value(request("Summary")).expect("request JSON");
    for (path, schema_path) in [
        ("/signature/params/0/type", "/$defs/Param/properties/type"),
        ("/signature/output", "/$defs/Signature/properties/output"),
        ("/types/0/fields/0/type", "/$defs/Param/properties/type"),
        ("/locals/0/type", "/$defs/LocalBinding/properties/type"),
        ("/locals/0/child/params/0/type", "/$defs/Param/properties/type"),
        ("/locals/0/child/output", "/$defs/Signature/properties/output"),
    ] {
        let shape = schema.pointer(schema_path).expect("a signature type schema");
        assert_eq!(shape["$ref"], json!("#/$defs/SignatureType"), "{schema_path}");
        for tag in [
            "Number", "Text", "Boolean", "Nothing", "Record", "Domain", "Map", "Entry",
        ] {
            let ty = match tag {
                "Map" | "Entry" => json!({"t":tag, "key":{"t":"Text"}, "value":{"t":"Number"}}),
                "Record" | "Domain" => json!({"t":tag, "name":"Player"}),
                _ => json!({"t":tag}),
            };
            for ty in [
                ty.clone(),
                json!({"t":"List", "of":ty.clone()}),
                json!({"t":"Optional", "of":ty.clone()}),
                json!({"t":"List", "of":{"t":"Optional", "of":{"t":"List", "of":ty}}}),
            ] {
                let allowed = !matches!(tag, "Map" | "Entry");
                let mut document = base.clone();
                *document.pointer_mut(path).expect("the signature position") = ty.clone();
                assert_eq!(
                    serde_json::from_value::<SynthRequest>(document).is_ok(),
                    allowed,
                    "{path}: {ty}"
                );
                assert_eq!(schema_accepts_type(&schema, shape, &ty), allowed, "schema {path}: {ty}");
            }
        }
    }
}

/// The reply is one IR goal or one question object (R-SYNTH-10), and every `$ref` in the schema resolves.
#[test]
fn the_reply_schema_accepts_an_ir_goal_or_a_question() {
    let schema = reply_schema();
    assert_eq!(schema["oneOf"].as_array().map(Vec::len), Some(2));
    fn refs(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(Value::String(target)) = map.get("$ref") {
                    out.push(target.clone());
                }
                map.values().for_each(|v| refs(v, out));
            }
            Value::Array(items) => items.iter().for_each(|v| refs(v, out)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    refs(&schema, &mut found);
    assert!(found.len() > 4);
    for target in found {
        let pointer = target.strip_prefix('#').expect("a local reference");
        assert!(schema.pointer(pointer).is_some(), "{target} doesn't resolve");
    }
    assert_eq!(schema["$defs"]["Question"]["required"], json!(["question"]));
}

/// The schema summary has one line per IR node kind a body may hold, which is every kind but `call`, plus the question
/// object (R-SYNTH-35, D-103).
#[test]
fn the_schema_summary_has_a_line_per_node_kind() {
    let lines = schema_summary();
    let ir = velme_ir::schema();
    let kinds = ir["$defs"]["Node"]["oneOf"].as_array().expect("Node is a oneOf").len();
    assert_eq!(lines.len(), kinds - 1 + 1);
    assert!(!lines.iter().any(|l| l.starts_with("- call ")));
    assert!(lines.iter().any(|l| l.starts_with("- literal {")));
    assert!(lines.last().is_some_and(|l| l.starts_with("- question")));
    // Nothing in the golden corpus is needed to read them.
    let _ = read(&repo("examples/beginner/add.velme"));
}

/// An `external` request for `ir-json` is the request as it was; for `notation` it names the format and carries that
/// format's reply schema, a body string or a question, not the IR schema (`compiler/22` §3.2, D-156).
#[test]
fn ac_synth_57_an_external_notation_request_carries_the_notation_reply_schema() {
    let base = request("FindBadge");
    assert_eq!(
        base.clone()
            .for_external(velme_synth::ReplyFormat::IrJson, velme_sema::LanguageVersion::V03),
        base
    );

    let notation = base
        .clone()
        .for_external(velme_synth::ReplyFormat::Notation, velme_sema::LanguageVersion::V03);
    let text = velme_ir::to_canonical_string(&notation).expect("canonical");
    assert!(text.contains(r#""reply_format":"notation""#), "{text}");
    let schema = &notation.output_schema;
    assert!(schema.pointer("/$defs").is_none() && schema["anyOf"].as_array().map(Vec::len) == Some(2));
    assert!(
        schema["anyOf"][0]["required"] == serde_json::json!(["body"]),
        "{schema}"
    );
    // The committed request is a good deal smaller for it.
    let plain = velme_ir::to_canonical_string(&base).expect("canonical");
    assert!(text.len() + 10_000 < plain.len(), "{} vs {}", text.len(), plain.len());
}

/// D2 review #3: a record-domain parameter, also under `List` and `?`, brings its record into the request's types.
#[test]
fn a_record_domain_parameter_reaches_the_request_types() {
    let source = "language: velme/0.3

type Offer where value.price >= 0:
    price: Number

goal Best(offers: List<Offer?>, first: Offer) -> Number:
    plan: \"Return the best price.\"
";
    let program = program(source);
    let request = build_request(&program, goal_id(&program, "Best"), source).expect("a request");
    let names: Vec<&str> = request.types.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Offer"]);
}

/// A program whose goals reach a closed set, a Number domain, a record domain and, only through that domain's
/// condition, a record its constructor builds; comments sit inside the declarations.
const DOMAINS: &str = "language: velme/0.3

type Risk = Text one of \"LOW\", \"HIGH\"  # the bureau's two bands
type Age = Number where value >= 18 and value <= 120
type Floor:
    amount: Number
type Offer where value.price >= Floor(amount: 0).amount:
    # in cents
    price: Number
    risk: Risk
type Plain:
    name: Text

goal Quote(age: Age, offer: Offer) -> Risk:
    plan: \"Rate the offer.\"

goal Name(plain: Plain) -> Text:
    plan: \"Return the name.\"
";

/// AC-SYNTH-62: the request and prompt carry each reachable declaration as written, comments stripped, a record domain
/// once in declaration form (its underlying record stays in `types` for assembly) and a record only a condition
/// constructs; a goal that reaches a domain alone gets the base-in-body rule line.
#[test]
fn ac_synth_62_types_are_full_declarations_and_domain_goals_get_the_rule() {
    let program = program(DOMAINS);
    let request = build_request(&program, goal_id(&program, "Quote"), DOMAINS).expect("a request");
    let declarations: Vec<(&str, &str)> = request
        .declarations
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .collect();
    assert_eq!(
        declarations,
        [
            ("Age", "type Age = Number where value >= 18 and value <= 120"),
            ("Floor", "type Floor:\n    amount: Number"),
            (
                "Offer",
                "type Offer where value.price >= Floor(amount: 0).amount:\n    price: Number\n    risk: Risk"
            ),
            ("Risk", "type Risk = Text one of \"LOW\", \"HIGH\""),
        ]
    );
    // The request's table is the IR goal's (D-166); `Floor`, reached only through a constructor, isn't in it.
    let (_, domains) = velme_ir::goal_tables(&program, goal_id(&program, "Quote")).expect("tables");
    assert_eq!(request.domains, domains);
    assert_eq!(
        request.domains.keys().map(String::as_str).collect::<Vec<_>>(),
        ["Age", "Offer", "Risk"]
    );
    let names: Vec<&str> = request.types.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Offer"]);
    let prompt = velme_synth::render(&request).expect("a prompt");
    let types = prompt.task.split("Types:\n").nth(1).expect("a Types section");
    let types = types.split("\n\nPlan:").next().expect("the section");
    assert_eq!(
        types,
        [
            "type Age = Number where value >= 18 and value <= 120",
            "type Floor:\n    amount: Number",
            "type Offer where value.price >= Floor(amount: 0).amount:\n    price: Number\n    risk: Risk",
            "type Risk = Text one of \"LOW\", \"HIGH\"",
            "Declared types are their base in the body.",
        ]
        .join("\n")
    );
    let plain = build_request(&program, goal_id(&program, "Name"), DOMAINS).expect("a request");
    assert!(plain.declarations.is_empty() && plain.domains.is_empty());
    let prompt = velme_synth::render(&plain).expect("a prompt");
    assert!(!prompt.task.contains("Declared types"), "{}", prompt.task);
    assert!(prompt.task.contains("type Plain = { name: Text }"), "{}", prompt.task);
}

/// AC-SYNTH-62: only the body of a reply is read; the request's `domains`, the compiler's own table, completes the IR
/// (D-166).
#[test]
fn ac_synth_62_the_compiler_table_completes_a_reply() {
    let program = program(DOMAINS);
    let id = goal_id(&program, "Quote");
    let request = build_request(&program, id, DOMAINS).expect("a request");
    let (_, domains) = velme_ir::goal_tables(&program, id).expect("tables");
    let body = json!({"kind": "literal", "type": {"t": "Text"}, "value": "LOW"});
    let assembled: Value = serde_json::from_str(&request.assemble(&body).expect("assembled")).expect("json");
    assert_eq!(assembled["domains"], serde_json::to_value(&domains).expect("table"));
    assert_eq!(
        assembled["domains"]["Risk"],
        json!({"base": {"t": "Text"}, "members": ["LOW", "HIGH"]})
    );
    let request_ir = velme_ir::Request {
        program: &program,
        goal: id,
        calls: &[],
        origin: velme_ir::Origin::Candidate,
    };
    velme_ir::validate(&assembled.to_string(), &request_ir).expect("valid");
}

/// AC-SYNTH-63: the request is version 0.2 against IR and built-ins of this build, with `domains` and `declarations`
/// required in the committed schema (D-166) and empty when no domain is reached.
#[test]
fn ac_synth_63_the_request_is_version_0_2_with_its_declarations() {
    let request = request("FindBadge");
    assert_eq!(
        (
            request.request_version.as_str(),
            request.ir_version.as_str(),
            request.builtins_version.as_str()
        ),
        ("0.2", velme_ir::IR_VERSION, velme_builtins::BUILTINS_VERSION)
    );
    assert_eq!(REQUEST_VERSION, "0.2");
    assert!(request.domains.is_empty() && request.declarations.is_empty());
    let schema = request_schema();
    for member in ["domains", "declarations"] {
        let required = schema["required"].as_array().expect("required");
        assert!(required.contains(&json!(member)), "{member}: {schema}");
        let mut without = serde_json::to_value(&request).expect("json");
        without.as_object_mut().expect("object").remove(member);
        assert!(
            velme_ir::from_json_str::<SynthRequest>(&without.to_string()).is_err(),
            "{member}"
        );
    }
}

/// Review finding: a prelude record reached only by a domain condition has no source to show, so the request lists it
/// among the types, never as an empty declaration.
#[test]
fn review_a_prelude_record_reached_by_a_condition_is_a_type_not_a_blank_declaration() {
    let source = "language: velme/0.3\n\n\
                  type ValidFile = Text where decode_json(value, OutputFile) is not empty\n\n\
                  goal Check(s: ValidFile) -> Boolean:\n    plan: \"Say yes.\"\n";
    let program = program(source);
    let request = build_request(&program, goal_id(&program, "Check"), source).expect("a request");
    assert!(
        !request.declarations.contains_key("OutputFile"),
        "{:?}",
        request.declarations
    );
    assert!(request.declarations.values().all(|text| !text.is_empty()));
    assert!(
        request.types.iter().any(|t| t.name == "OutputFile"),
        "{:?}",
        request.types
    );
}

/// P4k architect review F2 (D-199): an effectful goal's request lists the operations its declared capabilities
/// unlock, as `builtins` entries, so a backend needs no table of its own; a pure goal's request has no such member,
/// and a `write`-only goal, whose capability has no operation, has none either (R-SYNTH-61).
#[test]
fn p4k_f2_effect_operations_follow_the_declared_capabilities() {
    let source = "language: velme/0.3\n\ngoal Read() -> Text:\n    effects read\n    plan: \"p\"\n\n\
                  goal Write() -> Text:\n    effects write\n    plan: \"p\"\n\ngoal Pure() -> Text:\n    plan: \"p\"\n";
    let program = program(source);
    let request = |goal: &str| build_request(&program, goal_id(&program, goal), source).expect("a request");
    let read = serde_json::to_value(request("Read")).expect("serializes");
    assert_eq!(read["effects"], json!(["read"]));
    assert_eq!(
        read["effect_operations"],
        json!([
            {"name": "read_text", "signatures": ["(Text) -> Text?"]},
            {"name": "list_files", "signatures": ["(Text) -> List<Text>"]},
        ])
    );
    for goal in ["Pure", "Write"] {
        let shown = serde_json::to_value(request(goal)).expect("serializes");
        assert!(shown.get("effect_operations").is_none(), "{goal}: {shown}");
    }
    let pure = serde_json::to_value(request("Pure")).expect("serializes");
    assert!(pure.get("effects").is_none(), "{pure}");
    // The member round-trips through the committed schema's type.
    let text = velme_ir::to_canonical_string(&request("Read")).expect("canonical");
    let back: SynthRequest = velme_ir::from_json_str(&text).expect("parses");
    assert_eq!(back, request("Read"));
}
