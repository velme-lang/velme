//! Canonical JSON (D-21, `compiler/21` R-IR-21) and strict JSON input (duplicate keys rejected).

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

use serde::Serialize;
use serde::de::{self, DeserializeOwned, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use velme_builtins::Number;

/// Why a value has no canonical form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanonicalError {
    /// A number no Velme `Number` holds exactly (R-TYP-04, D-23), so it has no R-TYP-08 rendering.
    NumberOutOfRange {
        /// JSON Pointer to the number.
        pointer: String,
        /// The number as written.
        number: String,
    },
    /// The Rust value did not serialize to JSON (e.g. a map with non-string keys).
    Serialize(String),
}

impl fmt::Display for CanonicalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NumberOutOfRange { pointer, number } => {
                write!(f, "number {number} at `{pointer}` is outside the range of Number")
            }
            Self::Serialize(message) => write!(f, "value is not JSON: {message}"),
        }
    }
}

impl std::error::Error for CanonicalError {}

/// Why JSON input was rejected.
#[derive(Debug)]
pub enum ParseError {
    /// An object repeats a key (R-IR-21).
    DuplicateKey {
        /// JSON Pointer to the repeated member.
        pointer: String,
    },
    /// An object key that serde_json reserves for exact numbers, which would otherwise decode as a number.
    ReservedKey {
        /// JSON Pointer to the member.
        pointer: String,
    },
    /// Arrays and objects nest deeper than the limit, [`MAX_JSON_DEPTH`] unless [`from_json_str_within`] set another.
    TooDeep {
        /// JSON Pointer to the first value past the limit.
        pointer: String,
        /// How deep they may nest.
        limit: usize,
    },
    /// Malformed JSON, or JSON that does not have the expected shape.
    Json(serde_json::Error),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateKey { pointer } => write!(f, "duplicate object key at `{pointer}`"),
            Self::ReservedKey { pointer } => write!(f, "reserved object key at `{pointer}`"),
            Self::TooDeep { pointer, limit } => {
                write!(f, "JSON nests deeper than {limit} levels at `{pointer}`")
            }
            Self::Json(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ParseError {}

/// `value` as canonical JSON (R-IR-21): the bytes every hash and artifact uses.
pub fn to_canonical_string<T: Serialize + ?Sized>(value: &T) -> Result<String, CanonicalError> {
    let value = serde_json::to_value(value).map_err(|e| CanonicalError::Serialize(e.to_string()))?;
    let mut out = String::new();
    write_value(&value, &mut out, &mut Vec::new())?;
    Ok(out)
}

/// How deep arrays and objects may nest in [`from_json_str`] input. IR at the §7 expression depth reaches about 390
/// levels (three per `let`, plus the envelope and a literal), which stage 7 checks with `VL0402`; this guard sits above
/// that and bounds the parser's recursion, which must fit a 2 MiB thread stack even in debug builds (R-IR-18).
pub const MAX_JSON_DEPTH: usize = 512;

/// How [`from_json_str`] and [`from_json_str_within`] treat object keys starting with `$serde_json::private::`
/// (`language/11` R-TYP-23).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReservedKeys {
    /// Reject `$serde_json::private::*` keys with [`ParseError::ReservedKey`] (Velme below `0.6`, IR `0.4`).
    Reject,
    /// Treat `$serde_json::private::*` keys as ordinary object keys without ever forging numbers (`velme/0.6`, IR `0.5`).
    Ordinary,
}

impl ReservedKeys {
    /// Policy for a Velme language version: ordinary under `velme/0.6`, rejected below it (R-TYP-23).
    pub fn for_language(version: velme_sema::LanguageVersion) -> Self {
        match version {
            velme_sema::LanguageVersion::V06 => Self::Ordinary,
            velme_sema::LanguageVersion::V03 | velme_sema::LanguageVersion::V04 | velme_sema::LanguageVersion::V05 => {
                Self::Reject
            }
        }
    }

    /// Policy for an IR version string: ordinary for IR `0.5`, rejected otherwise (R-IR-40, R-TYP-23).
    pub fn for_ir(ir_version: &str) -> Self {
        if ir_version == crate::API_IR_VERSION {
            Self::Ordinary
        } else {
            Self::Reject
        }
    }
}

/// Parses `text` as `T`, rejecting any object that repeats a key (R-IR-21), nests deeper than [`MAX_JSON_DEPTH`], or
/// uses a `$serde_json::private::*` key when `reserved` is [`ReservedKeys::Reject`]. JSON input is read through this
/// function only.
pub fn from_json_str<T: DeserializeOwned + 'static>(text: &str, reserved: ReservedKeys) -> Result<T, ParseError> {
    from_json_str_within(text, MAX_JSON_DEPTH, reserved)
}

