//! Velme built-ins: the catalog of built-in functions, defined once as data (`language/14` R-BLT-01), their pure
//! Rust implementations over the value model (`Number`, D-36), and the budget caps every layer checks against (D-77).
#![forbid(unsafe_code)]

pub mod effect;
pub mod execution;
mod function;
pub mod limits;
pub mod memory;
mod number;
mod value;

pub use function::{Error, Function, Output, TEXT_BLOCK_BYTES, equals, range_length, sort_by_fuel, sort_order};
pub use number::Number;
pub use value::{List, Record, Value};

/// The catalog's version, recorded in every artifact manifest and synthesis cache key (R-BLT-09).
pub const BUILTINS_VERSION: &str = "0.3";

/// The capability names accepted by `effects` (`language/12` R-GOAL-24).
pub const CAPABILITIES: &[&str] = &["clock", "random", "read", "fetch", "write"];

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

/// The effect operation catalog (`language/14` §6).
pub const EFFECT_OPERATIONS: &[EffectOperation] = &[
    EffectOperation {
        name: "now_ms",
        capability: "clock",
        signature: sig(&[], NUMBER),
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

/// A type in a built-in's signature. `T` and `U` stand for any type, the same one wherever they repeat in one
/// signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// `Number`
    Number,
    /// `Text`
    Text,
    /// `Boolean`
    Boolean,
    /// `T`
    T,
    /// `U`
    U,
    /// `List<…>`
    List(&'static Shape),
    /// `…?`
    Optional(&'static Shape),
    /// A lambda `(…) -> …`, taken only by the collection primitives (§4).
    Lambda(&'static [Shape], &'static Shape),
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

impl Builtin {
    /// The built-in called `name`, if there is one.
    pub fn find(name: &str) -> Option<&'static Builtin> {
        CATALOG.iter().find(|b| b.name == name)
    }
}

const NUMBER: Shape = Shape::Number;
const TEXT: Shape = Shape::Text;
const BOOLEAN: Shape = Shape::Boolean;
const T: Shape = Shape::T;
const U: Shape = Shape::U;
const LIST_T: Shape = Shape::List(&T);
const LIST_NUMBER: Shape = Shape::List(&NUMBER);
/// The prelude record `fetch` returns (`language/11` R-TYP-34).
pub const HTTP_RESPONSE: &str = "HttpResponse";
const LIST_TEXT: Shape = Shape::List(&TEXT);

const fn sig(params: &'static [Shape], output: Shape) -> Signature {
    Signature { params, output }
}

/// A value built-in (§2): callable from checks and IR.
const fn value(name: &'static str, function: Function, signatures: &'static [Signature]) -> Builtin {
    Builtin {
        name,
        signatures,
        in_checks: true,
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
        &[sig(&[LIST_T], NUMBER), sig(&[TEXT], NUMBER)],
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
        &[sig(&[LIST_NUMBER], Shape::Optional(&NUMBER))],
    ),
    value(
        "minimum",
        Function::Minimum,
        &[sig(&[LIST_NUMBER], Shape::Optional(&NUMBER))],
    ),
    value("sum", Function::Sum, &[sig(&[LIST_NUMBER], NUMBER)]),
    value("contains", Function::Contains, &[sig(&[LIST_T, T], BOOLEAN)]),
    value("abs", Function::Abs, &[sig(&[NUMBER], NUMBER)]),
    value("floor", Function::Floor, &[sig(&[NUMBER], NUMBER)]),
    value("ceil", Function::Ceil, &[sig(&[NUMBER], NUMBER)]),
    value("round", Function::Round, &[sig(&[NUMBER], NUMBER)]),
    value("clamp", Function::Clamp, &[sig(&[NUMBER, NUMBER, NUMBER], NUMBER)]),
    value("pow", Function::Pow, &[sig(&[NUMBER, NUMBER], NUMBER)]),
    value("concat", Function::Concat, &[sig(&[TEXT, TEXT], TEXT)]),
    value("to_text", Function::ToText, &[sig(&[NUMBER], TEXT)]),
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
    primitive("map", &[sig(&[LIST_T, Shape::Lambda(&[T], &U)], Shape::List(&U))]),
    primitive("filter", &[sig(&[LIST_T, Shape::Lambda(&[T], &BOOLEAN)], LIST_T)]),
    primitive(
        "find",
        &[sig(&[LIST_T, Shape::Lambda(&[T], &BOOLEAN)], Shape::Optional(&T))],
    ),
    primitive("reduce", &[sig(&[LIST_T, U, Shape::Lambda(&[U, T], &U)], U)]),
    primitive(
        "sort_by",
        &[sig(&[LIST_T, Shape::Lambda(&[T], &NUMBER), BOOLEAN], LIST_T)],
    ),
    primitive("all", &[sig(&[LIST_T, Shape::Lambda(&[T], &BOOLEAN)], BOOLEAN)]),
    primitive("any", &[sig(&[LIST_T, Shape::Lambda(&[T], &BOOLEAN)], BOOLEAN)]),
];

#[cfg(test)]
mod tests {
    use super::*;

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
