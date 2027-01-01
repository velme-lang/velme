//! The JSON value mapping of `language/11` §10 (D-23), shared by `velme run` input and output, examples, fixtures and
//! IR literals: JSON decoded against a type into a [`Value`], and a value encoded back.

use std::fmt;

use serde_json::Value as Json;
use velme_builtins::limits::{MAX_LIST_SIZE, MAX_OUTPUT_BYTES};
use velme_builtins::{Date, DateError, Number, Value};
use velme_diagnostics::{Code, InputStep, did_you_mean};
use velme_sema::hir::{Program, RecordType, Type};

use crate::json::{pointer, write_string};
use crate::{ParseError, ReservedKeys, from_json_str};

/// Why JSON doesn't decode as a type: the first problem, in document order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError {
    /// Where, as steps from the decoded value. In text that isn't JSON every step is a name, an array index too.
    pub path: Vec<InputStep>,
    /// What is wrong there.
    pub problem: DecodeProblem,
}

impl DecodeError {
    /// The diagnostic code: `VL0902 InvalidInput`, or `VL0606` for a list above `max_list_size` (R-TYP-24).
    pub fn code(&self) -> Code {
        match self.problem {
            DecodeProblem::TooManyItems { .. } => Code::SizeLimitExceeded,
            _ => Code::InvalidInput,
        }
    }

    /// [`DecodeError::path`] as a JSON Pointer (RFC 6901).
    pub fn pointer(&self) -> String {
        pointer(&self.path.iter().map(InputStep::to_string).collect::<Vec<_>>())
    }
}

/// One way JSON fails the mapping (`language/11` §10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeProblem {
    /// The text isn't JSON, repeats an object key (`compiler/21` R-IR-21) or nests too deep; the path is where, when
    /// known.
    InvalidJson {
        /// What is wrong, for a note.
        reason: String,
    },
    /// The JSON value has the wrong shape for the type, e.g. `null` for a non-nullable type.
    Mismatch {
        /// The expected type as a learner writes it.
        expected: String,
        /// What the JSON holds instead, as `reference/90`'s VL0902 message words it: `text`, `a number`, `nothing`,
        /// `a list`, `a record`, `true` or `false`.
        found: &'static str,
    },
    /// A number no `Number` holds exactly (R-TYP-04).
    NumberOutOfRange {
        /// The number as written.
        number: String,
    },
    /// Text that does not name a calendar day (R-TYP-36).
    InvalidDate(DateError),
    /// An object key the record doesn't declare; the path ends at that key.
    UnknownField {
        /// The record type.
        record: String,
        /// The key.
        field: String,
        /// A declared field it may be a misspelling of.
        help: Option<String>,
    },
    /// A declared field the object lacks.
    MissingField {
        /// The record type.
        record: String,
        /// The field.
        field: String,
    },
    /// An array longer than `max_list_size` (R-TYP-24).
    TooManyItems {
        /// Its length.
        items: usize,
    },
}

impl fmt::Display for DecodeProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeProblem::InvalidJson { reason } => write!(f, "this isn't valid JSON: {reason}"),
            DecodeProblem::Mismatch { expected, .. } => write!(f, "this value isn't {expected}"),
            DecodeProblem::NumberOutOfRange { number } => {
                write!(f, "the number {number} is outside the range of Number")
            }
            DecodeProblem::InvalidDate(error) => write!(f, "this value isn't a Date: {error}"),
            DecodeProblem::UnknownField { record, field, .. } => write!(f, "`{record}` has no field `{field}`"),
            DecodeProblem::MissingField { record, field } => write!(f, "a `{record}` needs the field `{field}`"),
            DecodeProblem::TooManyItems { items } => {
                write!(f, "this list has {items} items; at most {MAX_LIST_SIZE} are allowed")
            }
        }
    }
}

/// JSON `text` decoded as a value of `ty`, whose records are declared in `program`: the entry point for input JSON
/// (`velme run` inputs, examples, fixtures). The text is read by [`crate::from_json_str`], so an object that repeats a
/// key is rejected (D-21), then decoded by [`decode_value`].
pub fn decode_str(text: &str, ty: &Type, program: &Program) -> Result<Value, DecodeError> {
    let json: Json = from_json_str(text, ReservedKeys::for_language(program.version())).map_err(|error| {
        let (at, reason) = match error {
            ParseError::DuplicateKey { pointer } => (pointer, "an object repeats this key".to_owned()),
            ParseError::ReservedKey { pointer } => (pointer, "this object key is reserved".to_owned()),
            ParseError::TooDeep { pointer, limit } => (pointer, format!("it nests deeper than {limit} levels")),
            ParseError::Json(error) => (String::new(), error.to_string()),
        };
        DecodeError {
            path: segments(&at),
            problem: DecodeProblem::InvalidJson { reason },
        }
    })?;
    decode_value(&json, ty, program)
}

