//! `decode_json`, `encode_json`, `split`, `to_number` and `header` on the interpreter (`language/14` §2.1, `runtime/30`
//! §7.1–7.2): values, the fuel and memory they cost, and the scratch frames a decoded list pushes.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use velme_builtins::limits::{MAX_FUEL, MAX_LIST_SIZE, SCRATCH_STACK_BYTES};
use velme_builtins::{BUILTINS_VERSION, Value};
use velme_diagnostics::Code;
use velme_interp::{Evaluator, Failure, Limits, Output, run};
use velme_ir::{IR_VERSION, ValidIr, decode_str, encode_value};
use velme_test_support::{goal_id, program, valid_ir};

const GOALS: &str = r#"language: velme/0.3

type Player:
    name: Text
    score: Number

type Wrap:
    items: List<Number?>
    label: Text?

type Matrix:
    rows: List<List<Number>>

type Pair:
    second: Number
    first: Text

type Age = Number where value >= 0

type Aged:
    age: Age

goal ReadPlayer(raw: Text) -> Player?:
    plan: "Read a player."

goal ReadPlayers(raw: Text) -> List<Player>?:
    plan: "Read players."

goal ReadNumber(raw: Text) -> Number?:
    plan: "Read a number."

goal ReadWrap(raw: Text) -> Wrap?:
    plan: "Read a wrap."

goal ReadMatrix(raw: Text) -> Matrix?:
    plan: "Read a matrix."

goal ReadAged(raw: Text) -> Aged?:
    plan: "Read an aged."

goal ShowPlayer(p: Player) -> Text:
    plan: "Encode a player."

goal ShowPair(p: Pair) -> Text:
    plan: "Encode a pair."

goal ShowWrap(w: Wrap) -> Text:
    plan: "Encode a wrap."

goal RoundTrip(w: Wrap) -> Wrap?:
    plan: "Encode, then decode."

goal Pieces(raw: Text, sep: Text) -> List<Text>:
    plan: "Split."

goal Number_(raw: Text) -> Number?:
    plan: "Parse."

goal Pick(r: HttpResponse, name: Text) -> Text?:
    plan: "A header."
"#;

const PLAYER: &str = r#""Player": {"fields": [["name", {"t": "Text"}], ["score", {"t": "Number"}]]}"#;
const WRAP: &str = r#""Wrap": {"fields": [["items", {"t": "List", "of": {"t": "Optional", "of": {"t": "Number"}}}],
    ["label", {"t": "Optional", "of": {"t": "Text"}}]]}"#;
const MATRIX: &str = r#""Matrix": {"fields": [["rows", {"t": "List", "of": {"t": "List", "of": {"t": "Number"}}}]]}"#;
const HTTP: &str = r#""HttpResponse": {"fields": [["status", {"t": "Number"}],
    ["headers", {"t": "List", "of": {"t": "Record", "name": "HttpHeader"}}], ["body", {"t": "Text"}]]},
    "HttpHeader": {"fields": [["name", {"t": "Text"}], ["value", {"t": "Text"}]]}"#;

fn text_in() -> &'static str {
    r#"[["raw", {"t": "Text"}]]"#
}

