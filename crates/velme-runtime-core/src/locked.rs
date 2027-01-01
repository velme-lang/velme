//! Loading a goal's locked artifact (`runtime/32` R-ART-10, R-ART-14): the artifact is trusted only once its bytes,
//! its manifest and its IR have all been checked against the lock and the current source (D-46).

use std::fmt;

use velme_check::calls;
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_ir::{
    CallNode, Fingerprint, Node, Origin, Request, ValidIr, Versions, compatibility, contract_key, contract_names_types,
    extends_contract, ir_type, signature, to_canonical_string, validate,
};
use velme_sema::hir::{self, GoalId, Program};

use crate::artifact::{Artifact, Manifest};
use crate::lock::{Entry, Pins};
use crate::store::{ArtifactReader, LoadError};

/// Reports failed pinned checks in declaration order and names the goals whose own artifact loaded (R-ART-10), in that
/// order too. Pins stale only because the source changed are left to Build.
pub fn check_pins<'a>(
    program: &'a Program,
    file: &str,
    pins: &Pins,
    store: &impl ArtifactReader,
) -> (Vec<GoalId>, Vec<(&'a str, Diagnostic)>) {
    let (mut loaded, mut failed) = (Vec::new(), Vec::new());
    for (i, goal) in program.goals.iter().enumerate() {
        if pins.entry(file, &goal.name).is_none() {
            continue;
        }
        match load(program, GoalId(i), file, pins, store) {
            Ok(_) => loaded.push(GoalId(i)),
            Err(EntryError::Stale(causes)) if causes.iter().all(Cause::is_source_change) => {}
            Err(error) => failed.push((goal.name.as_str(), error.diagnostic(&goal.name, goal.span))),
        }
    }
    (loaded, failed)
}

/// The goals whose artifacts, their own and those of every goal they can call, in any arm or loop body, are among the
/// `loaded` ones, in declaration order. `Registry::load` accepts these and no others, except that it keeps the whole call
/// tree in memory at once. `reserve` admits the working memory first, or there is no answer.
pub fn runnable<'a>(
    program: &'a Program,
    loaded: &[GoalId],
    reserve: impl FnOnce(u64) -> bool,
) -> Option<Vec<&'a str>> {
    let calls: usize = program.goals.iter().map(|goal| goal.bindings.len()).sum();
    // Per goal its row of callers, its place in the queue and its name, and per call its caller. A growing list can hold
    // its old and new buffer at once, four slots for the first item.
    if !reserve(program.goals.len() as u64 * 256 + calls as u64 * 32) {
        return None;
    }
    let mut usable = vec![false; program.goals.len()];
    for id in loaded {
        if let Some(goal) = usable.get_mut(id.0) {
            *goal = true;
        }
    }
    let mut callers = vec![Vec::new(); program.goals.len()];
    for (caller, goal) in program.goals.iter().enumerate() {
        for binding in &goal.bindings {
            callers.get_mut(binding.callee.0)?.push(caller);
        }
    }
    // Each goal enters the queue once, when it turns out to be unusable.
    let mut pending: Vec<_> = (0..usable.len()).filter(|&i| usable.get(i) == Some(&false)).collect();
    while let Some(callee) = pending.pop() {
        for &caller in callers.get(callee)? {
            if usable.get_mut(caller).is_some_and(std::mem::take) {
                pending.push(caller);
            }
        }
    }
    let goals = program.goals.iter().zip(usable);
    Some(
        goals
            .filter(|(_, usable)| *usable)
            .map(|(goal, _)| goal.name.as_str())
            .collect(),
    )
}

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

/// Loads the locked artifact of `goal`, declared in the project file `file` (`runtime/32` R-ART-10). An entry whose
/// keys differ from the ones computed from `program` is stale, and the causes name what changed (R-ART-14).
pub fn load(
    program: &Program,
    goal: GoalId,
    file: &str,
    pins: &Pins,
    store: &(impl ArtifactReader + ?Sized),
) -> Result<LockedGoal, EntryError> {
    let target = program.goals.get(goal.0).ok_or(EntryError::Internal)?;
    let entry = pins
        .entry(file, &target.name)
        .ok_or_else(|| EntryError::Stale(vec![Cause::NotLocked]))?;
    let computed_signature = signature(program, goal).map_err(|_| EntryError::Internal)?;
    let computed_contract = contract_key(program, goal).map_err(|_| EntryError::Internal)?;
    if entry.contract_key != computed_contract || entry.signature != computed_signature {
        // What the source was built from is known only from the stored artifact, which is read here just to word
        // the causes; its claims decide nothing (D-46). Without it, the source changed is all that is known.
        let Ok(_space) = store.reserve_validation(entry.artifact) else {
            return Err(EntryError::Stale(vec![source_cause(program, goal)]));
        };
        let Ok(artifact) = store.get_for_staleness(entry.artifact) else {
            // An artifact of an older IR no longer decodes; its manifest still says what it was built for (R-ART-27).
            let causes = store
                .manifest(entry.artifact)
                .ok()
                .filter(|manifest| manifest.goal == target.name)
                .map(|manifest| versions(&manifest, program, target))
                .filter(|causes| !causes.is_empty())
                .unwrap_or_else(|| vec![source_cause(program, goal)]);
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
            if causes.is_empty() {
                vec![source_cause(program, goal)]
            } else {
                causes
            }
        };
        return Err(EntryError::Stale(causes));
    }
    load_entry(program, goal, target, entry, store)
}

