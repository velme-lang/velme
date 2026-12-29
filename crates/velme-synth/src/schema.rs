//! The reply schema (`compiler/22` R-SYNTH-10, D-103) and the one-line-per-node summary of it that the prompt carries
//! (R-SYNTH-35).

use std::sync::LazyLock;

use crate::options::ReplyFormat;
use serde_json::{Map, Value, json};

/// The IR schema, generated once.
static IR_SCHEMA: LazyLock<Value> = LazyLock::new(velme_ir::schema);
static API_SCHEMA: LazyLock<Value> = LazyLock::new(|| velme_ir::schema_for(velme_sema::LanguageVersion::V06));

/// Every property name of the IR schema (the goal envelope's too) and the reply's own, generated once.
static PROPERTY_NAMES: LazyLock<std::collections::BTreeSet<String>> = LazyLock::new(|| {
    fn collect(value: &Value, names: &mut std::collections::BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                if let Some(Value::Object(properties)) = map.get("properties") {
                    names.extend(properties.keys().cloned());
                }
                map.values().for_each(|v| collect(v, names));
            }
            Value::Array(items) => items.iter().for_each(|v| collect(v, names)),
            _ => {}
        }
    }
    let mut names = std::collections::BTreeSet::new();
    // The whole IR schema's names (the goal envelope too), except the compiler-owned `domains` table (`compiler/21` R-IR-24).
    let mut schema = velme_ir::schema();
    if let Some(Value::Object(properties)) = schema.get_mut("properties") {
        properties.remove("domains");
    }
    collect(&schema, &mut names);
    names.extend(["body".to_owned(), "question".to_owned()]);
    names
});

/// Whether `name` is an IR property name, or `body` or `question`.
pub(crate) fn is_property_name(name: &str) -> bool {
    PROPERTY_NAMES.contains(name)
}

/// The question object of the reply schema (R-SYNTH-10), self-contained.
pub(crate) fn question_schema() -> Value {
    json!({
        "description": "A question, only when the plan leaves open a choice that changes the result (R-SYNTH-32).",
        "type": "object",
        "additionalProperties": false,
        "properties": {"question": {"type": "string", "description": "The question, in plain words."}},
        "required": ["question"],
    })
}

/// The JSON Schema a reply must satisfy: `{"body": <expression>}` or one question object (R-SYNTH-10, D-103). Only the
/// definitions an expression reaches are kept, so the model is shown nothing of the envelope Velme writes itself.
pub fn reply_schema() -> Value {
    ir_reply_schema(velme_sema::LanguageVersion::DEFAULT)
}

pub(crate) fn ir_reply_schema(version: velme_sema::LanguageVersion) -> Value {
    let schema = if velme_ir::Versions::select(version, &[]).ir == velme_ir::API_IR_VERSION {
        &API_SCHEMA
    } else {
        &IR_SCHEMA
    };
    body_schema(schema, version.features().unavailable_ir_types)
}

pub(crate) fn body_schema(schema: &Value, unavailable: &[&str]) -> Value {
    let all = match schema.get("$defs") {
        Some(Value::Object(defs)) => defs.clone(),
        _ => Map::new(),
    };
    let mut defs = Map::new();
    let mut pending = vec!["Node".to_owned()];
    while let Some(name) = pending.pop() {
        if defs.contains_key(&name) {
            continue;
        }
        if let Some(def) = all.get(&name) {
            let mut def = def.clone();
            if let Some(Value::Array(variants)) = def.get_mut("oneOf") {
                // Calls belong in the compiler's envelope (R-IR-02). Omit type tags unavailable to this goal.
                variants.retain(|variant| {
                    !is_call(variant)
                        && !variant
                            .pointer("/properties/t/const")
                            .and_then(Value::as_str)
                            .is_some_and(|tag| unavailable.contains(&tag))
                });
            }
            refs(&def, &mut pending);
            defs.insert(name, def);
        }
    }
    defs.insert(
        "Body".to_owned(),
        json!({
            "description": "The goal's body: one expression node.",
            "type": "object",
            "additionalProperties": false,
            "properties": {"body": {"$ref": "#/$defs/Node"}},
            "required": ["body"],
        }),
    );
    defs.insert("Question".to_owned(), question_schema());
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "SynthReply",
        "$defs": defs,
        "oneOf": [{"$ref": "#/$defs/Body"}, {"$ref": "#/$defs/Question"}],
    })
}

