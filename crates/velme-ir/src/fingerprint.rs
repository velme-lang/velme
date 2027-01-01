//! Fingerprints (`runtime/32` §2, D-11, D-26): BLAKE3 over canonical JSON (D-21), written `b3:<hex>`.
//!
//! Each key hashes a small JSON document built here, never a Rust type's derived serialization, so a compiler refactor
//! cannot change a key (R-ART-04): operators are their surface spelling, and the only serialized types are the IR's own
//! (`Type`, `RecordType`), whose form is the versioned IR schema (`compiler/21` R-IR-20). The goal source enters as
//! normalized structure (R-ART-23, D-81).
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value as Json, json};
use velme_builtins::limits::{
    MAX_LIST_SIZE, MAX_OUTPUT_BYTES, MAX_RECURSION_DEPTH, MAX_RUN_FUEL, MAX_RUN_OUTPUT_BYTES, SCRATCH_STACK_BYTES,
};
use velme_diagnostics::Diagnostic;
use velme_sema::LanguageVersion;
use velme_sema::hir::{self, DomainId, DomainRule, Expr, ExprKind, GoalId, Program, Type as HirType, TypeId};

use crate::lower::{Tables, domain_entry, ir_type, number};
use crate::node::{Node, RecordField, RecordType, Type};
use crate::{CanonicalError, Versions, to_canonical_string};

/// How a fingerprint is written: `b3:` then 64 lowercase hex digits (`runtime/32` §2).
const PREFIX: &str = "b3:";

/// A BLAKE3 hash, written `b3:<hex>`: a signature, a key, an artifact address or an execution id (`runtime/32` §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fingerprint([u8; blake3::OUT_LEN]);

impl Fingerprint {
    /// The hash of `bytes`, e.g. of an artifact file (R-ART-10).
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Fingerprint(*blake3::hash(bytes).as_bytes())
    }

    /// The hash of `value`'s canonical JSON (R-IR-21).
    pub fn of<T: Serialize + ?Sized>(value: &T) -> Result<Self, CanonicalError> {
        to_canonical_string(value).map(|text| Self::of_bytes(text.as_bytes()))
    }

    /// The 64 hex digits, without `b3:`.
    pub fn hex(&self) -> String {
        blake3::Hash::from_bytes(self.0).to_hex().to_string()
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{PREFIX}{}", self.hex())
    }
}

/// Text that is not a `b3:` fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintError(String);

impl fmt::Display for FingerprintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not `{PREFIX}` followed by 64 lowercase hex digits", self.0)
    }
}

impl std::error::Error for FingerprintError {}

impl FromStr for Fingerprint {
    type Err = FingerprintError;

    /// Reads `b3:<hex>`. Only the lowercase spelling is accepted, so each fingerprint has one written form.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.strip_prefix(PREFIX)
            .filter(|hex| hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            .and_then(|hex| blake3::Hash::from_hex(hex).ok())
            .map(|hash| Fingerprint(*hash.as_bytes()))
            .ok_or_else(|| FingerprintError(text.to_owned()))
    }
}

impl Serialize for Fingerprint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Fingerprint {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(de::Error::custom)
    }
}

/// The signature of `goal`: its name, inputs, output and every record type they reach (`runtime/32` §2). It is what
/// a parent's `Call.goal_signature` and keys hold for this goal, never its artifact (D-11, R-ART-02).
pub fn signature(program: &Program, goal: GoalId) -> Result<Fingerprint, Diagnostic> {
    let goal = program.goals.get(goal.0).ok_or_else(Diagnostic::internal_error)?;
    signature_of(program, goal).ok_or_else(Diagnostic::internal_error)
}

/// The `contract_key` of `goal`: its normalized source, its children's signatures, the language version and the IR and
/// builtins compatibility units (`runtime/32` §2, D-26, D-85). It decides lock staleness and seeds generated inputs.
pub fn contract_key(program: &Program, goal: GoalId) -> Result<Fingerprint, Diagnostic> {
    let goal = program.goals.get(goal.0).ok_or_else(Diagnostic::internal_error)?;
    Contract {
        program,
        goal: Some(goal),
    }
    .document()
    .and_then(|doc| Fingerprint::of(&doc).ok())
    .ok_or_else(Diagnostic::internal_error)
}

/// The most examples and checks together that [`extends_contract`] takes for added, which bounds it to 44 hashes.
const MAX_ADDED: usize = 8;

/// Whether `older` is the `contract_key` that `goal` had before some examples, checks or both, at most eight together,
/// were added at the end of its lists, and nothing else changed (`runtime/32` R-ART-31, D-386). `false` for the current
/// key itself.
pub fn extends_contract(program: &Program, goal: GoalId, older: Fingerprint) -> Result<bool, Diagnostic> {
    let goal = program.goals.get(goal.0).ok_or_else(Diagnostic::internal_error)?;
    let contract = Contract {
        program,
        goal: Some(goal),
    };
    // An added check can name a type the shorter document doesn't (D-410), so each is put together with its own.
    let declarations = |added: usize| {
        let kept = goal.checks.get(..goal.checks.len().checked_sub(added)?)?;
        contract.declarations(goal, kept)?
    };
    contract
        .document()
        .and_then(|doc| extends(doc, older, declarations))
        .ok_or_else(Diagnostic::internal_error)
}