fn record(name: &str) -> String {
    format!(r#"{{"t": "Record", "name": "{name}"}}"#)
}

fn optional(of: &str) -> String {
    format!(r#"{{"t": "Optional", "of": {of}}}"#)
}

fn document(goal: &str, body: &str) -> String {
    let (types, inputs, output) = match goal {
        "ReadPlayer" => (PLAYER, text_in().to_owned(), optional(&record("Player"))),
        "ReadPlayers" => (
            PLAYER,
            text_in().to_owned(),
            optional(r#"{"t": "List", "of": {"t": "Record", "name": "Player"}}"#),
        ),
        "ReadNumber" => ("", text_in().to_owned(), optional(r#"{"t": "Number"}"#)),
        "ReadWrap" => (WRAP, text_in().to_owned(), optional(&record("Wrap"))),
        "ReadMatrix" => (MATRIX, text_in().to_owned(), optional(&record("Matrix"))),
        "ReadAged" => (
            r#""Aged": {"fields": [["age", {"t": "Domain", "name": "Age"}]]}"#,
            text_in().to_owned(),
            optional(&record("Aged")),
        ),
        "ShowPlayer" => (
            PLAYER,
            format!(r#"[["p", {}]]"#, record("Player")),
            r#"{"t": "Text"}"#.to_owned(),
        ),
        "ShowPair" => (
            r#""Pair": {"fields": [["second", {"t": "Number"}], ["first", {"t": "Text"}]]}"#,
            format!(r#"[["p", {}]]"#, record("Pair")),
            r#"{"t": "Text"}"#.to_owned(),
        ),
        "ShowWrap" => (
            WRAP,
            format!(r#"[["w", {}]]"#, record("Wrap")),
            r#"{"t": "Text"}"#.to_owned(),
        ),
        "RoundTrip" => (
            WRAP,
            format!(r#"[["w", {}]]"#, record("Wrap")),
            optional(&record("Wrap")),
        ),
        "Pieces" => (
            "",
            r#"[["raw", {"t": "Text"}], ["sep", {"t": "Text"}]]"#.to_owned(),
            r#"{"t": "List", "of": {"t": "Text"}}"#.to_owned(),
        ),
        "Number_" => ("", text_in().to_owned(), optional(r#"{"t": "Number"}"#)),
        "Pick" => (
            HTTP,
            format!(r#"[["r", {}], ["name", {{"t": "Text"}}]]"#, record("HttpResponse")),
            optional(r#"{"t": "Text"}"#),
        ),
        _ => panic!("no goal {goal}"),
    };
    let domains = if goal == "ReadAged" {
        r#""Age": {"base": {"t": "Number"}, "lower": {"value": 0, "inclusive": true}}"#
    } else {
        ""
    };
    format!(
        r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "{goal}",
            "types": {{{types}}}, "domains": {{{domains}}}, "inputs": {inputs}, "output": {output}, "body": {body}}}"#
    )
}

fn input(name: &str) -> String {
    format!(r#"{{"kind": "input", "name": "{name}"}}"#)
}

fn builtin(name: &str, args: &[&str]) -> String {
    format!(
        r#"{{"kind": "builtin", "name": "{name}", "args": [{}]}}"#,
        args.join(", ")
    )
}

fn decode(raw: &str, ty: &str) -> String {
    format!(r#"{{"kind": "decode", "text": {raw}, "as": {ty}}}"#)
}

fn run_with(goal: &str, body: &str, inputs: &[&str], limits: Limits) -> Result<Output, Failure> {
    let program = program(GOALS);
    let ir = valid_ir(&program, &document(goal, body));
    let params = &program.goals[goal_id(&program, goal).0].params;
    assert_eq!(params.len(), inputs.len());
    let inputs = params
        .iter()
        .zip(inputs)
        .map(|(p, text)| decode_str(text, &p.ty, &program).expect("input decodes"))
        .collect();
    run(&ir, inputs, Vec::new(), limits)
}

const LIMITS: Limits = Limits {
    fuel: MAX_FUEL,
    memory: u64::MAX,
};

fn eval(goal: &str, body: &str, inputs: &[&str]) -> Result<Output, Failure> {
    run_with(goal, body, inputs, LIMITS)
}

/// The output as JSON, which fits the output limit.
fn value(goal: &str, body: &str, inputs: &[&str]) -> String {
    let out = eval(goal, body, inputs).unwrap_or_else(|f| panic!("{f:?}"));
    encode_value(&out.value).expect("fits the output limit")
}

/// A Text input as the JSON of a string.
fn quoted(raw: &str) -> String {
    serde_json::to_string(raw).expect("a string")
}

fn read_player(raw: &str) -> String {
    let body = decode(&input("raw"), &record("Player"));
    value("ReadPlayer", &body, &[&quoted(raw)])
}

#[test]
fn ac_blt_20_decode_reads_the_record_and_ignores_unknown_members() {
    let raw = r#"{"name": "A", "score": 1, "extra": [1]}"#;
    assert_eq!(read_player(raw), r#"{"name":"A","score":1}"#);
    // Members in any order, whitespace anywhere, escapes read, a surrogate pair joined.
    assert_eq!(
        read_player("{ \"score\" : 2.50 ,\n \"name\":\"a\\u00e9\\ud83d\\ude00\\n\" }"),
        "{\"name\":\"a\u{e9}\u{1f600}\\n\",\"score\":2.5}"
    );
}

#[test]
fn ac_blt_21_decode_is_nothing_when_the_text_is_not_a_value_of_the_type() {
    for raw in [
        // Malformed JSON, however it is malformed.
        r#"{"name": "A", "score": 1"#,
        r#"{"name": "A", "score": 1} x"#,
        r#"{"name": "A", "score": 1,}"#,
        r#"{"name": 'A', "score": 1}"#,
        r#"{"name": "A", "score": 01}"#,
        "",
        // A missing required field.
        r#"{"name": "A"}"#,
        // A duplicate of a declared field.
        r#"{"name": "A", "score": 1, "score": 2}"#,
        // A field of the wrong type, and a wrong kind of value.
        r#"{"name": "A", "score": "1"}"#,
        r#"{"name": 7, "score": 1}"#,
        r#"[1]"#,
        r#"null"#,
        // The inexact number.
        r#"{"name": "A", "score": 1e-29}"#,
        // A lone surrogate.
        r#"{"name": "\ud800", "score": 1}"#,
        // Malformed inside an ignored member.
        r#"{"name": "A", "score": 1, "extra": [1, }"#,
        r#"{"name": "A", "score": 1, "extra": [1}"#,
    ] {
        assert_eq!(read_player(raw), "null", "{raw}");
    }
    // A duplicate among ignored members still decodes (R-BLT-13).
    assert_eq!(
        read_player(r#"{"name": "A", "x": 1, "x": 2, "score": 1}"#),
        r#"{"name":"A","score":1}"#
    );
    // A member named like a keyword can only be ignored; a null is not a missing field.
    assert_eq!(
        read_player(r#"{"type": "t", "name": "A", "score": 1}"#),
        r#"{"name":"A","score":1}"#
    );
    // A nullable field is present as `null`, and `Number`, `Text` and `Boolean` decode alone.
    let wrap = decode(&input("raw"), &record("Wrap"));
    assert_eq!(
        value(
            "ReadWrap",
            &wrap,
            &[&quoted(r#"{"items": [1, null, 3], "label": null}"#)]
        ),
        r#"{"items":[1,null,3],"label":null}"#
    );
    assert_eq!(value("ReadWrap", &wrap, &[&quoted(r#"{"items": []}"#)]), "null");
    let number = decode(&input("raw"), r#"{"t": "Number"}"#);
    assert_eq!(value("ReadNumber", &number, &[&quoted(" -0.0 ")]), "0");
    assert_eq!(value("ReadNumber", &number, &[&quoted("1e2")]), "100");
    assert_eq!(value("ReadNumber", &number, &[&quoted("true")]), "null");
}

/// A record with a domain field decodes the base value, whatever it holds (R-BLT-13); output membership checks it
/// where the goal's output is checked (`velme-runtime`, AC-BLT-22's second half).
#[test]
fn ac_blt_22_decode_gives_the_base_value_of_a_domain_field() {
    let body = decode(&input("raw"), &record("Aged"));
    assert_eq!(value("ReadAged", &body, &[&quoted(r#"{"age": -5}"#)]), r#"{"age":-5}"#);
    assert_eq!(value("ReadAged", &body, &[&quoted(r#"{"age": "x"}"#)]), "null");
}

/// The text a goal returned, read back from its JSON.
fn shown(goal: &str, body: &str, inputs: &[&str]) -> String {
    serde_json::from_str(&value(goal, body, inputs)).expect("a JSON string")
}

#[test]
fn ac_blt_24_encode_json_is_canonical_and_decode_reads_it_back() {
    // Members sort by name, not by declaration; text escapes as R-IR-21 says; numbers in plain decimal.
    let pair = builtin("encode_json", &[&input("p")]);
    assert_eq!(
        shown("ShowPair", &pair, &[r#"{"second": 1.50, "first": "A\"\u0001\u00e9/"}"#]),
        "{\"first\":\"A\\\"\\u0001\u{e9}/\",\"second\":1.5}"
    );
    let wrap = r#"{"items": [1, null, 2.25], "label": "x"}"#;
    assert_eq!(
        shown("ShowWrap", &builtin("encode_json", &[&input("w")]), &[wrap]),
        r#"{"items":[1,null,2.25],"label":"x"}"#
    );
    // A record, a list and a nested optional come back as the value they started as.
    let round = decode(&builtin("encode_json", &[&input("w")]), &record("Wrap"));
    assert_eq!(
        value("RoundTrip", &round, &[wrap]),
        r#"{"items":[1,null,2.25],"label":"x"}"#
    );
    let empty = r#"{"items": [], "label": null}"#;
    assert_eq!(value("RoundTrip", &round, &[empty]), empty.replace(' ', ""));
}

#[test]
fn ac_blt_27_split_and_to_number_run_end_to_end() {
    let split = builtin("split", &[&input("raw"), &input("sep")]);
    for (raw, sep, want) in [
        ("a,b", ",", r#"["a","b"]"#),
        ("a,,b", ",", r#"["a","","b"]"#),
        ("a,", ",", r#"["a",""]"#),
        ("", ",", r#"[""]"#),
        ("a--b--c", "--", r#"["a","b","c"]"#),
        ("aaa", "aa", r#"["","a"]"#),
    ] {
        assert_eq!(
            value("Pieces", &split, &[&quoted(raw), &quoted(sep)]),
            want,
            "{raw:?} by {sep:?}"
        );
    }
    let failure = eval("Pieces", &split, &[r#""a""#, r#""""#]).expect_err("an empty separator");
    assert_eq!(failure.code(), Code::ArithmeticError);
    let to_number = builtin("to_number", &[&input("raw")]);
    for (raw, want) in [("12.5", "12.5"), ("007", "7"), ("-0", "0"), ("-3.10", "-3.1")] {
        assert_eq!(value("Number_", &to_number, &[&quoted(raw)]), want, "{raw:?}");
    }
    let too_precise = format!("0.{}", "1".repeat(29));
    for raw in [
        "abc",
        "+1",
        "1e3",
        " 12",
        "12 ",
        "1,000",
        "1_000",
        ".5",
        "5.",
        "",
        "-",
        &too_precise,
    ] {
        assert_eq!(value("Number_", &to_number, &[&quoted(raw)]), "null", "{raw:?}");
    }
}

fn response(headers: &[(&str, &str)]) -> String {
    let headers: Vec<String> = headers
        .iter()
        .map(|(name, value)| format!(r#"{{"name": "{name}", "value": "{value}"}}"#))
        .collect();
    format!(r#"{{"status": 200, "headers": [{}], "body": ""}}"#, headers.join(", "))
}

#[test]
fn ac_blt_28_header_finds_the_first_header_of_the_lowercased_name() {
    let pick = builtin("header", &[&input("r"), &input("name")]);
    let r = response(&[("x-a", "1"), ("content-type", "text/plain"), ("content-type", "later")]);
    assert_eq!(value("Pick", &pick, &[&r, r#""Content-Type""#]), r#""text/plain""#);
    assert_eq!(value("Pick", &pick, &[&r, r#""content-type""#]), r#""text/plain""#);
    assert_eq!(value("Pick", &pick, &[&r, r#""accept""#]), "null");
    assert_eq!(value("Pick", &pick, &[&response(&[]), r#""accept""#]), "null");
}

/// What each call costs, with its argument nodes, which are 1 each: the catalog figures of `language/14` §2.
#[test]
fn ac_blt_32_text_builtins_cost_what_the_table_says() {
    let fuel = |goal: &str, body: &str, inputs: &[&str]| eval(goal, body, inputs).expect("runs").fuel;
    // `to_number` of 65 bytes: 1 + 2, and its one argument node.
    let to_number = builtin("to_number", &[&input("raw")]);
    assert_eq!(fuel("Number_", &to_number, &[&quoted(&"1".repeat(65))]), (1 + 2) + 1);
    // `split` of 64 bytes by "," into 3 items: 1 + 1 + 3; by a 2-byte separator into 2 items, 1 + 2 + 2.
    let split = builtin("split", &[&input("raw"), &input("sep")]);
    let by_comma = format!("{},{},{}", "a".repeat(30), "b".repeat(30), "cc");
    assert_eq!(by_comma.len(), 64);
    assert_eq!(fuel("Pieces", &split, &[&quoted(&by_comma), r#"",""#]), (1 + 1 + 3) + 2);
    let by_dashes = format!("{}--{}", "a".repeat(30), "b".repeat(32));
    assert_eq!(by_dashes.len(), 64);
    assert_eq!(
        fuel("Pieces", &split, &[&quoted(&by_dashes), r#""--""#]),
        (1 + 2 + 2) + 2
    );
    // `header` matching the second header: 1 + 1 for the name, then each header scanned as a Text `==` costs: the
    // first header's name has another length (1), the second's the same (1 + 1).
    let pick = builtin("header", &[&input("r"), &input("name")]);
    let r = response(&[("x-a", "1"), ("content-type", "text/plain"), ("content-type", "later")]);
    assert_eq!(
        fuel("Pick", &pick, &[&r, r#""Content-Type""#]),
        (1 + 1 + 1 + (1 + 1)) + 2
    );
}

/// The interpreter's half of AC-BLT-25: `1 + ⌈bytes/64⌉ + 1 per JSON value`, for the decode and the encode of 65 bytes
/// holding 3 values, with the one node that reads the text. WASM's half is
/// `ac_blt_25_decode_and_encode_cost_the_same_on_both_backends` in `velme-runtime`.
#[test]
fn decode_and_encode_cost_one_plus_blocks_plus_values() {
    let text = format!("{{\"rows\":[[]]}}{}", " ".repeat(65 - 13));
    assert_eq!(text.len(), 65);
    let read = decode(&input("raw"), &record("Matrix"));
    let out = eval("ReadMatrix", &read, &[&quoted(&text)]).expect("runs");
    assert_eq!(encode_value(&out.value).expect("fits"), r#"{"rows":[[]]}"#);
    assert_eq!(out.fuel, (1 + 2 + 3) + 1);
    // A player whose JSON is 65 bytes in 3 values: the record, its two members.
    let player = format!(r#"{{"name": "{}", "score": 1}}"#, "n".repeat(44));
    let show = builtin("encode_json", &[&input("p")]);
    let out = eval("ShowPlayer", &show, &[&player]).expect("runs");
    let Value::Text(shown) = &out.value else {
        panic!("a text")
    };
    assert_eq!(shown.len(), 65);
    assert_eq!(out.fuel, (1 + 2 + 3) + 1);
    // The text is charged its size: 16 + 72 bytes.
    assert_eq!(out.memory, 16 + 72);
}

#[test]
fn decode_stops_at_the_fuel_it_has_and_charges_the_result_its_size() {
    let read = decode(&input("raw"), &record("Player"));
    let raw = quoted(r#"{"name": "A", "score": 1}"#);
    let full = eval("ReadPlayer", &read, &[&raw]).expect("runs");
    // 1 for the node, 1 for the input, 1 block, 3 values.
    assert_eq!(full.fuel, 6);
    assert_eq!(full.memory, 16 + 24 + 16);
    for fuel in 0..6 {
        let limits = Limits { fuel, ..LIMITS };
        let failure = run_with("ReadPlayer", &read, &[&raw], limits).expect_err("out of fuel");
        assert_eq!(failure.code(), Code::BudgetExceeded, "{fuel}");
    }
    // Memory is paid once the result is whole, and a `nothing` is paid nothing.
    let limits = Limits { memory: 55, ..LIMITS };
    let failure = run_with("ReadPlayer", &read, &[&raw], limits).expect_err("out of memory");
    assert_eq!(failure.code(), Code::MemoryLimitExceeded);
    assert!(run_with("ReadPlayer", &read, &[&quoted("{}")], limits).is_ok());
}

/// Binds `raw` as the goal's one input of `ir` and evaluates its body on `evaluator`, newest binding first.
fn attempt<'a>(ir: &'a ValidIr, evaluator: &mut Evaluator<'a>, raw: Value) -> Result<Value, Failure> {
    evaluator.bind_input(ir.goal().inputs[0].0.as_str(), raw);
    evaluator.eval(ir.body())
}

/// A decoded list pushes a 64-byte frame at its `[` and 24 bytes per item appended, popping when it ends, failing or
/// not (`runtime/30` R-RUN-39).
#[test]
fn decode_pushes_scratch_frames_for_its_lists_and_pops_them() {
    let program = program(GOALS);
    let ir = valid_ir(
        &program,
        &document("ReadMatrix", &decode(&input("raw"), &record("Matrix"))),
    );
    let doc = |rows: &str| Value::text(&format!(r#"{{"rows": {rows}}}"#));
    // `[[1, 2], [3]]` peaks at 176 bytes: the outer frame (64) with one item appended (88), the second inner frame
    // (64) with its item (24).
    let peak = 64 + 24 + 64 + 24;
    let mut evaluator = Evaluator::new(LIMITS);
    evaluator.push_scratch(SCRATCH_STACK_BYTES - peak).expect("room");
    let ok = attempt(&ir, &mut evaluator, doc("[[1, 2], [3]]")).expect("fits exactly");
    assert_eq!(encode_value(&ok).expect("fits"), r#"{"rows":[[1,2],[3]]}"#);
    // Popped: the same decode fits again on the same evaluator.
    attempt(&ir, &mut evaluator, doc("[[1, 2], [3]]")).expect("the frames were popped");

    let mut evaluator = Evaluator::new(LIMITS);
    evaluator.push_scratch(SCRATCH_STACK_BYTES - peak + 1).expect("room");
    let failure = attempt(&ir, &mut evaluator, doc("[[1, 2], [3]]")).expect_err("one byte short");
    assert_eq!(failure.code(), Code::NestingTooDeep);
    // The failed decode popped what it pushed: a smaller one fits.
    attempt(&ir, &mut evaluator, doc("[[1]]")).expect("the frames were popped");
    // The frame is the first thing pushed: a decode with no list needs none.
    let mut evaluator = Evaluator::new(LIMITS);
    evaluator.push_scratch(SCRATCH_STACK_BYTES).expect("room");
    assert_eq!(
        attempt(&ir, &mut evaluator, doc("[]"))
            .expect_err("no room for a frame")
            .code(),
        Code::NestingTooDeep
    );
    // A skipped list needs its own frame and one word of nesting bits.
    let player = valid_ir(
        &program,
        &document("ReadPlayer", &decode(&input("raw"), &record("Player"))),
    );
    let mut evaluator = Evaluator::new(LIMITS);
    evaluator.push_scratch(SCRATCH_STACK_BYTES - 72).expect("room");
    evaluator.bind_input(
        player.goal().inputs[0].0.as_str(),
        Value::text(r#"{"name": "A", "score": 1, "x": [[1]]}"#),
    );
    assert!(evaluator.eval(player.body()).is_ok());
}

#[test]
fn d_197_skipped_nesting_checks_words_and_releases_them_on_failure() {
    let program = program(GOALS);
    let player = valid_ir(
        &program,
        &document("ReadPlayer", &decode(&input("raw"), &record("Player"))),
    );
    let raw = |depth: usize| {
        Value::text(&format!(
            r#"{{"name":"A","score":1,"x":{}0{}}}"#,
            "[".repeat(depth),
            "]".repeat(depth)
        ))
    };
    let mut evaluator = Evaluator::new(LIMITS);
    evaluator.push_scratch(SCRATCH_STACK_BYTES - 72).expect("room");
    attempt(&player, &mut evaluator, raw(64)).expect("one word fits");
    assert_eq!(
        attempt(&player, &mut evaluator, raw(65))
            .expect_err("second word")
            .code(),
        Code::NestingTooDeep
    );
    attempt(&player, &mut evaluator, raw(1)).expect("failed skip released its frame");
    assert_eq!(
        read_player(r#"{"name":"A","score":1,"x":[{}]}"#),
        r#"{"name":"A","score":1}"#
    );
    assert_eq!(read_player(r#"{"name":"A","score":1,"x":[{]}"#), "null");
}

#[test]
fn d_197_skip_uses_the_open_list_frame() {
    let program = program(GOALS);
    let list = r#"{"t": "List", "of": {"t": "Record", "name": "Player"}}"#;
    let players = valid_ir(&program, &document("ReadPlayers", &decode(&input("raw"), list)));
    let raw = |depth: usize| {
        Value::text(&format!(
            r#"[{{"name":"A","score":1,"x":{}0{}}}]"#,
            "[".repeat(depth),
            "]".repeat(depth)
        ))
    };
    let mut evaluator = Evaluator::new(LIMITS);
    evaluator.push_scratch(SCRATCH_STACK_BYTES - 96).expect("room");
    attempt(&players, &mut evaluator, raw(64)).expect("the skip uses the list frame");
    let mut evaluator = Evaluator::new(LIMITS);
    evaluator.push_scratch(SCRATCH_STACK_BYTES - 79).expect("room");
    assert_eq!(
        attempt(&players, &mut evaluator, raw(65))
            .expect_err("second word")
            .code(),
        Code::NestingTooDeep
    );
}

#[test]
fn decode_walks_unknown_json_without_the_rust_stack() {
    let depth = 200_000;
    let raw = format!(
        r#"{{"name": "A", "skip": {}{}, "score": 1}}"#,
        "[".repeat(depth),
        "]".repeat(depth)
    );
    assert_eq!(read_player(&raw), r#"{"name":"A","score":1}"#);
    // Unbalanced or crossed brackets are malformed, however deep.
    let crossed = format!(
        r#"{{"name": "A", "skip": {}{}, "score": 1}}"#,
        "[".repeat(depth),
        "}".repeat(depth)
    );
    assert_eq!(read_player(&crossed), "null");
}

#[test]
fn decode_past_the_list_limit_is_a_size_failure() {
    let items = vec!["1"; usize::try_from(MAX_LIST_SIZE).expect("fits") + 1].join(",");
    let read = decode(&input("raw"), &record("Matrix"));
    let raw = format!(r#"{{"rows": [[{items}]]}}"#);
    let failure = eval("ReadMatrix", &read, &[&quoted(&raw)]).expect_err("too long");
    assert_eq!(failure.code(), Code::SizeLimitExceeded);
}

#[test]
fn encode_json_stops_at_the_memory_it_has() {
    let show = builtin("encode_json", &[&input("p")]);
    let player = r#"{"name": "a long enough name to be charged", "score": 1}"#;
    let limits = Limits { memory: 40, ..LIMITS };
    let failure = run_with("ShowPlayer", &show, &[player], limits).expect_err("out of memory");
    assert_eq!(failure.code(), Code::MemoryLimitExceeded);
    let limits = Limits { fuel: 4, ..LIMITS };
    let failure = run_with("ShowPlayer", &show, &[player], limits).expect_err("out of fuel");
    assert_eq!(failure.code(), Code::BudgetExceeded);
}

/// Review finding: with memory and fuel both short, `encode_json` fails on memory first (D-88), counting the text's
/// 16-byte header, and the memory is charged when only the fuel is short.
#[test]
fn review_encode_json_fails_on_memory_before_fuel() {
    let show = builtin("encode_json", &[&input("p")]);
    let player = r#"{"name": "a long enough name to be charged", "score": 1}"#;
    let limits = Limits { fuel: 2, memory: 40 };
    let failure = run_with("ShowPlayer", &show, &[player], limits).expect_err("both short");
    assert_eq!(failure.code(), Code::MemoryLimitExceeded);
    // Room for the 54 bytes (16 + 56) but not the fuel: the text was allocated first.
    let limits = Limits { fuel: 3, memory: 72 };
    let failure = run_with("ShowPlayer", &show, &[player], limits).expect_err("fuel short");
    assert_eq!(failure.code(), Code::BudgetExceeded);
    let limits = Limits {
        fuel: MAX_FUEL,
        memory: 71,
    };
    assert_eq!(
        run_with("ShowPlayer", &show, &[player], limits)
            .expect_err("one byte short")
            .code(),
        Code::MemoryLimitExceeded
    );
    assert!(
        run_with(
            "ShowPlayer",
            &show,
            &[player],
            Limits {
                fuel: MAX_FUEL,
                memory: 72
            }
        )
        .is_ok()
    );
}

/// Review finding: a malformed number or a stray `]` costs no value fuel before the text is `nothing`.
#[test]
fn review_malformed_json_is_nothing_not_a_fuel_failure() {
    let number = decode(&input("raw"), r#"{"t": "Number"}"#);
    let out = run_with("ReadNumber", &number, &[&quoted("01")], Limits { fuel: 3, ..LIMITS }).expect("nothing");
    assert_eq!(out.value, Value::Nothing);
    let read = decode(&input("raw"), &record("Player"));
    let raw = quoted(r#"{"name": "A", "score": 1, "extra": [1,]}"#);
    let out = run_with("ReadPlayer", &read, &[&raw], Limits { fuel: 8, ..LIMITS }).expect("nothing");
    assert_eq!(out.value, Value::Nothing);
}
