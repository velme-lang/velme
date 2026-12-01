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