/// Whether the `contract_key` of `goal` holds declarations its signature doesn't (R-ART-23, D-410), so that a type only
/// its checks or conditions name can make it stale.
pub fn contract_names_types(program: &Program, goal: GoalId) -> bool {
    program.goals.get(goal.0).is_some_and(|goal| {
        Contract {
            program,
            goal: Some(goal),
        }
        .declarations(goal, &goal.checks)
        .is_some_and(|declarations| declarations.is_some())
    })
}

/// [`extends_contract`] on the current document, which is written once: each shorter one is put together from its parts.
fn extends(mut doc: Json, older: Fingerprint, declarations: impl Fn(usize) -> Option<Json>) -> Option<bool> {
    // It sorts between `checks` and `examples`, so it is put back there.
    doc.as_object_mut()?.remove("declarations");
    let mut take = |list: &str| {
        let items = doc.get_mut(list)?.as_array_mut()?;
        let texts: Option<Vec<String>> = items.iter().map(|item| to_canonical_string(item).ok()).collect();
        items.clear();
        texts
    };
    let (checks, examples) = (take("checks")?, take("examples")?);
    let rest = to_canonical_string(&doc).ok()?;
    // The quotes of a key inside a text are escaped, so only the document's own keys match. Canonical JSON sorts them;
    // whatever stands between the two stays there.
    let (head, rest) = rest.split_once(r#""checks":[]"#)?;
    let (between, tail) = rest.split_once(r#""examples":[]"#)?;
    for added in 1..=MAX_ADDED {
        for added_checks in 0..=added {
            let kept = |list: &[String], added: usize| Some(list.get(..list.len().checked_sub(added)?)?.join(","));
            let (Some(checks), Some(examples)) = (kept(&checks, added_checks), kept(&examples, added - added_checks))
            else {
                continue;
            };
            let declarations = match declarations(added_checks) {
                Some(nodes) => format!(r#""declarations":{},"#, to_canonical_string(&nodes).ok()?),
                None => String::new(),
            };
            let text = format!(r#"{head}"checks":[{checks}]{between}{declarations}"examples":[{examples}]{tail}"#);
            if Fingerprint::of_bytes(text.as_bytes()) == older {
                return Some(true);
            }
        }
    }
    Some(false)
}

/// What a synthesis run adds to a `contract_key` to make its `synthesis_key` (`runtime/32` §2). None of it decides
/// whether an artifact is valid, only whether a stored one can be reused (R-ART-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Synthesis<'a> {
    /// The provider's input version: the `prompt_version`, or an external backend's `request_version`.
    pub input_version: &'a str,
    /// The compiler's version; only its `MAJOR.MINOR` enters the key (R-ART-04).
    pub compiler_version: &'a str,
    /// The provider id.
    pub provider: &'a str,
    /// The model id: Ollama's `<model>@<digest>`, or an external backend's `backend_version` (`compiler/22` §3).
    pub model: &'a str,
}

/// The `synthesis_key` of a goal with `contract_key`, synthesized as `synthesis` says: the artifact-store lookup key
/// and replay fixture name (`runtime/32` §2).
pub fn synthesis_key(contract_key: Fingerprint, synthesis: &Synthesis<'_>) -> Result<Fingerprint, Diagnostic> {
    let doc = json!({
        "contract_key": contract_key,
        "input_version": synthesis.input_version,
        "compiler": major_minor(synthesis.compiler_version),
        "provider": synthesis.provider,
        "model": synthesis.model,
    });
    Fingerprint::of(&doc).map_err(|_| Diagnostic::internal_error())
}

/// The `execution_id` of `artifact` run with children whose execution ids are `children`, in binding order: the
/// exact tree identity (`runtime/32` §2). Unlike the keys, it changes when a child's artifact does (R-ART-02).
pub fn execution_id(artifact: Fingerprint, children: &[Fingerprint]) -> Fingerprint {
    // Canonical by construction: the keys are in order, and a fingerprint's text needs no escaping.
    let children: Vec<String> = children.iter().map(|c| format!("\"{c}\"")).collect();
    let doc = format!(r#"{{"artifact":"{artifact}","children":[{}]}}"#, children.join(","));
    Fingerprint::of_bytes(doc.as_bytes())
}

/// The compatibility unit of a `MAJOR.MINOR` version (D-85): `MAJOR`, or `MAJOR.MINOR` while `MAJOR` is 0, as Cargo
/// reads versions. Versions of one unit read each other's artifacts; a new unit makes them stale.
pub fn compatibility(version: &str) -> &str {
    match version.split_once('.') {
        Some(("0", _)) => major_minor(version),
        Some((major, _)) => major,
        None => version,
    }
}

/// `MAJOR.MINOR` of a `MAJOR.MINOR.PATCH` version, so a patch release changes no key (R-ART-04).
fn major_minor(version: &str) -> &str {
    let Some((major, rest)) = version.split_once('.') else {
        return version;
    };
    let minor = rest.split(['.', '-', '+']).next().unwrap_or(rest);
    version.get(..major.len() + 1 + minor.len()).unwrap_or(version)
}

/// The signature document (R-ART-26): `goal`, `inputs`, `output` and `types` as before domains, and `domains` only
/// when the goal reaches one, so a domain-free goal keeps its key (R-ART-27).
fn signature_of(program: &Program, goal: &hir::Goal) -> Option<Fingerprint> {
    Fingerprint::of(&signature_doc(program, goal)?).ok()
}

/// The JSON document whose hash is [`signature`] (R-ART-26), for golden tests (AC-ART-16).
#[doc(hidden)]
pub fn signature_document(program: &Program, goal: GoalId) -> Option<Json> {
    signature_doc(program, program.goals.get(goal.0)?)
}

/// R-ART-26 signature heads in selection order with a single shared declaration graph. `condition` stands for each
/// domain's condition: [`normalized_condition`] is many times its source.
pub fn signature_documents(
    program: &Program,
    roots: &[GoalId],
    condition: impl Fn(&Expr) -> Option<Json>,
) -> Option<Json> {
    let mut reach = Reach::new(Reachability::Contract);
    let mut goals = Vec::with_capacity(roots.len());
    for id in roots {
        let goal = program.goals.get(id.0)?;
        goals.push(signature_head(program, goal, &mut reach)?);
    }
    let domains = reach.domain_nodes(program, &condition)?;
    Some(json!({"goals": goals, "types": reach.types(program)?, "domains": domains}))
}

/// The normalized source of a domain's `condition` (R-ART-26).
pub fn normalized_condition(program: &Program, condition: &Expr) -> Option<Json> {
    Contract { program, goal: None }.expr(condition)
}

fn signature_head(program: &Program, goal: &hir::Goal, reach: &mut Reach) -> Option<Json> {
    let inputs = goal
        .params
        .iter()
        .map(|p| Some(json!([p.name, sig_type(program, &p.ty)?])))
        .collect::<Option<Vec<_>>>()?;
    for ty in goal.params.iter().map(|p| &p.ty).chain([&goal.output]) {
        reach.ty(program, ty)?;
    }
    Some(json!({"goal":goal.name,"inputs":inputs,"output":sig_type(program,&goal.output)?}))
}

fn signature_doc(program: &Program, goal: &hir::Goal) -> Option<Json> {
    let mut reach = Reach::new(Reachability::Contract);
    let mut doc = signature_head(program, goal, &mut reach)?;
    doc.as_object_mut()?
        .insert("types".into(), json!(reach.types(program)?));
    if !goal.effects.is_empty()
        && let Some(map) = doc.as_object_mut()
    {
        map.insert("effects".to_owned(), json!(goal.effects));
    }
    if !reach.domains.is_empty()
        && let Some(map) = doc.as_object_mut()
    {
        map.insert(
            "domains".to_owned(),
            Json::Array(reach.domain_nodes(program, &|e| normalized_condition(program, e))?),
        );
    }
    Some(doc)
}

/// The declaration hash of domain `id` (R-ART-26, for R-SYNTH-65): its normalized declaration and every declaration
/// it reaches through fields, its base and its condition's constructors, each once, without itself, in name order.
pub fn declaration_hash(program: &Program, id: DomainId) -> Result<Fingerprint, Diagnostic> {
    declaration_document(program, id)
        .and_then(|doc| Fingerprint::of(&doc).ok())
        .ok_or_else(Diagnostic::internal_error)
}

/// The JSON document whose hash is [`declaration_hash`] (R-ART-26), for golden tests.
#[doc(hidden)]
pub fn declaration_document(program: &Program, id: DomainId) -> Option<Json> {
    let normalize = &|e: &Expr| normalized_condition(program, e);
    let mut reach = Reach::new(Reachability::Contract);
    reach.domain_parts(program, id)?;
    let mut dependencies: Vec<(&str, Json)> = reach
        .records
        .iter()
        .map(|r| {
            let record = program.record(*r)?;
            Some((record.name.as_str(), record_node(program, record)?))
        })
        .collect::<Option<_>>()?;
    // A constructor cycle can reach the root again; it is the `declaration`, never its own dependency.
    for d in reach.domains.iter().filter(|d| **d != id) {
        let domain = program.domain(*d)?;
        dependencies.push((domain.name.as_str(), domain_node(program, domain, normalize)?));
    }
    dependencies.sort_by(|a, b| a.0.cmp(b.0));
    let declaration = domain_node(program, program.domain(id)?, normalize)?;
    let dependencies: Vec<Json> = dependencies.into_iter().map(|(_, node)| node).collect();
    Some(json!({"declaration": declaration, "dependencies": dependencies}))
}

/// A type in a signature: exactly the IR's own serialization, a domain written `{"t": "Domain", "name": …}`
/// (R-ART-26), so domain-free signatures keep their D1 bytes (R-ART-27).
fn sig_type(program: &Program, ty: &HirType) -> Option<Json> {
    serde_json::to_value(ir_type(program, ty)?).ok()
}

/// `[[name, type], …]` (or `[name, type, key]` for an explicit JSON key, R-ART-26) of `fields`.
fn field_nodes(program: &Program, fields: &[hir::FieldDef]) -> Option<Json> {
    fields
        .iter()
        .map(|f| {
            let ty = sig_type(program, &f.ty)?;
            Some(match &f.json_key {
                Some(key) => json!([f.name, ty, key]),
                None => json!([f.name, ty]),
            })
        })
        .collect::<Option<Vec<_>>>()
        .map(Json::Array)
}

/// A plain record's declaration node.
fn record_node(program: &Program, record: &hir::RecordType) -> Option<Json> {
    Some(json!({"name": record.name, "fields": field_nodes(program, &record.fields)?}))
}

/// A domain's full normalized declaration (R-ART-26): name, then `base` and `one_of` or `where`; a record domain has
/// its `fields` instead of a base. `normalize` gives the condition's member.
fn domain_node(program: &Program, domain: &hir::DomainType, normalize: &dyn Fn(&Expr) -> Option<Json>) -> Option<Json> {
    let mut node = serde_json::Map::new();
    node.insert("name".to_owned(), json!(domain.name));
    match &domain.base {
        HirType::Record(id) => {
            node.insert("fields".to_owned(), field_nodes(program, &program.record(*id)?.fields)?);
        }
        base => {
            node.insert("base".to_owned(), sig_type(program, base)?);
        }
    }
    match &domain.rule {
        DomainRule::OneOf { members } => node.insert("one_of".to_owned(), json!(members)),
        DomainRule::Where { condition } => node.insert("where".to_owned(), normalize(condition)?),
    };
    Some(Json::Object(node))
}

/// The domain whose underlying record is `id`, if any (R-TYP-28).
fn record_domain(program: &Program, id: TypeId) -> Option<DomainId> {
    program
        .domains
        .iter()
        .position(|d| d.base == HirType::Record(id))
        .map(DomainId)
}

/// Which declarations a type reaches: the IR's tables or a signature's (`compiler/21` R-IR-24, `runtime/32` R-ART-26).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reachability {
    /// The IR's `types` and `domains` (R-IR-01): records and domains through fields and domain bases, a record
    /// domain's underlying record included; domain conditions aren't shipped in IR, so their constructors reach nothing.
    Ir,
    /// A signature's and a declaration hash's (R-ART-26), and the prompt's Types (`compiler/22` R-SYNTH-60): also the
    /// records the constructors in domain conditions name, transitively; a record domain stands for its underlying
    /// record, which isn't listed again.
    Contract,
}

/// The declarations some types reach, by [`Reachability`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Declarations {
    /// The record types.
    pub records: BTreeSet<TypeId>,
    /// The domain types.
    pub domains: BTreeSet<DomainId>,
}

/// The declarations `roots` reach under `reachability`: the one reachability every IR table, signature and prompt
/// uses. `None` for HIR [`velme_sema::analyze`] doesn't return.
pub fn declarations<'p>(
    program: &'p Program,
    roots: impl IntoIterator<Item = &'p HirType>,
    reachability: Reachability,
) -> Option<Declarations> {
    let mut reach = Reach::new(reachability);
    for ty in roots {
        reach.ty(program, ty)?;
    }
    Some(reach.into_declarations())
}

/// The declarations a signature, a declaration or an IR goal reaches (R-ART-26, R-IR-01): records through fields, and
/// domains through fields and bases, transitively; for a contract also through the record constructors in their
/// conditions.
struct Reach {
    reachability: Reachability,
    records: BTreeSet<TypeId>,
    domains: BTreeSet<DomainId>,
    /// Those in the sets whose parts are still to be walked. A source can chain more records than the browser's stack
    /// has room for, so the walk isn't recursive.
    pending: Vec<Declared>,
}

enum Declared {
    Record(TypeId),
    Domain(DomainId),
}

impl Reach {
    fn new(reachability: Reachability) -> Self {
        Reach {
            reachability,
            records: BTreeSet::new(),
            domains: BTreeSet::new(),
            pending: Vec::new(),
        }
    }

    fn into_declarations(self) -> Declarations {
        Declarations {
            records: self.records,
            domains: self.domains,
        }
    }

    fn ty(&mut self, program: &Program, ty: &HirType) -> Option<()> {
        self.found(program, ty);
        self.settle(program)
    }

    /// What domain `id` refers to.
    fn domain_parts(&mut self, program: &Program, id: DomainId) -> Option<()> {
        self.visit_domain(program, id)?;
        self.settle(program)
    }

    /// Walks every pending declaration, and those its parts find.
    fn settle(&mut self, program: &Program) -> Option<()> {
        while let Some(declared) = self.pending.pop() {
            match declared {
                Declared::Record(id) => {
                    for field in &program.record(id)?.fields {
                        self.found(program, &field.ty);
                    }
                }
                Declared::Domain(id) => self.visit_domain(program, id)?,
            }
        }
        Some(())
    }

    fn found(&mut self, program: &Program, ty: &HirType) {
        let mut ty = ty;
        while let HirType::Optional(inner) | HirType::List(inner) = ty {
            ty = inner;
        }
        match ty {
            // A map's values, and its keys, are reached like a list's items (R-ART-26).
            HirType::Map(key, value) | HirType::Entry(key, value) => {
                self.found(program, key);
                self.found(program, value);
            }
            HirType::Domain(id, _) => self.domain(*id),
            HirType::Record(id) => match record_domain(program, *id) {
                Some(domain) => self.domain(domain),
                None => self.record(*id),
            },
            _ => {}
        }
    }

    fn record(&mut self, id: TypeId) {
        if self.records.insert(id) {
            self.pending.push(Declared::Record(id));
        }
    }

    fn domain(&mut self, id: DomainId) {
        if self.domains.insert(id) {
            self.pending.push(Declared::Domain(id));
        }
    }

    fn visit_domain(&mut self, program: &Program, id: DomainId) -> Option<()> {
        let domain = program.domain(id)?;
        if let HirType::Record(record) = &domain.base {
            if self.reachability == Reachability::Ir {
                self.records.insert(*record);
            }
            for field in &program.record(*record)?.fields {
                self.found(program, &field.ty);
            }
        }
        if self.reachability == Reachability::Contract
            && let DomainRule::Where { condition } = &domain.rule
        {
            self.constructors(program, condition);
        }
        Some(())
    }

    fn constructors(&mut self, program: &Program, e: &Expr) {
        if let ExprKind::Record { record, .. } = &e.kind {
            self.found(program, &HirType::Record(*record));
        }
        if let ExprKind::Decode { target, .. } = &e.kind {
            self.found(program, target);
        }
        for child in children(e) {
            self.constructors(program, child);
        }
    }

    fn named_record(&mut self, program: &Program, name: &str) -> Option<()> {
        let id = program.types.iter().position(|record| record.name == name)?;
        self.record(TypeId(id));
        self.settle(program)
    }

    fn decode_type(&mut self, program: &Program, ty: &Type) -> Option<()> {
        match ty {
            Type::Record { name } => self.named_record(program, name)?,
            Type::Domain { name } => {
                let id = program.domains.iter().position(|domain| domain.name == *name)?;
                self.domain(DomainId(id));
                self.settle(program)?;
            }
            Type::Optional { of } | Type::List { of } => self.decode_type(program, of)?,
            Type::Map { key, value } | Type::Entry { key, value } => {
                self.decode_type(program, key)?;
                self.decode_type(program, value)?;
            }
            _ => {}
        }
        Some(())
    }

    /// The `types` member: each plain record as `{"fields": …}`, by name.
    fn types(&self, program: &Program) -> Option<BTreeMap<String, Json>> {
        self.records
            .iter()
            .map(|id| {
                let record = program.record(*id)?;
                Some((
                    record.name.clone(),
                    json!({"fields": field_nodes(program, &record.fields)?}),
                ))
            })
            .collect()
    }

    /// The `domains` member: each domain's node, in name order.
    fn domain_nodes(&self, program: &Program, normalize: &dyn Fn(&Expr) -> Option<Json>) -> Option<Vec<Json>> {
        let mut nodes = self
            .domains
            .iter()
            .map(|d| {
                let domain = program.domain(*d)?;
                Some((domain.name.as_str(), domain_node(program, domain, normalize)?))
            })
            .collect::<Option<Vec<_>>>()?;
        nodes.sort_by(|a, b| a.0.cmp(b.0));
        Some(nodes.into_iter().map(|(_, node)| node).collect())
    }
}

/// The direct subexpressions of `e`.
fn children(e: &Expr) -> Vec<&Expr> {
    match &e.kind {
        ExprKind::Builtin { args: items, .. } | ExprKind::Record { fields: items, .. } | ExprKind::List { items } => {
            items.iter().collect()
        }
        ExprKind::Field { base, .. } | ExprKind::Project { base, .. } => vec![base],
        ExprKind::Decode { text, .. } => vec![text],
        ExprKind::Unary { operand, .. } | ExprKind::IsEmpty { operand, .. } | ExprKind::IsWhole { operand, .. } => {
            vec![operand]
        }
        ExprKind::Binary { lhs, rhs, .. } => vec![lhs, rhs],
        ExprKind::If { condition, then } => vec![condition, then],
        ExprKind::Quantified { collection, body, .. } => vec![collection, body],
        ExprKind::Number { .. }
        | ExprKind::Text { .. }
        | ExprKind::Date { .. }
        | ExprKind::Bool { .. }
        | ExprKind::Nothing
        | ExprKind::Input { .. }
        | ExprKind::Binding { .. }
        | ExprKind::Result
        | ExprKind::Value
        | ExprKind::Item
        | ExprKind::Var { .. } => Vec::new(),
    }
}

/// The IR's `types` and `domains` of a goal whose inputs, output and calls' signatures are `roots`, by name
/// (`compiler/21` R-IR-01, R-IR-24).
pub(crate) fn tables<'p>(program: &'p Program, roots: impl IntoIterator<Item = &'p HirType>) -> Option<Tables> {
    let reached = declarations(program, roots, Reachability::Ir)?;
    declaration_tables(program, reached)
}

