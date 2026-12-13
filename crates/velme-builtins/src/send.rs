//! Outbound operation signatures and config-independent fixture bounds (RFC 0007 §§1, 4, 6).

use std::{collections::BTreeSet, sync::Arc};

use crate::{
    BOOLEAN, EffectOperation, HTTP_RESPONSE, Shape, TEXT, Value,
    effect::InvocationStep,
    execution::{Error, Failure},
    sig,
};

/// The contextual outbound capability.
pub const CAPABILITY: &str = "send";
/// The immediate operation returning HttpResponse.
pub const REQUEST: &str = "request";
/// The staged POST with a JSON body.
pub const POST_JSON: &str = "post_json";
/// The staged POST with a text body.
pub const NOTIFY: &str = "notify";
/// The staged PUT with a JSON body.
pub const PUT_JSON: &str = "put_json";
/// The staged PATCH with a JSON body.
pub const PATCH_JSON: &str = "patch_json";
/// The staged DELETE without a body.
pub const DELETE: &str = "delete";

/// The 0.5 additions to the operation catalog.
pub const OPERATIONS: &[EffectOperation] = &[
    staged(POST_JSON, &[TEXT, TEXT, TEXT]),
    staged(NOTIFY, &[TEXT, TEXT, TEXT]),
    staged(PUT_JSON, &[TEXT, TEXT, TEXT]),
    staged(PATCH_JSON, &[TEXT, TEXT, TEXT]),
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
const MAX_LABEL_BYTES: usize = 63;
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
    name.len() <= MAX_LABEL_BYTES
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Validate the config-independent shape, size and decoded key uniqueness of path arguments.
pub fn path_args_shape(path: &str) -> Result<(), &'static str> {
    path_args_size(path)?;
    path_args_object(path)
}

const PATH_SIZE_ERROR: &str = "Path arguments must fit in 4 KiB.";

fn path_args_size(path: &str) -> Result<(), &'static str> {
    (path.len() <= MAX_PATH_BYTES).then_some(()).ok_or(PATH_SIZE_ERROR)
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

/// The byte ceiling for a Text slot, before reading or copying its contents (RFC 0007 §6).
pub fn operand_ceiling(op: &str, index: usize) -> usize {
    match (op, index) {
        (_, 0) => MAX_LABEL_BYTES,
        (REQUEST, 1) => Method::Delete.as_str().len(),
        (REQUEST, 2) | (_, 1) => MAX_PATH_BYTES,
        _ => MAX_BODY_BYTES,
    }
}

/// An outbound Text operand. Overlong input carries only its byte length across the effect boundary.
pub enum Operand {
    /// A bounded Text value.
    Text(Arc<str>),
    /// An in-bounds value too large to inspect.
    Overlong(usize),
}

impl Operand {
    /// Keep the Text only if it fits this slot's ceiling (RFC 0007 §6).
    pub fn new(text: &Arc<str>, ceiling: usize) -> Self {
        if text.len() > ceiling {
            Self::Overlong(text.len())
        } else {
            Self::Text(Arc::clone(text))
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::Overlong(_) => None,
        }
    }
}

/// An outbound call whose slots have passed backend ABI checks (RFC 0007 §6).
pub struct Call<'a> {
    /// Its goal invocation.
    pub path: &'a [InvocationStep],
    /// The effect ordinal within the invocation.
    pub ordinal: u64,
    /// The catalog name.
    pub operation: &'a str,
    /// Operands in source order.
    pub operands: &'a [Operand],
}

impl Call<'_> {
    /// After reservation, check lengths, charge operand fuel and validate contents (RFC 0007 §6).
    pub fn validate(
        &self,
        body_limit: Option<u64>,
        charge: &mut dyn FnMut(u64) -> Result<(), Failure>,
    ) -> Result<Vec<Value>, Failure> {
        let texts = self.operands.iter().map(Operand::text).collect::<Vec<_>>();
        let invalid = |(_, reason)| Error::out_of_scope(self.operation, "send operands", reason, None);
        let (path, body, path_index) = checked_sizes(self.operation, &texts).map_err(invalid)?;
        if body_limit.is_some_and(|limit| body.len() as u64 > limit) {
            return Err(
                Error::out_of_scope(CAPABILITY, "send operands", "the body exceeds send_max_bytes", None).into(),
            );
        }
        let bytes = (path.len() as u64).saturating_add(body.len() as u64);
        charge(1 + bytes.div_ceil(64))?;
        checked_contents(self.operation, &texts, path, body, path_index).map_err(invalid)?;
        self.operands
            .iter()
            .map(|operand| match operand {
                Operand::Text(text) => Ok(Value::Text(Arc::clone(text))),
                Operand::Overlong(_) => Err(Error::Builtin(crate::Error::Internal).into()),
            })
            .collect()
    }
}

/// The first invalid operand, with a zero-based argument position and a fixed diagnostic.
pub fn operands(op: &str, args: &[&str]) -> Result<(), (usize, &'static str)> {
    let texts = args.iter().copied().map(Some).collect::<Vec<_>>();
    let (path, body, path_index) = checked_sizes(op, &texts)?;
    checked_contents(op, &texts, path, body, path_index)
}

