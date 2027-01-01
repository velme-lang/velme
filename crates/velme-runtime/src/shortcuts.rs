//! The shortcut probe (R-SYNTH-88, D-374): whether a goal's checks and examples would accept a few answers that need no
//! reading of its plan. It shares the preflight and baseline of the mutation analysis (R-SYNTH-86).

use std::time::Duration;

use velme_builtins::Value;
use velme_check::{ExampleCase, GoalChecks, Invocation};
use velme_diagnostics::{Code, Diagnostic};
use velme_runtime_core::leaf::AnswerGate;
use velme_runtime_core::trust::Trust;
use velme_sema::hir::{DomainRule, GoalId, GoalKind, Program, Type};

use crate::clock::Watchdog;
use crate::leaf::example_failures;
use crate::mutation::{Analysis, Replay, analyze_locked, watched, within};
use crate::{Lock, MutationCase, MutationFailure, Options, Store};

#[cfg(test)]
mod tests;

/// One goal's shortcuts: those tried, and those its checks and examples accept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutReport {
    /// Evidence for the enclosing goal result, outside the shortcut payload.
    pub trust: Trust,
    /// The selected goal.
    pub goal: GoalId,
    /// Source examples that completed.
    pub examples: usize,
    /// Generated inputs that completed; a case omitted for reaching a `send` isn't one (R-SYNTH-73).
    pub generated_inputs: usize,
    /// Every shortcut tried, in the order of R-SYNTH-88.
    pub tried: Vec<Shortcut>,
    /// Those that passed every case, in the same order.
    pub passed: Vec<PassedShortcut>,
}

/// A way to answer a goal without reading its plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shortcut {
    /// Each example's expected answer for that example, and one constant for everything else.
    ExampleTable,
    /// The argument of the parameter with this name, unchanged.
    Input(String),
    /// The zero or empty value of the output type, which it holds.
    Zero(Value),
}

/// A shortcut the goal's checks and examples accept on every completed case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassedShortcut {
    /// The shortcut.
    pub shortcut: Shortcut,
    /// The constant a table answers with for everything but its examples; `None` for any other shortcut.
    pub fallback: Option<Value>,
    /// The first case it answers differently from the accepted implementation; `None` if there is none.
    pub differs: Option<ShortcutDifference>,
}

/// A case on which a passing shortcut and the accepted implementation disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutDifference {
    /// The case.
    pub case: MutationCase,
    /// Its inputs, by parameter name, in signature order. The answers its effects got aren't among them.
    pub inputs: Vec<(String, Value)>,
    /// The accepted implementation's answer.
    pub accepted: Value,
    /// The shortcut's answer.
    pub shortcut: Value,
}

/// Probes the selected goals, in source order, with the preconditions, watchdogs and failures of
/// [`crate::test_mutants_with_details`].
#[allow(clippy::too_many_arguments)]
pub fn test_shortcuts(
    program: &Program,
    goals: &[GoalId],
    source: &str,
    file: &str,
    lock: &Lock,
    store: &Store,
    options: &Options,
    command_limit: Duration,
    load_time: &mut Duration,
) -> Result<Vec<ShortcutReport>, Vec<MutationFailure>> {
    let analysis = Analysis {
        baseline: record,
        analyze: probe,
    };
    watched(options, command_limit, |command| {
        analyze_locked(
            program, goals, source, file, lock, store, options, command, load_time, &analysis,
        )
    })
}

/// A case the accepted implementation completed.
struct Case {
    /// Its index in the suite, examples first.
    index: usize,
    /// The invocation as the body returned, before its output was walked.
    invocation: Invocation,
    /// What the run could still spend at that point (R-RUN-31).
    fuel_left: u64,
}

/// What the baseline leaves the probe.
struct Recorded {
    gate: AnswerGate,
    cases: Vec<Case>,
}

fn record(replay: &Replay<'_>) -> Result<Recorded, Vec<Diagnostic>> {
    let mut cases = Vec::new();
    replay.replay(None, &mut |index, invocation, meter| {
        cases.push(Case {
            index,
            invocation: invocation.clone(),
            fuel_left: meter.fuel_left(),
        });
    })?;
    let gate = AnswerGate::new(&replay.program, replay.source).map_err(|d| vec![d])?;
    for case in &mut cases {
        let watchdog = Watchdog::within(&replay.options, replay.command);
        let walked = case.invocation.fuel;
        gate.unwalk(
            &replay.program,
            replay.goal,
            &mut case.invocation,
            Some(watchdog.interrupt()),
        )
        .map_err(|d| vec![d])?;
        within(&watchdog, replay.target)?;
        case.fuel_left = case.fuel_left.saturating_add(walked - case.invocation.fuel);
    }
    Ok(Recorded { gate, cases })
}

