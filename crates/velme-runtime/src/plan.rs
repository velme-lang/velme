//! The call planner (`runtime/30` §2, R-RUN-06): a composite goal's bindings and conditional blocks grouped into waves.

use std::collections::BTreeMap;

use velme_ir::{Call, CallNode, Node, ValidIr};
use velme_sema::hir::{
    ArmLine, Binding, Expr, ExprKind, ForEach, Gate, GateForm, Goal, GoalId, GoalKind, Program, Type,
};

use crate::artifact::Kind;
use crate::clock::RebuildBudget;

/// Reconstructs the scheduler's HIR metadata from a verified artifact. Expressions are evaluated from `ir` by the
/// scheduler, so the HIR only needs its bindings' dependencies, the loops, and the gates' arms.
pub(crate) fn replay_goal(
    program: &Program,
    id: GoalId,
    ir: &ValidIr,
    kind: Kind,
    budget: &RebuildBudget,
) -> Option<Goal> {
    let mut goal = program.goals.get(id.0)?.clone();
    let mut wiring = ReplayWiring {
        program,
        budget,
        span: goal.span,
        bindings: Vec::new(),
        gates: Vec::new(),
        names: BTreeMap::new(),
    };
    for node in &ir.goal().calls {
        if budget.stopped() {
            return None;
        }
        match node {
            CallNode::Call(call) => wiring.bind(call, None, wiring.bindings.len())?,
            CallNode::Gate(gate) => wiring.gate(gate)?,
        }
    }
    goal.kind = match kind {
        Kind::Leaf => GoalKind::Leaf,
        Kind::Composite => GoalKind::Composite,
        Kind::Wired => GoalKind::Wired,
    };
    goal.bindings = wiring.bindings;
    goal.gates = wiring.gates;
    // The old artifact does not store source checks, and the current checks can refer to today's wiring.
    goal.checks.clear();
    (!budget.stopped()).then_some(goal)
}

struct ReplayWiring<'a> {
    program: &'a Program,
    budget: &'a RebuildBudget,
    span: velme_diagnostics::Span,
    bindings: Vec<Binding>,
    gates: Vec<Gate>,
    names: BTreeMap<&'a str, usize>,
}

impl<'a> ReplayWiring<'a> {
    fn dependencies<'b>(&'b self, nodes: impl IntoIterator<Item = &'b Node> + 'b) -> impl Iterator<Item = usize> + 'b {
        nodes
            .into_iter()
            .flat_map(Node::preorder)
            .filter_map(|node| match node {
                Node::Local { name } => self.names.get(name.as_str()).copied(),
                _ => None,
            })
    }

    fn bind(&mut self, call: &'a Call, arm: Option<ArmLine>, first_in_gate: usize) -> Option<()> {
        if self.budget.stopped() {
            return None;
        }
        let callee = self.program.goals.iter().position(|goal| goal.name == call.goal)?;
        let output = self.program.goals.get(callee)?.output.clone();
        let dependencies: Vec<_> = self
            .dependencies(call.args.iter().chain(call.each.iter().map(|each| each.list.as_ref())))
            .collect();
        let wave = 1 + dependencies
            .iter()
            .filter(|&&index| index < first_in_gate)
            .filter_map(|&index| self.bindings.get(index).map(|b| b.wave))
            .max()
            .unwrap_or(0);
        let arm = arm.map(|mut line| {
            line.step = 1 + dependencies
                .iter()
                .filter(|&&index| index >= first_in_gate)
                .filter_map(|&index| self.bindings.get(index).and_then(|b| b.arm).map(|a| a.step))
                .max()
                .unwrap_or(0);
            line
        });
        let args = dependencies
            .into_iter()
            .filter_map(|index| {
                Some(Expr {
                    kind: ExprKind::Binding { index },
                    ty: self.bindings.get(index)?.ty.clone(),
                    span: self.span,
                })
            })
            .collect();
        let each = call.each.as_ref().map(|each| ForEach {
            item: each.item.clone(),
            list: Expr {
                kind: ExprKind::List { items: Vec::new() },
                ty: Type::List(Box::new(Type::Nothing)),
                span: self.span,
            },
        });
        let ty = if each.is_some() {
            Type::List(Box::new(output))
        } else {
            output
        };
        self.names.insert(&call.binding, self.bindings.len());
        self.bindings.push(Binding {
            name: call.binding.clone(),
            callee: GoalId(callee),
            each,
            args,
            ty,
            wave,
            arm,
            span: self.span,
        });
        Some(())
    }

    fn gate(&mut self, gate: &'a velme_ir::Gate) -> Option<()> {
        let first = self.bindings.len();
        let outside = self.names.clone();
        let mut wave = 1 + self
            .dependencies(gate.arms.iter().map(|arm| &arm.cond))
            .filter_map(|i| self.bindings.get(i).map(|b| b.wave))
            .max()
            .unwrap_or(0);
        let mut names = Vec::new();
        for (arm, calls) in gate.arm_calls().enumerate() {
            self.names.clone_from(&outside);
            for call in calls {
                self.bind(
                    call.call(),
                    Some(ArmLine {
                        gate: self.gates.len(),
                        arm,
                        step: 0,
                    }),
                    first,
                )?;
                let line = self.bindings.last()?;
                wave = wave.max(line.wave);
                if arm == 0 {
                    names.push((line.name.clone(), line.ty.clone()));
                }
            }
        }
        self.names = outside;
        for (offset, call) in gate.arm_calls().next()?.iter().enumerate() {
            self.names.insert(&call.call().binding, first + offset);
        }
        for line in self.bindings.get_mut(first..)? {
            line.wave = wave;
        }
        self.gates.push(Gate {
            form: match gate.form {
                velme_ir::GateForm::When => GateForm::When,
                velme_ir::GateForm::Choose => GateForm::Choose,
            },
            conds: vec![
                Expr {
                    kind: ExprKind::Bool { value: true },
                    ty: Type::Boolean,
                    span: self.span
                };
                gate.arms.len()
            ],
            otherwise: gate.otherwise.is_some(),
            names,
            wave,
            span: self.span,
        });
        Some(())
    }
}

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
