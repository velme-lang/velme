//! Velme `ir` crate: see `compiler/20` §2 for its responsibility.
#![forbid(unsafe_code)]

mod fingerprint;
mod json;
pub mod limits;
mod lower;
mod mapping;
pub mod mutate;
mod node;
mod validate;

pub use fingerprint::{
    Declarations, Fingerprint, FingerprintError, Reachability, Synthesis, compatibility, contract_key,
    declaration_document, declaration_hash, declarations, execution_id, extends_contract, normalized_condition,
    signature, signature_document, signature_documents, synthesis_key,
};
pub use json::pointer as json_pointer;
pub use json::{CanonicalError, MAX_JSON_DEPTH, ParseError, from_json_str, from_json_str_within, to_canonical_string};
pub use lower::{Tables, body_type, calls, goal_tables, http_result_type, ir_type, placeholder, wired_goal};
pub use mapping::{
    Canonical, DecodeError, DecodeProblem, OutputTooBig, SHOWN_CHARS, SHOWN_ITEMS, SHOWN_TOTAL, decode_str,
    decode_value, display_value, display_value_with, encode_canonical, encode_value, json_kind,
};
pub use node::{
    ArmCall, BinaryOperator, Bound, Call, CallNode, Domain, FOR_ITEM, ForEach, Gate, GateArm, GateForm, Goal,
    ItemShape, Lambda, Length, LiteralValue, LocalFn, MapLambda, Node, RecordType, ReduceLambda, SignatureType, Type,
    UnaryOperator, signature_type,
};
pub use validate::{
    CheckScope, Inferred, Invalid, Origin, Request, Rewrite, Subject, Trusted, TrustedExpr, ValidCalls, ValidIr,
    infer_list_types, infer_types, validate, validate_calls, validate_condition, validate_detailed,
};

/// The IR version this crate reads and writes (`compiler/21` R-IR-22).
pub const IR_VERSION: &str = "0.4";

/// The JSON Schema of [`IR_VERSION`], generated from the Rust types (R-IR-20). The committed copy is
/// `crates/velme-ir/schema/ir-0.4.json` (AC-IR-01).
pub fn schema() -> serde_json::Value {
    schemars::schema_for!(Goal).to_value()
}