/// The segments of a JSON Pointer (RFC 6901).
fn segments(pointer: &str) -> Vec<InputStep> {
    pointer
        .split('/')
        .skip(1)
        .map(|segment| InputStep::Field(segment.replace("~1", "/").replace("~0", "~")))
        .collect()
}

/// `json`, already parsed, decoded as a value of `ty`, whose records are declared in `program` (`language/11` §10,
/// D-23). Numbers are read exactly from their text (serde_json's `arbitrary_precision`, CC-DET-03); `-0` is `0`. A
/// type that already has an error (`compiler/20` R-CMP-10) accepts any JSON, as `nothing`, so the validator reports
/// nothing more about it; a program from `analyze` has no such type.
pub fn decode_value(json: &Json, ty: &Type, program: &Program) -> Result<Value, DecodeError> {
    let mut path = Vec::new();
    decode_at(json, ty, program, &mut path).map_err(|problem| DecodeError { path, problem })
}

fn decode_at(json: &Json, ty: &Type, program: &Program, path: &mut Vec<InputStep>) -> Result<Value, DecodeProblem> {
    let mismatch = || DecodeProblem::Mismatch {
        expected: program.type_name(ty),
        found: json_kind(json),
    };
    match (ty, json) {
        (Type::Error, _) => Ok(Value::Nothing),
        (Type::Number, Json::Number(n)) => {
            let text = n.to_string();
            Number::parse(&text)
                .map(Value::Number)
                .ok_or(DecodeProblem::NumberOutOfRange { number: text })
        }
        (Type::Text, Json::String(s)) => Ok(Value::text(s)),
        (Type::Date, Json::String(s)) => Date::parse(s).map(Value::Date).map_err(DecodeProblem::InvalidDate),
        (Type::Boolean, Json::Bool(b)) => Ok(Value::Boolean(*b)),
        (Type::Nothing | Type::Optional(_), Json::Null) => Ok(Value::Nothing),
        (Type::Optional(inner), _) => decode_at(json, inner, program, path),
        (Type::List(element), Json::Array(items)) => {
            let mut values = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                path.push(InputStep::Index(i));
                values.push(decode_at(item, element, program, path)?);
                path.pop();
            }
            // After the items, so a wrong item is reported even in a list that is also too long.
            if u64::try_from(items.len()).map_or(true, |n| n > MAX_LIST_SIZE) {
                return Err(DecodeProblem::TooManyItems { items: items.len() });
            }
            Ok(Value::list_of(values, matches!(**element, Type::Optional(_))))
        }
        (Type::Record(id), Json::Object(members)) => match program.record(*id) {
            Some(record) => decode_record(record, members, program, path),
            None => Err(mismatch()),
        },
        // A domain decodes as its base; membership is checked later (D2: domains reach the IR as bases until D3).
        (Type::Domain(_, base), _) => {
            let depth = path.len();
            decode_at(json, base, program, path).map_err(|problem| match problem {
                DecodeProblem::Mismatch { found, .. } if path.len() == depth => DecodeProblem::Mismatch {
                    expected: program.type_name(ty),
                    found,
                },
                other => other,
            })
        }
        _ => Err(mismatch()),
    }
}

/// What a JSON value holds, in the words of `reference/90`'s VL0902 message.
pub fn json_kind(json: &Json) -> &'static str {
    match json {
        Json::Null => "nothing",
        Json::Bool(true) => "true",
        Json::Bool(false) => "false",
        Json::Number(_) => "a number",
        Json::String(_) => "text",
        Json::Array(_) => "a list",
        Json::Object(_) => "a record",
    }
}

