//! The JSON value mapping of `language/11` §10 (D-23): decoding against a type and encoding output.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use velme_builtins::limits::MAX_LIST_SIZE;
use velme_builtins::{Number, Value};
use velme_diagnostics::Code;
use velme_diagnostics::Span;
use velme_ir::{
    DecodeError, DecodeProblem, OutputTooBig, ReservedKeys, SHOWN_CHARS, SHOWN_ITEMS, SHOWN_TOTAL, decode_str,
    decode_value, display_value, encode_value, from_json_str,
};
use velme_sema::hir::{FieldDef, Program, RecordType, Type, TypeId};
use velme_sema::{SourceFile, analyze};

const TYPES: &str = "\
type Player:\n    name: Text\n    score: Number\n    best: Number?\n\n\
type Team:\n    players: List<Player>\n    captain: Player?\n";

/// `value` as JSON, which fits the output limit.
fn encode(value: &Value) -> String {
    encode_value(value).expect("fits the output limit")
}

fn program() -> Program {
    let (program, diags) = analyze(&SourceFile::new("types.velme", TYPES));
    assert!(diags.iter().all(|d| !d.is_error()), "{diags:#?}");
    program.expect("a program without errors")
}

fn record(program: &Program, name: &str) -> Type {
    let id = program.types.iter().position(|t| t.name == name).expect("declared");
    Type::Record(TypeId(id))
}

fn decode(text: &str, ty: &Type, program: &Program) -> Result<Value, DecodeError> {
    let json: serde_json::Value = from_json_str(text, ReservedKeys::Reject).expect("JSON");
    decode_value(&json, ty, program)
}

fn reject(text: &str, ty: &Type, program: &Program) -> DecodeError {
    decode(text, ty, program).expect_err("rejected")
}

/// `text` decoded as `ty` and encoded again.
fn round_trip(text: &str, ty: &Type, program: &Program) -> String {
    encode(&decode(text, ty, program).unwrap_or_else(|e| panic!("{text}: {e:?}")))
}

