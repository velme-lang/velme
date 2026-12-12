//! Running a leaf goal from its locked artifact on the reference interpreter or, for `run`, `test` and `trace`, on the
//! backend of `--backend`, with its checks (`runtime/30` §4 steps
//! 6–7) and, for `velme test`, its examples (`language/12` R-GOAL-22). A goal with calls runs its body the same way once
//! the scheduler has run its calls ([`run_body`]).

use velme_builtins::Value;
use velme_builtins::limits::MAX_OUTPUT_BYTES;
use velme_check::{GoalChecks, Invocation, Membership};
use velme_diagnostics::{Code, Diagnostic};
use velme_interp::{Budget, Interrupt, Limits, Spent};
use velme_ir::{ValidIr, contract_key, encode_value};
use velme_sema::hir::{Goal, GoalId, GoalKind, Program};
use velme_synth::{ChildRunner, Verdict, goal_inputs, verify};

use std::sync::Arc;

use crate::backend::Backend;
use crate::build::{check_meter, invoke_registry};
use crate::mutation::BranchObserver;
use crate::registry::Registry;
use crate::sched::{CheckRun, Options};

/// The limits of one invocation of `goal`: its effective `max_fuel` and `max_memory` (R-RUN-16).
pub(crate) fn limits(goal: &Goal) -> Limits {
    Limits {
        fuel: goal.budget.max_fuel,
        memory: goal.budget.max_memory,
    }
}

/// What an invocation brings to its body: what it already spent walking its inputs and evaluating its calls'
/// arguments, the run's watchdog, if it has one, the backend of a leaf's body, and the program's domains, made once a
/// run (`None` makes them for this body alone).
#[derive(Debug, Clone, Default)]
pub(crate) struct Progress {
    pub(crate) spent: Spent,
    pub(crate) interrupt: Option<Interrupt>,
    pub(crate) backend: Backend,
    pub(crate) membership: Option<Arc<Membership>>,
    pub(crate) observer: Option<Arc<BranchObserver>>,
    pub(crate) effects: Option<Arc<dyn velme_builtins::effect::EffectHandler>>,
    pub(crate) path: Vec<velme_builtins::effect::InvocationStep>,
    #[cfg(feature = "fetch")]
    pub(crate) fetch_credentials: Option<crate::FetchCredentials>,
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
    #[cfg(feature = "fetch")]
    let credentials = progress.fetch_credentials.clone();
    let omitted_scope = ir
        .goal()
        .effects
        .iter()
        .any(|effect| effect == velme_builtins::send::CAPABILITY)
        .then(|| (inputs.clone(), bindings.iter().cloned().map(Some).collect::<Vec<_>>()));
    let invoked = invoke(program, goal, ir, inputs, bindings, progress)
        .and_then(|invocation| member(program, goal, &membership, invocation, interrupt));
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
    #[cfg(feature = "fetch")]
    let (checked, spent) = match credentials {
        Some(credentials) => {
            checks.run_measured_with(&invocation, &|value| credentials.display_value(value), &|text| {
                credentials.redact(text).into_owned()
            })
        }
        None => checks.run_measured(&invocation),
    };
    #[cfg(not(feature = "fetch"))]
    let (checked, spent) = checks.run_measured(&invocation);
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

/// What `velme test` ran for a goal that passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tested {
    /// The `examples:` items run.
    pub examples: usize,
    /// The generated inputs run besides them (`compiler/22` §7).
    pub generated_inputs: usize,
    /// Generated cases requiring an authored outbound fixture.
    pub omitted_inputs: usize,
}

/// Runs the examples of `goal`, leaf or composite, then its generated-input suite, through the verifier `velme build` uses
/// (R-GOAL-22, `compiler/22` §6, `tooling/40` R-CLI-04, D-107): every goal it calls runs from `registry` too. Every failing
/// example is reported, each with its inputs, expected and received values, in source order; the generated inputs run only
/// when the examples all pass, and stop at the first failure.
/// `program` must have passed `velme_synth::domain_passes` after analysis: an example input outside its domain is
/// `VL0607`, a Velme bug, only because that pass refused it first (R-RUN-28).
pub fn test_goal(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    options: &Options,
) -> Result<Tested, Vec<Diagnostic>> {
    let internal = || vec![Diagnostic::internal_error()];
    let target = program.goals.get(goal.0).ok_or_else(internal)?;
    let locked = registry.get(goal).ok_or_else(internal)?;
    let runner = RegistryRunner {
        program: Arc::new(program.clone()),
        goal,
        source,
        registry,
        options,
    };
    let mut checks = GoalChecks::new(program, goal, source).map_err(|d| vec![d])?;
    let examples = checks.examples().to_vec();
    let mut failures = Vec::new();
    for example in &examples {
        // Each example is its own run, with its own wall-clock allowance (D-51).
        let (invocation, meter) = match runner.invoke(
            example.args.clone(),
            &velme_synth::VerificationEffects::Given(example.stubs.clone()),
        ) {
            Ok(invocation) => invocation,
            Err(found) => {
                failures.extend(found);
                continue;
            }
        };
        checks.watch(meter.interrupt());
        let (found, fuel, checks_passed) = example_failures(&checks, example, &invocation);
        failures.extend(
            meter
                .finish_root_checks(fuel, checks_passed)
                .map_or_else(|limit| vec![limit], |()| found),
        );
    }
    if !failures.is_empty() {
        return Err(failures);
    }
    let contract = contract_key(program, goal).map_err(|_| internal())?;
    checks.watch(None);
    let inputs = goal_inputs(program, goal, source, contract).map_err(|d| vec![d])?;
    test_verdict(target, verify(program, goal, source, &inputs, &locked.ir, &runner))
}

