//! The synthesis request (`compiler/22` §3.1, §4): the structured form of what a provider is asked, built from the
//! typed HIR of one goal alone (`compiler/20` R-CMP-06). Its JSON form is the body of the `synthesize` request of the
//! external protocol (§3.2) and is described by the committed `velme-synth-request` schema.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use velme_builtins::{Shape, limits as caps};
use velme_check::{GoalChecks, lower_check};
use velme_diagnostics::{Diagnostic, Span};
use velme_ir::{
    CheckScope, Domain, Fingerprint, Reachability, SignatureType, Type, Versions, declarations, encode_value,
    goal_tables, http_result_type, ir_type, signature_type, to_canonical_string,
};
use velme_sema::hir::{self, GoalId, GoalKind, Program, Type as HirType};

use crate::options::ReplyFormat;
use crate::schema::{ir_reply_schema, reply_schema_for};

/// The version of the request document and of the external protocol (`compiler/22` §3.2). A change to either changes
/// the `input_version` of `external` backends and so every synthesis key.
pub const REQUEST_VERSION: &str = "0.2";

/// What is synthesized (`compiler/22` §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    /// The whole `body` of a goal with no `call` block.
    Leaf,
    /// The tail `body` over the inputs and call bindings (D-5).
    Composite,
}

/// A goal parameter, `name: Type`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Param {
    /// Its name.
    pub name: String,
    /// Its type.
    #[serde(rename = "type", deserialize_with = "signature_type")]
    #[schemars(with = "SignatureType")]
    pub ty: Type,
}

/// A goal's signature: `Name(params) -> Output`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Signature {
    /// The goal's name.
    pub name: String,
    /// Its parameters, in declaration order.
    pub params: Vec<Param>,
    /// Its output type.
    #[serde(deserialize_with = "signature_type")]
    #[schemars(with = "SignatureType")]
    pub output: Type,
}

/// A record field, `name: Type`, with an optional explicit JSON key under `velme/0.6` (R-SYN-30).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordField {
    /// Its Velme name.
    pub name: String,
    /// Its type.
    #[serde(rename = "type", deserialize_with = "signature_type")]
    #[schemars(with = "SignatureType")]
    pub ty: Type,
    /// Explicit JSON key when declared with `as "..."` (R-SYN-30); omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    #[schemars(with = "String")]
    pub json_key: Option<String>,
}

/// An optional member that, when present, holds a value: `null` is not accepted when the schema omits `null`.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// A record type and its fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordType {
    /// Its name.
    pub name: String,
    /// Its fields, in declaration order.
    pub fields: Vec<RecordField>,
}

/// A call binding of a composite goal, `name: Type = Child(args)`: the child's signature and never its IR (D-5, D-11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalBinding {
    /// The bound name.
    pub name: String,
    /// The binding's type, the child's output, or for a `for` binding the list of them.
    #[serde(rename = "type", deserialize_with = "signature_type")]
    #[schemars(with = "SignatureType")]
    pub ty: Type,
    /// The child's signature.
    pub child: Signature,
    /// The arguments as written, one per child parameter.
    pub args: Vec<String>,
    /// For a `for` binding, its item and list (`compiler/22` R-SYNTH-61, D-190); omitted otherwise, so the request of a
    /// composite without one keeps its bytes.
    #[serde(rename = "for", default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "ForEach")]
    pub each: Option<ForEach>,
}

/// The `for` of a local binding: `for item in list:` as written (`language/12` R-GOAL-29).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForEach {
    /// The item's name, which `args` may use.
    pub item: String,
    /// The list's source path, such as `order.lines`.
    pub list: String,
}

