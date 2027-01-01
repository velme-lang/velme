//! IR data types (`compiler/21` §2–4). Doc comments here are also the descriptions in the generated schema (R-IR-20).
//!
//! Names are strings, not resolved ids: an unknown input, local, record type or builtin must still parse, so the
//! validator can reject it by name with `VL0402` (R-IR-13, D-63). Likewise a `call` node parses anywhere an expression
//! may appear, so a synthesized one is rejected with `VL0402` rather than failing the schema (R-IR-02, AC-IR-02).

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use schemars::JsonSchema;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::API_IR_VERSION;

/// One IR goal: the envelope of `compiler/21` §2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Goal {
    /// IR version, `MAJOR.MINOR` (R-IR-22).
    pub ir_version: String,
    /// Version of the builtin catalog the `builtin` nodes are resolved against.
    pub builtins_version: String,
    /// Name of the goal this IR implements.
    pub goal: String,
    /// The goal's declared capabilities, sorted in byte order (R-IR-27).
    pub effects: Vec<String>,
    /// Every record type reachable from the goal, by name (R-IR-01).
    pub types: BTreeMap<String, RecordType>,
    /// Every domain type reachable from the goal, by name, filled by the compiler only (R-IR-24).
    pub domains: BTreeMap<String, Domain>,
    /// Goal inputs `[name, type]`, in declaration order.
    #[serde(deserialize_with = "signature_params")]
    #[schemars(with = "Vec<(String, SignatureType)>")]
    pub inputs: Vec<(String, Type)>,
    /// Declared output type.
    #[serde(deserialize_with = "signature_type")]
    #[schemars(with = "SignatureType")]
    pub output: Type,
    /// Child goal calls, in source order; compiler-produced only, omitted in synthesized IR (R-IR-02, R-IR-09).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<CallNode>,
    /// The one expression computing the output (R-IR-03).
    pub body: Node,
}

// Read pairs with serde's tuple visitor for the exact IR 0.4 errors and positions.
mod ir04 {
    use serde::Deserialize;

    use super::{RecordField, Type, signature_params};

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct RecordType {
        #[serde(deserialize_with = "signature_params")]
        fields: Vec<(String, Type)>,
    }

    impl From<RecordType> for super::RecordType {
        fn from(wire: RecordType) -> Self {
            Self::new(
                wire.fields
                    .into_iter()
                    .map(|(name, ty)| RecordField::new(name, ty))
                    .collect(),
            )
        }
    }
}

struct SignatureParams(Vec<(String, Type)>);

impl<'de> Deserialize<'de> for SignatureParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        signature_params(deserializer).map(Self)
    }
}

struct SignatureTypeField(Type);

impl<'de> Deserialize<'de> for SignatureTypeField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        signature_type(deserializer).map(Self)
    }
}

impl<'de> Deserialize<'de> for Goal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(field_identifier, rename_all = "snake_case")]
        enum Field {
            IrVersion,
            BuiltinsVersion,
            Goal,
            Effects,
            Types,
            Domains,
            Inputs,
            Output,
            Calls,
            Body,
        }

        const FIELDS: &[&str] = &[
            "ir_version",
            "builtins_version",
            "goal",
            "effects",
            "types",
            "domains",
            "inputs",
            "output",
            "calls",
            "body",
        ];

        struct GoalVisitor;

        impl<'de> Visitor<'de> for GoalVisitor {
            type Value = Goal;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("struct Goal")
            }

            // The array form serde derives for a struct, as it has always read.
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Goal, A::Error> {
                macro_rules! required {
                    ($index:literal, $ty:ty) => {
                        seq.next_element::<$ty>()?
                            .ok_or_else(|| de::Error::invalid_length($index, &"struct Goal with 10 elements"))?
                    };
                }
                Ok(Goal {
                    ir_version: required!(0, String),
                    builtins_version: required!(1, String),
                    goal: required!(2, String),
                    effects: required!(3, Vec<String>),
                    types: required!(4, BTreeMap<String, ir04::RecordType>)
                        .into_iter()
                        .map(|(k, v)| (k, v.into()))
                        .collect(),
                    domains: required!(5, BTreeMap<String, Domain>),
                    inputs: required!(6, SignatureParams).0,
                    output: required!(7, SignatureTypeField).0,
                    calls: seq.next_element()?.unwrap_or_default(),
                    body: required!(9, Node),
                })
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Goal, A::Error> {
                let mut ir_version: Option<String> = None;
                let mut builtins_version: Option<String> = None;
                let mut goal: Option<String> = None;
                let mut effects: Option<Vec<String>> = None;
                let mut types: Option<BTreeMap<String, RecordType>> = None;
                let mut domains: Option<BTreeMap<String, Domain>> = None;
                let mut inputs: Option<Vec<(String, Type)>> = None;
                let mut output: Option<Type> = None;
                let mut calls: Option<Vec<CallNode>> = None;
                let mut body: Option<Node> = None;

                while let Some(key) = map.next_key::<Field>()? {
                    match key {
                        Field::IrVersion => {
                            if ir_version.is_some() {
                                return Err(de::Error::duplicate_field("ir_version"));
                            }
                            ir_version = Some(map.next_value()?);
                        }
                        Field::BuiltinsVersion => {
                            if builtins_version.is_some() {
                                return Err(de::Error::duplicate_field("builtins_version"));
                            }
                            builtins_version = Some(map.next_value()?);
                        }
                        Field::Goal => {
                            if goal.is_some() {
                                return Err(de::Error::duplicate_field("goal"));
                            }
                            goal = Some(map.next_value()?);
                        }
                        Field::Effects => {
                            if effects.is_some() {
                                return Err(de::Error::duplicate_field("effects"));
                            }
                            effects = Some(map.next_value()?);
                        }
                        Field::Types => {
                            if types.is_some() {
                                return Err(de::Error::duplicate_field("types"));
                            }
                            // Canonical JSON sorts `ir_version` before `types`, so IR 0.4 artifacts use the exact
                            // 2-tuple deserializer here as well.
                            if ir_version.as_deref().is_some_and(|v| v != API_IR_VERSION) {
                                let raw: BTreeMap<String, ir04::RecordType> = map.next_value()?;
                                types = Some(raw.into_iter().map(|(k, v)| (k, v.into())).collect());
                            } else {
                                types = Some(map.next_value()?);
                            }
                        }
                        Field::Domains => {
                            if domains.is_some() {
                                return Err(de::Error::duplicate_field("domains"));
                            }
                            domains = Some(map.next_value()?);
                        }
                        Field::Inputs => {
                            if inputs.is_some() {
                                return Err(de::Error::duplicate_field("inputs"));
                            }
                            inputs = Some(map.next_value::<SignatureParams>()?.0);
                        }
                        Field::Output => {
                            if output.is_some() {
                                return Err(de::Error::duplicate_field("output"));
                            }
                            output = Some(map.next_value::<SignatureTypeField>()?.0);
                        }
                        Field::Calls => {
                            if calls.is_some() {
                                return Err(de::Error::duplicate_field("calls"));
                            }
                            calls = Some(map.next_value()?);
                        }
                        Field::Body => {
                            if body.is_some() {
                                return Err(de::Error::duplicate_field("body"));
                            }
                            body = Some(map.next_value()?);
                        }
                    }
                }

                let ir_version = ir_version.ok_or_else(|| de::Error::missing_field("ir_version"))?;
                let builtins_version = builtins_version.ok_or_else(|| de::Error::missing_field("builtins_version"))?;
                let goal = goal.ok_or_else(|| de::Error::missing_field("goal"))?;
                let effects = effects.ok_or_else(|| de::Error::missing_field("effects"))?;
                let types = types.ok_or_else(|| de::Error::missing_field("types"))?;
                let domains = domains.ok_or_else(|| de::Error::missing_field("domains"))?;
                let inputs = inputs.ok_or_else(|| de::Error::missing_field("inputs"))?;
                let output = output.ok_or_else(|| de::Error::missing_field("output"))?;
                let calls = calls.unwrap_or_default();
                let body = body.ok_or_else(|| de::Error::missing_field("body"))?;

                if ir_version != API_IR_VERSION
                    && types
                        .values()
                        .any(|record| record.fields.iter().any(|field| field.json_key.is_some()))
                {
                    return Err(de::Error::custom(format!(
                        "explicit field JSON keys require IR `{API_IR_VERSION}`"
                    )));
                }
                Ok(Goal {
                    ir_version,
                    builtins_version,
                    goal,
                    effects,
                    types,
                    domains,
                    inputs,
                    output,
                    calls,
                    body,
                })
            }
        }

        deserializer.deserialize_struct("Goal", FIELDS, GoalVisitor)
    }
}

