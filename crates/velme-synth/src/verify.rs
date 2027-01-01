//! The verification pipeline (`compiler/22` §6): a validated candidate runs on every example and generated input through
//! the [`ChildRunner`], and its examples and checks are judged. Only a candidate that passes all of it is eligible for
//! the store (R-SYNTH-16).

use crate::attempt::fill_text;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use velme_builtins::effect::EffectStub;
use velme_builtins::execution::{Error, Failure, Interrupt, Limits};
use velme_builtins::{Value, send};
use velme_check::{GoalChecks, Invocation, WeakCheck};
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::{Fingerprint, ValidIr, display_value, encode_canonical};
use velme_sema::hir::{GoalId, Program, transitive_effects};

use crate::attempt::{Cause, FailedCheck, LogCause, Rejection};
use crate::generate::{TestInput, TestInputs, test_inputs_watched};
use crate::request::AttemptDiagnostic;

const GENERATED: &str = "generated";
const GIVEN: &str = "given";
const GIVEN_HELP: &str = "\nAdd an example with `given:` or guard the check with `if`.";
const ANSWER_NOTE: &str = "{}:\n{}{}";
const VERIFY_INPUT: &str = "input: {}";
const NOTE_LINE: &str = "\n{}";
const NOTE_HELP: &str = "; {}";
const NOTE_SEPARATOR: &str = "; ";
const VERIFY_FAILURE: &str = "The candidate failed verification: {}";

pub(crate) const FEEDBACK_TEXTS: &[&str] = &[
    GENERATED,
    GIVEN,
    GIVEN_HELP,
    ANSWER_NOTE,
    VERIFY_INPUT,
    VERIFY_FAILURE,
    NOTE_LINE,
    NOTE_HELP,
    NOTE_SEPARATOR,
];

/// The effect source belongs to one verification case and its whole invocation tree (INV-9).
#[derive(Debug, Clone)]
pub enum VerificationEffects {
    /// Literal answers for one authored example, including an empty `given:`.
    Given(Vec<EffectStub>),
    /// Deterministic synthetic answers, with a shared record for counterexample feedback.
    Generated {
        /// The goal's contract key.
        contract_key: Fingerprint,
        /// Zero-based position among accepted generated inputs, excluding examples.
        case: usize,
        /// Drawn answers, never values from real effects.
        results: Arc<Mutex<Vec<EffectStub>>>,
    },
    /// A verification case that may exercise send anywhere in its tree.
    Send {
        /// The underlying source for the whole tree.
        source: Box<VerificationEffects>,
        /// The case's shared outbound meter and coverage.
        trace: Arc<Mutex<SendTrace>>,
        /// One-based index in the canonical test suite.
        index: usize,
    },
}

/// The outbound operations reached within one verification case.
#[derive(Debug, Default)]
pub struct SendTrace {
    /// Outbound operation names reached, without any operands.
    pub reached: BTreeSet<&'static str>,
    /// Outbound operations satisfied by an exact fixture at the root.
    pub root: BTreeSet<&'static str>,
}