fn checked_sizes<'a>(op: &str, args: &[Option<&'a str>]) -> Result<(&'a str, &'a str, usize), (usize, &'static str)> {
    let (destination, path, body, path_index) = match (op, args) {
        (REQUEST, [destination, method, path, body]) => {
            if method.and_then(Method::parse).is_none() {
                return Err((1, "The method must be POST, PUT, PATCH or DELETE."));
            }
            (*destination, *path, *body, 2)
        }
        (DELETE, [destination, path]) => (*destination, *path, Some(""), 1),
        (_, [destination, path, body]) => (*destination, *path, *body, 1),
        _ => return Err((0, "The operation has the wrong number of inputs.")),
    };
    if !destination.is_some_and(valid_label) {
        return Err((
            0,
            "The destination must be a lowercase label of at most 63 ASCII bytes.",
        ));
    }
    let path = path
        .filter(|path| path_args_size(path).is_ok())
        .ok_or((path_index, PATH_SIZE_ERROR))?;
    let body = body
        .filter(|body| body.len() <= MAX_BODY_BYTES)
        .ok_or((path_index + 1, "The body must fit in 64 KiB."))?;
    Ok((path, body, path_index))
}

fn checked_contents(
    op: &str,
    args: &[Option<&str>],
    path: &str,
    body: &str,
    path_index: usize,
) -> Result<(), (usize, &'static str)> {
    path_args_object(path).map_err(|reason| (path_index, reason))?;
    let delete = op == DELETE || (op == REQUEST && args.get(1) == Some(&Some(Method::Delete.as_str())));
    let invalid = if delete {
        (!body.is_empty()).then_some("DELETE requires an empty body.")
    } else if op == NOTIFY {
        body.is_empty().then_some("The notification message must be nonempty.")
    } else {
        (!valid_json(body)).then_some("The body must be one JSON value with unique object keys.")
    };
    invalid.map_or(Ok(()), |message| Err((path_index + 1, message)))
}

/// The response fixture diagnostic for a bad shape, status, header name or size (R-GOAL-31).
pub const RESPONSE_FIXTURE_LIMITS: &str = "The response must have a final status, use only content-type, location, or retry-after headers, and fit the fixed send fixture limits.";

/// Whether an immediate fixture exceeds the fixed response ceilings (RFC 0007 §6).
pub fn response_fits(body_bytes: usize, header_count: usize, header_bytes: usize) -> bool {
    body_bytes <= MAX_BODY_BYTES && header_count <= MAX_HEADERS && header_bytes <= MAX_HEADER_BYTES
}

fn empty_body_help(status: i64) -> Option<&'static str> {
    match status {
        204 => Some("A 204 response must have an empty body."),
        304 => Some("A 304 response must have an empty body."),
        _ => None,
    }
}

/// Whether a final status can have a body (RFC 0007 §4).
pub fn response_has_body(status: i64) -> bool {
    empty_body_help(status).is_none()
}

/// Header values permit horizontal tabs and exclude the other ASCII controls (RFC 0007 §4).
pub fn response_header_value_valid(value: &[u8]) -> bool {
    value
        .iter()
        .all(|&byte| (byte >= b' ' || byte == b'\t') && byte != 0x7f)
}

/// Validate a normalized send response, with `None` for any malformed header (RFC 0007 §§4–6).
pub fn validate_response<'a>(
    status: i64,
    body: &str,
    headers: impl IntoIterator<Item = Option<(&'a str, &'a str)>>,
) -> Result<(), &'static str> {
    if !(200..=599).contains(&status) {
        return Err(RESPONSE_FIXTURE_LIMITS);
    }
    if !body.is_empty()
        && let Some(help) = empty_body_help(status)
    {
        return Err(help);
    }
    let mut bytes = 0usize;
    for (index, header) in headers.into_iter().enumerate() {
        let (name, value) = header.ok_or(RESPONSE_FIXTURE_LIMITS)?;
        if !response_header_allowed(name) {
            return Err(RESPONSE_FIXTURE_LIMITS);
        }
        if !response_header_value_valid(value.as_bytes()) {
            return Err("A response header value must not contain ASCII control characters other than tabs.");
        }
        if value.starts_with([' ', '\t']) || value.ends_with([' ', '\t']) {
            return Err("Header values have no leading or trailing spaces or tabs.");
        }
        bytes = bytes
            .saturating_add(name.len())
            .saturating_add(value.len())
            .saturating_add(4);
        if !response_fits(body.len(), index + 1, bytes) {
            return Err(RESPONSE_FIXTURE_LIMITS);
        }
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(RESPONSE_FIXTURE_LIMITS);
    }
    Ok(())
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
    let Some(Value::Number(status)) = response.get("status") else {
        return false;
    };
    let (Some(Value::Text(body)), Some(Value::List(headers))) = (response.get("body"), response.get("headers")) else {
        return false;
    };
    let pairs = headers.iter().map(|header| {
        let Value::Record(header) = header else {
            return None;
        };
        let (Some(Value::Text(name)), Some(Value::Text(value))) = (header.get("name"), header.get("value")) else {
            return None;
        };
        Some((name.as_ref(), value.as_ref()))
    });
    status
        .to_i64()
        .is_some_and(|status| validate_response(status, body, pairs).is_ok())
}

fn json_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn valid_json(text: &str) -> bool {
    visit_json_strings(text, |_| {})
}

/// Visit decoded object keys and string values while checking a JSON send operand.
pub fn visit_json_strings(text: &str, mut visit: impl FnMut(&str)) -> bool {
    let mut rest = text;
    value(&mut rest, 0, &mut visit).is_some() && rest.trim_start_matches(json_space).is_empty()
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

fn value(rest: &mut &str, depth: usize, visit: &mut impl FnMut(&str)) -> Option<()> {
    *rest = rest.trim_start_matches(json_space);
    match rest.as_bytes().first()? {
        b'"' => string(rest).map(|text| visit(&text)),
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
                    let key = string(rest)?;
                    visit(&key);
                    if !keys.insert(key) {
                        return None;
                    }
                    consume(rest, ':')?;
                }
                value(rest, depth + 1, visit)?;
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