/// One field of a [`RecordType`]: `[name, type]` or, in IR 0.5 with an explicit JSON key, `[name, type, key]`
/// (R-IR-43).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordField {
    /// The Velme field name.
    pub name: String,
    /// The field's signature type.
    pub ty: Type,
    /// Explicit JSON key, serialized as a third tuple item whenever declared (R-IR-43).
    pub json_key: Option<String>,
}

impl RecordField {
    /// A field with no explicit JSON key.
    pub fn new(name: String, ty: Type) -> Self {
        Self {
            name,
            ty,
            json_key: None,
        }
    }

    /// The JSON object key used on the wire (R-SYN-30, R-IR-43).
    pub fn effective_json_key(&self) -> &str {
        self.json_key.as_deref().unwrap_or(&self.name)
    }
}

impl Serialize for RecordField {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = if self.json_key.is_some() { 3 } else { 2 };
        let mut seq = serializer.serialize_seq(Some(len))?;
        seq.serialize_element(&self.name)?;
        seq.serialize_element(&self.ty)?;
        if let Some(key) = &self.json_key {
            seq.serialize_element(key)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for RecordField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FieldVisitor;

        impl<'de> Visitor<'de> for FieldVisitor {
            type Value = RecordField;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a field `[name, type]` or `[name, type, key]`")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<RecordField, A::Error> {
                let name: String = seq.next_element()?.ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let ty: SignatureType = seq.next_element()?.ok_or_else(|| de::Error::invalid_length(1, &self))?;
                let json_key: Option<String> = seq.next_element()?;
                if seq.next_element::<de::IgnoredAny>()?.is_some() {
                    return Err(de::Error::invalid_length(4, &self));
                }
                Ok(RecordField {
                    name,
                    ty: ty.into(),
                    json_key,
                })
            }
        }

        deserializer.deserialize_seq(FieldVisitor)
    }
}

/// Shared per-record-type cache of effective JSON keys, built once and cloned by every value of that type.
#[derive(Debug, Default)]
struct CachedKeys(OnceLock<Option<Arc<[String]>>>);

impl Clone for CachedKeys {
    fn clone(&self) -> Self {
        let next = OnceLock::new();
        if let Some(keys) = self.0.get() {
            let _ = next.set(keys.clone());
        }
        Self(next)
    }
}

impl PartialEq for CachedKeys {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for CachedKeys {}

/// A record type: its fields `[name, type]` in declaration order (R-IR-01).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordType {
    /// Fields `[name, type]`, in declaration order.
    #[schemars(with = "Vec<(String, SignatureType)>")]
    pub fields: Vec<RecordField>,
    #[serde(skip)]
    #[schemars(skip)]
    cached_keys: CachedKeys,
}

impl RecordType {
    /// Constructs a record type from its fields.
    pub fn new(fields: Vec<RecordField>) -> Self {
        Self {
            fields,
            cached_keys: CachedKeys::default(),
        }
    }

    /// Effective JSON keys in declaration order when at least one differs from its Velme field name, built once and
    /// shared across every constructed record value of this type.
    pub fn json_keys(&self) -> Option<Arc<[String]>> {
        self.cached_keys
            .0
            .get_or_init(|| {
                self.fields.iter().any(|f| f.effective_json_key() != f.name).then(|| {
                    self.fields
                        .iter()
                        .map(|f| f.effective_json_key().to_owned())
                        .collect::<Vec<_>>()
                        .into()
                })
            })
            .clone()
    }
}

/// A domain type's entry in `domains` (`compiler/21` R-IR-24): its base and the simple constraints extracted from its
/// declaration. Residual conditions have no field: `velme-check` evaluates them from HIR (R-CHK-15). Number entries
/// allow `lower`, `upper` and `whole`, Text entries `members` or `length`, and a record entry only `base`.
// Its schema is one of those shapes, as `Deserialize` checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[schemars(with = "DomainSchema")]
pub struct Domain {
    /// `Number`, `Text`, or the domain's own underlying record in `types`.
    pub base: Type,
    /// The lower bound of a Number domain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower: Option<Bound>,
    /// The upper bound of a Number domain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper: Option<Bound>,
    /// `true` when a Number domain holds whole numbers only; absent otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
    /// The closed set of a Text domain, in declaration order: nonempty and duplicate-free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub members: Option<Vec<String>>,
    /// The length bounds of a Text domain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<Length>,
}

/// The schema of a [`Domain`] entry (R-IR-24): exactly one of a Number, a closed Text set, a Text length and a record
/// shape, each closed, so an entry Velme would reject as malformed fails the schema too.
#[allow(dead_code)] // Schema only.
struct DomainSchema;

impl JsonSchema for DomainSchema {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Domain".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "oneOf": [
                generator.subschema_for::<NumberDomain>(),
                generator.subschema_for::<TextSetDomain>(),
                generator.subschema_for::<TextLengthDomain>(),
                generator.subschema_for::<RecordDomain>(),
            ]
        })
    }
}