impl VerificationEffects {
    fn annotate(&self, ir_version: &str, verdict: Verdict) -> Verdict {
        let Verdict::Rejected(mut rejection) = verdict else {
            return verdict;
        };
        let (label, answers) = match self {
            Self::Send { source, index, trace } => {
                let Verdict::Rejected(mut rejection) = source.annotate(ir_version, Verdict::Rejected(rejection)) else {
                    return Verdict::Internal(Diagnostic::internal_error());
                };
                let Ok(trace) = trace.lock() else {
                    return Verdict::Internal(Diagnostic::internal_error());
                };
                rejection.diagnostics = vec![AttemptDiagnostic {
                    code: rejection.cause.code.as_str().to_owned(),
                    message: format!("Verification case {index} failed. Check the outbound operation and its fixture."),
                    path: None,
                    detail: Some(trace.reached.iter().copied().collect::<Vec<_>>().join(", ")),
                    at: None,
                    quote: Vec::new(),
                }];
                return Verdict::Rejected(rejection);
            }

            Self::Given(stubs) => (GIVEN, crate::given::answers(stubs)),
            Self::Generated { results, .. } => {
                if !matches!(
                    rejection.cause.code,
                    Code::CheckFailed | Code::ExampleFailed | Code::OutputOutsideDomain
                ) {
                    return Verdict::Rejected(rejection);
                }
                let Ok(mut results) = results.lock() else {
                    return Verdict::Internal(Diagnostic::internal_error());
                };
                results.sort_by_cached_key(|s| {
                    (
                        s.op.clone(),
                        velme_builtins::effect::effect_call(&s.op, &s.args),
                        display_value(&s.result),
                    )
                });
                results.dedup();
                (GENERATED, crate::given::answers(&results))
            }
        };
        let Ok(rendered) = answers.and_then(|s| crate::given::render(&s, ir_version)) else {
            return Verdict::Internal(Diagnostic::internal_error());
        };
        if !rendered.is_empty() {
            let help = if label == GENERATED { GIVEN_HELP } else { "" };
            let note = fill_text(ANSWER_NOTE, &[label, &rendered, help]);
            rejection.line.push_str(&fill_text(NOTE_LINE, &[&note]));
            rejection.verbose.push_str(&fill_text(NOTE_LINE, &[&note]));
            for diagnostic in &mut rejection.diagnostics {
                diagnostic
                    .detail
                    .get_or_insert_default()
                    .push_str(&fill_text(NOTE_LINE, &[&note]));
            }
        }
        Verdict::Rejected(rejection)
    }
}

/// Runs a whole candidate goal on one input, its already-accepted children included, through the scheduler that runs
/// every goal (`compiler/22` R-SYNTH-14, D-98): `velme-runtime` implements it, so `velme-synth` never reaches the
/// artifact store. The invocation it returns has not had its checks run.
pub trait ChildRunner: Send + Sync {
    /// The invocation of `candidate` on `inputs`, or why it failed: a `VL06xx`, `VL0603` from the watchdog being one.
    fn run(
        &self,
        candidate: &ValidIr,
        inputs: Vec<Value>,
        effects: &VerificationEffects,
    ) -> Result<Invocation, Vec<Diagnostic>>;

    /// Runs the body and optionally holds its whole-run meter open for the root checks.
    fn run_metered(
        &self,
        candidate: &ValidIr,
        inputs: Vec<Value>,
        effects: &VerificationEffects,
    ) -> Result<(Invocation, Option<CheckMeter>), Vec<Diagnostic>> {
        self.run(candidate, inputs, effects)
            .map(|invocation| (invocation, None))
    }

    /// Walks each of the goal's `inputs` for membership on the goal's own budget, before its first provider request: a
    /// stop ends the goal with its own code and no billed call (`compiler/22` R-SYNTH-63, D-167). A non-member is no stop;
    /// [`ChildRunner::run`] reports it (`VL0607`). Only the runtime calls the walk (`runtime/30` R-RUN-27, INV-9).
    fn admit(&self, inputs: &[TestInput]) -> Result<(), Diagnostic>;
}

/// The root checks share the case's watchdog and close its whole-run meter.
pub struct CheckMeter {
    /// The interrupt used by the case's body.
    pub interrupt: Interrupt,
    /// Receives the check fuel and whether the root checks passed, so only a passing result counts as retained.
    pub charge: Box<dyn FnOnce(u64, bool) -> Result<(), Diagnostic> + Send>,
}

/// What a candidate that passed verification was checked on (`runtime/32` §3 `verification`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    /// `examples:` run.
    pub examples: u64,
    /// Generated inputs the checks ran on.
    pub generated_inputs: u64,
    /// Generated cases omitted because they reached a valid outbound call.
    pub omitted_inputs: u64,
    /// The fingerprint of the whole input set: the list of the inputs' canonical JSON.
    pub input_set: Fingerprint,
    /// The most fuel one run took, its checks included.
    pub max_fuel_observed: u64,
    /// The checks that tested nothing on any completed case (`tooling/40` R-CLI-41), in source order; `None` if
    /// they weren't looked at: in a mutation replay, or when no case completed.
    pub weak_checks: Option<Vec<WeakCheck>>,
}

