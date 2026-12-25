//! Shared interpreter body execution (R-RUN-16, R-RUN-26–27).
use crate::redaction::Redaction;
use crate::sched::CheckRun;
use std::sync::Arc;
use velme_builtins::Value;
use velme_builtins::limits::MAX_OUTPUT_BYTES;
use velme_check::{GoalChecks, Invocation, Membership};
use velme_diagnostics::{Code, Diagnostic};
use velme_interp::{Budget, Interrupt, Limits, Spent};
use velme_ir::ValidIr;
use velme_sema::hir::{Goal, GoalId, GoalKind, Program};

/// The limits of one invocation of `goal`: its effective `max_fuel` and `max_memory` (R-RUN-16).
pub fn limits(goal: &Goal) -> Limits {
    Limits {
        fuel: goal.budget.max_fuel,
        memory: goal.budget.max_memory,
    }
}

/// What an invocation brings to its body: what it already spent walking its inputs and evaluating its calls'
/// arguments, the run's watchdog, if it has one, the backend of a leaf's body, and the program's domains, made once a
/// run (`None` makes them for this body alone).
#[derive(Debug, Clone)]
pub(crate) struct Progress {
    pub(crate) spent: Spent,
    pub(crate) interrupt: Option<Interrupt>,
    pub(crate) leaf: Arc<dyn LeafInvoker>,
    pub(crate) membership: Option<Arc<Membership>>,
    pub(crate) observer: Option<Arc<dyn ObservedBody>>,
    pub(crate) effects: Option<Arc<dyn velme_builtins::effect::EffectHandler>>,
    pub(crate) path: Vec<velme_builtins::effect::InvocationStep>,
    pub(crate) fetch_credentials: Option<Arc<dyn Redaction>>,
}

/// What running a body left, for the goal's trace event (`runtime/30` §8 `goal`, `check`).
pub(crate) struct Body {
    /// Its value if every check holds; otherwise the failure, or every failed check in source order (R-CHK-09).
    pub(crate) result: Result<Value, Vec<Diagnostic>>,
    /// Fuel and memory the invocation used in all — its calls' arguments, body and checks, which share one budget
    /// (R-CHK-08) — up to where it stopped.
    pub(crate) fuel: u64,
    pub(crate) memory: u64,
    /// Every check item, in source order, if the checks ran.
    pub(crate) checks: Vec<CheckRun>,
}

impl Body {
    /// A body that could not run for a bug of ours.
    pub(crate) fn internal() -> Body {
        Body::failed(Diagnostic::internal_error(), Spent::default())
    }

    fn failed(diagnostic: Diagnostic, spent: Spent) -> Body {
        Body {
            result: Err(vec![diagnostic]),
            fuel: spent.fuel,
            memory: spent.memory,
            checks: Vec::new(),
        }
    }
}

