//! The call planner (`runtime/30` §2, R-RUN-06): a composite goal's bindings and conditional blocks grouped into waves.

use std::collections::BTreeMap;

use velme_sema::hir::Goal;

/// What runs in a wave: a binding outside any conditional block, or a conditional block, whose taken arm runs in
/// sub-waves of the wave (R-RUN-29).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    /// An index into `goal.bindings`.
    Call(usize),
    /// An index into `goal.gates`.
    Gate(usize),
}

/// The waves of `goal`, in the order they run: each is the units of one wave, in source order. A binding's wave is 1 +
/// the latest wave among the bindings its arguments use, a conditional block's 1 + the latest among everything it
/// uses, and inputs are wave 0 (`language/12` R-GOAL-14), so the analysis already computed them; everything in one
/// wave is independent of the rest of it. A goal with no calls has none.
pub(crate) fn waves(goal: &Goal) -> Vec<Vec<Unit>> {
    let mut by_wave: BTreeMap<usize, Vec<Unit>> = BTreeMap::new();
    for (i, binding) in goal.bindings.iter().enumerate() {
        let unit = match binding.arm {
            None => Unit::Call(i),
            // A block stands where its first line is.
            Some(arm)
                if goal
                    .bindings
                    .get(i.wrapping_sub(1))
                    .and_then(|b| b.arm)
                    .is_none_or(|a| a.gate != arm.gate) =>
            {
                Unit::Gate(arm.gate)
            }
            Some(_) => continue,
        };
        by_wave.entry(binding.wave).or_default().push(unit);
    }
    by_wave.into_values().collect()
}

/// The lines of `arm` of conditional block `gate` of `goal`, by sub-wave from 1: each the indices into
/// `goal.bindings` of one sub-wave's lines, in source order (R-RUN-29).
pub(crate) fn steps(goal: &Goal, gate: usize, arm: usize) -> Vec<Vec<usize>> {
    let mut by_step: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, binding) in goal.bindings.iter().enumerate() {
        if let Some(line) = binding.arm.filter(|a| a.gate == gate && a.arm == arm) {
            by_step.entry(line.step).or_default().push(i);
        }
    }
    by_step.into_values().collect()
}

/// The indices into `goal.bindings` of the lines of conditional block `gate`, every arm's, in source order.
pub(crate) fn lines(goal: &Goal, gate: usize) -> impl Iterator<Item = usize> + '_ {
    goal.bindings
        .iter()
        .enumerate()
        .filter(move |(_, b)| b.arm.is_some_and(|a| a.gate == gate))
        .map(|(i, _)| i)
}
