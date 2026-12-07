//! `decode_json`, `encode_json`, `split`, `to_number` and `header` in check items (`language/14` R-BLT-15, `language/13`
//! §3): lowered to the IR the interpreter runs, so a check means what the goal's own IR would.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use velme_builtins::Value;
use velme_check::{GoalChecks, Invocation};
use velme_diagnostics::Code;
use velme_ir::decode_str;
use velme_test_support::{goal_id, program};

const SOURCE: &str = r#"language: velme/0.3

type Player:
    name: Text
    score: Number

type Age = Number where value >= 0

type Aged:
    age: Age

goal Reply(raw: Text) -> Text:
    plan: "Answer with raw."
    check:
        - decode_json(raw, Player) == Player(name: "A", score: 1)
        - decode_json(raw, Number) == nothing
        - decode_json(result, Number) == 12.5
        - decode_json(raw, Aged) is not empty
        - encode_json(Player(name: "A", score: 1)) == "{\"name\":\"A\",\"score\":1}"
        - decode_json(encode_json(decode_json(raw, Player)), Player) == decode_json(raw, Player)

goal Pieces(raw: Text) -> List<Text>:
    plan: "Split raw at commas."
    check:
        - result == split(raw, ",")
        - to_number(raw) == nothing
        - split(raw, "") == []

type Summary:
    text: Text

goal Format(x: Number) -> Summary:
    plan: "Format the rank."
    check:
        - starts_with(result.text, "Rank")
        - to_fixed(x, 2) == "7.50"

goal Pick(r: HttpResponse) -> Text?:
    plan: "The content type."
    check:
        - result == header(r, "Content-Type")
        - header(r, "x-missing") == nothing
"#;

fn run(goal: &str, inputs: &[&str], result: &str) -> velme_check::Checked {
    let program = program(SOURCE);
    let decl = &program.goals[goal_id(&program, goal).0];
    let value = |text: &str, ty| decode_str(text, ty, &program).expect("decodes");
    let invocation = Invocation {
        inputs: decl.params.iter().zip(inputs).map(|(p, t)| value(t, &p.ty)).collect(),
        bindings: Vec::new(),
        result: value(result, &decl.output),
        fuel: 0,
        memory: 0,
    };
    GoalChecks::new(&program, goal_id(&program, goal), SOURCE)
        .expect("the checks lower")
        .run(&invocation)
        .expect("the checks run")
}

fn failed(checked: &velme_check::Checked) -> Vec<String> {
    checked.failures().into_iter().map(|d| d.message).collect()
}

/// AC-BLT-26 at run time: a check item decodes and encodes JSON, a domain-typed field decoding to its base value, outside the domain.
#[test]
fn ac_blt_26_decode_and_encode_json_run_in_a_check() {
    let raw = r#"{"name": "A", "score": 1, "age": -5}"#;
    let raw_text = serde_json::to_string(raw).expect("a string");
    let checked = run("Reply", &[&raw_text], r#""12.5""#);
    // The `Player` reads, the `Number` doesn't, `result` is 12.5, `Aged` decodes to the base -5, the encoding is
    // canonical, and the round trip is the value.
    assert_eq!(failed(&checked), Vec::<String>::new(), "{:#?}", checked.failures());
    // A decode that fails is `nothing`, which the equality then fails on.
    let checked = run("Reply", &["\"[]\""], r#""x""#);
    assert_eq!(checked.failures().len(), 3, "{:#?}", checked.failures());
}

#[test]
fn ac_blt_27_split_and_to_number_run_in_a_check() {
    let checked = run("Pieces", &[r#""a,b""#], r#"["a","b"]"#);
    // `split(raw, "")` is `VL0602`, which fails the item with its cause.
    let diags = checked.failures();
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert!(diags[0].message.contains("split(raw, \"\")"), "{}", diags[0].message);
    assert!(
        diags[0]
            .notes
            .iter()
            .any(|n| n.contains("split text by an empty separator") && n.contains("VL0602")),
        "{:#?}",
        diags[0].notes
    );
    assert_eq!(diags[0].code, Code::CheckFailed);
}

#[test]
fn d_233_capped_split_stops_the_checks_with_its_budget_diagnostic() {
    let program = program(SOURCE);
    let goal = goal_id(&program, "Pieces");
    let raw = ",".repeat(usize::try_from(velme_builtins::limits::MAX_LIST_SIZE).expect("cap fits"));
    let invocation = Invocation {
        inputs: vec![Value::text(&raw)],
        bindings: Vec::new(),
        result: Value::list(Vec::new()),
        fuel: 0,
        memory: 0,
    };
    let diag = GoalChecks::new(&program, goal, SOURCE)
        .expect("checks lower")
        .run(&invocation)
        .expect_err("size failure stops the checks");
    assert_eq!(diag.code, Code::SizeLimitExceeded);
    assert_eq!(
        diag.notes,
        vec!["it asked for a list of more than 10000 items; at most 10000 are allowed"]
    );
}

#[test]
fn ac_blt_28_header_runs_in_a_check() {
    let response = r#"{"status": 200, "headers": [{"name": "content-type", "value": "text/plain"}], "body": ""}"#;
    let checked = run("Pick", &[response], r#""text/plain""#);
    assert!(checked.failures().is_empty(), "{:#?}", checked.failures());
    let checked = run("Pick", &[response], "null");
    assert_eq!(checked.failures().len(), 1);
    let _ = Value::Nothing;
}

#[test]
fn ac_blt_45_text_and_fixed_calls_run_in_checks() {
    let checked = run("Format", &["7.5"], r#"{"text":"Rank 1"}"#);
    assert!(checked.failures().is_empty(), "{:#?}", checked.failures());
}
