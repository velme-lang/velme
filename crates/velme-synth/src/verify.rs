//! The verification pipeline (`compiler/22` §6): a validated candidate runs on every example and generated input through
//! the [`ChildRunner`], and its examples and checks are judged. Only a candidate that passes all of it is eligible for
//! the store (R-SYNTH-16).

use velme_builtins::Value;
use velme_check::{GoalChecks, Invocation};
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::{Fingerprint, ValidIr, display_value};
use velme_sema::hir::{GoalId, Program};

use crate::attempt::{Cause, LogCause, Rejection};
use crate::generate::{TestInput, TestInputs, test_inputs};
use crate::request::AttemptDiagnostic;

/// Runs a whole candidate goal on one input, its already-accepted children included, through the scheduler that runs
/// every goal (`compiler/22` R-SYNTH-14, D-98): `velme-runtime` implements it, so `velme-synth` never reaches the
/// artifact store. The invocation it returns has not had its checks run.
pub trait ChildRunner: Send + Sync {
    /// The invocation of `candidate` on `inputs`, or why it failed: a `VL06xx`, `VL0603` from the watchdog being one.
    fn run(&self, candidate: &ValidIr, inputs: Vec<Value>) -> Result<Invocation, Vec<Diagnostic>>;

    /// Walks each of the goal's `inputs` for membership on the goal's own budget, before its first provider request: a
    /// stop ends the goal with its own code and no billed call (`compiler/22` R-SYNTH-63, D-167). A non-member is no stop;
    /// [`ChildRunner::run`] reports it (`VL0607`). Only the runtime calls the walk (`runtime/30` R-RUN-27, INV-9).
    fn admit(&self, inputs: &[TestInput]) -> Result<(), Diagnostic>;
}

/// What a candidate that passed verification was checked on (`runtime/32` §3 `verification`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    /// `examples:` run.
    pub examples: u64,
    /// Generated inputs the checks ran on.
    pub generated_inputs: u64,
    /// The fingerprint of the whole input set: the list of the inputs' canonical JSON.
    pub input_set: Fingerprint,
    /// The most fuel one run took, its checks included.
    pub max_fuel_observed: u64,
}

/// How verification ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every step passed.
    Accepted(Verified),
    /// A verdict on the candidate: it is not correct.
    Rejected(Rejection),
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
    let checks = GoalChecks::new(program, goal, source)?;
    let examples: Vec<Vec<Value>> = checks.examples().iter().map(|e| e.args.clone()).collect();
    test_inputs(program, goal, source, contract_key, &examples).map_err(|d| match program.goals.get(goal.0) {
        Some(target) if d.code != Code::InternalError => d.with_note(format!(
            "this happened while generating the inputs to check `{}` on",
            target.name
        )),
        _ => d,
    })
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
    let Ok(checks) = GoalChecks::new(program, goal, source) else {
        return Verdict::Internal(Diagnostic::internal_error());
    };
    let Some(target) = program.goals.get(goal.0) else {
        return Verdict::Internal(Diagnostic::internal_error());
    };
    let names: Vec<&str> = target.params.iter().map(|p| p.name.as_str()).collect();
    let mut max_fuel = 0;
    for (i, input) in generated.inputs.iter().enumerate() {
        let invocation = match runner.run(candidate, input.args.clone()) {
            Ok(invocation) => invocation,
            Err(found) => return stopped(found, input, &names),
        };
        if let Some(example) = checks.examples().get(i)
            && let Some(diagnostic) = checks.judge_example(example, &invocation)
        {
            return Verdict::Rejected(wrap(
                Code::ExampleFailed,
                example.given.clone(),
                LogCause::Example(i + 1),
                &diagnostic,
                input,
                &names,
            ));
        }
        let (checked, spent) = checks.run_measured(&invocation);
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
                    return Verdict::Rejected(wrap(Code::CheckFailed, name, id, &failure, input, &names));
                }
            }
            Err(stop) => return stopped(vec![stop.diagnostic], input, &names),
        }
    }
    let Ok(input_set) = Fingerprint::of(&generated.inputs.iter().map(|i| i.json.as_str()).collect::<Vec<_>>()) else {
        return Verdict::Internal(Diagnostic::internal_error());
    };
    Verdict::Accepted(Verified {
        examples: generated.examples as u64,
        generated_inputs: (generated.inputs.len() - generated.examples) as u64,
        input_set,
        max_fuel_observed: max_fuel,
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
fn stopped(found: Vec<Diagnostic>, input: &TestInput, names: &[&str]) -> Verdict {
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
    Verdict::Rejected(wrap(first.code, String::new(), id, first, input, names))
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

/// A failed case as a `VL0503` cause (R-SYNTH-15): `inner` is why, `name` the check or example it names, `id` its
/// synth-log cause.
fn wrap(code: Code, name: String, id: LogCause, inner: &Diagnostic, input: &TestInput, names: &[&str]) -> Rejection {
    let line = match code {
        Code::ExampleFailed => inner.message.clone(),
        Code::CheckFailed => format!("your check `{name}` fails when {}", given(input, names)),
        _ => format!("running it when {} failed: {}", given(input, names), inner.message),
    };
    let mut detail = format!("input: {}", input.json);
    for note in &inner.notes {
        detail.push_str("; ");
        detail.push_str(note);
    }
    Rejection {
        cause: Cause { code, name },
        log_cause: id,
        effect: None,
        input: given(input, names),
        verbose: format!("{}: {line} (input {})", Code::VerificationFailed.as_str(), input.json),
        line,
        reply: String::new(),
        diagnostics: vec![AttemptDiagnostic {
            code: Code::VerificationFailed.as_str().to_owned(),
            message: format!("The candidate failed verification: {}", inner.message),
            path: None,
            detail: Some(detail),
            at: None,
            quote: Vec::new(),
        }],
    }
}