#[test]
fn ac_typ_11_extra_field_and_null_are_invalid_input() {
    let program = program();
    let player = record(&program, "Player");
    let error = reject(
        r#"{"name": "Ada", "score": 3, "best": null, "scroe": 4}"#,
        &player,
        &program,
    );
    assert_eq!(error.code(), Code::InvalidInput);
    assert_eq!(error.pointer(), "/scroe");
    assert_eq!(error.problem.to_string(), "`Player` has no field `scroe`");
    let DecodeProblem::UnknownField { help, .. } = &error.problem else {
        panic!("{error:?}")
    };
    assert!(help.as_deref().is_some_and(|h| h.contains("score")), "{help:?}");

    let error = reject(r#"{"name": "Ada", "score": null, "best": null}"#, &player, &program);
    assert_eq!(error.code(), Code::InvalidInput);
    assert_eq!(error.pointer(), "/score");
    assert_eq!(error.problem.to_string(), "this value isn't Number");

    // A missing key, even for a nullable field (R-TYP-17).
    let error = reject(r#"{"name": "Ada", "score": 1}"#, &player, &program);
    assert_eq!(error.code(), Code::InvalidInput);
    assert_eq!(error.problem.to_string(), "a `Player` needs the field `best`");
    assert_eq!(reject("null", &player, &program).code(), Code::InvalidInput);
}

#[test]
fn ac_typ_14_output_lists_fields_in_declaration_order() {
    let program = program();
    let team = record(&program, "Team");
    let input = r#"{"captain": null, "players": [{"score": 2.50, "best": 7, "name": "Bo"}]}"#;
    assert_eq!(
        round_trip(input, &team, &program),
        r#"{"players":[{"name":"Bo","score":2.5,"best":7}],"captain":null}"#
    );
}

#[test]
fn ac_typ_15_number_input_round_trips_exactly() {
    let program = program();
    for (input, output) in [
        ("0.1", "0.1"),
        ("-0", "0"),
        ("1e2", "100"),
        ("2.50", "2.5"),
        ("0.3333333333333333333333333333", "0.3333333333333333333333333333"),
        ("79228162514264337593543950335", "79228162514264337593543950335"),
    ] {
        assert_eq!(round_trip(input, &Type::Number, &program), output, "{input}");
    }
    let sum = Number::parse("0.1")
        .and_then(|a| a.checked_add(Number::parse("0.2")?).ok())
        .expect("fits");
    assert_eq!(encode(&Value::Number(sum)), "0.3");
}

#[test]
fn ac_typ_16_json_number_outside_the_range_is_invalid_input() {
    let program = program();
    for input in [
        "1e-29",
        "0.12345678901234567890123456789",
        "79228162514264337593543950336",
        "1e29",
    ] {
        let error = reject(input, &Type::Number, &program);
        assert_eq!(error.code(), Code::InvalidInput, "{input}");
        assert!(
            matches!(error.problem, DecodeProblem::NumberOutOfRange { .. }),
            "{error:?}"
        );
    }
}

#[test]
fn json_mapping_of_every_type() {
    let program = program();
    let optional = Type::Optional(Box::new(Type::Text));
    assert_eq!(decode("null", &optional, &program), Ok(Value::Nothing));
    assert_eq!(decode(r#""hi""#, &optional, &program), Ok(Value::text("hi")));
    assert_eq!(decode("true", &Type::Boolean, &program), Ok(Value::Boolean(true)));
    assert_eq!(decode("null", &Type::Nothing, &program), Ok(Value::Nothing));
    assert_eq!(
        reject("1", &Type::Text, &program).problem.to_string(),
        "this value isn't Text"
    );
    let numbers = Type::List(Box::new(Type::Number));
    assert_eq!(round_trip("[1, 2.0, -0.0]", &numbers, &program), "[1,2,0]");
    let error = reject(r#"[1, "x"]"#, &numbers, &program);
    assert_eq!((error.pointer(), error.code()), ("/1".to_owned(), Code::InvalidInput));
    // Control characters are escaped; other text is written as is.
    assert_eq!(
        round_trip(r#""a\"b\n\u0001é""#, &Type::Text, &program),
        r#""a\"b\n\u0001é""#
    );
}

#[test]
fn json_list_above_the_list_limit_is_a_size_error() {
    let program = program();
    let numbers = Type::List(Box::new(Type::Number));
    let at_limit = format!("[{}]", vec!["0"; MAX_LIST_SIZE as usize].join(","));
    assert!(decode(&at_limit, &numbers, &program).is_ok());
    let above = format!("[{}]", vec!["0"; MAX_LIST_SIZE as usize + 1].join(","));
    let error = reject(&above, &numbers, &program);
    assert_eq!(error.code(), Code::SizeLimitExceeded);
    assert_eq!(error.pointer(), "");
}

#[test]
fn json_mismatch_says_what_was_found() {
    let program = program();
    let player = record(&program, "Player");
    for (text, ty, found) in [
        (r#""x""#, &Type::Number, "text"),
        ("1", &Type::Text, "a number"),
        ("null", &Type::Number, "nothing"),
        ("[1]", &Type::Number, "a list"),
        ("{}", &Type::Number, "a record"),
        ("true", &Type::Number, "true"),
        ("false", &player, "false"),
    ] {
        let DecodeProblem::Mismatch { found: got, .. } = reject(text, ty, &program).problem else {
            panic!("{text}")
        };
        assert_eq!(got, found, "{text}");
    }
}

#[test]
fn json_text_input_rejects_a_repeated_key() {
    let program = program();
    let player = record(&program, "Player");
    let error = decode_str(r#"{"name":"a","name":1}"#, &player, &program).expect_err("repeated key");
    assert_eq!(error.code(), Code::InvalidInput);
    assert_eq!(error.pointer(), "/name");
    assert!(matches!(error.problem, DecodeProblem::InvalidJson { .. }), "{error:?}");
    let error = decode_str("{", &player, &program).expect_err("malformed");
    assert_eq!(error.code(), Code::InvalidInput);
    let value = decode_str(r#"{"name":"a","score":1,"best":null}"#, &player, &program).expect("decodes");
    assert_eq!(encode(&value), r#"{"name":"a","score":1,"best":null}"#);
}

#[test]
fn a_type_that_already_has_an_error_accepts_any_json() {
    let program = Program {
        language_version: "0.1".to_owned(),
        domains: Vec::new(),
        types: vec![RecordType::new(
            "Broken".to_owned(),
            vec![FieldDef {
                json_key: None,
                name: "x".to_owned(),
                ty: Type::List(Box::new(Type::Error)),
                span: Span::default(),
            }],
            Span::default(),
        )],
        goals: Vec::new(),
    };
    assert!(decode(r#"[1, "a", null]"#, &Type::List(Box::new(Type::Error)), &program).is_ok());
    assert!(decode(r#"{"x": [true, {}]}"#, &Type::Record(TypeId(0)), &program).is_ok());
    // The error is inside the list, so a non-list is still wrong.
    let error = reject(r#"{"x": 1}"#, &Type::Record(TypeId(0)), &program);
    assert_eq!(error.pointer(), "/x");
}

/// The human view cuts long lists and texts with a count of what was left out, at any depth (`runtime/30` R-RUN-20).
#[test]
fn display_cuts_long_lists_and_texts() {
    let numbers = |n: i64| Value::list((0..n).map(|i| Value::Number(Number::from(i))).collect());
    assert_eq!(display_value(&numbers(10)), encode(&numbers(10)));
    assert_eq!(display_value(&numbers(12)), "[0,1,2,3,4,5,6,7,8,9,…(+2 items)]");
    assert_eq!(SHOWN_ITEMS, 10);

    let text = |n: usize| Value::text(&"é".repeat(n));
    assert_eq!(display_value(&text(SHOWN_CHARS)), encode(&text(SHOWN_CHARS)));
    let long = display_value(&Value::list(vec![text(SHOWN_CHARS + 3)]));
    assert_eq!(long, format!("[\"{}\"…(+3 characters)]", "é".repeat(SHOWN_CHARS)));
}

/// Values share their parts, so one can stand for far more JSON than it takes memory: 2^60 numbers here. Encoding
/// stops past `max_output_bytes` and the human view past [`SHOWN_TOTAL`] bytes, each in bounded time.
#[test]
fn rendering_stops_at_its_limit() {
    let mut deep = Value::list(vec![Value::text("é")]);
    for _ in 0..60 {
        deep = Value::list(vec![deep.clone(), deep]);
    }
    assert_eq!(encode_value(&deep), Err(OutputTooBig));
    let shown = display_value(&deep);
    assert!(shown.ends_with('…'), "{shown}");
    assert!(shown.len() <= SHOWN_TOTAL + '…'.len_utf8(), "{}", shown.len());
    assert!(shown.starts_with("[[[["), "{shown}");
}

/// D2 review #3: a domain decodes as its base, a record domain as its record, and a mismatch names the domain.
/// Membership is checked later (D4), not by the mapping.
#[test]
fn json_domain_values_decode_as_their_bases() {
    let (program, diags) = analyze(&SourceFile::new(
        "domains.velme",
        "type Age = Number where value >= 18\ntype Offer where value.price >= 0:\n    price: Number\n",
    ));
    assert!(diags.iter().all(|d| !d.is_error()), "{diags:#?}");
    let program = program.expect("a program");
    let domain = |name: &str| {
        let id = program.domains.iter().position(|d| d.name == name).expect("declared");
        let base = program.domains[id].base.clone();
        Type::Domain(velme_sema::hir::DomainId(id), Box::new(base))
    };
    let (age, offer) = (domain("Age"), domain("Offer"));
    assert_eq!(round_trip("30", &age, &program), "30");
    assert_eq!(round_trip("3", &age, &program), "3");
    assert_eq!(round_trip(r#"{"price": 2}"#, &offer, &program), r#"{"price":2}"#);
    let list = Type::List(Box::new(Type::Optional(Box::new(offer))));
    assert_eq!(
        round_trip(r#"[null, {"price": 1}]"#, &list, &program),
        r#"[null,{"price":1}]"#
    );
    let DecodeProblem::Mismatch { expected, found } = reject(r#""x""#, &age, &program).problem else {
        panic!("a mismatch")
    };
    assert_eq!((expected.as_str(), found), ("Age", "text"));
}

/// AC-TYP-39: strict I/O, canonical JSON sorting, special keys (`""`, `$serde_json::private::Number` beside a 28-place
/// decimal), swapped keys, JSON escapes, nested records in List/Optional and strict missing/unknown wire key errors.
#[test]
fn ac_typ_39_json_keys_strict_io_and_special_keys() {
    let source = r#"language: velme/0.6

type Person:
    first_name as "First name": Text
    z_field as "a_key": Number
    a_field as "z_key": Number

type Special:
    num_key as "$serde_json::private::Number": Text
    empty_key as "": Number
    escaped as "line\n\"\\t": Text

type Swapped:
    a as "b": Text
    b as "a": Text

type Envelope:
    items: List<Swapped>
    maybe: Swapped?
"#;
    let (program, diags) = analyze(&SourceFile::new("keys.velme", source));
    assert!(diags.iter().all(|d| !d.is_error()), "{diags:#?}");
    let program = program.expect("program");
    let ty = |name: &str| record(&program, name);

    // Declaration order vs canonical sorted key order (names z_field/a_field invert relative to a_key/z_key).
    let person_in = r#"{"a_key": 2, "First name": "Ada", "z_key": 1}"#;
    let person = decode_str(person_in, &ty("Person"), &program).expect("person decodes");
    assert_eq!(
        encode_value(&person).expect("encodes"),
        r#"{"First name":"Ada","a_key":2,"z_key":1}"#
    );
    assert_eq!(
        velme_ir::encode_canonical(&person, 1024).expect("canonical").text,
        r#"{"First name":"Ada","a_key":2,"z_key":1}"#
    );
    assert_eq!(display_value(&person), r#"{"First name":"Ada","a_key":2,"z_key":1}"#);

    // Special keys: `""`, `$serde_json::private::Number`, JSON escapes, beside a 28-place decimal.
    let special_in = r#"{"$serde_json::private::Number":"5","":0.1234567890123456789012345678,"line\n\"\\t":"ok"}"#;
    let special = decode_str(special_in, &ty("Special"), &program).expect("special decodes");
    let Value::Record(rec) = &special else {
        panic!("record");
    };
    assert_eq!(rec.get("num_key"), Some(&Value::text("5")));
    assert!(matches!(
        rec.get("empty_key"),
        Some(Value::Number(n)) if n.to_string() == "0.1234567890123456789012345678"
    ));
    assert_eq!(
        encode_value(&special).expect("encodes"),
        r#"{"$serde_json::private::Number":"5","":0.1234567890123456789012345678,"line\n\"\\t":"ok"}"#
    );
    assert_eq!(
        velme_ir::encode_canonical(&special, 1024).expect("canonical").text,
        r#"{"":0.1234567890123456789012345678,"$serde_json::private::Number":"5","line\n\"\\t":"ok"}"#
    );

    // Swapped keys (`a as "b"`, `b as "a"`): Velme names vs wire keys, plus nested in List and Optional.
    let env_in = r#"{"items":[{"a":"from_a","b":"from_b"}],"maybe":{"a":"m_a","b":"m_b"}}"#;
    let env = decode_str(env_in, &ty("Envelope"), &program).expect("envelope decodes");
    assert_eq!(
        encode_value(&env).expect("encodes"),
        r#"{"items":[{"b":"from_b","a":"from_a"}],"maybe":{"b":"m_b","a":"m_a"}}"#
    );
    assert_eq!(
        velme_ir::encode_canonical(&env, 1024).expect("canonical").text,
        r#"{"items":[{"a":"from_a","b":"from_b"}],"maybe":{"a":"m_a","b":"m_b"}}"#
    );
    let Value::Record(env_rec) = &env else { panic!("record") };
    let Some(Value::Record(maybe)) = env_rec.get("maybe") else {
        panic!("maybe")
    };
    assert_eq!(maybe.get("a"), Some(&Value::text("m_b")));
    assert_eq!(maybe.get("b"), Some(&Value::text("m_a")));

    // Strict input rejects Velme name when aliased (UnknownField) and names wire key on MissingField.
    let unknown = decode_str(r#"{"first_name":"Ada","a_key":2,"z_key":1}"#, &ty("Person"), &program)
        .expect_err("velme name rejected");
    assert_eq!(unknown.code(), Code::InvalidInput);
    assert_eq!(unknown.pointer(), "/first_name");
    assert!(
        matches!(&unknown.problem, DecodeProblem::UnknownField { field, .. } if field == "first_name"),
        "{unknown:?}"
    );
    let missing = decode_str(r#"{"a_key":2,"z_key":1}"#, &ty("Person"), &program).expect_err("missing wire key");
    assert_eq!(missing.code(), Code::InvalidInput);
    assert!(
        matches!(&missing.problem, DecodeProblem::MissingField { field, .. } if field == "First name"),
        "{missing:?}"
    );
}

/// P16c review-b 8: a run input of a file below `velme/0.6` refuses a key serde_json reserves in the words it used.
#[test]
fn p16c_review_b8_a_run_input_below_06_still_refuses_a_reserved_key() {
    let source = |version: &str| {
        format!("language: velme/{version}\n\ntype R:\n    a: Number\n\ngoal G(r: R) -> R:\n    plan: \"Return r.\"\n")
    };
    let text = r#"{"$serde_json::private::Number":"5"}"#;
    let refused = |version: &str| {
        let (program, _) = analyze(&SourceFile::new("types.velme", source(version)));
        let program = program.expect("a program without errors");
        let ty = program.goals[0].params[0].ty.clone();
        format!("{:?}", decode_str(text, &ty, &program).expect_err("no field `a`"))
    };
    assert!(
        refused("0.5").contains("this object key is reserved"),
        "{}",
        refused("0.5")
    );
    assert!(!refused("0.6").contains("reserved"), "{}", refused("0.6"));
}