/// Tables for an expression in the source domain pass. Its constructors and decoders need declarations at runtime.
pub(crate) fn expression_tables(program: &Program, node: &Node) -> Option<Tables> {
    let mut reach = Reach::new(Reachability::Ir);
    for node in node.preorder() {
        match node {
            Node::Record { ty, .. } => reach.named_record(program, ty)?,
            Node::Decode { ty, .. } => reach.decode_type(program, ty)?,
            _ => {}
        }
    }
    declaration_tables(program, reach.into_declarations())
}

fn declaration_tables(program: &Program, reached: Declarations) -> Option<Tables> {
    let types = reached
        .records
        .iter()
        .map(|id| {
            let record = program.record(*id)?;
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
                .collect::<Option<_>>()?;
            Some((record.name.clone(), RecordType::new(fields)))
        })
        .collect::<Option<_>>()?;
    let domains = reached
        .domains
        .iter()
        .map(|id| {
            let domain = program.domain(*id)?;
            Some((domain.name.clone(), domain_entry(program, domain)?))
        })
        .collect::<Option<_>>()?;
    Some((types, domains))
}

/// The normalized source of one goal, or of a domain condition with no goal. `None` anywhere below means HIR that
/// [`velme_sema::analyze`] doesn't return.
struct Contract<'p> {
    program: &'p Program,
    goal: Option<&'p hir::Goal>,
}