/// A record value has exactly the declared fields, each of its type; fields come out in declaration order.
fn decode_record(
    record: &RecordType,
    members: &serde_json::Map<String, Json>,
    program: &Program,
    path: &mut Vec<InputStep>,
) -> Result<Value, DecodeProblem> {
    if let Some(extra) = members.keys().find(|k| record.field_by_json_key(k).is_none()) {
        path.push(InputStep::Field(extra.clone()));
        return Err(DecodeProblem::UnknownField {
            record: record.name.clone(),
            field: extra.clone(),
            help: did_you_mean(extra, record.fields.iter().map(|f| f.effective_json_key())),
        });
    }
    let mut fields = Vec::with_capacity(record.fields.len());
    for field in &record.fields {
        let key = field.effective_json_key();
        let Some(member) = members.get(key) else {
            return Err(DecodeProblem::MissingField {
                record: record.name.clone(),
                field: key.to_owned(),
            });
        };
        path.push(InputStep::Field(key.to_owned()));
        fields.push((field.name.clone(), decode_at(member, &field.ty, program, path)?));
        path.pop();
    }
    let optional: Vec<bool> = record
        .fields
        .iter()
        .map(|f| matches!(f.ty, Type::Optional(_)))
        .collect();
    Ok(Value::record_of_keyed(
        &record.name,
        fields,
        &optional,
        record.json_keys(),
    ))
}

/// A value whose JSON is longer than `max_output_bytes` (`runtime/30` §7): `VL0606`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputTooBig;

/// `value` as JSON output (`language/11` R-TYP-23): compact, records' fields in declaration order, numbers per
/// R-TYP-08. Hashing uses the separate sorted-key form of D-21 ([`crate::to_canonical_string`]). It stops once the text
/// passes `max_output_bytes`: values share their parts, so one can stand for far more text than it takes memory.
pub fn encode_value(value: &Value) -> Result<String, OutputTooBig> {
    let mut sink = Sink::new(usize::try_from(MAX_OUTPUT_BYTES).unwrap_or(usize::MAX));
    encode_into(value, &mut sink).map_err(|Full| OutputTooBig)?;
    Ok(sink.out)
}

/// What [`encode_canonical`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Canonical {
    /// The canonical JSON.
    pub text: String,
    /// The JSON values in it, containers included: what `encode_json` pays 1 fuel each for (`language/14` §2).
    pub values: u64,
}

/// `value` as canonical JSON (`compiler/21` R-IR-21, `language/14` R-BLT-14): a record's members sorted by name in UTF-8
/// byte order, numbers per R-TYP-08, strings escaped as R-IR-21 says, no whitespace. It stops once the text passes
/// `max_bytes`, as [`encode_value`] does.
pub fn encode_canonical(value: &Value, max_bytes: usize) -> Result<Canonical, OutputTooBig> {
    encode_json(value, max_bytes, false)
}

/// Canonical JSON, optionally omitting absent record fields (R-BLT-42).
pub fn encode_json(value: &Value, max_bytes: usize, omit: bool) -> Result<Canonical, OutputTooBig> {
    let mut sink = Sink::new(max_bytes);
    sink.omit = omit;
    sink.sorted = true;
    encode_into(value, &mut sink).map_err(|Full| OutputTooBig)?;
    Ok(Canonical {
        text: sink.out,
        values: sink.values,
    })
}

/// Items of a list shown in the human view before the rest are counted (`runtime/30` R-RUN-20).
pub const SHOWN_ITEMS: usize = 10;

/// Characters of a text shown in the human view before the rest are counted (R-RUN-20).
pub const SHOWN_CHARS: usize = 80;

/// Bytes of one value shown in the human view: past them, the rest is cut and marked `…` (R-RUN-20), so a value
/// nested deep, with up to [`SHOWN_ITEMS`] shown at every level, still renders in bounded time.
pub const SHOWN_TOTAL: usize = 1000;

/// `value` for the human view (`runtime/30` R-RUN-20): the JSON of [`encode_value`], with a list past
/// [`SHOWN_ITEMS`] items and a text past [`SHOWN_CHARS`] characters cut, and a count of what was left out, and the
/// whole cut after [`SHOWN_TOTAL`] bytes. Check reports and traces both render values this way; `--json` output keeps
/// them whole.
pub fn display_value(value: &Value) -> String {
    display_value_with(value, &|_, _| None)
}

/// Render a human value with a masked prefix and full character count for each changed field (R-RUN-20, R-CLI-17).
pub fn display_value_with(value: &Value, mask: &impl Fn(&str, usize) -> Option<(String, usize)>) -> String {
    let mut sink = Sink::new(SHOWN_TOTAL);
    if display_into(value, &mut sink, mask).is_err() {
        let mut end = SHOWN_TOTAL;
        while !sink.out.is_char_boundary(end) {
            end -= 1;
        }
        sink.out.truncate(end);
        sink.out.push('…');
    }
    sink.out
}

/// Rendering stopped at its limit.
struct Full;