fn probe(replay: &Replay<'_>, recorded: Recorded) -> Result<ShortcutReport, Vec<Diagnostic>> {
    let Recorded { gate, cases } = recorded;
    let (program, target) = (&*replay.program, replay.target);
    within(replay.command, target)?;
    let locked = replay
        .registry
        .get(replay.goal)
        .ok_or_else(|| vec![Diagnostic::internal_error()])?;
    let examples = cases.iter().filter(|case| case.index < target.examples.len()).count();
    let mut trust = replay.options.locked_trust(target, &locked.manifest.compiler_version);
    trust.examples_rerun = (examples > 0).then_some(true);
    let mut report = ShortcutReport {
        trust,
        goal: replay.goal,
        examples,
        generated_inputs: cases.len() - examples,
        tried: Vec::new(),
        passed: Vec::new(),
    };
    // The compiler writes a wired goal's IR, so no shortcut could be locked for one (R-IR-39).
    if target.kind != GoalKind::Wired && !cases.is_empty() {
        let mut judge = Judge {
            replay,
            checks: GoalChecks::new(program, replay.goal, replay.source).map_err(|d| vec![d])?,
            gate,
            cases: &cases,
        };
        judge.shortcuts(&mut report)?;
    }
    within(replay.command, target)?;
    if let Some(log) = &replay.options.evidence {
        log.finish(&mut report.trust);
    }
    Ok(report)
}

struct Judge<'a> {
    replay: &'a Replay<'a>,
    checks: GoalChecks<'a>,
    gate: AnswerGate,
    cases: &'a [Case],
}

impl Judge<'_> {
    fn shortcuts(&mut self, report: &mut ShortcutReport) -> Result<(), Vec<Diagnostic>> {
        let target = self.replay.target;
        let zero = Zeros::new(&self.replay.program).of(&target.output);
        let examples = self.checks.examples().to_vec();
        // On the examples alone a table passes by definition, so only a generated case can tell anything about it.
        if !examples.is_empty() && self.cases.iter().any(|case| case.index >= examples.len()) {
            report.tried.push(Shortcut::ExampleTable);
            let mut found = None;
            for constant in constants(&examples, zero.as_ref()) {
                let answer = |case: &Case| {
                    let own = examples.get(case.index).map(|example| &example.expected);
                    Some(own.unwrap_or(constant).clone())
                };
                let Some(Differs(differs)) = self.accepts(answer)? else {
                    continue;
                };
                // One that differs shows the goal is open, which one with the same answers would hide.
                let open = differs.is_some();
                if open || found.is_none() {
                    found = Some(PassedShortcut {
                        shortcut: Shortcut::ExampleTable,
                        fallback: Some(constant.clone()),
                        differs,
                    });
                }
                if open {
                    break;
                }
            }
            report.passed.extend(found);
        }
        let output = target.output.erased();
        for (i, param) in target.params.iter().enumerate() {
            if param.ty.erased() == output {
                self.attempt(report, Shortcut::Input(param.name.clone()), |case| {
                    case.invocation.inputs.get(i).cloned()
                })?;
            }
        }
        if let Some(zero) = zero {
            self.attempt(report, Shortcut::Zero(zero.clone()), |_| Some(zero.clone()))?;
        }
        Ok(())
    }

    fn attempt(
        &mut self,
        report: &mut ShortcutReport,
        shortcut: Shortcut,
        answer: impl Fn(&Case) -> Option<Value>,
    ) -> Result<(), Vec<Diagnostic>> {
        report.tried.push(shortcut.clone());
        if let Some(differs) = self.accepts(answer)? {
            report.passed.push(PassedShortcut {
                shortcut,
                fallback: None,
                differs: differs.0,
            });
        }
        Ok(())
    }

    /// Where `answer` first differs from the accepted implementation, if every case accepts it.
    fn accepts(&mut self, answer: impl Fn(&Case) -> Option<Value>) -> Result<Option<Differs>, Vec<Diagnostic>> {
        let mut differs = Differs(None);
        for case in self.cases {
            within(self.replay.command, self.replay.target)?;
            let answer = answer(case).ok_or_else(|| vec![Diagnostic::internal_error()])?;
            // The baseline has already judged this very invocation.
            if answer == case.invocation.result {
                continue;
            }
            if !self.accepts_on(case, answer.clone())? {
                return Ok(None);
            }
            if differs.0.is_none() {
                differs.0 = Some(self.difference(case, answer));
            }
        }
        Ok(Some(differs))
    }

    /// Judges `answer` as a candidate's own on `case` (R-SYNTH-86): any rejection or deterministic stop refuses it, and
    /// only the watchdog or a bug ends the command.
    fn accepts_on(&mut self, case: &Case, answer: Value) -> Result<bool, Vec<Diagnostic>> {
        let replay = self.replay;
        let watchdog = Watchdog::within(&replay.options, replay.command);
        let aborts = |found: &Diagnostic| matches!(found.code, Code::InternalError | Code::Timeout);
        let invocation = Invocation {
            result: answer,
            ..case.invocation.clone()
        };
        let admitted = self
            .gate
            .admit(&replay.program, replay.goal, invocation, Some(watchdog.interrupt()));
        // A bug is reported ahead of the watchdog, as in a mutation replay.
        if let Err(found) = &admitted
            && aborts(found)
        {
            return Err(vec![found.clone()]);
        }
        within(&watchdog, replay.target)?;
        let Ok(invocation) = admitted else {
            return Ok(false);
        };
        self.checks.watch(Some(watchdog.interrupt()));
        let (failures, spent) = match self.checks.examples().get(case.index) {
            Some(example) => {
                let (failures, fuel, _) = example_failures(&self.checks, example, &invocation);
                (failures, invocation.fuel.saturating_add(fuel))
            }
            None => {
                let (checked, spent) = self.checks.run_measured(&invocation);
                let failures = checked.map_or_else(|stop| vec![stop.diagnostic], |checked| checked.failures());
                (failures, spent.fuel)
            }
        };
        if let Some(found) = failures.iter().find(|found| aborts(found)) {
            return Err(vec![found.clone()]);
        }
        within(&watchdog, replay.target)?;
        // The walk and the checks of this answer count toward the whole run too (R-RUN-31).
        Ok(failures.is_empty() && spent.saturating_sub(case.invocation.fuel) <= case.fuel_left)
    }

    fn difference(&self, case: &Case, shortcut: Value) -> ShortcutDifference {
        let target = self.replay.target;
        ShortcutDifference {
            case: MutationCase::at(case.index, target.examples.len()),
            inputs: target
                .params
                .iter()
                .map(|param| param.name.clone())
                .zip(case.invocation.inputs.iter().cloned())
                .collect(),
            accepted: case.invocation.result.clone(),
            shortcut,
        }
    }
}

