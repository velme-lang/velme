//! Loading a goal's locked artifact (`runtime/32` R-ART-10, R-ART-14): the artifact is trusted only once its bytes,
//! its manifest and its IR have all been checked against the lock and the current source (D-46).

use std::collections::BTreeMap;
use std::fmt;

use velme_builtins::limits::MAX_CALL_DEPTH;
use velme_check::calls;
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_ir::{
    CallNode, Fingerprint, IR_VERSION, Node, Origin, Request, Type, ValidIr, compatibility, contract_key, ir_type,
    signature, to_canonical_string, validate,
};
use velme_sema::hir::{self, GoalId, Program};

use crate::artifact::{Artifact, Manifest};
use crate::clock::RebuildBudget;
use crate::lock::{Entry, Lock};
use crate::plan::replay_goal;
use crate::registry::Registry;
use crate::store::{LoadError, Store};

/// A goal's locked artifact, checked as `velme run` needs (R-ART-10): its bytes hash to its address, its manifest
/// agrees with its lock entry and the current source, and its IR validates. It is not re-verified (D-46).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedGoal {
    /// The artifact's address.
    pub artifact: Fingerprint,
    /// How it was produced.
    pub manifest: Manifest,
    /// Its IR.
    pub ir: ValidIr,
}

/// Loads just the graph reachable from `root` through the old artifacts' recorded calls (R-CLI-35).
pub(crate) fn load_for_rebuild(
    program: &Program,
    root: &str,
    file: &str,
    lock: &Lock,
    store: &Store,
    budget: &RebuildBudget,
) -> Option<(Program, GoalId, Registry)> {
    if budget.stopped() {
        return None;
    }
    let mut history = RebuildHistory {
        source: program,
        file,
        lock,
        store,
        budget,
        program: Program {
            language_version: program.language_version.clone(),
            types: program.types.clone(),
            domains: program.domains.clone(),
            goals: Vec::new(),
        },
        depths: BTreeMap::new(),
        entries: BTreeMap::new(),
    };
    let (root, _) = history.visit(root, 0)?;
    Some((history.program, root, Registry::of(history.entries)))
}

struct RebuildHistory<'a> {
    source: &'a Program,
    file: &'a str,
    lock: &'a Lock,
    store: &'a Store,
    budget: &'a RebuildBudget,
    program: Program,
    /// `None` marks a goal on the current path. Reaching it again closes a cycle.
    depths: BTreeMap<&'a str, Option<(GoalId, u64)>>,
    entries: BTreeMap<GoalId, LockedGoal>,
}

impl RebuildHistory<'_> {
    fn visit(&mut self, name: &str, distance: u64) -> Option<(GoalId, u64)> {
        if distance > MAX_CALL_DEPTH || self.budget.stopped() {
            return None;
        }
        let entry = self.lock.entry(self.file, name)?;
        if let Some(done) = self.depths.get(entry.name.as_str()) {
            return *done;
        }
        let artifact = self.store.get(entry.artifact).ok()?;
        let catalog = if self.source.version().features().send
            && artifact
                .ir
                .effects
                .iter()
                .any(|effect| effect == velme_builtins::send::CAPABILITY)
        {
            velme_builtins::SEND_BUILTINS_VERSION
        } else {
            velme_builtins::BUILTINS_VERSION
        };
        if self.budget.stopped()
            || artifact.ir.goal != entry.name
            || !versions_for(&artifact.manifest, self.source, catalog).is_empty()
            || !mismatches(&artifact.manifest, entry, &artifact.ir.effects).is_empty()
            || !recorded_calls_match(&artifact.manifest, &artifact.ir, self.file, self.lock, self.budget)
        {
            return None;
        }
        let current = self
            .source
            .goals
            .iter()
            .enumerate()
            .find(|(_, goal)| goal.name == entry.name);
        let mut goal = recorded_goal(self.source, current.map(|(_, goal)| goal), &artifact.ir)?;
        if self.budget.stopped() {
            return None;
        }
        // The contract key proves when the source budget belongs to the old artifact.
        if let Some((i, source)) = current
            && contract_key(self.source, GoalId(i)).ok() == Some(entry.contract_key)
        {
            goal.budget = source.budget;
        }
        let limit = goal.budget.max_call_depth;
        let id = GoalId(self.program.goals.len());
        self.program.goals.push(goal);
        if self.budget.stopped() || signature(&self.program, id).ok()? != entry.signature {
            return None;
        }
        self.depths.insert(&entry.name, None);
        let mut depth = 0;
        for call in artifact.ir.flat_calls() {
            let (_, child_depth) = self.visit(&call.goal, distance + 1)?;
            depth = depth.max(child_depth + 1);
            if depth > limit {
                return None;
            }
        }
        if self.budget.stopped() {
            return None;
        }
        let locked = validate_loaded(&self.program, id, entry, artifact, false).ok()?;
        if self.budget.stopped() {
            return None;
        }
        let goal = replay_goal(&self.program, id, &locked.ir, locked.manifest.kind, self.budget)?;
        *self.program.goals.get_mut(id.0)? = goal;
        self.entries.insert(id, locked);
        self.depths.insert(&entry.name, Some((id, depth)));
        Some((id, depth))
    }
}