/// A `when` or `choose` block of a composite's `call` block (`compiler/22` R-SYNTH-61, D-190). Its bindings are here
/// only, never in the request's `locals`, each typed by the join of its arms (`language/12` R-GOAL-28).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    /// How the block is written.
    pub form: GateForm,
    /// How many of the request's `locals` come before the block in source order; blocks with the same `after` keep
    /// their order in `gates` (D-193).
    pub after: u32,
    /// Its `when` arms, in source order.
    pub arms: Vec<GateArm>,
    /// The bindings of its `otherwise` arm, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "otherwise_schema")]
    pub otherwise: Option<Vec<LocalBinding>>,
}

/// One `when` arm of a [`Gate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateArm {
    /// The condition's source text, never its lowered form: comments stripped, and each run of whitespace outside a
    /// Text literal one space (R-SYNTH-61).
    pub cond: String,
    /// The arm's bindings, in source order.
    pub locals: Vec<LocalBinding>,
}

/// Which conditional block a [`Gate`] is (`language/12` R-GOAL-27).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GateForm {
    /// `when c:` with an optional `otherwise:`.
    When,
    /// `choose:` with `when` arms.
    Choose,
}

/// `otherwise` is absent or a list of bindings, never `null`: a block without an `otherwise` arm leaves it out.
fn otherwise_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    generator.subschema_for::<Vec<LocalBinding>>()
}

/// One `check` item: as written, and lowered to IR (`language/13` R-CHK-11), which is what runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckItem {
    /// The item's source text.
    pub source: String,
    /// Its lowered form: an IR expression node.
    #[serde(deserialize_with = "velme_ir::deserialize_json_value")]
    pub ir: Value,
}

/// One `examples:` item, with literal values (D-7, R-SYNTH-38).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Example {
    /// The item's source text, `Double(2) == 4`.
    pub source: String,
    /// One input value per parameter, as JSON (D-23).
    #[serde(deserialize_with = "deserialize_json_vec")]
    pub args: Vec<Value>,
    /// The expected output, as JSON.
    #[serde(deserialize_with = "velme_ir::deserialize_json_value")]
    pub expected: Value,
    /// Whole literal effect answers, in source order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub given: Vec<crate::Given>,
}

pub(crate) fn deserialize_json_vec<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Value>, D::Error> {
    struct VecVisitor;

    impl<'de> serde::de::Visitor<'de> for VecVisitor {
        type Value = Vec<Value>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a JSON array")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<Value>, A::Error> {
            struct ItemSeed;

            impl<'de> serde::de::DeserializeSeed<'de> for ItemSeed {
                type Value = Value;

                fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
                    velme_ir::deserialize_json_value(deserializer)
                }
            }

            let mut items = Vec::new();
            while let Some(item) = seq.next_element_seed(ItemSeed)? {
                items.push(item);
            }
            Ok(items)
        }
    }

    deserializer.deserialize_seq(VecVisitor)
}

/// The effective budget of the goal's own invocation and the static caps (`runtime/30` §7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    /// Fuel for the invocation.
    pub max_fuel: u64,
    /// Bytes the invocation may allocate.
    pub max_memory: u64,
    /// Goal invocations in the goal's subtree.
    pub max_goal_calls: u64,
    /// Call depth below the goal.
    pub max_call_depth: u64,
    /// Items in any one list.
    pub max_list_size: u64,
    /// Bytes of the goal's output as JSON.
    pub max_output_bytes: u64,
}

/// One built-in a candidate may call (`language/14`), as the signatures of the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuiltinSig {
    /// Its name.
    pub name: String,
    /// One line per way of calling it: `(List<T>, T) -> Boolean`.
    pub signatures: Vec<String>,
}

/// A place in a notation body, with 1-based scalar-value coordinates (R-SYNTH-59).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttemptPlace {
    /// The line, starting at 1.
    #[schemars(range(min = 1))]
    pub line: usize,
    /// The column, starting at 1.
    #[schemars(range(min = 1))]
    pub column: usize,
}