pub(crate) fn example_failures(
    checks: &GoalChecks<'_>,
    example: &velme_check::ExampleCase,
    invocation: &Invocation,
) -> (Vec<Diagnostic>, u64, bool) {
    let mut failures: Vec<_> = checks.judge_example(example, invocation).into_iter().collect();
    let (checked, spent) = checks.run_measured(invocation);
    let own = match checked {
        Ok(checked) => checked.failures(),
        Err(stop) => vec![stop.diagnostic],
    };
    let checks_passed = own.is_empty();
    failures.extend(own);
    (failures, spent.fuel.saturating_sub(invocation.fuel), checks_passed)
}

pub(crate) fn test_verdict(target: &Goal, verdict: Verdict) -> Result<Tested, Vec<Diagnostic>> {
    match verdict {
        Verdict::Accepted(verified) => Ok(Tested {
            examples: usize::try_from(verified.examples).unwrap_or(usize::MAX),
            generated_inputs: usize::try_from(verified.generated_inputs).unwrap_or(usize::MAX),
            omitted_inputs: usize::try_from(verified.omitted_inputs).unwrap_or(usize::MAX),
        }),
        Verdict::Rejected(rejection) => {
            let d = if rejection.cause.code == Code::CheckFailed {
                Diagnostic::new(
                    Code::CheckFailed,
                    target.span,
                    if target
                        .effects
                        .iter()
                        .any(|effect| effect == velme_builtins::send::CAPABILITY)
                    {
                        rejection.line
                    } else {
                        format!("`{}` didn't pass its check: `{}`.", target.name, rejection.cause.name)
                    },
                )
            } else {
                // Not `VL0503`, which is a build's: a run that failed on an input is that failure, with its own code (D-107).
                Diagnostic::new(
                    rejection.cause.code,
                    target.span,
                    format!("`{}` failed on a generated input: {}.", target.name, rejection.line),
                )
            };
            Err(vec![d.with_note(format!("input: {}", rejection.input))])
        }
        Verdict::Watchdog(diagnostic) | Verdict::RunLimit(diagnostic) => Err(vec![diagnostic]),
        Verdict::Internal(diagnostic) => Err(vec![diagnostic]),
    }
}

/// Runs a goal from the artifacts of a registry, as verification needs it (`compiler/22` R-SYNTH-14): the candidate it is
/// asked to run is the goal's own locked one.
struct RegistryRunner<'a> {
    program: Arc<Program>,
    goal: GoalId,
    source: &'a str,
    registry: &'a Registry,
    options: &'a Options,
}

impl RegistryRunner<'_> {
    fn invoke(
        &self,
        inputs: Vec<Value>,
        effects: &velme_synth::VerificationEffects,
    ) -> Result<(Invocation, crate::sched::VerificationMeter), Vec<Diagnostic>> {
        let options = crate::verification::options(&self.program, self.options, effects);
        invoke_registry(&self.program, self.goal, self.source, self.registry, &options, inputs)
    }
}

impl ChildRunner for RegistryRunner<'_> {
    fn run(
        &self,
        _candidate: &ValidIr,
        inputs: Vec<Value>,
        effects: &velme_synth::VerificationEffects,
    ) -> Result<Invocation, Vec<Diagnostic>> {
        self.invoke(inputs, effects).map(|(invocation, _)| invocation)
    }

    fn run_metered(
        &self,
        _candidate: &ValidIr,
        inputs: Vec<Value>,
        effects: &velme_synth::VerificationEffects,
    ) -> Result<(Invocation, Option<velme_synth::CheckMeter>), Vec<Diagnostic>> {
        self.invoke(inputs, effects).and_then(check_meter)
    }

    /// `velme test` bills nothing, so it has nothing to stop early for: a walk that stops in a run is reported with its
    /// own code by [`test_goal`] (D-107).
    fn admit(&self, _inputs: &[velme_synth::TestInput]) -> Result<(), Diagnostic> {
        Ok(())
    }
}

/// The `VL0606` of `goal`'s answer `value` if it is more than `max_output_bytes` of JSON (`runtime/30` §7), enforced
/// last, after the membership walk and the checks (§4 step 9).
fn oversized(program: &Program, goal: GoalId, value: &Value) -> Option<Diagnostic> {
    if encode_value(value).is_ok() {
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
fn member(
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
    let (value, spent) = if target.kind == GoalKind::Leaf && bindings.is_empty() && progress.observer.is_none() {
        let limits = limits(target);
        crate::backend::eval_leaf_after_effects(
            &progress.backend,
            target,
            ir,
            inputs.clone(),
            limits,
            progress.spent,
            progress.interrupt,
            (progress.effects.clone(), progress.path.clone()),
        )
    } else {
        let budget = Budget::new(limits(target))
            .after(progress.spent)
            .watched(progress.interrupt);
        let handler = progress.effects.as_deref();
        let (value, spent) = if let Some(observer) = progress.observer {
            velme_interp::run_measured_probed_with_effects(
                ir,
                inputs.clone(),
                bindings.clone(),
                budget,
                handler,
                &progress.path,
                &mut *observer.probe(),
            )
        } else {
            velme_interp::run_measured_with_effects(
                ir,
                inputs.clone(),
                bindings.clone(),
                budget,
                handler,
                &progress.path,
            )
        };
        (
            value.map_err(|failure| failure.diagnostic(&target.name, target.span)),
            spent,
        )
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
