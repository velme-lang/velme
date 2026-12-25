//! Drafting for the page (R-WEB-19): one JSON request in, one JSON answer out, both as text, so a number keeps every
//! digit. Nothing here reads a project, a lock or a key, and no goal runs.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use velme_synth::draft::{
    Added, AssembleError, Assembled, Draft, Edit, Excerpt, ExcerptError, FixedSignature, ItemId, LineEnd, PromptError,
    Refusal, assemble, excerpt, prompt, read, retry,
};

use crate::HostTag::{self, BrowserResourceLimit, MalformedProtocol};
use crate::project;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    /// The excerpt of a sample file (R-DRAFT-18).
    Excerpt { file: String },
    /// The text that asks an assistant for a draft (R-DRAFT-19).
    Prompt {
        description: String,
        excerpt: Option<Shown>,
        signature: Option<String>,
    },
    /// The items of a reply, or its refusals.
    Read(Reply),
    /// The source of the confirmed items. The reply is read again, so the page keeps no more than its text (R-DRAFT-10).
    Assemble {
        from: Reply,
        confirmed: BTreeSet<ItemId>,
        edits: BTreeMap<ItemId, Edit>,
        /// Examples from the questions after a build, in the order they were added (R-DRAFT-23).
        #[serde(default)]
        added: Vec<Added>,
    },
}

/// An excerpt as the user left it, with what [`excerpt`] said about the file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shown {
    text: String,
    cut: bool,
    line_end: LineEnd,
}

/// A reply and what its request held.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    reply: String,
    sample: Option<String>,
    signature: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Excerpt(Excerpt),
    Prompt(String),
    /// A draft, and the source with none of its items.
    Read {
        draft: Box<Draft>,
        assembled: Assembled,
    },
    /// Why there is no draft. The page can't make the retry text from the refusals, so it comes with them (R-DRAFT-21).
    Refused {
        refusals: Vec<Refusal>,
        retry: String,
    },
    Assembled(Assembled),
    Errors(Vec<Problem>),
}

#[derive(Serialize)]
#[serde(untagged)]
enum Problem {
    Assemble(AssembleError),
    Excerpt(ExcerptError),
    Prompt(PromptError),
}

fn signature(text: Option<&str>) -> Result<Option<FixedSignature>, HostTag> {
    // A signature that doesn't parse is the host's own mistake (R-DRAFT-07).
    text.map(|text| FixedSignature::parse(text).map_err(|_| MalformedProtocol))
        .transpose()
}

impl Reply {
    fn read(&self) -> Result<Result<Draft, Vec<Refusal>>, HostTag> {
        let signature = signature(self.signature.as_deref())?;
        Ok(read(&self.reply, signature.as_ref(), self.sample.as_deref()))
    }

    fn refused(&self, refusals: Vec<Refusal>) -> Answer {
        Answer::Refused {
            retry: retry(&self.reply, &refusals),
            refusals,
        }
    }
}

fn errors(found: Vec<AssembleError>) -> Answer {
    Answer::Errors(found.into_iter().map(Problem::Assemble).collect())
}

fn asked(description: &str, shown: Option<Shown>, signature: Option<&FixedSignature>) -> Result<String, Problem> {
    let excerpt = shown.map(|shown| Excerpt::new(shown.text, shown.cut, shown.line_end));
    let excerpt = excerpt.transpose().map_err(Problem::Excerpt)?;
    prompt(description, excerpt.as_ref(), signature).map_err(Problem::Prompt)
}