/// A diagnostic shown to the provider on a retry (`compiler/22` R-SYNTH-11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttemptDiagnostic {
    /// The `VLnnnn` code.
    pub code: String,
    /// Velme's message.
    pub message: String,
    /// The JSON path of the fault in the reply, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// For a check or example failure: the input, the assertion and the actual values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The notation place, only on the latest attempt (R-SYNTH-59).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "attempt_place_schema")]
    pub at: Option<AttemptPlace>,
    /// At most three body lines, each cut to 160 scalar values (R-SYNTH-59).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 3), inner(length(max = 160)))]
    pub quote: Vec<String>,
}

fn attempt_place_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    generator.subschema_for::<AttemptPlace>()
}

/// An earlier attempt at the same goal: the reply and why it was refused (`compiler/22` §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttemptFeedback {
    /// The reply document as received.
    pub reply: String,
    /// What Velme found wrong with it, most important first (R-SYNTH-31).
    pub diagnostics: Vec<AttemptDiagnostic>,
}

/// Everything a provider is asked about one goal (`compiler/22` §3.1). Serialized, it is the body of the external
/// `synthesize` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SynthRequest {
    /// [`REQUEST_VERSION`].
    pub request_version: String,
    /// The IR version the candidate must be written against (D-97).
    pub ir_version: String,
    /// The builtin catalog version the candidate must be written against (D-97).
    pub builtins_version: String,
    /// What to write.
    pub task: TaskKind,
    /// The goal's name.
    pub goal: String,
    /// Declared capabilities; omitted from a pure goal's request (R-SYNTH-61).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<String>,
    /// The effect operations the declared capabilities unlock, in catalog order (`language/14` §6), each written as
    /// an `effect` node: present exactly when `effects` lists a capability with an operation (R-SYNTH-61, D-199).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effect_operations: Vec<BuiltinSig>,
    /// The goal's signature.
    pub signature: Signature,
    /// Every record type reachable from the signature and the bindings, by name: the IR's `types` (`compiler/21`
    /// R-IR-01), a record domain's underlying record included.
    pub types: Vec<RecordType>,
    /// The goal's IR `domains` table (`compiler/21` R-IR-24), which the IR assembled from a reply carries unchanged:
    /// what a backend reads a domain's base from (D-166).
    pub domains: BTreeMap<String, Domain>,
    /// By declared name, the full source declaration, comments stripped, of every declaration the contract key reaches
    /// (`runtime/32` R-ART-26) that `types` can't show as written: each domain, and each record only a domain
    /// condition's constructor reaches (`compiler/22` R-SYNTH-60, D-166); empty when none. A record domain is here
    /// once, in declaration form, though its underlying record is also in `types`.
    pub declarations: BTreeMap<String, String>,
    /// The call bindings outside a conditional block, for a composite goal.
    pub locals: Vec<LocalBinding>,
    /// The conditional blocks of a composite goal, in source order (R-SYNTH-61, D-190); left out when there are none,
    /// so a request without them is 0.2's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gates: Vec<Gate>,
    /// The plan text, normalized (D-21). Untrusted user description (R-SYNTH-22).
    pub plan: String,
    /// The `check` items.
    pub checks: Vec<CheckItem>,
    /// The `examples:` items, in source order.
    pub examples: Vec<Example>,
    /// The effective budget.
    pub budget: Budget,
    /// The builtins a candidate may use.
    pub builtins: Vec<BuiltinSig>,
    /// Earlier attempts at this goal, oldest first.
    pub attempts: Vec<AttemptFeedback>,
    /// The JSON Schema the reply must satisfy: a goal body or a question (R-SYNTH-10, D-103), in the names of
    /// `reply_format`: the schema of that format's reply (R-SYNTH-36, D-156).
    #[serde(deserialize_with = "velme_ir::deserialize_json_value")]
    pub output_schema: Value,
    /// The format the reply is written in, named only when it is not `ir-json` and only in a request to an `external` backend
    /// (R-SYNTH-36, D-156, D-169): an `ir-json` build leaves the request member out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "reply_format_schema")]
    pub reply_format: Option<ReplyFormat>,
}

