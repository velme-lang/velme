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
                if errors.is_empty()
                    && let Some(consequence) = schema.get("then")
                {
                    check(root, consequence, instance, path, out);
                }
            }
            "then" => {}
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

/// Checks the report pointer pattern and the fixed-width patterns used by the schemas.
fn matches(pattern: &str, text: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