fn recorded_goal(program: &Program, source: Option<&hir::Goal>, ir: &velme_ir::Goal) -> Option<hir::Goal> {
    let span = source.map_or(Span::default(), |goal| goal.span);
    let params = ir
        .inputs
        .iter()
        .map(|(name, ty)| {
            Some(hir::Param {
                name: name.clone(),
                ty: recorded_type(program, ty)?,
                span,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(hir::Goal {
        name: ir.goal.clone(),
        params,
        output: recorded_type(program, &ir.output)?,
        effects: ir.effects.clone(),
        budget: hir::Budget::SYSTEM,
        kind: hir::GoalKind::Leaf,
        bindings: Vec::new(),
        gates: Vec::new(),
        plan: None,
        checks: Vec::new(),
        examples: Vec::new(),
        span,
    })
}

fn recorded_type(program: &Program, ty: &Type) -> Option<hir::Type> {
    let nested = |ty| recorded_type(program, ty).map(Box::new);
    Some(match ty {
        Type::Number {} => hir::Type::Number,
        Type::Text {} => hir::Type::Text,
        Type::Date {} => hir::Type::Date,
        Type::Boolean {} => hir::Type::Boolean,
        Type::Nothing {} => hir::Type::Nothing,
        Type::Optional { of } => hir::Type::Optional(nested(of)?),
        Type::List { of } => hir::Type::List(nested(of)?),
        Type::Map { key, value } => hir::Type::Map(nested(key)?, nested(value)?),
        Type::Entry { .. } => return None,
        Type::Record { name } => hir::Type::Record(hir::TypeId(program.types.iter().position(|r| r.name == *name)?)),
        Type::Domain { name } => {
            let (index, domain) = program
                .domains
                .iter()
                .enumerate()
                .find(|(_, domain)| domain.name == *name)?;
            hir::Type::Domain(hir::DomainId(index), Box::new(domain.base.clone()))
        }
    })
}

/// Loads the locked artifact of `goal`, declared in the project file `file` (`runtime/32` R-ART-10). An entry whose
/// keys differ from the ones computed from `program` is stale, and the causes name what changed (R-ART-14).
pub fn load(program: &Program, goal: GoalId, file: &str, lock: &Lock, store: &Store) -> Result<LockedGoal, EntryError> {
    let target = program.goals.get(goal.0).ok_or(EntryError::Internal)?;
    let entry = lock
        .entry(file, &target.name)
        .ok_or_else(|| EntryError::Stale(vec![Cause::NotLocked]))?;
    let computed_signature = signature(program, goal).map_err(|_| EntryError::Internal)?;
    let computed_contract = contract_key(program, goal).map_err(|_| EntryError::Internal)?;
    if entry.contract_key != computed_contract || entry.signature != computed_signature {
        // What the source was built from is known only from the stored artifact, which is read here just to word
        // the causes; its claims decide nothing (D-46). Without it, the source changed is all that is known.
        let Ok(artifact) = store.get(entry.artifact) else {
            // An artifact of an older IR no longer decodes; its manifest still says what it was built for (R-ART-27).
            let causes = store
                .manifest(entry.artifact)
                .ok()
                .filter(|manifest| manifest.goal == target.name)
                .map(|manifest| versions(&manifest, program, target))
                .filter(|causes| !causes.is_empty())
                .unwrap_or_else(|| vec![Cause::Source]);
            return Err(EntryError::Stale(causes));
        };
        let manifest = &artifact.manifest;
        // Another goal's artifact says nothing about how this goal changed, and one built from the current source
        // means it is the lock entry that disagrees with it.
        let causes = if manifest.goal != target.name
            || (manifest.signature == computed_signature && manifest.contract_key == computed_contract)
        {
            let mut causes = versions(manifest, program, target);
            causes.extend(mismatches(manifest, entry, &target.effects));
            causes
        } else {
            let causes = changes(program, goal, target, &artifact).ok_or(EntryError::Internal)?;
            if causes.is_empty() { vec![Cause::Source] } else { causes }
        };
        return Err(EntryError::Stale(causes));
    }
    let artifact = store.get(entry.artifact).map_err(|error| {
        let causes = store
            .manifest(entry.artifact)
            .ok()
            .filter(|manifest| manifest.goal == target.name)
            .map(|manifest| versions(&manifest, program, target))
            .unwrap_or_default();
        if causes.is_empty() {
            EntryError::Load(error)
        } else {
            EntryError::Stale(causes)
        }
    })?;
    let mut mismatches = versions(&artifact.manifest, program, target);
    mismatches.extend(self::mismatches(&artifact.manifest, entry, &target.effects));
    if !mismatches.is_empty() {
        return Err(EntryError::Stale(mismatches));
    }
    validate_loaded(program, goal, entry, artifact, true)
}

fn validate_loaded(
    program: &Program,
    goal: GoalId,
    entry: &Entry,
    Artifact { manifest, ir }: Artifact,
    use_source_calls: bool,
) -> Result<LockedGoal, EntryError> {
    let text = to_canonical_string(&ir).map_err(|_| EntryError::Internal)?;
    let calls = if use_source_calls {
        calls(program, goal).map_err(|_| EntryError::Internal)?
    } else {
        ir.calls
    };
    let request = Request {
        program,
        goal,
        calls: &calls,
        origin: Origin::Complete,
    };
    let ir = validate(&text, &request).map_err(|diags| EntryError::Stale(vec![Cause::Invalid(diags)]))?;
    Ok(LockedGoal {
        artifact: entry.artifact,
        manifest,
        ir,
    })
}

/// The old lock is the authority for the child signatures used by the old IR.
fn recorded_calls_match(
    manifest: &Manifest,
    ir: &velme_ir::Goal,
    file: &str,
    lock: &Lock,
    budget: &RebuildBudget,
) -> bool {
    let mut calls = ir.flat_calls();
    manifest.children.iter().all(|child| {
        !budget.stopped()
            && calls.next().is_some_and(|call| {
                call.binding == child.binding
                    && call.goal == child.goal
                    && call.goal_signature.parse::<Fingerprint>() == Ok(child.signature)
                    && lock
                        .entry(file, &child.goal)
                        .is_some_and(|entry| entry.signature == child.signature)
            })
    }) && calls.next().is_none()
}

/// The fields where `manifest` disagrees with the lock entry it is pinned by, or with the goal's declared `effects`
/// (D-46): the manifest is a record, never the authority, so a hand-edited capability list is caught on load.
fn mismatches(manifest: &Manifest, entry: &Entry, effects: &[String]) -> Vec<Cause> {
    // Another goal's artifact differs in its keys too; that it is another goal's is the whole story.
    if manifest.goal != entry.name {
        return vec![Cause::Manifest { field: "goal" }];
    }
    [
        ("signature", manifest.signature == entry.signature),
        ("contract_key", manifest.contract_key == entry.contract_key),
        ("effects", manifest.effects == effects),
    ]
    .into_iter()
    .filter(|(_, agrees)| !agrees)
    .map(|(field, _)| Cause::Manifest { field })
    .collect()
}

/// What changed between the source `artifact` was built from and the current one, as far as the artifact shows it
/// (R-ART-14); empty if only the parts it doesn't record changed. `None` for HIR `analyze` doesn't return.
fn changes(program: &Program, id: GoalId, goal: &hir::Goal, artifact: &Artifact) -> Option<Vec<Cause>> {
    let ir = &artifact.ir;
    let mut causes = versions(&artifact.manifest, program, goal);
    for (name, built) in &ir.types {
        let Some(record) = program.types.iter().find(|r| &r.name == name) else {
            causes.push(Cause::Record {
                name: name.clone(),
                change: RecordChange::Gone,
            });
            continue;
        };
        let now = record
            .fields
            .iter()
            .map(|f| Some((f.name.clone(), ir_type(program, &f.ty)?)))
            .collect::<Option<Vec<_>>>()?;
        causes.extend(
            record_changes(&built.fields, &now)
                .into_iter()
                .map(|change| Cause::Record {
                    name: name.clone(),
                    change,
                }),
        );
    }
    let inputs = goal
        .params
        .iter()
        .map(|p| Some((p.name.clone(), ir_type(program, &p.ty)?)))
        .collect::<Option<Vec<_>>>()?;
    if ir.inputs != inputs {
        causes.push(Cause::Inputs);
    }
    if ir.output != ir_type(program, &goal.output)? {
        causes.push(Cause::Output);
    }
    if ir.effects != goal.effects {
        causes.push(Cause::Effects);
    }
    let now = calls(program, id).ok()?;
    // Same blocks in the same places, then the same calls in them (R-IR-29).
    let same_shape = ir.calls.len() == now.len()
        && ir.calls.iter().zip(&now).all(|pair| match pair {
            (CallNode::Call(_), CallNode::Call(_)) => true,
            (CallNode::Gate(a), CallNode::Gate(b)) => {
                a.form == b.form && a.arm_calls().map(<[_]>::len).eq(b.arm_calls().map(<[_]>::len))
            }
            _ => false,
        });
    let (built, wanted): (Vec<_>, Vec<_>) = (
        ir.flat_calls().collect(),
        now.iter().flat_map(CallNode::calls).collect(),
    );
    let same_calls = same_shape
        && built.len() == wanted.len()
        && built
            .iter()
            .zip(&wanted)
            .all(|(a, b)| a.binding == b.binding && a.goal == b.goal);
    if !same_calls {
        causes.push(Cause::Calls);
    } else {
        for (built, call) in built.iter().zip(&wanted) {
            let child = Cause::Child {
                goal: call.goal.clone(),
            };
            // A child called twice changed once.
            if built.goal_signature != call.goal_signature && !causes.contains(&child) {
                causes.push(child);
            }
        }
        let conditions = |calls: &[CallNode]| -> Vec<Node> {
            calls
                .iter()
                .filter_map(|node| match node {
                    CallNode::Gate(gate) => Some(gate.arms.iter().map(|arm| arm.cond.clone())),
                    CallNode::Call(_) => None,
                })
                .flatten()
                .collect()
        };
        let differ = |(a, b): (&&velme_ir::Call, &&velme_ir::Call)| a.args != b.args || a.each != b.each;
        if built.iter().zip(&wanted).any(differ) || conditions(&ir.calls) != conditions(&now) {
            causes.push(Cause::Calls);
        }
    }
    Some(causes)
}

/// The versions `manifest` was built for that differ from the current ones (R-ART-14).
fn versions(manifest: &Manifest, program: &Program, goal: &hir::Goal) -> Vec<Cause> {
    versions_for(manifest, program, program.builtins_version(goal))
}

fn versions_for(manifest: &Manifest, program: &Program, catalog: &str) -> Vec<Cause> {
    let mut causes = Vec::new();
    let versions = [
        (
            Versioned::Language,
            manifest.language_version.as_str(),
            program.language_version.as_str(),
        ),
        (
            Versioned::Ir,
            compatibility(&manifest.ir_version),
            compatibility(IR_VERSION),
        ),
        (
            Versioned::Builtins,
            compatibility(&manifest.builtins_version),
            compatibility(catalog),
        ),
    ];
    for (of, built, current) in versions {
        if built != current {
            causes.push(Cause::Version {
                of,
                built: built.to_owned(),
                now: current.to_owned(),
            });
        }
    }
    causes
}

/// How a record type's fields changed, by name: added, removed or of another type, else reordered.
fn record_changes(built: &[(String, Type)], now: &[(String, Type)]) -> Vec<RecordChange> {
    let find = |fields: &[(String, Type)], name: &str| fields.iter().find(|(n, _)| n == name).map(|(_, t)| t.clone());
    let mut changes = Vec::new();
    for (name, ty) in now {
        match find(built, name) {
            None => changes.push(RecordChange::Added(name.clone())),
            Some(old) if &old != ty => changes.push(RecordChange::Retyped(name.clone())),
            Some(_) => {}
        }
    }
    for (name, _) in built {
        if find(now, name).is_none() {
            changes.push(RecordChange::Removed(name.clone()));
        }
    }
    if changes.is_empty() && built != now {
        changes.push(RecordChange::Reordered);
    }
    changes
}

/// Why a goal's lock entry can't be used (`runtime/32` R-ART-14).
#[derive(Debug)]
pub enum EntryError {
    /// The entry is missing or stale: `VL0702`.
    Stale(Vec<Cause>),
    /// Its artifact could not be read: `VL0701`, `VL0703` or `VL0901`, or `VL0702` if it is no artifact document.
    Load(LoadError),
    /// The program has no such goal, or HIR `analyze` doesn't return: `VL0607`.
    Internal,
}

impl EntryError {
    /// The diagnostic code.
    pub fn code(&self) -> Code {
        match self {
            Self::Stale(_) => Code::LockStale,
            Self::Load(error) => error.code(),
            Self::Internal => Code::InternalError,
        }
    }

    /// The failure of the goal `goal` declared at `span`, worded as in `reference/90`, with a note per cause.
    pub fn diagnostic(&self, goal: &str, span: Span) -> Diagnostic {
        match self {
            Self::Stale(causes) => causes.iter().fold(
                Diagnostic::new(
                    self.code(),
                    span,
                    if matches!(causes.as_slice(), [Cause::NotLocked]) {
                        format!("`{goal}` has no verified build in `velme.lock` — run `velme build`.")
                    } else {
                        format!("`{goal}` changed since it was last built — run `velme build`.")
                    },
                ),
                |diag, cause| diag.with_note(cause.to_string()),
            ),
            Self::Load(error) => error.diagnostic(goal, span),
            Self::Internal => Diagnostic::internal_error(),
        }
    }
}

impl fmt::Display for EntryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale(causes) => {
                let causes: Vec<String> = causes.iter().map(ToString::to_string).collect();
                write!(f, "the lock entry is stale: {}", causes.join("; "))
            }
            Self::Load(error) => write!(f, "{error}"),
            Self::Internal => write!(f, "the goal's keys could not be computed"),
        }
    }
}

impl std::error::Error for EntryError {}

/// Why a lock entry is stale, as the CLI names it (R-ART-14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// The goal has no entry.
    NotLocked,
    /// The artifact was built for another language version, or another compatibility unit of the IR or built-ins
    /// version (D-85).
    Version {
        /// Which version.
        of: Versioned,
        /// The one it was built for.
        built: String,
        /// The current one.
        now: String,
    },
    /// A record type the goal's IR uses changed.
    Record {
        /// The type.
        name: String,
        /// How.
        change: RecordChange,
    },
    /// The goal's inputs changed.
    Inputs,
    /// The goal's output type changed.
    Output,
    /// The goal's `effects` line changed.
    Effects,
    /// A goal it calls changed its signature (D-11).
    Child {
        /// The child goal.
        goal: String,
    },
    /// The `call` block changed.
    Calls,
    /// Only what the artifact doesn't record can have changed: the plan, checks, examples or budget.
    Source,
    /// The stored artifact's manifest disagrees with its lock entry (D-46).
    Manifest {
        /// The manifest field.
        field: &'static str,
    },
    /// The stored IR no longer validates (`compiler/21` §6).
    Invalid(Vec<Diagnostic>),
}