impl<'p> Contract<'p> {
    fn document(&self) -> Option<Json> {
        let goal = self.goal?;
        // A `for` binding adds its list, not its item name, which never reaches `calls` (R-ART-23, D-194); any other
        // binding's document is unchanged.
        let call = |b: &hir::Binding| {
            let callee = self.program.goals.get(b.callee.0)?;
            let mut doc = json!({
                "binding": b.name,
                "goal": callee.name,
                "goal_signature": signature_of(self.program, callee)?,
                "args": self.exprs(&b.args)?,
            });
            if let (Some(each), Some(map)) = (&b.each, doc.as_object_mut()) {
                map.insert("for".to_owned(), json!({"list": self.expr(&each.list)?}));
            }
            Some(doc)
        };
        // A gate block holds its form, its `when` arms in source order with their conditions, and its `otherwise`
        // arm, omitted when it has none (R-ART-23).
        let mut calls = Vec::new();
        let mut written = None;
        for b in &goal.bindings {
            let Some(arm) = b.arm else {
                calls.push(call(b)?);
                continue;
            };
            if written == Some(arm.gate) {
                continue;
            }
            written = Some(arm.gate);
            let gate = goal.gates.get(arm.gate)?;
            let lines = |k: usize| {
                goal.bindings
                    .iter()
                    .filter(|l| l.arm.is_some_and(|a| a.gate == arm.gate && a.arm == k))
                    .map(call)
                    .collect::<Option<Vec<_>>>()
            };
            let arms = gate
                .conds
                .iter()
                .enumerate()
                .map(|(k, cond)| Some(json!({"cond": self.expr(cond)?, "calls": lines(k)?})))
                .collect::<Option<Vec<_>>>()?;
            let mut block = serde_json::Map::new();
            block.insert("form".to_owned(), json!(gate.form.as_str()));
            block.insert("arms".to_owned(), Json::Array(arms));
            if gate.otherwise {
                block.insert("otherwise".to_owned(), Json::Array(lines(gate.conds.len())?));
            }
            calls.push(Json::Object(block));
        }
        let examples = goal
            .examples
            .iter()
            .map(|e| {
                let mut document = json!({"args": self.exprs(&e.args)?, "expected": self.expr(&e.expected)?});
                if !e.given.is_empty() {
                    let stubs = e
                        .given
                        .iter()
                        .map(|s| {
                            Some(json!({"args": self.exprs(&s.args)?, "op": s.op, "result": self.expr(&s.result)?}))
                        })
                        .collect::<Option<Vec<_>>>()?;
                    document
                        .as_object_mut()?
                        .insert("given".into(), serde_json::Value::Array(stubs));
                }
                Some(document)
            })
            .collect::<Option<Vec<_>>>()?;
        let versions = Versions::select(self.program.version(), &goal.effects);
        let mut document = json!({
            "signature": signature_of(self.program, goal)?,
            "plan": goal.plan,
            "calls": calls,
            "checks": self.exprs(&goal.checks)?,
            "examples": examples,
            "budget": budget_document(&goal.budget, &Caps::SYSTEM),
            "language_version": self.program.language_version,
            "ir_compatibility": compatibility(versions.ir),
            "builtins_compatibility": compatibility(versions.builtins),
        });
        if let Some(declarations) = self.declarations(goal, &goal.checks)? {
            document
                .as_object_mut()?
                .insert("declarations".to_owned(), declarations);
        }
        Some(document)
    }

