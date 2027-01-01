//! The IR validator (`compiler/21` §6): the trust boundary every IR crosses before a back end runs it (INV-1).
//!
//! Stage 1 is parsing ([`from_json_str`]). Stages 2–4 and 7 are one walk that tags each finding with its stage; stage
//! 5 checks capabilities and stage 6 compares `calls` and effects. Only findings of the earliest failing stage are
//! reported, as if the stages ran in order and stopped at the first failure.

#[path = "narrowing.rs"]
mod narrowing;
pub use narrowing::Rewrite;

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;
use velme_builtins::{Builtin, Shape, Signature};
use velme_diagnostics::{Code, Diagnostic, Span, did_you_mean};
use velme_sema::hir::{
    self, DomainId, DomainRule, GoalId, Keyword, Literal, Program, Type as HirType, TypeId, assignable, compat, join,
    signature_output, signature_parameter,
};

use crate::fingerprint::{Declarations, Reachability, declarations, expression_tables};
use crate::json::pointer;
use crate::limits::{
    MAX_COLLECTION_NESTING, MAX_DEPTH, MAX_FN_DEPTH, MAX_IR_BYTES, MAX_LIST_ITEMS, MAX_MAP_PAIRS, MAX_NODES,
    MAX_TEXT_BYTES,
};
use crate::lower::{body_type, domain_entry, http_result_type, ir_type, wired_goal};
use crate::mapping::{DecodeProblem, decode_value};
use crate::node::{
    ArmCall, BinaryOperator, Call, CallNode, Domain, Gate, GateForm, Goal, Lambda, LiteralValue, LocalFn, MapLambda,
    Node, RecordField, RecordType, ReduceLambda, Type, UnaryOperator,
};
use crate::{Fingerprint, ParseError, ReservedKeys, Versions, from_json_str, to_canonical_string};

/// Where the IR being validated comes from, which decides what its `calls` may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// A synthesis reply: it must omit `calls`, and the request's are joined in (R-IR-02, `compiler/20` R-CMP-08).
    Candidate,
    /// A whole goal from the compiler or the artifact store: its `calls` must equal the request's (R-IR-16).
    Complete,
}

/// What the IR must implement: one goal of a checked program (`compiler/21` §6).
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// The checked program.
    pub program: &'a Program,
    /// The goal the IR implements.
    pub goal: GoalId,
    /// The compiler's call section for the goal, with its children's signatures (R-IR-09); empty for a leaf goal.
    pub calls: &'a [CallNode],
    /// Where the IR comes from.
    pub origin: Origin,
}

/// IR that passed every validation stage (`compiler/21` §6): the only form a back end accepts (INV-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidIr(ValidCalls, Option<Fingerprint>);

impl ValidIr {
    /// The IR and catalog versions in force for this expression or goal (R-IR-40).
    pub fn versions(&self) -> Versions {
        self.0.versions()
    }

    /// The validated goal, with the request's `calls` joined in for a candidate.
    pub fn goal(&self) -> &Goal {
        &self.0.goal
    }

    /// The arguments of the goal's `index`th call in [`Goal::flat_calls`] order, one expression per parameter of the
    /// callee, for a back end to evaluate before it runs the callee; empty if there is no such call. They were
    /// validated with the rest of the goal (R-IR-09) and equal the compiler's (R-IR-16).
    pub fn call_args(&self, index: usize) -> Vec<Trusted<'_>> {
        self.0.call_args(index)
    }

    /// The item and list of a `for` call (R-IR-30).
    pub fn call_each(&self, index: usize) -> Option<(&str, Trusted<'_>)> {
        self.0.call_each(index)
    }

    /// The condition of a `when` arm (R-IR-29).
    pub fn condition(&self, gate: usize, arm: usize) -> Option<Trusted<'_>> {
        self.0.condition(gate, arm)
    }

    /// The goal's body, for a back end to evaluate.
    pub fn body(&self) -> Trusted<'_> {
        self.0.trusted(&self.goal().body)
    }

    /// The validated goal, by value.
    pub fn into_goal(self) -> Goal {
        self.0.goal
    }

    /// BLAKE3 of the goal's canonical JSON (R-IR-21), taken once when it was validated: what a back end keeps what it
    /// made of the goal by (`runtime/31` R-SBX-13, D-133). `None` for a goal with no canonical form.
    pub fn fingerprint(&self) -> Option<Fingerprint> {
        self.1
    }
}

impl AsRef<ValidCalls> for ValidIr {
    fn as_ref(&self) -> &ValidCalls {
        &self.0
    }
}

/// A validated call section, including its input scope, for executing call expressions during preflight (R-CHK-17).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidCalls {
    versions: Versions,
    goal: Goal,
}

impl AsRef<ValidCalls> for ValidCalls {
    fn as_ref(&self) -> &ValidCalls {
        self
    }
}

impl ValidCalls {
    fn trusted<'a>(&'a self, node: &'a Node) -> Trusted<'a> {
        Trusted {
            versions: self.versions,
            node,
            types: &self.goal.types,
            domains: &self.goal.domains,
        }
    }

    /// The IR and catalog versions in force for this expression or goal (R-IR-40).
    pub fn versions(&self) -> Versions {
        self.versions
    }

    /// The call section's input names in signature order (R-IR-09).
    pub fn inputs(&self) -> impl ExactSizeIterator<Item = &str> {
        self.goal.inputs.iter().map(|(name, _)| name.as_str())
    }

    /// The binding names, in call section order (R-IR-09).
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.goal.names()
    }

    /// The number of calls in the flattened call section (R-IR-09).
    pub fn call_count(&self) -> usize {
        self.goal.flat_calls().count()
    }

    /// The validated arguments of the `index`th call in [`Goal::flat_calls`] order (R-IR-09).
    pub fn call_args(&self, index: usize) -> Vec<Trusted<'_>> {
        let Some(call) = self.goal.flat_calls().nth(index) else {
            return Vec::new();
        };
        call.args.iter().map(|node| self.trusted(node)).collect()
    }

    /// The `for` of the goal's `index`th call in [`Goal::flat_calls`] order, if it is a `for` call: its item's name, which
    /// its arguments read, and its list, for a back end to evaluate before the arguments (R-IR-30).
    pub fn call_each(&self, index: usize) -> Option<(&str, Trusted<'_>)> {
        let each = self.goal.flat_calls().nth(index)?.each.as_ref()?;
        Some((each.item.as_str(), self.trusted(&each.list)))
    }

    /// The condition of `when` arm `arm` of the goal's `gate`th gate block, for `velme-runtime` to evaluate through
    /// `velme-check` (`compiler/21` R-IR-29); `None` if there is no such arm.
    pub fn condition(&self, gate: usize, arm: usize) -> Option<Trusted<'_>> {
        let gate = self
            .goal
            .calls
            .iter()
            .filter_map(|node| match node {
                CallNode::Gate(gate) => Some(gate),
                CallNode::Call(_) => None,
            })
            .nth(gate)?;
        Some(self.trusted(&gate.arms.get(arm)?.cond))
    }
}

/// IR a back end may evaluate (INV-1): the body of a [`ValidIr`], or a [`TrustedExpr`], with the record types it is
/// typed over. Only this crate makes one, so a back end can't be handed an expression the validator hasn't seen.
#[derive(Debug, Clone, Copy)]
pub struct Trusted<'ir> {
    versions: Versions,
    node: &'ir Node,
    types: &'ir BTreeMap<String, RecordType>,
    domains: &'ir BTreeMap<String, Domain>,
}

impl<'ir> Trusted<'ir> {
    /// The IR and catalog versions in force for this expression or goal (R-IR-40).
    pub fn versions(&self) -> Versions {
        self.versions
    }

    /// The expression.
    pub fn node(self) -> &'ir Node {
        self.node
    }

    /// The record types in scope, by name.
    pub fn types(self) -> &'ir BTreeMap<String, RecordType> {
        self.types
    }

    /// The domain types in scope, by name: what a `decode` reads a domain-typed field as is the base (R-BLT-13).
    pub fn domains(self) -> &'ir BTreeMap<String, Domain> {
        self.domains
    }
}

/// A check item or example lowered to IR (`language/13` R-CHK-11) that passed stages 2–4 in its goal's check scope
/// ([`CheckScope`]): the one other form a back end evaluates (INV-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedExpr {
    versions: Versions,
    node: Node,
    types: Arc<BTreeMap<String, RecordType>>,
    domains: Arc<BTreeMap<String, Domain>>,
}

impl TrustedExpr {
    /// The IR and catalog versions in force for this expression or goal (R-IR-40).
    pub fn versions(&self) -> Versions {
        self.versions
    }

    /// The expression.
    pub fn node(&self) -> &Node {
        &self.node
    }

    /// The expression, for a back end to evaluate.
    pub fn trusted(&self) -> Trusted<'_> {
        Trusted {
            versions: self.versions,
            node: &self.node,
            types: &self.types,
            domains: &self.domains,
        }
    }
}

/// What a goal's checks and examples may name (`language/13` R-CHK-02): its inputs, its call bindings and `result`,
/// and every record type of the program, since an example may build a record of any type. It exists only for the
/// check lowering of R-CHK-11, whose input is checked source: stage 7's limits bound what an LLM writes, and a valid
/// check can pass them — a 200-operator chain nests past 128, five nested quantifiers pass the collection nesting of
/// 4, a list literal can hold more than 1 000 items and a text more than 64 KiB — so they aren't applied. Its depth is
/// bounded by the source line instead (`language/10` D-71, `runtime/30` R-RUN-25). Never pass it IR from elsewhere.
#[derive(Debug, Clone)]
pub struct CheckScope<'p> {
    versions: Versions,
    program: &'p Program,
    goal: &'p hir::Goal,
    types: Arc<BTreeMap<String, RecordType>>,
    domains: Arc<BTreeMap<String, Domain>>,
}

impl<'p> CheckScope<'p> {
    /// The check scope of `goal`, a goal of the checked `program`.
    pub fn new(program: &'p Program, goal: &'p hir::Goal) -> Result<Self, Diagnostic> {
        Ok(CheckScope {
            versions: Versions::select(program.version(), &goal.effects),
            program,
            goal,
            types: Arc::new(check_types(program).ok_or_else(Diagnostic::internal_error)?),
            domains: Arc::new(check_domains(program).ok_or_else(Diagnostic::internal_error)?),
        })
    }

    /// Validates the single lowered literal the domain pass will evaluate, with its own declaration tables.
    pub fn validate_literal(
        program: &'p Program,
        goal: &'p hir::Goal,
        versions: Versions,
        node: Node,
        expected: &HirType,
    ) -> Result<TrustedExpr, Vec<Diagnostic>> {
        let (types, domains) = expression_tables(program, &node).ok_or_else(|| vec![Diagnostic::internal_error()])?;
        CheckScope {
            versions,
            program,
            goal,
            types: Arc::new(types),
            domains: Arc::new(domains),
        }
        .validate(node, expected)
    }

    /// `node`, an expression lowered from the goal's checks or examples, validated at stages 2–5 (`compiler/21` §6)
    /// in this scope, with a type assignable to `expected`: no `call` node, reused name or `effect` node either. A finding is a
    /// lowering bug: the source was checked.
    pub fn validate(&self, node: Node, expected: &HirType) -> Result<TrustedExpr, Vec<Diagnostic>> {
        let target = self.goal;
        let versions = self.versions;
        let holder = Goal {
            ir_version: versions.ir.to_owned(),
            builtins_version: versions.builtins.to_owned(),
            goal: target.name.clone(),
            // No capabilities: a check, example or gate condition performs no effect (INV-2, INV-4, INV-6), so an
            // `effect` node in one is `capabilities-1` even when the goal declares it.
            effects: Vec::new(),
            types: BTreeMap::new(),
            domains: BTreeMap::new(),
            inputs: Vec::new(),
            output: Type::Nothing {},
            calls: Vec::new(),
            body: node,
        };
        let findings = {
            let mut v = Validator::new(
                self.program,
                target,
                &holder,
                versions,
                &[],
                Origin::Complete,
                Vec::new(),
            );
            v.compiler_names = true;
            v.placeholders = true;
            let result = Keyword::Result.as_str();
            // A wired goal's `result` binding is its output; a conditional block's name has the block's type.
            for (i, binding) in target.names().filter(|(_, b)| b.name != result) {
                let ty = target.name_type(i).cloned().unwrap_or(HirType::Error);
                v.scope.push(LocalBinding::new(&binding.name, ty));
            }
            v.scope.push(LocalBinding::new(result, target.output.clone()));
            let ty = v.expr(&holder.body, 1, 0);
            // An example's base literal stands for a domain value, as in source (R-IR-25).
            if !compat(&ty, expected) {
                let rule = format!("it is {}, where {} is needed", v.name(&ty), v.name(expected));
                v.find(Stage::Types, "types-1", rule);
            }
            v.findings
        };
        let mut diags: Vec<Diagnostic> = findings
            .into_iter()
            .filter(|f| f.stage != Stage::Resources)
            .map(|f| f.diagnostic(target.span))
            .collect();
        if !diags.is_empty() {
            velme_diagnostics::sort(&mut diags);
            return Err(diags);
        }
        Ok(TrustedExpr {
            versions,
            node: holder.body,
            types: Arc::clone(&self.types),
            domains: Arc::clone(&self.domains),
        })
    }
}

/// Every domain type of `program`, by name, for a lowered check that decodes JSON into a record with a domain field.
fn check_domains(program: &Program) -> Option<BTreeMap<String, Domain>> {
    program
        .domains
        .iter()
        .map(|domain| Some((domain.name.clone(), domain_entry(program, domain)?)))
        .collect()
}

