//! A small JSON Schema validator for the published CLI and run record schemas. It knows only the keywords those
//! schemas use and panics on any other, so a schema can't grow a keyword this checker would silently skip.

use serde_json::Value;

/// Keywords that annotate and constrain nothing.
const ANNOTATIONS: [&str; 5] = ["$schema", "$id", "title", "description", "$defs"];

/// Where the published schema is, from the repository root.
const CLI_SCHEMA: &str = "docs/schemas/velme-cli-1.schema.json";

/// Fails the calling test unless `record` matches its published run schema (AC-RUN-41).
pub fn assert_run_record(record: &Value) {
    let path = match record.get("format").and_then(Value::as_str) {
        Some("velme-run/1") => "docs/schemas/velme-run-1.schema.json",
        Some("velme-run/2") => "docs/schemas/velme-run-2.schema.json",
        Some("velme-run/3") => "docs/schemas/velme-run-3.schema.json",
        _ => panic!("unknown run record format"),
    };
    let schema: Value = serde_json::from_str(&crate::read(&crate::repo(path))).expect("the schema is JSON");
    let found = violations(&schema, record);
    assert!(found.is_empty(), "the record breaks {path}:\n{}", found.join("\n"));
}

/// Fails the calling test unless `envelope` is valid against `docs/schemas/velme-cli-1.schema.json` (AC-CLI-12).
pub fn assert_cli_envelope(envelope: &Value) {
    let schema: Value = serde_json::from_str(&crate::read(&crate::repo(CLI_SCHEMA))).expect("the schema is JSON");
    let found = violations(&schema, envelope);
    assert!(
        found.is_empty(),
        "the envelope breaks {CLI_SCHEMA}:\n{}",
        found.join("\n")
    );
}

/// Every way `instance` fails `schema`, as `path: reason` lines; empty when it is valid. `$ref` names a `$defs` entry of the
/// root `schema`.
pub fn violations(schema: &Value, instance: &Value) -> Vec<String> {
    let mut out = Vec::new();
    check(schema, schema, instance, "$", &mut out);
    out
}