/// [`from_json_str`] with arrays and objects nesting at most `limit` levels: for a document that wraps IR, whose own
/// levels count against [`MAX_JSON_DEPTH`] (`runtime/32` R-ART-10).
pub fn from_json_str_within<T: DeserializeOwned + 'static>(
    text: &str,
    limit: usize,
    reserved: ReservedKeys,
) -> Result<T, ParseError> {
    let allow_reserved = matches!(reserved, ReservedKeys::Ordinary);
    if TypeId::of::<T>() == TypeId::of::<Value>() {
        let mut reader = SafeValue {
            path: Vec::new(),
            limit,
            allow_reserved,
            failure: None,
        };
        let mut de = serde_json::Deserializer::from_str(text);
        // serde_json's own limit (128) counts JSON levels, not IR nesting; `SafeValue` enforces `limit` instead.
        de.disable_recursion_limit();
        let parsed = match (&mut reader).deserialize(&mut de).and_then(|v| de.end().map(|()| v)) {
            Ok(value) => value,
            Err(error) => return Err(reader.failure.unwrap_or(ParseError::Json(error))),
        };
        let mut slot = Some(parsed);
        if let Some(target) = (&mut slot as &mut dyn Any).downcast_mut::<Option<T>>()
            && let Some(value) = target.take()
        {
            return Ok(value);
        }
    }

    let mut check = Walk {
        path: Vec::new(),
        limit,
        allow_reserved,
        saw_reserved_key: false,
        failure: None,
    };
    let mut de = serde_json::Deserializer::from_str(text);
    // serde_json's own limit (128) counts JSON levels, not IR nesting; `Walk` enforces `limit` instead.
    de.disable_recursion_limit();
    if let Err(error) = (&mut check).deserialize(&mut de).and_then(|()| de.end()) {
        return Err(check.failure.unwrap_or(ParseError::Json(error)));
    }

    if check.saw_reserved_key {
        let mut value: Value = from_json_str_within(text, limit, reserved)?;
        // Dynamic containers use the very same tree as a top-level Value.
        if TypeId::of::<T>() == TypeId::of::<Vec<Value>>()
            && let Value::Array(items) = &mut value
        {
            return downcast(std::mem::take(items));
        }
        if TypeId::of::<T>() == TypeId::of::<BTreeMap<String, Value>>()
            && let Value::Object(entries) = &mut value
        {
            return downcast(std::mem::take(entries).into_iter().collect::<BTreeMap<_, _>>());
        }
        // A derived Deserialize can buffer fields before dispatching a tagged enum.
        // Check the destination with inert strings *before* giving it any marker
        // payload. Neither Number nor RawValue can interpret an empty string.
        if neutralize_markers(&mut value) {
            let probe = normalize_keys(&serde_json::to_string(&value).map_err(ParseError::Json)?);
            drop(read_typed::<T>(&probe)?);
        }
        let normalized = normalize_keys(text);
        return read_typed(&normalized);
    }
    read_typed(text)
}

fn downcast<T: 'static>(value: impl Any) -> Result<T, ParseError> {
    let boxed: Box<dyn Any> = Box::new(value);
    boxed
        .downcast::<T>()
        .map(|t| *t)
        .map_err(|_| ParseError::Json(de::Error::custom("unexpected JSON container")))
}

fn neutralize_markers(value: &mut Value) -> bool {
    let mut found = false;
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if matches!(key.as_str(), NUMBER_MARKER | RAW_MARKER)
                    && let Value::String(text) = child
                {
                    text.clear();
                    found = true;
                } else {
                    found |= neutralize_markers(child);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                found |= neutralize_markers(item);
            }
        }
        _ => {}
    }
    found
}

fn read_typed<T: DeserializeOwned>(text: &str) -> Result<T, ParseError> {
    let mut de = serde_json::Deserializer::from_str(text);
    de.disable_recursion_limit();
    T::deserialize(&mut de)
        .and_then(|value| de.end().map(|()| value))
        .map_err(ParseError::Json)
}

/// Deserializes a [`serde_json::Value`] keeping exact numbers without ever turning an object whose key starts with
/// `$serde_json::private::` into a forged number (R-TYP-23).
pub fn deserialize_json_value<'de, D: de::Deserializer<'de>>(deserializer: D) -> Result<Value, D::Error> {
    let mut seed = SafeValue {
        path: Vec::new(),
        limit: usize::MAX,
        allow_reserved: true,
        failure: None,
    };
    seed.deserialize(deserializer)
}