/// Answers one drafting request (R-WEB-19). A caller supplies the stack `velme check` needs and a time limit.
fn answer(request: &[u8]) -> Result<String, HostTag> {
    if request.len() > project::MAX_MESSAGE_BYTES {
        return Err(BrowserResourceLimit);
    }
    let answer = match serde_json::from_slice(request).map_err(|_| MalformedProtocol)? {
        Request::Excerpt { file } => Answer::Excerpt(excerpt(&file)),
        Request::Prompt {
            description,
            excerpt,
            signature: fixed,
        } => match asked(&description, excerpt, signature(fixed.as_deref())?.as_ref()) {
            Ok(text) => Answer::Prompt(text),
            Err(problem) => Answer::Errors(vec![problem]),
        },
        Request::Read(from) => match from.read()? {
            Ok(draft) => match assemble(&draft, &BTreeSet::new(), &BTreeMap::new(), &[]) {
                Ok(assembled) => Answer::Read {
                    draft: Box::new(draft),
                    assembled,
                },
                Err(found) => errors(found),
            },
            Err(refusals) => from.refused(refusals),
        },
        Request::Assemble {
            from,
            confirmed,
            edits,
            added,
        } => match from.read()? {
            Ok(draft) => match assemble(&draft, &confirmed, &edits, &added) {
                Ok(assembled) => Answer::Assembled(assembled),
                Err(found) => errors(found),
            },
            Err(refusals) => from.refused(refusals),
        },
    };
    let text = serde_json::to_string(&answer).map_err(|_| MalformedProtocol)?;
    if text.len() > project::MAX_MESSAGE_BYTES {
        return Err(BrowserResourceLimit);
    }
    Ok(text)
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use wasm_bindgen::prelude::*;

    /// One drafting operation of the execution Worker (R-WEB-19).
    #[wasm_bindgen]
    pub fn draft(request: &[u8]) -> Result<String, String> {
        super::answer(request).map_err(|tag| tag.as_str().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const REPLY: &str = "Sure.\n\n```velme\nlanguage: velme/0.4\n\ngoal Twice(n: Number) -> Number:\n    plan: \"Double n.\"\n    check:\n        - result == n * 2\n    examples:\n        - Twice(2) == 4\n        - Twice(12345678901234567890.12345678) == 24691357802469135780.24691356\n\ngoal Main(n: Number) -> Number:\n    call:\n        twice = Twice(n)\n    plan: \"Add one to twice.\"\n    examples:\n        - Main(1) == 3\n```\n";

    fn ask(request: &Value) -> Value {
        serde_json::from_str(&text(&request.to_string())).expect("JSON")
    }

    fn text(request: &str) -> String {
        answer(request.as_bytes()).expect("an answer")
    }

    fn assembled(confirmed: &Value, edits: &Value) -> Value {
        ask(&json!({"assemble": {"from": {"reply": REPLY}, "confirmed": confirmed, "edits": edits}}))
    }

    #[test]
    fn ac_web_19_reading_gives_the_items_and_the_header_alone() {
        let read = ask(&json!({"read": {"reply": REPLY, "sample": "Double n.\n"}}));
        let read = &read["read"];
        assert_eq!(read["draft"]["root"], "g1");
        let ids: Vec<_> = read["draft"]["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|i| i["id"].clone())
            .collect();
        assert_eq!(
            ids,
            ["g0", "g0.check0", "g0.example0", "g0.example1", "g1", "g1.example0"]
        );
        assert_eq!(
            read["draft"]["items"][0]["marks"],
            json!([{"mark": "sample_lines", "lines": [1]}])
        );
        assert_eq!(
            read["assembled"],
            json!({"source": "language: velme/0.4\n", "diagnostics": []})
        );
    }

    #[test]
    fn ac_web_19_a_refused_reply_comes_with_its_retry_text() {
        let marker = "SecretMarker";
        let reply = REPLY.replace("Twice(2) == 4", &format!("Twice(2) == 4\n    effects: {marker}"));
        let answer = ask(&json!({"read": {"reply": reply}}));
        let refused = &answer["refused"];
        assert!(!refused["refusals"].as_array().expect("refusals").is_empty());
        assert!(
            refused["retry"]
                .as_str()
                .expect("text")
                .starts_with("Velme refused the program.")
        );
        assert!(!answer.to_string().contains(marker), "{answer}");
        // Another signature refuses the same reply, when it is read and when it is read again.
        let from = json!({"reply": REPLY, "signature": "goal Other(n: Number) -> Number:"});
        for request in [
            json!({"read": from}),
            json!({"assemble": {"from": from, "confirmed": [], "edits": {}}}),
        ] {
            assert_eq!(ask(&request)["refused"]["refusals"][0]["rule"], "signature");
        }
    }

    #[test]
    fn ac_web_19_only_confirmed_items_are_assembled_with_their_edits() {
        let answer = assembled(&json!(["g0", "g0.example0"]), &json!({}));
        let source = answer["assembled"]["source"].as_str().expect("source");
        assert!(source.contains("Twice(2) == 4"), "{source}");
        for unconfirmed in ["check", "1234567890", "Main"] {
            assert!(!source.contains(unconfirmed), "{source}");
        }
        assert_eq!(answer["assembled"]["diagnostics"], json!([]));
        // The numbers of an edit and of the items stay text from end to end.
        let long = "1234567890123456789012345.678";
        let request = format!(
            r#"{{"assemble":{{"from":{{"reply":{}}},"confirmed":["g0","g0.example0"],"edits":{{"g0.example0":{{"inputs":{{"n":{long}}},"expected":2.50}}}}}}}}"#,
            json!(REPLY)
        );
        assert!(
            text(&request).contains(&format!("Twice({long}) == 2.5")),
            "{}",
            text(&request)
        );
        assert!(text(&json!({"read": {"reply": REPLY}}).to_string()).contains(r#""n":12345678901234567890.12345678"#));
        let wrong = assembled(
            &json!(["g0", "g0.check0", "g0.example0"]),
            &json!({"g0.example0": {"expected": 5}}),
        );
        assert_eq!(wrong["assembled"]["diagnostics"][0]["code"], "VL0506");
        assert_eq!(wrong["assembled"]["diagnostics"][0]["item"], "g0.example0");
    }

    #[test]
    fn ac_draft_23_added_examples_come_last_and_keep_their_digits() {
        let from = json!({ "reply": REPLY });
        let long = "1234567890123456789012345.678";
        let request = format!(
            r#"{{"assemble":{{"from":{from},"confirmed":["g0","g0.check0","g0.example0"],"edits":{{}},"added":[{{"goal":"g0","inputs":{{"n":{long}}},"expected":1.0}},{{"goal":"g0","inputs":{{"n":3}},"expected":6}}]}}}}"#
        );
        let answer: Value = serde_json::from_str(&text(&request)).expect("JSON");
        let source = answer["assembled"]["source"].as_str().expect("source");
        let last = format!("- Twice(2) == 4\n        - Twice({long}) == 1\n        - Twice(3) == 6\n");
        assert!(source.ends_with(&last), "{source}");
        assert_eq!(answer["assembled"]["diagnostics"][0]["item"], "g0.added0");
        let refused = ask(&json!({"assemble": {"from": from, "confirmed": [], "edits": {},
            "added": [{"goal": "g0", "inputs": {}, "expected": null}]}}));
        let errors: Vec<_> = refused["errors"]
            .as_array()
            .expect("errors")
            .iter()
            .map(|e| e["error"].clone())
            .collect();
        assert_eq!(errors, ["needs_goal", "value", "missing_input"]);
    }

    #[test]
    fn ac_web_19_what_cannot_be_assembled_comes_as_errors() {
        assert_eq!(
            assembled(&json!(["g1"]), &json!({})),
            json!({"errors": [{"error": "needs_goal", "item": "g1", "goal": "g0"}]})
        );
        let value = assembled(
            &json!(["g0", "g0.example0"]),
            &json!({"g0.example0": {"inputs": {"n": "two"}}}),
        );
        assert_eq!(value["errors"][0]["error"], "value");
        assert_eq!(value["errors"][0]["input"], "n");
    }

    // The page lets in a value of 120 levels (`isJson` in `playground/draft.ts`) and refuses what fails the whole request
    // here, so a lower limit of the reader has to change it too.
    #[test]
    fn ac_web_19_a_value_the_page_lets_in_never_fails_the_request() {
        let asked = |value: &str| {
            let from = json!({ "reply": REPLY });
            answer(format!(r#"{{"assemble":{{"from":{from},"confirmed":["g0","g0.example0"],"edits":{{"g0.example0":{{"inputs":{{"n":{value}}}}}}}}}}}"#).as_bytes())
        };
        let nested = |levels| "[".repeat(levels) + &"]".repeat(levels);
        for value in [
            &nested(120),
            r#""\ud83d\ude00""#,
            "1e400",
            "1e-99999999999999999999",
            "-0.0",
            r#"{"a":1,"a":2}"#,
        ] {
            assert!(asked(value).is_ok(), "{value}");
        }
        for value in [&nested(123), r#""\ud800""#, r#"{"$serde_json::private::Number":"x"}"#] {
            assert_eq!(asked(value), Err(MalformedProtocol), "{value}");
        }
    }

    #[test]
    fn ac_web_19_the_excerpt_and_the_prompt() {
        let shown = ask(&json!({"excerpt": {"file": "a,b\r\n".repeat(30)}}));
        let shown = &shown["excerpt"];
        assert_eq!(shown["cut"], true);
        assert_eq!(shown["line_end"], "crlf");
        let asked = ask(
            &json!({"prompt": {"description": "Add up b.", "excerpt": shown, "signature": "goal Sum(t: Text) -> Number:"}}),
        );
        let asked = asked["prompt"].as_str().expect("prompt");
        assert!(asked.contains("Add up b.") && asked.contains("goal Sum(t: Text) -> Number:"));
        assert!(asked.contains("The start of a longer sample file"));
        let refused = |description: &str, text: &str| {
            let excerpt = json!({"text": text, "cut": false, "line_end": "lf"});
            ask(&json!({"prompt": {"description": description, "excerpt": excerpt}}))
        };
        assert_eq!(
            refused("a", &"a\n".repeat(21)),
            json!({"errors": [{"error": "too_many_lines"}]})
        );
        assert_eq!(refused(" ", "a\n"), json!({"errors": [{"error": "blank_description"}]}));
    }

    #[test]
    fn ac_web_19_a_malformed_request_is_refused() {
        for request in [
            "",
            "{}",
            r#"{"build":{}}"#,
            r#"{"read":{"reply":1}}"#,
            r#"{"read":{"reply":"a","key":"b"}}"#,
            r#"{"assemble":{"from":{"reply":"a"},"confirmed":["g00"],"edits":{}}}"#,
            r#"{"read":{"reply":"a","signature":"goal"}}"#,
        ] {
            assert_eq!(answer(request.as_bytes()), Err(MalformedProtocol), "{request}");
        }
        assert_eq!(
            answer(&vec![b' '; project::MAX_MESSAGE_BYTES + 1]),
            Err(BrowserResourceLimit)
        );
    }
}
