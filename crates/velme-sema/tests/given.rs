//! Literal `given:` typing and diagnostic precedence (R-GOAL-31, D-203).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use velme_diagnostics::Code;
use velme_sema::analyze;
use velme_syntax::SourceFile;

fn source(effects: &str, stubs: &str) -> String {
    format!(
        "goal Example() -> Text?:\n    effects {effects}\n    plan: \"Read.\"\n    examples:\n        - Example() == nothing given:\n{stubs}"
    )
}
fn codes(effects: &str, stubs: &str) -> Vec<Code> {
    analyze(&SourceFile::new("given.velme", source(effects, stubs)))
        .1
        .into_iter()
        .map(|d| d.code)
        .collect()
}
#[test]
fn ac_goal_34_stubs_are_typed_and_require_declared_capabilities() {
    assert_eq!(
        codes("fetch", "            fetch_text(\"https://a.example/x\") == 3\n"),
        [Code::TypeMismatch]
    );
    assert_eq!(
        codes("fetch", "            read_text(\"x\") == nothing\n"),
        [Code::InvalidEffects]
    );
}
#[test]
fn given_diagnostic_order_and_decoded_duplicate_arguments() {
    for (stub, expected) in [
        ("absent(1) == true", Code::InvalidEffects),
        ("now_ms(1) == true", Code::CallArityMismatch),
        ("read_text(3) == 3", Code::InvalidEffects),
        ("fetch_text(3) == 3", Code::TypeMismatch),
    ] {
        let found = codes("fetch", &format!("            {stub}\n"));
        assert!(!found.is_empty() && found.iter().all(|c| *c == expected), "{found:?}");
    }
    assert_eq!(
        codes(
            "read",
            "            read_text(\"x\") == nothing\n            read_text(\"\\u{78}\") == \"other\"\n"
        ),
        [Code::DuplicateDeclaration]
    );
    assert!(
        codes(
            "read",
            "            read_text(\"x\") == nothing\n            list_files(\"x\") == [\"z\", \"a\", \"a\"]\n"
        )
        .is_empty()
    );
}

#[test]
fn every_catalog_result_is_typed_and_stub_values_are_verbatim() {
    let stubs = concat!(
        "            now_ms() == 0\n",
        "            fresh_seed() == 1\n",
        "            read_text(\"x\") == nothing\n",
        "            list_files(\"x\") == [\"z\", \"a\", \"a\"]\n",
        "            fetch_text(\"url\") == nothing\n",
        "            fetch(\"url\") == HttpResponse(status: 777, headers: [HttpHeader(name: \"SET-cookie\", value: \"x\")], body: \"x\")\n",
    );
    assert!(codes("clock, random, read, fetch", stubs).is_empty());
    for stub in [
        "now_ms() == nothing",
        "fresh_seed() == true",
        "list_files(\"x\") == [1]",
        "fetch(\"url\") == nothing",
    ] {
        assert!(codes("clock, random, read, fetch", &format!("            {stub}\n")).contains(&Code::TypeMismatch));
    }
    let (_, errors) = analyze(&SourceFile::new(
        "given.velme",
        source("fetch", "            absent() == nothing\n"),
    ));
    assert_eq!(
        errors[0].message,
        "`absent` isn't an effect operation. Operations are: now_ms, fresh_seed, read_text, list_files, fetch, fetch_text."
    );
}

#[test]
fn send_effect_and_stubs_require_the_explicit_header() {
    for header in ["", "language: velme/0.4\n"] {
        let source = format!(
            "{header}{}",
            source("send", "            delete(\"alerts\", \"{}\") == true\n")
        );
        let (_, diagnostics) = analyze(&SourceFile::new("given.velme", source));
        assert_eq!(diagnostics[0].code, Code::InvalidEffects);
    }
    let valid = format!(
        "language: velme/0.5\n{}",
        source(
            "send",
            "            delete(\"alerts\", \"{}\") == true\n            request(\"alerts\", \"DELETE\", \"{}\", \"\") == HttpResponse(status: 404, headers: [], body: \"missing\")\n"
        )
    );
    assert!(analyze(&SourceFile::new("given.velme", valid)).1.is_empty());
}