/// Runs the body of `goal` on `inputs` and, for a goal with calls, on `bindings`, one value per call in block order,
/// then walks its output for membership (`runtime/30` R-RUN-26), runs its checks on the invocation and enforces the
/// output size last (§4 steps 7–9), `progress` being how far the invocation already is. Without `checked` the checks
/// are left to the caller: verification judges an example after the output walk and before the checks (`compiler/22`
/// §6), and the size is enforced right after the walk.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_body(
    program: &Program,
    goal: GoalId,
    source: &str,
    ir: &ValidIr,
    inputs: Vec<Value>,
    bindings: Vec<Value>,
    progress: Progress,
    checked: bool,
) -> Body {
    let membership = match progress.membership.clone() {
        Some(membership) => membership,
        None => match Membership::new(program, source) {
            Ok(membership) => Arc::new(membership),
            Err(diagnostic) => return Body::failed(diagnostic, progress.spent),
        },
    };
    let checks = match checked.then(|| GoalChecks::new(program, goal, source)).transpose() {
        Ok(checks) => checks.map(|checks| checks.watched(progress.interrupt.clone())),
        Err(diagnostic) => return Body::failed(diagnostic, progress.spent),
    };
    let interrupt = progress.interrupt.clone();
    let omission_interrupt = interrupt.clone();
    let credentials = progress.fetch_credentials.clone();
    let omitted_scope = ir
        .goal()
        .effects
        .iter()
        .any(|effect| effect == velme_builtins::send::CAPABILITY)
        .then(|| (inputs.clone(), bindings.iter().cloned().map(Some).collect::<Vec<_>>()));
    let invoked = invoke(program, goal, ir, inputs, bindings, progress)
        .and_then(|invocation| walk_output(program, goal, &membership, invocation, interrupt));
    if let Err(stopped) = &invoked
        && stopped.0.is_send_omission()
        && let Some((inputs, bindings)) = omitted_scope
    {
        let checks = match checks {
            Some(checks) => Ok(checks),
            None => GoalChecks::new(program, goal, source).map(|checks| checks.watched(omission_interrupt)),
        };
        let (failure, spent) = match checks {
            Ok(checks) => checks.after_omission(&inputs, &bindings, None, stopped.1),
            Err(failure) => (Some(failure), stopped.1),
        };
        return Body::failed(failure.unwrap_or_else(|| stopped.0.clone()), spent);
    }
    let Some(checks) = checks else {
        return match invoked {
            Ok(invocation) if let Some(diagnostic) = oversized(program, goal, &invocation.result) => Body::failed(
                diagnostic,
                Spent {
                    fuel: invocation.fuel,
                    memory: invocation.memory,
                },
            ),
            Ok(invocation) => Body {
                fuel: invocation.fuel,
                memory: invocation.memory,
                result: Ok(invocation.result),
                checks: Vec::new(),
            },
            Err(stopped) => Body::failed(stopped.0, stopped.1),
        };
    };
    let invocation = match invoked {
        Ok(invocation) => invocation,
        Err(stopped) => return Body::failed(stopped.0, stopped.1),
    };
    let (checked, spent) = match credentials {
        Some(credentials) => {
            checks.run_measured_with(&invocation, &|value| credentials.display_value(value), &|text| {
                credentials.redact(text).into_owned()
            })
        }
        None => checks.run_measured(&invocation),
    };
    let (items, stopped) = match checked {
        Ok(checked) => (checked.items, None),
        Err(stopped) => (stopped.finished.clone(), Some(stopped)),
    };
    let mut failures: Vec<Diagnostic> = match &stopped {
        Some(stopped) => vec![stopped.diagnostic.clone()],
        None => items.iter().filter_map(|item| item.failure.clone()).collect(),
    };
    if failures.is_empty()
        && let Some(diagnostic) = oversized(program, goal, &invocation.result)
    {
        failures.push(diagnostic);
    }
    let ran = items
        .into_iter()
        .map(|item| CheckRun {
            text: source
                .get(item.span.start..item.span.end)
                .unwrap_or_default()
                .to_owned(),
            span: item.span,
            passed: item.failure.is_none(),
            values: item.parts,
        })
        .collect();
    Body {
        result: if failures.is_empty() {
            Ok(invocation.result)
        } else {
            Err(failures)
        },
        fuel: spent.fuel,
        memory: spent.memory,
        checks: ran,
    }
}

/// The `VL0606` of `goal`'s answer `value` if it is more than `max_output_bytes` of JSON (`runtime/30` §7), enforced
/// last, after the membership walk and the checks (§4 step 9).
fn oversized(program: &Program, goal: GoalId, value: &Value) -> Option<Diagnostic> {
    if crate::trace::value_size(value).is_some() {
        return None;
    }
    let Some(target) = program.goals.get(goal.0) else {
        return Some(Diagnostic::internal_error());
    };
    Some(
        Diagnostic::new(
            Code::SizeLimitExceeded,
            target.span,
            format!("`{}` made a list or answer that's too big.", target.name),
        )
        .with_note(format!("its answer is more than {MAX_OUTPUT_BYTES} bytes as JSON")),
    )
}

/// `invocation` once its output has passed the membership walk, from what the body left of its budget (R-RUN-26–27):
/// what the walk spent is the invocation's, and its own checks spend after it. A non-member is `VL0504`; a budget
/// failure keeps its code.
fn walk_output(
    program: &Program,
    goal: GoalId,
    membership: &Membership,
    mut invocation: Invocation,
    interrupt: Option<Interrupt>,
) -> Result<Invocation, Box<(Diagnostic, Spent)>> {
    let spent = Spent {
        fuel: invocation.fuel,
        memory: invocation.memory,
    };
    let target = program
        .goals
        .get(goal.0)
        .ok_or_else(|| Box::new((Diagnostic::internal_error(), spent)))?;
    let budget = Budget::new(limits(target)).after(spent).watched(interrupt);
    let (walked, spent) = membership.output(target, &invocation.result, budget);
    if let Err(refused) = walked {
        return Err(Box::new((refused.output_diagnostic(target), spent)));
    }
    (invocation.fuel, invocation.memory) = (spent.fuel, spent.memory);
    Ok(invocation)
}

/// Admits answers put in place of the ones a goal's body returned (`compiler/22` R-SYNTH-88), with the program's domains
/// made once for all of them.
#[derive(Debug)]
pub struct AnswerGate(Membership);

impl AnswerGate {
    /// The gate for the goals of the checked `program`, whose source is `source`.
    pub fn new(program: &Program, source: &str) -> Result<Self, Diagnostic> {
        Membership::new(program, source).map(Self)
    }

