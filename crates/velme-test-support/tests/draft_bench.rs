//! `velme-draft-bench`, the authoring benchmark's way into `velme_synth::draft` (D-378), and the reply written by hand
//! for each of the benchmark's programs.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing, clippy::unwrap_used)]

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use velme_synth::draft::{FixedSignature, MAX_GOALS, excerpt, fixed_text, prompt, read, retry, version};
use velme_test_support::repo;

const PROGRAMS: [&str; 8] = [
    "expenses",
    "invoices",
    "price_alert",
    "bom_rollup",
    "gradebook",
    "renewals",
    "customer_totals",
    "invoice_due",
];

const SIGNATURE: &str = "goal Echo(n: Number) -> Number:\n";
/// The most digits a number has.
const DIGITS: &str = "1234567890.123456789012345678";

/// (exit code, stdout, stderr) of one step.
fn bench(request: &str) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_velme-draft-bench"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("it starts");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(request.as_bytes()).expect("the request is sent");
    drop(stdin);
    let out = child.wait_with_output().expect("it ends");
    (
        out.status.code().expect("an exit code"),
        String::from_utf8(out.stdout).expect("utf-8"),
        String::from_utf8(out.stderr).expect("utf-8"),
    )
}

/// The answer's text to a request that has one.
fn answer(request: &Value) -> String {
    let (code, stdout, stderr) = bench(&request.to_string());
    assert_eq!((code, stderr.as_str()), (0, ""), "{stdout}");
    assert_eq!(stdout.lines().count(), 1);
    stdout
}

fn parsed(request: &Value) -> Value {
    serde_json::from_str(&answer(request)).expect("JSON")
}

fn reply(expected: &str) -> String {
    format!(
        "```velme\nlanguage: velme/0.4\n\n{SIGNATURE}    plan: \"n\"\n    check:\n        - result == n\n    examples:\n        - Echo({expected}) == {expected}\n        - Echo(1) == 1\n```\n"
    )
}

fn ids(draft: &Value) -> Vec<Value> {
    let items = draft["items"].as_array().expect("items");
    items.iter().map(|item| item["id"].clone()).collect()
}

#[test]
fn r_draft_19_the_prompt_is_the_drafting_modules_own() {
    let signature = FixedSignature::parse(SIGNATURE).expect("a signature");
    let sample = "n\r\n1\r\n";
    for (sent, signed) in [(None, None), (Some(sample), None), (Some(sample), Some(&signature))] {
        let ours = prompt("Say n.", sent.map(excerpt).as_ref(), signed).expect("a prompt");
        let answer = parsed(&json!({
            "op": "prompt", "description": "Say n.", "excerpt": sent, "signature": signed.map(|_| SIGNATURE),
        }));
        assert_eq!(
            answer,
            json!({
                "prompt": ours, "bytes": ours.len(), "fixed_bytes": fixed_text().len(), "version": version(),
            })
        );
        // R-DRAFT-20: the caller caches this much of it.
        assert!(ours.starts_with(fixed_text()) && ours.len() > fixed_text().len());
    }
    let blank = json!({"op": "prompt", "description": " ", "excerpt": null, "signature": null});
    assert_eq!(parsed(&blank), json!({"error": "blank_description"}));
}

#[test]
fn r_draft_21_a_refusal_comes_with_its_retry_message() {
    let bad = reply("1").replace("Echo(n: Number)", "Echo(m: Number)");
    let answer = parsed(&json!({"op": "read", "reply": bad, "signature": SIGNATURE, "sample": null}));
    let refusals = read(
        &bad,
        Some(&FixedSignature::parse(SIGNATURE).expect("a signature")),
        None,
    )
    .expect_err("refused");
    assert_eq!(answer, json!({"refusals": refusals, "retry": retry(&bad, &refusals)}));
    assert!(answer["refusals"][0]["line"].is_number(), "{answer}");

    let none = parsed(&json!({"op": "read", "reply": "I can't help.", "signature": null, "sample": null}));
    assert_eq!(
        none["refusals"],
        json!([{"rule": "no-program", "line": 1, "column": 1}])
    );
}

