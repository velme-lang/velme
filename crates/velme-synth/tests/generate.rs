//! The generated test inputs (`compiler/22` §7, D-96): the golden vectors V1–V3, which a conforming generator
//! reproduces exactly, and its determinism.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use velme_builtins::Value;
use velme_ir::Fingerprint;
use velme_synth::{TestInputs, test_inputs};
use velme_test_support::{goal_id, program};

fn generate(source: &str, goal: &str, key: &str, examples: &[Vec<Value>]) -> TestInputs {
    let program = program(source);
    let key: Fingerprint = key.parse().expect("a fingerprint");
    test_inputs(&program, goal_id(&program, goal), source, key, examples).expect("inputs")
}

fn lines(inputs: &TestInputs) -> Vec<&str> {
    inputs.inputs.iter().map(|i| i.json.as_str()).collect()
}

const V1: &str = "language: velme/0.3

goal Double(n: Number) -> Number:
    plan: \"Double it.\"
";

const V2: &str = "language: velme/0.3

goal Greet(name: Text, loud: Boolean) -> Text:
    plan: \"Greet.\"
    examples:
        - Greet(\"Lina\", false) == \"Hello, Lina\"
";

const V3: &str = "language: velme/0.3

type Item:
    name: Text
    price: Number

goal Total(items: List<Item>, bonus: Number?) -> Number:
    plan: \"Total.\"
";

/// V1 of `compiler/22` §7.4: six boundary inputs, no pairwise ones (all duplicates), 58 random.
#[test]
fn ac_synth_37_golden_vector_v1() {
    let inputs = generate(
        V1,
        "Double",
        "b3:af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
        &[],
    );
    assert_eq!(
        (inputs.examples, inputs.boundary, inputs.pairwise, inputs.random),
        (0, 6, 0, 58)
    );
    assert_eq!(
        lines(&inputs)[..13],
        [
            r#"{"n":0}"#,
            r#"{"n":1}"#,
            r#"{"n":-1}"#,
            r#"{"n":0.5}"#,
            r#"{"n":1000000}"#,
            r#"{"n":-1000000}"#,
            r#"{"n":-502.7}"#,
            r#"{"n":-756}"#,
            r#"{"n":-710}"#,
            r#"{"n":95.63}"#,
            r#"{"n":-739}"#,
            r#"{"n":-343}"#,
            r#"{"n":-908.11}"#,
        ]
    );
}

/// V2: one example, four boundary, two pairwise, 57 random; the seed is 0.
#[test]
fn ac_synth_37_golden_vector_v2() {
    let example = vec![Value::text("Lina"), Value::Boolean(false)];
    let inputs = generate(
        V2,
        "Greet",
        "b3:0000000000000000000000000000000000000000000000000000000000000000",
        &[example],
    );
    assert_eq!(
        (inputs.examples, inputs.boundary, inputs.pairwise, inputs.random),
        (1, 4, 2, 57)
    );
    assert_eq!(
        lines(&inputs)[..11],
        [
            r#"{"loud":false,"name":"Lina"}"#,
            r#"{"loud":true,"name":""}"#,
            r#"{"loud":false,"name":"a"}"#,
            r#"{"loud":true,"name":"Lina"}"#,
            r#"{"loud":false,"name":"é🙂"}"#,
            r#"{"loud":false,"name":""}"#,
            r#"{"loud":true,"name":"a"}"#,
            r#"{"loud":false,"name":"wmvzeyimsmd"}"#,
            r#"{"loud":true,"name":"g0en"}"#,
            r#"{"loud":false,"name":"ArobAoxfrwvpdzh"}"#,
            r#"{"loud":true,"name":"ur0e🙂"}"#,
        ]
    );
}

/// V3: records and lists and an optional; seven boundary inputs, ten pairwise, 47 random.
#[test]
fn ac_synth_37_golden_vector_v3() {
    let inputs = generate(
        V3,
        "Total",
        "b3:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        &[],
    );
    assert_eq!(
        (inputs.examples, inputs.boundary, inputs.pairwise, inputs.random),
        (0, 7, 10, 47)
    );
    let all = lines(&inputs);
    assert_eq!(
        all[..4],
        [
            r#"{"bonus":null,"items":[]}"#,
            r#"{"bonus":0,"items":[{"name":"","price":0}]}"#,
            r#"{"bonus":1,"items":[{"name":"","price":0},{"name":"a","price":1},{"name":"Lina","price":-1}]}"#,
            r#"{"bonus":-1,"items":[{"name":"","price":0},{"name":"","price":0}]}"#,
        ]
    );
    assert_eq!(
        all[7..11],
        [
            r#"{"bonus":0,"items":[]}"#,
            r#"{"bonus":1,"items":[]}"#,
            r#"{"bonus":-1,"items":[]}"#,
            r#"{"bonus":null,"items":[{"name":"","price":0}]}"#,
        ]
    );
    assert_eq!(
        all[17],
        r#"{"bonus":878,"items":[{"name":"b","price":985.59},{"name":"ézqdojntxafulf","price":482},{"name":"ZAe ","price":172},{"name":"lymgcelohwqbgv","price":-898}]}"#
    );
}

/// The inputs are a pure function of the goal and its `contract_key` (AC-SYNTH-06, R-SYNTH-17).
#[test]
fn ac_synth_06_generated_inputs_are_byte_identical_across_runs() {
    let key = "b3:af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
    let a = generate(V3, "Total", key, &[]);
    let b = generate(V3, "Total", key, &[]);
    assert_eq!(a, b);
    let other = generate(V3, "Total", &key.replace("af13", "bf13"), &[]);
    assert_ne!(
        lines(&a),
        lines(&other),
        "another contract key gives other random inputs"
    );
    assert_eq!(a.inputs.len(), 64);
}

/// E1 pins D-203's seed bytes and the shared frozen SplitMix64 stream next to V1-V3.
#[test]
fn verification_effect_seed_golden_vector() {
    use serde_json::json;
    use velme_synth::{Stream, verification_seed};
    let key = "b3:af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
    let op = verification_seed(&json!({"args":["x"],"case":0,"contract_key":key,"op":"read_text"})).expect("seed");
    let run = verification_seed(&json!({"case":0,"contract_key":key})).expect("seed") & ((1 << 53) - 1);
    let mut stream = Stream::new(op);
    assert_eq!(
        (op, run, stream.below(4_102_444_800_001), stream.below(16)),
        (14647412506361276524, 1375361261932710, 3897956077843, 11)
    );
}

#[test]
fn ac_synth_116_f2_date_sets_and_inclusive_random_draws() {
    use velme_builtins::Date;
    use velme_sema::hir::Type;
    use velme_synth::{Stream, draw_value, value_sets};

    let source = "language: velme/0.4\ngoal Visit(day: Date) -> Number:\n    plan: \"Choose the day.\"\n";
    let p = program(source);
    let (boundary, small) =
        value_sets(&p, velme_test_support::goal_id(&p, "Visit"), source, &Type::Date).expect("Date sets");
    let quoted = |date: &str| format!("\"{date}\"");
    assert_eq!(
        boundary,
        [
            "1970-01-01",
            "2000-02-29",
            "2024-02-29",
            "2026-01-31",
            "2026-02-28",
            "2026-12-31",
            "1900-01-01",
            "2100-12-31",
        ]
        .map(quoted)
    );
    assert_eq!(small, ["1970-01-01", "2024-02-29", "2026-12-31"].map(quoted));

    let start = Date::parse("1900-01-01").expect("start").day_number();
    let end = Date::parse("2100-12-31").expect("end").day_number();
    let mut draws = Stream::new(42);
    let mut expected = Stream::new(42);
    for _ in 0..256 {
        let offset = i32::try_from(expected.below(u64::try_from(end - start + 1).expect("span"))).expect("offset");
        let day = Date::from_day_number(i64::from(start + offset)).expect("inside range");
        assert_eq!(draw_value(&p, &Type::Date, &mut draws).expect("draw"), day.to_string());
    }
    let legacy = "goal Visit(day: Number) -> Number:\n    plan: \"Choose the day.\"\n";
    let old = program(legacy);
    assert_eq!(
        value_sets(&old, velme_test_support::goal_id(&old, "Visit"), legacy, &Type::Date).expect("ungated sets"),
        (vec![], vec![])
    );
    assert!(draw_value(&old, &Type::Date, &mut draws).is_err());
}