    /// The `declarations` member (R-ART-23, D-410), only under `velme/0.6`: the normalized declaration of every record
    /// and domain that a constructor or decode target in `checks` or in a condition reaches, nested ones too, and the
    /// signature doesn't, in type-name order. `Some(None)` when there is none.
    fn declarations(&self, goal: &hir::Goal, checks: &[Expr]) -> Option<Option<Json>> {
        if self.program.version() != LanguageVersion::V06 {
            return Some(None);
        }
        let program = self.program;
        let mut signed = Reach::new(Reachability::Contract);
        for ty in goal.params.iter().map(|p| &p.ty).chain([&goal.output]) {
            signed.ty(program, ty)?;
        }
        let mut named = Reach::new(Reachability::Contract);
        for e in checks.iter().chain(goal.gates.iter().flat_map(|gate| &gate.conds)) {
            named.constructors(program, e);
        }
        named.settle(program)?;
        let mut nodes = named
            .records
            .difference(&signed.records)
            .map(|id| {
                let record = program.record(*id)?;
                Some((record.name.as_str(), record_node(program, record)?))
            })
            .chain(named.domains.difference(&signed.domains).map(|id| {
                let domain = program.domain(*id)?;
                let normalize = |e: &Expr| normalized_condition(program, e);
                Some((domain.name.as_str(), domain_node(program, domain, &normalize)?))
            }))
            .collect::<Option<Vec<_>>>()?;
        nodes.sort_by(|a, b| a.0.cmp(b.0));
        Some((!nodes.is_empty()).then(|| Json::Array(nodes.into_iter().map(|(_, node)| node).collect())))
    }

