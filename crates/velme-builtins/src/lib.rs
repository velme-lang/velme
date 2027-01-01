//! Velme built-ins: the catalog of built-in functions, defined once as data (`language/14` R-BLT-01), their pure
//! Rust implementations over the value model (`Number`, D-36), and the budget caps every layer checks against (D-77).
#![forbid(unsafe_code)]

mod date;
mod date_pattern;
pub mod effect;
pub mod execution;
mod function;
pub mod limits;
pub mod memory;
mod number;
pub mod send;
mod text;
mod value;

pub use date::{Date, DateError};
pub use date_pattern::DatePattern;
pub use function::{
    ArithmeticOp, Error, Function, Output, TEXT_BLOCK_BYTES, equals, map_key_weight, map_levels, range_length,
    sort_by_fuel, sort_order,
};
pub use number::Number;
pub use value::{Entry, List, Map, MapKey, Record, Value};

/// The catalog's version, recorded in every artifact manifest and synthesis cache key (R-BLT-09).
pub const BUILTINS_VERSION: &str = "0.4";
/// The outbound catalog's version (D-281).
pub const SEND_BUILTINS_VERSION: &str = "0.5";
/// The catalog for every goal under velme/0.6 (R-BLT-09).
pub const API_BUILTINS_VERSION: &str = "0.6";

/// The capability names accepted by `effects` (`language/12` R-GOAL-24).
pub const CAPABILITIES: &[&str] = &["clock", "random", "read", "fetch", "write"];

/// Capabilities available under the source header.
pub fn capabilities(send: bool) -> impl Iterator<Item = &'static str> {
    CAPABILITIES.iter().copied().chain(send.then_some(send::CAPABILITY))
}

/// An effect operation and its signature (`language/14` §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectOperation {
    /// Operation name.
    pub name: &'static str,
    /// Required capability.
    pub capability: &'static str,
    /// Parameter and result types.
    pub signature: Signature,
}

/// The frozen clock's millisecond operation (R-RUN-05).
pub const NOW_MS: &str = "now_ms";
/// The frozen clock's UTC Date operation (R-BLT-38).
pub const TODAY: &str = "today";

/// The effect operation catalog (`language/14` §6).
pub const EFFECT_OPERATIONS: &[EffectOperation] = &[
    EffectOperation {
        name: NOW_MS,
        capability: "clock",
        signature: sig(&[], NUMBER),
    },
    EffectOperation {
        name: TODAY,
        capability: "clock",
        signature: date_sig(&[], DATE),
    },
    EffectOperation {
        name: "fresh_seed",
        capability: "random",
        signature: sig(&[], NUMBER),
    },
    EffectOperation {
        name: "read_text",
        capability: "read",
        signature: sig(&[TEXT], Shape::Optional(&TEXT)),
    },
    EffectOperation {
        name: "list_files",
        capability: "read",
        signature: sig(&[TEXT], LIST_TEXT),
    },
    EffectOperation {
        name: "fetch",
        capability: "fetch",
        signature: sig(&[TEXT], Shape::Record(HTTP_RESPONSE)),
    },
    EffectOperation {
        name: "fetch_text",
        capability: "fetch",
        signature: sig(&[TEXT], Shape::Optional(&TEXT)),
    },
];

/// Operations available under the source header.
pub fn effect_operations(dates: bool, send: bool) -> impl Iterator<Item = &'static EffectOperation> {
    EFFECT_OPERATIONS
        .iter()
        .chain(send::OPERATIONS.iter().filter(move |_| send))
        .filter(move |op| op.signature.available(dates))
}