/// How verification ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every step passed.
    Accepted(Verified),
    /// A verdict on the candidate: it is not correct.
    Rejected(Rejection),
    /// The run-wide cap stopped an ordinary verification case (D-260).
    RunLimit(Diagnostic),
    /// The watchdog stopped a run (`VL0603`): never a verdict on the candidate (D-51, R-SYNTH-14).
    Watchdog(Diagnostic),
    /// A bug of ours (`VL0607`), with its notes: the runtime's entry walk names the input and domain it refused.
    Internal(Diagnostic),
}

/// The inputs `goal` of `program`, whose source is `source`, is verified on (`compiler/22` §7): its examples, then
/// those generated for `contract_key`, domain members by construction (R-SYNTH-62–64). They are made once per goal,
/// before its first provider request, and once per lock-hit verification (D-167). A domain predicate out of budget
/// while they are made ends the goal with its code, placed at the domain and naming the goal in a note; it is no
/// verdict on a candidate and is never wrapped (R-SYNTH-63).
pub fn goal_inputs(
    program: &Program,
    goal: GoalId,
    source: &str,
    contract_key: Fingerprint,
) -> Result<TestInputs, Diagnostic> {
    goal_inputs_watched(program, goal, source, contract_key, None)
}

/// Generates the canonical suite while observing the command's watchdog.
pub fn goal_inputs_watched(
    program: &Program,
    goal: GoalId,
    source: &str,
    contract_key: Fingerprint,
    interrupt: Option<Interrupt>,
) -> Result<TestInputs, Diagnostic> {
    let checks = GoalChecks::new(program, goal, source)?;
    let examples: Vec<Vec<Value>> = checks.examples().iter().map(|e| e.args.clone()).collect();
    let mut generated = test_inputs_watched(
        program,
        goal,
        source,
        contract_key,
        &examples,
        Limits::SYSTEM.fuel,
        interrupt,
    )
    .map_err(|d| match program.goals.get(goal.0) {
        Some(target) if d.code != Code::InternalError => d.with_note(format!(
            "this happened while generating the inputs to check `{}` on",
            target.name
        )),
        _ => d,
    })?;
    for (input, example) in generated.inputs.iter_mut().zip(checks.examples()) {
        input.json = crate::given::identity(&input.json, &example.stubs)?;
    }
    Ok(generated)
}

/// Verifies `candidate` for `goal` of `program`, whose source is `source`, on `generated`, made by [`goal_inputs`]
/// (`compiler/22` §6, §7).
pub fn verify(
    program: &Program,
    goal: GoalId,
    source: &str,
    generated: &TestInputs,
    candidate: &ValidIr,
    runner: &dyn ChildRunner,
) -> Verdict {
    verify_cases(
        program,
        goal,
        source,
        generated,
        0,
        |_, inputs, effects| {
            let invocation = runner.run_metered(candidate, inputs, effects);
            let interrupt = invocation
                .as_ref()
                .ok()
                .and_then(|(_, meter)| meter.as_ref())
                .map(|meter| meter.interrupt.clone());
            (invocation, interrupt)
        },
        |meter, fuel, checks_passed| (meter.charge)(fuel, checks_passed),
        false,
        Some(candidate),
    )
}

type ChargeChecks<M> = fn(M, u64) -> Result<(), Diagnostic>;