/// The `input_version` of an `external` backend asked for `format` (R-SYNTH-40, D-156): the request version, then for a
/// format other than `ir-json` `+reply_format=<name>@<version>`. A
/// format changes the requests and how replies are read, so it re-keys.
pub(crate) fn external_input_version(format: ReplyFormat, grammar: &str) -> String {
    let version = match format {
        ReplyFormat::IrJson => return REQUEST_VERSION.to_owned(),
        ReplyFormat::Notation => grammar,
    };
    format!("{REQUEST_VERSION}+reply_format={}@{version}", format.name())
}

/// `reply_format` is absent or one of the names, never `null`: the request leaves the member out for `ir-json`.
fn reply_format_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    generator.subschema_for::<ReplyFormat>()
}

/// The JSON Schema of [`SynthRequest`] at [`REQUEST_VERSION`], the body of an `external` `synthesize` request
/// (`compiler/22` §3.2), generated from the Rust types
/// like the IR schema (`compiler/21` R-IR-20). The committed copy is `crates/velme-synth/schema/synth-request-0.2.json`.
pub fn request_schema() -> Value {
    schemars::schema_for!(SynthRequest).to_value()
}

impl SynthRequest {
    /// This request as an `external` backend gets it for a reply in `format` (`compiler/22` §3.2, D-156): the format
    /// named unless it is `ir-json`, and `output_schema` that format's reply schema.
    pub fn for_external(mut self, format: ReplyFormat, version: velme_sema::LanguageVersion) -> Self {
        self.reply_format = Some(format).filter(|f| *f != ReplyFormat::IrJson);
        self.output_schema = reply_schema_for(format, version);
        self
    }

    /// The IR goal a reply's `body` completes, as canonical JSON for the validator (D-103): the versions, the goal's name,
    /// its `types`, `domains`, `inputs` and `output` all come from the request, never anything from the reply; the
    /// request's `domains` is the compiler's table (`compiler/21` R-IR-24, D-166). `calls` is left out: the validator
    /// joins the compiler's in (R-IR-02).
    pub fn assemble(&self, body: &Value) -> Result<String, Diagnostic> {
        let fail = |_| Diagnostic::internal_error();
        let param = |param: &Param| serde_json::to_value(&param.ty).map(|ty| json!([param.name, ty]));
        let field = |field: &RecordField| {
            serde_json::to_value(&field.ty).map(|ty| match &field.json_key {
                Some(key) => json!([field.name, ty, key]),
                None => json!([field.name, ty]),
            })
        };
        let types = self
            .types
            .iter()
            .map(|record| {
                let fields = record.fields.iter().map(field).collect::<Result<Vec<_>, _>>()?;
                Ok((record.name.clone(), json!({ "fields": fields })))
            })
            .collect::<Result<serde_json::Map<String, Value>, serde_json::Error>>()
            .map_err(fail)?;
        let inputs = self
            .signature
            .params
            .iter()
            .map(param)
            .collect::<Result<Vec<_>, _>>()
            .map_err(fail)?;
        let goal = json!({
            "ir_version": self.ir_version,
            "builtins_version": self.builtins_version,
            "goal": self.goal,
            "effects": self.effects,
            "types": types,
            "domains": serde_json::to_value(&self.domains).map_err(fail)?,
            "inputs": inputs,
            "output": serde_json::to_value(&self.signature.output).map_err(fail)?,
            "body": body,
        });
        to_canonical_string(&goal).map_err(|_| Diagnostic::internal_error())
    }

    /// The BLAKE3 of the request's canonical JSON (`compiler/21` R-IR-21), written `b3:<hex>`: what a replay fixture
    /// keeps of an exchange instead of the request (R-SYNTH-43).
    pub fn hash(&self) -> Result<Fingerprint, Diagnostic> {
        Fingerprint::of(self).map_err(|_| Diagnostic::internal_error())
    }
}

