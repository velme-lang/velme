//! Conditions of conditional calls (`language/13` R-CHK-16): check expressions lowered by R-CHK-11 into the goal's
//! compiler-owned `calls` (`compiler/21` R-IR-29), and evaluated for `velme-runtime` on the parent's budget, like call
//! arguments (`runtime/30` R-RUN-29, D-91).

use velme_builtins::Value;
use velme_diagnostics::Diagnostic;
use velme_interp::{Budget, Error, Failure, Spent};
use velme_ir::{CallNode, CheckScope, Goal, ValidCalls};
use velme_sema::hir::{GoalId, Program};

use crate::lower::lower_check;

/// The call section of `goal` of the checked `program`, each gate condition lowered as a check is (R-CHK-11): what
/// [`velme_ir::calls`] gives, with this crate's lowering.
pub fn calls(program: &Program, goal: GoalId) -> Result<Vec<CallNode>, Diagnostic> {
    let target = program.goals.get(goal.0).ok_or_else(Diagnostic::internal_error)?;
    if target.gates.is_empty() {
        return velme_ir::calls(program, goal, &|_| Err(Diagnostic::internal_error()));
    }
    let scope = CheckScope::new(program, target)?;
    velme_ir::calls(program, goal, &|condition| {
        Ok(lower_check(program, target, &scope, condition)?.node.node().clone())
    })
}

/// The whole IR of the wired goal `goal` ([`velme_ir::wired_goal`]), with [`calls`].
pub fn wired_goal(program: &Program, goal: GoalId) -> Result<Goal, Diagnostic> {
    velme_ir::wired_goal(program, goal, calls(program, goal)?)
}

/// Whether `when` arm `arm` of the `gate`th gate block of `ir` is taken: its condition evaluated on `inputs` and the
/// names made before the block, one slot per name ([`velme_interp::condition`]), on the parent invocation's `budget`.
/// A value error fails the parent with the condition's own diagnostic, not `VL0501` (R-CHK-16). What was spent is
/// returned either way.
pub fn condition(
    ir: &impl AsRef<ValidCalls>,
    gate: usize,
    arm: usize,
    inputs: &[Value],
    bindings: &[Option<Value>],
    budget: Budget,
) -> (Result<bool, Failure>, Spent) {
    let (value, spent) = velme_interp::condition(ir, gate, arm, inputs, bindings, budget);
    let taken = value.and_then(|value| match value {
        Value::Boolean(taken) => Ok(taken),
        _ => Err(Error::Builtin(velme_builtins::Error::Internal).into()),
    });
    (taken, spent)
}
