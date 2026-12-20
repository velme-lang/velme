//! The locked artifacts a run needs (`runtime/30` §2 GoalRegistry, §4 step 1): a goal's and those of everything it
//! calls, loaded and validated before anything runs, so a missing or corrupt artifact stops the run at the start.

use std::collections::BTreeMap;

use velme_diagnostics::Diagnostic;
use velme_sema::hir::{Goal, GoalId, Program};

use crate::lock::Pins;
use crate::locked::{LockedGoal, load};
use crate::store::ArtifactReader;

/// The locked artifact of a goal and of every goal it calls, directly or not.
#[derive(Debug, Clone)]
pub struct Registry {
    goals: BTreeMap<GoalId, LockedGoal>,
}

impl Registry {
    /// Loads `goal`, declared in the project file `file`, and every goal it calls (R-ART-10, R-ART-16), each once.
    /// Every one that can't be loaded is reported, walking the calls depth first in source order, so what a run
    /// says never depends on timing.
    pub fn load(
        program: &Program,
        goal: GoalId,
        file: &str,
        pins: &Pins,
        store: &(impl ArtifactReader + ?Sized),
    ) -> Result<Registry, Vec<Diagnostic>> {
        Self::load_observed(program, goal, file, pins, store, |_| {})
    }

    /// Reports a validated root even when a dependency fails admission (D-347).
    pub fn load_observed(
        program: &Program,
        goal: GoalId,
        file: &str,
        pins: &Pins,
        store: &(impl ArtifactReader + ?Sized),
        observed: impl FnOnce(&LockedGoal),
    ) -> Result<Registry, Vec<Diagnostic>> {
        let mut goals = BTreeMap::new();
        let mut failures = Vec::new();
        for (id, target) in reachable_goals(program, goal) {
            let Some(target) = target else {
                failures.push(Diagnostic::internal_error());
                continue;
            };
            match load(program, id, file, pins, store) {
                Ok(locked) => {
                    goals.insert(id, locked);
                }
                Err(error) => failures.push(error.diagnostic(&target.name, target.span)),
            }
        }
        if let Some(root) = goals.get(&goal) {
            observed(root);
        }
        if failures.is_empty() {
            Ok(Registry { goals })
        } else {
            Err(failures)
        }
    }

    /// A registry of goals already loaded or built.
    pub fn of(goals: BTreeMap<GoalId, LockedGoal>) -> Registry {
        Registry { goals }
    }

    /// The locked artifact of `goal`, if it was loaded.
    pub fn get(&self, goal: GoalId) -> Option<&LockedGoal> {
        self.goals.get(&goal)
    }
}

/// Walks the root and each reachable goal once, in the order locked loading reports failures.
pub fn reachable_goals(program: &Program, root: GoalId) -> impl Iterator<Item = (GoalId, Option<&Goal>)> {
    let mut seen = vec![root];
    let mut pending = vec![root];
    std::iter::from_fn(move || {
        let id = pending.pop()?;
        let target = program.goals.get(id.0);
        if let Some(target) = target {
            // Pushed in reverse, so the first call of the block is walked next.
            for binding in target.bindings.iter().rev() {
                if !seen.contains(&binding.callee) {
                    seen.push(binding.callee);
                    pending.push(binding.callee);
                }
            }
        }
        Some((id, target))
    })
}