#[test]
fn a_draft_is_read_and_assembled_with_every_digit() {
    let reply = reply(DIGITS);
    let request = json!({"op": "read", "reply": reply, "signature": SIGNATURE, "sample": null});
    let text = answer(&request);
    assert!(text.contains(&format!("\"expected\":{DIGITS}")), "{text}");
    let draft: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(ids(&draft), ["g0", "g0.check0", "g0.example0", "g0.example1"]);

    let assemble = |ids: Value, edits: &str| {
        // The edits are sent as text, as the caller has them.
        let request = json!({
            "op": "assemble", "reply": reply, "signature": SIGNATURE, "sample": null, "ids": ids, "edits": null,
        });
        let request = request
            .to_string()
            .replace("\"edits\":null", &format!("\"edits\":{edits}"));
        let (code, stdout, stderr) = bench(&request);
        assert_eq!(code, 0, "{stderr}");
        serde_json::from_str::<Value>(&stdout).expect("JSON")
    };
    let whole = assemble(json!(ids(&draft)), "{}");
    assert_eq!(whole["diagnostics"], json!([]));
    assert!(
        whole["source"]
            .as_str()
            .expect("source")
            .contains(&format!("Echo({DIGITS}) == {DIGITS}"))
    );

    // An answer of 28 digits that contradicts the check is in the source as given, with the check named.
    let other = DIGITS.replace("12345678901", "12345678909");
    let edited = assemble(
        json!(ids(&draft)),
        &format!("{{\"g0.example1\":{{\"expected\":{other}}}}}"),
    );
    assert!(
        edited["source"]
            .as_str()
            .expect("source")
            .contains(&format!("Echo(1) == {other}")),
        "{edited}"
    );
    assert_eq!(edited["diagnostics"][0]["code"], "VL0506");
    assert_eq!(edited["diagnostics"][0]["related"][0]["item"], "g0.check0");

    // What can't be assembled is an answer too.
    let errors = assemble(json!(["g0.check0", "g7"]), "{}");
    assert_eq!(
        errors,
        json!({"errors": [
            {"error": "needs_goal", "item": "g0.check0", "goal": "g0"}, {"error": "unknown_item", "item": "g7"},
        ]})
    );
}

#[test]
fn a_malformed_request_is_an_error() {
    let refused = json!({
        "op": "assemble", "reply": "no", "signature": null, "sample": null, "ids": [], "edits": {},
    });
    for request in [
        "",
        "[]",
        r#"{"op": "build"}"#,
        r#"{"op": "read", "signature": null, "sample": null}"#,
        r#"{"op": "read", "reply": "", "signature": "goal", "sample": null}"#,
        r#"{"op": "read", "reply": "", "signature": null, "sample": null, "limit": 1}"#,
        &refused.to_string(),
    ] {
        let (code, stdout, stderr) = bench(request);
        assert_eq!((code, stdout.as_str()), (2, ""), "{request}");
        assert!(stderr.contains("malformed request"), "{stderr}");
    }
}

/// Each signature of the benchmark can be drafted: the reply written for it is accepted whole, within the draft's
/// limits, and what it is assembled into is valid.
#[test]
fn every_program_of_the_benchmark_has_an_accepted_reply() {
    for program in PROGRAMS {
        let file = |name: &str| {
            let path = repo(&format!("benchmark/p5/{program}/pure/{name}"));
            std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        };
        let (reply, signature) = (file("reply.txt"), file("signature.velme"));
        let asked = parsed(&json!({
            "op": "prompt", "description": file("requirements.md"), "excerpt": null, "signature": signature,
        }));
        assert!(asked["prompt"].is_string(), "{program}: {asked}");

        let read = |reply: &str| parsed(&json!({"op": "read", "reply": reply, "signature": signature, "sample": null}));
        let draft = read(&reply);
        assert!(draft["refusals"].is_null(), "{program}: {draft}");
        let items = draft["items"].as_array().expect("items");
        let goals = items.iter().filter(|item| item["content"]["kind"] == "goal").count();
        assert!((1..=MAX_GOALS).contains(&goals), "{program}");
        let assembled = parsed(&json!({
            "op": "assemble", "reply": reply, "signature": signature, "sample": null, "ids": ids(&draft), "edits": {},
        }));
        assert_eq!(assembled["diagnostics"], json!([]), "{program}");

        // The signature was compared: the same reply with another goal name is refused for it.
        let (_, line) = signature.split_once("goal ").expect("a goal line");
        let (goal, _) = line.split_once('(').expect("its name");
        let renamed = read(&reply.replace(goal, "Other"));
        assert_eq!(renamed["refusals"][0]["rule"], "signature", "{program}: {renamed}");
    }
}