/// Text being rendered, which stops once it passes `max` bytes. Every value adds at least one byte, so a rendering
/// visits at most `max + 1` values, however many a value shares.
struct Sink {
    out: String,
    max: usize,
    /// Whether a record's members come sorted by name (the canonical form) rather than as declared.
    sorted: bool,
    omit: bool,
    /// The values written so far, containers included.
    values: u64,
}

impl Sink {
    fn new(max: usize) -> Self {
        Sink {
            out: String::new(),
            max,
            sorted: false,
            omit: false,
            values: 0,
        }
    }

    fn push(&mut self, text: &str) -> Result<(), Full> {
        self.out.push_str(text);
        self.check()
    }

    fn string(&mut self, text: &str) -> Result<(), Full> {
        write_string(text, &mut self.out);
        self.check()
    }

    fn check(&self) -> Result<(), Full> {
        if self.out.len() > self.max { Err(Full) } else { Ok(()) }
    }
}

fn display_text(out: &mut Sink, prefix: &str, chars: usize) -> Result<(), Full> {
    out.string(prefix)?;
    if chars > SHOWN_CHARS {
        out.push(&format!("…(+{} characters)", chars - SHOWN_CHARS))?;
    }
    Ok(())
}

fn display_into(
    value: &Value,
    out: &mut Sink,
    mask: &impl Fn(&str, usize) -> Option<(String, usize)>,
) -> Result<(), Full> {
    let scalar = |out: &mut Sink, spelling: &str, quoted| match mask(spelling, SHOWN_CHARS) {
        Some((prefix, chars)) => display_text(out, &prefix, chars),
        None if quoted => out.string(spelling),
        None => out.push(spelling),
    };
    match value {
        Value::Text(text) => match mask(text, SHOWN_CHARS) {
            Some((prefix, chars)) => display_text(out, &prefix, chars),
            None => {
                let end = text.char_indices().nth(SHOWN_CHARS).map_or(text.len(), |(end, _)| end);
                display_text(out, text.get(..end).unwrap_or_default(), text.chars().count())
            }
        },
        Value::Number(number) => scalar(out, &number.to_string(), false),
        Value::Date(date) => scalar(out, &date.to_string(), true),
        Value::Boolean(boolean) => scalar(out, if *boolean { "true" } else { "false" }, false),
        Value::List(items) => {
            out.push("[")?;
            for (i, item) in items.iter().take(SHOWN_ITEMS).enumerate() {
                if i > 0 {
                    out.push(",")?;
                }
                display_into(item, out, mask)?;
            }
            if items.len() > SHOWN_ITEMS {
                out.push(&format!(",…(+{} items)", items.len() - SHOWN_ITEMS))?;
            }
            out.push("]")
        }
        Value::Record(record) => {
            out.push("{")?;
            for (i, (key, item)) in record.keyed_fields().enumerate() {
                if i > 0 {
                    out.push(",")?;
                }
                let masked = mask(key, SHOWN_TOTAL + 1);
                out.string(masked.as_ref().map_or(key, |(prefix, _)| prefix.as_str()))?;
                out.push(":")?;
                display_into(item, out, mask)?;
            }
            out.push("}")
        }
        _ => encode_into(value, out),
    }
}

fn encode_into(value: &Value, out: &mut Sink) -> Result<(), Full> {
    out.values = out.values.saturating_add(1);
    match value {
        Value::Number(n) => out.push(&n.to_string()),
        Value::Text(t) => out.string(t),
        Value::Date(d) => out.string(&d.to_string()),
        Value::Boolean(b) => out.push(if *b { "true" } else { "false" }),
        Value::Nothing => out.push("null"),
        Value::List(items) => {
            out.push("[")?;
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(",")?;
                }
                encode_into(item, out)?;
            }
            out.push("]")
        }
        Value::Map(_) | Value::Entry(_) => Err(Full),
        Value::Record(record) => {
            out.push("{")?;
            let mut members: Vec<(&str, &Value)> = record.keyed_fields().collect();
            if out.omit {
                members.retain(|(_, item)| {
                    if matches!(item, Value::Nothing) {
                        out.values = out.values.saturating_add(1);
                        false
                    } else {
                        true
                    }
                });
            }
            if out.sorted {
                // `str` order is UTF-8 byte order, which is code point order (R-IR-21, R-TYP-23).
                members.sort_by(|a, b| a.0.cmp(b.0));
            }
            for (i, (key, item)) in members.into_iter().enumerate() {
                if i > 0 {
                    out.push(",")?;
                }
                out.string(key)?;
                out.push(":")?;
                encode_into(item, out)?;
            }
            out.push("}")
        }
    }
}