/// The request for `goal` of the checked `program`, whose source text is `source`. `goal` must be a leaf or composite
/// goal: a wired goal is never synthesized (D-4). The request has no earlier attempts.
pub fn build_request(program: &Program, goal: GoalId, source: &str) -> Result<SynthRequest, Diagnostic> {
    let hir = program.goals.get(goal.0).ok_or_else(Diagnostic::internal_error)?;
    let task = match hir.kind {
        GoalKind::Leaf => TaskKind::Leaf,
        GoalKind::Composite => TaskKind::Composite,
        GoalKind::Wired => return Err(Diagnostic::internal_error()),
    };
    let scope = CheckScope::new(program, hir)?;
    let checks = hir
        .checks
        .iter()
        .map(|check| {
            let lowered = lower_check(program, hir, &scope, check)?;
            Ok(CheckItem {
                source: text(source, check.span)?.to_owned(),
                ir: serde_json::to_value(lowered.node.node()).map_err(|_| Diagnostic::internal_error())?,
            })
        })
        .collect::<Result<Vec<_>, Diagnostic>>()?;
    let cases = GoalChecks::new(program, goal, source)?;
    let examples = cases
        .examples()
        .iter()
        .zip(&hir.examples)
        .map(|(case, example)| {
            let mut span = case.span;
            let mut stubs = case.stubs.clone();
            stubs.retain(|stub| !velme_builtins::send::is_operation(&stub.op));
            if stubs.len() != case.stubs.len() {
                span.end = example.expected.span.end;
            }
            Ok(Example {
                source: text(source, span)?.to_owned(),
                args: case.args.iter().map(json).collect::<Result<_, _>>()?,
                expected: json(&case.expected)?,
                given: crate::given::answers(&stubs)?,
            })
        })
        .collect::<Result<Vec<_>, Diagnostic>>()?;
    let (locals, gates) = bindings(program, hir, source)?;
    let http_result = http_result_type(program, hir)?;
    let mut roots: Vec<&HirType> = hir.params.iter().map(|p| &p.ty).chain([&hir.output]).collect();
    roots.extend(http_result.iter());
    for binding in &hir.bindings {
        roots.push(&binding.ty);
        if let Some(child) = program.goals.get(binding.callee.0) {
            roots.extend(child.params.iter().map(|p| &p.ty).chain([&child.output]));
        }
    }
    let (types, declarations) = types(program, &roots, source)?;
    let (_, domains) = goal_tables(program, goal)?;
    let budget = hir.budget;
    let versions = Versions::select(program.version(), &hir.effects);
    Ok(SynthRequest {
        request_version: REQUEST_VERSION.to_owned(),
        ir_version: versions.ir.to_owned(),
        builtins_version: versions.builtins.to_owned(),
        task,
        goal: hir.name.clone(),
        effects: hir.effects.clone(),
        effect_operations: effect_operations(&hir.effects, program.version()),
        signature: signature(program, hir)?,
        types,
        domains,
        declarations,
        locals,
        gates,
        plan: hir.plan.clone().unwrap_or_default(),
        checks,
        examples,
        budget: Budget {
            max_fuel: budget.max_fuel,
            max_memory: budget.max_memory,
            max_goal_calls: budget.max_goal_calls,
            max_call_depth: budget.max_call_depth,
            max_list_size: caps::MAX_LIST_SIZE,
            max_output_bytes: caps::MAX_OUTPUT_BYTES,
        },
        builtins: available_builtins(
            program.version().features().dates,
            program.version().features().api_json,
        ),
        attempts: Vec::new(),
        output_schema: ir_reply_schema(program.version()),
        reply_format: None,
    })
}