fn check(root: &Value, schema: &Value, instance: &Value, path: &str, out: &mut Vec<String>) {
    let Some(schema) = schema.as_object() else {
        panic!("a schema is an object: {schema}");
    };
    for (keyword, rule) in schema {
        match keyword.as_str() {
            k if ANNOTATIONS.contains(&k) => {}
            "$ref" => {
                let name = rule
                    .as_str()
                    .and_then(|r| r.strip_prefix("#/$defs/"))
                    .unwrap_or_default();
                match root.get("$defs").and_then(|defs| defs.get(name)) {
                    Some(target) => check(root, target, instance, path, out),
                    None => panic!("$ref {rule} names no definition"),
                }
            }
            "type" => {
                let ok = match rule.as_str().unwrap_or_default() {
                    "object" => instance.is_object(),
                    "array" => instance.is_array(),
                    "string" => instance.is_string(),
                    "boolean" => instance.is_boolean(),
                    "null" => instance.is_null(),
                    "integer" => instance.as_i64().is_some() || instance.as_u64().is_some(),
                    "number" => instance.is_number(),
                    other => panic!("unknown type {other}"),
                };
                if !ok {
                    out.push(format!("{path}: should be {rule}, but is {instance}"));
                }
            }
            "const" if instance != rule => out.push(format!("{path}: should be {rule}, but is {instance}")),
            "enum" if !rule.as_array().is_some_and(|options| options.contains(instance)) => {
                out.push(format!("{path}: should be one of {rule}, but is {instance}"));
            }
            "minimum" => {
                let min = rule.as_i64().unwrap_or_default();
                if instance.as_i64().is_some_and(|n| n < min) {
                    out.push(format!("{path}: should be at least {min}, but is {instance}"));
                }
            }
            "maximum" => {
                let max = rule.as_u64().unwrap_or_default();
                // A number above `u64` is past any maximum.
                if instance
                    .as_u64()
                    .map_or(instance.is_number() && instance.as_i64().is_none(), |n| n > max)
                {
                    out.push(format!("{path}: should be at most {max}, but is {instance}"));
                }
            }
            "pattern" => {
                let pattern = rule.as_str().unwrap_or_default();
                if instance.as_str().is_some_and(|text| !matches(pattern, text)) {
                    out.push(format!("{path}: should match {pattern}, but is {instance}"));
                }
            }
            "required" => {
                if let Some(object) = instance.as_object() {
                    for name in rule.as_array().into_iter().flatten().filter_map(Value::as_str) {
                        if !object.contains_key(name) {
                            out.push(format!("{path}: `{name}` is missing"));
                        }
                    }
                }
            }
            "not" => {
                let mut errors = Vec::new();
                check(root, rule, instance, path, &mut errors);
                if errors.is_empty() {
                    out.push(format!("{path}: should not match {rule}"));
                }
            }
            "if" => {
                let mut errors = Vec::new();
                check(root, rule, instance, path, &mut errors);
                let branch = if errors.is_empty() { "then" } else { "else" };
                if let Some(consequence) = schema.get(branch) {
                    check(root, consequence, instance, path, out);
                }
            }
            "then" | "else" => {}
            "minLength" | "maxLength" => {
                let limit = rule.as_u64().expect("string length bound is a nonnegative integer");
                if let Some(text) = instance.as_str() {
                    let length = text.chars().count() as u64;
                    if (keyword == "minLength" && length < limit) || (keyword == "maxLength" && length > limit) {
                        out.push(format!("{path}: exceeds {keyword} constraint {limit}"));
                    }
                }
            }
            "properties" => {
                if let Some(object) = instance.as_object() {
                    for (name, sub) in rule.as_object().into_iter().flatten() {
                        if let Some(value) = object.get(name) {
                            check(root, sub, value, &format!("{path}.{name}"), out);
                        }
                    }
                }
            }
            "minProperties" => {
                if let Some(object) = instance.as_object() {
                    let minimum = rule.as_u64().expect("minProperties is an integer");
                    if (object.len() as u64) < minimum {
                        out.push(format!("{path}: should contain at least {minimum} properties"));
                    }
                }
            }
            "maxProperties" => {
                if let Some(object) = instance.as_object() {
                    let maximum = rule.as_u64().expect("maxProperties is an integer");
                    if object.len() as u64 > maximum {
                        out.push(format!("{path}: should contain at most {maximum} properties"));
                    }
                }
            }
            "additionalProperties" => {
                let known = schema.get("properties").and_then(Value::as_object);
                for (name, value) in instance.as_object().into_iter().flatten() {
                    if known.is_some_and(|known| known.contains_key(name)) {
                        continue;
                    }
                    match rule {
                        Value::Bool(false) => out.push(format!("{path}: `{name}` is not a member of this object")),
                        Value::Bool(true) => {}
                        value_schema => check(root, value_schema, value, &format!("{path}.{name}"), out),
                    }
                }
            }
            "maxItems" => {
                let max = rule.as_u64().expect("maxItems is a nonnegative integer");
                if let Some(items) = instance.as_array()
                    && items.len() as u64 > max
                {
                    out.push(format!(
                        "{path}: should have at most {max} items but has {}",
                        items.len()
                    ));
                }
            }
            "minItems" => {
                if let (Some(items), Some(min)) = (instance.as_array(), rule.as_u64())
                    && (items.len() as u64) < min
                {
                    out.push(format!("{path}: should have at least {min} items"));
                }
            }
            "uniqueItems" => {
                if rule.as_bool() == Some(true)
                    && let Some(items) = instance.as_array()
                    && items
                        .iter()
                        .enumerate()
                        .any(|(i, item)| items.iter().take(i).any(|other| other == item))
                {
                    out.push(format!("{path}: duplicate items"));
                }
            }
            "items" => {
                for (i, item) in instance.as_array().into_iter().flatten().enumerate() {
                    check(root, rule, item, &format!("{path}[{i}]"), out);
                }
            }
            "oneOf" => {
                let passing = rule
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|option| {
                        let mut inner = Vec::new();
                        check(root, option, instance, path, &mut inner);
                        inner.is_empty()
                    })
                    .count();
                if passing != 1 {
                    out.push(format!(
                        "{path}: should match exactly one alternative, but matches {passing}"
                    ));
                }
            }
            "allOf" => {
                for option in rule.as_array().into_iter().flatten() {
                    check(root, option, instance, path, out);
                }
            }
            "anyOf" => {
                let any = rule.as_array().into_iter().flatten().any(|option| {
                    let mut inner = Vec::new();
                    check(root, option, instance, path, &mut inner);
                    inner.is_empty()
                });
                if !any {
                    out.push(format!(
                        "{path}: should match at least one alternative, but matches none"
                    ));
                }
            }
            "const" | "enum" => {}
            other => panic!("the validator doesn't know the keyword `{other}`"),
        }
    }
}