/// A Number domain: its bounds and `whole`, each absent when unconstrained.
#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // Schema only.
struct NumberDomain {
    /// `{"t": "Number"}`.
    #[schemars(schema_with = "number_base")]
    base: (),
    /// The lower bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Bound")]
    lower: Option<Bound>,
    /// The upper bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Bound")]
    upper: Option<Bound>,
    /// Present only when the domain holds whole numbers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Whole")]
    whole: Option<Whole>,
}

/// A closed Text set.
#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // Schema only.
struct TextSetDomain {
    /// `{"t": "Text"}`.
    #[schemars(schema_with = "text_base")]
    base: (),
    /// The members, in declaration order: nonempty and duplicate-free.
    #[schemars(length(min = 1), extend("uniqueItems" = true))]
    members: Vec<String>,
}

/// A Text domain with length bounds, or with a residual condition only.
#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // Schema only.
struct TextLengthDomain {
    /// `{"t": "Text"}`.
    #[schemars(schema_with = "text_base")]
    base: (),
    /// The length bounds, absent when unconstrained.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Length")]
    length: Option<Length>,
}

/// A record domain: only its base, the domain's own underlying record in `types`.
#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // Schema only.
struct RecordDomain {
    /// `{"t": "Record", "name": …}`.
    #[schemars(schema_with = "record_base")]
    base: (),
}

fn number_base(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    scalar_base("Number")
}

fn text_base(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    scalar_base("Text")
}

fn scalar_base(t: &str) -> schemars::Schema {
    schemars::json_schema!({
        "type": "object",
        "properties": {"t": {"const": t}},
        "required": ["t"],
        "additionalProperties": false
    })
}

fn record_base(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "object",
        "properties": {"t": {"const": "Record"}, "name": {"type": "string"}},
        "required": ["t", "name"],
        "additionalProperties": false
    })
}

/// `whole` is only ever `true` (R-IR-24).
#[derive(JsonSchema)]
#[schemars(extend("const" = true))]
#[allow(dead_code)] // Schema only.
struct Whole(bool);

/// One end of an interval: an exact Number and whether it is included (R-IR-24).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bound {
    /// The bound's exact value.
    #[schemars(schema_with = "number_schema")]
    pub value: serde_json::Number,
    /// `>=` / `<=` rather than `>` / `<`.
    pub inclusive: bool,
}

fn number_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type": "number"})
}

/// The length bounds of a Text domain, in Unicode scalar values: at least one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("minProperties" = 1))]
pub struct Length {
    /// The least length.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    #[schemars(with = "Bound")]
    pub lower: Option<Bound>,
    /// The greatest length.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    #[schemars(with = "Bound")]
    pub upper: Option<Bound>,
}

/// An optional member that, when present, holds a value: an omitted constraint is no constraint, and `null` is not
/// one of its spellings (R-IR-24).
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// The wire form of [`Domain`], whose shape [`Domain`]'s `Deserialize` checks (R-IR-24): a malformed entry is a schema
/// error (`VL0401`), as an unknown field is.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DomainWire {
    base: Type,
    #[serde(default, deserialize_with = "present")]
    lower: Option<Bound>,
    #[serde(default, deserialize_with = "present")]
    upper: Option<Bound>,
    #[serde(default, deserialize_with = "present")]
    whole: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    members: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    length: Option<Length>,
}

impl<'de> Deserialize<'de> for Domain {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let wire = DomainWire::deserialize(deserializer)?;
        let numeric = wire.lower.is_some() || wire.upper.is_some() || wire.whole.is_some();
        let textual = wire.members.is_some() || wire.length.is_some();
        let fault = match &wire.base {
            Type::Number {} if textual => Some("a Number domain has no `members` or `length`"),
            Type::Text {} if numeric => Some("a Text domain has no `lower`, `upper` or `whole`"),
            Type::Text {} if wire.members.is_some() && wire.length.is_some() => {
                Some("a Text domain has `members` or `length`, not both")
            }
            Type::Record { .. } if numeric || textual => Some("a record domain has only `base`"),
            Type::Number {} | Type::Text {} | Type::Record { .. } => None,
            _ => Some("a domain's base is `Number`, `Text` or a record"),
        };
        let fault = fault
            .or_else(|| (wire.whole == Some(false)).then_some("`whole` is `true` when present"))
            .or_else(|| {
                let length = wire.length.as_ref()?;
                (length.lower.is_none() && length.upper.is_none()).then_some("`length` has a bound")
            })
            .or_else(|| {
                let members = wire.members.as_deref()?;
                let unique: std::collections::BTreeSet<&String> = members.iter().collect();
                (members.is_empty() || unique.len() != members.len())
                    .then_some("`members` is nonempty and has no duplicates")
            })
            .or_else(|| {
                let length = wire.length.as_ref();
                let lengths = length.into_iter().flat_map(|l| [&l.lower, &l.upper]);
                [&wire.lower, &wire.upper]
                    .into_iter()
                    .chain(lengths)
                    .flatten()
                    .any(|b| velme_builtins::Number::parse(b.value.as_str()).is_none())
                    .then_some("a bound is a number Velme reads exactly")
            });
        if let Some(fault) = fault {
            return Err(D::Error::custom(format!("invalid domain entry: {fault}")));
        }
        Ok(Domain {
            base: wire.base,
            lower: wire.lower,
            upper: wire.upper,
            whole: wire.whole.unwrap_or(false),
            members: wire.members,
            length: wire.length,
        })
    }
}

/// A value type (`compiler/21` §2.1).
// The scalar variants are empty struct variants because serde's `deny_unknown_fields` does not reach unit variants of
// an internally tagged enum: `{"t":"Number","x":1}` would otherwise parse.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(tag = "t", deny_unknown_fields)]
pub enum Type {
    /// Exact decimal number.
    Number {},
    /// A calendar day; a literal's value is "YYYY-MM-DD".
    Date {},
    /// Text.
    Text {},
    /// `true` or `false`.
    Boolean {},
    /// The type of `nothing`.
    Nothing {},
    /// `T?`: a value of `of`, or nothing.
    Optional {
        /// The present type; never itself optional, since `T??` is `T?` (§2.1).
        #[serde(deserialize_with = "flat_optional::deserialize")]
        #[schemars(with = "Type")]
        of: Box<Type>,
    },
    /// `List<T>`.
    List {
        /// The element type.
        of: Box<Type>,
    },
    /// A record type named in the goal's `types`.
    Record {
        /// The record type's name.
        name: String,
    },
    /// An insertion-ordered map, available in body annotations.
    Map {
        /// The map's key type.
        key: Box<Type>,
        /// The map's value type.
        value: Box<Type>,
    },
    /// One key and value from a map, available in body annotations.
    Entry {
        /// The entry's key type.
        key: Box<Type>,
        /// The entry's value type.
        value: Box<Type>,
    },
    /// A domain type named in the goal's `domains`; compiler-owned, never in a body (R-IR-24, R-IR-25).
    Domain {
        /// The domain type's name.
        name: String,
    },
}