#[test]
fn send_checks_each_operation_and_fixture_without_project_settings() {
    let mut cases = vec![
        (r#"post_json("UPPER", "{}", "{}") == true"#, Code::TypeMismatch),
        (r#"notify("alerts", "[]", "message") == true"#, Code::TypeMismatch),
        (r#"put_json("alerts", "{}", "{") == true"#, Code::TypeMismatch),
        (
            r#"patch_json("alerts", "{}", "null trailing") == true"#,
            Code::TypeMismatch,
        ),
        (r#"delete("alerts", "{}", "") == true"#, Code::CallArityMismatch),
        (r#"delete("alerts", "{}") == false"#, Code::TypeMismatch),
        (r#"delete("alerts", 1) == true"#, Code::TypeMismatch),
        (
            r#"request("alerts", "delete", "{}", "") == HttpResponse(status: 200, headers: [], body: "")"#,
            Code::TypeMismatch,
        ),
        (
            r#"request("alerts", "DELETE", "{}", "{}") == HttpResponse(status: 200, headers: [], body: "")"#,
            Code::TypeMismatch,
        ),
        (r#"request("alerts", "POST", "{}", "{}") == true"#, Code::TypeMismatch),
        (
            r#"request("alerts", "POST", "{}", "{}") == HttpResponse(status: 100, headers: [], body: "")"#,
            Code::TypeMismatch,
        ),
    ]
    .into_iter()
    .map(|(stub, code)| (stub.to_owned(), code))
    .collect::<Vec<_>>();
    cases.push((
        format!("notify(\"alerts\", \"{}\", \"message\") == true", " ".repeat(4097)),
        Code::TypeMismatch,
    ));
    cases.push((
        format!("notify(\"alerts\", \"{{}}\", \"{}\") == true", "x".repeat(65537)),
        Code::TypeMismatch,
    ));
    cases.push((
        format!(
            "request(\"alerts\", \"DELETE\", \"{{}}\", \"\") == HttpResponse(status: 200, headers: [], body: \"{}\")",
            "x".repeat(65537)
        ),
        Code::TypeMismatch,
    ));
    for (stub, expected) in cases {
        let text = format!(
            "language: velme/0.5\n{}",
            source("send", &format!("            {stub}\n"))
        );
        let (_, diagnostics) = analyze(&SourceFile::new("given.velme", text));
        assert_eq!(
            diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(),
            [expected],
            "{:.128}",
            stub
        );
    }
}

#[test]
fn ac_run_64_outbound_fixtures_use_the_normalized_response_model() {
    for (status, body, header, help) in [
        (204, "body", "ok", Some("A 204 response must have an empty body.")),
        (304, "body", "ok", Some("A 304 response must have an empty body.")),
        (200, "body", r"bad\nvalue", Some("header value")),
        (200, "body", "bad\x7fvalue", Some("header value")),
        (204, "", r"good\tvalue", None),
        (304, "", r"good\tvalue", None),
    ] {
        let stub = format!(
            r#"request("alerts", "POST", "{{}}", "{{}}") == HttpResponse(status: {status}, headers: [HttpHeader(name: "content-type", value: "{header}")], body: "{body}")"#
        );
        let text = format!(
            "language: velme/0.5\n{}",
            source("send", &format!("            {stub}\n"))
        );
        let (_, diagnostics) = analyze(&SourceFile::new("given.velme", text));
        if let Some(help) = help {
            let [diagnostic] = diagnostics.as_slice() else {
                panic!("{stub}: {diagnostics:?}")
            };
            assert_eq!(diagnostic.code, Code::TypeMismatch, "{stub}: {diagnostic:?}");
            assert!(format!("{diagnostic:?}").contains(help), "{stub}: {diagnostic:?}");
        } else {
            assert!(diagnostics.is_empty(), "{stub}: {diagnostics:?}");
        }
    }
}

#[test]
fn ac_run_64_outbound_fixtures_reject_padded_normalized_response_header_values() {
    for header in ["60", " 60", "60 ", " 60 ", r"\t60", r"60\t"] {
        let stub = format!(
            r#"request("alerts", "POST", "{{}}", "{{}}") == HttpResponse(status: 200, headers: [HttpHeader(name: "retry-after", value: "{header}")], body: "")"#
        );
        let text = format!(
            "language: velme/0.5\n{}",
            source("send", &format!("            {stub}\n"))
        );
        let (_, diagnostics) = analyze(&SourceFile::new("given.velme", text));
        if header == "60" {
            assert!(diagnostics.is_empty(), "{stub}: {diagnostics:?}");
        } else {
            let [diagnostic] = diagnostics.as_slice() else {
                panic!("{stub}: {diagnostics:?}")
            };
            assert_eq!(diagnostic.code, Code::TypeMismatch, "{stub}: {diagnostic:?}");
            assert!(
                format!("{diagnostic:?}").contains("Header values have no leading or trailing spaces or tabs."),
                "{stub}: {diagnostic:?}"
            );
        }
    }
}

#[test]
fn send_is_contextual_and_transitive() {
    let text = r#"language: velme/0.5
goal Child(send: Text) -> Text:
    effects send
    plan: "Do the operation."
goal Parent(send: Text) -> Text:
    call:
        result = Child(send)
"#;
    let (_, diagnostics) = analyze(&SourceFile::new("given.velme", text));
    assert_eq!(
        diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(),
        [Code::EffectNotDeclared]
    );
}

#[test]
fn outbound_response_fixture_rejects_unexposed_headers_during_check() {
    for (header, expected) in [("set-cookie", vec![Code::TypeMismatch]), ("content-type", vec![])] {
        let stub = format!(
            "            request(\"alerts\", \"DELETE\", \"{{}}\", \"\") == HttpResponse(status: 200, headers: [HttpHeader(name: \"{header}\", value: \"x\")], body: \"\")\n"
        );
        let text = format!("language: velme/0.5\n{}", source("send", &stub));
        let (_, diagnostics) = analyze(&SourceFile::new("given.velme", text));
        assert_eq!(diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(), expected);
    }
}

/// R-TYP-17 and R-GOAL-31: `decode_json` fills an absent optional, a literal in the source never does.
#[test]
fn ac_blt_57_source_record_literals_stay_complete() {
    let given = source(
        "fetch",
        "            fetch(\"https://a.example/x\") == HttpResponse()\n",
    );
    let literal = "type R:\n    x as \"X\": Text?\ngoal G(r: R) -> Text:\n    plan: \"Show.\"\n    examples:\n        - G(R()) == \"\"\n";
    for body in [given.as_str(), literal] {
        assert_eq!(api_codes(body), [Code::TypeMismatch], "{body}");
    }
}

#[test]
fn ac_blt_58_a_check_takes_only_the_literal_encode_mode() {
    let check = |mode: &str| {
        format!(
            "goal G(s: Text) -> Text:\n    plan: \"Show.\"\n    check:\n        - encode_json(s, {mode}) == result\n"
        )
    };
    for (mode, expected) in [
        ("s", vec![Code::TypeMismatch]),
        ("\"unknown\"", vec![Code::TypeMismatch]),
        ("\"omit_nothing\"", vec![]),
    ] {
        assert_eq!(api_codes(&check(mode)), expected, "{mode}");
    }
}

/// Review finding P16d1 4: a mode that already failed gets no second diagnostic.
#[test]
fn p16d1_review_4_an_unknown_mode_is_reported_once() {
    let body = "goal G(s: Text) -> Text:\n    plan: \"Show.\"\n    check:\n        - encode_json(s, mode) == result\n";
    assert_eq!(api_codes(body), [Code::UnknownName]);
}

/// Below `velme/0.6` the readers are no built-ins and `encode_json` takes one argument (R-BLT-09).
#[test]
fn ac_blt_58_older_files_have_no_mode_and_no_readers() {
    for call in [
        "json_items(s) == nothing",
        "json_field(s, \"k\") == nothing",
        "encode_json(s, \"omit_nothing\") == result",
    ] {
        let body = format!("goal G(s: Text) -> Text:\n    plan: \"Show.\"\n    check:\n        - {call}\n");
        assert_eq!(api_codes(&body), [], "{call}");
        let older = SourceFile::new("json.velme", format!("language: velme/0.5\n{body}"));
        assert!(!analyze(&older).1.is_empty(), "{call}");
    }
}

fn api_codes(body: &str) -> Vec<Code> {
    let text = format!("language: velme/0.6\n{body}");
    let (_, diagnostics) = analyze(&SourceFile::new("json.velme", text));
    diagnostics.iter().map(|d| d.code).collect()
}
