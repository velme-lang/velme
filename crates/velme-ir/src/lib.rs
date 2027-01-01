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
    contract_names_types, declaration_document, declaration_hash, declarations, execution_id, extends_contract,
    normalized_condition, signature, signature_document, signature_documents, synthesis_key,
};
pub use json::pointer as json_pointer;
pub use json::{
    CanonicalError, MAX_JSON_DEPTH, ParseError, ReservedKeys, deserialize_json_value, from_json_str,
    from_json_str_within, to_canonical_string,
};
pub use lower::{Tables, body_type, calls, goal_tables, http_result_type, ir_type, placeholder, wired_goal};
pub use mapping::{
    Canonical, DecodeError, DecodeProblem, OutputTooBig, SHOWN_CHARS, SHOWN_ITEMS, SHOWN_TOTAL, decode_str,
    decode_value, display_value, display_value_with, encode_canonical, encode_json, encode_value, json_kind,
};
pub use node::{
    ArmCall, BinaryOperator, Bound, Call, CallNode, Domain, FOR_ITEM, ForEach, Gate, GateArm, GateForm, Goal,
    ItemShape, Lambda, Length, LiteralValue, LocalFn, MapLambda, Node, RecordField, RecordType, ReduceLambda,
    SignatureType, Type, UnaryOperator, signature_type,
};
pub use validate::{
    CheckScope, Inferred, Invalid, Origin, Request, Rewrite, Subject, Trusted, TrustedCondition, TrustedExpr,
    ValidCalls, ValidIr, infer_list_types, infer_types, validate, validate_calls, validate_condition,
    validate_detailed,
};

/// The IR version through velme/0.5 (`compiler/21` R-IR-22).
pub const IR_VERSION: &str = "0.4";

/// The JSON Schema of [`IR_VERSION`], generated from the Rust types (R-IR-20). The committed copy is
/// `crates/velme-ir/schema/ir-0.4.json` (AC-IR-01).
pub fn schema() -> serde_json::Value {
    schemars::schema_for!(Goal).to_value()
}

/// The IR compatibility unit introduced by velme/0.6 (R-IR-40).
pub const API_IR_VERSION: &str = "0.5";

/// The two compatibility units selected together for one goal (R-IR-40).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Versions {
    /// IR version for validation and storage.
    pub ir: &'static str,
    /// Catalog version, independent of permission to perform effects.
    pub builtins: &'static str,
}

impl Versions {
    /// Whether R-BLT-41, 42 and 48 apply to this expression.
    pub fn api_json(self) -> bool {
        self.ir == API_IR_VERSION && self.builtins == velme_builtins::API_BUILTINS_VERSION
    }

    /// Whether outbound names resolve at stage 3. Stage 5 checks the goal's effects separately.
    pub fn has_send_operations(self) -> bool {
        matches!(
            self.builtins,
            velme_builtins::SEND_BUILTINS_VERSION | velme_builtins::API_BUILTINS_VERSION
        )
    }

    /// A domain probe has no owning goal or transitive effects.
    pub fn for_domain_probe(program: &velme_sema::hir::Program) -> Self {
        Self::select(program.version(), &[])
    }

    /// Select by header and transitive effects, including for recorded goals (R-BLT-09).
    pub fn select(language: velme_sema::LanguageVersion, effects: &[String]) -> Self {
        use velme_sema::LanguageVersion;
        match language {
            LanguageVersion::V06 => Self {
                ir: API_IR_VERSION,
                builtins: velme_builtins::API_BUILTINS_VERSION,
            },
            LanguageVersion::V03 | LanguageVersion::V04 | LanguageVersion::V05 => Self {
                ir: IR_VERSION,
                builtins: if velme_sema::hir::allows_send(language, effects) {
                    velme_builtins::SEND_BUILTINS_VERSION
                } else {
                    velme_builtins::BUILTINS_VERSION
                },
            },
        }
    }
}

/// Generate the selected envelope and body definitions from the Rust types (R-IR-20).
pub fn schema_for(language: velme_sema::LanguageVersion) -> serde_json::Value {
    let versions = Versions::select(language, &[]);
    let mut doc = schema();
    if versions.ir == API_IR_VERSION {
        for (field, value) in [("ir_version", versions.ir), ("builtins_version", versions.builtins)] {
            if let Some(property) = doc
                .pointer_mut(&format!("/properties/{field}"))
                .and_then(serde_json::Value::as_object_mut)
            {
                property.insert("const".into(), value.into());
            }
        }
        // R-IR-43: IR 0.5 record fields allow an optional third element for an explicit JSON key.
        if let Some(record) = doc
            .pointer_mut("/$defs/RecordType")
            .and_then(serde_json::Value::as_object_mut)
        {
            record.insert(
                "description".into(),
                "A record type: its fields `[name, type]` or `[name, type, key]` in declaration order (R-IR-01, R-IR-43)."
                    .into(),
            );
            if let Some(fields) = record
                .get_mut("properties")
                .and_then(serde_json::Value::as_object_mut)
                .and_then(|p| p.get_mut("fields"))
                .and_then(serde_json::Value::as_object_mut)
            {
                fields.insert(
                    "description".into(),
                    "Fields `[name, type]` or `[name, type, key]`, in declaration order.".into(),
                );
                fields.insert(
                    "items".into(),
                    serde_json::json!({
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 3,
                        "prefixItems": [
                            {"type": "string"},
                            {"$ref": "#/$defs/SignatureType"},
                            {"type": "string"}
                        ]
                    }),
                );
            }
        }
    }
    doc
}