// One map serializer keeps the recursive frame small even for the deepest legal type (R-IR-18).
impl Serialize for Type {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let (tag, fields) = match self {
            Self::Number {} => ("Number", 1),
            Self::Date {} => ("Date", 1),
            Self::Text {} => ("Text", 1),
            Self::Boolean {} => ("Boolean", 1),
            Self::Nothing {} => ("Nothing", 1),
            Self::Optional { .. } => ("Optional", 2),
            Self::List { .. } => ("List", 2),
            Self::Record { .. } => ("Record", 2),
            Self::Domain { .. } => ("Domain", 2),
            Self::Map { .. } => ("Map", 3),
            Self::Entry { .. } => ("Entry", 3),
        };
        let mut map = serializer.serialize_map(Some(fields))?;
        map.serialize_entry("t", tag)?;
        match self {
            Self::Optional { of } => {
                let mut of = of.as_ref();
                while let Self::Optional { of: inner } = of {
                    of = inner;
                }
                map.serialize_entry("of", of)?;
            }
            Self::List { of } => map.serialize_entry("of", of)?,
            Self::Record { name } | Self::Domain { name } => map.serialize_entry("name", name)?,
            Self::Map { key, value } | Self::Entry { key, value } => {
                map.serialize_entry("key", key)?;
                map.serialize_entry("value", value)?;
            }
            _ => {}
        }
        map.end()
    }
}

/// A signature type: domains are allowed, but Map and Entry are excluded recursively (R-IR-33).
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "t", deny_unknown_fields)]
pub enum SignatureType {
    /// Exact decimal number.
    Number {},
    /// A calendar day; a literal's value is "YYYY-MM-DD".
    Date {},
    /// Text.
    Text {},
    /// `true` or `false`.
    Boolean {},
    /// The type of `nothing`.
    Nothing {},
    /// `T?`: a value of `of`, or nothing.
    Optional {
        /// The present type; never itself optional, since `T??` is `T?` (§2.1).
        of: Box<SignatureType>,
    },
    /// `List<T>`.
    List {
        /// The element type.
        of: Box<SignatureType>,
    },
    /// A named domain.
    Domain {
        /// The domain type's name.
        name: String,
    },
    /// A record type named in the goal's `types`.
    Record {
        /// The record type's name.
        name: String,
    },
}

impl From<SignatureType> for Type {
    fn from(ty: SignatureType) -> Type {
        match ty {
            SignatureType::Number {} => Type::Number {},
            SignatureType::Date {} => Type::Date {},
            SignatureType::Text {} => Type::Text {},
            SignatureType::Boolean {} => Type::Boolean {},
            SignatureType::Nothing {} => Type::Nothing {},
            // `T??` is `T?` (§2.1), as `flat_optional` reads it.
            SignatureType::Optional { of } => match Type::from(*of) {
                Type::Optional { of } => Type::Optional { of },
                of => Type::Optional { of: Box::new(of) },
            },
            SignatureType::List { of } => Type::List {
                of: Box::new(Type::from(*of)),
            },
            SignatureType::Record { name } => Type::Record { name },
            SignatureType::Domain { name } => Type::Domain { name },
        }
    }
}

/// Reads a signature annotation, excluding Map and Entry recursively (R-IR-33).
pub fn signature_type<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Type, D::Error> {
    SignatureType::deserialize(deserializer).map(Type::from)
}

fn signature_params<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<(String, Type)>, D::Error> {
    let params: Vec<(String, SignatureType)> = Vec::deserialize(deserializer)?;
    Ok(params.into_iter().map(|(name, ty)| (name, ty.into())).collect())
}

/// A literal or decode annotation: Domain, Map and Entry are excluded recursively (R-IR-25, R-IR-33).
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "t", deny_unknown_fields)]
enum LiteralType {
    /// Exact decimal number.
    Number {},
    /// A calendar day; a literal's value is "YYYY-MM-DD".
    Date {},
    /// Text.
    Text {},
    /// `true` or `false`.
    Boolean {},
    /// The type of `nothing`.
    Nothing {},
    /// `T?`: a value of `of`, or nothing.
    Optional {
        /// The present type; never itself optional, since `T??` is `T?` (§2.1).
        of: Box<LiteralType>,
    },
    /// `List<T>`.
    List {
        /// The element type.
        of: Box<LiteralType>,
    },
    /// A record type named in the goal's `types`.
    Record {
        /// The record type's name.
        name: String,
    },
}

impl From<LiteralType> for Type {
    fn from(ty: LiteralType) -> Type {
        match ty {
            LiteralType::Number {} => Type::Number {},
            LiteralType::Date {} => Type::Date {},
            LiteralType::Text {} => Type::Text {},
            LiteralType::Boolean {} => Type::Boolean {},
            LiteralType::Nothing {} => Type::Nothing {},
            // `T??` is `T?` (§2.1), as `flat_optional` reads it.
            LiteralType::Optional { of } => match Type::from(*of) {
                Type::Optional { of } => Type::Optional { of },
                of => Type::Optional { of: Box::new(of) },
            },
            LiteralType::List { of } => Type::List {
                of: Box::new(Type::from(*of)),
            },
            LiteralType::Record { name } => Type::Record { name },
        }
    }
}

/// Reads a body annotation: a [`Type`] with no Domain (R-IR-25).
fn literal_type<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Type, D::Error> {
    LiteralType::deserialize(deserializer).map(Type::from)
}

/// A body annotation type (`list.of`, local function types): a [`Type`] with no Domain anywhere in it (R-IR-25). The
/// schema's body definitions use it, and a Domain there fails the schema (`VL0401`).
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "t", deny_unknown_fields)]
enum BodyType {
    /// Exact decimal number.
    Number {},
    /// A calendar day; a literal's value is "YYYY-MM-DD".
    Date {},
    /// Text.
    Text {},
    /// `true` or `false`.
    Boolean {},
    /// The type of `nothing`.
    Nothing {},
    /// `T?`: a value of `of`, or nothing.
    Optional {
        /// The present type; never itself optional, since `T??` is `T?` (§2.1).
        of: Box<BodyType>,
    },
    /// `List<T>`.
    List {
        /// The element type.
        of: Box<BodyType>,
    },
    /// An insertion-ordered map.
    Map { key: Box<BodyType>, value: Box<BodyType> },
    /// One map entry.
    Entry { key: Box<BodyType>, value: Box<BodyType> },
    /// A record type named in the goal's `types`.
    Record {
        /// The record type's name.
        name: String,
    },
}