    /// Takes back what walking its output cost `invocation`, which had passed the walk: what is left is what the body
    /// spent, so another answer's walk is paid for in its place.
    pub fn unwalk(
        &self,
        program: &Program,
        goal: GoalId,
        invocation: &mut Invocation,
        interrupt: Option<Interrupt>,
    ) -> Result<(), Diagnostic> {
        let target = program.goals.get(goal.0).ok_or_else(Diagnostic::internal_error)?;
        // The walk is the same from a fresh budget, which has room for it since the invocation's own did.
        let budget = Budget::new(limits(target)).watched(interrupt);
        let (walked, spent) = self.0.output(target, &invocation.result, budget);
        if let Err(refused) = walked {
            let diagnostic = refused.output_diagnostic(target);
            return Err(match diagnostic.code {
                Code::Timeout => diagnostic,
                _ => Diagnostic::internal_error(),
            });
        }
        invocation.fuel = invocation.fuel.saturating_sub(spent.fuel);
        invocation.memory = invocation.memory.saturating_sub(spent.memory);
        Ok(())
    }

    /// `invocation` as if its goal's body had just returned `invocation.result`: its output walked from what the
    /// invocation has left, then its size enforced, as before the root checks of a candidate (R-SYNTH-86).
    pub fn admit(
        &self,
        program: &Program,
        goal: GoalId,
        invocation: Invocation,
        interrupt: Option<Interrupt>,
    ) -> Result<Invocation, Diagnostic> {
        let invocation = walk_output(program, goal, &self.0, invocation, interrupt).map_err(|stopped| stopped.0)?;
        match oversized(program, goal, &invocation.result) {
            Some(diagnostic) => Err(diagnostic),
            None => Ok(invocation),
        }
    }
}

/// The goal's body evaluated on `inputs`, within its fuel and memory budget (R-RUN-16). A failure comes with what the
/// invocation had spent by then.
fn invoke(
    program: &Program,
    goal: GoalId,
    ir: &ValidIr,
    inputs: Vec<Value>,
    bindings: Vec<Value>,
    progress: Progress,
) -> Result<Invocation, Box<(Diagnostic, Spent)>> {
    let target = program
        .goals
        .get(goal.0)
        .ok_or_else(|| Box::new((Diagnostic::internal_error(), progress.spent)))?;
    // A leaf's body is the backend's, after its input walk; a body with calls, after its arguments, is the
    // interpreter's (R-SBX-17, `runtime/30` R-RUN-27).
    let call = LeafCall {
        target,
        ir,
        inputs: inputs.clone(),
        bindings: bindings.clone(),
        limits: limits(target),
        spent: progress.spent,
        interrupt: progress.interrupt,
        effects: progress.effects,
        path: progress.path,
    };
    let (value, spent) = if let Some(observer) = progress.observer {
        observer.invoke(call)
    } else if target.kind == GoalKind::Leaf && bindings.is_empty() {
        progress.leaf.invoke(call)
    } else {
        Interpreter.invoke(call)
    };
    let value = value.map_err(|diagnostic| Box::new((diagnostic, spent)))?;
    Ok(Invocation {
        inputs,
        bindings,
        result: value,
        fuel: spent.fuel,
        memory: spent.memory,
    })
}

/// Work at the body evaluation boundary (R-RUN-16, R-SBX-17).
pub struct LeafCall<'a> {
    /// The invoked goal.
    pub target: &'a Goal,
    /// Its validated body.
    pub ir: &'a ValidIr,
    /// Its admitted inputs.
    pub inputs: Vec<Value>,
    /// Its checked call results, in binding order.
    pub bindings: Vec<Value>,
    /// Its language limits.
    pub limits: Limits,
    /// What the invocation already spent.
    pub spent: Spent,
    /// The run's interrupt.
    pub interrupt: Option<Interrupt>,
    /// Its effect handler.
    pub effects: Option<Arc<dyn velme_builtins::effect::EffectHandler>>,
    /// Its invocation path.
    pub path: Vec<velme_builtins::effect::InvocationStep>,
}

/// Host-selected evaluation for a leaf body (R-SBX-17).
pub trait LeafInvoker: std::fmt::Debug + Send + Sync {
    /// Evaluates the supplied body and returns its cumulative accounting.
    fn invoke(&self, call: LeafCall<'_>) -> (Result<Value, Diagnostic>, Spent);
}

/// Interpreter evaluation with a probe for one goal's body (R-RUN-40, R-RUN-45).
pub trait ObservedBody: LeafInvoker {
    /// The validated body the probe was prepared for.
    fn ir(&self) -> &ValidIr;
}

/// Portable interpreter implementation of the leaf port (R-SBX-17).
#[derive(Debug)]
pub struct Interpreter;

impl LeafInvoker for Interpreter {
    fn invoke(&self, call: LeafCall<'_>) -> (Result<Value, Diagnostic>, Spent) {
        let budget = Budget::new(call.limits).after(call.spent).watched(call.interrupt);
        let (value, spent) = velme_interp::run_measured_with_effects(
            call.ir,
            call.inputs,
            call.bindings,
            budget,
            call.effects.as_deref(),
            &call.path,
        );
        (
            value.map_err(|failure| failure.diagnostic(&call.target.name, call.target.span)),
            spent,
        )
    }
}