/// Every record type of `program`, by name, for a lowered check or condition that may build any of them.
fn check_types(program: &Program) -> Option<BTreeMap<String, RecordType>> {
    program
        .types
        .iter()
        .map(|record| {
            let fields = record
                .fields
                .iter()
                .map(|f| {
                    Some(RecordField {
                        name: f.name.clone(),
                        ty: ir_type(program, &f.ty)?,
                        json_key: f.json_key.clone(),
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            Some((record.name.clone(), RecordType::new(fields)))
        })
        .collect()
}

/// A validated domain predicate shared by all goals in a file. Its invocation supplies the
/// catalog, including when the same domain occurs in a caller and a callee (R-IR-40).
#[derive(Debug)]
pub struct TrustedCondition {
    node: Node,
    types: BTreeMap<String, RecordType>,
    domains: BTreeMap<String, Domain>,
}

impl TrustedCondition {
    /// Bind the shared condition to the versions of the goal or probe testing it.
    pub fn trusted(&self, versions: Versions) -> Trusted<'_> {
        Trusted {
            versions,
            node: &self.node,
            types: &self.types,
            domains: &self.domains,
        }
    }
}

/// `node`, the condition of the domain `domain` of the checked `program` lowered by `velme-check` (`language/13`
/// R-CHK-15), validated at stages 2–4 as a lowered check is ([`CheckScope::validate`]), with one name in scope: the
/// local `value`, of the domain's base. It names no input, binding or `result` (R-CHK-13), so it belongs to no goal. A
/// finding is a lowering bug: the source was checked.
pub fn validate_condition(
    program: &Program,
    domain: DomainId,
    node: Node,
    value: &str,
) -> Result<TrustedCondition, Vec<Diagnostic>> {
    let internal = || vec![Diagnostic::internal_error()];
    let declared = program.domain(domain).ok_or_else(internal)?;
    // The goal a condition is walked as: no inputs, no calls, and the declaration's place for any finding.
    let target = hir::Goal::condition_holder(&declared.name, HirType::Boolean, declared.span);
    let versions = Versions::for_domain_probe(program);
    let holder = Goal {
        ir_version: versions.ir.to_owned(),
        builtins_version: versions.builtins.to_owned(),
        goal: target.name.clone(),
        effects: target.effects.clone(),
        types: BTreeMap::new(),
        domains: BTreeMap::new(),
        inputs: Vec::new(),
        output: Type::Nothing {},
        calls: Vec::new(),
        body: node,
    };
    let findings = {
        let mut v = Validator::new(program, &target, &holder, versions, &[], Origin::Complete, Vec::new());
        v.compiler_names = true;
        v.placeholders = true;
        v.scope.push(LocalBinding::new(value, declared.base.clone()));
        let ty = v.expr(&holder.body, 1, 0);
        if !compat(&ty, &HirType::Boolean) {
            v.find(
                Stage::Types,
                "types-1",
                format!("it is {}, where Boolean is needed", v.name(&ty)),
            );
        }
        v.findings
    };
    let mut diags: Vec<Diagnostic> = findings
        .into_iter()
        .filter(|f| f.stage != Stage::Resources)
        .map(|f| f.diagnostic(target.span))
        .collect();
    if !diags.is_empty() {
        velme_diagnostics::sort(&mut diags);
        return Err(diags);
    }
    let (types, domains) = expression_tables(program, &holder.body).ok_or_else(internal)?;
    Ok(TrustedCondition {
        node: holder.body,
        types,
        domains,
    })
}

/// Validates the IR document `text` against `request` (`compiler/21` §6). On failure, returns every diagnostic of the
/// first failing stage: `VL0401` for stage 1, `VL0402` for the others, each naming its JSON path (R-IR-19). Total and
/// deterministic on any input (R-IR-18).
pub fn validate(text: &str, request: &Request<'_>) -> Result<ValidIr, Vec<Diagnostic>> {
    validate_detailed(text, request).map_err(|found| found.into_iter().map(|f| f.diagnostic).collect())
}

/// What a finding is about, as data: what a caller may say about the rule without quoting the document (`compiler/22`
/// R-SYNTH-49). It can hold a name the document chose, so it is for choosing words, never for showing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Subject {
    /// Nothing more than the rule.
    #[default]
    None,
    /// The input or local name that isn't there (`names-7`, `names-8`).
    Name(String),
    /// The record that has no such field (`names-9`, `names-10`).
    Record(String),
    /// The built-in name that isn't there (`names-11`).
    Builtin(String),
    /// `add`, `sub`, `mul` or `div` given a Text operand (`types-15`).
    TextArithmetic(BinaryOperator),
    /// Subtracting two Dates without selecting days (`types-15`).
    DateSubtraction,
    /// Reading an hour or minute from a Date (`types-13`).
    DateTimeField,
    /// The capability an `effect` node needs that the goal doesn't declare (`capabilities-1`): a catalog name
    /// (`language/14` §6), never the document's text.
    Capability(&'static str),
}

/// One finding of [`validate_detailed`]: the diagnostic, and which rule it is, without any of what the document said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid {
    /// The diagnostic, as [`validate`] reports it.
    pub diagnostic: Diagnostic,
    /// The stage: `schema`, `structure`, `names`, `types`, `capabilities`, `callgraph` or `resources`.
    pub stage: &'static str,
    /// The rule's stable id, such as `types-7`: the same rule has the same id whatever the document names.
    pub rule: &'static str,
    /// The JSON Pointer of the fault, empty for the whole document or when the parser gave none.
    pub path: String,
    /// What the finding is about, for choosing words.
    pub subject: Subject,
}

/// [`validate`], with each finding's stage, rule id and path beside its diagnostic (`compiler/22` R-SYNTH-31, D-95).
pub fn validate_detailed(text: &str, request: &Request<'_>) -> Result<ValidIr, Vec<Invalid>> {
    let Some(target) = request.program.goals.get(request.goal.0) else {
        return Err(vec![Invalid::internal()]);
    };
    // A §7 limit, checked at stage 2 in the stage order, but before parsing so an oversized document costs nothing
    // to reject (R-IR-18); an oversized document that is also malformed is therefore `VL0402`, not `VL0401`.
    if text.len() > MAX_IR_BYTES {
        let rule = format!("it is {} bytes long; at most {MAX_IR_BYTES} are allowed", text.len());
        return Err(vec![
            Finding::new(Stage::Structure, "structure-1", String::new(), rule).invalid(target.span),
        ]);
    }
    let mut goal: Goal = from_json_str(text, ReservedKeys::for_language(request.program.version()))
        .map_err(|e| vec![schema_error(e, target.span)])?;
    let mut findings = Vec::new();
    if request.origin == Origin::Candidate {
        if !goal.calls.is_empty() {
            findings.push(Finding::new(
                Stage::Structure,
                "structure-2",
                "/calls".to_owned(),
                "it lists calls to other goals, which only the goal's `call` block can make".to_owned(),
            ));
        }
        goal.calls = request.calls.to_vec();
        // The source is the only authority on a candidate's capabilities, as on its calls (INV-4): stage 5 then
        // refuses an `effect` node the goal doesn't declare, whatever the document's envelope claims.
        goal.effects = target.effects.clone();
    }
    let versions = Versions::select(request.program.version(), &target.effects);
    let findings = {
        let mut v = Validator::new(
            request.program,
            target,
            &goal,
            versions,
            request.calls,
            request.origin,
            findings,
        );
        v.envelope();
        v.walk();
        if request.origin == Origin::Complete {
            v.call_graph(request.calls);
        }
        v.findings
    };
    let Some(first) = findings.iter().map(|f| f.stage).min() else {
        return canonical_size(&goal, target.span)
            .map(|fingerprint| ValidIr(ValidCalls { goal, versions }, fingerprint));
    };
    let mut found: Vec<Invalid> = findings
        .into_iter()
        .filter(|f| f.stage == first)
        .map(|f| f.invalid(target.span))
        .collect();
    // `sort_by_key` is stable, so ties keep the walk's order as `velme_diagnostics::sort` does.
    found.sort_by_key(|f| (f.diagnostic.span.start, f.diagnostic.code));
    Err(found)
}

/// Validates the compiler's call section for example preflight (R-CHK-17). Like lowered checks, it comes from
/// checked source, so the limits on generated IR do not apply. Executable artifacts still require [`validate`].
pub fn validate_calls(program: &Program, id: GoalId, calls: Vec<CallNode>) -> Result<ValidCalls, Diagnostic> {
    let target = program.goals.get(id.0).ok_or_else(Diagnostic::internal_error)?;
    let mut goal = wired_goal(program, id, calls)?;
    goal.effects.clear();
    let versions = Versions::select(program.version(), &target.effects);
    let mut validator = Validator::new(
        program,
        target,
        &goal,
        versions,
        &goal.calls,
        Origin::Complete,
        Vec::new(),
    );
    validator
        .inputs
        .extend(target.params.iter().map(|p| (p.name.as_str(), p.ty.clone())));
    validator.calls();
    if validator
        .findings
        .iter()
        .any(|finding| finding.stage != Stage::Resources)
    {
        return Err(Diagnostic::internal_error());
    }
    Ok(ValidCalls { goal, versions })
}

/// The §7 size limit on the canonical form of a goal that passed every other stage, which is what a store keeps: plain
/// decimals can be far longer than the numbers written (`1e27` is 28 digits), and a candidate's joined-in `calls` add
/// to it (R-IR-18, `runtime/32` R-ART-10). Checked last, so the walk over a document that fails a stage, however deep,
/// is the parser's alone. The fingerprint of that form, if it has one.
fn canonical_size(goal: &Goal, span: Span) -> Result<Option<Fingerprint>, Vec<Invalid>> {
    let text = to_canonical_string(goal).ok();
    let length = text.as_ref().map_or(0, String::len);
    if length <= MAX_IR_BYTES {
        return Ok(text.map(|text| Fingerprint::of_bytes(text.as_bytes())));
    }
    let rule = format!("its canonical form is {length} bytes long; at most {MAX_IR_BYTES} are allowed");
    Err(vec![
        Finding::new(Stage::Structure, "structure-3", String::new(), rule).invalid(span),
    ])
}

/// Stage 1 (R-IR-11): the document is not JSON of the schema's shape.
fn schema_error(error: ParseError, span: Span) -> Invalid {
    let diag = Diagnostic::new(
        Code::IRSchemaInvalid,
        span,
        "The generated program wasn't in the right shape.",
    );
    let (diagnostic, path) = match error {
        ParseError::DuplicateKey { pointer } => (
            diag.with_note(format!("at `{pointer}`: this key appears twice")),
            pointer,
        ),
        ParseError::ReservedKey { pointer } => {
            (diag.with_note(format!("at `{pointer}`: this key is reserved")), pointer)
        }
        ParseError::TooDeep { pointer, limit } => (
            diag.with_note(format!("at `{pointer}`: it nests deeper than {limit} levels")),
            pointer,
        ),
        // serde_json reports a line and column rather than a path.
        ParseError::Json(error) => (diag.with_note(error.to_string()), String::new()),
    };
    Invalid {
        diagnostic,
        stage: "schema",
        rule: "schema-1",
        path,
        subject: Subject::None,
    }
}

impl Invalid {
    fn internal() -> Invalid {
        Invalid {
            diagnostic: Diagnostic::internal_error(),
            stage: "internal",
            rule: "internal-1",
            path: String::new(),
            subject: Subject::None,
        }
    }
}

/// The validation stages after the schema, in order (`compiler/21` §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    /// Stage 2 (R-IR-12).
    Structure,
    /// Stage 3 (R-IR-13).
    Names,
    /// Stage 4 (R-IR-14).
    Types,
    /// Stage 5 (R-IR-15).
    Capabilities,
    /// Stage 6 (R-IR-16).
    CallGraph,
    /// Stage 7 (R-IR-17).
    Resources,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Structure => "structure",
            Stage::Names => "names",
            Stage::Types => "types",
            Stage::Capabilities => "capabilities",
            Stage::CallGraph => "callgraph",
            Stage::Resources => "resources",
        }
    }
}

/// One broken rule, at a JSON path.
struct Finding {
    stage: Stage,
    /// The rule's stable id: the stage's name and a number, which never depends on what the document says.
    id: &'static str,
    path: String,
    rule: String,
    help: Option<String>,
    subject: Subject,
}

impl Finding {
    fn new(stage: Stage, id: &'static str, path: String, rule: String) -> Self {
        Finding {
            stage,
            id,
            path,
            rule,
            help: None,
            subject: Subject::None,
        }
    }

    fn invalid(self, span: Span) -> Invalid {
        Invalid {
            stage: self.stage.name(),
            rule: self.id,
            path: self.path.clone(),
            subject: self.subject.clone(),
            diagnostic: self.diagnostic(span),
        }
    }

    fn diagnostic(self, span: Span) -> Diagnostic {
        let at = if self.path.is_empty() {
            "at the whole program".to_owned()
        } else {
            format!("at `{}`", self.path)
        };
        let (code, message) = if self.stage == Stage::Capabilities {
            (Code::CapabilityDenied, self.rule)
        } else {
            (
                Code::IRInvalid,
                format!("The generated program broke a rule: {}.", self.rule),
            )
        };
        let diag = Diagnostic::new(code, span, message).with_note(at);
        match self.help {
            Some(help) => diag.with_help(help),
            None => diag,
        }
    }
}

struct LocalBinding<'a> {
    name: &'a str,
    ty: HirType,
    // A List<Nothing> can contain items; only a known empty list gets the D-244 fallback.
    empty_list: bool,
    /// What a `let` binds it to.
    value: Option<&'a Node>,
}

impl<'a> LocalBinding<'a> {
    fn new(name: &'a str, ty: HirType) -> Self {
        Self {
            name,
            ty,
            empty_list: false,
            value: None,
        }
    }
}