impl From<BodyType> for Type {
    fn from(ty: BodyType) -> Type {
        match ty {
            BodyType::Number {} => Type::Number {},
            BodyType::Date {} => Type::Date {},
            BodyType::Text {} => Type::Text {},
            BodyType::Boolean {} => Type::Boolean {},
            BodyType::Nothing {} => Type::Nothing {},
            // `T??` is `T?` (§2.1), as `flat_optional` reads it.
            BodyType::Optional { of } => match Type::from(*of) {
                Type::Optional { of } => Type::Optional { of },
                of => Type::Optional { of: Box::new(of) },
            },
            BodyType::List { of } => Type::List {
                of: Box::new(Type::from(*of)),
            },
            BodyType::Record { name } => Type::Record { name },
            BodyType::Map { key, value } => Type::Map {
                key: Box::new((*key).into()),
                value: Box::new((*value).into()),
            },
            BodyType::Entry { key, value } => Type::Entry {
                key: Box::new((*key).into()),
                value: Box::new((*value).into()),
            },
        }
    }
}

/// Reads a body annotation: a [`Type`] with no Domain (R-IR-25).
fn body_type<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Type, D::Error> {
    BodyType::deserialize(deserializer).map(Type::from)
}

/// `Optional(Optional(T))` is `Optional(T)` (§2.1), both read and written, so both spellings hash alike (D-21).
mod flat_optional {
    use serde::{Deserialize, Deserializer};

    use super::Type;

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Box<Type>, D::Error> {
        // The inner `Optional` was flattened by this same function, so one level is all that can remain.
        Ok(match Type::deserialize(deserializer)? {
            Type::Optional { of } => of,
            of => Box::new(of),
        })
    }
}

/// An expression node, tagged by `kind` (`compiler/21` §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Node {
    /// A constant; `value` is JSON decoded as `type` (D-23).
    Literal {
        /// The literal's type, never a Domain (R-IR-25).
        #[serde(rename = "type", deserialize_with = "literal_type")]
        #[schemars(with = "LiteralType")]
        ty: Type,
        /// The value as JSON.
        #[schemars(with = "serde_json::Value")]
        value: LiteralValue,
    },
    /// A goal input.
    Input {
        /// The input's name.
        name: String,
    },
    /// A call binding, `let` name, lambda parameter or function parameter in scope.
    Local {
        /// The local's name.
        name: String,
    },
    /// A record value with exactly the declared fields.
    Record {
        /// The record type's name.
        #[serde(rename = "type")]
        ty: String,
        /// One expression per field, by field name.
        fields: BTreeMap<String, Node>,
    },
    /// A list value; each item is assignable to `of`.
    List {
        /// The element type, never a Domain (R-IR-25).
        #[serde(deserialize_with = "body_type")]
        #[schemars(with = "BodyType")]
        of: Type,
        /// The items, in order.
        items: Vec<Node>,
    },
    /// Reads `field` of a (non-optional) record, or `key`/`value` of an Entry.
    #[serde(rename = "field")]
    FieldGet {
        /// The record expression.
        of: Box<Node>,
        /// The field name.
        field: String,
    },
    /// A binary operator; `and`/`or` short-circuit.
    #[serde(rename = "binary")]
    BinaryOp {
        /// The operator.
        op: BinaryOperator,
        /// The left operand.
        left: Box<Node>,
        /// The right operand.
        right: Box<Node>,
    },
    /// A unary operator.
    #[serde(rename = "unary")]
    UnaryOp {
        /// The operator.
        op: UnaryOperator,
        /// The operand.
        arg: Box<Node>,
    },
    /// Sequential bindings `[name, expression]`, each visible to later ones and to `body`; no shadowing.
    Let {
        /// The bindings, in order.
        bind: Vec<(String, Node)>,
        /// The result expression.
        body: Box<Node>,
    },
    /// An expression conditional (R-IR-06).
    #[serde(rename = "if")]
    Condition {
        /// A `Boolean` condition.
        cond: Box<Node>,
        /// The value when `cond` is true.
        then: Box<Node>,
        /// The value when `cond` is false.
        #[serde(rename = "else")]
        otherwise: Box<Node>,
    },
    /// The present value of an optional `of`, else `default` (R-IR-05).
    #[serde(rename = "unwrap_or")]
    Narrow {
        /// An optional expression.
        of: Box<Node>,
        /// The value when `of` is nothing.
        default: Box<Node>,
    },
    /// Applies `fn` to every element.
    Map {
        /// The list.
        list: Box<Node>,
        /// The function.
        #[serde(rename = "fn")]
        func: Lambda,
        /// Whether the result's element type is optional, as the validator typed it; not part of the document.
        #[serde(skip)]
        #[schemars(skip)]
        items: ItemShape,
    },
    /// Groups elements by a computed key.
    GroupBy {
        /// The list to group.
        list: Box<Node>,
        /// Computes each key.
        #[serde(rename = "fn")]
        func: Lambda,
    },
    /// Builds a map from a key and value computed for each element.
    ToMap {
        /// The input list.
        list: Box<Node>,
        /// Computes each key and value.
        #[serde(rename = "fn")]
        func: MapLambda,
        /// Optionality of the validated result value type.
        #[serde(skip)]
        #[schemars(skip)]
        values: ItemShape,
    },
    /// An ordered map constructed from one or more pairs.
    MapLit {
        /// The key annotation.
        #[serde(deserialize_with = "body_type")]
        #[schemars(with = "BodyType")]
        key: Type,
        /// The value annotation.
        #[serde(deserialize_with = "body_type")]
        #[schemars(with = "BodyType")]
        value: Type,
        /// The entries in insertion order.
        #[serde(deserialize_with = "map_entries")]
        #[schemars(length(min = 1))]
        entries: Vec<(Node, Node)>,
        /// Optionality of the joined, validated value type.
        #[serde(skip)]
        #[schemars(skip)]
        values: ItemShape,
    },
    /// Keeps the elements for which `fn` is true.
    Filter {
        /// The list.
        list: Box<Node>,
        /// The `Boolean` predicate.
        #[serde(rename = "fn")]
        func: Lambda,
    },
    /// The first element for which `fn` is true, or nothing.
    Find {
        /// The list.
        list: Box<Node>,
        /// The `Boolean` predicate.
        #[serde(rename = "fn")]
        func: Lambda,
    },
    /// Folds the list from `init`, left to right.
    Reduce {
        /// The list.
        list: Box<Node>,
        /// The initial accumulator.
        init: Box<Node>,
        /// The step function.
        #[serde(rename = "fn")]
        func: ReduceLambda,
    },
    /// Stable sort by a `Number` key (R-IR-07, D-59).
    #[serde(rename = "sort_by")]
    Sort {
        /// The list.
        list: Box<Node>,
        /// The `Number` key.
        key: Lambda,
        /// Largest key first when true.
        descending: bool,
    },
    /// True when `fn` is true for every element; true for an empty list (D-58).
    All {
        /// The list.
        list: Box<Node>,
        /// The `Boolean` predicate.
        #[serde(rename = "fn")]
        func: Lambda,
    },
    /// True when `fn` is true for some element; false for an empty list (D-58).
    Any {
        /// The list.
        list: Box<Node>,
        /// The `Boolean` predicate.
        #[serde(rename = "fn")]
        func: Lambda,
    },
    /// A call to a builtin of the goal's `builtins_version` (`language/14`).
    Builtin {
        /// The builtin's name.
        name: String,
        /// Positional arguments.
        args: Vec<Node>,
    },
    /// One operation of `builtins_version`'s catalog (`language/14` §6), named by `op`, of a capability in the goal's
    /// `effects` (R-IR-28).
    Effect {
        /// The operation name.
        op: String,
        /// Positional arguments.
        args: Vec<Node>,
    },
    /// Local functions that may call themselves and each other, then `body`; only at the body's root; each
    /// `params` is `[[name, type], …]` (R-IR-31).
    #[serde(rename = "letfn")]
    LetFn {
        /// One or more functions (D-195).
        #[schemars(length(min = 1))]
        fns: Vec<LocalFn>,
        /// The result.
        body: Box<Node>,
    },
    /// Calls a function of the `letfn` group, one argument per parameter (R-IR-32).
    Apply {
        /// The function.
        #[serde(rename = "fn")]
        func: String,
        /// Positional arguments.
        args: Vec<Node>,
    },
    /// `decode_json`: the JSON in `text` read as `as`, or nothing (`language/14` R-BLT-13). Unknown object members are
    /// ignored; the result is `T?`.
    Decode {
        /// The `Text` holding the JSON.
        text: Box<Node>,
        /// What to decode: a body annotation type, not optional at the top level, already reachable (R-IR-01).
        #[serde(rename = "as", deserialize_with = "literal_type")]
        #[schemars(with = "LiteralType")]
        ty: Type,
    },
    /// A child goal call; valid only in `calls` (§4, D-5).
    Call(Call),
}

