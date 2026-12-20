//! The locked artifacts a run needs (`runtime/30` §2 GoalRegistry, §4 step 1): a goal's and those of everything it
//! calls, loaded and validated before anything runs, so a missing or corrupt artifact stops the run at the start.

use std::collections::BTreeMap;

use velme_diagnostics::Diagnostic;
use velme_runtime_core::registry::Registry as CoreRegistry;
pub(crate) use velme_runtime_core::registry::reachable_goals;
use velme_sema::hir::{GoalId, Program};

use crate::lock::Lock;
use crate::locked::LockedGoal;
use crate::store::Store;

/// The locked artifact of a goal and of every goal it calls, directly or not.
#[derive(Clone)]
pub struct Registry(CoreRegistry);

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl From<CoreRegistry> for Registry {
    fn from(registry: CoreRegistry) -> Self {
        Self(registry)
    }
}

impl Registry {
    pub(crate) fn core(&self) -> &CoreRegistry {
        &self.0
    }

    /// Loads `goal`, declared in the project file `file`, and every goal it calls (R-ART-10, R-ART-16), each once.
    /// Every one that can't be loaded is reported, walking the calls depth first in source order, so what a run
    /// says never depends on timing.
    pub fn load(
        program: &Program,
        goal: GoalId,
        file: &str,
        lock: &Lock,
        store: &Store,
    ) -> Result<Registry, Vec<Diagnostic>> {
        Self::load_observed(program, goal, file, lock, store, |_| {})
    }

    /// Reports a validated root even when a dependency fails admission (D-347).
    pub fn load_observed(
        program: &Program,
        goal: GoalId,
        file: &str,
        lock: &Lock,
        store: &Store,
        observed: impl FnOnce(&LockedGoal),
    ) -> Result<Registry, Vec<Diagnostic>> {
        CoreRegistry::load_observed(program, goal, file, lock.pins(), store, observed).map(Self)
    }

    /// A registry of goals already loaded or built.
    pub fn of(goals: BTreeMap<GoalId, LockedGoal>) -> Registry {
        Self(CoreRegistry::of(goals))
    }

    /// The locked artifact of `goal`, if it was loaded.
    pub fn get(&self, goal: GoalId) -> Option<&LockedGoal> {
        self.0.get(goal)
    }
}