/// Replays the canonical suite from `first_case`, retaining the original case indices and effect sources. The
/// runner can pass its per-case interrupt on to the checks, so the body and checks share a wall-clock allowance.
/// Metered replay charges check fuel and resolves check failures before an example mismatch (D-258).
pub fn verify_from<M>(
    program: &Program,
    goal: GoalId,
    source: &str,
    generated: &TestInputs,
    first_case: usize,
    mut run: impl FnMut(
        usize,
        Vec<Value>,
        &VerificationEffects,
    ) -> (Result<(Invocation, M), Vec<Diagnostic>>, Option<Interrupt>),
    charge_checks: Option<ChargeChecks<M>>,
) -> Verdict {
    verify_cases(
        program,
        goal,
        source,
        generated,
        first_case,
        |case, inputs, effects| {
            let (invocation, interrupt) = run(case, inputs, effects);
            let invocation =
                invocation.map(|(invocation, meter)| (invocation, charge_checks.map(|charge| (meter, charge))));
            (invocation, interrupt)
        },
        |(meter, charge), fuel, _| charge(meter, fuel),
        true,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn verify_cases<M>(
    program: &Program,
    goal: GoalId,
    source: &str,
    generated: &TestInputs,
    first_case: usize,
    mut run: impl FnMut(
        usize,
        Vec<Value>,
        &VerificationEffects,
    ) -> (Result<(Invocation, Option<M>), Vec<Diagnostic>>, Option<Interrupt>),
    charge_checks: impl Fn(M, u64, bool) -> Result<(), Diagnostic>,
    mutation_replay: bool,
    candidate: Option<&ValidIr>,
) -> Verdict {
    let Ok(mut checks) = GoalChecks::new(program, goal, source) else {
        return Verdict::Internal(Diagnostic::internal_error());
    };
    let Some(target) = program.goals.get(goal.0) else {
        return Verdict::Internal(Diagnostic::internal_error());
    };
    let names: Vec<&str> = target.params.iter().map(|p| p.name.as_str()).collect();
    let Ok(key) = velme_ir::contract_key(program, goal) else {
        return Verdict::Internal(Diagnostic::internal_error());
    };
    let mut max_fuel = 0;
    let mut omitted = 0;
    let mut covered = BTreeSet::new();
    let mut strength = checks.strength();
    let pure = transitive_effects(program, goal).is_empty();
    let has_send = target.effects.iter().any(|cap| cap == send::CAPABILITY);
    for (i, input) in generated.inputs.iter().enumerate().skip(first_case) {
        let effects = if let Some(example) = checks.examples().get(i) {
            VerificationEffects::Given(example.stubs.clone())
        } else {
            VerificationEffects::Generated {
                contract_key: key,
                case: i - generated.examples,
                results: Arc::default(),
            }
        };
        // Artifact identities include whole stubs; feedback carries them only through the bounded renderer.
        let plain;
        let input = if matches!(&effects, VerificationEffects::Given(stubs) if !stubs.is_empty()) {
            let json = velme_ir::from_json_str::<serde_json::Value>(
                &input.json,
                velme_ir::ReservedKeys::for_language(program.version()),
            )
            .ok()
            .and_then(|v| v.get("inputs").cloned())
            .and_then(|v| velme_ir::to_canonical_string(&v).ok());
            let Some(json) = json else {
                return Verdict::Internal(Diagnostic::internal_error());
            };
            plain = TestInput {
                json,
                args: input.args.clone(),
            };
            &plain
        } else {
            input
        };
        let effects = if has_send {
            VerificationEffects::Send {
                source: Box::new(effects),
                trace: Arc::default(),
                index: i + 1,
            }
        } else {
            effects
        };
        let ir_version = velme_ir::Versions::select(program.version(), &target.effects).ir;
        let (invocation, interrupt) = run(i, input.args.clone(), &effects);
        if interrupt.is_some()
            && let Err(found) = &invocation
            && let Some(diagnostic) = found.iter().find(|d| d.code == Code::InternalError)
        {
            return Verdict::Internal(diagnostic.clone());
        }
        let timed_out = || interrupt.as_ref().is_some_and(Interrupt::stopped);
        let timeout = || Verdict::Watchdog(Failure::from(Error::Interrupted).diagnostic(&target.name, target.span));
        if !mutation_replay
            && let Err(found) = &invocation
            && let Some(limit) = found.first().filter(|d| d.code == Code::RunLimitExceeded)
        {
            return Verdict::RunLimit(limit.clone());
        }
        if timed_out() {
            return timeout();
        }
        let (invocation, meter) = match invocation {
            Ok(invocation) => invocation,
            Err(found) if i >= generated.examples && found.first().is_some_and(Diagnostic::is_send_omission) => {
                omitted += 1;
                continue;
            }
            Err(found) => return effects.annotate(ir_version, stopped(found, input, &names, has_send)),
        };
        let mismatch = checks.examples().get(i).and_then(|example| {
            let diagnostic = checks.judge_example(example, &invocation)?;
            Some(Verdict::Rejected(wrap(
                Code::ExampleFailed,
                example.given.clone(),
                LogCause::Example(i + 1),
                &diagnostic,
                input,
                &names,
            )))
        });
        if timed_out() {
            return timeout();
        }
        if !has_send
            && meter.is_none()
            && let Some(mismatch) = mismatch
        {
            return effects.annotate(ir_version, mismatch);
        }
        checks.watch(interrupt.clone());
        let (checked, spent) = if mutation_replay || strength.settled() {
            checks.run_measured(&invocation)
        } else {
            checks.run_watching(&invocation, &mut strength)
        };
        let checks_passed = checked
            .as_ref()
            .is_ok_and(|checked| checked.items.iter().all(|item| item.failure.is_none()));
        let fuel = spent.fuel.saturating_sub(invocation.fuel);
        let meter_failure = match meter.and_then(|meter| charge_checks(meter, fuel, checks_passed).err()) {
            Some(d) if !mutation_replay && d.code == Code::RunLimitExceeded => return Verdict::RunLimit(d),
            failure => failure,
        };
        if let Err(stop) = &checked
            && matches!(stop.diagnostic.code, Code::Timeout | Code::InternalError)
        {
            return effects.annotate(
                ir_version,
                stopped(vec![stop.diagnostic.clone()], input, &names, has_send),
            );
        }
        if timed_out() {
            return timeout();
        }
        if let Some(diagnostic) = meter_failure {
            return effects.annotate(ir_version, stopped(vec![diagnostic], input, &names, has_send));
        }
        if !has_send
            && !mutation_replay
            && let Some(mismatch) = mismatch
        {
            return effects.annotate(ir_version, mismatch);
        }
        max_fuel = max_fuel.max(spent.fuel);
        match checked {
            Ok(checked) => {
                // The first failed item, in source order (R-CHK-09); the log names it by its place.
                if let Some((n, failure)) = checked
                    .items
                    .iter()
                    .enumerate()
                    .find_map(|(n, item)| item.failure.clone().map(|f| (n, f)))
                {
                    let name = text(source, &failure);
                    let id = LogCause::Check(n + 1);
                    let mut rejection = wrap(Code::CheckFailed, name, id, &failure, input, &names);
                    if has_send {
                        rejection.local_details(&failure);
                    }
                    if pure {
                        rejection.failed_check = encode_canonical(&invocation.result, usize::MAX).ok().map(|result| {
                            Box::new(FailedCheck {
                                goal: target.name.clone(),
                                check: n,
                                inputs: input.json.clone(),
                                result: result.text,
                                generated: i >= generated.examples,
                            })
                        });
                    }
                    return effects.annotate(ir_version, Verdict::Rejected(rejection));
                }
            }
            Err(stop) => return effects.annotate(ir_version, stopped(vec![stop.diagnostic], input, &names, has_send)),
        }
        if let Some(mismatch) = mismatch {
            return effects.annotate(ir_version, mismatch);
        }
        if i < generated.examples
            && let VerificationEffects::Send { trace, .. } = &effects
        {
            let Ok(trace) = trace.lock() else {
                return Verdict::Internal(Diagnostic::internal_error());
            };
            covered.extend(&trace.root);
        }
    }
    if has_send && let Some(candidate) = candidate {
        let mut required = BTreeSet::new();
        let _: Result<(), std::convert::Infallible> =
            velme_ir::mutate::walk_body(candidate.body().node(), |node, _| {
                if let velme_ir::Node::Effect { op, .. } = node
                    && send::is_operation(op)
                {
                    required.insert(op.as_str());
                }
                Ok(())
            });
        if let Some(op) = required.difference(&covered).next() {
            let diagnostic = Diagnostic::new(
                Code::EffectNotGiven,
                target.span,
                format!("Add a passing example that exercises `{op}` with its exact `given:` fixture."),
            )
            .with_effect_call(*op);
            let input = TestInput {
                json: "{}".to_owned(),
                args: Vec::new(),
            };
            let Verdict::Rejected(mut rejection) = stopped(vec![diagnostic], &input, &names, has_send) else {
                return Verdict::Internal(Diagnostic::internal_error());
            };
            rejection.diagnostics = vec![AttemptDiagnostic {
                code: Code::EffectNotGiven.as_str().to_owned(),
                message: format!("Missing passing author fixture for `{op}`. Generated cases omitted: {omitted}."),
                path: None,
                detail: None,
                at: None,
                quote: Vec::new(),
            }];
            return Verdict::Rejected(rejection);
        }
    }
    let identities: Vec<_> = generated.inputs.iter().map(|input| &input.json).collect();
    let Ok(input_set) = Fingerprint::of(&identities) else {
        return Verdict::Internal(Diagnostic::internal_error());
    };
    let weak_checks = if mutation_replay {
        None
    } else {
        checks.weak(&strength, generated.inputs.len() as u64 - omitted)
    };
    Verdict::Accepted(Verified {
        examples: generated.examples as u64,
        generated_inputs: (generated.inputs.len() - generated.examples) as u64 - omitted,
        omitted_inputs: omitted,
        input_set,
        max_fuel_observed: max_fuel,
        weak_checks,
    })
}

/// The source text a diagnostic points at.
fn text(source: &str, diagnostic: &Diagnostic) -> String {
    source
        .get(diagnostic.span.start..diagnostic.span.end)
        .unwrap_or_default()
        .to_owned()
}

/// A run that failed: the watchdog and bugs are not verdicts; anything else is `VL0503` with the failure as its cause.
fn stopped(found: Vec<Diagnostic>, input: &TestInput, names: &[&str], has_send: bool) -> Verdict {
    if let Some(d) = found.iter().find(|d| d.code == Code::Timeout) {
        return Verdict::Watchdog(d.clone());
    }
    let Some(first) = found.first() else {
        return Verdict::Internal(Diagnostic::internal_error());
    };
    if first.code == Code::InternalError {
        return Verdict::Internal(first.clone());
    }
    let id = LogCause::Runtime(first.code);
    let name = if first.code == Code::EffectNotGiven {
        first.effect_call().unwrap_or_default().to_owned()
    } else {
        String::new()
    };
    let mut rejection = wrap(first.code, name, id, first, input, names);
    if has_send {
        for diagnostic in &found {
            rejection.local_details(diagnostic);
        }
    }
    if first.code == Code::EffectNotGiven
        && let (Some(help), Some(diagnostic)) = (&first.help, rejection.diagnostics.first_mut())
    {
        diagnostic
            .detail
            .get_or_insert_default()
            .push_str(&fill_text(NOTE_HELP, &[help]));
    }
    Verdict::Rejected(rejection)
}

/// `name is value, …` for `input`, with what Velme computed (R-SYNTH-19).
fn given(input: &TestInput, names: &[&str]) -> String {
    let parts: Vec<String> = names
        .iter()
        .zip(&input.args)
        .map(|(name, value)| format!("`{name}` is `{}`", display_value(value)))
        .collect();
    if parts.is_empty() {
        "no input".to_owned()
    } else {
        parts.join(" and ")
    }
}

impl Rejection {
    fn local_details(&mut self, diagnostic: &Diagnostic) {
        let details = std::iter::once(diagnostic.message.as_str())
            .chain(diagnostic.notes.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        self.line.push_str(&format!(" {details}"));
        self.verbose.push_str(&format!(" {details}"));
    }
}

/// A failed case as a `VL0503` cause (R-SYNTH-15): `inner` is why, `name` the check or example it names, `id` its
/// synth-log cause.
fn wrap(code: Code, name: String, id: LogCause, inner: &Diagnostic, input: &TestInput, names: &[&str]) -> Rejection {
    let line = match code {
        Code::ExampleFailed => inner.message.clone(),
        Code::EffectNotGiven => format!("{}: {}", code.as_str(), inner.message),
        Code::CheckFailed => format!("your check `{name}` fails when {}", given(input, names)),
        _ => format!("running it when {} failed: {}", given(input, names), inner.message),
    };
    let mut detail = fill_text(VERIFY_INPUT, &[&input.json]);
    for note in &inner.notes {
        detail.push_str(NOTE_SEPARATOR);
        detail.push_str(note);
    }
    Rejection {
        cause: Cause { code, name },
        log_cause: id,
        effect: None,
        failed_check: None,
        input: given(input, names),
        verbose: format!("{}: {line} (input {})", Code::VerificationFailed.as_str(), input.json),
        line,
        reply: String::new(),
        diagnostics: vec![AttemptDiagnostic {
            code: Code::VerificationFailed.as_str().to_owned(),
            message: fill_text(VERIFY_FAILURE, &[&inner.message]),
            path: None,
            detail: Some(detail),
            at: None,
            quote: Vec::new(),
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p6f_r1_check_watchdog_outranks_example_mismatch() {
        let source = "goal Root() -> Number:\n    plan: \"Return one.\"\n    check:\n        - result == 1\n    examples:\n        - Root() == 1\n";
        let program = velme_test_support::program(source);
        let goal = GoalId(0);
        let key = velme_ir::contract_key(&program, goal).expect("contract key");
        let suite = goal_inputs(&program, goal, source, key).expect("suite");
        let verdict = verify_cases(
            &program,
            goal,
            source,
            &suite,
            0,
            |_, inputs, _| {
                let invocation = Invocation {
                    inputs,
                    bindings: Vec::new(),
                    result: Value::Number(2_i64.into()),
                    fuel: 1,
                    memory: 0,
                };
                // The watchdog allows the body and example comparison, then interrupts check evaluation.
                let interrupt = Interrupt::new(|| false).with_fuel_meter(|| u64::MAX, |_| false);
                (Ok((invocation, Some(()))), Some(interrupt))
            },
            |(), _, _| Ok(()),
            false,
            None,
        );
        assert!(matches!(verdict, Verdict::Watchdog(d) if d.code == Code::Timeout));
    }

    #[test]
    fn r_run_31_run_limit_outranks_other_failures() {
        let source = "goal Root() -> Number:\n    plan: \"Return one.\"\n    check:\n        - result == 1\n    examples:\n        - Root() == 1\n";
        let program = velme_test_support::program(source);
        let goal = GoalId(0);
        let key = velme_ir::contract_key(&program, goal).expect("contract key");
        let suite = goal_inputs(&program, goal, source, key).expect("suite");
        let stopped = verify_cases(
            &program,
            goal,
            source,
            &suite,
            0,
            |_, _, _| {
                let limit = Diagnostic::new(Code::RunLimitExceeded, Default::default(), "run limit");
                (Err(vec![limit]), Some(Interrupt::new(|| true)))
            },
            |(), _, _| panic!("a stopped body has no root check fuel"),
            false,
            None,
        );
        assert!(matches!(stopped, Verdict::RunLimit(d) if d.code == Code::RunLimitExceeded));
        for crosses in [false, true] {
            let verdict = verify_cases(
                &program,
                goal,
                source,
                &suite,
                0,
                |_, inputs, _| {
                    let invocation = Invocation {
                        inputs,
                        bindings: Vec::new(),
                        result: Value::Number(2_i64.into()),
                        fuel: 1,
                        memory: 0,
                    };
                    (Ok((invocation, Some(()))), None)
                },
                |(), fuel, _| {
                    assert!(fuel > 0);
                    if crosses {
                        Err(Diagnostic::new(Code::RunLimitExceeded, Default::default(), "run limit"))
                    } else {
                        Ok(())
                    }
                },
                false,
                None,
            );
            if crosses {
                assert!(matches!(verdict, Verdict::RunLimit(d) if d.code == Code::RunLimitExceeded));
            } else {
                assert!(matches!(verdict, Verdict::Rejected(r) if r.cause.code == Code::ExampleFailed));
            }
        }
    }

    #[test]
    fn p4o_r1_f1_missing_effect_causes_preserve_structured_calls() {
        let cause = |call: &str, input: &str| {
            let diagnostic = Diagnostic::new(
                Code::EffectNotGiven,
                Default::default(),
                format!("`Parent` failed because `Read` failed: This example doesn't say what `{call}` gives."),
            )
            .with_effect_call(call);
            let input = TestInput {
                json: input.to_owned(),
                args: Vec::new(),
            };
            let Verdict::Rejected(rejection) = stopped(vec![diagnostic], &input, &[], false) else {
                panic!("a missing effect rejects the candidate");
            };
            rejection.cause
        };
        let call = "read_text(\"a`b\")";
        let first = cause(call, "{\"n\":1}");
        assert_eq!(first.name, call);
        assert_eq!(first, cause(call, "{\"n\":2}"));
        assert_ne!(first, cause("read_text(\"a`c\")", "{\"n\":1}"));
    }

    #[test]
    fn p4o_r1_f2_only_missing_effect_feedback_includes_help() {
        let input = TestInput {
            json: "{}".into(),
            args: vec![],
        };
        for code in [
            Code::RunLimitExceeded,
            Code::BudgetExceeded,
            Code::EffectFailed,
            Code::EffectNotGiven,
        ] {
            let diagnostic = Diagnostic::new(code, Default::default(), "stopped").with_help("unique help");
            let Verdict::Rejected(rejection) = stopped(vec![diagnostic], &input, &[], false) else {
                panic!("rejected")
            };
            assert_eq!(
                rejection.diagnostics[0].detail.as_deref(),
                Some(if code == Code::EffectNotGiven {
                    "input: {}; unique help"
                } else {
                    "input: {}"
                })
            );
        }
    }

    #[test]
    fn p4o_r1_f3_generated_draws_only_annotate_value_rejections() {
        let source = VerificationEffects::Generated {
            contract_key: Fingerprint::of_bytes(b"test"),
            case: 0,
            results: Arc::new(Mutex::new(vec![EffectStub {
                op: "now_ms".into(),
                args: vec![],
                result: Value::from(velme_builtins::Number::from(7_i64)),
            }])),
        };
        let input = TestInput {
            json: "{}".into(),
            args: vec![],
        };
        for code in [
            Code::CheckFailed,
            Code::ExampleFailed,
            Code::OutputOutsideDomain,
            Code::RunLimitExceeded,
            Code::BudgetExceeded,
            Code::MemoryLimitExceeded,
            Code::Timeout,
        ] {
            let diagnostic = Diagnostic::new(code, Default::default(), "stopped");
            let annotated = source.annotate(
                velme_ir::IR_VERSION,
                stopped(vec![diagnostic.clone()], &input, &[], false),
            );
            match annotated {
                Verdict::Rejected(rejection) => {
                    let value_rejection = matches!(
                        code,
                        Code::CheckFailed | Code::ExampleFailed | Code::OutputOutsideDomain
                    );
                    assert_eq!(rejection.line.contains("generated:"), value_rejection);
                    assert_eq!(rejection.verbose.contains("generated:"), value_rejection);
                    assert_eq!(
                        rejection.diagnostics[0].detail.as_ref().unwrap().contains("generated:"),
                        value_rejection
                    );
                }
                Verdict::Watchdog(found) => assert_eq!(found, diagnostic),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn p4o_r1_f4_draws_are_sorted_and_deduplicated_when_reported() {
        let answer = |name: &str| EffectStub {
            op: "read_text".into(),
            args: vec![Value::text(name)],
            result: Value::Nothing,
        };
        let results = Arc::new(Mutex::new(vec![answer("b"), answer("a"), answer("b")]));
        let source = VerificationEffects::Generated {
            contract_key: Fingerprint::of_bytes(b"test"),
            case: 0,
            results: Arc::clone(&results),
        };
        let input = TestInput {
            json: "{}".into(),
            args: vec![],
        };
        let diagnostic = Diagnostic::new(Code::CheckFailed, Default::default(), "failed");
        let Verdict::Rejected(rejection) =
            source.annotate(velme_ir::IR_VERSION, stopped(vec![diagnostic], &input, &[], false))
        else {
            panic!("rejected")
        };
        assert_eq!(*results.lock().unwrap(), vec![answer("a"), answer("b")]);
        assert_eq!(rejection.line.matches("read_text(\"b\")").count(), 1);
        assert!(rejection.line.find("read_text(\"a\")") < rejection.line.find("read_text(\"b\")"));
    }
}