impl Node {
    /// The unreachable default for a present value (R-SYNTH-89): `at([], length([]))`.
    pub fn unreachable_default(of: Type) -> Self {
        let empty = Self::List { of, items: Vec::new() };
        Self::Builtin {
            name: "at".to_owned(),
            args: vec![
                empty.clone(),
                Self::Builtin {
                    name: "length".to_owned(),
                    args: vec![empty],
                },
            ],
        }
    }

    /// Whether this is exactly the unreachable default of R-SYNTH-89 (R-RUN-40, R-RUN-45).
    pub fn is_unreachable_default(&self) -> bool {
        matches!(self, Self::Builtin { name, args } if name == "at"
            && matches!(args.as_slice(), [first @ Self::List { items, .. }, Self::Builtin { name, args }]
                if items.is_empty() && name == "length" && args.as_slice() == std::slice::from_ref(first)))
    }

    /// This node and every node under it in pre-order: each node, then its children in field order, a `record`'s
    /// fields by name and a collection node's lambda body after its list (and `init`).
    pub fn preorder(&self) -> Vec<&Node> {
        let mut out = Vec::new();
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            out.push(node);
            let children: Vec<&Node> = match node {
                Node::Literal { .. } | Node::Input { .. } | Node::Local { .. } => Vec::new(),
                Node::Record { fields, .. } => fields.values().collect(),
                Node::MapLit { entries, .. } => entries.iter().flat_map(|(key, value)| [key, value]).collect(),
                Node::ToMap { list, func, .. } => vec![list, &func.key, &func.value],
                Node::List { items, .. } | Node::Builtin { args: items, .. } | Node::Effect { args: items, .. } => {
                    items.iter().collect()
                }
                Node::FieldGet { of, .. } => vec![of],
                Node::Decode { text, .. } => vec![text],
                Node::BinaryOp { left, right, .. } => vec![left, right],
                Node::UnaryOp { arg, .. } => vec![arg],
                Node::Let { bind, body } => bind.iter().map(|(_, v)| v).chain([&**body]).collect(),
                Node::Condition { cond, then, otherwise } => vec![cond, then, otherwise],
                Node::Narrow { of, default } => vec![of, default],
                Node::Map { list, func, .. }
                | Node::GroupBy { list, func }
                | Node::Filter { list, func }
                | Node::Find { list, func }
                | Node::All { list, func }
                | Node::Any { list, func }
                | Node::Sort { list, key: func, .. } => vec![list, &func.body],
                Node::Reduce { list, init, func } => vec![list, init, &func.body],
                Node::LetFn { fns, body } => fns.iter().map(|f| &f.body).chain([&**body]).collect(),
                Node::Apply { args, .. } => args.iter().collect(),
                Node::Call(call) => call.args.iter().collect(),
            };
            stack.extend(children.into_iter().rev());
        }
        out
    }

    /// The lambda body of a collection node, which runs once per element.
    pub fn lambda_body(&self) -> Option<&Node> {
        match self {
            Node::Map { func, .. }
            | Node::Filter { func, .. }
            | Node::Find { func, .. }
            | Node::All { func, .. }
            | Node::Any { func, .. }
            | Node::Sort { key: func, .. } => Some(&func.body),
            Node::Reduce { func, .. } => Some(&func.body),
            _ => None,
        }
    }

    /// The node's `kind` tag, for diagnostics; `kind_matches_the_serialized_tag` keeps it equal to the serde spelling.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Node::Literal { .. } => "literal",
            Node::Input { .. } => "input",
            Node::Local { .. } => "local",
            Node::Record { .. } => "record",
            Node::List { .. } => "list",
            Node::FieldGet { .. } => "field",
            Node::BinaryOp { .. } => "binary",
            Node::UnaryOp { .. } => "unary",
            Node::Let { .. } => "let",
            Node::Condition { .. } => "if",
            Node::Narrow { .. } => "unwrap_or",
            Node::Map { .. } => "map",
            Node::GroupBy { .. } => "group_by",
            Node::ToMap { .. } => "to_map",
            Node::MapLit { .. } => "map_lit",
            Node::Filter { .. } => "filter",
            Node::Find { .. } => "find",
            Node::Reduce { .. } => "reduce",
            Node::Sort { .. } => "sort_by",
            Node::All { .. } => "all",
            Node::Any { .. } => "any",
            Node::Builtin { .. } => "builtin",
            Node::Effect { .. } => "effect",
            Node::LetFn { .. } => "letfn",
            Node::Apply { .. } => "apply",
            Node::Decode { .. } => "decode",
            Node::Call(_) => "call",
        }
    }
}

