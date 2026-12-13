//! Outbound operation signatures and config-independent fixture bounds (RFC 0007 §§1, 4, 6).

use std::collections::BTreeSet;

use crate::{BOOLEAN, EffectOperation, HTTP_RESPONSE, Shape, TEXT, Value, sig};

/// The contextual outbound capability.
pub const CAPABILITY: &str = "send";
/// The immediate operation returning HttpResponse.
pub const REQUEST: &str = "request";
const NOTIFY: &str = "notify";
const DELETE: &str = "delete";

/// The 0.5 additions to the operation catalog.
pub const OPERATIONS: &[EffectOperation] = &[
    staged("post_json", &[TEXT, TEXT, TEXT]),
    staged(NOTIFY, &[TEXT, TEXT, TEXT]),
    staged("put_json", &[TEXT, TEXT, TEXT]),
    staged("patch_json", &[TEXT, TEXT, TEXT]),
    staged(DELETE, &[TEXT, TEXT]),
    EffectOperation {
        name: REQUEST,
        capability: CAPABILITY,
        signature: sig(&[TEXT, TEXT, TEXT, TEXT], Shape::Record(HTTP_RESPONSE)),
    },
];

const fn staged(name: &'static str, params: &'static [Shape]) -> EffectOperation {
    EffectOperation {
        name,
        capability: CAPABILITY,
        signature: sig(params, BOOLEAN),
    }
}

/// The maximum outbound calls during one verification case.
pub const MAX_OPS: u64 = 500;
const MAX_PATH_BYTES: usize = 4 << 10;
const MAX_BODY_BYTES: usize = 64 << 10;
const MAX_HEADER_BYTES: usize = 16 << 10;
const MAX_HEADERS: usize = 64;
const MAX_DEPTH: usize = 128;

/// Methods granted by a send destination, ordered by their wire spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    /// Delete a resource.
    Delete,
    /// Partially update a resource.
    Patch,
    /// Submit data.
    Post,
    /// Replace a resource.
    Put,
}

impl Method {
    /// Parse the exact uppercase wire spelling.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "DELETE" => Some(Self::Delete),
            "PATCH" => Some(Self::Patch),
            "POST" => Some(Self::Post),
            "PUT" => Some(Self::Put),
            _ => None,
        }
    }

    /// The uppercase wire spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Delete => "DELETE",
            Self::Patch => "PATCH",
            Self::Post => "POST",
            Self::Put => "PUT",
        }
    }
}

/// Whether a destination or placeholder name follows the outbound label grammar.
pub fn valid_label(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 63
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Validate the config-independent shape, size and decoded key uniqueness of path arguments.
pub fn path_args_shape(path: &str) -> Result<(), &'static str> {
    path_args_size(path)?;
    path_args_object(path)
}

fn path_args_size(path: &str) -> Result<(), &'static str> {
    (path.len() <= MAX_PATH_BYTES)
        .then_some(())
        .ok_or("Path arguments must fit in 4 KiB.")
}

fn path_args_object(path: &str) -> Result<(), &'static str> {
    if !path.trim_start_matches(json_space).starts_with('{') || !valid_json(path) {
        return Err("Path arguments must be a JSON object with unique keys.");
    }
    Ok(())
}

/// Whether this name is reserved by the outbound catalog.
pub fn is_operation(op: &str) -> bool {
    OPERATIONS.iter().any(|entry| entry.name == op)
}

/// The first invalid operand, with a zero-based argument position and a fixed diagnostic.
pub fn operands(op: &str, args: &[&str]) -> Result<(), (usize, &'static str)> {
    let (destination, method, path, body, path_index) = match (op, args) {
        (REQUEST, [destination, method, path, body]) => {
            if Method::parse(method).is_none() {
                return Err((1, "The method must be POST, PUT, PATCH or DELETE."));
            }
            (*destination, *method, *path, *body, 2)
        }
        (DELETE, [destination, path]) => (*destination, Method::Delete.as_str(), *path, "", 1),
        (_, [destination, path, body]) => (*destination, "", *path, *body, 1),
        _ => return Err((0, "The operation has the wrong number of inputs.")),
    };
    if !valid_label(destination) {
        return Err((
            0,
            "The destination must be a lowercase label of at most 63 ASCII bytes.",
        ));
    }
    path_args_size(path).map_err(|reason| (path_index, reason))?;
    if body.len() > MAX_BODY_BYTES {
        return Err((path_index + 1, "The body must fit in 64 KiB."));
    }
    path_args_object(path).map_err(|reason| (path_index, reason))?;
    let invalid = if method == Method::Delete.as_str() {
        (!body.is_empty()).then_some("DELETE requires an empty body.")
    } else if op == NOTIFY {
        body.is_empty().then_some("The notification message must be nonempty.")
    } else {
        (!valid_json(body)).then_some("The body must be one JSON value with unique object keys.")
    };
    invalid.map_or(Ok(()), |message| Err((path_index + 1, message)))
}