/// A type in a built-in's signature. `T` and `U` stand for any type, the same one wherever they repeat in one
/// signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// `Number`
    Number,
    /// `Text`
    Text,
    /// `Date`
    Date,
    /// `Boolean`
    Boolean,
    /// `T`
    T,
    /// `U`
    U,
    /// A third type variable, for `to_map`.
    V,
    /// `List<…>`
    List(&'static Shape),
    /// `Map<K,V>` (body only).
    Map(&'static Shape, &'static Shape),
    /// `Entry<K,V>` (body only).
    Entry(&'static Shape, &'static Shape),
    /// `…?`
    Optional(&'static Shape),
    /// A lambda `(…) -> …`, taken only by the collection primitives (§4).
    Lambda(&'static [Shape], &'static Shape),
    /// The key and value expressions sharing a collection parameter.
    MapLambda(&'static Shape, &'static Shape, &'static Shape),
    /// The record type of this name, one of the prelude records of `language/11` R-TYP-34. A signature can't hold a
    /// type id, so the caller that knows the program checks the name (`velme-sema`, `velme-ir`).
    Record(&'static str),
}

/// One way to call a built-in: its parameter types in order, and its output type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signature {
    /// The parameter types.
    pub params: &'static [Shape],
    /// The output type.
    pub output: Shape,
    /// Callable from checks.
    pub in_checks: bool,
    /// Callable from IR.
    pub in_ir: bool,
    feature: Option<Feature>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Feature {
    Dates,
}

impl Signature {
    /// A signature that is available in every language version.
    pub const fn new(params: &'static [Shape], output: Shape, in_checks: bool, in_ir: bool) -> Self {
        Self {
            params,
            output,
            in_checks,
            in_ir,
            feature: None,
        }
    }

    /// Whether this signature is available with the source language's Date feature (D-237).
    pub fn available(&self, dates: bool) -> bool {
        match self.feature {
            None => true,
            Some(Feature::Dates) => dates,
        }
    }
}

/// A built-in function (`language/14` §2, §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Builtin {
    /// Its name, as called.
    pub name: &'static str,
    /// Its signatures; more than one for an overloaded built-in such as `length`.
    pub signatures: &'static [Signature],
    /// Callable from `check` items (R-BLT-02).
    pub in_checks: bool,
    /// Callable from synthesized IR (R-BLT-02).
    pub in_ir: bool,
    /// Its implementation, for a value built-in (§2); `None` for a collection primitive (§4), which the backend
    /// drives because it takes a lambda.
    pub function: Option<Function>,
}

/// Replace the JSON signatures only for the 0.6 catalog (R-BLT-42, R-BLT-48).
pub fn catalog(api: bool) -> impl Iterator<Item = &'static Builtin> {
    CATALOG
        .iter()
        .filter(move |b| !api || b.name != "encode_json")
        .chain(API_JSON.iter().filter(move |_| api))
}

impl Builtin {
    /// Resolve a name in the selected catalog.
    pub fn lookup(name: &str, api: bool) -> Option<&'static Builtin> {
        catalog(api).find(|b| b.name == name)
    }

    /// The built-in called `name`, if there is one.
    pub fn find(name: &str) -> Option<&'static Builtin> {
        CATALOG.iter().find(|b| b.name == name)
    }

    /// Whether this name exists in the goal's language version (D-248).
    pub fn available(&self, dates: bool) -> bool {
        self.signatures.iter().any(|signature| signature.available(dates))
    }
}

/// The accepted literal names for decimal rounding modes (R-BLT-29).
pub const ROUND_MODES: &[&str] = &["half_up", "half_even", "half_down", "up", "down", "ceiling", "floor"];