/// The walk over one goal. Types are the HIR's, so IR is typed by the same rules as checks (`language/11`); a
/// [`HirType::Error`] stands for a part that already has a finding and matches anything, so it doesn't cascade.
struct Validator<'a> {
    versions: Versions,
    program: &'a Program,
    target: &'a hir::Goal,
    goal: &'a Goal,
    /// The compiler's call section for the goal: what its `types` may reach, whatever the IR's own `calls` say.
    calls: &'a [CallNode],
    origin: Origin,
    /// Set while walking what the compiler wrote — a candidate's joined-in `calls`, or a lowered check — whose names
    /// resolve against the program and the goal's signature, not against declarations in the IR.
    compiler_names: bool,
    /// Set for a lowered check, whose `unwrap_or` defaults are velme-check's placeholders: zero values standing in for
    /// a present one, never a result, so they aren't held to R-IR-25's literal checks (`""` for a closed set, `0` for
    /// `value > 0`).
    placeholders: bool,
    /// Set while walking such a placeholder default.
    placeholder: bool,
    /// The goal's inputs, with their types resolved.
    inputs: Vec<(&'a str, HirType)>,
    /// Call bindings, `let` names and lambda parameters in scope, innermost last.
    scope: Vec<LocalBinding<'a>>,
    /// The JSON path of the part being checked.
    path: Vec<String>,
    findings: Vec<Finding>,
    nodes: usize,
    too_deep: bool,
    too_nested: bool,
    /// The goal body's root, the one place a `letfn` may stand (R-IR-31); `None` for a lowered check.
    root: Option<&'a Node>,
    /// The functions of the `letfn` group in scope, each with its parameter types and output (R-IR-31–32).
    group: Vec<(&'a str, Vec<HirType>, HirType)>,
    /// The depth of the root of the local function body being walked, if any (R-IR-31, §7).
    fn_root: Option<usize>,
    fn_too_deep: bool,
    /// The type expected where the node being checked stands, carried through `let` bodies, branches, record fields,
    /// list items and `unwrap_or` defaults: the expected-type pass (R-IR-25), and in [`infer_list_types`] the list
    /// types (R-SYNTH-58).
    expected: Option<HirType>,
    inference: Option<Inference>,
}

impl<'a> Validator<'a> {
    fn new(
        program: &'a Program,
        target: &'a hir::Goal,
        goal: &'a Goal,
        versions: Versions,
        calls: &'a [CallNode],
        origin: Origin,
        findings: Vec<Finding>,
    ) -> Self {
        Validator {
            versions,
            program,
            target,
            goal,
            calls,
            origin,
            compiler_names: false,
            placeholders: false,
            placeholder: false,
            inputs: Vec::new(),
            scope: Vec::new(),
            path: Vec::new(),
            findings,
            nodes: 0,
            too_deep: false,
            too_nested: false,
            root: None,
            group: Vec::new(),
            fn_root: None,
            fn_too_deep: false,
            expected: None,
            inference: None,
        }
    }

    fn find(&mut self, stage: Stage, id: &'static str, rule: String) {
        self.help(stage, id, rule, None);
    }

    fn help(&mut self, stage: Stage, id: &'static str, rule: String, help: Option<String>) {
        self.findings.push(Finding {
            stage,
            id,
            path: pointer(&self.path),
            rule,
            help,
            subject: Subject::None,
        });
    }

    /// Says what the finding just recorded is about.
    fn about(&mut self, subject: Subject) {
        if let Some(found) = self.findings.last_mut() {
            found.subject = subject;
        }
    }

    /// A finding at `segments` below the current path.
    fn find_at(&mut self, segments: &[&str], stage: Stage, id: &'static str, rule: String, help: Option<String>) {
        let mark = self.path.len();
        self.path.extend(segments.iter().map(|s| (*s).to_owned()));
        self.help(stage, id, rule, help);
        self.path.truncate(mark);
    }

    fn name(&self, ty: &HirType) -> String {
        self.program.type_name(ty)
    }

    /// Stage 2: the document's versions (R-IR-12, R-IR-22, D-63).
    fn envelope(&mut self) {
        let goal = self.goal;
        let versions = self.versions;
        self.version("ir_version", "format version", &goal.ir_version, versions.ir);
        self.version(
            "builtins_version",
            "built-ins version",
            &goal.builtins_version,
            versions.builtins,
        );
    }

    /// A candidate's version must equal the request's, which in v0.1 is always this build's own (D-63). A complete goal,
    /// such as a stored artifact, may be of an older minor of the same compatibility unit, which from 1.0 is the major:
    /// minor bumps are then additive (D-85; R-IR-22 for `ir_version`, `language/14` R-BLT-09 for `builtins_version`).
    /// A newer minor is named as such.
    fn version(&mut self, segment: &str, what: &str, found: &str, own: &str) {
        if found == own || (self.origin == Origin::Complete && readable(found, own)) {
            return;
        }
        let newer = matches!(
            (major_minor(found), major_minor(own)),
            (Some((major, minor)), Some((own_major, own_minor))) if major == own_major && minor > own_minor
        );
        let rule = if newer {
            format!("it uses {what} {found}, newer than the {own} this version of Velme reads")
        } else {
            format!("it uses {what} {found}, but {own} was asked for")
        };
        self.find_at(&[segment], Stage::Structure, "structure-4", rule, None);
    }

    /// Stages 2, 3, 4 and 7 over the whole goal.
    fn walk(&mut self) {
        let goal = self.goal;
        let target = self.target;
        if goal.goal != target.name {
            self.find_at(
                &["goal"],
                Stage::Names,
                "names-1",
                format!(
                    "it is for the goal `{}`, but `{}` was asked for",
                    goal.goal, target.name
                ),
                None,
            );
        }
        let reached = self.reached();
        self.record_types(&reached);
        self.domain_types(&reached);
        self.signature();
        self.calls();
        self.root = Some(&goal.body);
        let body = self.expected_child("body", &goal.body, 1, 0, Some(target.output.clone()));
        if !compat(&body, &target.output) {
            let rule = format!(
                "its result is {}, but the goal `{}` gives {}",
                self.name(&body),
                target.name,
                self.name(&target.output)
            );
            self.find_at(&["body"], Stage::Types, "types-2", rule, None);
        }
        if self.nodes > MAX_NODES {
            self.path.clear();
            self.find(
                Stage::Resources,
                "resources-1",
                format!("it has {} expressions; at most {MAX_NODES} are allowed", self.nodes),
            );
        }
    }

    /// `types` equal the program's record types of the same names (R-IR-01, R-IR-14), and are only those the goal's
    /// inputs, output and calls reach (D-84).
    fn record_types(&mut self, reached: &Declarations) {
        let goal = self.goal;
        self.path.push("types".to_owned());
        for (name, record) in &goal.types {
            self.path.push(name.clone());
            match self.program.types.iter().enumerate().find(|(_, r)| &r.name == name) {
                None => {
                    let help = did_you_mean(name, self.program.types.iter().map(|r| r.name.as_str()));
                    self.help(
                        Stage::Names,
                        "names-2",
                        format!("it describes a record type `{name}` that the program doesn't have"),
                        help,
                    );
                }
                Some((id, _)) if !reached.records.contains(&TypeId(id)) => self.find(
                    Stage::Names,
                    "names-3",
                    format!("it describes a record type `{name}` that the goal's inputs, output and calls don't use"),
                ),
                Some((_, declared)) => {
                    let fields = self.fields(record);
                    let same = fields.len() == declared.fields.len()
                        && fields
                            .iter()
                            .zip(&declared.fields)
                            .all(|((n, t, k), f)| *n == f.name && *t == f.ty && *k == f.json_key.as_deref());
                    if !same {
                        let written: Vec<String> = declared
                            .fields
                            .iter()
                            .map(|f| match &f.json_key {
                                Some(key) => {
                                    let mut quoted = String::new();
                                    crate::json::write_string(key, &mut quoted);
                                    format!("{} as {quoted}: {}", f.name, self.name(&f.ty))
                                }
                                None => format!("{}: {}", f.name, self.name(&f.ty)),
                            })
                            .collect();
                        self.help(
                            Stage::Types,
                            "types-3",
                            format!("its record type `{name}` differs from the program's"),
                            Some(format!("the program's is `{name}({})`", written.join(", "))),
                        );
                    }
                }
            }
            self.path.pop();
        }
        if let Ok(Some(result)) = http_result_type(self.program, self.target)
            && let Some(http_types) = declarations(self.program, [&result], Reachability::Ir)
        {
            for id in http_types.records {
                if let Some(record) = self.program.record(id)
                    && !goal.types.contains_key(&record.name)
                {
                    self.find(
                        Stage::Names,
                        "names-19",
                        format!(
                            "it doesn't describe the record type `{}`, which `{}` uses",
                            record.name,
                            if self.target.effects.iter().any(|effect| effect == "fetch") {
                                "fetch"
                            } else {
                                velme_builtins::send::CAPABILITY
                            }
                        ),
                    );
                }
            }
        }
        self.path.pop();
    }

    /// The record and domain types the goal's inputs and output and its calls' goals reach, through fields and domain
    /// bases too (D-84, R-IR-24). The calls are the compiler's, so IR that drops or changes one is reported at stage 6,
    /// not as a type it doesn't use.
    fn reached(&self) -> Declarations {
        let target = self.target;
        let callees = self
            .calls
            .iter()
            .flat_map(CallNode::calls)
            .filter_map(|call| self.program.goals.iter().find(|g| g.name == call.goal));
        let http_result = http_result_type(self.program, target).ok().flatten();
        let roots = [target]
            .into_iter()
            .chain(callees)
            .flat_map(|goal| goal.params.iter().map(|p| &p.ty).chain([&goal.output]))
            .chain(http_result.iter());
        declarations(self.program, roots, Reachability::Ir).unwrap_or_default()
    }

    /// `domains` holds exactly the domain types the goal reaches, each equal to the program's (R-IR-13, R-IR-14,
    /// R-IR-24). Bounds compare by value, as canonical JSON writes them (R-IR-26).
    fn domain_types(&mut self, reached: &Declarations) {
        let goal = self.goal;
        self.path.push("domains".to_owned());
        for (name, entry) in &goal.domains {
            self.path.push(name.clone());
            match self.program.domains.iter().enumerate().find(|(_, d)| &d.name == name) {
                None => {
                    let help = did_you_mean(name, self.program.domains.iter().map(|d| d.name.as_str()));
                    self.help(
                        Stage::Names,
                        "names-12",
                        format!("it describes a domain type `{name}` that the program doesn't have"),
                        help,
                    );
                }
                Some((id, _)) if !reached.domains.contains(&DomainId(id)) => self.find(
                    Stage::Names,
                    "names-13",
                    format!("it describes a domain type `{name}` that the goal's inputs, output and calls don't use"),
                ),
                Some((_, declared)) => {
                    // Resolving the base names its record against `types` (R-IR-13).
                    self.resolve_at("base", &entry.base);
                    let canonical = |d: Option<&crate::node::Domain>| d.and_then(|d| to_canonical_string(d).ok());
                    let wanted = domain_entry(self.program, declared);
                    if canonical(Some(entry)) != canonical(wanted.as_ref()) {
                        let help = wanted
                            .as_ref()
                            .and_then(|d| to_canonical_string(d).ok())
                            .map(|d| format!("the program's is `{d}`"));
                        self.help(
                            Stage::Types,
                            "types-27",
                            format!("its domain type `{name}` differs from the program's"),
                            help,
                        );
                    }
                }
            }
            self.path.pop();
        }
        for id in &reached.domains {
            let Some(domain) = self.program.domain(*id) else {
                continue;
            };
            if !goal.domains.contains_key(&domain.name) {
                let rule = format!(
                    "it doesn't describe the domain type `{}`, which the goal uses",
                    domain.name
                );
                self.find(Stage::Names, "names-14", rule);
            }
        }
        self.path.pop();
    }

    /// A `types` entry's fields, with their types resolved.
    fn fields(&mut self, record: &'a RecordType) -> Vec<(&'a str, HirType, Option<&'a str>)> {
        self.path.push("fields".to_owned());
        let fields = record
            .fields
            .iter()
            .enumerate()
            .map(|(i, field)| {
                self.path.push(i.to_string());
                let ty = self.resolve_at("1", &field.ty);
                self.path.pop();
                (field.name.as_str(), ty, field.json_key.as_deref())
            })
            .collect();
        self.path.pop();
        fields
    }

    /// `inputs` and `output` equal the goal's signature (R-IR-14).
    fn signature(&mut self) {
        let goal = self.goal;
        let target = self.target;
        self.path.push("inputs".to_owned());
        for (i, (name, ty)) in goal.inputs.iter().enumerate() {
            self.path.push(i.to_string());
            self.path.push("1".to_owned());
            let ty = self.resolve(ty);
            self.path.pop();
            self.path.pop();
            self.inputs.push((name, ty));
        }
        let same = self.inputs.len() == target.params.len()
            && self
                .inputs
                .iter()
                .zip(&target.params)
                .all(|((n, t), p)| *n == p.name && *t == p.ty);
        if !same {
            let listed = |items: Vec<String>| items.join(", ");
            let found = listed(
                self.inputs
                    .iter()
                    .map(|(n, t)| format!("{n}: {}", self.name(t)))
                    .collect(),
            );
            let wanted = listed(
                target
                    .params
                    .iter()
                    .map(|p| format!("{}: {}", p.name, self.name(&p.ty)))
                    .collect(),
            );
            self.find(
                Stage::Types,
                "types-4",
                format!(
                    "its inputs are ({found}), but the goal `{}` takes ({wanted})",
                    target.name
                ),
            );
        }
        self.path.pop();
        self.path.push("output".to_owned());
        let output = self.resolve(&goal.output);
        if output != target.output {
            let rule = format!(
                "it gives {}, but the goal `{}` gives {}",
                self.name(&output),
                target.name,
                self.name(&target.output)
            );
            self.find(Stage::Types, "types-5", rule);
        }
        self.path.pop();
    }

    /// The call section: each call's goal, arguments and binding (R-IR-09), and each gate block's conditions and arms
    /// (R-IR-29).
    fn calls(&mut self) {
        let goal = self.goal;
        self.compiler_names = self.origin == Origin::Candidate;
        self.path.push("calls".to_owned());
        for (i, node) in goal.calls.iter().enumerate() {
            self.path.push(i.to_string());
            match node {
                CallNode::Call(call) => {
                    let ty = self.call(call);
                    self.path.push("binding".to_owned());
                    self.bind(&call.binding, ty);
                    self.path.pop();
                }
                CallNode::Gate(gate) => self.gate(gate),
            }
            self.path.pop();
        }
        self.path.pop();
        self.compiler_names = false;
    }

    /// One call's goal, arguments and `for` (R-IR-30); its binding's type, the callee's output, or a list of them for a
    /// `for` call.
    fn call(&mut self, call: &'a Call) -> HirType {
        self.count(1);
        let callee = self.program.goals.iter().find(|g| g.name == call.goal);
        if let Some(callee) = callee {
            self.listed(call, callee);
        } else {
            let help = did_you_mean(&call.goal, self.program.goals.iter().map(|g| g.name.as_str()));
            let rule = format!("it calls a goal `{}` that the program doesn't have", call.goal);
            self.find_at(&["goal"], Stage::Names, "names-4", rule, help);
        }
        // A `for` call's item is in scope for its arguments only (R-IR-30).
        let scope = self.scope.len();
        if let Some(each) = &call.each {
            self.path.push("for".to_owned());
            let element = match self.child("list", &each.list, 2, 0) {
                HirType::List(element) => *element,
                HirType::Error => HirType::Error,
                other => {
                    let rule = format!("`for` needs a list, not {}", self.name(&other));
                    self.find_at(&["list"], Stage::Types, "types-21", rule, None);
                    HirType::Error
                }
            };
            self.path.push("item".to_owned());
            self.bind(&each.item, element);
            self.path.truncate(self.path.len().saturating_sub(2));
        }
        self.path.push("args".to_owned());
        let args: Vec<HirType> = call
            .args
            .iter()
            .enumerate()
            .map(|(j, arg)| self.child(&j.to_string(), arg, 2, 0))
            .collect();
        self.path.pop();
        self.scope.truncate(scope);
        if let Some(callee) = callee {
            if args.len() != callee.params.len() {
                let rule = format!(
                    "the call `{}` gives `{}` {} inputs, but it takes {}",
                    call.binding,
                    callee.name,
                    args.len(),
                    callee.params.len()
                );
                self.find_at(&["args"], Stage::Types, "types-6", rule, None);
            }
            for (j, (arg, param)) in args.iter().zip(&callee.params).enumerate() {
                if !compat(arg, &param.ty) {
                    let rule = format!(
                        "the call `{}` gives `{}` {} for `{}`, which needs {}",
                        call.binding,
                        callee.name,
                        self.name(arg),
                        param.name,
                        self.name(&param.ty)
                    );
                    self.find_at(&["args", &j.to_string()], Stage::Types, "types-7", rule, None);
                }
            }
        }
        match (callee, &call.each) {
            (Some(c), Some(_)) => HirType::List(Box::new(c.output.clone())),
            (Some(c), None) => c.output.clone(),
            (None, _) => HirType::Error,
        }
    }

    /// A gate block (R-IR-29): each condition a `Boolean` over the names before it, with velme-check's placeholder
    /// defaults (R-CHK-11); each arm's calls over those names and the arm's earlier ones, a narrowed argument's
    /// `unwrap_or` default a placeholder too (`velme_ir::placeholder`, D-192); then the names its first arm
    /// binds, each the join of the arms' types, optional without an `otherwise` arm (`language/12` R-GOAL-28).
    fn gate(&mut self, gate: &'a Gate) {
        self.count(1);
        self.gate_shape(gate);
        let before = self.scope.len();
        let placeholders = std::mem::replace(&mut self.placeholders, true);
        for (k, arm) in gate.arms.iter().enumerate() {
            self.path.extend(["arms".to_owned(), k.to_string()]);
            let ty = self.expected_child("cond", &arm.cond, 2, 0, Some(HirType::Boolean));
            if !compat(&ty, &HirType::Boolean) {
                let rule = format!("its condition is {}, not Boolean", self.name(&ty));
                self.find_at(&["cond"], Stage::Types, "types-8", rule, None);
            }
            self.path.truncate(self.path.len().saturating_sub(2));
        }
        let mut arms: Vec<Vec<LocalBinding<'a>>> = Vec::new();
        for (k, calls) in gate.arm_calls().enumerate() {
            let at: Vec<String> = match gate.arms.get(k) {
                Some(_) => vec!["arms".to_owned(), k.to_string(), "calls".to_owned()],
                None => vec!["otherwise".to_owned()],
            };
            let depth = self.path.len();
            self.path.extend(at);
            for (j, call) in calls.iter().enumerate() {
                self.path.push(j.to_string());
                let ty = self.call(call.call());
                self.path.push("binding".to_owned());
                self.bind(&call.call().binding, ty);
                self.path.truncate(self.path.len().saturating_sub(2));
            }
            self.path.truncate(depth);
            arms.push(self.scope.drain(before..).collect());
        }
        self.placeholders = placeholders;
        let Some((first, others)) = arms.split_first() else {
            return;
        };
        for binding in first {
            let name = binding.name;
            let joined = others.iter().try_fold(binding.ty.clone(), |joined, arm| {
                let other = arm.iter().find(|local| local.name == name)?;
                join(&joined, &other.ty)
            });
            let joined = match joined {
                Some(ty) if gate.otherwise.is_none() && !matches!(ty, HirType::Optional(_)) => {
                    HirType::Optional(Box::new(ty))
                }
                Some(ty) => ty,
                None => {
                    let rule = format!("its arms don't all bind `{name}` to one type of value");
                    self.find(Stage::Types, "types-9", rule);
                    HirType::Error
                }
            };
            self.bind(name, joined);
        }
    }

    /// A gate block's shape (R-IR-29, D-192): one `when` arm for `when`, at least one for `choose`; at least one call in
    /// each arm and in `otherwise`; every arm binding the same names. Stage 6 would catch each against the compiler's
    /// `calls` too, but a tampered artifact is told what is wrong with it.
    fn gate_shape(&mut self, gate: &Gate) {
        let arms = gate.arms.len();
        let rule = match gate.form {
            GateForm::When if arms != 1 => Some(format!("it is a `when` block with {arms} `when` arms; it has one")),
            GateForm::Choose if arms == 0 => Some("it is a `choose` block with no `when` arm".to_owned()),
            _ => None,
        };
        if let Some(rule) = rule {
            self.find_at(&["arms"], Stage::Structure, "structure-7", rule, None);
        }
        let at = |k: usize| match gate.arms.get(k) {
            Some(_) => vec!["arms".to_owned(), k.to_string(), "calls".to_owned()],
            None => vec!["otherwise".to_owned()],
        };
        fn names(calls: &[ArmCall]) -> Vec<&str> {
            let mut names: Vec<&str> = calls.iter().map(|c| c.call().binding.as_str()).collect();
            names.sort_unstable();
            names
        }
        let first = gate.arm_calls().next().map(names);
        for (k, calls) in gate.arm_calls().enumerate() {
            let at = at(k);
            let at: Vec<&str> = at.iter().map(String::as_str).collect();
            if calls.is_empty() {
                let rule = "one of its arms makes no call".to_owned();
                self.find_at(&at, Stage::Structure, "structure-7", rule, None);
            } else if first.as_ref().is_some_and(|first| *first != names(calls)) {
                let rule = "its arms don't all bind the same names".to_owned();
                self.find_at(&at, Stage::Structure, "structure-7", rule, None);
            }
        }
    }

    /// R-IR-01: `types` lists every record type in the signature of a called goal, as it does for the goal's own.
    fn listed(&mut self, call: &Call, callee: &hir::Goal) {
        let mut records = Vec::new();
        for ty in callee.params.iter().map(|p| &p.ty).chain([&callee.output]) {
            records_in(ty, &mut records);
        }
        let goal = self.goal;
        for id in records {
            let Some(record) = self.program.record(id) else {
                continue;
            };
            if !goal.types.contains_key(&record.name) {
                let rule = format!(
                    "it doesn't describe the record type `{}`, which the call `{}` uses",
                    record.name, call.binding
                );
                let mark = std::mem::take(&mut self.path);
                self.find_at(&["types"], Stage::Names, "names-5", rule, None);
                self.path = mark;
            }
        }
    }

    /// Stage 6 (R-IR-16): `calls` equal the compiler's, call for call and gate block for gate block, conditions
    /// and arms included (R-IR-29).
    fn call_graph(&mut self, expected: &[CallNode]) {
        self.path.clear();
        if self.goal.effects != self.target.effects {
            self.find_at(
                &["effects"],
                Stage::CallGraph,
                "callgraph-3",
                "its declared effects differ from the goal's".to_owned(),
                None,
            );
        }
        let found = &self.goal.calls;
        self.path.clear();
        self.path.push("calls".to_owned());
        let what = |node: &CallNode| match node {
            CallNode::Call(call) => format!("the call `{}`", call.binding),
            CallNode::Gate(gate) => format!(
                "a `{}` block binding {}",
                gate.form.as_str(),
                node.names().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ")
            ),
        };
        for i in 0..found.len().max(expected.len()) {
            let (rule, at) = match (found.get(i), expected.get(i)) {
                (Some(a), Some(b)) if a == b => continue,
                (Some(CallNode::Call(a)), Some(CallNode::Call(b))) if a.binding == b.binding => (
                    format!(
                        "its call `{}` differs from the one in the goal's `call` block",
                        a.binding
                    ),
                    Some(i),
                ),
                (Some(a @ CallNode::Gate(_)), Some(CallNode::Gate(_))) => (
                    format!(
                        "{} differs from the one in the goal's `call` block, in a condition or an arm",
                        what(a)
                    ),
                    Some(i),
                ),
                (Some(a), Some(b)) => (
                    format!("it has {} where the goal's `call` block has {}", what(a), what(b)),
                    Some(i),
                ),
                (Some(a), None) => (
                    format!("it has {} that the goal's `call` block doesn't", what(a)),
                    Some(i),
                ),
                (None, Some(b)) => (format!("it leaves out {} of the goal's `call` block", what(b)), None),
                (None, None) => continue,
            };
            match at {
                Some(i) => self.find_at(&[&i.to_string()], Stage::CallGraph, "callgraph-1", rule, None),
                None => self.find(Stage::CallGraph, "callgraph-2", rule),
            }
        }
        self.path.pop();
    }

    fn dates_available(&self) -> bool {
        self.program.version().features().dates
    }

    fn require_dates(&mut self, subject: &str) {
        self.help(
            Stage::Types,
            "types-date-version",
            format!("{subject} isn't available here"),
            Some(velme_sema::LanguageVersion::dates_help()),
        );
    }

    fn report_text_literal_as_date(&mut self) {
        self.help(
            Stage::Types,
            "types-15",
            "a Text literal cannot be used as a Date".to_owned(),
            Some("write a Date such as `date(2026, 3, 20)`".to_owned()),
        );
    }

    /// `ty` with its record names resolved against `types` and the program (R-IR-13).
    fn resolve(&mut self, ty: &Type) -> HirType {
        match ty {
            Type::Number {} => HirType::Number,
            Type::Date {} if self.dates_available() => HirType::Date,
            Type::Date {} => {
                self.require_dates("Date");
                HirType::Error
            }
            Type::Text {} => HirType::Text,
            Type::Boolean {} => HirType::Boolean,
            Type::Nothing {} => HirType::Nothing,
            Type::Optional { of } => optional(self.resolve_at("of", of)),
            Type::List { of } => HirType::List(Box::new(self.resolve_at("of", of))),
            Type::Map { key, value } | Type::Entry { key, value } => self.resolve_map(ty, key, value),
            Type::Record { name } => {
                self.path.push("name".to_owned());
                let ty = self.record_named(name);
                self.path.pop();
                ty
            }
            Type::Domain { name } => {
                self.path.push("name".to_owned());
                let ty = self.domain_named(name);
                self.path.pop();
                ty
            }
        }
    }

    fn resolve_map(&mut self, ty: &Type, key: &Type, value: &Type) -> HirType {
        let key = self.resolve_at("key", key).erased();
        self.map_key(&key);
        let value = self.resolve_at("value", value);
        if matches!(ty, Type::Map { .. }) {
            HirType::Map(Box::new(key), Box::new(value))
        } else {
            HirType::Entry(Box::new(key), Box::new(value))
        }
    }

    fn resolve_at(&mut self, segment: &str, ty: &Type) -> HirType {
        self.path.push(segment.to_owned());
        let ty = self.resolve(ty);
        self.path.pop();
        ty
    }

    /// The record type `name`: listed in `types` (R-IR-01) and declared by the program.
    fn record_named(&mut self, name: &str) -> HirType {
        let goal = self.goal;
        if !self.compiler_names && !goal.types.contains_key(name) {
            let help = did_you_mean(name, goal.types.keys().map(String::as_str));
            self.help(
                Stage::Names,
                "names-6",
                format!("there's no record type called `{name}`"),
                help,
            );
            return HirType::Error;
        }
        // One missing from the program has its finding at `/types`.
        self.program
            .types
            .iter()
            .position(|r| r.name == name)
            .map_or(HirType::Error, |i| HirType::Record(TypeId(i)))
    }

    /// The domain type `name`: listed in `domains` (R-IR-24) and declared by the program.
    fn domain_named(&mut self, name: &str) -> HirType {
        let goal = self.goal;
        if !self.compiler_names && !goal.domains.contains_key(name) {
            let help = did_you_mean(name, goal.domains.keys().map(String::as_str));
            self.help(
                Stage::Names,
                "names-15",
                format!("there's no domain type called `{name}`"),
                help,
            );
            return HirType::Error;
        }
        // One missing from the program has its finding at `/domains`.
        self.program
            .domains
            .iter()
            .position(|d| d.name == name)
            .and_then(|i| {
                let domain = self.program.domains.get(i)?;
                Some(HirType::Domain(DomainId(i), Box::new(domain.base.clone())))
            })
            .unwrap_or(HirType::Error)
    }

    /// Binds a local; no local may shadow another (R-IR-12).
    fn bind(&mut self, name: &'a str, ty: HirType) {
        self.bind_local(LocalBinding::new(name, ty));
    }

    fn bind_local(&mut self, binding: LocalBinding<'a>) {
        let name = binding.name;
        if self.group.iter().any(|(n, ..)| *n == name) {
            self.help(
                Stage::Structure,
                "structure-10",
                format!("the name `{name}` is already the name of a local function"),
                Some("give it a name of its own".to_owned()),
            );
        } else if self.local_binding(name).is_some() {
            self.help(
                Stage::Structure,
                "structure-5",
                format!("the name `{name}` is already in use here"),
                Some("give it a name of its own".to_owned()),
            );
        }
        self.scope.push(binding);
    }

    /// Counts `n` more nodes toward the §7 limit.
    fn count(&mut self, n: usize) {
        self.nodes = self.nodes.saturating_add(n);
    }

    fn child(&mut self, segment: &str, node: &'a Node, depth: usize, nesting: usize) -> HirType {
        self.expected_child(segment, node, depth, nesting, None)
    }

    fn expected_child(
        &mut self,
        segment: &str,
        node: &'a Node,
        depth: usize,
        nesting: usize,
        expected: Option<HirType>,
    ) -> HirType {
        let saved = std::mem::replace(&mut self.expected, expected);
        self.path.push(segment.to_owned());
        let entered = self.inference.as_mut().is_some_and(|i| i.flow.enter(node));
        let ty = self.expr(node, depth, nesting);
        if entered && let Some(i) = &mut self.inference {
            i.flow.leave();
        }
        self.path.pop();
        self.expected = saved;
        ty
    }

    fn expected(&self) -> Option<HirType> {
        self.expected.clone()
    }

    /// R-IR-25: whether checking expected types applies. [`infer_list_types`] reports only untyped lists, so it skips it.
    fn checking(&self) -> bool {
        self.inference.is_none()
    }

    /// R-IR-25: a direct expression of one domain where a different one is expected — a branch or a list item — is
    /// `VL0402` even where a join or the list's base annotation would widen it away. Only a mismatch of domains is
    /// reported here; any other one is the containing position's.
    fn domain_mismatch(&mut self, segments: &[&str], found: &HirType, expected: Option<&HirType>) {
        let Some(expected) = expected else { return };
        if !self.checking() || !hir::domain_mismatch(found, expected) {
            return;
        }
        let rule = format!("this is {}, where {} is needed", self.name(found), self.name(expected));
        self.find_at(segments, Stage::Types, "types-28", rule, None);
    }

    /// R-IR-25, R-TYP-31: a literal where a domain is expected — at the top, in a list item, a record field or an
    /// optional — is a member by the domain's closed set and simple constraints; residual conditions aren't evaluated.
    fn literal_members(&mut self, value: &velme_builtins::Value, ty: &HirType) {
        use velme_builtins::Value as V;
        match (ty, value) {
            (HirType::Optional(inner), _) => self.literal_members(value, inner),
            (HirType::Domain(id, base), _) => {
                let literal = match value {
                    V::Number(n) => Literal::Number(*n),
                    V::Text(text) => Literal::Text(text),
                    V::Record(_) => return self.literal_members(value, base),
                    _ => return,
                };
                let Some(domain) = self.program.domain(*id) else { return };
                if let Some((shown, reason)) = domain.literal_violation(&literal) {
                    let (rule, help) = velme_sema::not_a_member_text(&shown, &domain.name, &reason);
                    self.help(Stage::Types, "types-29", rule, Some(help));
                }
            }
            (HirType::List(element), V::List(items)) => {
                for item in items.iter() {
                    self.literal_members(item, element);
                }
            }
            (HirType::Record(id), V::Record(record)) => {
                let Some(declared) = self.program.record(*id) else {
                    return;
                };
                for field in &declared.fields {
                    if let Some(value) = record.get(&field.name) {
                        self.literal_members(value, &field.ty);
                    }
                }
            }
            _ => {}
        }
    }

    /// R-IR-25 on a literal node, or `-` before a Number one: its value checked against the expected type, or against
    /// its own type, whose record fields may be domains.
    fn literal_node(&mut self, node: &Node, ty: &HirType) {
        if !self.checking() || self.placeholder {
            return;
        }
        let target = match self.expected() {
            Some(expected) if compat(ty, &expected) => expected,
            _ => ty.clone(),
        };
        match node {
            Node::Literal { value, .. } => {
                if let Some(decoded) = value.decoded() {
                    self.literal_members(&decoded.clone(), &target);
                }
            }
            Node::UnaryOp {
                op: UnaryOperator::Neg,
                arg,
            } => {
                if let Node::Literal { value, .. } = &**arg
                    && let Some(velme_builtins::Value::Number(n)) = value.decoded()
                    && let Ok(negated) = velme_builtins::Number::from(0_i64).checked_sub(*n)
                {
                    self.literal_members(&velme_builtins::Value::Number(negated), &target);
                }
            }
            _ => {}
        }
    }

    /// R-TYP-32: `eq`/`ne` of a closed-set domain (or `?` of one) with a Text literal that isn't a member is `VL0402`,
    /// in either operand order, before both sides widen.
    fn closed_set_literal(&mut self, domain_side: &HirType, other: &Node, segment: &str) {
        if !self.checking() {
            return;
        }
        let ty = match domain_side {
            HirType::Optional(inner) => &**inner,
            ty => ty,
        };
        let (HirType::Domain(id, _), Node::Literal { value, .. }) = (ty, other) else {
            return;
        };
        let (Some(domain), Some(Value::String(text))) = (self.program.domain(*id), Some(value.json())) else {
            return;
        };
        if let DomainRule::OneOf { members } = &domain.rule
            && !members.contains(text)
        {
            let rule = format!(
                "`\"{text}\"` isn't a valid `{}`: it isn't one of its members",
                domain.name
            );
            let listed: Vec<String> = members.iter().map(|m| format!("`\"{m}\"`")).collect();
            let help = Some(format!("a `{}` is one of {}", domain.name, listed.join(", ")));
            self.find_at(&[segment], Stage::Types, "types-30", rule, help);
        }
    }

    /// The type of `node` at nesting `depth` (the root is 1), inside `nesting` collection nodes (R-IR-14, R-IR-17).
    /// Each kind is its own method, so a debug build's stack frame per level stays small (R-IR-18).
    fn expr(&mut self, node: &'a Node, depth: usize, nesting: usize) -> HirType {
        let key = std::ptr::from_ref(node) as usize;
        if let Some(ty) = self.inference.as_ref().and_then(|i| i.types.get(&key)) {
            return ty.clone();
        }
        let mark = self.findings.len();
        self.count(1);
        if depth > MAX_DEPTH && !self.too_deep {
            self.too_deep = true;
            self.find(
                Stage::Resources,
                "resources-2",
                format!("it nests expressions more than {MAX_DEPTH} deep"),
            );
        }
        if let Some(root) = self.fn_root
            && depth - root >= MAX_FN_DEPTH
            && !self.fn_too_deep
        {
            self.fn_too_deep = true;
            self.find(
                Stage::Resources,
                "resources-7",
                format!("it nests a local function's body more than {MAX_FN_DEPTH} deep"),
            );
        }
        let inner = depth + 1;
        let ty = match node {
            Node::Literal { ty, value } => {
                let ty = self.literal(ty, value);
                self.literal_node(node, &ty);
                ty
            }
            Node::Input { name } => self.input(name),
            Node::Local { name } => self.local(name),
            Node::Record { ty, fields } => self.record(ty, fields, inner, nesting),
            Node::List { of, items } => self.inferred_list(node, of, items, inner, nesting),
            Node::FieldGet { of, field } => self.field(of, field, inner, nesting),
            Node::BinaryOp { op, left, right } => self.binary(*op, left, right, inner, nesting),
            Node::UnaryOp { op, arg } => {
                let ty = self.unary(*op, arg, inner, nesting);
                self.literal_node(node, &ty);
                ty
            }
            Node::Let { bind, body } => self.let_in(bind, body, inner, nesting),
            Node::Condition { cond, then, otherwise } => self.condition(cond, then, otherwise, inner, nesting),
            Node::Narrow { of, default } => self.narrow(of, default, inner, nesting),
            Node::Map { list, func, items } => {
                let (element, nesting) = self.list_of(node, list, inner, nesting);
                let result = self.lambda("fn", func, element, inner, nesting);
                let result = self.despite_faults(&func.body, result);
                items.set(matches!(result, HirType::Optional(_)));
                HirType::List(Box::new(result))
            }
            Node::GroupBy { list, func } => self.group_by(node, list, func, inner, nesting),
            Node::ToMap { list, func, values } => {
                let (element, inside) = self.list_of(node, list, inner, nesting);
                let result = self.map_lambda(func, element, inner, inside);
                if let HirType::Map(_, value) = &result {
                    values.set(matches!(value.as_ref(), HirType::Optional(_)));
                }
                result
            }
            Node::MapLit {
                key,
                value,
                entries,
                values,
            } => {
                let result = self.map_lit(node, key, value, entries, inner, nesting);
                if let HirType::Map(_, value) = &result {
                    values.set(matches!(value.as_ref(), HirType::Optional(_)));
                }
                result
            }
            Node::Filter { list, func } => {
                let (element, nesting) = self.list_of(node, list, inner, nesting);
                self.predicate(node, func, element.clone(), inner, nesting);
                HirType::List(Box::new(element))
            }
            Node::Find { list, func } => {
                let (element, nesting) = self.list_of(node, list, inner, nesting);
                self.predicate(node, func, element.clone(), inner, nesting);
                optional(element)
            }
            Node::All { list, func } | Node::Any { list, func } => {
                let (element, nesting) = self.list_of(node, list, inner, nesting);
                self.predicate(node, func, element, inner, nesting);
                HirType::Boolean
            }
            Node::Reduce { list, init, func } => self.reduce(node, list, init, func, inner, nesting),
            Node::Sort { list, key, .. } => self.sort(node, list, key, inner, nesting),
            Node::Builtin { name, args } => self.builtin(name, args, inner, nesting),
            Node::Effect { op, args } => self.effect(op, args, inner, nesting),
            Node::LetFn { fns, body } => self.letfn(node, fns, body, inner),
            Node::Apply { func, args } => self.apply(func, args, inner, nesting),
            Node::Decode { text, ty } => self.decode(text, ty, inner, nesting),
            Node::Call(call) => {
                self.find(
                    Stage::Structure,
                    "structure-6",
                    format!(
                        "it calls the goal `{}` from inside an expression; only the goal's `call` block calls goals",
                        call.goal
                    ),
                );
                HirType::Error
            }
        };
        if self.inference.is_some() {
            self.inferred(node, ty, mark)
        } else {
            ty
        }
    }

    /// `value` decodes as `ty` under the D-23 mapping, and its arrays and texts fit §7. The decoded value is kept in
    /// the node, so a back end never decodes it again (D-83).
    fn literal(&mut self, ty: &Type, value: &LiteralValue) -> HirType {
        let ty = self.resolve_at("type", ty);
        let text_as_date = ty == HirType::Text && self.expected().is_some_and(|ty| expects_date(&ty));
        if text_as_date {
            self.report_text_literal_as_date();
        }
        self.path.push("value".to_owned());
        match decode_value(value.json(), &ty, self.program) {
            Ok(decoded) => value.set_decoded(decoded),
            // `literal_sizes` reports long arrays against the tighter §7 limit.
            Err(error) if matches!(error.problem, DecodeProblem::TooManyItems { .. }) => {}
            Err(error) => {
                let help = match &error.problem {
                    DecodeProblem::UnknownField { help, .. } => help.clone(),
                    _ => None,
                };
                let segments: Vec<String> = error.path.iter().map(ToString::to_string).collect();
                let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
                self.find_at(&segments, Stage::Types, "types-8", error.problem.to_string(), help);
            }
        }
        self.literal_sizes(value.json());
        self.path.pop();
        if text_as_date { HirType::Error } else { ty }
    }

    /// §7 limits on a literal's arrays and texts.
    fn literal_sizes(&mut self, value: &Value) {
        match value {
            Value::String(text) if text.len() > MAX_TEXT_BYTES => self.find(
                Stage::Resources,
                "resources-3",
                format!(
                    "this text is {} bytes long; at most {MAX_TEXT_BYTES} are allowed",
                    text.len()
                ),
            ),
            Value::Array(items) => {
                if items.len() > MAX_LIST_ITEMS {
                    self.find(
                        Stage::Resources,
                        "resources-4",
                        format!(
                            "this list has {} items; at most {MAX_LIST_ITEMS} are allowed",
                            items.len()
                        ),
                    );
                }
                for (i, item) in items.iter().enumerate() {
                    self.path.push(i.to_string());
                    self.literal_sizes(item);
                    self.path.pop();
                }
            }
            Value::Object(members) => {
                for (key, item) in members {
                    self.path.push(key.clone());
                    self.literal_sizes(item);
                    self.path.pop();
                }
            }
            _ => {}
        }
    }

    fn input(&mut self, name: &str) -> HirType {
        let target = self.target;
        let found = if self.compiler_names {
            target.params.iter().find(|p| p.name == name).map(|p| &p.ty)
        } else {
            self.inputs.iter().find(|(n, _)| *n == name).map(|(_, ty)| ty)
        };
        if let Some(ty) = found {
            return ty.clone();
        }
        let help = if self.compiler_names {
            did_you_mean(name, target.params.iter().map(|p| p.name.as_str()))
        } else {
            did_you_mean(name, self.inputs.iter().map(|(n, _)| *n))
        };
        self.find_at(
            &["name"],
            Stage::Names,
            "names-7",
            format!("there's no input called `{name}`"),
            help,
        );
        self.about(Subject::Name(name.to_owned()));
        HirType::Error
    }

    fn local(&mut self, name: &str) -> HirType {
        if let Some(binding) = self.local_binding(name) {
            return binding.ty.clone();
        }
        let help = did_you_mean(name, self.scope.iter().map(|binding| binding.name));
        self.find_at(
            &["name"],
            Stage::Names,
            "names-8",
            format!("there's no name `{name}` here"),
            help,
        );
        self.about(Subject::Name(name.to_owned()));
        HirType::Error
    }

    fn local_binding(&self, name: &str) -> Option<&LocalBinding<'a>> {
        self.scope.iter().rev().find(|binding| binding.name == name)
    }

    fn is_empty_list(&self, node: &Node) -> bool {
        match node {
            Node::List { items, .. } => items.is_empty(),
            Node::Literal { value, .. } => {
                matches!(value.decoded(), Some(velme_builtins::Value::List(items)) if items.is_empty())
            }
            Node::Local { name } => self.local_binding(name).is_some_and(|binding| binding.empty_list),
            _ => false,
        }
    }

    /// Exactly the declared fields, each assignable (R-TYP-20).
    fn record(&mut self, name: &str, fields: &'a BTreeMap<String, Node>, depth: usize, nesting: usize) -> HirType {
        self.path.push("type".to_owned());
        let ty = self.record_named(name);
        self.path.pop();
        let declared = match &ty {
            HirType::Record(id) => self.program.record(*id),
            _ => None,
        };
        self.path.push("fields".to_owned());
        for (field, value) in fields {
            let expected = declared.and_then(|r| r.field(field)).map(|f| f.ty.clone());
            let found = self.expected_child(field, value, depth, nesting, expected);
            let found = self.require_type(value, found, declared.and_then(|r| r.field(field)).map(|f| &f.ty));
            let Some(record) = declared else { continue };
            match record.field(field) {
                None => {
                    let help = did_you_mean(field, record.fields.iter().map(|f| f.name.as_str()));
                    let rule = format!("`{}` has no field `{field}`", record.name);
                    self.find_at(&[field], Stage::Names, "names-9", rule, help);
                    self.about(Subject::Record(record.name.clone()));
                }
                Some(f) if !compat(&found, &f.ty) => {
                    let rule = format!(
                        "the field `{field}` of `{}` holds {}, not {}",
                        record.name,
                        self.name(&f.ty),
                        self.name(&found)
                    );
                    self.find_at(&[field], Stage::Types, "types-9", rule, None);
                }
                Some(_) => {}
            }
        }
        if let Some(record) = declared {
            let missing: Vec<String> = record
                .fields
                .iter()
                .filter(|f| !fields.contains_key(&f.name))
                .map(|f| format!("`{}`", f.name))
                .collect();
            if !missing.is_empty() {
                self.find(
                    Stage::Types,
                    "types-10",
                    format!("a `{}` needs the fields {}", record.name, missing.join(", ")),
                );
            }
        }
        self.path.pop();
        ty
    }

    fn inferred_list(&mut self, node: &Node, of: &Type, items: &'a [Node], depth: usize, nesting: usize) -> HirType {
        if self.inference.is_none() {
            return self.list(of, items, depth, nesting);
        }
        let expected = match self.expected() {
            Some(HirType::List(of)) => Some(*of),
            Some(HirType::Optional(inner)) => match *inner {
                HirType::List(of) => Some(*of),
                _ => None,
            },
            _ => None,
        }
        .filter(known);
        let element = if let Some(expected) = expected {
            expected
        } else if let Some(first) = items.first() {
            self.path.push("items".to_owned());
            let ty = self.child("0", first, depth, nesting);
            self.path.pop();
            self.despite_faults(first, ty)
        } else {
            let path = pointer(&self.path);
            if let Some(inference) = &mut self.inference {
                inference.untyped.push(path);
            }
            return HirType::Error;
        };
        // The annotation is the recursive base; the items keep the domain as their expected type (R-IR-25).
        // An unknown one is `Nothing`, and the validator reports the item's fault.
        let wire = body_type(self.program, &element).unwrap_or(Type::Nothing {});
        if let Some(inference) = &mut self.inference {
            inference.lists.insert(std::ptr::from_ref(node) as usize, wire.clone());
        }
        self.path.push("items".to_owned());
        for (i, item) in items.iter().enumerate() {
            self.expected_child(&i.to_string(), item, depth, nesting, Some(element.clone()));
        }
        self.path.pop();
        let ty = self.list(&wire, items, depth, nesting);
        if known(&element) {
            ty
        } else {
            HirType::List(Box::new(element))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn siblings(
        &mut self,
        a_name: &str,
        a: &'a Node,
        b_name: &str,
        b: &'a Node,
        depth: usize,
        nesting: usize,
        expected: Option<HirType>,
    ) -> (HirType, HirType) {
        let reverse = matches!((a, b), (Node::List { items: a, .. }, Node::List { items: b, .. }) if a.is_empty() && !b.is_empty())
            || (matches!(a, Node::List { .. }) && !matches!(b, Node::List { .. }));
        let (first_name, first, second_name, second) = if reverse {
            (b_name, b, a_name, a)
        } else {
            (a_name, a, b_name, b)
        };
        let first_ty = self.expected_child(first_name, first, depth, nesting, expected.clone());
        let second_ty = self.expected_child(
            second_name,
            second,
            depth,
            nesting,
            expected.or_else(|| known(&first_ty).then(|| first_ty.clone())),
        );
        if reverse {
            (second_ty, first_ty)
        } else {
            (first_ty, second_ty)
        }
    }

    /// Each item assignable to `of` (R-TYP-13: lists are invariant, so the list's type is `List<of>`).
    fn list(&mut self, of: &Type, items: &'a [Node], depth: usize, nesting: usize) -> HirType {
        let of = self.resolve_at("of", of);
        if items.len() > MAX_LIST_ITEMS {
            self.find(
                Stage::Resources,
                "resources-5",
                format!(
                    "this list has {} items; at most {MAX_LIST_ITEMS} are allowed",
                    items.len()
                ),
            );
        }
        // The list's own expected element type, which may be a domain its base annotation can't name (R-IR-25).
        let element = match self.expected() {
            Some(HirType::List(element)) => Some(*element),
            Some(HirType::Optional(inner)) => match *inner {
                HirType::List(element) => Some(*element),
                _ => None,
            },
            _ => None,
        }
        .filter(|element| compat(&of, &element.erased()));
        self.path.push("items".to_owned());
        for (i, item) in items.iter().enumerate() {
            let at = i.to_string();
            let expected = element.clone().unwrap_or_else(|| of.clone());
            let found = self.expected_child(&at, item, depth, nesting, Some(expected.clone()));
            let found = self.require_type(item, found, Some(&expected));
            if !compat(&found, &of) {
                let rule = format!(
                    "this item is {}, but the list holds {}",
                    self.name(&found),
                    self.name(&of)
                );
                self.find_at(&[&at], Stage::Types, "types-11", rule, None);
            } else {
                self.domain_mismatch(&[&at], &found, element.as_ref());
            }
        }
        self.path.pop();
        HirType::List(Box::new(of))
    }

    /// A field of a record that is not optional (R-IR-05).
    /// `decode`: `text` is a `Text`, `as` is a body type that isn't optional at the top (R-IR-14, R-BLT-13), and the
    /// result is `as?`. `as` names only records of the goal's `types` (R-IR-01), which `resolve` checks.
    fn decode(&mut self, text: &'a Node, ty: &Type, depth: usize, nesting: usize) -> HirType {
        let found = self.expected_child("text", text, depth, nesting, Some(HirType::Text));
        let found = self.require_type(text, found, Some(&HirType::Text));
        if !is(&found, &HirType::Text) {
            let rule = format!("`decode` reads a Text, not {}", self.name(&found));
            self.find_at(&["text"], Stage::Types, "types-34", rule, None);
        }
        match self.resolve_at("as", ty) {
            HirType::Error => HirType::Error,
            HirType::Optional(_) | HirType::Nothing => {
                let rule = "`decode` can't read into an optional type: its result is already optional, so `as` is the type of a present value".to_owned();
                self.find_at(&["as"], Stage::Types, "types-35", rule, None);
                HirType::Error
            }
            target => optional(target),
        }
    }

    fn field(&mut self, of: &'a Node, field: &str, depth: usize, nesting: usize) -> HirType {
        let base = self.child("of", of, depth, nesting);
        let program = self.program;
        let base = self.require(of, base, &|t| match t.widened() {
            HirType::Date => hir::DATE_FIELDS.contains(&field),
            HirType::Record(id) => program.record(*id).is_some_and(|r| r.field(field).is_some()),
            HirType::Entry(..) => matches!(field, "key" | "value"),
            _ => false,
        });
        // A record domain's fields are its underlying record's (R-TYP-30).
        match base.widened() {
            HirType::Date => {
                if hir::DATE_FIELDS.contains(&field) {
                    return HirType::Number;
                }
                let time_field = matches!(field, "hour" | "minute");
                self.find_at(
                    &["field"],
                    Stage::Types,
                    "types-13",
                    format!("Date has no field `{field}`"),
                    Some(if time_field {
                        "a Date has no time of day; use `year`, `month` or `day`".to_owned()
                    } else {
                        "use `year`, `month` or `day`".to_owned()
                    }),
                );
                if time_field {
                    self.about(Subject::DateTimeField);
                }
            }
            HirType::Entry(key, _) if field == "key" => return (**key).clone(),
            HirType::Entry(_, value) if field == "value" => return (**value).clone(),
            HirType::Record(id) => {
                let Some(record) = self.program.record(*id) else {
                    return HirType::Error;
                };
                if let Some(f) = record.field(field) {
                    return f.ty.clone();
                }
                let help = did_you_mean(field, record.fields.iter().map(|f| f.name.as_str()));
                let rule = format!("`{}` has no field `{field}`", record.name);
                self.find_at(&["field"], Stage::Names, "names-10", rule, help);
                self.about(Subject::Record(record.name.clone()));
            }
            HirType::Optional(_) => {
                let rule = format!(
                    "this {} may be nothing, so its fields can't be read yet",
                    self.name(&base)
                );
                self.help(
                    Stage::Types,
                    "types-12",
                    rule,
                    Some("narrow it first with `unwrap_or`, or `if` and `is_empty`".to_owned()),
                );
            }
            HirType::Error => {}
            other => {
                let rule = format!("{} has no fields", self.name(other));
                self.find(Stage::Types, "types-13", rule);
            }
        }
        HirType::Error
    }

    /// `compiler/21` §3 `binary`: equality needs one side assignable to the other (R-TYP-20, D-61).
    fn binary(&mut self, op: BinaryOperator, left: &'a Node, right: &'a Node, depth: usize, nesting: usize) -> HirType {
        let (l, r) = if self.inference.is_some() && matches!(op, BinaryOperator::Eq | BinaryOperator::Ne) {
            self.siblings("left", left, "right", right, depth, nesting, None)
        } else if self.inference.is_some() && op == BinaryOperator::Add {
            let expected = match self.expected() {
                Some(HirType::Optional(inner)) => Some(*inner),
                expected => expected,
            };
            let expected = expected.filter(|ty| matches!(ty, HirType::List(_)));
            let (l, r) = self.siblings("left", left, "right", right, depth, nesting, expected);
            if let Some(joined) = self.joined_lists((left, &l), (right, &r)) {
                return joined;
            }
            (l, r)
        } else {
            let l = self.child("left", left, depth, nesting);
            if let Some(i) = &mut self.inference
                && matches!(op, BinaryOperator::And | BinaryOperator::Or)
            {
                i.flow.branch(left, op == BinaryOperator::And, right);
            }
            (l, self.child("right", right, depth, nesting))
        };
        let start = self.findings.len();
        let original = self.binary_types(op, left, right, &l, &r);
        if self.inference.is_none() || self.findings.len() == start {
            return original;
        }
        if let Some(result) = self.retry_binary(op, (left, &l), (right, &r)) {
            self.findings.truncate(start);
            return result;
        }
        original
    }

    #[inline(never)]
    fn retry_binary(
        &mut self,
        op: BinaryOperator,
        (left, l): (&'a Node, &HirType),
        (right, r): (&'a Node, &HirType),
    ) -> Option<HirType> {
        let (a, b) = self.inference.as_ref()?.operands(left, l, right, r)?;
        if op == BinaryOperator::Add
            && let (HirType::List(x), HirType::List(y)) = (&a, &b)
            && one_type(x, y).is_some()
        {
            let i = self.inference.as_mut()?;
            let start = i.rewrites.len();
            i.rewrite(self.program, left);
            i.rewrite(self.program, right);
            let joined = self.joined_lists((left, &a), (right, &b))?;
            self.inference.as_mut()?.remember_join(left, start);
            return Some(joined);
        }
        let mark = self.findings.len();
        let result = self.binary_types(op, left, right, &a, &b);
        if self.findings.len() != mark {
            self.findings.truncate(mark);
            return None;
        }
        let i = self.inference.as_mut()?;
        i.rewrite(self.program, left);
        i.rewrite(self.program, right);
        Some(result)
    }

    #[inline(never)]
    fn binary_types(&mut self, op: BinaryOperator, left: &Node, right: &Node, l: &HirType, r: &HirType) -> HirType {
        if matches!(op, BinaryOperator::Eq | BinaryOperator::Ne) {
            let nothing = |node: &Node| {
                matches!(
                    node,
                    Node::Literal {
                        ty: Type::Nothing {},
                        ..
                    }
                )
            };
            if (contains_map(l) || contains_map(r)) && (nothing(left) || nothing(right)) {
                return HirType::Boolean;
            }
            if (contains_map(l) || contains_map(r)) && !nothing(left) && !nothing(right) {
                self.help(
                    Stage::Types,
                    "types-map-equality",
                    "maps cannot be compared for equality".to_owned(),
                    Some("compare `m.keys()` and the values you need instead".to_owned()),
                );
            }
            self.closed_set_literal(l, right, "right");
            self.closed_set_literal(r, left, "left");
        }
        // Operators see bases: distinct Number domains compare as Numbers (R-TYP-30, R-IR-25).
        let (l, r) = (l.erased(), r.erased());
        if matches!(
            op,
            BinaryOperator::Eq
                | BinaryOperator::Ne
                | BinaryOperator::Lt
                | BinaryOperator::Le
                | BinaryOperator::Gt
                | BinaryOperator::Ge
        ) {
            let is_text_literal = |node: &Node| matches!(node, Node::Literal { ty: Type::Text {}, .. });
            if (expects_date(&l) && is_text_literal(right)) || (expects_date(&r) && is_text_literal(left)) {
                self.report_text_literal_as_date();
                return HirType::Boolean;
            }
        }
        if op == BinaryOperator::Add && l == HirType::Text && r == HirType::Text {
            return HirType::Text;
        }
        if l == HirType::Date
            && r == HirType::Date
            && matches!(
                op,
                BinaryOperator::Lt | BinaryOperator::Le | BinaryOperator::Gt | BinaryOperator::Ge
            )
        {
            return HirType::Boolean;
        }
        let (operand, result) = match op {
            BinaryOperator::Add | BinaryOperator::Sub | BinaryOperator::Mul | BinaryOperator::Div => {
                (HirType::Number, HirType::Number)
            }
            BinaryOperator::Lt | BinaryOperator::Le | BinaryOperator::Gt | BinaryOperator::Ge => {
                (HirType::Number, HirType::Boolean)
            }
            BinaryOperator::And | BinaryOperator::Or => (HirType::Boolean, HirType::Boolean),
            BinaryOperator::Eq | BinaryOperator::Ne => {
                if !assignable(&l, &r) && !assignable(&r, &l) {
                    let rule = format!("`{}` can't compare {} with {}", wire(&op), self.name(&l), self.name(&r));
                    self.find(Stage::Types, "types-14", rule);
                }
                return HirType::Boolean;
            }
        };
        if !is(&l, &operand) || !is(&r, &operand) {
            let rule = format!(
                "`{}` needs two {}s, not {} and {}",
                wire(&op),
                self.name(&operand),
                self.name(&l),
                self.name(&r)
            );
            let text_add = op == BinaryOperator::Add && (matches!(l, HirType::Text) || matches!(r, HirType::Text));
            let date_sub = l == HirType::Date && r == HirType::Date && op == BinaryOperator::Sub;
            // `b - s` with `s: Text` (P6d2 fix 3): the Text is meant to be a Date (R-TYP-37).
            let date_text_sub = op == BinaryOperator::Sub
                && matches!(
                    (&l, &r),
                    (HirType::Date, HirType::Text) | (HirType::Text, HirType::Date)
                );
            self.help(
                Stage::Types,
                "types-15",
                rule,
                if date_sub {
                    Some("use `(d1 - d2).days` or `days_between(d2, d1)`".to_owned())
                } else if date_text_sub {
                    Some("write the Text as `date(2026, 3, 20)`".to_owned())
                } else if (l == HirType::Date || r == HirType::Date) && op == BinaryOperator::Add {
                    Some("use `add_days(d, n)`".to_owned())
                } else {
                    text_add.then(|| "use `to_text` or an f-string".to_owned())
                },
            );
            let arithmetic = matches!(
                op,
                BinaryOperator::Add | BinaryOperator::Sub | BinaryOperator::Mul | BinaryOperator::Div
            );
            if date_sub || date_text_sub {
                self.about(Subject::DateSubtraction);
            } else if arithmetic && (matches!(l, HirType::Text) || matches!(r, HirType::Text)) {
                self.about(Subject::TextArithmetic(op));
            }
        }
        result
    }

    /// The type of an `add` of two lists of one type, which only the notation writes and lowering rewrites: inference
    /// says where (R-SYNTH-89). In IR to check it stays the type error of any other `add`.
    ///
    /// A list of unknown items joins too and takes the other's items, so that its fault is the only one reported.
    fn joined_lists(&mut self, left: (&'a Node, &HirType), right: (&'a Node, &HirType)) -> Option<HirType> {
        let (HirType::List(a), HirType::List(b)) = (left.1, right.1) else {
            return None;
        };
        let joined = HirType::List(Box::new(one_type(a, b)?));
        if known(&joined) {
            for (node, ty) in [left, right] {
                if !known(ty) {
                    self.give_items(node, &joined);
                }
            }
        }
        let path = pointer(&self.path);
        if let Some(inference) = &mut self.inference {
            inference.rewrites.push(Rewrite::Join(path));
        }
        Some(joined)
    }

    /// Makes `node`, a list of unknown items, and every list its items come from the list `ty`.
    fn give_items(&mut self, node: &'a Node, ty: &HirType) {
        let mut open = vec![(node, ty.clone())];
        while let (Some((node, ty)), Some(inference)) = (open.pop(), &mut self.inference) {
            let key = std::ptr::from_ref(node) as usize;
            let (Some(found @ HirType::List(_)), HirType::List(item)) = (inference.types.get_mut(&key), &ty) else {
                continue;
            };
            if known(found) {
                continue;
            }
            *found = ty.clone();
            match node {
                Node::List { items, .. } => {
                    if let Some(of) = body_type(self.program, item) {
                        inference.lists.insert(key, of);
                    }
                    open.extend(items.iter().map(|node| (node, (**item).clone())));
                }
                Node::Map { func, .. } => open.push((&func.body, (**item).clone())),
                Node::Filter { list, .. } | Node::Sort { list, .. } => open.push((list, ty)),
                Node::Let { body, .. } => open.push((body, ty)),
                Node::Condition { then, otherwise, .. } => open.extend([(&**then, ty.clone()), (&**otherwise, ty)]),
                Node::BinaryOp { left, right, .. } => open.extend([(&**left, ty.clone()), (&**right, ty)]),
                Node::Local { name } => {
                    if let Some(binding) = self.scope.iter_mut().rev().find(|binding| binding.name == name)
                        && let Some(value) = binding.value
                    {
                        binding.ty = ty.clone();
                        open.push((value, ty));
                    }
                }
                _ => {}
            }
        }
    }

    /// What inference keeps of `node`, whose rules gave `ty`: nothing when a fault is in it, except that a list stays
    /// a list, of the items it is known to have.
    #[inline(never)]
    fn inferred(&mut self, node: &Node, ty: HirType, mark: usize) -> HirType {
        let faulty = !matches!(ty, HirType::List(_))
            && self
                .findings
                .iter()
                .skip(mark)
                .any(|f| matches!(f.stage, Stage::Names | Stage::Types));
        let behind = match node {
            _ if ty != HirType::Error => ty.clone(),
            Node::Local { name } => self
                .local_binding(name)
                .and_then(|binding| binding.value)
                .map_or(HirType::Error, |value| self.despite_faults(value, HirType::Error)),
            Node::Let { body, .. } => self.despite_faults(body, HirType::Error),
            _ => HirType::Error,
        };
        let ty = if faulty { HirType::Error } else { ty };
        self.remember(node, &ty);
        if let Some(inference) = &mut self.inference {
            let key = std::ptr::from_ref(node) as usize;
            if ty == HirType::Error && behind != HirType::Error {
                inference.behind.insert(key, behind);
            }
            if !inference.requested_types.is_empty()
                && let Some(requested) = inference.requested_types.get_mut(&pointer(&self.path))
            {
                *requested = ty.clone();
            }
            inference.types.insert(key, ty.clone());
        }
        ty
    }

    /// `ty`, or for a `node` with a fault in it the type the validator will read it as, if that is known.
    fn despite_faults(&self, node: &Node, ty: HirType) -> HirType {
        let behind = self.inference.as_ref().map(|inference| &inference.behind);
        match behind.and_then(|types| types.get(&(std::ptr::from_ref(node) as usize))) {
            Some(behind) if ty == HirType::Error => behind.clone(),
            _ => ty,
        }
    }

    /// `compiler/21` §3 `unary`: `is_empty` takes an optional, a list or text (D-60).
    fn unary(&mut self, op: UnaryOperator, arg: &'a Node, depth: usize, nesting: usize) -> HirType {
        let found = self.child("arg", arg, depth, nesting);
        let found = self
            .require(arg, found, &|t| match op {
                UnaryOperator::Neg => is(t, &HirType::Number),
                UnaryOperator::Not => is(t, &HirType::Boolean),
                UnaryOperator::IsEmpty => true,
            })
            .erased();
        let (fits, wanted, result) = match op {
            UnaryOperator::Neg => (is(&found, &HirType::Number), "a Number", HirType::Number),
            UnaryOperator::Not => (is(&found, &HirType::Boolean), "a Boolean", HirType::Boolean),
            UnaryOperator::IsEmpty => (
                matches!(
                    found,
                    HirType::Optional(_) | HirType::Nothing | HirType::List(_) | HirType::Text | HirType::Error
                ),
                "a list, a text or a value that may be nothing",
                HirType::Boolean,
            ),
        };
        if !fits {
            let rule = format!("`{}` needs {wanted}, not {}", wire(&op), self.name(&found));
            self.find(Stage::Types, "types-16", rule);
        }
        result
    }

    /// Sequential bindings, each visible to the later ones and the body (R-IR-12: no shadowing).
    fn let_in(&mut self, bind: &'a [(String, Node)], body: &'a Node, depth: usize, nesting: usize) -> HirType {
        // Notation saves a computed operand or receiver in a synthetic binding (D-235, D-251).
        // Infer it with the same expectation as a direct argument.
        let receiver_type = match (bind, body) {
            ([(name, _)], Node::Builtin { name: builtin, args })
                if self.inference.is_some()
                    && matches!(builtin.as_str(), "join" | "days_between")
                    && name
                        .strip_prefix("__v")
                        .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())) =>
            {
                match args.as_slice() {
                    [_, Node::Local { name: local }] if local == name => fixed_builtin_parameter(
                        builtin,
                        args.len(),
                        1,
                        self.dates_available(),
                        self.versions.api_json(),
                    ),
                    _ => None,
                }
            }
            _ => None,
        };
        let mark = self.scope.len();
        self.path.push("bind".to_owned());
        for (i, (name, value)) in bind.iter().enumerate() {
            self.path.push(i.to_string());
            let ty = self.expected_child("1", value, depth, nesting, receiver_type.clone());
            if let Some(i) = &mut self.inference {
                i.flow.guard(name, value);
            }
            let empty_list = matches!(&ty, HirType::List(of) if **of == HirType::Nothing) && self.is_empty_list(value);
            self.path.push("0".to_owned());
            self.bind_local(LocalBinding {
                name,
                ty,
                empty_list,
                value: Some(value),
            });
            self.path.pop();
            self.path.pop();
        }
        self.path.pop();
        let ty = self.expected_child("body", body, depth, nesting, self.expected());
        self.scope.truncate(mark);
        ty
    }

    /// A `Boolean` condition; the branches join (`T` and `Nothing` give `T?`, R-TYP-26).
    fn condition(
        &mut self,
        cond: &'a Node,
        then: &'a Node,
        otherwise: &'a Node,
        depth: usize,
        nesting: usize,
    ) -> HirType {
        let c = self.child("cond", cond, depth, nesting);
        let c = self.require_type(cond, c, Some(&HirType::Boolean));
        if let Some(i) = &mut self.inference {
            i.flow.branch(cond, true, then);
            i.flow.branch(cond, false, otherwise);
        }
        if !is(&c, &HirType::Boolean) {
            let rule = format!("the condition of `if` must be a Boolean, not {}", self.name(&c));
            self.find_at(&["cond"], Stage::Types, "types-17", rule, None);
        }
        let expected = self.expected();
        let (a, b) = if self.inference.is_some() {
            self.siblings("then", then, "else", otherwise, depth, nesting, expected)
        } else {
            let a = self.expected_child("then", then, depth, nesting, expected.clone());
            let b = self.expected_child("else", otherwise, depth, nesting, expected.clone());
            // Each branch against the expectation before they join, since a join widens distinct domains (R-IR-25).
            self.domain_mismatch(&["then"], &a, expected.as_ref());
            self.domain_mismatch(&["else"], &b, expected.as_ref());
            (a, b)
        };
        if let Some(ty) = join(&a, &b) {
            return ty;
        }
        if let Some(i) = &mut self.inference
            && let Some((x, y)) = i.operands(then, &a, otherwise, &b)
            && let Some(ty) = join(&x, &y)
        {
            let start = i.rewrites.len();
            i.rewrite(self.program, then);
            i.rewrite(self.program, otherwise);
            i.remember_join(then, start);
            return ty;
        }
        {
            let rule = format!(
                "the branches of `if` give {} and {}, which don't mix",
                self.name(&a),
                self.name(&b)
            );
            self.find(Stage::Types, "types-18", rule);
            HirType::Error
        }
    }

    /// `of: T?` and `default: T` give `T` (R-IR-05).
    fn narrow(&mut self, of: &'a Node, default: &'a Node, depth: usize, nesting: usize) -> HirType {
        let found = self.child("of", of, depth, nesting);
        // A list default takes its type from the optional (R-SYNTH-53). A checked default takes only what is expected
        // of the whole `unwrap_or`: a base default outside the optional's domain widens the result to the base
        // (R-IR-25). A lowered check's placeholder default takes nothing.
        let expected = if self.placeholders {
            None
        } else if self.checking() {
            self.expected()
        } else {
            match &found {
                HirType::Optional(of) => Some(*of.clone()),
                _ => None,
            }
        };
        let outer = std::mem::replace(&mut self.placeholder, self.placeholders);
        let fallback = self.expected_child("default", default, depth, nesting, expected);
        self.placeholder = outer;
        let present = match found {
            HirType::Optional(inner) => *inner,
            HirType::Nothing => fallback.clone(),
            HirType::Error => HirType::Error,
            other => {
                let rule = format!(
                    "`unwrap_or` needs a value that may be nothing, not {}",
                    self.name(&other)
                );
                self.find_at(&["of"], Stage::Types, "types-19", rule, None);
                other
            }
        };
        let fallback = self.require(default, fallback, &|t| {
            assignable(t, &present) || ((t.has_domain() || present.has_domain()) && join(t, &present).is_some())
        });
        if assignable(&fallback, &present) {
            return present;
        }
        // A default of another domain, or of the base, widens the result to the base (R-IR-25).
        if (fallback.has_domain() || present.has_domain())
            && let Some(joined) = join(&fallback, &present)
        {
            return joined;
        }
        let rule = format!(
            "the default of `unwrap_or` is {}, but the value is {}",
            self.name(&fallback),
            self.name(&present)
        );
        self.find_at(&["default"], Stage::Types, "types-20", rule, None);
        present
    }

    /// The element type of a collection node's `list`, and the collection nesting inside the node's lambda (R-IR-17).
    /// Only lambdas nest (D-79): an op in `list` position runs once, so a flat pipeline is linear in cost.
    fn list_of(&mut self, node: &Node, list: &'a Node, depth: usize, nesting: usize) -> (HirType, usize) {
        let inside = nesting + 1;
        if inside > MAX_COLLECTION_NESTING && !self.too_nested {
            self.too_nested = true;
            self.find(
                Stage::Resources,
                "resources-6",
                format!(
                    "it nests list operations more than {MAX_COLLECTION_NESTING} deep inside one another's functions"
                ),
            );
        }
        let expected = match node {
            Node::Sort { key, .. }
                if self.inference.is_some() && matches!(list, Node::List { items, .. } if items.is_empty()) =>
            {
                let identity = matches!(&*key.body, Node::Local { name } if *name == key.param);
                match (identity, self.expected()) {
                    // An expected type cannot select the overload of an identity key (D-244).
                    (false, Some(ty @ HirType::List(_))) => Some(ty),
                    _ => Some(HirType::List(Box::new(HirType::Number))),
                }
            }
            _ => None,
        };
        let found = self.expected_child("list", list, depth, nesting, expected);
        let found = self.require(list, found, &|t| matches!(t, HirType::List(_)));
        if let Some(i) = &mut self.inference {
            i.flow.collection(node, list);
        }
        let element = match found {
            HirType::List(element) => *element,
            HirType::Error => HirType::Error,
            other => {
                let rule = format!("`{}` needs a list, not {}", node.kind(), self.name(&other));
                self.find_at(&["list"], Stage::Types, "types-21", rule, None);
                HirType::Error
            }
        };
        (element, inside)
    }

    /// The body of `func`, with its parameter bound to `element` (R-IR-04).
    fn lambda(&mut self, segment: &str, func: &'a Lambda, element: HirType, depth: usize, nesting: usize) -> HirType {
        self.path.push(segment.to_owned());
        let mark = self.scope.len();
        self.path.push("param".to_owned());
        self.bind(&func.param, element);
        self.path.pop();
        let ty = self.child("body", &func.body, depth, nesting);
        self.scope.truncate(mark);
        self.path.pop();
        ty
    }

    fn group_by(&mut self, node: &Node, list: &'a Node, func: &'a Lambda, depth: usize, nesting: usize) -> HirType {
        let (element, inside) = self.list_of(node, list, depth, nesting);
        let key = self.lambda("fn", func, element.clone(), depth, inside);
        let key = self.require_key(&func.body, key).erased();
        self.map_key(&key);
        HirType::Map(Box::new(key), Box::new(HirType::List(Box::new(element))))
    }

    fn require_key(&mut self, node: &Node, ty: HirType) -> HirType {
        self.require(node, ty, &|t| {
            matches!(t.widened(), HirType::Number | HirType::Text | HirType::Date)
        })
    }

    fn map_key(&mut self, key: &HirType) {
        if !matches!(
            key.widened(),
            HirType::Number | HirType::Text | HirType::Date | HirType::Error
        ) {
            self.find(
                Stage::Types,
                "types-map-key",
                format!(
                    "a map key must be {}, not {}",
                    if self.dates_available() {
                        "Number, Text or Date"
                    } else {
                        "Number or Text"
                    },
                    self.name(key)
                ),
            );
        }
    }

    fn map_lambda(&mut self, func: &'a MapLambda, element: HirType, depth: usize, nesting: usize) -> HirType {
        self.path.push("fn".to_owned());
        let mark = self.scope.len();
        self.path.push("param".to_owned());
        self.bind(&func.param, element);
        self.path.pop();
        let key = self.child("key", &func.key, depth, nesting);
        let key = self.require_key(&func.key, key).erased();
        let value = self.child("value", &func.value, depth, nesting);
        let value = if let Some(HirType::Map(_, expected)) = self.expected() {
            self.require_type(&func.value, value, Some(&expected))
        } else {
            value
        }
        .erased();
        self.map_key(&key);
        self.scope.truncate(mark);
        self.path.pop();
        HirType::Map(Box::new(key), Box::new(value))
    }

    fn map_lit(
        &mut self,
        node: &Node,
        key: &Type,
        value: &Type,
        entries: &'a [(Node, Node)],
        depth: usize,
        nesting: usize,
    ) -> HirType {
        let (key, value) = if self.inference.is_some() {
            let expected = match self.expected() {
                Some(HirType::Map(key, value)) => Some((*key, *value)),
                Some(HirType::Optional(inner)) => match *inner {
                    HirType::Map(key, value) => Some((*key, *value)),
                    _ => None,
                },
                _ => None,
            };
            let (key, value) = if let Some(expected) = expected {
                expected
            } else if let Some((first_key, value)) = entries.first() {
                self.path.push("entries".to_owned());
                self.path.push("0".to_owned());
                let key = self.child("0", first_key, depth, nesting);
                let key = self.require_key(first_key, key);
                let value = self.child("1", value, depth, nesting);
                self.path.pop();
                self.path.pop();
                (key, value)
            } else {
                (HirType::Nothing, HirType::Nothing)
            };
            let wire_key = body_type(self.program, &key).unwrap_or(Type::Nothing {});
            let wire_value = body_type(self.program, &value).unwrap_or(Type::Nothing {});
            if let Some(inference) = &mut self.inference {
                inference
                    .maps
                    .insert(std::ptr::from_ref(node) as usize, (wire_key, wire_value));
            }
            (key, value)
        } else {
            (self.resolve_at("key", key).erased(), self.resolve_at("value", value))
        };
        self.map_key(&key);
        self.path.push("entries".to_owned());
        if entries.len() > MAX_MAP_PAIRS {
            self.find(
                Stage::Structure,
                "structure-map-pairs",
                format!(
                    "this map has {} pairs; at most {MAX_MAP_PAIRS} are allowed",
                    entries.len()
                ),
            );
        }
        let mut joined = None;
        for (i, (k, v)) in entries.iter().enumerate() {
            self.path.push(i.to_string());
            let found_key = self.expected_child("0", k, depth, nesting, Some(key.clone()));
            let found_value = self.expected_child("1", v, depth, nesting, Some(value.clone()));
            let found_key = self.require_type(k, found_key, Some(&key));
            let found_value = self.require_type(v, found_value, Some(&value));
            if !compat(&found_key, &key) || !compat(&found_value, &value) {
                self.find(
                    Stage::Types,
                    "types-map-entry",
                    "a map pair does not match its annotations".to_owned(),
                );
            }
            joined = Some(match joined {
                None => found_value,
                Some(previous) => join(&previous, &found_value).unwrap_or_else(|| value.clone()),
            });
            self.path.pop();
        }
        self.path.pop();
        HirType::Map(Box::new(key), Box::new(joined.unwrap_or(value)))
    }

    /// A `fn` whose body must be a `Boolean` (`filter`, `find`, `all`, `any`; D-58).
    fn predicate(&mut self, node: &Node, func: &'a Lambda, element: HirType, depth: usize, nesting: usize) {
        let ty = self.lambda("fn", func, element, depth, nesting);
        let ty = self.require_type(&func.body, ty, Some(&HirType::Boolean));
        if !is(&ty, &HirType::Boolean) {
            let rule = format!(
                "the function of `{}` must give a Boolean, not {}",
                node.kind(),
                self.name(&ty)
            );
            self.find_at(&["fn", "body"], Stage::Types, "types-22", rule, None);
        }
    }

    /// `init: B` and a body of `B` give `B`.
    fn reduce(
        &mut self,
        node: &Node,
        list: &'a Node,
        init: &'a Node,
        func: &'a ReduceLambda,
        depth: usize,
        nesting: usize,
    ) -> HirType {
        let (element, inside) = self.list_of(node, list, depth, nesting);
        // `init` is an operand, like `list`: only the lambda is inside the node (D-79, D-195).
        let acc = self.expected_child("init", init, depth, nesting, self.expected());
        let nesting = inside;
        self.path.push("fn".to_owned());
        let mark = self.scope.len();
        self.path.push("acc".to_owned());
        self.bind(&func.acc, acc.clone());
        self.path.pop();
        self.path.push("param".to_owned());
        self.bind(&func.param, element);
        self.path.pop();
        let next = self.child("body", &func.body, depth, nesting);
        let next = self.require(&func.body, next, &|t| assignable(t, &acc));
        self.scope.truncate(mark);
        if !assignable(&next, &acc) {
            let rule = format!(
                "the function of `reduce` gives {}, but it starts from {}",
                self.name(&next),
                self.name(&acc)
            );
            self.find_at(&["body"], Stage::Types, "types-23", rule, None);
        }
        self.path.pop();
        acc
    }

    /// A `Number` key, or a `Date` key where Dates are available (R-IR-07, D-244).
    fn sort(&mut self, node: &Node, list: &'a Node, key: &'a Lambda, depth: usize, nesting: usize) -> HirType {
        let (element, nesting) = self.list_of(node, list, depth, nesting);
        let ty = self.lambda("key", key, element.clone(), depth, nesting);
        let ty = self.require(&key.body, ty, &|t| *t == HirType::Date || is(t, &HirType::Number));
        if ty == HirType::Date && !self.dates_available() {
            self.require_dates("`sort_by` with a Date key");
        } else if ty != HirType::Date && !is(&ty, &HirType::Number) {
            let wanted = if self.dates_available() {
                "a Number or a Date"
            } else {
                "a Number"
            };
            let (rule, help) = if *ty.widened() == HirType::Text {
                (
                    format!("`sort_by` can't sort by text yet; its key must give {wanted}"),
                    Some(
                        if self.dates_available() {
                            "sort by a number or date instead"
                        } else {
                            "sort by a number instead"
                        }
                        .to_owned(),
                    ),
                )
            } else {
                (
                    format!("the key of `sort_by` must give {wanted}, not {}", self.name(&ty)),
                    None,
                )
            };
            self.find_at(&["key", "body"], Stage::Types, "types-24", rule, help);
        }
        HirType::List(Box::new(element))
    }

    /// A `letfn` group (R-IR-31): only at the root of the body, with at least one function, its functions' names
    /// unique and none a record type, a domain, an input, a call binding or a built-in (D-195); every signature is known before any body is walked, so functions may call themselves
    /// and each other. Each body sees the inputs, the call bindings, its parameters and the group. The `body`'s type.
    fn letfn(&mut self, node: &'a Node, fns: &'a [LocalFn], body: &'a Node, depth: usize) -> HirType {
        if !self.root.is_some_and(|root| std::ptr::eq(root, node)) {
            self.find(
                Stage::Structure,
                "structure-8",
                "it has local functions (`letfn`) somewhere other than the root of the body".to_owned(),
            );
        }
        if fns.is_empty() {
            self.find_at(
                &["fns"],
                Stage::Structure,
                "structure-11",
                "it has a `letfn` with no functions".to_owned(),
                Some("write the body without `letfn`".to_owned()),
            );
        }
        let outer = std::mem::take(&mut self.group);
        self.path.push("fns".to_owned());
        for (i, func) in fns.iter().enumerate() {
            self.path.push(i.to_string());
            let name = func.name.as_str();
            let program = self.program;
            let declared = if program.types.iter().any(|r| r.name == name) {
                Some("a record type")
            } else if program.domains.iter().any(|d| d.name == name) {
                Some("a domain type")
            } else {
                None
            };
            if let Some(what) = declared {
                self.find_at(
                    &["name"],
                    Stage::Structure,
                    "structure-12",
                    format!("the local function `{name}` has the name of {what}"),
                    Some("give the function a name of its own".to_owned()),
                );
            }
            if fns.iter().take(i).any(|f| f.name == name) {
                self.find_at(
                    &["name"],
                    Stage::Structure,
                    "structure-9",
                    format!("it has two local functions called `{name}`"),
                    Some("give each function a name of its own".to_owned()),
                );
            }
            self.function_name(name);
            self.path.push("params".to_owned());
            let params = func
                .params
                .iter()
                .enumerate()
                .map(|(k, (_, ty))| {
                    self.path.push(k.to_string());
                    let ty = self.resolve_at("1", ty);
                    self.path.pop();
                    ty
                })
                .collect();
            self.path.pop();
            let output = self.resolve_at("output", &func.output);
            self.group.push((name, params, output));
            self.path.pop();
        }
        for (i, func) in fns.iter().enumerate() {
            self.path.push(i.to_string());
            self.function_body(i, func, depth);
            self.path.pop();
        }
        self.path.pop();
        let ty = self.expected_child("body", body, depth, 0, self.expected());
        self.group = outer;
        ty
    }

    /// A local function's name reuses no input, call binding or built-in (R-IR-31, R-IR-13).
    fn function_name(&mut self, name: &str) {
        let taken = if self.compiler_names {
            self.target.params.iter().any(|p| p.name == name)
        } else {
            self.inputs.iter().any(|(n, _)| *n == name)
        };
        let what = if taken {
            Some("an input")
        } else if self.local_binding(name).is_some() {
            Some("a call's result")
        } else if Builtin::lookup(name, self.versions.api_json()).is_some_and(|b| b.available(self.dates_available())) {
            Some("a built-in")
        } else if velme_builtins::effect_operations(true, self.versions.has_send_operations())
            .any(|op| op.name == name && op.signature.available(self.dates_available()))
        {
            Some("an effect operation")
        } else {
            None
        };
        if let Some(what) = what {
            self.find_at(
                &["name"],
                Stage::Names,
                "names-16",
                format!("the local function `{name}` has the name of {what}"),
                Some("give the function a name of its own".to_owned()),
            );
        }
    }

    /// The body of the `index`th function of the group, at `depth`: its parameters bound over the call bindings
    /// alone, nested at most [`MAX_FN_DEPTH`] deep (§7) and assignable to its output.
    fn function_body(&mut self, index: usize, func: &'a LocalFn, depth: usize) {
        let Some((_, params, output)) = self.group.get(index).cloned() else {
            return;
        };
        // Only the call bindings are in scope at the root, so nothing the caller binds is seen.
        let mark = self.scope.len();
        self.path.push("params".to_owned());
        for (k, ((name, _), ty)) in func.params.iter().zip(params).enumerate() {
            self.path.push(k.to_string());
            self.path.push("0".to_owned());
            self.bind(name, ty);
            self.path.pop();
            self.path.pop();
        }
        self.path.pop();
        let saved = (self.fn_root.replace(depth), self.fn_too_deep);
        self.fn_too_deep = false;
        let ty = self.expected_child("body", &func.body, depth, 0, Some(output.clone()));
        let ty = self.require_type(&func.body, ty, Some(&output));
        (self.fn_root, self.fn_too_deep) = (saved.0, self.fn_too_deep || saved.1);
        self.scope.truncate(mark);
        if !compat(&ty, &output) {
            let rule = format!(
                "the local function `{}` gives {}, but it says it gives {}",
                func.name,
                self.name(&ty),
                self.name(&output)
            );
            self.find_at(&["body"], Stage::Types, "types-33", rule, None);
        }
    }

    /// An `apply` of a function of the group, one argument per parameter, each assignable to it (R-IR-32): the
    /// function's output.
    fn apply(&mut self, name: &str, args: &'a [Node], depth: usize, nesting: usize) -> HirType {
        let function = self.group.iter().find(|(n, ..)| *n == name).cloned();
        self.path.push("args".to_owned());
        let found: Vec<HirType> = args
            .iter()
            .enumerate()
            .map(|(i, arg)| {
                let expected = function.as_ref().and_then(|(_, params, _)| params.get(i).cloned());
                let ty = self.expected_child(&i.to_string(), arg, depth, nesting, expected.clone());
                self.require_type(arg, ty, expected.as_ref())
            })
            .collect();
        self.path.pop();
        let Some((_, params, output)) = function else {
            let help = did_you_mean(name, self.group.iter().map(|(n, ..)| *n));
            self.find_at(
                &["fn"],
                Stage::Names,
                "names-17",
                format!("there's no local function called `{name}` here"),
                help,
            );
            return HirType::Error;
        };
        if params.len() != found.len() {
            let rule = format!(
                "the local function `{name}` takes {} inputs, not {}",
                params.len(),
                found.len()
            );
            self.find(Stage::Types, "types-31", rule);
            return output;
        }
        for (i, (arg, param)) in found.iter().zip(&params).enumerate() {
            if !compat(arg, param) {
                let rule = format!(
                    "input {i} of the local function `{name}` is {}, but it takes {}",
                    self.name(arg),
                    self.name(param)
                );
                self.find_at(&["args", &i.to_string()], Stage::Types, "types-32", rule, None);
            }
        }
        output
    }

    fn effect(&mut self, name: &str, args: &'a [Node], depth: usize, nesting: usize) -> HirType {
        self.path.push("args".to_owned());
        let found: Vec<_> = args
            .iter()
            .enumerate()
            .map(|(i, arg)| self.expected_child(&i.to_string(), arg, depth, nesting, None))
            .collect();
        self.path.pop();
        let Some(op) =
            velme_builtins::effect_operations(true, self.versions.has_send_operations()).find(|op| op.name == name)
        else {
            self.find_at(
                &["op"],
                Stage::Names,
                "names-18",
                format!("there's no effect operation called `{name}`"),
                None,
            );
            return HirType::Error;
        };
        if !op.signature.available(self.dates_available()) {
            self.require_dates(&format!("`{name}`"));
            return HirType::Error;
        }
        let table = &self.program.types;
        let Some(result) = self.retry(args, &found, &|ts| signature_output(&op.signature, ts, table)) else {
            self.find(Stage::Types, "types-36", format!("`{name}` can't take those inputs"));
            return HirType::Error;
        };
        if !self.goal.effects.iter().any(|effect| effect == op.capability) {
            self.find_at(
                &["op"],
                Stage::Capabilities,
                "capabilities-1",
                format!(
                    "`{}` tried to use `{}`, which goals aren't allowed to use.",
                    self.target.name, op.capability
                ),
                None,
            );
            self.about(Subject::Capability(op.capability));
        }
        result
    }

    /// A built-in of the catalog, matched against its signatures in order (`language/14`, D-63).
    fn builtin(&mut self, name: &str, args: &'a [Node], depth: usize, nesting: usize) -> HirType {
        let dates = self.dates_available();
        let api = self.versions.api_json();
        self.path.push("args".to_owned());
        let mut found: Vec<HirType> = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let expected = self
                .inference
                .as_ref()
                .and_then(|_| {
                    if name == "get"
                        && i == 2
                        && let Some(HirType::Map(_, value)) = found.first()
                    {
                        return Some((**value).clone());
                    }
                    if i == 0 {
                        match (name, self.expected()) {
                            ("at", Some(ty)) => return Some(HirType::List(Box::new(ty))),
                            ("slice", Some(ty @ HirType::List(_))) => return Some(ty),
                            ("minimum" | "maximum", _) if matches!(arg, Node::List { items, .. } if items.is_empty()) =>
                            {
                                // An empty list has no evidence for the Date overload (D-244).
                                return Some(HirType::List(Box::new(HirType::Number)));
                            }
                            _ => {}
                        }
                    }
                    fixed_builtin_parameter(name, args.len(), i, dates, api)
                })
                .or_else(|| {
                    if self.checking() && dates {
                        signature_parameter(builtin_signatures(name, args.len(), dates, api), &found)
                            .filter(expects_date)
                    } else {
                        None
                    }
                });
            let ty = self.expected_child(&i.to_string(), arg, depth, nesting, expected);
            if matches!(name, "minimum" | "maximum")
                && matches!(&ty, HirType::List(of) if **of == HirType::Nothing)
                && self.is_empty_list(arg)
            {
                found.push(HirType::List(Box::new(HirType::Number)));
            } else {
                found.push(ty);
            }
        }
        self.path.pop();
        if name == "encode_json" && found.iter().any(contains_map_or_entry) {
            self.find(
                Stage::Types,
                "types-map-json",
                "`encode_json` cannot encode a map or dict item".to_owned(),
            );
            return HirType::Error;
        }
        if name == "contains" && matches!(found.first(), Some(HirType::List(item)) if contains_map(item)) {
            self.help(
                Stage::Types,
                "types-map-contains",
                "a list containing maps cannot be searched by equality".to_owned(),
                Some("compare `m.keys()` and the values you need instead".to_owned()),
            );
            return HirType::Error;
        }
        if matches!(name, "at" | "slice") {
            let help = match found.first().map(HirType::widened) {
                Some(HirType::Map(..)) => Some("use `m.get(k)` or `m.get(k, default)`"),
                Some(HirType::Text) => Some("Text can't be indexed: use `split`, `startswith` or `replace`"),
                _ => None,
            };
            if let Some(help) = help {
                self.help(
                    Stage::Types,
                    "types-26",
                    format!("`{name}` requires a list"),
                    Some(help.to_owned()),
                );
                return HirType::Error;
            }
        }
        if self.versions.api_json()
            && name == "encode_json"
            && args.len() == 2
            && !matches!(args.get(1), Some(Node::Literal {value,..}) if matches!(value.decoded(), Some(velme_builtins::Value::Text(mode)) if mode.as_ref()=="omit_nothing"))
        {
            self.help(
                Stage::Types,
                "types-26",
                "`encode_json` needs the literal \"omit_nothing\"".to_owned(),
                None,
            );
            return HirType::Error;
        }
        if let Some(mode) = args.get(2).filter(|_| name == "round" && args.len() == 3) {
            let valid = matches!(mode, Node::Literal { value, .. }
                if matches!(value.decoded(), Some(velme_builtins::Value::Text(mode)) if velme_builtins::ROUND_MODES.contains(&mode.as_ref())));
            if !valid {
                self.help(
                    Stage::Types,
                    "types-26",
                    "`round` needs a literal rounding mode".to_owned(),
                    Some(format!("use one of: {}", velme_builtins::ROUND_MODES.join(", "))),
                );
                return HirType::Error;
            }
        }
        let Some(builtin) = Builtin::lookup(name, self.versions.api_json()).filter(|b| b.in_ir) else {
            let help = did_you_mean(
                name,
                velme_builtins::catalog(self.versions.api_json())
                    .filter(|b| b.in_ir)
                    .map(|b| b.name),
            );
            self.find_at(
                &["name"],
                Stage::Names,
                "names-11",
                format!("there's no built-in called `{name}`"),
                help,
            );
            self.about(Subject::Builtin(name.to_owned()));
            return HirType::Error;
        };
        if !builtin.signatures.iter().any(|s| s.in_ir && s.available(dates)) {
            self.require_dates(&format!("`{name}`"));
            return HirType::Error;
        }
        if let Some(parsing) = builtin.function.and_then(|f| f.date_pattern(args.len()))
            && !matches!(args.get(1), Some(Node::Literal { ty: Type::Text {}, value })
                if value.json().as_str().is_some_and(|pattern| velme_builtins::DatePattern::new(pattern, parsing).is_some()))
        {
            self.find_at(
                &["args", "1"],
                Stage::Types,
                "types-26",
                format!("`{name}` needs a valid literal Text pattern"),
                Some(velme_builtins::DatePattern::HELP.to_owned()),
            );
            return HirType::Error;
        }
        if name == "decode_json" {
            let rule = "`decode_json` is written as a `decode` node, not a built-in call".to_owned();
            self.find_at(&["name"], Stage::Types, "types-25", rule, None);
            return HirType::Error;
        }
        let takes_function = |shape: &Shape| matches!(shape, Shape::Lambda(..) | Shape::MapLambda(..));
        if builtin
            .signatures
            .iter()
            .filter(|s| s.in_ir)
            .any(|s| s.params.iter().any(takes_function))
        {
            let rule = format!("`{name}` takes a function, so it is written as a `{name}` node, not a built-in call");
            self.find_at(&["name"], Stage::Types, "types-25", rule, None);
            return HirType::Error;
        }
        let table = &self.program.types;
        if let Some(ty) = self.retry(args, &found, &|ts| {
            builtin
                .signatures
                .iter()
                .filter(|s| s.in_ir && s.available(dates))
                .find_map(|s| signature_output(s, ts, table))
        }) {
            return ty;
        }
        // A parameter every signature of this arity fixes to Date takes a Date or nothing else (R-TYP-37): the catalog
        // says which, so no name list (P6d2 fix 3).
        let same_arity: Vec<_> = builtin
            .signatures
            .iter()
            .filter(|s| s.in_ir && s.available(dates) && s.params.len() == found.len())
            .collect();
        if let Some(wrong) = (0..found.len()).find(|&i| {
            !same_arity.is_empty()
                && same_arity
                    .iter()
                    .all(|s| matches!(s.params.get(i), Some(velme_builtins::Shape::Date)))
                && found.get(i).is_some_and(|ty| !is(ty, &HirType::Date))
        }) {
            let help = match found.get(wrong) {
                Some(HirType::Text) => Some("write `date(2026, 3, 20)`".to_owned()),
                // A `Date?` is a Date that may be missing (P6d2 fix 4).
                Some(HirType::Optional(inner)) if matches!(**inner, HirType::Date) => Some(
                    "`unwrap_or` it first (`unwrap_or(parse_date(…), date(2026, 3, 20))`) or check it for nothing"
                        .to_owned(),
                ),
                _ => None,
            };
            self.help(Stage::Types, "types-15", format!("`{name}` takes a Date"), help);
            return HirType::Error;
        }
        let rule = if builtin
            .signatures
            .iter()
            .any(|s| s.in_ir && s.params.len() == found.len())
        {
            let listed: Vec<String> = found.iter().map(|t| self.name(t)).collect();
            format!("`{name}` can't take ({})", listed.join(", "))
        } else {
            let arities: Vec<String> = builtin
                .signatures
                .iter()
                .filter(|s| s.in_ir)
                .map(|s| s.params.len().to_string())
                .collect();
            format!("`{name}` takes {} inputs, not {}", arities.join(" or "), found.len())
        };
        let help = if name == "to_text" {
            match found.first() {
                Some(HirType::Optional(_)) => Some("`unwrap_or` it first".to_owned()),
                Some(HirType::Boolean) => Some(format!(
                    "`to_text` takes a Number{}; pick the text with `if`",
                    if dates { ", Text or Date" } else { " or Text" }
                )),
                _ => None,
            }
        } else {
            None
        };
        let code = if dates && name == "to_text" && matches!(found.as_slice(), [HirType::Boolean]) {
            "types-15"
        } else {
            "types-26"
        };
        self.help(Stage::Types, code, rule, help);
        HirType::Error
    }
}

fn contains_map(ty: &HirType) -> bool {
    match ty {
        HirType::Map(..) => true,
        HirType::Entry(key, value) => contains_map(key) || contains_map(value),
        HirType::List(inner) | HirType::Optional(inner) | HirType::Domain(_, inner) => contains_map(inner),
        _ => false,
    }
}

fn contains_map_or_entry(ty: &HirType) -> bool {
    match ty {
        HirType::Map(..) | HirType::Entry(..) => true,
        HirType::List(inner) | HirType::Optional(inner) | HirType::Domain(_, inner) => contains_map_or_entry(inner),
        _ => false,
    }
}

#[derive(Default)]
struct Inference {
    types: BTreeMap<usize, HirType>,
    /// The types of the expressions `types` has as unknown for a fault in them.
    behind: BTreeMap<usize, HirType>,
    requested_types: BTreeMap<String, HirType>,
    lists: BTreeMap<usize, Type>,
    maps: BTreeMap<usize, (Type, Type)>,
    untyped: Vec<String>,
    rewrites: Vec<Rewrite>,
    flow: narrowing::Flow,
    joins: narrowing::Joins,
    #[cfg(test)]
    visits: usize,
}

/// Whether `ty` is a type inference knows, down to the items of a list.
fn known(ty: &HirType) -> bool {
    match ty {
        HirType::Error => false,
        HirType::List(item) => known(item),
        _ => true,
    }
}

/// The one type of `a` and `b`, where an unknown one is the other.
fn one_type(a: &HirType, b: &HirType) -> Option<HirType> {
    match (a, b) {
        (HirType::Error, ty) | (ty, HirType::Error) => Some(ty.clone()),
        (HirType::List(x), HirType::List(y)) if !known(a) || !known(b) => {
            Some(HirType::List(Box::new(one_type(x, y)?)))
        }
        _ if a.erased() == b.erased() => join(a, b),
        _ => None,
    }
}

/// Sets list element types with the validator's per-kind typing; returns only untyped-list pointers (R-SYNTH-58).
pub fn infer_list_types(body: &mut Node, request: &Request<'_>) -> Vec<String> {
    infer_types(body, request, std::iter::empty()).untyped
}

/// What [`infer_types`] found, each place a JSON pointer.
#[derive(Debug, Clone, Default)]
pub struct Inferred {
    /// The lists with no type, in pre-order.
    pub untyped: Vec<String>,
    /// The types of the expressions asked for; `Error` for one with no resolved type.
    pub types: BTreeMap<String, HirType>,
    /// List joins and present values, each operand before its use (R-SYNTH-89).
    pub rewrites: Vec<Rewrite>,
}

/// Infers collection types, resolves the types of the expressions at `pointers`, and finds the rewrites of R-SYNTH-89.
pub fn infer_types(body: &mut Node, request: &Request<'_>, pointers: impl IntoIterator<Item = String>) -> Inferred {
    let requested_types = pointers.into_iter().map(|path| (path, HirType::Error)).collect();
    let inference = run_inference(body, request, requested_types);
    set_list_types(body, &inference.lists, &inference.maps);
    // The traversal may visit a typed sibling first; the public findings are in IR pre-order.
    let order = list_pointers(body);
    let untyped: std::collections::BTreeSet<_> = inference.untyped.into_iter().collect();
    Inferred {
        untyped: order.into_iter().filter(|p| untyped.contains(p)).collect(),
        types: inference.requested_types,
        rewrites: inference.rewrites,
    }
}

fn run_inference(body: &Node, request: &Request<'_>, requested_types: BTreeMap<String, HirType>) -> Inference {
    let Some(target) = request.program.goals.get(request.goal.0) else {
        return Inference {
            requested_types,
            ..Inference::default()
        };
    };
    let versions = Versions::select(request.program.version(), &target.effects);
    let holder = Goal {
        ir_version: versions.ir.to_owned(),
        builtins_version: versions.builtins.to_owned(),
        goal: target.name.clone(),
        effects: target.effects.clone(),
        types: BTreeMap::new(),
        domains: BTreeMap::new(),
        inputs: Vec::new(),
        output: Type::Nothing {},
        calls: Vec::new(),
        body: Node::Local { name: String::new() },
    };
    {
        let mut validator = Validator::new(
            request.program,
            target,
            &holder,
            versions,
            request.calls,
            request.origin,
            Vec::new(),
        );
        validator.compiler_names = true;
        for (i, binding) in target.names() {
            let ty = target.name_type(i).cloned().unwrap_or(HirType::Error);
            validator.scope.push(LocalBinding::new(&binding.name, ty));
        }
        validator.expected = Some(target.output.clone());
        validator.inference = Some(Inference {
            requested_types,
            ..Inference::default()
        });
        validator.path.push("body".to_owned());
        validator.root = Some(body);
        let ty = validator.expr(body, 1, 0);
        validator.require_type(body, ty, Some(&target.output));
        let mut inference = validator.inference.unwrap_or_default();
        inference.finish_joins();
        #[cfg(test)]
        let inference = Inference {
            visits: validator.nodes,
            ..inference
        };
        inference
    }
}

fn set_list_types(node: &mut Node, lists: &BTreeMap<usize, Type>, maps: &BTreeMap<usize, (Type, Type)>) {
    let inferred = lists.get(&(std::ptr::from_ref(node) as usize)).cloned();
    let inferred_map = maps.get(&(std::ptr::from_ref(node) as usize)).cloned();
    match node {
        Node::List { of, items } => {
            if let Some(ty) = inferred {
                *of = ty;
            }
            for item in items {
                set_list_types(item, lists, maps);
            }
        }
        Node::Record { fields, .. } => {
            for value in fields.values_mut() {
                set_list_types(value, lists, maps);
            }
        }
        Node::FieldGet { of, .. } | Node::Narrow { of, .. } => {
            set_list_types(of, lists, maps);
            if let Node::Narrow { default, .. } = node {
                set_list_types(default, lists, maps);
            }
        }
        Node::BinaryOp { left, right, .. } => {
            set_list_types(left, lists, maps);
            set_list_types(right, lists, maps);
        }
        Node::UnaryOp { arg, .. } | Node::Decode { text: arg, .. } => set_list_types(arg, lists, maps),
        Node::Let { bind, body } => {
            for (_, value) in bind {
                set_list_types(value, lists, maps);
            }
            set_list_types(body, lists, maps);
        }
        Node::Condition { cond, then, otherwise } => {
            set_list_types(cond, lists, maps);
            set_list_types(then, lists, maps);
            set_list_types(otherwise, lists, maps);
        }
        Node::MapLit {
            key, value, entries, ..
        } => {
            if let Some((k, v)) = inferred_map {
                *key = k;
                *value = v;
            }
            for (key, value) in entries {
                set_list_types(key, lists, maps);
                set_list_types(value, lists, maps);
            }
        }
        Node::ToMap { list, func, .. } => {
            set_list_types(list, lists, maps);
            set_list_types(&mut func.key, lists, maps);
            set_list_types(&mut func.value, lists, maps);
        }
        Node::Map { list, func, .. }
        | Node::GroupBy { list, func }
        | Node::Filter { list, func }
        | Node::Find { list, func }
        | Node::All { list, func }
        | Node::Any { list, func }
        | Node::Sort { list, key: func, .. } => {
            set_list_types(list, lists, maps);
            set_list_types(&mut func.body, lists, maps);
        }
        Node::Reduce { list, init, func } => {
            set_list_types(list, lists, maps);
            set_list_types(init, lists, maps);
            set_list_types(&mut func.body, lists, maps);
        }
        Node::Builtin { args, .. } | Node::Effect { args, .. } | Node::Apply { args, .. } => {
            for arg in args {
                set_list_types(arg, lists, maps);
            }
        }
        Node::LetFn { fns, body } => {
            for func in fns {
                set_list_types(&mut func.body, lists, maps);
            }
            set_list_types(body, lists, maps);
        }
        Node::Call(call) => {
            for arg in &mut call.args {
                set_list_types(arg, lists, maps);
            }
        }
        Node::Literal { .. } | Node::Input { .. } | Node::Local { .. } => {}
    }
}

fn list_pointers(body: &Node) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![("/body".to_owned(), body)];
    while let Some((path, node)) = stack.pop() {
        let mut children = Vec::new();
        match node {
            Node::List { items, .. } => {
                out.push(path.clone());
                for (i, item) in items.iter().enumerate() {
                    children.push((format!("{path}/items/{i}"), item));
                }
            }
            Node::Record { fields, .. } => {
                for (name, value) in fields {
                    children.push((
                        format!("{path}/fields/{}", name.replace('~', "~0").replace('/', "~1")),
                        value,
                    ));
                }
            }
            Node::MapLit { entries, .. } => {
                for (i, (key, value)) in entries.iter().enumerate() {
                    children.push((format!("{path}/entries/{i}/0"), key));
                    children.push((format!("{path}/entries/{i}/1"), value));
                }
            }
            Node::ToMap { list, func, .. } => {
                children.push((format!("{path}/list"), &**list));
                children.push((format!("{path}/fn/key"), &*func.key));
                children.push((format!("{path}/fn/value"), &*func.value));
            }
            Node::FieldGet { of, .. } => children.push((format!("{path}/of"), &**of)),
            Node::Decode { text, .. } => children.push((format!("{path}/text"), &**text)),
            Node::BinaryOp { left, right, .. } => {
                children.push((format!("{path}/left"), &**left));
                children.push((format!("{path}/right"), &**right));
            }
            Node::UnaryOp { arg, .. } => children.push((format!("{path}/arg"), &**arg)),
            Node::Let { bind, body } => {
                for (i, (_, v)) in bind.iter().enumerate() {
                    children.push((format!("{path}/bind/{i}/1"), v));
                }
                children.push((format!("{path}/body"), &**body));
            }
            Node::Condition { cond, then, otherwise } => {
                children.push((format!("{path}/cond"), &**cond));
                children.push((format!("{path}/then"), &**then));
                children.push((format!("{path}/else"), &**otherwise));
            }
            Node::Narrow { of, default } => {
                children.push((format!("{path}/of"), &**of));
                children.push((format!("{path}/default"), &**default));
            }
            Node::Map { list, func, .. }
            | Node::GroupBy { list, func }
            | Node::Filter { list, func }
            | Node::Find { list, func }
            | Node::All { list, func }
            | Node::Any { list, func }
            | Node::Sort { list, key: func, .. } => {
                children.push((format!("{path}/list"), &**list));
                children.push((
                    format!(
                        "{path}/{}/body",
                        if matches!(node, Node::Sort { .. }) { "key" } else { "fn" }
                    ),
                    &*func.body,
                ));
            }
            Node::Reduce { list, init, func } => {
                children.push((format!("{path}/list"), &**list));
                children.push((format!("{path}/init"), &**init));
                children.push((format!("{path}/fn/body"), &*func.body));
            }
            Node::Builtin { args, .. } | Node::Effect { args, .. } | Node::Apply { args, .. } => {
                for (i, arg) in args.iter().enumerate() {
                    children.push((format!("{path}/args/{i}"), arg));
                }
            }
            Node::LetFn { fns, body } => {
                for (i, func) in fns.iter().enumerate() {
                    children.push((format!("{path}/fns/{i}/body"), &func.body));
                }
                children.push((format!("{path}/body"), &**body));
            }
            Node::Call(_) | Node::Literal { .. } | Node::Input { .. } | Node::Local { .. } => {}
        }
        stack.extend(children.into_iter().rev());
    }
    out
}