/// Checks the patterns used by the published schemas.
fn matches(pattern: &str, text: &str) -> bool {
    const EFFECT: &str = "^[a-z][a-z0-9_]*:(live|replayed|stubbed)$";
    const GRANT: &str = r"^[a-z][a-z0-9_]*:[\s\S]+:(live|replayed|stubbed)$";
    if matches!(pattern, EFFECT | GRANT) {
        let Some((prefix, mode)) = text.rsplit_once(':') else {
            return false;
        };
        let name = if pattern == GRANT {
            let Some((name, entry)) = prefix.split_once(':') else {
                return false;
            };
            if entry.is_empty() {
                return false;
            }
            name
        } else {
            prefix
        };
        return matches!(mode, "live" | "replayed" | "stubbed")
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    }
    if pattern == "^/" {
        return text.starts_with('/');
    }
    if pattern == "^/body(/([^~/]|~[01])*)*$" {
        return text == "/body"
            || text.strip_prefix("/body/").is_some_and(|tail| {
                tail.split('/')
                    .all(|token| token.split('~').skip(1).all(|escape| escape.starts_with(['0', '1'])))
            });
    }
    if pattern == "^[a-z][a-z0-9_]{0,62}$" {
        return send_label(text);
    }
    if pattern.starts_with("^https://(?=.{1,253}$)") {
        return text.strip_prefix("https://").is_some_and(|host| {
            let last = host.rsplit('.').next().unwrap_or_default();
            host.len() <= 253
                && !last.bytes().all(|b| b.is_ascii_digit())
                && !last
                    .strip_prefix("0x")
                    .is_some_and(|tail| tail.bytes().all(|b| b.is_ascii_hexdigit()))
                && host.split('.').all(|label| {
                    (1..=63).contains(&label.len())
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                })
        });
    }
    if pattern.starts_with(r"^(?:/(?!\.{1,2}(?:/|$))") {
        let Some(path) = text.strip_prefix('/') else {
            return false;
        };
        let segments = path.split('/');
        if pattern.ends_with(r"/\{secret_path\}$") {
            return path
                .strip_suffix("/{secret_path}")
                .is_some_and(|prefix| prefix.split('/').all(literal_path_segment));
        }
        if pattern.contains("secret_path") {
            return segments.into_iter().all(|segment| {
                literal_path_segment(segment)
                    || segment
                        .strip_prefix('{')
                        .and_then(|s| s.strip_suffix('}'))
                        .is_some_and(|name| name != "secret_path" && send_label(name))
            });
        }
        return segments.into_iter().all(encoded_path_segment);
    }
    let body = pattern
        .strip_prefix('^')
        .and_then(|p| p.strip_suffix('$'))
        .unwrap_or_else(|| panic!("unsupported pattern {pattern}"));
    let (mut rest, mut chars) = (body, text.chars());
    while !rest.is_empty() {
        if let Some(class) = rest.strip_prefix('[') {
            let (set, after) = class
                .split_once("]{")
                .unwrap_or_else(|| panic!("unsupported pattern {pattern}"));
            let (count, after) = after
                .split_once('}')
                .unwrap_or_else(|| panic!("unsupported pattern {pattern}"));
            let count: usize = count
                .parse()
                .unwrap_or_else(|_| panic!("unsupported pattern {pattern}"));
            let ranges: Vec<char> = set.chars().collect();
            let allowed = |c: char| {
                let mut i = 0;
                while i < ranges.len() {
                    if ranges.get(i + 1) == Some(&'-') {
                        if ranges
                            .get(i)
                            .is_some_and(|lo| ranges.get(i + 2).is_some_and(|hi| (*lo..=*hi).contains(&c)))
                        {
                            return true;
                        }
                        i += 3;
                    } else {
                        if ranges.get(i) == Some(&c) {
                            return true;
                        }
                        i += 1;
                    }
                }
                false
            };
            for _ in 0..count {
                if !chars.next().is_some_and(allowed) {
                    return false;
                }
            }
            rest = after;
        } else {
            let mut literal = rest.chars();
            let Some(want) = literal.next() else { break };
            if chars.next() != Some(want) {
                return false;
            }
            rest = literal.as_str();
        }
    }
    chars.next().is_none()
}

