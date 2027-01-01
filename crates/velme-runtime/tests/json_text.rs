//! `decode_json` in a goal run (`language/14` R-BLT-13): the value it builds is a body's value like any other, so a
//! domain field it filled with a base value is met by output membership (`runtime/30` R-RUN-26). And the JSON and text
//! builtins on both backends (`runtime/31` R-SBX-08, §8, D-184, D-198): the same values, failures, fuel and memory.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use velme_builtins::Value;
use velme_builtins::limits::MAX_LIST_SIZE;
use velme_builtins::memory::{size_of, text_bytes};
use velme_check::wired_goal;
use velme_diagnostics::Code;
use velme_runtime::{Backend, FetchCredentials, GoalRun, Lock, Options, Registry, Store, Wasm, run_goal};
use velme_sema::hir::Program;
use velme_test_support::ir_json::{builtin, decode, input};
use velme_test_support::{goal_id, install, program, valid_ir};

const FILE: &str = "json_text.velme";

const SOURCE: &str = "language: velme/0.3

type Score = Number where value >= 0
type Scored:
    score: Score

goal ReadScored(raw: Text) -> Scored?:
    plan: \"Read a scored record out of raw.\"
";

fn installed(name: &str) -> (PathBuf, Program) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("json_text").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("project directory");
    let program = program(SOURCE);
    let goal = wired_goal(&program, goal_id(&program, "ReadScored")).expect("the compiler's half");
    let mut ir = serde_json::to_value(goal).expect("IR");
    ir["body"] = decode(input("raw"), json!({"t": "Record", "name": "Scored"}));
    install(&dir, FILE, &program, &ir.to_string());
    (dir, program)
}

fn run(project: &Path, program: &Program, raw: &str, backend: Backend) -> GoalRun {
    let lock = Lock::read(project).expect("lock").expect("a lock");
    let id = goal_id(program, "ReadScored");
    let registry = Registry::load(program, id, FILE, &lock, &Store::new(project)).expect("registry");
    let options = Options {
        backend,
        ..Options::default()
    };
    run_goal(program, id, SOURCE, &registry, vec![Value::text(raw)], options)
}

fn codes(run: &GoalRun) -> Vec<Code> {
    run.result()
        .expect_err("a failure")
        .into_iter()
        .map(|d| d.code)
        .collect()
}