/// A composite's call bindings: those outside a conditional block, and each block with its arms' bindings, typed by the
/// join the names have after the block (`language/12` R-GOAL-28, `compiler/22` R-SYNTH-61, D-190).
fn bindings(program: &Program, goal: &hir::Goal, source: &str) -> Result<(Vec<LocalBinding>, Vec<Gate>), Diagnostic> {
    let mut gates = goal
        .gates
        .iter()
        .map(|gate| {
            let arms = gate
                .conds
                .iter()
                .map(|cond| {
                    Ok(GateArm {
                        cond: one_line(&without_comments(text(source, cond.span)?)),
                        locals: Vec::new(),
                    })
                })
                .collect::<Result<_, Diagnostic>>()?;
            Ok(Gate {
                form: match gate.form {
                    hir::GateForm::When => GateForm::When,
                    hir::GateForm::Choose => GateForm::Choose,
                },
                // Set at the block's first line, below.
                after: 0,
                arms,
                otherwise: gate.otherwise.then(Vec::new),
            })
        })
        .collect::<Result<Vec<_>, Diagnostic>>()?;
    let mut locals = Vec::new();
    let mut placed = vec![false; gates.len()];
    for (index, binding) in goal.bindings.iter().enumerate() {
        let child = program
            .goals
            .get(binding.callee.0)
            .ok_or_else(Diagnostic::internal_error)?;
        let local = LocalBinding {
            name: binding.name.clone(),
            ty: ir(program, goal.name_type(index).ok_or_else(Diagnostic::internal_error)?)?,
            child: signature(program, child)?,
            args: binding
                .args
                .iter()
                .map(|arg| text(source, arg.span).map(str::to_owned))
                .collect::<Result<_, _>>()?,
            each: match &binding.each {
                Some(each) => Some(ForEach {
                    item: each.item.clone(),
                    list: text(source, each.list.span)?.to_owned(),
                }),
                None => None,
            },
        };
        let Some(line) = binding.arm else {
            locals.push(local);
            continue;
        };
        let gate = gates.get_mut(line.gate).ok_or_else(Diagnostic::internal_error)?;
        let first = placed.get_mut(line.gate).ok_or_else(Diagnostic::internal_error)?;
        if !*first {
            // A block's lines are contiguous and it stands where its first line is (`Goal::gates`).
            *first = true;
            gate.after = u32::try_from(locals.len()).map_err(|_| Diagnostic::internal_error())?;
        }
        // Arms are numbered in source order, `otherwise` last (`ArmLine::arm`); any other number is a bug.
        let when = gate.arms.len();
        let arm = match (gate.arms.get_mut(line.arm), gate.otherwise.as_mut()) {
            (Some(arm), _) => &mut arm.locals,
            (None, Some(otherwise)) if line.arm == when => otherwise,
            _ => return Err(Diagnostic::internal_error()),
        };
        arm.push(local);
    }
    if placed.contains(&false) {
        return Err(Diagnostic::internal_error());
    }
    Ok((locals, gates))
}