fn send_label(text: &str) -> bool {
    let mut bytes = text.bytes();
    text.len() <= 63
        && bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"._~-".contains(&byte)
}

fn literal_path_segment(segment: &str) -> bool {
    !segment.is_empty() && !matches!(segment, "." | "..") && segment.bytes().all(unreserved)
}

fn encoded_path_segment(segment: &str) -> bool {
    if segment.is_empty() || matches!(segment, "." | "..") {
        return false;
    }
    let upper_hex = |byte: u8| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte);
    let mut bytes = segment.bytes();
    while let Some(byte) = bytes.next() {
        if !(unreserved(byte)
            || byte == b'%' && bytes.next().is_some_and(upper_hex) && bytes.next().is_some_and(upper_hex))
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn assert_definition(name: &str, instance: &Value, valid: bool) {
        let schema: Value = serde_json::from_str(&crate::read(&crate::repo(CLI_SCHEMA))).expect("schema");
        let mut found = Vec::new();
        check(&schema, &schema["$defs"][name], instance, "$", &mut found);
        assert_eq!(found.is_empty(), valid, "{name}: {instance}\n{}", found.join("\n"));
    }

    #[test]
    fn outbound_approval_schema_requires_the_gate_state_and_limits_its_reason() {
        for state in ["not_reached", "not_needed", "declined", "confirmed", "unattended"] {
            assert_definition("outbound", &json!({"requests": [], "approval":{"state":state}}), true);
            assert_definition("outboundApproval", &json!({"state":state,"reason":"failed"}), false);
        }
        for reason in ["unavailable", "failed", "unattended_cap", "watchdog"] {
            assert_definition(
                "outboundApproval",
                &json!({"state":"unavailable","reason":reason}),
                true,
            );
            assert_definition("outboundApproval", &json!({"state":reason}), false);
        }
        assert_definition(
            "outboundApproval",
            &json!({"state":"unavailable","reason":"declined"}),
            false,
        );
        assert_definition("outbound", &json!({"requests":[]}), false);
    }

    #[test]
    fn outbound_request_schema_rejects_unsafe_or_impossible_combinations() {
        let request = json!({
            "encounter_index":0, "invocation":[], "ordinal":0, "mode":"staged", "label":"events",
            "operation":"notify", "method":"POST", "origin":"https://events.test",
            "template":"/events/{id}", "public_path":"/events/1", "private_route_verified":false,
            "substitutions":{"id":{"kind":"uint","value":1}}, "request_digest":format!("b3:{}", "1".repeat(64)),
            "state":"not_sent", "authority":"confirmed", "attempt_index":0
        });
        assert_definition("outboundRequest", &request, true);
        for (key, value) in [
            ("substitutions", json!({"id":{"kind":"uint","value":"1"}})),
            ("substitutions", json!({"id":{"kind":"text","value":1}})),
            (
                "substitutions",
                json!({"id":{"kind":"uint","value":9007199254740992_u64}}),
            ),
            ("substitutions", json!({"id":{"kind":"uint","value":1,"pin":"hidden"}})),
            (
                "substitutions",
                json!({"id":{"kind":"text","value":"safe","body":"hidden"}}),
            ),
            ("origin", json!("https://events.test/path")),
            ("origin", json!("https://user@events.test")),
            ("origin", json!("https://events.test:443")),
            ("origin", json!("https://127.0.0.1")),
            ("public_path", json!("/events/id?token=1")),
            ("public_path", json!("/events/../id")),
            ("public_path", json!("/events//id")),
            ("template", json!("/events/{secret_path}")),
            ("authority", Value::Null),
            ("reason", json!("failed")),
            ("operation", json!("request")),
            ("method", json!("DELETE")),
            ("mode", json!("immediate")),
            ("status", json!(200)),
        ] {
            let mut invalid = request.clone();
            invalid[key] = value;
            assert_definition("outboundRequest", &invalid, false);
        }
        let mut private = request.clone();
        private["private_route_verified"] = json!(true);
        private["template"] = json!("/hooks/{secret_path}");
        private["public_path"] = Value::Null;
        assert_definition("outboundRequest", &private, false);
        private["substitutions"] = json!({});
        assert_definition("outboundRequest", &private, true);
        let mut disallowed_without_an_attempt = request;
        disallowed_without_an_attempt
            .as_object_mut()
            .unwrap()
            .remove("attempt_index");
        disallowed_without_an_attempt["authority"] = Value::Null;
        disallowed_without_an_attempt["reason"] = json!("gate_closed");
        assert_definition("outboundRequest", &disallowed_without_an_attempt, false);
        disallowed_without_an_attempt["operation"] = json!("request");
        disallowed_without_an_attempt["mode"] = json!("immediate");
        assert_definition("outboundRequest", &disallowed_without_an_attempt, true);
    }

    #[test]
    fn trace_schema_closes_both_send_variants_and_keeps_legacy_effect_fields() {
        let legacy = json!({"path":[],"ordinal":0,"op":"read_text","args":[{"k":"text","s":"path"}]});
        assert_definition("effectEvent", &legacy, true);
        let minimal = json!({"path":[],"ordinal":0,"op":"request","failure":{"code":"VL0803"}});
        assert_definition("effectEvent", &minimal, true);
        let mut prepared = json!({
            "path": ["child", 0], "ordinal":0, "op":"request", "mode":"immediate", "method":"DELETE",
            "label":"events", "encounter_index":0, "request_digest":format!("b3:{}", "1".repeat(64)),
            "request_bytes": 30, "failure":{"code":"VL0805","reason":"gate_closed"}
        });
        assert_definition("effectEvent", &prepared, true);
        for field in [
            "mode",
            "method",
            "label",
            "encounter_index",
            "request_digest",
            "request_bytes",
        ] {
            let mut invalid = prepared.clone();
            invalid.as_object_mut().unwrap().remove(field);
            assert_definition("effectEvent", &invalid, false);
        }
        for (key, value) in [
            ("args", json!([])),
            ("args_digest", prepared["request_digest"].clone()),
            ("body", json!("hidden")),
            ("failure", json!({"code":"VL0805"})),
            ("failure", json!({"code":"VL0805","reason":"watchdog"})),
            ("stopped", json!(true)),
        ] {
            let mut invalid = prepared.clone();
            invalid[key] = value;
            assert_definition("effectEvent", &invalid, false);
        }
        let mut unsafe_minimal = minimal;
        unsafe_minimal["failure"]["reason"] = json!("secret");
        assert_definition("effectEvent", &unsafe_minimal, false);
        prepared.as_object_mut().unwrap().remove("failure");
        prepared["stopped"] = json!(true);
        assert_definition("effectEvent", &prepared, true);
    }

    #[test]
    fn s2c_arch_3_published_run_schema_caps_fetch_bindings() {
        let path = crate::repo("docs/schemas/velme-run-2.schema.json");
        let schema: Value = serde_json::from_str(&crate::read(&path)).expect("run schema");
        let bindings = &schema["properties"]["effect_config"]["properties"]["fetch_auth"];
        let mut map: serde_json::Map<_, _> = (0..64)
            .map(|i| (format!("rates-{i}.example"), json!({"secret": "rates", "as": "bearer"})))
            .collect();
        assert!(violations(bindings, &Value::Object(map.clone())).is_empty());
        map.insert("another.example".into(), json!({"secret": "rates", "as": "bearer"}));
        assert_eq!(
            violations(bindings, &Value::Object(map)),
            ["$: should contain at most 64 properties"]
        );
    }

    #[test]
    fn published_send_run_schema_matches_the_decoder_schema() {
        assert_eq!(
            crate::read(&crate::repo("docs/schemas/velme-run-3.schema.json")),
            include_str!("../../velme-runtime/schemas/velme-run-3.schema.json")
        );
    }

    #[test]
    fn outbound_preview_schema_checks_related_fields_and_caps_requests() {
        let schema: Value = serde_json::from_str(&crate::read(&crate::repo(CLI_SCHEMA))).expect("CLI schema");
        let preview = &schema["$defs"]["outboundPreview"];
        let request = json!({
            "encounter_index":0, "invocation":[], "ordinal":0, "mode":"staged", "label":"events",
            "method":"DELETE", "origin":"https://api.example", "template":"/events", "substitutions":{},
            "public_path":"/events", "private_route_verified":false, "media_type":null,
            "body_bytes":0, "body":null
        });
        let mut report = json!({
            "requests":[request], "data_access":[], "incomplete":false, "local_files_staged":false
        });
        let check_report = |report: &Value| {
            let mut errors = Vec::new();
            check(&schema, preview, report, "$", &mut errors);
            errors
        };
        assert!(check_report(&report).is_empty());
        for (field, invalid, reported_field) in [
            ("body", json!("null"), "body"),
            ("media_type", json!("application/json"), "media_type"),
            ("body_bytes", json!(1), "body_bytes"),
            ("private_route_verified", json!(true), "public_path"),
            ("public_path", Value::Null, "public_path"),
            ("public_path", json!("events"), "public_path"),
            ("encounter_index", json!(500), "encounter_index"),
        ] {
            let mut invalid_report = report.clone();
            invalid_report["requests"][0][field] = invalid;
            let errors = check_report(&invalid_report);
            assert!(errors.iter().any(|e| e.contains(reported_field)), "{field}: {errors:?}");
        }
        let mut missing_index = report.clone();
        missing_index["requests"][0]
            .as_object_mut()
            .expect("request")
            .remove("encounter_index");
        assert!(
            check_report(&missing_index)
                .iter()
                .any(|e| e.contains("encounter_index"))
        );

        report["requests"][0]["method"] = json!("PATCH");
        assert!(!check_report(&report).is_empty());
        report["requests"][0]["body"] = json!("null");
        report["requests"][0]["body_bytes"] = json!(4);
        report["requests"][0]["media_type"] = json!("text/plain; charset=utf-8");
        assert!(!check_report(&report).is_empty());
        report["requests"][0]["media_type"] = json!("application/json");
        assert!(check_report(&report).is_empty());
        report["requests"] = Value::Array(vec![report["requests"][0].clone(); 501]);
        assert_eq!(
            check_report(&report),
            ["$.requests: should have at most 500 items but has 501"]
        );
    }

    #[test]
    fn the_subset_of_json_schema_the_contract_uses_is_checked() {
        let schema = json!({
            "$defs": {"code": {"type": "string", "pattern": "^VL[0-9]{4}$"}},
            "type": "object",
            "required": ["code", "items"],
            "properties": {
                "code": {"$ref": "#/$defs/code"},
                "items": {"type": "array", "items": {"enum": ["a", "b"]}},
                "n": {"type": "integer", "minimum": 1, "maximum": 9},
                "either": {"oneOf": [{"type": "string"}, {"type": "null"}]},
                "any": {"anyOf": [{"type": "string"}, {}]}
            }
        });
        assert!(
            violations(
                &schema,
                &json!({"code": "VL0101", "items": ["a"], "n": 1, "either": null, "any": "x"})
            )
            .is_empty()
        );
        let bad = violations(&schema, &json!({"code": "VL01", "items": ["c"], "n": 0, "either": 3}));
        assert_eq!(bad.len(), 4, "{bad:?}");
        for n in [json!(10), json!(1e30)] {
            let bad = violations(&schema, &json!({"code": "VL0101", "items": [], "n": n}));
            assert!(bad.iter().any(|v| v.contains("should be at most 9")), "{bad:?}");
        }
        assert_eq!(violations(&schema, &json!({"items": []})), ["$: `code` is missing"]);
    }
}