impl Cause {
    /// Whether the source changed since the goal was built, which `velme build` puts right, rather than the lock or
    /// the stored artifact disagreeing with it.
    pub fn is_source_change(&self) -> bool {
        match self {
            Self::Version { .. }
            | Self::Record { .. }
            | Self::Inputs
            | Self::Output
            | Self::Effects
            | Self::Child { .. }
            | Self::Calls
            | Self::Source => true,
            Self::NotLocked | Self::Manifest { .. } | Self::Invalid(_) => false,
        }
    }
}

/// A version an artifact records (`runtime/32` §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Versioned {
    /// The language version.
    Language,
    /// The IR version's compatibility unit.
    Ir,
    /// The builtins version's compatibility unit.
    Builtins,
}

/// How a record type changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordChange {
    /// It gained this field.
    Added(String),
    /// It lost this field.
    Removed(String),
    /// This field has another type.
    Retyped(String),
    /// The same fields, in another order.
    Reordered,
    /// There is no such type any more.
    Gone,
}

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotLocked => write!(f, "it has no entry in `velme.lock`"),
            Self::Version { of, built, now } => {
                let (what, now_is) = match of {
                    Versioned::Language => ("language", "the file says"),
                    Versioned::Ir => ("program format", "this Velme uses"),
                    Versioned::Builtins => ("built-ins", "this Velme has"),
                };
                write!(f, "built for {what} {built}, {now_is} {now}")
            }
            Self::Record { name, change } => match change {
                RecordChange::Added(field) => write!(f, "`{name}` gained a field `{field}`"),
                RecordChange::Removed(field) => write!(f, "`{name}` lost its field `{field}`"),
                RecordChange::Retyped(field) => write!(f, "`{name}`'s field `{field}` changed type"),
                RecordChange::Reordered => write!(f, "`{name}`'s fields changed order"),
                RecordChange::Gone => write!(f, "there is no type `{name}` any more"),
            },
            Self::Inputs => write!(f, "its inputs changed"),
            Self::Output => write!(f, "its output type changed"),
            Self::Effects => write!(f, "its `effects` line changed"),
            Self::Child { goal } => write!(f, "`{goal}`, which it calls, changed its inputs or output"),
            Self::Calls => write!(f, "its `call` block changed"),
            Self::Source => write!(f, "its plan, checks, examples or budget changed"),
            Self::Manifest { field } => write!(
                f,
                "the stored artifact doesn't match its own lock entry: its `{field}` differs"
            ),
            Self::Invalid(diags) => {
                let reasons: Vec<String> = diags
                    .iter()
                    .map(|d| {
                        let mut text = d.message.clone();
                        for note in &d.notes {
                            text.push_str(&format!(" ({note})"));
                        }
                        text
                    })
                    .collect();
                write!(f, "the stored artifact is no longer valid: {}", reasons.join("; "))
            }
        }
    }
}