/// `text` on one line: each run of whitespace outside a Text literal one space, and none at either end
/// (`compiler/22` R-SYNTH-61). Used on a gate's condition after its comments are stripped.
pub(crate) fn one_line(text: &str) -> String {
    let (mut out, mut quote, mut escaped, mut space) = (String::new(), None::<char>, false, false);
    for c in text.trim().chars() {
        if quote.is_none() && c.is_whitespace() {
            space = true;
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        match c {
            _ if escaped => escaped = false,
            '\\' if quote.is_some() => escaped = true,
            '"' | '\'' if quote.is_none() => quote = Some(c),
            c if quote == Some(c) => quote = None,
            _ => {}
        }
        out.push(c);
    }
    out
}

/// The builtins callable from synthesized IR, in catalog order (`compiler/22` §4, R-SYNTH-08).
pub fn builtins() -> Vec<BuiltinSig> {
    available_builtins(false, false)
}

pub(crate) fn available_builtins(dates: bool, api: bool) -> Vec<BuiltinSig> {
    velme_builtins::catalog(api)
        .filter(|b| b.in_ir)
        .filter_map(|b| {
            let signatures: Vec<String> = b
                .signatures
                .iter()
                .filter(|s| s.in_ir && s.available(dates))
                .map(|s| {
                    let params: Vec<String> = s.params.iter().map(shape).collect();
                    let line = format!("({}) -> {}", params.join(", "), shape(&s.output));
                    // A collection primitive is an IR node of its own kind; the validator rejects it as a `builtin`.
                    if b.function.is_none() {
                        // `decode_json` is the IR's `decode` node.
                        let node = if b.name == "decode_json" { "decode" } else { b.name };
                        format!("{line} (write as a `{node}` node, not a builtin call)")
                    } else {
                        line
                    }
                })
                .collect();
            (!signatures.is_empty()).then(|| BuiltinSig {
                name: b.name.to_owned(),
                signatures,
            })
        })
        .collect()
}

/// The effect operations of the capabilities `effects`, in catalog order (`language/14` §6, D-199): `fetch_text` with
/// the one signature `(Text) -> Text?`. A goal declaring only `write` has none.
fn effect_operations(effects: &[String], version: velme_sema::LanguageVersion) -> Vec<BuiltinSig> {
    velme_builtins::effect_operations(version.features().dates, velme_sema::hir::allows_send(version, effects))
        .filter(|op| effects.iter().any(|cap| cap == op.capability))
        .map(|op| {
            let params: Vec<String> = op.signature.params.iter().map(shape).collect();
            BuiltinSig {
                name: op.name.to_owned(),
                signatures: match crate::prompt::send_signature(op.name) {
                    Some(signature) => vec![signature.to_owned()],
                    None => vec![format!("({}) -> {}", params.join(", "), shape(&op.signature.output))],
                },
            }
        })
        .collect()
}

/// `shape` as a learner reads it: `List<T>`, `Number?`, `(T) -> U`.
pub(crate) fn shape(shape: &Shape) -> String {
    match shape {
        Shape::Number => "Number".to_owned(),
        Shape::Date => "Date".to_owned(),
        Shape::Text => "Text".to_owned(),
        Shape::Boolean => "Boolean".to_owned(),
        Shape::T => "T".to_owned(),
        Shape::U => "U".to_owned(),
        Shape::V => "V".to_owned(),
        Shape::MapLambda(param, key, value) => format!(
            "{{param: {}, key: {}, value: {}}}",
            self::shape(param),
            self::shape(key),
            self::shape(value)
        ),
        Shape::Map(key, value) => format!("Map<{}, {}>", self::shape(key), self::shape(value)),
        Shape::Entry(key, value) => format!("Entry<{}, {}>", self::shape(key), self::shape(value)),
        Shape::Record(name) => (*name).to_owned(),
        Shape::List(inner) => format!("List<{}>", self::shape(inner)),
        Shape::Optional(inner) => format!("{}?", self::shape(inner)),
        Shape::Lambda(params, output) => {
            let params: Vec<String> = params.iter().map(self::shape).collect();
            format!("({}) -> {}", params.join(", "), self::shape(output))
        }
    }
}

pub(crate) fn ir(program: &Program, ty: &HirType) -> Result<Type, Diagnostic> {
    ir_type(program, ty).ok_or_else(Diagnostic::internal_error)
}

fn signature(program: &Program, goal: &hir::Goal) -> Result<Signature, Diagnostic> {
    Ok(Signature {
        name: goal.name.clone(),
        params: goal
            .params
            .iter()
            .map(|p| {
                Ok(Param {
                    name: p.name.clone(),
                    ty: ir(program, &p.ty)?,
                })
            })
            .collect::<Result<_, Diagnostic>>()?,
        output: ir(program, &goal.output)?,
    })
}

/// The request's `types` and `declarations` for `roots`. `types` are the IR's records (R-IR-01); the
/// declarations are those the contract key reaches (`runtime/32` R-ART-26) that `types` can't show as they are written:
/// every domain, and the records only domain conditions construct (`compiler/22` R-SYNTH-60).
fn types(
    program: &Program,
    roots: &[&HirType],
    source: &str,
) -> Result<(Vec<RecordType>, BTreeMap<String, String>), Diagnostic> {
    let reached = |reachability| {
        declarations(program, roots.iter().copied(), reachability).ok_or_else(Diagnostic::internal_error)
    };
    let (tables, contract) = (reached(Reachability::Ir)?, reached(Reachability::Contract)?);
    // A prelude record has no source to show, so one reached only by a contract is listed as a type (R-TYP-34).
    let prelude = |id: &&velme_sema::hir::TypeId| program.record(**id).is_some_and(|r| r.span.start == r.span.end);
    let mut types = tables
        .records
        .iter()
        .chain(contract.records.difference(&tables.records).filter(prelude))
        .map(|id| {
            let record = program.record(*id).ok_or_else(Diagnostic::internal_error)?;
            let fields = record
                .fields
                .iter()
                .map(|f| {
                    Ok(RecordField {
                        name: f.name.clone(),
                        ty: ir(program, &f.ty)?,
                        json_key: f.json_key.clone(),
                    })
                })
                .collect::<Result<_, Diagnostic>>()?;
            Ok(RecordType {
                name: record.name.clone(),
                fields,
            })
        })
        .collect::<Result<Vec<_>, Diagnostic>>()?;
    types.sort_by(|a, b| a.name.cmp(&b.name));
    let declared: Vec<(&str, Span)> = contract
        .domains
        .iter()
        .map(|id| program.domain(*id).map(|d| (d.name.as_str(), d.span)))
        .chain(
            contract
                .records
                .difference(&tables.records)
                .filter(|id| !prelude(id))
                .map(|id| program.record(*id).map(|r| (r.name.as_str(), r.span))),
        )
        .collect::<Option<_>>()
        .ok_or_else(Diagnostic::internal_error)?;
    let declarations = declared
        .into_iter()
        .map(|(name, span)| Ok((name.to_owned(), without_comments(text(source, span)?))))
        .collect::<Result<_, Diagnostic>>()?;
    Ok((types, declarations))
}

/// A declaration's source text without its comments (`compiler/22` R-SYNTH-60, R-SYNTH-92, D-104): tokenized so `#`
/// inside `"…"` or `'…'` survives, trailing comments and blank lines go, and indentation is kept.
pub(crate) fn without_comments(text: &str) -> String {
    velme_sema::without_comments(text)
}

/// The source text of `span`.
pub(crate) fn text(source: &str, span: Span) -> Result<&str, Diagnostic> {
    source.get(span.start..span.end).ok_or_else(Diagnostic::internal_error)
}

/// `value` as JSON (`language/11` R-TYP-23), numbers kept as written and object keys never forged as numbers.
pub(crate) fn json(value: &velme_builtins::Value) -> Result<Value, Diagnostic> {
    let text = encode_value(value).map_err(|_| Diagnostic::internal_error())?;
    velme_ir::from_json_str(&text, velme_ir::ReservedKeys::Ordinary).map_err(|_| Diagnostic::internal_error())
}

#[test]
fn comments_follow_text_tokens() {
    assert_eq!(
        without_comments(
            r##"  a as '#': Text # after
    # alone
  b as 'it\'s "#": ok': Text # after
  c as "'#": Text"##
        ),
        r##"  a as '#': Text
  b as 'it\'s "#": ok': Text
  c as "'#": Text"##
    );
}

impl SynthRequest {
    /// Older goals are sent regardless of the advertised versions (D-411).
    pub(crate) fn can_send_to(&self, reads_api_ir: bool) -> bool {
        self.ir_version == velme_ir::IR_VERSION || (self.ir_version == velme_ir::API_IR_VERSION && reads_api_ir)
    }
}