/// The fixed Unicode White_Space set used by Text operations (R-BLT-23).
pub fn text_whitespace(ch: char) -> bool {
    matches!(ch, '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{0085}' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
}

const NUMBER: Shape = Shape::Number;
const TEXT: Shape = Shape::Text;
const DATE: Shape = Shape::Date;
const OPTIONAL_DATE: Shape = Shape::Optional(&DATE);
const LIST_DATE: Shape = Shape::List(&DATE);
const BOOLEAN: Shape = Shape::Boolean;
const T: Shape = Shape::T;
const U: Shape = Shape::U;
const V: Shape = Shape::V;
const LIST_T: Shape = Shape::List(&T);
const LIST_NUMBER: Shape = Shape::List(&NUMBER);
/// The prelude record `fetch` returns (`language/11` R-TYP-34).
pub const HTTP_RESPONSE: &str = "HttpResponse";
const LIST_TEXT: Shape = Shape::List(&TEXT);
const MAP_T_U: Shape = Shape::Map(&T, &U);

const fn sig(params: &'static [Shape], output: Shape) -> Signature {
    Signature::new(params, output, true, true)
}

const fn ir_sig(params: &'static [Shape], output: Shape) -> Signature {
    Signature {
        params,
        output,
        in_checks: false,
        in_ir: true,
        feature: None,
    }
}

const fn date_sig(params: &'static [Shape], output: Shape) -> Signature {
    Signature {
        feature: Some(Feature::Dates),
        ..sig(params, output)
    }
}

const fn has_check_signature(mut signatures: &[Signature]) -> bool {
    while let Some((signature, rest)) = signatures.split_first() {
        if signature.in_checks {
            return true;
        }
        signatures = rest;
    }
    false
}

/// A value built-in (§2): callable from checks and IR.
const fn value(name: &'static str, function: Function, signatures: &'static [Signature]) -> Builtin {
    Builtin {
        name,
        signatures,
        in_checks: has_check_signature(signatures),
        in_ir: true,
        function: Some(function),
    }
}

/// A collection primitive (§4): IR only, since it takes a lambda.
const fn primitive(name: &'static str, signatures: &'static [Signature]) -> Builtin {
    Builtin {
        name,
        signatures,
        in_checks: false,
        in_ir: true,
        function: None,
    }
}

/// Every built-in of [`BUILTINS_VERSION`], in `language/14` order.
pub const CATALOG: &[Builtin] = &[
    value(
        "length",
        Function::Length,
        &[sig(&[LIST_T], NUMBER), sig(&[TEXT], NUMBER), ir_sig(&[MAP_T_U], NUMBER)],
    ),
    value(
        "is_empty",
        Function::IsEmpty,
        &[
            sig(&[Shape::Optional(&T)], BOOLEAN),
            sig(&[LIST_T], BOOLEAN),
            sig(&[TEXT], BOOLEAN),
        ],
    ),
    value(
        "maximum",
        Function::Maximum,
        &[
            sig(&[LIST_NUMBER], Shape::Optional(&NUMBER)),
            date_sig(&[LIST_DATE], OPTIONAL_DATE),
        ],
    ),
    value(
        "minimum",
        Function::Minimum,
        &[
            sig(&[LIST_NUMBER], Shape::Optional(&NUMBER)),
            date_sig(&[LIST_DATE], OPTIONAL_DATE),
        ],
    ),
    value("sum", Function::Sum, &[sig(&[LIST_NUMBER], NUMBER)]),
    value(
        "contains",
        Function::Contains,
        &[
            sig(&[LIST_T, T], BOOLEAN),
            sig(&[TEXT, TEXT], BOOLEAN),
            ir_sig(&[MAP_T_U, T], BOOLEAN),
        ],
    ),
    value(
        "get",
        Function::Get,
        &[ir_sig(&[MAP_T_U, T], Shape::Optional(&U)), ir_sig(&[MAP_T_U, T, U], U)],
    ),
    value("keys", Function::Keys, &[ir_sig(&[MAP_T_U], LIST_T)]),
    value("values", Function::Values, &[ir_sig(&[MAP_T_U], Shape::List(&U))]),
    value(
        "entries",
        Function::Entries,
        &[ir_sig(&[MAP_T_U], Shape::List(&Shape::Entry(&T, &U)))],
    ),
    value("abs", Function::Abs, &[sig(&[NUMBER], NUMBER)]),
    value("floor", Function::Floor, &[sig(&[NUMBER], NUMBER)]),
    value("ceil", Function::Ceil, &[sig(&[NUMBER], NUMBER)]),
    value(
        "round",
        Function::Round,
        &[
            sig(&[NUMBER], NUMBER),
            sig(&[NUMBER, NUMBER], NUMBER),
            sig(&[NUMBER, NUMBER, TEXT], NUMBER),
        ],
    ),
    value("clamp", Function::Clamp, &[sig(&[NUMBER, NUMBER, NUMBER], NUMBER)]),
    value("pow", Function::Pow, &[sig(&[NUMBER, NUMBER], NUMBER)]),
    value("concat", Function::Concat, &[sig(&[TEXT, TEXT], TEXT)]),
    value(
        "to_text",
        Function::ToText,
        &[sig(&[NUMBER], TEXT), sig(&[TEXT], TEXT), date_sig(&[DATE], TEXT)],
    ),
    value("trim", Function::Trim, &[sig(&[TEXT], TEXT)]),
    value("lower", Function::Lower, &[sig(&[TEXT], TEXT)]),
    value("upper", Function::Upper, &[sig(&[TEXT], TEXT)]),
    value("replace", Function::Replace, &[sig(&[TEXT, TEXT, TEXT], TEXT)]),
    value("starts_with", Function::StartsWith, &[sig(&[TEXT, TEXT], BOOLEAN)]),
    value("ends_with", Function::EndsWith, &[sig(&[TEXT, TEXT], BOOLEAN)]),
    value("join", Function::Join, &[sig(&[LIST_TEXT, TEXT], TEXT)]),
    value("split_csv", Function::SplitCsv, &[sig(&[TEXT], LIST_TEXT)]),
    value(
        "parse_number",
        Function::ParseNumber,
        &[sig(&[TEXT], Shape::Optional(&NUMBER))],
    ),
    value("at", Function::At, &[sig(&[LIST_T, NUMBER], T)]),
    value(
        "slice",
        Function::Slice,
        &[sig(&[LIST_T, NUMBER], LIST_T), sig(&[LIST_T, NUMBER, NUMBER], LIST_T)],
    ),
    value("to_fixed", Function::ToFixed, &[sig(&[NUMBER, NUMBER], TEXT)]),
    value("range", Function::Range, &[sig(&[NUMBER], LIST_NUMBER)]),
    value("random", Function::Random, &[sig(&[NUMBER, NUMBER], NUMBER)]),
    // An IR `decode` node (`compiler/21`), so its type argument is no value: the checker and the validator read it
    // apart from the signature, which only tells the learner.
    Builtin {
        name: "decode_json",
        signatures: &[sig(&[TEXT, T], Shape::Optional(&T))],
        in_checks: true,
        in_ir: true,
        function: None,
    },
    value("encode_json", Function::EncodeJson, &[sig(&[T], TEXT)]),
    value("split", Function::Split, &[sig(&[TEXT, TEXT], LIST_TEXT)]),
    value(
        "to_number",
        Function::ToNumber,
        &[sig(&[TEXT], Shape::Optional(&NUMBER))],
    ),
    value(
        "header",
        Function::Header,
        &[sig(&[Shape::Record(HTTP_RESPONSE), TEXT], Shape::Optional(&TEXT))],
    ),
    value("date", Function::Date, &[date_sig(&[NUMBER, NUMBER, NUMBER], DATE)]),
    value(
        "parse_date",
        Function::ParseDate,
        &[date_sig(&[TEXT], OPTIONAL_DATE), date_sig(&[TEXT, TEXT], OPTIONAL_DATE)],
    ),
    value("format_date", Function::FormatDate, &[date_sig(&[DATE, TEXT], TEXT)]),
    value("add_days", Function::AddDays, &[date_sig(&[DATE, NUMBER], DATE)]),
    value("add_months", Function::AddMonths, &[date_sig(&[DATE, NUMBER], DATE)]),
    value("add_years", Function::AddYears, &[date_sig(&[DATE, NUMBER], DATE)]),
    value(
        "days_between",
        Function::DaysBetween,
        &[date_sig(&[DATE, DATE], NUMBER)],
    ),
    value(
        "months_between",
        Function::MonthsBetween,
        &[date_sig(&[DATE, DATE], NUMBER)],
    ),
    value(
        "years_between",
        Function::YearsBetween,
        &[date_sig(&[DATE, DATE], NUMBER)],
    ),
    value("weekday", Function::Weekday, &[date_sig(&[DATE], NUMBER)]),
    value("end_of_month", Function::EndOfMonth, &[date_sig(&[DATE], DATE)]),
    primitive(
        "group_by",
        &[ir_sig(&[LIST_T, Shape::Lambda(&[T], &U)], Shape::Map(&U, &LIST_T))],
    ),
    primitive(
        "to_map",
        &[ir_sig(&[LIST_T, Shape::MapLambda(&T, &U, &V)], Shape::Map(&U, &V))],
    ),
    primitive("map", &[ir_sig(&[LIST_T, Shape::Lambda(&[T], &U)], Shape::List(&U))]),
    primitive("filter", &[ir_sig(&[LIST_T, Shape::Lambda(&[T], &BOOLEAN)], LIST_T)]),
    primitive(
        "find",
        &[ir_sig(&[LIST_T, Shape::Lambda(&[T], &BOOLEAN)], Shape::Optional(&T))],
    ),
    primitive("reduce", &[ir_sig(&[LIST_T, U, Shape::Lambda(&[U, T], &U)], U)]),
    primitive(
        "sort_by",
        &[
            ir_sig(&[LIST_T, Shape::Lambda(&[T], &NUMBER), BOOLEAN], LIST_T),
            Signature {
                feature: Some(Feature::Dates),
                ..ir_sig(&[LIST_T, Shape::Lambda(&[T], &DATE), BOOLEAN], LIST_T)
            },
        ],
    ),
    primitive("all", &[ir_sig(&[LIST_T, Shape::Lambda(&[T], &BOOLEAN)], BOOLEAN)]),
    primitive("any", &[ir_sig(&[LIST_T, Shape::Lambda(&[T], &BOOLEAN)], BOOLEAN)]),
];

/// The rows `velme/0.6` adds to [`CATALOG`], its `encode_json` replacing the one there (R-BLT-42, R-BLT-48).
const API_JSON: &[Builtin] = &[
    value(
        "encode_json",
        Function::EncodeJson,
        &[sig(&[T], TEXT), sig(&[T, TEXT], TEXT)],
    ),
    value(
        "json_items",
        Function::JsonItems,
        &[sig(&[TEXT], Shape::Optional(&LIST_TEXT))],
    ),
    value(
        "json_field",
        Function::JsonField,
        &[sig(&[TEXT, TEXT], Shape::Optional(&TEXT))],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overload_availability_matches_catalog() {
        for builtin in CATALOG {
            assert!(builtin.signatures.iter().any(|s| s.in_ir) == builtin.in_ir);
            assert!(builtin.signatures.iter().any(|s| s.in_checks) == builtin.in_checks);
        }
    }

    #[test]
    fn names_are_unique() {
        for (i, b) in CATALOG.iter().enumerate() {
            assert!(
                CATALOG.iter().skip(i + 1).all(|other| other.name != b.name),
                "{}",
                b.name
            );
        }
    }
}