    fn exprs(&self, exprs: &[Expr]) -> Option<Vec<Json>> {
        exprs.iter().map(|e| self.expr(e)).collect()
    }

    fn expr(&self, expr: &Expr) -> Option<Json> {
        let goal = self.goal;
        Some(match &expr.kind {
            ExprKind::Number { text } => json!({"kind": "number", "value": number(text)?}),
            ExprKind::Text { value } | ExprKind::Date { value, .. } => json!({"kind": "text", "value": value}),
            ExprKind::Bool { value } => json!({"kind": "bool", "value": value}),
            ExprKind::Nothing => json!({"kind": "nothing"}),
            ExprKind::Input { index } => json!({"kind": "input", "name": goal?.params.get(*index)?.name}),
            ExprKind::Binding { index } => json!({"kind": "binding", "name": goal?.bindings.get(*index)?.name}),
            ExprKind::Result => json!({"kind": "result"}),
            ExprKind::Value => json!({"kind": "value"}),
            ExprKind::Item => json!({"kind": "item"}),
            // Keys keep the surface `is whole` node (R-ART-23), never its `floor` lowering.
            ExprKind::IsWhole { operand, negated } => {
                json!({"kind": "is_whole", "operand": self.expr(operand)?, "negated": negated})
            }
            ExprKind::Var { depth } => json!({"kind": "var", "depth": depth}),
            ExprKind::Builtin { name, args } => json!({"kind": "builtin", "name": name, "args": self.exprs(args)?}),
            ExprKind::Record { record, fields } => {
                let record = self.program.record(*record)?;
                let fields = record
                    .fields
                    .iter()
                    .zip(fields)
                    .map(|(def, value)| Some(json!([def.name, self.expr(value)?])))
                    .collect::<Option<Vec<_>>>()?;
                json!({"kind": "record", "type": record.name, "fields": fields})
            }
            ExprKind::List { items } => json!({"kind": "list", "items": self.exprs(items)?}),
            ExprKind::Decode { text, target } => {
                json!({"kind": "decode", "text": self.expr(text)?, "as": sig_type(self.program, target)?})
            }
            ExprKind::Field { base, field } => json!({
                "kind": "field",
                "base": self.expr(base)?,
                "field": self.field_name(&base.ty, *field)?,
            }),
            ExprKind::Project { base, field } => {
                let element = match strip_optional(&base.ty) {
                    HirType::List(element) => element.widened(),
                    _ => return None,
                };
                json!({"kind": "project", "base": self.expr(base)?, "field": self.field_name(element, *field)?})
            }
            ExprKind::Unary { op, operand } => {
                json!({"kind": "unary", "op": op.as_str(), "operand": self.expr(operand)?})
            }
            ExprKind::Binary { op, lhs, rhs } => {
                json!({"kind": "binary", "op": op.as_str(), "lhs": self.expr(lhs)?, "rhs": self.expr(rhs)?})
            }
            ExprKind::IsEmpty { operand, negated } => {
                json!({"kind": "is_empty", "operand": self.expr(operand)?, "negated": negated})
            }
            ExprKind::If { condition, then } => {
                json!({"kind": "if", "condition": self.expr(condition)?, "then": self.expr(then)?})
            }
            // The variable's name is left out: it is `var` at this depth wherever it is used.
            ExprKind::Quantified {
                quantifier,
                collection,
                body,
                ..
            } => json!({
                "kind": "quantified",
                "quantifier": quantifier.as_str(),
                "collection": self.expr(collection)?,
                "body": self.expr(body)?,
            }),
        })
    }