/// The rows of `name` in the goal's catalog, which `api` selects.
fn builtin_signatures(name: &str, arity: usize, dates: bool, api: bool) -> impl Iterator<Item = &'static Signature> {
    Builtin::lookup(name, api)
        .into_iter()
        .flat_map(|builtin| builtin.signatures.iter())
        .filter(move |s| s.in_ir && s.available(dates) && s.params.len() == arity)
}

/// Grammar 4 only infers list types from parameters that are fixed across overloads (R-SYNTH-58).
fn fixed_builtin_parameter(name: &str, arity: usize, index: usize, dates: bool, api: bool) -> Option<HirType> {
    fn fixed(shape: &Shape) -> Option<HirType> {
        match shape {
            Shape::Number => Some(HirType::Number),
            Shape::Date => Some(HirType::Date),
            Shape::Text => Some(HirType::Text),
            Shape::Boolean => Some(HirType::Boolean),
            Shape::List(of) => Some(HirType::List(Box::new(fixed(of)?))),
            Shape::Optional(of) => Some(optional(fixed(of)?)),
            Shape::T
            | Shape::U
            | Shape::V
            | Shape::Lambda(..)
            | Shape::MapLambda(..)
            | Shape::Record(_)
            | Shape::Map(..)
            | Shape::Entry(..) => None,
        }
    }
    let mut signatures = builtin_signatures(name, arity, dates, api);
    let first = fixed(signatures.next()?.params.get(index)?)?;
    signatures
        .all(|s| s.params.get(index).and_then(fixed).as_ref() == Some(&first))
        .then_some(first)
}

