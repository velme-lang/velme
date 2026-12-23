//! Loading historical artifacts and adapting the portable locked loader to the native store.

use std::collections::BTreeMap;

use velme_builtins::limits::MAX_CALL_DEPTH;
use velme_diagnostics::Span;
use velme_ir::{Fingerprint, Type, contract_key, signature};
use velme_sema::hir::{self, GoalId, Program};

pub use velme_runtime_core::locked::{Cause, EntryError, LockedGoal, RecordChange, Versioned};
use velme_runtime_core::locked::{mismatches, validate_loaded, versions_for};

use crate::artifact::Manifest;
use crate::clock::RebuildBudget;
use crate::lock::Lock;
use crate::plan::replay_goal;
use crate::registry::Registry;
use crate::store::Store;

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
        name_span: span,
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

/// Loads and validates the pinned artifact for one goal (R-ART-10, R-ART-14).
pub fn load(program: &Program, goal: GoalId, file: &str, lock: &Lock, store: &Store) -> Result<LockedGoal, EntryError> {
    velme_runtime_core::locked::load(program, goal, file, lock.pins(), store)
}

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
