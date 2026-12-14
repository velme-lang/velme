//! Project canonical CLI bytes without parsing and re-emitting any user values.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

use serde_json::value::RawValue;
use std::collections::BTreeMap;

type Object<'a> = BTreeMap<&'a str, &'a RawValue>;

fn object(value: &RawValue) -> Object<'_> {
    serde_json::from_str(value.get()).expect("report object")
}

fn children(value: &RawValue) -> Vec<&RawValue> {
    serde_json::from_str(value.get()).expect("report array")
}

fn invocation<'a>(run: &'a RawValue, omit: &mut Vec<&'a RawValue>) {
    let fields = object(run);
    for name in ["start_us", "end_us", "duration_us"] {
        omit.push(fields[name]);
    }
    for call in children(fields["calls"]) {
        if let Some(child) = object(call).get("run") {
            invocation(child, omit);
        }
    }
}

pub(crate) fn project(text: &str) -> String {
    let envelope: Object<'_> = serde_json::from_str(text).expect("CLI envelope");
    let mut omit = vec![];
    for item in children(envelope["results"]) {
        if let Some(value) = object(item).get("trace") {
            let trace = object(value);
            if let Some(key) = trace.get("stopped_by") {
                omit.push(*key);
            }
            invocation(trace["goal"], &mut omit);
        }
    }
    // The CLI writes each scalar member on its own line. Locate that exact
    // borrowed token, so even identical names and values in user data survive.
    let mut projected = String::new();
    let mut cursor = 0;
    omit.sort_unstable_by_key(|token| token.get().as_ptr());
    for field in omit {
        let start = field.get().as_ptr() as usize - text.as_ptr() as usize;
        let line = text[..start].rfind('\n').expect("canonical member") + 1;
        projected.push_str(&text[cursor..line]);
        cursor = start + field.get().len();
        assert!(text[cursor..].starts_with(",\n"));
        cursor += 2;
    }
    projected.push_str(&text[cursor..]);
    projected
}

#[cfg(test)]
#[test]
fn projection_keeps_user_fields_and_stopped() {
    use serde_json::{Value, json};
    let user = json!({"start_us":1,"duration_us":2,"end_us":3,"stopped_by":"cap","goal":{},"calls":[{"run":{}}]});
    let child = json!({"start_us":1,"duration_us":2,"end_us":3,"calls":[],"value":user});
    let mut report =
        json!({"results":[{"result":user,"trace":{"version":1,"stopped":true,"stopped_by":"cap","goal":child}}]});
    report["results"][0]["trace"]["goal"]["calls"] = json!([{"args":[user],"run":child}]);
    let canonical = serde_json::to_string_pretty(&report).expect("report");
    let projected: Value = serde_json::from_str(&project(&canonical)).expect("projected");
    let trace = &projected["results"][0]["trace"];
    assert_eq!(trace["stopped"], true);
    assert!(trace.get("stopped_by").is_none());
    assert_eq!(projected["results"][0]["result"], user);
    for run in [&trace["goal"], &trace["goal"]["calls"][0]["run"]] {
        assert_eq!(run["value"], user);
        for key in ["start_us", "end_us", "duration_us"] {
            assert!(run.get(key).is_none());
        }
    }
}