fn expects_date(ty: &HirType) -> bool {
    *ty == HirType::Date || matches!(ty, HirType::Optional(inner) if **inner == HirType::Date)
}

/// The record types in `ty`, a record domain's underlying record included, each once, in the order first met.
fn records_in(ty: &HirType, out: &mut Vec<TypeId>) {
    match ty {
        HirType::Optional(inner) | HirType::List(inner) | HirType::Domain(_, inner) => records_in(inner, out),
        HirType::Record(id) if !out.contains(id) => out.push(*id),
        _ => {}
    }
}

/// `ty` is `wanted`, or a domain of it (R-TYP-30), or already has a finding.
fn is(ty: &HirType, wanted: &HirType) -> bool {
    *ty == HirType::Error || ty.widened() == wanted
}

/// `T?`, where `T??` is `T?` (§2.1).
fn optional(ty: HirType) -> HirType {
    match ty {
        HirType::Optional(_) | HirType::Error => ty,
        other => HirType::Optional(Box::new(other)),
    }
}

/// The wire spelling of an operator, from its serde mapping (CC-CONST-03).
fn wire<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(s)) => s,
        _ => String::new(),
    }
}

/// Whether a validator of version `own` reads version `found`: the same compatibility unit — `MAJOR`, or
/// `MAJOR.MINOR` while `MAJOR` is 0 (D-85) — and a minor no newer (R-IR-22).
fn readable(found: &str, own: &str) -> bool {
    matches!(
        (major_minor(found), major_minor(own)),
        (Some((major, minor)), Some((own_major, own_minor)))
            if major == own_major && (minor == own_minor || (major > 0 && minor < own_minor))
    )
}