/// Loads the locked artifact of `goal` when its entry is stale only because examples or checks were added at the end of
/// their lists (R-ART-31, D-386), checked like any other against the entry's own keys. It has passed nothing under the
/// current contract: the caller verifies it. `None` for any other change, and for an artifact that can't be used.
pub fn load_extended(
    program: &Program,
    goal: GoalId,
    file: &str,
    pins: &Pins,
    store: &(impl ArtifactReader + ?Sized),
) -> Option<LockedGoal> {
    let target = program.goals.get(goal.0)?;
    let entry = pins.entry(file, &target.name)?;
    if entry.signature != signature(program, goal).ok()? || !extends_contract(program, goal, entry.contract_key).ok()? {
        return None;
    }
    load_entry(program, goal, target, entry, store).ok()
}

/// The artifact `entry` pins, once its bytes, versions, manifest and IR are checked (R-ART-10). The caller has settled
/// whether the entry's keys fit the current source.
fn load_entry(
    program: &Program,
    goal: GoalId,
    target: &hir::Goal,
    entry: &Entry,
    store: &(impl ArtifactReader + ?Sized),
) -> Result<LockedGoal, EntryError> {
    let space = store.reserve_validation(entry.artifact).map_err(EntryError::Load)?;
    let artifact = match store.get(entry.artifact) {
        Ok(artifact) => artifact,
        Err(error) => {
            drop(space);
            let causes = store
                .manifest(entry.artifact)
                .ok()
                .filter(|manifest| manifest.goal == target.name)
                .map(|manifest| versions(&manifest, program, target))
                .unwrap_or_default();
            return Err(if causes.is_empty() {
                EntryError::Load(error)
            } else {
                EntryError::Stale(causes)
            });
        }
    };
    let mut mismatches = versions(&artifact.manifest, program, target);
    mismatches.extend(self::mismatches(&artifact.manifest, entry, &target.effects));
    if !mismatches.is_empty() {
        return Err(EntryError::Stale(mismatches));
    }
    let locked = validate_loaded(program, goal, entry, artifact, true)?;
    if let Some(space) = space {
        space.retain();
    }
    Ok(locked)
}

/// Validates stored IR against the checked declaration, using current wiring when requested.
pub fn validate_loaded(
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
pub fn mismatches(manifest: &Manifest, entry: &Entry, effects: &[String]) -> Vec<Cause> {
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

/// The change of a source that the artifact shows no part of. Under `velme/0.6` it can also be a type that only the
/// goal's checks or conditions name, which the artifact doesn't record (D-410).
fn source_cause(program: &Program, goal: GoalId) -> Cause {
    if contract_names_types(program, goal) {
        Cause::Contract
    } else {
        Cause::Source
    }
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
            .map(|f| {
                Some(velme_ir::RecordField {
                    name: f.name.clone(),
                    ty: ir_type(program, &f.ty)?,
                    json_key: f.json_key.clone(),
                })
            })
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
    versions_for(manifest, program, &goal.effects)
}

/// Checks the recorded versions against the program and the selected compatibility units (R-IR-40).
pub fn versions_for(manifest: &Manifest, program: &Program, effects: &[String]) -> Vec<Cause> {
    let selected = Versions::select(program.version(), effects);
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
            compatibility(selected.ir),
        ),
        (
            Versioned::Builtins,
            compatibility(&manifest.builtins_version),
            compatibility(selected.builtins),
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

/// How a record type's fields changed, by name: added, removed, retyped or rekeyed, else reordered.
fn record_changes(built: &[velme_ir::RecordField], now: &[velme_ir::RecordField]) -> Vec<RecordChange> {
    fn find<'a>(fields: &'a [velme_ir::RecordField], name: &str) -> Option<&'a velme_ir::RecordField> {
        fields.iter().find(|f| f.name == name)
    }
    let mut changes = Vec::new();
    for field in now {
        match find(built, &field.name) {
            None => changes.push(RecordChange::Added(field.name.clone())),
            Some(old) if old.ty != field.ty => changes.push(RecordChange::Retyped(field.name.clone())),
            Some(old) if old.json_key != field.json_key => changes.push(RecordChange::Rekeyed(field.name.clone())),
            Some(_) => {}
        }
    }
    for field in built {
        if find(now, &field.name).is_none() {
            changes.push(RecordChange::Removed(field.name.clone()));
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
    /// The same, or a type that the goal's checks or conditions name (R-ART-23, D-410).
    Contract,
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
            | Self::Source
            | Self::Contract => true,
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
    /// This field has another explicit JSON key.
    Rekeyed(String),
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
                RecordChange::Rekeyed(field) => write!(f, "`{name}`'s field `{field}` changed JSON key"),
                RecordChange::Reordered => write!(f, "`{name}`'s fields changed order"),
                RecordChange::Gone => write!(f, "there is no type `{name}` any more"),
            },
            Self::Inputs => write!(f, "its inputs changed"),
            Self::Output => write!(f, "its output type changed"),
            Self::Effects => write!(f, "its `effects` line changed"),
            Self::Child { goal } => write!(f, "`{goal}`, which it calls, changed its inputs or output"),
            Self::Calls => write!(f, "its `call` block changed"),
            Self::Source => write!(f, "its plan, checks, examples or budget changed"),
            Self::Contract => write!(
                f,
                "its contract changed: its plan, checks, examples or budget, or a type its checks or conditions name"
            ),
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