    /// The name of field `index` of the record or Date that `ty` holds.
    fn field_name(&self, ty: &HirType, index: usize) -> Option<&'p str> {
        match strip_optional(ty).widened() {
            HirType::Date => hir::DATE_FIELDS.get(index).copied(),
            HirType::Record(id) => Some(self.program.record(*id)?.fields.get(index)?.name.as_str()),
            _ => None,
        }
    }
}

/// `T` of `T?`, or `ty` itself.
fn strip_optional(ty: &HirType) -> &HirType {
    match ty {
        HirType::Optional(inner) => inner,
        other => other,
    }
}

/// The system caps a goal's `budget` line can't change, each of which still decides how its code runs (R-ART-23).
struct Caps {
    max_list_size: u64,
    max_output_bytes: u64,
    max_run_fuel: u64,
    max_run_output_bytes: u64,
    max_recursion_depth: u64,
    scratch_stack_bytes: u64,
}

impl Caps {
    const SYSTEM: Caps = Caps {
        max_list_size: MAX_LIST_SIZE,
        max_output_bytes: MAX_OUTPUT_BYTES,
        max_run_fuel: MAX_RUN_FUEL,
        max_run_output_bytes: MAX_RUN_OUTPUT_BYTES,
        max_recursion_depth: MAX_RECURSION_DEPTH,
        scratch_stack_bytes: SCRATCH_STACK_BYTES,
    };
}

