//! Per-operation evidence shared by command and embedding envelopes (D-347).
use std::collections::BTreeMap;
use velme_sema::hir::Goal;

/// Unavailable observations serialize as null, known absence as an empty list.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Trust {
    /// Whether this operation exercised source examples.
    pub examples_rerun: Option<bool>,
    /// Locking compiler from the verified manifest.
    pub compiler_version: Option<String>,
    /// Only a hash-keyed validation hit counts.
    pub validation_cached: Option<bool>,
    /// Invocation and enclosing ceilings in native units.
    pub effective_limits: Option<BTreeMap<&'static str, u64>>,
    /// Unique operations with their execution mode.
    pub effects: Option<Vec<String>>,
    /// Matching configured authorities with their execution mode.
    pub grants: Option<Vec<String>>,
}

impl Trust {
    /// Evidence available before scheduling a locked goal on either host.
    pub fn for_run(goal: &Goal, version: &str, options: &crate::sched::Options) -> Self {
        let mut trust = Self::locked(goal, version, options.limits, options.max_wall_clock.as_millis() as u64);
        let e = &options.effect_limits;
        if let Some(caps) = &mut trust.effective_limits {
            if let Some(limit) = options
                .live_send
                .as_ref()
                .map(|h| h.operation_limit())
                .or(options.preview_send_limit)
            {
                caps.insert("send_max_ops", limit);
            }
            caps.extend(
                [
                    ("read_max_ops", e.read_max_ops),
                    ("fetch_max_ops", e.fetch_max_ops),
                    ("fetch_max_wait", e.fetch_max_wait),
                    ("write_max_files", e.write_max_files),
                    ("write_max_bytes", e.write_max_bytes),
                ]
                .into_iter()
                .filter(|(_, v)| *v != u64::MAX),
            );
        }
        trust
    }

    /// Locked execution after direct IR validation.
    pub fn locked(goal: &Goal, version: &str, run: (u64, u64), ms: u64) -> Self {
        Self {
            examples_rerun: Some(false),
            compiler_version: Some(version.into()),
            validation_cached: Some(false),
            effective_limits: Some(BTreeMap::from([
                ("max_goal_calls", goal.budget.max_goal_calls),
                ("max_fuel", goal.budget.max_fuel),
                ("max_memory", goal.budget.max_memory),
                ("max_run_fuel", run.0),
                ("max_run_output_bytes", run.1),
                ("run_ms", ms),
            ])),
            effects: Some(vec![]),
            grants: Some(vec![]),
        }
    }
}

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

/// Operation-local accumulator shared by child invocations and the host.
#[derive(Clone, Debug, Default)]
pub struct Observations(Arc<Mutex<Used>>);

#[derive(Debug, Default)]
struct Used {
    effects: BTreeSet<String>,
    grants: BTreeSet<String>,
    incomplete: bool,
    stopped: bool,
}

impl Observations {
    fn used(&self) -> std::sync::MutexGuard<'_, Used> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Record an operation name only, never its arguments.
    pub fn effect(&self, op: &str, mode: &str) {
        self.used().effects.insert(format!("{op}:{mode}"));
    }
    /// Record an entry from approved configuration.
    pub fn grant(&self, cap: &str, entry: &str, mode: &str) {
        self.used().grants.insert(format!("{cap}:{entry}:{mode}"));
    }
    /// A replay without redirect history cannot establish the complete set.
    pub fn missing_grants(&self) {
        self.used().incomplete = true;
    }
    /// Once a subtree stops, later examples cannot restore complete evidence.
    pub fn stopped(&self) {
        self.used().stopped = true;
    }
    /// Publish sorted sets only when execution order cannot affect membership.
    pub fn finish(&self, trust: &mut Trust) {
        let used = self.used();
        trust.effects = (!used.stopped).then(|| used.effects.iter().cloned().collect());
        trust.grants = (!used.stopped && !used.incomplete).then(|| used.grants.iter().cloned().collect());
    }
}