/// `MAJOR.MINOR` as numbers (R-IR-22).
fn major_minor(version: &str) -> Option<(u64, u64)> {
    let (major, minor) = version.split_once('.')?;
    // One spelling per number, since the compatibility unit is compared as text (D-85): no leading zero.
    let number = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0')))
            .then(|| s.parse().ok())
            .flatten()
    };
    Some((number(major)?, number(minor)?))
}

#[cfg(test)]
mod tests {
    #[test]
    fn ac_synth_59_ten_thousand_nodes_are_typed_once() {
        let source = "language: velme/0.3\n\ngoal G() -> List<Number>:\n    plan: \"Return numbers.\"\n";
        let (program, diagnostics) = velme_sema::analyze(&velme_sema::SourceFile::new("test.velme", source));
        assert!(diagnostics.is_empty());
        let program = program.expect("program");
        let items = (0..9_999)
            .map(|_| super::Node::Literal {
                ty: super::Type::Number {},
                value: serde_json::json!(1).into(),
            })
            .collect();
        let body = super::Node::List {
            of: super::Type::Text {},
            items,
        };
        let request = super::Request {
            program: &program,
            goal: velme_sema::hir::GoalId(0),
            calls: &[],
            origin: super::Origin::Candidate,
        };
        let inference = super::run_inference(&body, &request, Default::default());
        assert_eq!(inference.types.len(), 10_000);
        assert_eq!(inference.visits, 10_000);
        assert!(inference.untyped.is_empty());
    }

    use super::readable;

    /// R-IR-22, D-85: a validator reads its own compatibility unit — `MAJOR`, or `MAJOR.MINOR` while `MAJOR` is 0 — at
    /// a minor no newer than its own.
    #[test]
    fn versions_are_read_within_their_compatibility_unit() {
        for (found, own, read) in [
            ("0.1", "0.1", true),
            ("0.0", "0.1", false),
            ("0.2", "0.1", false),
            ("1.0", "1.2", true),
            ("1.2", "1.2", true),
            ("1.3", "1.2", false),
            ("2.0", "1.2", false),
            ("1.0", "0.1", false),
            ("1", "1.0", false),
            ("0.01", "0.1", false),
            ("00.1", "0.1", false),
            ("01.0", "1.0", false),
            ("1.00", "1.0", false),
            ("1.0", "01.0", false),
        ] {
            assert_eq!(readable(found, own), read, "{found} by {own}");
        }
    }
}