/// Whether a fixture represents a final HTTP status.
pub fn final_status(status: crate::Number) -> bool {
    status.to_i64().is_some_and(|status| (200..=599).contains(&status))
}

/// Whether an immediate fixture exceeds the fixed response ceilings (RFC 0007 §6).
pub fn response_fits(body_bytes: usize, header_count: usize, header_bytes: usize) -> bool {
    body_bytes <= MAX_BODY_BYTES && header_count <= MAX_HEADERS && header_bytes <= MAX_HEADER_BYTES
}

/// The response headers exposed by an immediate outbound request (RFC 0007 §5).
pub fn response_header_allowed(name: &str) -> bool {
    matches!(name, "content-type" | "location" | "retry-after")
}

/// Whether a runtime fixture result fits the same bounds as a source literal.
pub fn result_fits(op: &str, result: &Value) -> bool {
    if op != REQUEST {
        return matches!(result, Value::Boolean(true));
    }
    let Value::Record(response) = result else {
        return false;
    };
    if !matches!(response.get("status"), Some(Value::Number(status)) if final_status(*status)) {
        return false;
    }
    let (Some(Value::Text(body)), Some(Value::List(headers))) = (response.get("body"), response.get("headers")) else {
        return false;
    };
    let header_bytes = headers.iter().try_fold(0usize, |bytes, header| {
        let Value::Record(header) = header else {
            return None;
        };
        let (Some(Value::Text(name)), Some(Value::Text(value))) = (header.get("name"), header.get("value")) else {
            return None;
        };
        if !response_header_allowed(name) {
            return None;
        }
        Some(
            bytes
                .saturating_add(name.len())
                .saturating_add(value.len())
                .saturating_add(4),
        )
    });
    header_bytes.is_some_and(|bytes| response_fits(body.len(), headers.len(), bytes))
}

fn json_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn valid_json(text: &str) -> bool {
    let mut rest = text;
    value(&mut rest, 0).is_some() && rest.trim_start_matches(json_space).is_empty()
}

fn consume(rest: &mut &str, c: char) -> Option<()> {
    *rest = rest.trim_start_matches(json_space).strip_prefix(c)?;
    Some(())
}

fn string(rest: &mut &str) -> Option<String> {
    let text = rest.trim_start_matches(json_space);
    let mut escaped = false;
    for (index, byte) in text.strip_prefix('"')?.bytes().enumerate() {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'"' {
            let (token, tail) = text.split_at(index + 2);
            *rest = tail;
            return serde_json::from_str(token).ok();
        }
    }
    None
}

fn value(rest: &mut &str, depth: usize) -> Option<()> {
    *rest = rest.trim_start_matches(json_space);
    match rest.as_bytes().first()? {
        b'"' => string(rest).map(drop),
        b'{' | b'[' if depth == MAX_DEPTH => None,
        b'{' | b'[' => {
            let object = rest.starts_with('{');
            let close = if object { '}' } else { ']' };
            *rest = rest.get(1..)?;
            if consume(rest, close).is_some() {
                return Some(());
            }
            let mut keys = BTreeSet::new();
            loop {
                if object {
                    if !keys.insert(string(rest)?) {
                        return None;
                    }
                    consume(rest, ':')?;
                }
                value(rest, depth + 1)?;
                if consume(rest, close).is_some() {
                    return Some(());
                }
                consume(rest, ',')?;
            }
        }
        _ => {
            let end = rest
                .find(|c| json_space(c) || matches!(c, ',' | '}' | ']'))
                .unwrap_or(rest.len());
            let (token, tail) = rest.split_at(end);
            // Keep arbitrary JSON numbers as written. Velme Number's range does not apply to a wire body.
            let _: &serde_json::value::RawValue = serde_json::from_str(token).ok()?;
            *rest = tail;
            Some(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_values_keep_exact_number_lexemes_and_reject_invalid_structure() {
        for json in [
            r#" { "wide": 1e10000, "unicode": "\uD83D\uDE00" } "#,
            r#"[0, -0, 1.00e+4, true, false, null]"#,
            "123456789012345678901234567890",
        ] {
            assert!(valid_json(json), "{json}");
        }
        for json in [
            r#"{"a":0,"\u0061":1}"#,
            r#""\uD800""#,
            r#""\uDC00""#,
            "00",
            "1.",
            "true false",
            "[null,]",
            "{\"key\":true,}",
        ] {
            assert!(!valid_json(json), "{json}");
        }
        for depth in [128, 129] {
            let json = format!("{}null{}", "[".repeat(depth), "]".repeat(depth));
            assert_eq!(valid_json(&json), depth == 128);
        }
    }

    #[test]
    fn response_header_ceilings_include_field_overhead() {
        assert!(response_fits(65536, 64, 16384));
        for (body, headers, bytes) in [(65537, 64, 16384), (65536, 65, 16384), (65536, 64, 16385)] {
            assert!(!response_fits(body, headers, bytes));
        }
    }
}
