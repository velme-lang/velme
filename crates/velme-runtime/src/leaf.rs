//! Native entry point for verification (R-SYNTH-14).

use crate::build::{check_meter, invoke_registry};
use crate::registry::Registry;
use crate::sched::Options;
use std::sync::Arc;
use velme_builtins::Value;
use velme_check::{GoalChecks, Invocation, WeakCheck};
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::{ValidIr, contract_key};
use velme_sema::hir::{Goal, GoalId, Program};
use velme_synth::{ChildRunner, Verdict, goal_inputs, verify};

/// What `velme test` ran for a goal that passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tested {
    /// The `examples:` items run.
    pub examples: usize,
    /// The generated inputs run besides them (`compiler/22` §7).
    pub generated_inputs: usize,
    /// Generated cases requiring an authored outbound fixture.
    pub omitted_inputs: usize,
    /// The checks that tested nothing (`tooling/40` R-CLI-41), in source order; `None` if they weren't looked at.
    pub weak_checks: Option<Vec<WeakCheck>>,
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
            weak_checks: verified.weak_checks,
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