fn write_value(value: &Value, out: &mut String, path: &mut Vec<String>) -> Result<(), CanonicalError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            let text = n.to_string();
            let Some(number) = canonical_number(&text) else {
                return Err(CanonicalError::NumberOutOfRange {
                    pointer: pointer(path),
                    number: text,
                });
            };
            out.push_str(&number);
        }
        Value::String(s) => write_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                path.push(i.to_string());
                write_value(item, out, path)?;
                path.pop();
            }
            out.push(']');
        }
        Value::Object(map) => {
            // `String` order is UTF-8 byte order, which is code point order (R-IR-21); sorted here rather than
            // trusting the map, whose order depends on serde_json's `preserve_order` feature.
            let mut members: Vec<_> = map.iter().collect();
            members.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (i, (key, item)) in members.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string(key, out);
                out.push(':');
                path.push(key.clone());
                write_value(item, out, path)?;
                path.pop();
            }
            out.push('}');
        }
    }
    Ok(())
}

pub(crate) fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0}'..='\u{1f}' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            _ => out.push(c),
        }
    }
    out.push('"');
}

/// The R-TYP-08 rendering of the JSON number `text`, read exactly from its digits; `None` if no `Number` holds it.
pub(crate) fn canonical_number(text: &str) -> Option<String> {
    Number::parse(text).map(|n| n.to_string())
}

/// A JSON Pointer (RFC 6901) for `path`.
pub fn pointer(path: &[String]) -> String {
    path.iter()
        .map(|segment| format!("/{}", segment.replace('~', "~0").replace('/', "~1")))
        .collect()
}

/// The prefix of the object keys serde_json uses internally under `arbitrary_precision`.
const RESERVED_KEY_PREFIX: &str = "$serde_json::private::";

/// Keys used by serde_json to pass raw JSON and exact number text to its visitors.
const RAW_MARKER: &str = "$serde_json::private::RawValue";
const NUMBER_MARKER: &str = "$serde_json::private::Number";

/// Walks any JSON value without building a `Value` tree, failing at the first rejected object key or depth;
/// `failure` then says why.
struct Walk {
    path: Vec<String>,
    limit: usize,
    allow_reserved: bool,
    saw_reserved_key: bool,
    failure: Option<ParseError>,
}

impl Walk {
    fn fail<E: de::Error>(&mut self, failure: ParseError) -> E {
        let error = E::custom(&failure);
        self.failure = Some(failure);
        error
    }

