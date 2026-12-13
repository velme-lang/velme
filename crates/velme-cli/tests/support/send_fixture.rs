use std::path::Path;

use serde_json::json;
use velme_test_support::{goal_id, install, program};

pub const FILE: &str = "send.velme";

pub fn install_batch(root: &Path, extra_ordinal: bool) -> (&'static str, velme_sema::hir::Program) {
    use velme_check::calls;

    let source = r#"language: velme/0.5

goal Prepare() -> Boolean:
    effects send
    plan: "Send one."

goal File() -> OutputFile:
    effects write
    plan: "Write a file."

goal Main() -> Boolean:
    effects send, write
    call:
        sent = Prepare()
        file = File()
    plan: "Send two."

goal Erase() -> HttpResponse:
    effects send
    plan: "Send immediately."

goal Hook() -> HttpResponse:
    effects send
    plan: "Send to a private hook."

goal Empty() -> Boolean:
    effects send
    plan: "No outgoing requests."

goal BeforeGate() -> Boolean:
    effects send
    call:
        prepared = Prepare()
    plan: "Fail after queuing a request."
    check:
        - result == false

goal Invalid() -> Boolean:
    effects send
    plan: "Use an invalid route parameter."

goal ReplayTimeout() -> Boolean:
    effects send
    call:
        first = Erase()
        required = Empty()
        second = Erase()
    plan: "Send on both sides of a required child."

goal Mixed() -> Boolean:
    effects read, send
    plan: "Read one file and send a notification."

goal FetchMixed() -> Boolean:
    effects fetch, send
    plan: "Fetch text and send a notification."

goal PostNow() -> HttpResponse:
    effects send
    plan: "Post immediately."

goal ConsentBatch() -> Boolean:
    effects send
    call:
        first = Erase()
        second = PostNow()
    plan: "Queue a delete and a notification."

goal TenSends() -> Boolean:
    effects send
    plan: "Queue ten notifications."
"#;
    std::fs::create_dir_all(root.join("out")).expect("out directory");
    std::fs::write(root.join(FILE), source).expect("goal source");
    let program = program(source);
    let text = json!({"t": "Text"});
    let bool_type = json!({"t": "Boolean"});
    let file_type = json!({"t": "Record", "name": "OutputFile"});
    let file_types = json!({"OutputFile": {"fields": [["path", text], ["text", text]]}});
    let send_types = json!({
        "HttpHeader": {"fields": [["name", text], ["value", text]]},
        "HttpResponse": {"fields": [["status", {"t": "Number"}], ["headers", {"t": "List", "of": {"t": "Record", "name": "HttpHeader"}}], ["body", text]]}
    });
    let mut all_types = send_types.clone();
    all_types
        .as_object_mut()
        .expect("send types")
        .extend(file_types.as_object().expect("output file types").clone());
    let literal = |value: &str| json!({"kind": "literal", "type": text, "value": value});
    let notify = |path: &str| json!({"kind": "effect", "op": "notify", "args": [literal("events"), literal(path), literal("body")]});
    for (goal, effects, types, output, version, body) in [
        (
            "Prepare",
            json!(["send"]),
            send_types.clone(),
            bool_type.clone(),
            "0.5",
            notify(r#"{"id":1}"#),
        ),
        (
            "File",
            json!(["write"]),
            file_types.clone(),
            file_type,
            "0.4",
            json!({"kind": "record", "type": "OutputFile", "fields": {"path": literal("out/report"), "text": literal("published")}}),
        ),
        (
            "Main",
            json!(["send", "write"]),
            all_types,
            bool_type.clone(),
            "0.5",
            if extra_ordinal {
                json!({"kind": "let", "bind": [["first", notify(r#"{"id":2}"#)]],
                    "body": notify(r#"{"id":4}"#)})
            } else {
                notify(r#"{"id":2}"#)
            },
        ),
        (
            "Erase",
            json!(["send"]),
            send_types.clone(),
            json!({"t": "Record", "name": "HttpResponse"}),
            "0.5",
            json!({"kind": "effect", "op": "request",
                "args": (["events", "DELETE", r#"{"id":3}"#, ""].map(literal))}),
        ),
        (
            "Hook",
            json!(["send"]),
            send_types.clone(),
            json!({"t": "Record", "name": "HttpResponse"}),
            "0.5",
            json!({"kind": "effect", "op": "request",
                "args": (["alerts", "POST", "{}", "{}"].map(literal))}),
        ),
        (
            "Empty",
            json!(["send"]),
            send_types.clone(),
            bool_type.clone(),
            "0.5",
            json!({"kind": "literal", "type": bool_type, "value": true}),
        ),
        (
            "BeforeGate",
            json!(["send"]),
            send_types.clone(),
            bool_type.clone(),
            "0.5",
            json!({"kind": "literal", "type": bool_type, "value": true}),
        ),
        (
            "Invalid",
            json!(["send"]),
            send_types.clone(),
            bool_type.clone(),
            "0.5",
            notify(r#"{"invalid":2}"#),
        ),
        (
            "ReplayTimeout",
            json!(["send"]),
            send_types.clone(),
            bool_type.clone(),
            "0.5",
            json!({"kind": "literal", "type": bool_type, "value": true}),
        ),
        (
            "Mixed",
            json!(["read", "send"]),
            send_types.clone(),
            bool_type.clone(),
            "0.5",
            json!({"kind": "let", "bind": [["read", {"kind": "effect", "op": "read_text", "args": [literal("out/data")]}]],
                "body": notify(r#"{"id":7}"#)}),
        ),
        (
            "FetchMixed",
            json!(["fetch", "send"]),
            send_types.clone(),
            bool_type.clone(),
            "0.5",
            json!({"kind": "let", "bind": [["fetched", {"kind": "effect", "op": "fetch_text",
                "args": [literal("https://fetch.example/data")]}]], "body": notify(r#"{"id":7}"#)}),
        ),
        (
            "PostNow",
            json!(["send"]),
            send_types.clone(),
            json!({"t": "Record", "name": "HttpResponse"}),
            "0.5",
            json!({"kind": "effect", "op": "request", "args": (["events", "POST", r#"{"id":4}"#, "{}"].map(literal))}),
        ),
        (
            "ConsentBatch",
            json!(["send"]),
            send_types.clone(),
            bool_type.clone(),
            "0.5",
            json!({"kind": "let", "bind": [["removed", {"kind": "effect", "op": "delete",
                "args": [literal("events"), literal(r#"{"id":5}"#)]}]], "body": notify(r#"{"id":6}"#)}),
        ),
        (
            "TenSends",
            json!(["send"]),
            send_types,
            bool_type,
            "0.5",
            json!({"kind": "let", "bind": (0..9).map(|i| [json!(format!("send{i}")),
                notify(&format!(r#"{{"id":{i}}}"#))]).collect::<Vec<_>>(), "body": notify(r#"{"id":9}"#)}),
        ),
    ] {
        let calls = calls(&program, goal_id(&program, goal)).expect("calls");
        let ir = json!({"ir_version": "0.4", "builtins_version": version, "goal": goal, "effects": effects,
            "types": types, "domains": {}, "inputs": [], "output": output, "calls": calls, "body": body});
        install(root, FILE, &program, &ir.to_string());
    }
    (source, program)
}