/// A `literal` node's value: its JSON and, once the validator has decoded it (`compiler/21` §6 stage 4), the value it
/// stands for, which a back end reads instead of decoding the JSON on every evaluation (D-83). Only the JSON is read,
/// written and compared, so a decoded literal equals one never validated.
#[derive(Debug, Clone, Default)]
pub struct LiteralValue {
    json: serde_json::Value,
    decoded: OnceLock<velme_builtins::Value>,
}

impl LiteralValue {
    /// The value as JSON.
    pub fn json(&self) -> &serde_json::Value {
        &self.json
    }

    /// The value the validator decoded it to; `None` for a literal that hasn't passed the validator.
    pub fn decoded(&self) -> Option<&velme_builtins::Value> {
        self.decoded.get()
    }

    /// Records what the validator decoded the JSON to; a literal is decoded once, so a second value is ignored.
    pub(crate) fn set_decoded(&self, value: velme_builtins::Value) {
        let _ = self.decoded.set(value);
    }
}

impl From<serde_json::Value> for LiteralValue {
    fn from(json: serde_json::Value) -> Self {
        LiteralValue {
            json,
            decoded: OnceLock::new(),
        }
    }
}

impl PartialEq for LiteralValue {
    fn eq(&self, other: &Self) -> bool {
        self.json == other.json
    }
}

impl Eq for LiteralValue {}

impl Serialize for LiteralValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.json.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for LiteralValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::json::deserialize_json_value(deserializer).map(LiteralValue::from)
    }
}

/// Whether the item type of the list a node makes is optional, as the validator typed it (`compiler/21` §6): what a
/// back end needs to size the list (`runtime/30` §7.1) and the one thing about a `map` result it can't see in the
/// document. It is set once, when the node is validated, is no part of the document, and doesn't count in comparisons.
#[derive(Debug, Default)]
pub struct ItemShape(OnceLock<bool>);

impl ItemShape {
    /// Whether the items are optional; `None` for a node the validator hasn't typed.
    pub fn optional(&self) -> Option<bool> {
        self.0.get().copied()
    }

    /// Records the validator's typing; a node is typed once, so a second value is ignored.
    pub(crate) fn set(&self, optional: bool) {
        let _ = self.0.set(optional);
    }
}

impl Clone for ItemShape {
    fn clone(&self) -> Self {
        let shape = ItemShape::default();
        if let Some(optional) = self.0.get() {
            shape.set(*optional);
        }
        shape
    }
}

impl PartialEq for ItemShape {
    fn eq(&self, _: &ItemShape) -> bool {
        true
    }
}

impl Eq for ItemShape {}

/// The `fn` or `key` of a collection node; lambdas are not values (R-IR-04).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lambda {
    /// The element parameter.
    pub param: String,
    /// The body.
    pub body: Box<Node>,
}

/// The key and value expressions of a `to_map` node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapLambda {
    /// The element parameter.
    pub param: String,
    /// The key expression.
    pub key: Box<Node>,
    /// The value expression.
    pub value: Box<Node>,
}

fn map_entries<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<(Node, Node)>, D::Error> {
    let entries = Vec::<(Node, Node)>::deserialize(deserializer)?;
    if entries.is_empty() {
        return Err(serde::de::Error::custom("a map literal needs at least one pair"));
    }
    Ok(entries)
}

/// A function of a `letfn` group (R-IR-31), only ever applied (R-IR-32). Its types are never a Domain (R-IR-25).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalFn {
    /// Unique in the group.
    pub name: String,
    /// `[name, type]` each, in order.
    #[serde(deserialize_with = "body_params")]
    #[schemars(with = "Vec<(String, BodyType)>")]
    pub params: Vec<(String, Type)>,
    /// The result type.
    #[serde(deserialize_with = "body_type")]
    #[schemars(with = "BodyType")]
    pub output: Type,
    /// Reads the parameters with `local`.
    pub body: Node,
}

/// Reads `[name, type]` parameters whose types are body annotations (R-IR-25).
fn body_params<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<(String, Type)>, D::Error> {
    let params: Vec<(String, BodyType)> = Vec::deserialize(deserializer)?;
    Ok(params.into_iter().map(|(name, ty)| (name, Type::from(ty))).collect())
}

/// The `fn` of a `reduce` node (R-IR-04).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReduceLambda {
    /// The accumulator parameter.
    pub acc: String,
    /// The element parameter.
    pub param: String,
    /// The body, giving the next accumulator.
    pub body: Box<Node>,
}

/// A child goal call (`compiler/21` §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Call {
    /// The binding name the result is stored under.
    pub binding: String,
    /// The child goal's name.
    pub goal: String,
    /// The child's signature fingerprint (R-IR-09).
    pub goal_signature: String,
    /// Positional arguments: inputs and earlier bindings only (R-IR-09), and in a `for` call its item.
    pub args: Vec<Node>,
    /// For a `for` binding, the list it iterates and its item's name, always [`FOR_ITEM`] (R-IR-30): the child is called
    /// once per item, and the binding is the list of its outputs. Omitted otherwise; `null` is not one of its spellings.
    #[serde(
        rename = "for",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "ForEach")]
    pub each: Option<ForEach>,
}

/// The name the compiler stores every `for` item under (R-IR-30, D-194): `for` lines don't nest, and a source name can't
/// start with `#`, so renaming the source's item never changes `calls` or `contract_key`.
pub const FOR_ITEM: &str = "#item";

/// The `for` of a call (R-IR-30): `{"item": "#item", "list": <path>}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForEach {
    /// The item's name, which the call's `args` read as `{"kind": "local", "name": "#item"}`; the compiler always stores
    /// [`FOR_ITEM`], and stage 6 holds a candidate to it.
    pub item: String,
    /// The list: a path of type `List<T>` over the inputs and earlier bindings. In a `when` arm a list the condition
    /// narrows is stored as `unwrap_or(path, d)` like a narrowed argument (R-IR-29).
    pub list: Box<Node>,
}

/// An entry of a goal's `calls`: a call node, tagged `"kind": "call"` as in an expression (R-IR-09), or a gate block
/// at its source position (R-IR-29).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CallNode {
    /// The call.
    Call(Call),
    /// A `when` or `choose` block (`language/12` R-GOAL-27–28).
    Gate(Gate),
}

/// A call of a gate arm: a call node, tagged `"kind": "call"`; arms don't nest (R-IR-29).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArmCall {
    /// The call.
    Call(Call),
}