/// A notation reply carries either a body string or a question (R-SYNTH-36, D-156).
pub(crate) fn notation_reply_schema() -> Value {
    json!({"anyOf": [{"type": "object", "properties": {"body": {"type": "string"}}, "required": ["body"]}, question_schema()]})
}

/// The reply schema sent to a provider and hashed in its recipe (R-SYNTH-40).
pub(crate) fn reply_schema_for(format: ReplyFormat, version: velme_sema::LanguageVersion) -> Value {
    match format {
        ReplyFormat::IrJson => ir_reply_schema(version),
        ReplyFormat::Notation => notation_reply_schema(),
    }
}

/// The operator names of a `binary` node and of a `unary` node, from the IR schema (D-104).
pub(crate) fn operators() -> (Vec<String>, Vec<String>) {
    let names = |def: &str| -> Vec<String> {
        IR_SCHEMA
            .pointer(&format!("/$defs/{def}/oneOf"))
            .and_then(Value::as_array)
            .map(|variants| {
                variants
                    .iter()
                    .filter_map(|v| v.get("const").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    (names("BinaryOperator"), names("UnaryOperator"))
}

/// Whether the `Node` variant `variant` is the `call` node.
fn is_call(variant: &Value) -> bool {
    variant.pointer("/properties/kind/const").and_then(Value::as_str) == Some("call")
}

/// The names of the `$defs` that `schema` refers to.
fn refs(schema: &Value, into: &mut Vec<String>) {
    match schema {
        Value::Object(map) => {
            if let Some(name) = map
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|r| r.strip_prefix("#/$defs/"))
            {
                into.push(name.to_owned());
            }
            map.values().for_each(|inner| refs(inner, into));
        }
        Value::Array(items) => items.iter().for_each(|inner| refs(inner, into)),
        _ => {}
    }
}

/// One line per IR node kind and one for the question object: the kind, its fields and what it means (R-SYNTH-35).
/// Generated from the IR schema, so it cannot drift from it; part of `prompt_version` (D-97).
pub fn schema_summary() -> &'static [String] {
    static SUMMARY: LazyLock<Vec<String>> = LazyLock::new(summary);
    &SUMMARY
}

fn summary() -> Vec<String> {
    let schema = IR_SCHEMA.clone();
    let variants = schema
        .pointer("/$defs/Node/oneOf")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut lines: Vec<String> = variants
        .iter()
        .filter(|variant| !is_call(variant))
        .filter_map(|variant| {
            let kind = variant.pointer("/properties/kind/const")?.as_str()?;
            let fields: Vec<String> = variant
                .get("properties")?
                .as_object()?
                .iter()
                .filter(|(name, _)| *name != "kind")
                .map(|(name, field)| field_shape(&schema, name, field))
                .collect();
            let what = variant.get("description").and_then(Value::as_str).unwrap_or_default();
            Some(format!("- {kind} {{{}}}: {}", fields.join(", "), one_line(what)))
        })
        .collect();
    lines.push(
        r#"- question {question}: ask only when the plan leaves open a choice that changes the result"#.to_owned(),
    );
    lines
}

/// A node field's name, followed by its items' own fields when it holds a list of objects other than nodes, as
/// `letfn`'s `fns[{body, name, output, params}]`: so the line shows the whole shape (R-SYNTH-35).
fn field_shape(schema: &Value, name: &str, field: &Value) -> String {
    let inner = field
        .pointer("/items/$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.strip_prefix("#/$defs/"))
        .filter(|def| *def != "Node")
        .and_then(|def| schema.pointer(&format!("/$defs/{def}/properties")))
        .and_then(Value::as_object);
    match inner {
        Some(fields) => format!(
            "{name}[{{{}}}]",
            fields.keys().map(String::as_str).collect::<Vec<_>>().join(", ")
        ),
        None => name.to_owned(),
    }
}

/// `text` with every run of whitespace as one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::operators;

    /// Both operator lists come out of the schema, and hold the operators the prompt and the hints name.
    #[test]
    fn the_operator_lists_are_read_from_the_schema() {
        let (binary, unary) = operators();
        assert!(binary.iter().any(|op| op == "add"), "{binary:?}");
        assert!(unary.iter().any(|op| op == "not"), "{unary:?}");
    }
}