/// Where an accepted answer first differs, or `None` for the same answers in every case.
struct Differs(Option<ShortcutDifference>);

/// The constants a table is tried with, in order: the distinct expected answers, then `zero`.
fn constants<'v>(examples: &'v [ExampleCase], zero: Option<&'v Value>) -> Vec<&'v Value> {
    let mut constants: Vec<&Value> = Vec::new();
    for constant in examples.iter().map(|example| &example.expected).chain(zero) {
        if !constants.contains(&constant) {
            constants.push(constant);
        }
    }
    constants
}

/// The zero or empty value of each type that has one.
struct Zeros<'p> {
    program: &'p Program,
    /// By record type, so that a record many fields share is made once.
    records: Vec<Option<Option<Value>>>,
}

impl<'p> Zeros<'p> {
    fn new(program: &'p Program) -> Self {
        Zeros {
            program,
            records: vec![None; program.types.len()],
        }
    }

    fn of(&mut self, ty: &Type) -> Option<Value> {
        match ty {
            Type::Number => Some(Value::Number(0_i64.into())),
            Type::Text => Some(Value::text("")),
            Type::Boolean => Some(Value::Boolean(false)),
            Type::List(element) => Some(Value::list_of(Vec::new(), matches!(**element, Type::Optional(_)))),
            Type::Nothing | Type::Optional(_) => Some(Value::Nothing),
            Type::Record(id) => {
                if let Some(made) = self.records.get(id.0)? {
                    return made.clone();
                }
                let made = self.record(id.0);
                *self.records.get_mut(id.0)? = Some(made.clone());
                made
            }
            // No member of a closed set stands for "empty"; a condition is left to the output walk.
            Type::Domain(id, base) => match self.program.domains.get(id.0)?.rule {
                DomainRule::OneOf { .. } => None,
                DomainRule::Where { .. } => self.of(base),
            },
            Type::Date | Type::Map(..) | Type::Entry(..) | Type::Error => None,
        }
    }

    fn record(&mut self, id: usize) -> Option<Value> {
        let declared = self.program.types.get(id)?;
        let optional: Vec<bool> = declared
            .fields
            .iter()
            .map(|field| matches!(field.ty, Type::Optional(_)))
            .collect();
        let fields = declared
            .fields
            .iter()
            .map(|field| Some((field.name.clone(), self.of(&field.ty)?)))
            .collect::<Option<Vec<_>>>()?;
        Some(Value::record_of_keyed(
            &declared.name,
            fields,
            &optional,
            declared.json_keys(),
        ))
    }
}