/// AC-BLT-22: `decode_json` into a record with an `Score`-typed field returns the base value for `-5`, and a goal
/// returning that record as its output fails `VL0504`.
#[test]
fn ac_blt_22_a_decoded_domain_field_outside_its_domain_fails_the_goal_output() {
    let (project, program) = installed("ac_blt_22");
    let ran = run(&project, &program, r#"{"score": -5, "extra": true}"#, Backend::Interp);
    assert_eq!(codes(&ran), [Code::OutputOutsideDomain]);
    let message = ran.result().expect_err("a failure")[0].message.clone();
    assert!(
        message.contains("`ReadScored` returned a value outside `Score` at `result.score`"),
        "{message}"
    );
    let ok = run(&project, &program, r#"{"score": 5, "extra": true}"#, Backend::Interp);
    assert!(ok.result().is_ok(), "{:?}", ok.result());
    // Not a record of the type: `nothing`, and nothing is in every domain.
    assert_eq!(
        run(&project, &program, "[]", Backend::Interp).result(),
        Ok(Value::Nothing)
    );
}

/// R-SBX-16: a goal with a `decode` node runs on WASM, explicitly or on `auto`, with the interpreter's result.
#[test]
fn a_goal_with_a_decode_node_runs_on_wasm() {
    let (project, program) = installed("on_wasm");
    let wasm = Arc::new(Wasm::new(None));
    for raw in [r#"{"score": 5}"#, r#"{"score": -5}"#, "[]"] {
        let interp = run(&project, &program, raw, Backend::Interp);
        let explicit = run(&project, &program, raw, Backend::Wasm(Arc::clone(&wasm)));
        let auto = run(&project, &program, raw, Backend::Auto(Arc::clone(&wasm)));
        assert_eq!(explicit.result(), interp.result(), "{raw}");
        assert_eq!(auto.result(), interp.result(), "{raw}");
    }
}

#[test]
fn ac_blt_32_header_costs_and_results_match_on_wasm() {
    let program = program(
        "language: velme/0.3\n\ngoal Pick(r: HttpResponse, name: Text) -> Text?:\n    plan: \"Pick a header.\"\n",
    );
    let goal = goal_id(&program, "Pick");
    let mut document = serde_json::to_value(wired_goal(&program, goal).expect("goal")).expect("IR");
    document["body"] = builtin("header", &[input("r"), input("name")]);
    let ir = valid_ir(&program, &document.to_string());
    let response = r#"{"status":200,"headers":[{"name":"x-a","value":"1"},{"name":"content-type","value":"text/plain"},{"name":"content-type","value":"later"}],"body":""}"#;
    let response = velme_ir::decode_str(response, &program.goals[goal.0].params[0].ty, &program).expect("response");
    let wasm = Arc::new(Wasm::new(None));
    for name in ["Content-Type", "content-type", "accept", "X-A", "", "CONTENT-TYPe"] {
        let inputs = [response.clone(), Value::text(name)];
        let (result, spent) = velme_test_support::differential::differential(&wasm, &program, goal, &ir, &inputs)
            .expect("backends agree");
        if name == "Content-Type" {
            assert_eq!(result.expect("header"), Value::text("text/plain"));
            assert_eq!(spent.fuel, 7);
        }
    }
}

#[test]
fn ac_blt_27_to_number_matches_on_wasm() {
    let program = program("language: velme/0.3\n\ngoal Parse(raw: Text) -> Number?:\n    plan: \"Parse a number.\"\n");
    let goal = goal_id(&program, "Parse");
    let mut document = serde_json::to_value(wired_goal(&program, goal).expect("goal")).expect("IR");
    document["body"] = builtin("to_number", &[input("raw")]);
    let ir = valid_ir(&program, &document.to_string());
    let wasm = Arc::new(Wasm::new(None));
    for raw in [
        "",
        "-",
        ".1",
        "1.",
        "--1",
        " 1",
        "12 ",
        "+1",
        "1e2",
        "1,000",
        "1_000",
        "01",
        "007",
        "12.5",
        "-0.000",
        "1.2300",
        "0.0000000000000000000000000001",
        "0.00000000000000000000000000001",
        "79228162514264337593543950335",
        "79228162514264337593543950336",
        "0000000000000000000000000000000000000001",
    ] {
        let (result, _) =
            velme_test_support::differential::differential(&wasm, &program, goal, &ir, &[Value::text(raw)])
                .unwrap_or_else(|e| panic!("{raw:?}: {e}"));
        assert!(result.is_ok(), "{raw:?}: {result:?}");
    }
    for digits in 0..=32 {
        for sign in ["", "-"] {
            let raw = format!("{sign}0.{}1", "0".repeat(digits));
            let (result, _) =
                velme_test_support::differential::differential(&wasm, &program, goal, &ir, &[Value::text(&raw)])
                    .unwrap_or_else(|e| panic!("{raw:?}: {e}"));
            assert!(result.is_ok(), "{raw:?}: {result:?}");
        }
    }
    let (_, spent) =
        velme_test_support::differential::differential(&wasm, &program, goal, &ir, &[Value::text(&"1".repeat(65))])
            .expect("65-byte number costs agree");
    assert_eq!(spent.fuel, (1 + 2) + 1);
}

const CORPUS: &str = r#"language: velme/0.3

type Tag:
    name: Text
    weight: Number?

type Doc:
    title: Text
    count: Number
    ok: Boolean
    main: Tag
    tags: List<Tag>
    grid: List<List<Number?>>
    note: Text?
    child: Tag?

type Player:
    name: Text
    score: Number

type Grid:
    rows: List<List<Number>>

goal ReadDoc(raw: Text) -> Doc?:
    plan: "Read a doc."

goal ReadTag(raw: Text) -> Tag?:
    plan: "Read a tag."

goal ReadTags(raw: Text) -> List<Tag>?:
    plan: "Read tags."

goal ReadNumbers(raw: Text) -> List<Number>?:
    plan: "Read numbers."

goal ReadNumber(raw: Text) -> Number?:
    plan: "Read a number."

goal ReadText(raw: Text) -> Text?:
    plan: "Read a text."

goal ReadFlags(raw: Text) -> List<Boolean?>?:
    plan: "Read flags."

goal ReadGrid(raw: Text) -> Grid?:
    plan: "Read a grid."

goal ShowDoc(d: Doc) -> Text:
    plan: "Encode a doc."

goal ShowPlayer(p: Player) -> Text:
    plan: "Encode a player."

goal RoundTrip(d: Doc) -> Doc?:
    plan: "Encode, then decode."

goal Pieces(raw: Text, sep: Text) -> List<Text>:
    plan: "Split."
"#;

/// The goal `goal` of the corpus program with `body`, validated.
fn corpus_ir(program: &Program, goal: &str, body: serde_json::Value) -> (velme_sema::hir::GoalId, velme_ir::ValidIr) {
    let id = goal_id(program, goal);
    let mut document = serde_json::to_value(wired_goal(program, id).expect("goal")).expect("IR");
    document["body"] = body;
    (id, valid_ir(program, &document.to_string()))
}

fn record(name: &str) -> serde_json::Value {
    json!({"t": "Record", "name": name})
}

/// The outcome of `goal` on `inputs`, the same on both backends at the system limits and one unit of fuel or byte
/// of memory short (R-SBX-15).
fn both(
    wasm: &Arc<Wasm>,
    program: &Program,
    (goal, ir): &(velme_sema::hir::GoalId, velme_ir::ValidIr),
    inputs: &[Value],
) -> velme_test_support::differential::Outcome {
    velme_test_support::differential::differential(wasm, program, *goal, ir, inputs)
        .unwrap_or_else(|e| panic!("{inputs:?}: {e}"))
}

/// A doc whose every field is filled, with escapes, an unknown member and spaces.
const DOC: &str = r#"{"title": "T\u00e9\ud83d\ude00 \"q\" \\ \/ \b\f\n\r\t", "count": 12.50, "ok": true,
 "main": {"weight": 1e2, "name": "m"}, "tags": [{"name": "a", "weight": null}, {"x": [1, {"y": []}], "name": "b",
 "weight": -0.25E+1}], "grid": [[1, null, -0], [], [3.25]], "note": null, "child": {"name": "c", "weight": 7},
 "extra": {"deep": [true, false, null, "s", -1.5e-3, {}]}}"#;

/// AC-SBX-15: `decode_json` over malformed JSON, inexact numbers, duplicate keys, deep unknown members with mixed
/// brackets, and nested lists gives the same value or failure, fuel and memory on both backends (R-SBX-08, R-SBX-19).
#[test]
fn ac_sbx_15_decode_json_is_the_same_on_both_backends() {
    let program = program(CORPUS);
    let wasm = Arc::new(Wasm::new(None));
    let doc = corpus_ir(&program, "ReadDoc", decode(input("raw"), record("Doc")));
    let full = both(&wasm, &program, &doc, &[Value::text(DOC)]);
    assert!(matches!(full.0, Ok(Value::Record(_))), "{full:?}");
    // Every prefix of the doc is malformed, and fails wherever it stops, after the fuel it has spent so far.
    for end in 0..DOC.len() {
        if let Some(prefix) = DOC.get(..end) {
            let (result, _) = both(&wasm, &program, &doc, &[Value::text(prefix)]);
            assert_eq!(result, Ok(Value::Nothing), "{prefix}");
        }
    }
    let with = |member: &str| DOC.replacen("\"note\": null", member, 1);
    let deep = |levels: usize, open: &str, close: &str| {
        format!(
            "\"note\": null, \"skipped\": {}1{}",
            open.repeat(levels),
            close.repeat(levels)
        )
    };
    let mut cases = vec![
        // Unknown members nested past two groups of 64 levels, lists and objects mixed, then a bracket that
        // doesn't close what is open at one level of it.
        with(&deep(200, "[", "]")),
        with(&deep(130, "{\"a\": [", "]}")),
        with(&deep(70, "[{\"b\":", "}]")),
        with(&format!(
            "\"note\": null, \"skipped\": {}1{}}}{}",
            "[".repeat(65),
            "]".repeat(64),
            "]"
        )),
        with(&format!(
            "\"note\": null, \"skipped\": {}1{}]",
            "{\"k\":".repeat(66),
            "}".repeat(65)
        )),
        with("\"note\": null, \"skipped\": [1, 2}"),
        with("\"note\": null, \"skipped\": {\"a\": 1]"),
        with("\"note\": null, \"skipped\": [{\"a\": [1}]]"),
        with("\"note\": null, \"skipped\": {\"a\" 1}"),
        with("\"note\": null, \"skipped\": {1: 1}"),
        with("\"note\": null, \"skipped\": [1,]"),
        with("\"note\": null, \"skipped\": 01"),
        with("\"note\": null, \"skipped\": \"\\ud800\""),
        with("\"note\": null, \"skipped\": 1e-999999999999"),
        // A duplicate of a declared field is `nothing`; of an unknown member, it still decodes.
        with("\"note\": null, \"note\": null"),
        with("\"note\": null, \"x\": 1, \"x\": 2"),
        // Missing, mistyped and present fields.
        DOC.replacen("\"note\": null, ", "", 1),
        with("\"note\": 5"),
        with("\"note\": \"a note\""),
        DOC.replacen("12.50", "\"12\"", 1),
        DOC.replacen("true", "1", 1),
        DOC.replacen("true", "truex", 1),
        DOC.replacen("true", "tru", 1),
        DOC.replacen("[3.25]", "[3.25, \"x\"]", 1),
        DOC.replacen("[3.25]", "3.25", 1),
        format!("{DOC} x"),
        format!(" \n\t{DOC}\r\n "),
        "null".to_owned(),
        "[]".to_owned(),
        String::new(),
    ];
    // Numbers: inexact ones are `nothing`, and so is what JSON's grammar rejects.
    for number in [
        "1e-29",
        "1e29",
        "79228162514264337593543950336",
        "79228162514264337593543950335",
        "0.00000000000000000000000000001",
        "0.0000000000000000000000000001",
        "1234567890123456789012345678901",
        "12345678901234567890123456789e-28",
        "1e99999999999999999999",
        "0e99999999999999999999999",
        "-0.0",
        "100e-2",
        "1.0e1",
        "1E28",
        "1e+0028",
        "-12.5e-1",
        "01",
        "1.",
        ".5",
        "-",
        "1e",
        "1e+",
        "+1",
        "--1",
        "0x10",
        "1.5.5",
    ] {
        cases.push(DOC.replacen("12.50", number, 1));
    }
    // Strings: escapes, surrogates and raw control characters.
    for title in [
        r#""\u0041\u00e9\u20ac\ud834\udd1e""#,
        r#""\ud800""#,
        r#""\udc00""#,
        r#""\ud800\u0041""#,
        r#""\ud800x""#,
        r#""\x""#,
        r#""\u00g0""#,
        r#""\u00""#,
        "\"\u{1}\"",
        "\"tab\tinside\"",
        "\"é ü 😀\"",
        r#""unterminated"#,
    ] {
        cases.push(DOC.replacen(r#""m""#, title, 1));
    }
    for case in &cases {
        let _ = both(&wasm, &program, &doc, &[Value::text(case)]);
    }
    // Other types at the top, and lists of them.
    let read = |goal: &str, ty: serde_json::Value| corpus_ir(&program, goal, decode(input("raw"), ty));
    let numbers = read("ReadNumbers", json!({"t": "List", "of": {"t": "Number"}}));
    for raw in [
        "[1,2,3]",
        " [ ] ",
        "[1,]",
        "[,1]",
        "[1 2]",
        "[[1]]",
        "[1e-29]",
        "[",
        "]",
        "[-0, 0.10]",
    ] {
        let _ = both(&wasm, &program, &numbers, &[Value::text(raw)]);
    }
    let one = read("ReadNumber", json!({"t": "Number"}));
    for raw in ["5", " -0 ", "1e-29", "null", "5 5", "1e28", "\"5\""] {
        let _ = both(&wasm, &program, &one, &[Value::text(raw)]);
    }
    let text = read("ReadText", json!({"t": "Text"}));
    for raw in [r#""abc""#, r#""\u00e9\n""#, r#""""#, "abc", r#""a"b""#] {
        let _ = both(&wasm, &program, &text, &[Value::text(raw)]);
    }
    let flags = read(
        "ReadFlags",
        json!({"t": "List", "of": {"t": "Optional", "of": {"t": "Boolean"}}}),
    );
    for raw in ["[true,null,false]", "[null]", "[nul]", "[true false]", "[]"] {
        let _ = both(&wasm, &program, &flags, &[Value::text(raw)]);
    }
    let tags = read("ReadTags", json!({"t": "List", "of": record("Tag")}));
    for raw in [
        r#"[{"name": "a", "weight": 1}, {"name": "b", "weight": null, "z": [[{}]]}]"#,
        r#"[{"name": "a"}]"#,
        r#"[{"name": "a", "weight": 1, "name": "b"}]"#,
    ] {
        let _ = both(&wasm, &program, &tags, &[Value::text(raw)]);
    }
}

/// AC-SBX-15: a decoded list past `max_list_size` fails with `VL0606` at the same item, after the same fuel, on
/// both backends (D-198).
#[test]
fn ac_sbx_15_a_decoded_list_past_the_limit_fails_the_same_on_both_backends() {
    let program = program(CORPUS);
    let wasm = Arc::new(Wasm::new(None));
    let numbers = corpus_ir(
        &program,
        "ReadNumbers",
        decode(input("raw"), json!({"t": "List", "of": {"t": "Number"}})),
    );
    let at_limit = format!("[{}0]", "0,".repeat(9_999));
    assert!(both(&wasm, &program, &numbers, &[Value::text(&at_limit)]).0.is_ok());
    let past = format!("[{}0]", "0,".repeat(10_000));
    let (result, _) = both(&wasm, &program, &numbers, &[Value::text(&past)]);
    assert_eq!(result.expect_err("too long").code, Code::SizeLimitExceeded);
}

/// The scratch stack opened to `open` bytes on both backends before `ir` runs on `raw`: the outcome, which must be
/// the same, figures included (R-SBX-19).
fn stacked(ir: &velme_ir::ValidIr, raw: &str, open: u32) -> Result<Value, velme_builtins::execution::Failure> {
    stacked_with(ir, raw, open, velme_builtins::execution::Limits::SYSTEM)
}

fn stacked_with(
    ir: &velme_ir::ValidIr,
    raw: &str,
    open: u32,
    limits: velme_builtins::execution::Limits,
) -> Result<Value, velme_builtins::execution::Failure> {
    use velme_builtins::execution::Interrupt;
    let inputs = [Value::text(raw)];
    let mut evaluator = velme_interp::Evaluator::new(limits);
    evaluator.bind_input(&ir.goal().inputs[0].0, inputs[0].clone());
    evaluator.push_scratch(u64::from(open)).expect("room to open");
    let interpreted = (evaluator.eval(ir.body()), evaluator.spent());
    let module = velme_wasm::emit(ir).expect("a module");
    let loaded = velme_wasm::Sandbox::new(None)
        .expect("a sandbox")
        .load(&module)
        .expect("loads");
    let run = loaded
        .with_scratch_open(open)
        .run(&inputs, limits, &Interrupt::new(|| false));
    assert_eq!((run.result, run.spent), interpreted, "open {open}");
    assert_eq!(run.backstop, None);
    interpreted.0
}

/// AC-SBX-15: a decoded list's frame grows 24 bytes an item, and a list too long for the scratch stack fails with
/// `VL0610` at the same item on both backends; so does a skipped member's nesting, which grows the frame 8 bytes
/// every 64 levels, on a frame of its own or on the open list's (R-SBX-19, D-184, D-197).
#[test]
fn ac_sbx_15_decode_fails_vl0610_at_the_same_item_on_both_backends() {
    use velme_wasm::abi::STACK_BYTES;
    let program = program(CORPUS);
    let (_, numbers) = corpus_ir(
        &program,
        "ReadNumbers",
        decode(input("raw"), json!({"t": "List", "of": {"t": "Number"}})),
    );
    let raw = "[1, 2, 3, 4, 5, 6, 7, 8]";
    // Room for the frame and five items: the sixth item's growth is one byte too many.
    let five = STACK_BYTES - 64 - 24 * 5;
    let failure = stacked(&numbers, raw, five).expect_err("too deep");
    assert_eq!(failure.code(), Code::NestingTooDeep);
    assert!(stacked(&numbers, raw, STACK_BYTES - 64 - 24 * 8).is_ok());
    assert!(stacked(&numbers, "[]", STACK_BYTES - 64).is_ok());
    assert!(stacked(&numbers, "[]", STACK_BYTES - 63).is_err());
    // A skipped member 65 levels deep: its own frame of 64, then 8 bytes for each group of 64 levels.
    let (_, tag) = corpus_ir(&program, "ReadTag", decode(input("raw"), record("Tag")));
    let deep = format!(
        r#"{{"name": "a", "skipped": {}{}, "weight": 1}}"#,
        "[".repeat(65),
        "]".repeat(65)
    );
    assert!(stacked(&tag, &deep, STACK_BYTES - 64 - 16).is_ok());
    let failure = stacked(&tag, &deep, STACK_BYTES - 64 - 15).expect_err("too deep");
    assert_eq!(failure.code(), Code::NestingTooDeep);
    let shallow = deep.replace("[[", "[").replace("]]", "]");
    assert!(stacked(&tag, &shallow, STACK_BYTES - 64 - 15).is_ok());
    // Inside a decoded list, the bits grow the list's frame instead.
    let (_, tags) = corpus_ir(
        &program,
        "ReadTags",
        decode(input("raw"), json!({"t": "List", "of": record("Tag")})),
    );
    let raw = format!(
        r#"[{{"name": "a", "weight": 1, "z": {}{}}}]"#,
        "{\"k\":".repeat(64),
        "1}".repeat(64)
    );
    assert!(stacked(&tags, &raw, STACK_BYTES - 64 - 8).is_ok());
    assert!(stacked(&tags, &raw, STACK_BYTES - 64 - 7).is_err());
}

/// AC-SBX-15, AC-BLT-24: `encode_json` gives the same text, fuel and memory on both backends, and decoding it again
/// gives the value back.
#[test]
fn ac_sbx_15_encode_json_round_trips_the_same_on_both_backends() {
    let program = program(CORPUS);
    let wasm = Arc::new(Wasm::new(None));
    let doc = goal_id(&program, "ShowDoc");
    let ty = &program.goals[doc.0].params[0].ty;
    let canonical = DOC
        .replace("1e2", "100")
        .replace("-0.25E+1", "-2.5")
        .replace("12.50", "12.5")
        .replace("-0]", "0]")
        .replace(r#""x": [1, {"y": []}], "#, "");
    let canonical = canonical
        .get(..canonical.find(",\n \"extra\"").expect("the extra member"))
        .expect("a prefix");
    let value = velme_ir::decode_str(&format!("{canonical}}}"), ty, &program).expect("a doc");
    let show = corpus_ir(&program, "ShowDoc", builtin("encode_json", &[input("d")]));
    let (shown, _) = both(&wasm, &program, &show, std::slice::from_ref(&value));
    let Ok(Value::Text(shown)) = shown else {
        panic!("a text: {shown:?}")
    };
    // Canonical: keys sorted, no space.
    assert!(shown.starts_with(r#"{"child":{"name":"c","weight":7},"count":12.5,"grid":[[1,null,0],[],[3.25]],"#));
    let round = corpus_ir(
        &program,
        "RoundTrip",
        decode(builtin("encode_json", &[input("d")]), record("Doc")),
    );
    let (back, _) = both(&wasm, &program, &round, std::slice::from_ref(&value));
    assert_eq!(back, Ok(value));
}

/// AC-BLT-25 on both backends: `decode_json` of 65 bytes holding 3 values costs `1 + 2 + 3`, and `encode_json` of a
/// value rendered as 65 bytes in 3 values costs `1 + 2 + 3`, each with the one node that reads the text.
#[test]
fn ac_blt_25_decode_and_encode_cost_the_same_on_both_backends() {
    let program = program(CORPUS);
    let wasm = Arc::new(Wasm::new(None));
    let text = format!("{{\"rows\":[[]]}}{}", " ".repeat(65 - 13));
    let grid = corpus_ir(&program, "ReadGrid", decode(input("raw"), record("Grid")));
    let (result, spent) = both(&wasm, &program, &grid, &[Value::text(&text)]);
    assert!(result.is_ok());
    assert_eq!(spent.fuel, (1 + 2 + 3) + 1);
    let show = corpus_ir(&program, "ShowPlayer", builtin("encode_json", &[input("p")]));
    let player = goal_id(&program, "ShowPlayer");
    let ty = &program.goals[player.0].params[0].ty;
    let p = velme_ir::decode_str(
        &format!(r#"{{"name": "{}", "score": 1}}"#, "n".repeat(44)),
        ty,
        &program,
    )
    .expect("a player");
    let (result, spent) = both(&wasm, &program, &show, &[p]);
    let Ok(Value::Text(shown)) = result else {
        panic!("a text")
    };
    assert_eq!(shown.len(), 65);
    assert_eq!((spent.fuel, spent.memory), ((1 + 2 + 3) + 1, 16 + 72));
}

/// AC-BLT-27 and AC-BLT-32, the `split` half, on both backends: the parts, and `1 + ⌈bytes·separator/64⌉ + parts`.
#[test]
fn ac_blt_32_split_costs_and_results_match_on_wasm() {
    let program = program(CORPUS);
    let wasm = Arc::new(Wasm::new(None));
    let pieces = corpus_ir(&program, "Pieces", builtin("split", &[input("raw"), input("sep")]));
    let split = |raw: &str, sep: &str| both(&wasm, &program, &pieces, &[Value::text(raw), Value::text(sep)]);
    let by_comma = format!("{},{},{}", "a".repeat(30), "b".repeat(30), "cc");
    assert_eq!(split(&by_comma, ",").1.fuel, (1 + 1 + 3) + 2);
    let by_dashes = format!("{}--{}", "a".repeat(30), "b".repeat(32));
    assert_eq!(split(&by_dashes, "--").1.fuel, (1 + 2 + 2) + 2);
    let texts = |parts: &[&str]| Ok(Value::list(parts.iter().map(|p| Value::text(p)).collect()));
    assert_eq!(split("a,b", ",").0, texts(&["a", "b"]));
    assert_eq!(split("a,,b", ",").0, texts(&["a", "", "b"]));
    assert_eq!(split("a,", ",").0, texts(&["a", ""]));
    assert_eq!(split("", ",").0, texts(&[""]));
    assert_eq!(split("aaa", "aa").0, texts(&["", "a"]));
    assert_eq!(split("é,ü", ",").0, texts(&["é", "ü"]));
    assert_eq!(split("x", "longer than x").0, texts(&["x"]));
}

/// D-198: `split` by an empty separator is `VL0602`, and into more parts than `max_list_size` `VL0606`, with the
/// interpreter's message and figures on both backends: the module raises reasons 7 and 8, and the host words them.
#[test]
fn d_198_split_failures_are_the_same_on_both_backends() {
    let program = program(CORPUS);
    let wasm = Arc::new(Wasm::new(None));
    let pieces = corpus_ir(&program, "Pieces", builtin("split", &[input("raw"), input("sep")]));
    let (empty, _) = both(&wasm, &program, &pieces, &[Value::text("a,b"), Value::text("")]);
    let empty = empty.expect_err("an empty separator");
    assert_eq!(empty.code, Code::ArithmeticError);
    assert!(
        empty.message.contains("split text by an empty separator"),
        "{}",
        empty.message
    );
    let many = ",".repeat(10_000);
    let (long, _) = both(&wasm, &program, &pieces, &[Value::text(&many), Value::text(",")]);
    let long = long.expect_err("too many parts");
    assert_eq!(long.code, Code::SizeLimitExceeded);
    assert_eq!(
        long.notes,
        vec!["it asked for a list of more than 10000 items; at most 10000 are allowed"]
    );
    let at_limit = ",".repeat(9_999);
    assert!(
        both(&wasm, &program, &pieces, &[Value::text(&at_limit), Value::text(",")])
            .0
            .is_ok()
    );
}

/// Review finding P4j r1 F1: emitted `split` searched byte by byte, so a long separator in a long text took
/// `text × separator` steps before its fuel was charged. Two-Way matching makes the search linear: a 200 KB text and a
/// 100 KB separator that almost matches everywhere run out of fuel (`VL0601`) with the interpreter's figures, at once.
#[test]
fn p4j_r1_f1_a_long_separator_runs_out_of_fuel_at_once_on_both_backends() {
    let program = program(CORPUS);
    let wasm = Arc::new(Wasm::new(None));
    let pieces = corpus_ir(&program, "Pieces", builtin("split", &[input("raw"), input("sep")]));
    let text = "a".repeat(200_000);
    let separator = format!("{}b", "a".repeat(99_999));
    let started = Instant::now();
    let (result, _) = both(&wasm, &program, &pieces, &[Value::text(&text), Value::text(&separator)]);
    assert_eq!(result.expect_err("out of fuel").code, Code::BudgetExceeded);
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

/// Review finding P4j r1 F1: Two-Way matching shifts by the separator's period, so periodic separators (`aa…ab`,
/// `abab…`) are where a shift could skip a match or find an overlapping one. Every text over `a` and `b` up to 7
/// bytes, and some long periodic ones, split as the interpreter splits them, with the same fuel and memory.
#[test]
fn p4j_r1_f1_periodic_separators_split_as_the_interpreter_does() {
    let program = program(CORPUS);
    let wasm = Arc::new(Wasm::new(None));
    let pieces = corpus_ir(&program, "Pieces", builtin("split", &[input("raw"), input("sep")]));
    let mut separators: Vec<String> = Vec::new();
    for n in 1..=5 {
        separators.push(format!("{}b", "a".repeat(n)));
        separators.push(format!("b{}", "a".repeat(n)));
        separators.push("ab".repeat(n));
        separators.push(format!("{}a", "ab".repeat(n)));
        separators.push("a".repeat(n));
    }
    separators.extend(["aba", "abaab", "abaababa", "baab", "aabaa"].map(str::to_owned));
    let mut texts: Vec<String> = Vec::new();
    for len in 0..=7 {
        for bits in 0..1u32 << len {
            texts.push((0..len).map(|i| if bits >> i & 1 == 1 { 'b' } else { 'a' }).collect());
        }
    }
    texts.extend([
        "ab".repeat(40),
        "aab".repeat(30),
        format!("{}b", "a".repeat(70)),
        "abaababaab".repeat(9),
    ]);
    for separator in &separators {
        for text in &texts {
            let _ = both(&wasm, &program, &pieces, &[Value::text(text), Value::text(separator)]);
        }
    }
}

/// The FNV-1a hash, 32-bit, emitted `decode` finds a member name by.
fn fnv1a(name: &str) -> u32 {
    name.bytes()
        .fold(0x811C_9DC5, |h: u32, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

/// Review finding P4j r1 F2: emitted `decode` compared a member name with every field, so a record of many fields
/// with long names cost each byte of a name once a field. It now finds the name by its hash, then compares it with
/// the one or few fields of that hash and length. Two fields of the same hash are both found; an unknown member of a
/// field's hash and length is not that field; and duplicates, missing fields, escaped names and unknown members
/// between are read as the interpreter reads them.
#[test]
fn p4j_r1_f2_a_name_of_a_fields_hash_is_found_only_by_comparing() {
    // The first two pairs of names `f_` and six letters, counting in base 26 from the first letter, that share their
    // hash.
    let [(a, b), (c, d)] = [("f_loczfa", "f_vfbppa"), ("f_ltfzfa", "f_voeppa")];
    assert_eq!(fnv1a(a), fnv1a(b));
    assert_eq!(fnv1a(c), fnv1a(d));
    let source = format!(
        "language: velme/0.3\n\ntype C:\n    {a}: Number\n    {b}: Number\n    {c}: Text\n\n\
         goal ReadC(raw: Text) -> C?:\n    plan: \"Read.\"\n"
    );
    let program = program(&source);
    let wasm = Arc::new(Wasm::new(None));
    let read = corpus_ir(&program, "ReadC", decode(input("raw"), record("C")));
    let escaped: String = a.bytes().map(|byte| format!("\\u{byte:04x}")).collect();
    let texts = [
        format!(r#"{{"{a}": 1, "{b}": 2, "{c}": "x"}}"#),
        format!(r#"{{"{a}": 1, "{b}": 2, "{c}": "x", "{d}": 5}}"#),
        format!(r#"{{"{d}": [{{"z": [1]}}], "{c}": "x", "{b}": 2, "{a}": 1}}"#),
        format!(r#"{{"{b}": 2, "{a}": 1, "{a}": 3, "{c}": "x"}}"#),
        format!(r#"{{"{a}": 1, "{d}": "x", "{b}": 2}}"#),
        format!(r#"{{"{escaped}": 1, "{b}": 2, "{c}": "x"}}"#),
        format!(r#"{{"{a}": 1, "{b}": 2, "{c}": 3}}"#),
    ];
    let present: Vec<bool> = texts
        .iter()
        .map(|text| {
            matches!(
                both(&wasm, &program, &read, &[Value::text(text)]).0,
                Ok(Value::Record(_))
            )
        })
        .collect();
    assert_eq!(present, [true, true, true, false, false, true, false]);
}

/// Review finding P4j r1 F2: emitted `decode` counted each list's items by reading the list again, once for each list
/// around it, before reading them into it. Items now wait on a stack at the top of the value's memory and are moved
/// into their list once it ends: 31 levels of lists, the most a source line declares, and lists of records whose
/// fields hold lists, are read as the interpreter reads them, with the same fuel and memory.
#[test]
fn p4j_r1_f2_deep_lists_and_lists_of_records_read_as_the_interpreter_reads_them() {
    let mut deep = "Text".to_owned();
    let mut deep_ir = json!({"t": "Text"});
    for _ in 0..31 {
        deep = format!("List<{deep}>");
        deep_ir = json!({"t": "List", "of": deep_ir});
    }
    let source = format!(
        "language: velme/0.3\n\ntype Row:\n    n: Number\n    tags: List<Text>\n    grid: List<List<Number>>?\n\n\
         goal ReadDeep(raw: Text) -> {deep}?:\n    plan: \"Read.\"\n\n\
         goal ReadRows(raw: Text) -> List<Row>?:\n    plan: \"Read.\"\n"
    );
    let program = program(&source);
    let wasm = Arc::new(Wasm::new(None));
    let read = corpus_ir(&program, "ReadDeep", decode(input("raw"), deep_ir));
    let nest = |levels: usize, inner: &str| format!("{}{inner}{}", "[".repeat(levels), "]".repeat(levels));
    for (levels, inner) in [(30, r#"["a", "b"]"#), (30, "[]"), (29, r#"[["a"], ["b", "c"], []]"#)] {
        let (result, _) = both(&wasm, &program, &read, &[Value::text(&nest(levels, inner))]);
        assert!(matches!(result, Ok(Value::List(_))), "{inner}: {result:?}");
    }
    let shallow = format!("{}[\"a\"]{}", "[".repeat(29), "]".repeat(29));
    assert_eq!(
        both(&wasm, &program, &read, &[Value::text(&shallow)]).0,
        Ok(Value::Nothing)
    );
    let rows = corpus_ir(
        &program,
        "ReadRows",
        decode(input("raw"), json!({"t": "List", "of": record("Row")})),
    );
    for text in [
        r#"[{"n": 1, "tags": ["a", "b"], "grid": [[1, 2], [], [3]]}, {"tags": [], "n": 2, "grid": null}]"#,
        r#"[{"x": [[1]], "n": 1, "tags": ["a\nb"], "grid": [[]]}, {"n": 2, "tags": ["c"], "grid": [[4]], "y": {}}]"#,
        r#"[]"#,
        r#"[{"n": 1, "tags": ["a"], "grid": [[1], [2, "x"]]}]"#,
    ] {
        let _ = both(&wasm, &program, &rows, &[Value::text(text)]);
    }
}

/// AC-SBX-40 & AC-TYP-39 (builtins + WASM parity + traces + bindings): aliased keyword fields (`type`, `result`),
/// swapped keys (`a as "b"`, `b as "a"`), JSON escapes, `""` and `$serde_json::private::Number` beside a 28-place
/// decimal, and nested records in `List`/`Optional`, all compared between WASM and native on result, wire keys,
/// errors and fuel, plus trace JSON and bindings refusal.
#[test]
fn ac_sbx_40_aliased_word_fields_and_wasm_parity() {
    let source = r#"language: velme/0.6

type Event:
    type as "event_type": Text
    result as "outcome": Number

type Swapped:
    a as "b": Text
    b as "a": Text

type Special:
    num_key as "$serde_json::private::Number": Text
    empty_key as "": Number
    escaped as "line\n\"\\t": Text

type Nested:
    items: List<Swapped>
    maybe: Swapped?

goal RoundEvent(e: Event) -> Event:
    plan: "Return e."

goal EncodeEvent(e: Event) -> Text:
    plan: "Encode e."

goal DecodeEvent(raw: Text) -> Event?:
    plan: "Decode e."

goal EncodeSwapped(s: Swapped) -> Text:
    plan: "Encode s."

goal DecodeSwapped(raw: Text) -> Swapped?:
    plan: "Decode s."

goal EncodeSpecial(s: Special) -> Text:
    plan: "Encode s."

goal DecodeSpecial(raw: Text) -> Special?:
    plan: "Decode s."

goal RoundNested(raw: Text, item: Nested) -> Text:
    plan: "Decode and encode Nested."
"#;
    let p = program(source);
    let wasm = Arc::new(Wasm::new(None));
    let ty = |name: &str| {
        let id = p.types.iter().position(|r| r.name == name).expect("record");
        velme_sema::hir::Type::Record(velme_sema::hir::TypeId(id))
    };

    // 1. Aliased `type` and `result` fields in declaration order across WASM vs native.
    let event_in = velme_ir::decode_str(r#"{"outcome":42,"event_type":"click"}"#, &ty("Event"), &p).expect("event");
    let round_event = corpus_ir(
        &p,
        "RoundEvent",
        json!({
            "kind": "record",
            "type": "Event",
            "fields": {
                "type": {"kind": "field", "field": "type", "of": input("e")},
                "result": {"kind": "field", "field": "result", "of": input("e")}
            }
        }),
    );
    let (res, _) = both(&wasm, &p, &round_event, std::slice::from_ref(&event_in));
    let returned = res.expect("ok");
    assert_eq!(
        velme_ir::encode_value(&returned).expect("encodes"),
        r#"{"event_type":"click","outcome":42}"#
    );

    let encode_event = corpus_ir(&p, "EncodeEvent", builtin("encode_json", &[input("e")]));
    let (encoded, _) = both(&wasm, &p, &encode_event, std::slice::from_ref(&event_in));
    assert_eq!(encoded, Ok(Value::text(r#"{"event_type":"click","outcome":42}"#)));

    let decode_event = corpus_ir(&p, "DecodeEvent", decode(input("raw"), record("Event")));
    let (decoded, _) = both(
        &wasm,
        &p,
        &decode_event,
        &[Value::text(r#"{"outcome":42,"event_type":"click","extra":true}"#)],
    );
    assert_eq!(
        velme_ir::encode_value(&decoded.expect("ok")).expect("encodes"),
        r#"{"event_type":"click","outcome":42}"#
    );
    // Velme field names are rejected by decode_json when aliased.
    let (wrong_keys, _) = both(
        &wasm,
        &p,
        &decode_event,
        &[Value::text(r#"{"type":"click","result":42}"#)],
    );
    assert_eq!(wrong_keys, Ok(Value::Nothing));

    // 2. Swapped keys (`a as "b"`, `b as "a"`).
    let swapped_in = velme_ir::decode_str(r#"{"a":"wire_a","b":"wire_b"}"#, &ty("Swapped"), &p).expect("swapped");
    let encode_swapped = corpus_ir(&p, "EncodeSwapped", builtin("encode_json", &[input("s")]));
    let (swapped_enc, _) = both(&wasm, &p, &encode_swapped, std::slice::from_ref(&swapped_in));
    assert_eq!(swapped_enc, Ok(Value::text(r#"{"a":"wire_a","b":"wire_b"}"#)));
    let decode_swapped = corpus_ir(&p, "DecodeSwapped", decode(input("raw"), record("Swapped")));
    let (swapped_dec, _) = both(
        &wasm,
        &p,
        &decode_swapped,
        &[Value::text(r#"{"b":"wire_b","a":"wire_a"}"#)],
    );
    let swapped_val = swapped_dec.expect("ok");
    let Value::Record(swapped_rec) = &swapped_val else {
        panic!("record");
    };
    assert_eq!(swapped_rec.get("a"), Some(&Value::text("wire_b")));
    assert_eq!(swapped_rec.get("b"), Some(&Value::text("wire_a")));
    assert_eq!(
        velme_ir::encode_value(&swapped_val).expect("decl order"),
        r#"{"b":"wire_b","a":"wire_a"}"#
    );

    // 3. Special keys (`""`, `$serde_json::private::Number`, escapes) beside 28-place decimal through both builtins.
    let special_json = r#"{"$serde_json::private::Number":"5","":0.1234567890123456789012345678,"line\n\"\\t":"ok"}"#;
    let special_in = velme_ir::decode_str(special_json, &ty("Special"), &p).expect("special");
    let encode_special = corpus_ir(&p, "EncodeSpecial", builtin("encode_json", &[input("s")]));
    let (special_enc, _) = both(&wasm, &p, &encode_special, std::slice::from_ref(&special_in));
    assert_eq!(
        special_enc,
        Ok(Value::text(
            r#"{"":0.1234567890123456789012345678,"$serde_json::private::Number":"5","line\n\"\\t":"ok"}"#
        ))
    );
    let decode_special = corpus_ir(&p, "DecodeSpecial", decode(input("raw"), record("Special")));
    let (special_dec, _) = both(&wasm, &p, &decode_special, &[Value::text(special_json)]);
    assert_eq!(
        velme_ir::encode_value(&special_dec.expect("ok")).expect("encodes"),
        special_json
    );

    // 4. Nested aliased records in List and Optional through decode_json + encode_json on both backends.
    let round_nested = corpus_ir(
        &p,
        "RoundNested",
        builtin("encode_json", &[decode(input("raw"), record("Nested"))]),
    );
    let nested_raw = r#"{"items":[{"b":"1","a":"2"}],"maybe":{"b":"3","a":"4"}}"#;
    let nested_sample = velme_ir::decode_str(nested_raw, &ty("Nested"), &p).expect("nested");
    let (nested_enc, _) = both(&wasm, &p, &round_nested, &[Value::text(nested_raw), nested_sample]);
    assert_eq!(
        nested_enc,
        Ok(Value::text(
            r#"{"items":[{"a":"2","b":"1"}],"maybe":{"a":"4","b":"3"}}"#
        ))
    );

    // 5. Trace JSON renders aliased inputs and results using effective wire keys (R-TYP-23, AC-TYP-39).
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("json_text")
        .join("ac_sbx_40_trace");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("dir");
    let ir_text = velme_ir::to_canonical_string(round_event.1.goal()).expect("canonical");
    install(&dir, "events.velme", &p, &ir_text);
    let lock = Lock::read(&dir).expect("lock").expect("some");
    let id = goal_id(&p, "RoundEvent");
    let registry = Registry::load(&p, id, "events.velme", &lock, &Store::new(&dir)).expect("registry");
    let goal_run = run_goal(
        &p,
        id,
        source,
        &registry,
        vec![event_in.clone()],
        Options {
            backend: Backend::Wasm(wasm),
            ..Options::default()
        },
    );
    let trace_json = goal_run.trace("events.velme").to_json();
    assert_eq!(
        trace_json["goal"]["inputs"][0]["value"],
        json!({"event_type": "click", "outcome": 42})
    );
    assert_eq!(
        trace_json["goal"]["value"],
        json!({"event_type": "click", "outcome": 42})
    );
    let trace_text = goal_run.trace("events.velme").to_text();
    assert!(trace_text.contains(r#""event_type":"click""#), "{trace_text}");
    assert!(trace_text.contains(r#""outcome":42"#), "{trace_text}");

    // 6. Bindings v1 refuses aliased record fields rather than emitting a wrong wire key, while playground signature
    // exposes effective wire keys.
    let policy = velme_runtime_core::embed::bindings::Policy::parse(br#"{"roots":["RoundEvent"]}"#).expect("policy");
    let lock_bytes = fs::read(dir.join("velme.lock")).expect("lock bytes");
    let snapshot = velme_runtime_core::embed::Snapshot {
        path: "events.velme",
        source: source.as_bytes(),
        config: None,
        lock: &lock_bytes,
        artifacts: &[],
    };
    let rejected = velme_runtime_core::embed::bindings::generate(
        snapshot,
        &policy,
        Arc::new(velme_runtime::SystemClock::default()),
        |id, _| Ok(Some(stored_artifact(&dir, id))),
    );
    // P16c arch F3: refused as an unsupported type, at the field.
    let Err(refusal) = rejected else {
        panic!("v1 bindings must refuse aliased fields");
    };
    assert_eq!(
        refusal.reason,
        Some(velme_runtime_core::embed::HostReason::UnsupportedType)
    );
    let detail = format!("{:?}", refusal.detail);
    assert!(detail.contains("RoundEvent.e.type"), "{detail}");
    let form_sig = velme_runtime_core::embed::bindings::signature(&p, source, |_| true).expect("form signature");
    assert_eq!(
        form_sig["types"]
            .as_array()
            .expect("types")
            .iter()
            .find(|node| node[0] == "Event")
            .expect("Event")[2],
        json!([["event_type", "Text"], ["outcome", "Number"]])
    );
}

/// P16c arch F3: a key equal to its field's name is still an explicit key (D-409), which a v1 descriptor can't say, so
/// it is refused too.
#[test]
fn p16c_arch_f3_bindings_refuse_an_explicit_key_equal_to_the_name() {
    let source =
        "language: velme/0.6\n\ntype P:\n    y as \"y\": Text\n\ngoal G(p: P) -> Text:\n    plan: \"Return p.y.\"\n";
    let p = program(source);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("json_text")
        .join("p16c_arch_f3");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("dir");
    let goal = wired_goal(&p, goal_id(&p, "G")).expect("the compiler's half");
    let mut ir = serde_json::to_value(goal).expect("IR");
    ir["body"] = json!({"kind": "field", "field": "y", "of": input("p")});
    install(&dir, "keys.velme", &p, &ir.to_string());
    let policy = velme_runtime_core::embed::bindings::Policy::parse(br#"{"roots":["G"]}"#).expect("policy");
    let lock = fs::read(dir.join("velme.lock")).expect("lock bytes");
    let snapshot = velme_runtime_core::embed::Snapshot {
        path: "keys.velme",
        source: source.as_bytes(),
        config: None,
        lock: &lock,
        artifacts: &[],
    };
    let generated = velme_runtime_core::embed::bindings::generate(
        snapshot,
        &policy,
        Arc::new(velme_runtime::SystemClock::default()),
        |id, _| Ok(Some(stored_artifact(&dir, id))),
    );
    let Err(refusal) = generated else {
        panic!("refused");
    };
    assert_eq!(
        refusal.reason,
        Some(velme_runtime_core::embed::HostReason::UnsupportedType)
    );
}

/// The bytes of artifact `id` in `dir`'s store.
fn stored_artifact(dir: &Path, id: velme_ir::Fingerprint) -> Vec<u8> {
    let name = id.to_string().replace(':', "-");
    fs::read(dir.join(".velme/artifacts").join(format!("{name}.json"))).expect("the artifact")
}

/// P16c arch F6: the values of one record type share one array of keys, however they were built: a `record` node,
/// `decode_json` or a JSON input. A copy per record is host memory no budget meters.
#[test]
fn p16c_arch_f6_records_of_one_type_share_one_key_array() {
    let source = "language: velme/0.6\n\ntype P:\n    y as \"why\": Text\n\ngoal Twice(p: P) -> List<P>:\n    plan: \"Return p twice.\"\n\ngoal Read(raw: Text) -> List<P>?:\n    plan: \"Decode raw.\"\n";
    let p = program(source);
    let shared = |value: &Value| {
        let Value::List(items) = value else { panic!("{value:?}") };
        let keys: Vec<_> = items
            .iter()
            .map(|item| match item {
                Value::Record(record) => record.json_keys().expect("aliased").clone(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(keys.len(), 2);
        assert!(Arc::ptr_eq(&keys[0], &keys[1]), "one array per record type");
    };
    let limits = velme_builtins::execution::Limits::SYSTEM;
    let run =
        |ir: &velme_ir::ValidIr, input: Value| velme_test_support::interpret(ir, vec![input], limits).expect("runs").0;

    let field = json!({"kind": "field", "field": "y", "of": input("p")});
    let built = json!({"kind": "record", "type": "P", "fields": {"y": field}});
    let (_, ir) = corpus_ir(
        &p,
        "Twice",
        json!({"kind": "list", "of": record("P"), "items": [built.clone(), built]}),
    );
    let ty = velme_sema::hir::Type::Record(velme_sema::hir::TypeId(0));
    let one = velme_ir::decode_str(r#"{"why":"a"}"#, &ty, &p).expect("decodes");
    shared(&run(&ir, one));

    let (_, ir) = corpus_ir(
        &p,
        "Read",
        decode(input("raw"), json!({"t": "List", "of": record("P")})),
    );
    let raw = r#"[{"why":"a"},{"why":"b"}]"#;
    shared(&run(&ir, Value::text(raw)));

    let list = velme_sema::hir::Type::List(Box::new(ty));
    shared(&velme_ir::decode_str(raw, &list, &p).expect("decodes"));
}

const JSON_API: &str = r#"language: velme/0.6
type Part:
    x as "X": Text?
type Packet:
    a: List<Part?>
type Wrap:
    p: Part
type Maybe:
    p: Part?
type Pair:
    a: Text?
    b: Number
type Reverse:
    b: Number
    a: Text?
type Two:
    a: Text?
    b: Text?
goal ReadPair(s: Text) -> Pair?:
    plan: "Read."
goal ReadReverse(s: Text) -> Reverse?:
    plan: "Read."
goal ReadTwo(s: Text) -> Two?:
    plan: "Read."
goal ReadPacket(s: Text) -> Packet?:
    plan: "Read."
goal Encode(v: Packet) -> Text:
    plan: "Write."
goal Items(s: Text) -> List<Text>?:
    plan: "Split."
goal Field(s: Text) -> Text?:
    plan: "Read."
goal Same(s: Text) -> Boolean:
    plan: "Read."
goal ReadWrap(s: Text) -> Wrap?:
    plan: "Read."
goal ReadMaybe(s: Text) -> Maybe?:
    plan: "Read."
"#;

fn json_literal(s: &str) -> serde_json::Value {
    json!({"kind":"literal","type":{"t":"Text"},"value":s})
}

#[test]
fn ac_blt_58_record_close_and_omission() {
    let wasm = Arc::new(Wasm::new(None));
    for key in ["X".to_owned(), "a".repeat(65)] {
        let p = program(&JSON_API.replace("\"X\"", &format!("{key:?}")));
        let read = corpus_ir(&p, "ReadPacket", decode(input("s"), record("Packet")));
        let omitted = r#"{"a":[null,{}]}"#;
        let full = format!(r#"{{"a":[null,{{"{key}":null}}]}}"#);
        let packet = json_both(&wasm, &p, &read, &[Value::text(&full)]).0.expect("decoded");
        assert_ne!(packet, Value::Nothing);
        assert_eq!(
            json_both(&wasm, &p, &read, &[Value::text(omitted)]).0,
            Ok(packet.clone())
        );
        for omit in [false, true] {
            let mut args = vec![input("v")];
            if omit {
                args.push(json_literal("omit_nothing"));
            }
            let encode = corpus_ir(&p, "Encode", builtin("encode_json", &args));
            let (value, spent) = json_both(&wasm, &p, &encode, std::slice::from_ref(&packet));
            assert_eq!(value, Ok(Value::text(if omit { omitted } else { &full })));
            if omit {
                assert_eq!(spent.fuel, 7 + 2);
            }
        }
    }
}

#[test]
fn ac_blt_57_an_absent_optional_reads_as_null_does() {
    let p = program(JSON_API);
    let wasm = Arc::new(Wasm::new(None));
    for name in ["Wrap", "Maybe"] {
        let goal = corpus_ir(&p, &format!("Read{name}"), decode(input("s"), record(name)));
        // `x` is not the field's key, `X`, so a member spelled so is an unknown one and the field stays absent.
        let [absent, null, unknown] = [r#"{"p":{}}"#, r#"{"p":{"X":null}}"#, r#"{"p":{"x":null}}"#]
            .map(|s| json_both(&wasm, &p, &goal, &[Value::text(s)]));
        let value = absent.0.clone().expect("decode");
        assert_ne!(value, Value::Nothing);
        assert_eq!(null.0, Ok(value.clone()));
        assert_eq!(unknown.0, Ok(value));
        // Entry, operand, bytes, the two objects, and one fill or one `null`.
        assert_eq!([absent.1.fuel, null.1.fuel], [6, 6]);
    }
}

#[test]
fn ac_blt_57_an_older_decode_still_needs_every_field() {
    let p =
        program("language: velme/0.5\ntype Part:\n    x: Text?\ngoal Read(s: Text) -> Part?:\n    plan: \"Read.\"\n");
    let wasm = Arc::new(Wasm::new(None));
    let goal = corpus_ir(&p, "Read", decode(input("s"), record("Part")));
    assert_eq!(json_both(&wasm, &p, &goal, &[Value::text("{}")]).0, Ok(Value::Nothing));
    assert_ne!(
        json_both(&wasm, &p, &goal, &[Value::text(r#"{"x":null}"#)]).0,
        Ok(Value::Nothing)
    );
}

#[test]
fn ac_run_69_record_close_order() {
    let p = program(JSON_API);
    let wasm = Arc::new(Wasm::new(None));
    for (name, fuel) in [("Pair", 4), ("Reverse", 3), ("Two", 5)] {
        let goal = corpus_ir(&p, &format!("Read{name}"), decode(input("s"), record(name)));
        let (result, spent) = json_both(&wasm, &p, &goal, &[Value::text("{}")]);
        assert_eq!(spent.fuel, fuel + 1);
        assert_eq!(result.expect("decode") == Value::Nothing, name != "Two");
        assert_eq!(
            json_both(&wasm, &p, &goal, &[Value::text(r#"{"a":null,"a":null,"b":1}"#)]).0,
            Ok(Value::Nothing)
        );
    }
}

/// Also AC-BLT-59's bodies: what the pieces are, and what is no array.
#[test]
fn ac_run_70_array_pieces() {
    use velme_wasm::abi::STACK_BYTES;
    let p = program(JSON_API);
    let wasm = Arc::new(Wasm::new(None));
    let items = corpus_ir(&p, "Items", builtin("json_items", &[input("s")]));
    for (s, pieces) in [
        ("[]", vec![]),
        (
            r#"[ {"type":"count","value":3}, {"type":"label","value":"ok"} ]"#,
            vec![r#"{"type":"count","value":3}"#, r#"{"type":"label","value":"ok"}"#],
        ),
        (
            r#"[ null, "x", 1e999, "é🙂" ]"#,
            vec!["null", r#""x""#, "1e999", r#""é🙂""#],
        ),
    ] {
        assert_eq!(
            json_both(&wasm, &p, &items, &[Value::text(s)]).0,
            Ok(Value::list(pieces.into_iter().map(Value::text).collect()))
        );
    }
    for s in ["{}", "[] true", "[0,]", r#"[{"x":"\ud800"}]"#, r#"["\q"]"#] {
        let (result, spent) = json_both(&wasm, &p, &items, &[Value::text(s)]);
        assert_eq!(result, Ok(Value::Nothing));
        assert_eq!(spent.memory, 0);
    }
    // Space around a piece is not part of it, and a piece may end in a character of several bytes.
    assert_eq!(
        json_both(&wasm, &p, &items, &[Value::text("\r\n[\t\"é\"\r\n,\t\"🙂\" ]\n")]).0,
        Ok(Value::list(vec![Value::text(r#""é""#), Value::text(r#""🙂""#)]))
    );
    for s in [
        "[\"\\u12\"]",
        "[\"a\u{1}\"]",
        "[🙂]",
        "[[1,]]",
        r#"[{"a" 1}]"#,
        "[1",
        "",
    ] {
        assert_eq!(
            json_both(&wasm, &p, &items, &[Value::text(s)]).0,
            Ok(Value::Nothing),
            "{s:?}"
        );
    }
    let padded = format!("{:65}", " [0,null]");
    let (value, spent) = json_both(&wasm, &p, &items, &[Value::text(&padded)]);
    // One for the operand, six for the call.
    assert_eq!(spent.fuel, 7);
    assert_eq!(spent.memory, size_of(&value.expect("pieces")));
    for (s, need) in [("[0]", 88), ("[0,[1]]", 112)] {
        assert!(stacked(&items.1, s, STACK_BYTES - need).is_ok());
        assert!(matches!(
            stacked(&items.1, s, STACK_BYTES - need + 1).expect_err("scratch").error,
            velme_builtins::execution::Error::ScratchFull { .. }
        ));
    }
}

#[test]
fn ac_run_70_array_pieces_past_the_limit() {
    let p = program(JSON_API);
    let wasm = Arc::new(Wasm::new(None));
    let items = corpus_ir(&p, "Items", builtin("json_items", &[input("s")]));
    let max = usize::try_from(MAX_LIST_SIZE).expect("fits");
    let many = |n: usize| Value::text(&format!("[{}]", vec!["[0,1]"; n].join(",")));
    // What is inside a piece counts no item of the list.
    let (value, _) = json_both(&wasm, &p, &items, &[many(max)]);
    assert_eq!(value, Ok(Value::list(vec![Value::text("[0,1]"); max])));
    let (result, _) = json_both(&wasm, &p, &items, &[many(max + 1)]);
    assert_eq!(result.expect_err("over limit").code, Code::SizeLimitExceeded);
}

#[test]
fn ac_blt_60_field_pieces() {
    use velme_wasm::abi::STACK_BYTES;
    let p = program(JSON_API);
    let wasm = Arc::new(Wasm::new(None));
    for (key, s, expected) in [
        (
            "type",
            r#"{"\u0074ype":"\u0063ount","x":0,"x":1}"#,
            Some(r#""\u0063ount""#),
        ),
        ("type", r#"{"type":0,"\u0074ype":[1]}"#, None),
        ("type", r#"{"x":{"type":1}}"#, None),
        ("", r#"{"": null }"#, Some("null")),
        ("a\"b", r#"{"a\"b": "é" }"#, Some(r#""é""#)),
        ("x", r#"{"x":0,"y":"\udc00"}"#, None),
        ("x", r#"{"x":0}x"#, None),
        ("x", "[]", None),
        ("x", r#"{"y":"\q","x":0}"#, None),
        ("x", r#"{"x":0,"y":[{"z":"\ud800"}]}"#, None),
        ("x", r#"{"x":0,}"#, None),
        ("x", "{ \"x\" :\r\n\"🙂\"\t}", Some(r#""🙂""#)),
        ("é", r#"{"\u00e9":{"é": 1}}"#, Some(r#"{"é": 1}"#)),
    ] {
        let field = corpus_ir(&p, "Field", builtin("json_field", &[input("s"), json_literal(key)]));
        let (result, spent) = json_both(&wasm, &p, &field, &[Value::text(s)]);
        assert_eq!(result, Ok(expected.map_or(Value::Nothing, Value::text)), "{s}");
        // The piece is charged in full, though WASM shares the input's bytes; `nothing` costs no memory.
        assert_eq!(spent.memory, expected.map_or(0, |piece| text_bytes(piece.len())), "{s}");
        if s.contains("[1]") {
            assert_eq!(spent.fuel, 6);
        }
    }
    let tag = corpus_ir(&p, "Field", decode(input("s"), json!({"t":"Text"})));
    assert_eq!(
        json_both(&wasm, &p, &tag, &[Value::text(r#""\u0063ount""#)]).0,
        Ok(Value::text("count"))
    );
    let field = corpus_ir(&p, "Field", builtin("json_field", &[input("s"), json_literal("x")]));
    for (depth, need) in [(1, 72), (64, 72), (65, 80)] {
        let s = format!(r#"{{"x":{}0{}}}"#, "[".repeat(depth - 1), "]".repeat(depth - 1));
        assert_ne!(stacked(&field.1, &s, STACK_BYTES - need).expect("fits"), Value::Nothing);
        assert!(matches!(
            stacked(&field.1, &s, STACK_BYTES - need + 1)
                .expect_err("scratch")
                .error,
            velme_builtins::execution::Error::ScratchFull { .. }
        ));
    }
}

fn json_both(
    wasm: &Arc<Wasm>,
    p: &Program,
    goal: &(velme_sema::hir::GoalId, velme_ir::ValidIr),
    inputs: &[Value],
) -> velme_test_support::differential::Outcome {
    use velme_builtins::execution::Limits;
    let outcome = both(wasm, p, goal, inputs);
    let limits = Limits {
        fuel: outcome.1.fuel,
        memory: outcome.1.memory,
    };
    let exact =
        velme_test_support::differential::compare(wasm, p, goal.0, &goal.1, inputs, limits).expect("exact budgets");
    assert_eq!(exact, outcome);
    outcome
}

#[test]
fn ac_blt_57_external_record_is_still_complete() {
    let p = program(&format!(
        "{JSON_API}goal Strict(r: Part) -> Text:\n    plan: \"Show.\"\n"
    ));
    let id = goal_id(&p, "Strict");
    let errors = velme_runtime::decode_inputs(&p, id, Some(r#"{"r":{}}"#), &[]).expect_err("missing X");
    assert_eq!(errors[0].code, Code::InvalidInput);
}

#[test]
fn json_piece_budget_order() {
    use velme_builtins::execution::{Error, Limits};
    use velme_wasm::abi::STACK_BYTES;
    let p = program(JSON_API);
    let items = corpus_ir(&p, "Items", builtin("json_items", &[input("s")]));
    let short = Limits {
        fuel: 4,
        ..Limits::SYSTEM
    };
    let err = stacked_with(&items.1, "[[", STACK_BYTES - 64, short).expect_err("starter before nested frame");
    assert_eq!(err.diagnostic("Items", Default::default()).code, Code::BudgetExceeded);
    assert!(matches!(
        stacked(&items.1, "[[", STACK_BYTES - 64)
            .expect_err("nested frame before syntax")
            .error,
        Error::ScratchFull { .. }
    ));
    let wasm = Arc::new(Wasm::new(None));
    let field = corpus_ir(&p, "Field", builtin("json_field", &[input("s"), json_literal("x")]));
    let (value, spent) = json_both(&wasm, &p, &field, &[Value::text(r#"{"x":0,"y":[1,2],"z":!}"#)]);
    assert_eq!(value, Ok(Value::Nothing));
    assert_eq!(spent.fuel, 9);
    let pair = builtin("json_items", &[input("s")]);
    let twice = corpus_ir(&p, "Same", json!({"kind":"binary","op":"eq","left":pair,"right":pair}));
    let raw = Value::text(&format!("{:65}", " [0,null]"));
    // Two calls of seven with their operands, and six for the comparison.
    assert_eq!(json_both(&wasm, &p, &twice, &[raw]).1.fuel, 2 * 7 + 6);
}

/// A piece is the input's own characters, so the screen that finds a credential in the input finds it in the piece
/// (R-BLT-48, R-SEC-20).
#[test]
fn ac_blt_60_a_returned_piece_is_screened() {
    let p = program(JSON_API);
    let wasm = Arc::new(Wasm::new(None));
    let field = corpus_ir(&p, "Field", builtin("json_field", &[input("s"), json_literal("k")]));
    let key = "sekrit-value";
    let credentials = FetchCredentials::new(BTreeMap::new(), BTreeMap::from([("rates".into(), key.into())]));
    for s in [r#"{"k":"sekrit-value"}"#, r#"{"k":{"a":["sekrit-value"]}}"#] {
        let piece = json_both(&wasm, &p, &field, &[Value::text(s)]).0.expect("field");
        let shown = credentials.display_value(&piece);
        assert!(shown.contains("«rates»") && !shown.contains(key), "{shown}");
    }
}