/// A `when`/`choose` block in `calls` (R-IR-29): its `when` arms in source order and its `otherwise` arm, every arm
/// binding the same names. Compiler-owned like the rest of `calls`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    /// `when` (one arm) or `choose` (the first arm whose condition holds).
    pub form: GateForm,
    /// The `when` arms, in source order: one for `when`, at least one for `choose`.
    #[schemars(length(min = 1))]
    pub arms: Vec<GateArm>,
    /// The `otherwise` arm's calls, omitted when the block has none; `null` is not one of its spellings.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    #[schemars(with = "Vec<ArmCall>", length(min = 1))]
    pub otherwise: Option<Vec<ArmCall>>,
}

/// One `when` arm of a gate block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateArm {
    /// The condition: a check expression over the inputs and earlier bindings, lowered by `language/13` R-CHK-11.
    pub cond: Node,
    /// The calls it selects, in source order: at least one.
    #[schemars(length(min = 1))]
    pub calls: Vec<ArmCall>,
}

/// Which form a gate block has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GateForm {
    /// `when c:` with an optional `otherwise:`.
    When,
    /// `choose:` with `when` arms.
    Choose,
}

impl GateForm {
    /// The word that opens the block.
    pub fn as_str(self) -> &'static str {
        match self {
            GateForm::When => "when",
            GateForm::Choose => "choose",
        }
    }
}

impl Gate {
    /// Each arm's calls, in source order, `otherwise` last.
    pub fn arm_calls(&self) -> impl Iterator<Item = &[ArmCall]> {
        self.arms
            .iter()
            .map(|arm| arm.calls.as_slice())
            .chain(self.otherwise.as_deref())
    }
}

impl ArmCall {
    /// The call.
    pub fn call(&self) -> &Call {
        let ArmCall::Call(call) = self;
        call
    }
}

impl CallNode {
    /// Its calls in source order: the call, or a gate's arms' in turn with `otherwise` last.
    pub fn calls(&self) -> impl Iterator<Item = &Call> {
        let (call, gate) = match self {
            CallNode::Call(call) => (Some(call), None),
            CallNode::Gate(gate) => (None, Some(gate)),
        };
        call.into_iter().chain(
            gate.into_iter()
                .flat_map(|g| g.arm_calls().flatten().map(ArmCall::call)),
        )
    }

    /// The names it binds: the call's, or a gate's by its first arm, since every arm binds the same names (R-IR-29).
    pub fn names(&self) -> impl Iterator<Item = &str> {
        let calls: &[ArmCall] = match self {
            CallNode::Call(_) => &[],
            CallNode::Gate(gate) => gate.arm_calls().next().unwrap_or_default(),
        };
        let single = match self {
            CallNode::Call(call) => Some(call.binding.as_str()),
            CallNode::Gate(_) => None,
        };
        single
            .into_iter()
            .chain(calls.iter().map(|c| c.call().binding.as_str()))
    }
}

impl Goal {
    /// Every call in source order, a gate's arms in turn with `otherwise` last: one per binding of the compiler's
    /// HIR, in the same order.
    pub fn flat_calls(&self) -> impl Iterator<Item = &Call> {
        self.calls.iter().flat_map(CallNode::calls)
    }

    /// The names its calls bind, one per name in source order (see [`CallNode::names`]): what its body sees as locals
    /// besides its inputs.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.calls.iter().flat_map(CallNode::names)
    }
}

/// The operator of a `binary` node (`compiler/21` §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BinaryOperator {
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// Structural equality (D-61).
    Eq,
    /// Structural inequality (D-61).
    Ne,
    /// Short-circuit `and`.
    And,
    /// Short-circuit `or`.
    Or,
}

/// The operator of a `unary` node (`compiler/21` §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnaryOperator {
    /// Numeric negation.
    Neg,
    /// Boolean negation.
    Not,
    /// True for nothing, an empty list or empty text (D-60).
    IsEmpty,
}

#[cfg(test)]
mod tests {
    use super::Node;

    #[test]
    fn kind_matches_the_serialized_tag() {
        let input = r#"{"kind": "input", "name": "x"}"#;
        let lambda = format!(r#"{{"param": "p", "body": {input}}}"#);
        let nodes = [
            r#"{"kind": "literal", "type": {"t": "Nothing"}, "value": null}"#.to_owned(),
            input.to_owned(),
            r#"{"kind": "local", "name": "x"}"#.to_owned(),
            r#"{"kind": "record", "type": "R", "fields": {}}"#.to_owned(),
            r#"{"kind": "list", "of": {"t": "Number"}, "items": []}"#.to_owned(),
            format!(r#"{{"kind": "field", "of": {input}, "field": "f"}}"#),
            format!(r#"{{"kind": "binary", "op": "add", "left": {input}, "right": {input}}}"#),
            format!(r#"{{"kind": "unary", "op": "neg", "arg": {input}}}"#),
            format!(r#"{{"kind": "let", "bind": [], "body": {input}}}"#),
            format!(r#"{{"kind": "if", "cond": {input}, "then": {input}, "else": {input}}}"#),
            format!(r#"{{"kind": "unwrap_or", "of": {input}, "default": {input}}}"#),
            format!(r#"{{"kind": "map", "list": {input}, "fn": {lambda}}}"#),
            format!(r#"{{"kind": "filter", "list": {input}, "fn": {lambda}}}"#),
            format!(r#"{{"kind": "find", "list": {input}, "fn": {lambda}}}"#),
            format!(
                r#"{{"kind": "reduce", "list": {input}, "init": {input}, "fn": {{"acc": "a", "param": "p", "body": {input}}}}}"#
            ),
            format!(r#"{{"kind": "sort_by", "list": {input}, "key": {lambda}, "descending": false}}"#),
            format!(r#"{{"kind": "all", "list": {input}, "fn": {lambda}}}"#),
            format!(r#"{{"kind": "any", "list": {input}, "fn": {lambda}}}"#),
            r#"{"kind": "builtin", "name": "sum", "args": []}"#.to_owned(),
            format!(
                r#"{{"kind": "letfn", "fns": [{{"name": "f", "params": [["n", {{"t": "Number"}}]], "output": {{"t": "Number"}}, "body": {input}}}], "body": {input}}}"#
            ),
            format!(r#"{{"kind": "apply", "fn": "f", "args": [{input}]}}"#),
            r#"{"kind": "call", "binding": "b", "goal": "G", "goal_signature": "b3:00", "args": []}"#.to_owned(),
        ];
        let mut kinds = std::collections::BTreeSet::new();
        for json in &nodes {
            let node: Node =
                crate::from_json_str(json, crate::ReservedKeys::Reject).unwrap_or_else(|e| panic!("{json}: {e}"));
            let tag = serde_json::to_value(&node)
                .ok()
                .and_then(|v| v["kind"].as_str().map(str::to_owned));
            assert_eq!(tag.as_deref(), Some(node.kind()), "{json}");
            kinds.insert(node.kind());
        }
        assert_eq!(kinds.len(), 22, "every variant is covered");
    }
}