    fn enter<E: de::Error>(&mut self) -> Result<(), E> {
        if self.path.len() >= self.limit {
            return Err(self.fail(ParseError::TooDeep {
                pointer: pointer(&self.path),
                limit: self.limit,
            }));
        }
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for &mut Walk {
    type Value = ();

    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for &mut Walk {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        self.enter()?;
        for i in 0usize.. {
            self.path.push(i.to_string());
            let more = seq.next_element_seed(&mut *self)?.is_some();
            self.path.pop();
            if !more {
                break;
            }
        }
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut seen = BTreeSet::new();
        while let Some(key) = map.next_key_seed(KeySeed)? {
            let Key::Text(key) = key else {
                // A number's text under `arbitrary_precision`: a leaf, not an object.
                map.next_value::<de::IgnoredAny>()?;
                continue;
            };
            self.enter()?;
            self.path.push(key.clone());
            if !self.allow_reserved && key.starts_with(RESERVED_KEY_PREFIX) {
                return Err(self.fail(ParseError::ReservedKey {
                    pointer: pointer(&self.path),
                }));
            }
            if matches!(key.as_str(), NUMBER_MARKER | RAW_MARKER) {
                self.saw_reserved_key = true;
            }
            if !seen.insert(key) {
                return Err(self.fail(ParseError::DuplicateKey {
                    pointer: pointer(&self.path),
                }));
            }
            map.next_value_seed(&mut *self)?;
            self.path.pop();
        }
        Ok(())
    }
}

/// Parses any JSON value into [`serde_json::Value`], rejecting duplicate keys and nesting past `limit`, keeping exact numbers.
struct SafeValue {
    path: Vec<String>,
    limit: usize,
    allow_reserved: bool,
    failure: Option<ParseError>,
}

impl SafeValue {
    fn fail<E: de::Error>(&mut self, failure: ParseError) -> E {
        let error = E::custom(&failure);
        self.failure = Some(failure);
        error
    }

    fn enter<E: de::Error>(&mut self) -> Result<(), E> {
        if self.path.len() >= self.limit {
            return Err(self.fail(ParseError::TooDeep {
                pointer: pointer(&self.path),
                limit: self.limit,
            }));
        }
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for &mut SafeValue {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for &mut SafeValue {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        self.enter()?;
        let mut items = Vec::new();
        loop {
            self.path.push(items.len().to_string());
            let next = seq.next_element_seed(&mut *self)?;
            self.path.pop();
            let Some(item) = next else { break };
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut entries = serde_json::Map::new();
        while let Some(key) = map.next_key_seed(KeySeed)? {
            let Key::Text(key) = key else {
                let text: String = map.next_value()?;
                return text.parse().map(Value::Number).map_err(de::Error::custom);
            };
            self.enter()?;
            self.path.push(key.clone());
            if !self.allow_reserved && key.starts_with(RESERVED_KEY_PREFIX) {
                return Err(self.fail(ParseError::ReservedKey {
                    pointer: pointer(&self.path),
                }));
            }
            if entries.contains_key(&key) {
                return Err(self.fail(ParseError::DuplicateKey {
                    pointer: pointer(&self.path),
                }));
            }
            let value = map.next_value_seed(&mut *self)?;
            self.path.pop();
            entries.insert(key, value);
        }
        Ok(Value::Object(entries))
    }
}

/// Spell actual number-marker keys with an escape. They stay owned through serde's tagged-enum buffer,
/// while a synthesized arbitrary-precision number has a borrowed marker. Never change a decoded key.
fn normalize_keys(text: &str) -> String {
    // Already escaped spellings are owned too. Escaping a dollar in a string value is also lossless.
    text.replace(
        r#""$serde_json::private::Number""#,
        r#""\u0024serde_json::private::Number""#,
    )
}

/// An object key as the input spells it, or the marker serde_json passes for a number.
enum Key {
    Text(String),
    Number,
}

/// Reads a key as bytes: serde_json hands a written JSON object key over as (unescaped) bytes, but its number marker
/// as a `str`, which tells an object key `$serde_json::private::Number` apart from a real JSON number.
struct KeySeed;

impl<'de> DeserializeSeed<'de> for KeySeed {
    type Value = Key;

    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<Key, D::Error> {
        deserializer.deserialize_bytes(self)
    }
}

impl Visitor<'_> for KeySeed {
    type Value = Key;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object key")
    }

    fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<Key, E> {
        String::from_utf8(bytes.to_vec())
            .map(Key::Text)
            .map_err(|_| E::custom("object key is not valid Unicode"))
    }

    fn visit_borrowed_str<E>(self, text: &str) -> Result<Key, E> {
        if text == NUMBER_MARKER {
            Ok(Key::Number)
        } else {
            Ok(Key::Text(text.to_owned()))
        }
    }

    fn visit_str<E>(self, text: &str) -> Result<Key, E> {
        Ok(Key::Text(text.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::canonical_number;

    #[test]
    fn numbers_render_plain_decimal() {
        for (text, want) in [
            ("0", "0"),
            ("-0", "0"),
            ("-0.000e7", "0"),
            ("0e99999999999999999999", "0"),
            ("820.0", "820"),
            ("2.50", "2.5"),
            ("1e2", "100"),
            ("1E+2", "100"),
            ("1e-3", "0.001"),
            ("-1.5e1", "-15"),
            ("12.34e-1", "1.234"),
            ("0.1", "0.1"),
            ("12.00", "12"),
            ("0.0e-5", "0"),
            ("1e28", "10000000000000000000000000000"),
            ("1e-28", "0.0000000000000000000000000001"),
            ("1.0000000000000000000000000000000", "1"),
            ("79228162514264337593543950335", "79228162514264337593543950335"),
            ("-7.9228162514264337593543950335", "-7.9228162514264337593543950335"),
        ] {
            assert_eq!(canonical_number(text).as_deref(), Some(want), "{text}");
        }
    }

    #[test]
    fn numbers_outside_the_range_have_no_rendering() {
        for text in [
            "79228162514264337593543950336",
            "1e29",
            "1e-29",
            "0.12345678901234567890123456789",
            "1e99999999999999999999",
            "1e-400",
            "",
            "-",
            "1.2.3",
            "1e",
            "0e+",
            "0012.00",
            "1.",
            ".5",
            "1e+-5",
            "+1",
            "-01",
            "1.e5",
            "NaN",
        ] {
            assert_eq!(canonical_number(text), None, "{text}");
        }
    }
}