/// The effective limits of a goal with `budget`, so a change to a system cap reaches every goal that doesn't lower
/// it: built field by field, never from a derived serialization (R-ART-23, D-181, D-182, D-188).
fn budget_document(budget: &hir::Budget, caps: &Caps) -> Json {
    json!({
        "max_fuel": budget.max_fuel,
        "max_memory": budget.max_memory,
        "max_goal_calls": budget.max_goal_calls,
        "max_call_depth": budget.max_call_depth,
        "max_list_size": caps.max_list_size,
        "max_output_bytes": caps.max_output_bytes,
        "max_run_fuel": caps.max_run_fuel,
        "max_run_output_bytes": caps.max_run_output_bytes,
        "max_recursion_depth": caps.max_recursion_depth,
        "scratch_stack_bytes": caps.scratch_stack_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use velme_sema::{SourceFile, analyze};

    /// AC-ART-21: the budget document holds `max_run_fuel`, `max_run_output_bytes`, `max_recursion_depth` and
    /// `scratch_stack_bytes` at their system values, and a change to any one of them changes the document's hash, so
    /// the golden `contract_key` (`tests/fingerprint.rs`) pins them all (R-ART-23).
    #[test]
    fn ac_art_21_each_run_time_cap_enters_the_budget_document() {
        let budget = hir::Budget::SYSTEM;
        let system = budget_document(&budget, &Caps::SYSTEM);
        assert_eq!(system["max_run_fuel"], json!(5_000_000_000_u64));
        assert_eq!(system["max_run_output_bytes"], json!(256_u64 << 20));
        assert_eq!(system["max_recursion_depth"], json!(256));
        assert_eq!(system["scratch_stack_bytes"], json!(16_u64 << 20));
        let hash = |caps: &Caps| Fingerprint::of(&budget_document(&budget, caps)).expect("hashes");
        let changed: [fn(&mut Caps); 4] = [
            |c| c.max_run_fuel -= 1,
            |c| c.max_run_output_bytes -= 1,
            |c| c.max_recursion_depth -= 1,
            |c| c.scratch_stack_bytes -= 1,
        ];
        for change in changed {
            let mut caps = Caps::SYSTEM;
            change(&mut caps);
            assert_ne!(hash(&caps), hash(&Caps::SYSTEM));
        }
    }

    /// P14e1 review A4: the proof holds for a document with a key between `checks` and `examples`, and a text that spells
    /// either key is not taken for it.
    #[test]
    fn p14e1_a4_the_cases_need_not_be_neighbours_in_the_document() {
        let doc = |checks: &[i64], examples: &[i64], domain: &str| {
            json!({"budget": r#""checks":[],"examples":[]"#, "checks": checks, "domain": domain, "examples": examples,
                   "plan": r#""checks":[]"#})
        };
        let spelled = r#""examples":[]"#;
        let older = |doc: &Json| Fingerprint::of(doc).expect("hashes");
        let now = || doc(&[1, 2], &[3, 4], spelled);
        let none = |_| None;
        assert_eq!(extends(now(), older(&doc(&[1], &[3], spelled)), none), Some(true));
        assert_eq!(extends(now(), older(&doc(&[1], &[3], "other")), none), Some(false));
        assert_eq!(extends(now(), older(&doc(&[2], &[3], spelled)), none), Some(false));
    }

    /// P4d1 review F3, F4: a `for` line's contract document holds its surface list path, not the `unwrap_or` a `when`
    /// arm's narrowing lowers it to, and no item name (R-ART-23, D-194).
    #[test]
    fn p4d1_f4_a_narrowed_for_list_keeps_its_surface_path_in_the_contract_document() {
        let source = "language: velme/0.3

goal Small(t: Number) -> Number:
    plan: \"Add one to t.\"

goal Each(ns: List<Number>?) -> List<Number>?:
    call:
        when ns is not empty:
            rs = for c in ns: Small(c)
    plan: \"Return rs.\"
";
        let (program, _) = analyze(&SourceFile::new("test.velme", source));
        let program = program.expect("a program");
        let goal = program.goals.iter().find(|g| g.name == "Each").expect("Each");
        let doc = Contract {
            program: &program,
            goal: Some(goal),
        }
        .document()
        .expect("a document");
        let text = doc.to_string();
        assert!(
            text.contains(r#""for":{"list":{"kind":"input","name":"ns"}}"#),
            "{text}"
        );
        assert!(!text.contains("unwrap_or") && !text.contains("\"c\""), "{text}");
    }

    #[test]
    fn dates_keep_a_text_literal_in_the_contract_document() {
        let source = r#"language: velme/0.4
goal Later(due: Date) -> List<Date?>:
    plan: "Read the date."
    check:
        - due.year >= 2026
        - due >= "2026-01-01"
    examples:
        - Later("2026-01-01") == ["2026-01-02", nothing]
"#;
        let (program, diags) = analyze(&SourceFile::new("test.velme", source));
        let program = program.unwrap_or_else(|| panic!("{diags:#?}"));
        let doc = Contract {
            program: &program,
            goal: program.goals.first(),
        }
        .document()
        .expect("a Date contract document");
        let text = doc.to_string();
        assert_eq!(
            doc["examples"][0]["args"][0],
            json!({"kind":"text", "value":"2026-01-01"})
        );
        assert!(text.contains(r#""field":"year""#), "{text}");
        let sig = signature_document(&program, GoalId(0)).expect("a Date signature document");
        assert_eq!(
            to_canonical_string(&sig).expect("canonical signature"),
            r#"{"goal":"Later","inputs":[["due",{"t":"Date"}]],"output":{"of":{"of":{"t":"Date"},"t":"Optional"},"t":"List"},"types":{}}"#
        );
    }

    /// R-ART-26: a map's value types are reached as a list's items are. No source declares a map yet, so the type is
    /// built here.
    #[test]
    fn ac_art_31_p16c_arch_map_values_are_reached() {
        let (program, _) = analyze(&SourceFile::new("t.velme", "type A:\n    x: Number\n"));
        let program = program.expect("checks");
        let record = HirType::Record(TypeId(0));
        let map = HirType::Map(Box::new(HirType::Text), Box::new(HirType::List(Box::new(record))));
        let mut reach = Reach::new(Reachability::Contract);
        reach.ty(&program, &map).expect("walks");
        assert!(reach.records.contains(&TypeId(0)));
    }
}
