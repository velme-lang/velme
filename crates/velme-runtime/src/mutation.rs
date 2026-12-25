//! Read-only locked mutation verification on the reference interpreter (D-257, R-SYNTH-86), and the preflight and
//! baseline it shares with the shortcut probe (R-SYNTH-88).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use velme_builtins::Value;
use velme_builtins::execution::{Error, Failure};
use velme_check::{GoalChecks, Invocation};
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::mutate::{Outcome, enumerate_watched};
use velme_ir::{Fingerprint, Origin, Request, ValidIr, contract_key};
use velme_sema::hir::{Goal, GoalId, GoalKind, Program};
use velme_synth::{TestInputs, Verdict, VerificationEffects, goal_inputs_watched, verify_from};

use crate::build::verification_invocation;
use crate::clock::Watchdog;
use crate::leaf::{example_failures, test_verdict};
use crate::registry::reachable_goals;
use crate::sched::{EVAL_STACK, VerificationCase, VerificationMeter, run_verification_case};
use crate::verification::{PreflightLoads, example_contradictions_by_goal};
use crate::{Backend, Lock, Options, Registry, Store};

#[cfg(test)]
pub(crate) mod tests;

pub(crate) use velme_runtime_core::coverage::BranchObserver;
pub use velme_runtime_core::coverage::{BranchCoverage, BranchKind, BranchSite};

/// The default command watchdog for locked mutation verification (D-257).
pub const MUTATION_WALL_CLOCK: Duration = Duration::from_secs(300);

/// One goal's complete report, with valid candidates in catalogue order (R-SYNTH-86).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MutationReport {
    /// Evidence for the enclosing goal result, outside the mutation payload.
    #[serde(skip)]
    pub trust: velme_runtime_core::trust::Trust,
    /// The selected goal.
    pub goal: GoalId,
    /// Address of the original locked artifact, even if it has no candidates.
    pub artifact_hash: Fingerprint,
    /// Language version of the locked goal.
    pub language_version: String,
    /// Number of source examples in the suite.
    pub examples: usize,
    /// Number of accepted generated inputs in the suite.
    pub generated_inputs: usize,
    /// Valid candidates in typed preorder.
    pub candidates: Vec<MutationResult>,
    /// Verdict totals and the catalogue's screening totals.
    pub counts: MutationCounts,
    /// Branch outcomes selected by the original body on the baseline suite.
    pub branch_coverage: BranchCoverage,
}

/// The catalogue site and the result of its replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MutationResult {
    /// JSON Pointer rooted at `/body`.
    pub path: String,
    /// The catalogue's frozen operator token.
    pub operator: &'static str,
    /// The outcome on the original suite.
    pub verdict: MutationVerdict,
}

/// A case of the suite, indexed from zero within its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MutationCase {
    /// A source example.
    Example {
        /// Index in source example order.
        index: usize,
    },
    /// An accepted generated input.
    Generated {
        /// Index in canonical generated input order.
        index: usize,
    },
}

impl MutationCase {
    pub(crate) fn at(case: usize, examples: usize) -> Self {
        if case < examples {
            Self::Example { index: case }
        } else {
            Self::Generated { index: case - examples }
        }
    }
}

/// Only a failing example, check, or output-domain walk is a contract catch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum MutationVerdict {
    /// The first rejection came from the contract.
    Caught {
        /// The example, check, or output-domain diagnostic.
        code: Code,
        /// The first rejected case.
        case: MutationCase,
    },
    /// The replay hit a deterministic runtime stop.
    Stopped {
        /// The stop's code, independent of any timing-sensitive limit detail.
        code: Code,
        /// The first rejected case.
        case: MutationCase,
    },
    /// Every case passed.
    Survived,
    /// The suite had no cases.
    Untested,
}

/// Outcome counts and catalogue totals. Duplicates have no verdict.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct MutationCounts {
    /// Candidates rejected by the contract.
    pub caught: usize,
    /// Candidates that hit a deterministic runtime stop.
    pub stopped: usize,
    /// Candidates that passed all cases.
    pub survived: usize,
    /// Candidates with an empty suite.
    pub untested: usize,
    /// Slots screened by the catalogue before its cap.
    pub attempted: usize,
    /// Distinct candidates rejected by the IR validator.
    pub invalid: usize,
    /// Slots skipped as canonical no-ops or repeats.
    pub duplicates: usize,
    /// Eligible sites beyond the catalogue cap.
    pub omitted: usize,
}

/// Verifies the selected goals from a statically checked `program` and its project lock and store, in source order.
/// The file's ordinary example consistency checks and every selected goal's reachable locks and baseline must pass
/// before candidate analysis. Failures return diagnostics and no reports. `command_limit` is the entire operation's
/// allowance, in addition to `options.max_wall_clock` for each case. Use [`MUTATION_WALL_CLOCK`] for the default.
#[allow(clippy::too_many_arguments)]
pub fn test_mutants(
    program: &Program,
    goals: &[GoalId],
    source: &str,
    file: &str,
    lock: &Lock,
    store: &Store,
    options: &Options,
    command_limit: Duration,
) -> Result<Vec<MutationReport>, Vec<Diagnostic>> {
    test_mutants_with_details(
        program,
        goals,
        source,
        file,
        lock,
        store,
        options,
        command_limit,
        &mut Duration::default(),
    )
    .map_err(|failures| failures.into_iter().map(|failure| failure.diagnostic).collect())
}

/// A failed analysis diagnostic and the goal that owns it, if any.
pub struct MutationFailure {
    /// Baseline evidence, including rejected examples.
    pub trust: velme_runtime_core::trust::Trust,
    /// The goal associated with the failure, or none for a command-level abort.
    pub goal: Option<GoalId>,
    /// The diagnostic emitted by the analysis.
    pub diagnostic: Diagnostic,
}

impl MutationFailure {
    fn command(diagnostic: Diagnostic) -> Self {
        Self {
            goal: None,
            diagnostic,
            trust: Default::default(),
        }
    }

    fn for_goal(goal: GoalId, diagnostic: Diagnostic) -> Self {
        match diagnostic.code {
            Code::InternalError | Code::Timeout => Self::command(diagnostic),
            _ => Self {
                goal: Some(goal),
                diagnostic,
                trust: Default::default(),
            },
        }
    }
}

/// Like [`test_mutants`], with goal attribution and accumulated artifact load time for the CLI.
#[allow(clippy::too_many_arguments)]
pub fn test_mutants_with_details(
    program: &Program,
    goals: &[GoalId],
    source: &str,
    file: &str,
    lock: &Lock,
    store: &Store,
    options: &Options,
    command_limit: Duration,
    load_time: &mut Duration,
) -> Result<Vec<MutationReport>, Vec<MutationFailure>> {
    watched(options, command_limit, |command| {
        test_locked(program, goals, source, file, lock, store, options, command, load_time)
    })
}

/// Runs `work` on a thread with [`EVAL_STACK`], under one watchdog that allows the whole command `command_limit`.
pub(crate) fn watched<R: Send>(
    options: &Options,
    command_limit: Duration,
    work: impl FnOnce(&Arc<Watchdog>) -> Result<Vec<R>, Vec<MutationFailure>> + Send,
) -> Result<Vec<R>, Vec<MutationFailure>> {
    let command = Arc::new(Watchdog::with_limit(options, command_limit));
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(EVAL_STACK)
            .spawn_scoped(scope, || work(&command))
            .map_err(|_| vec![MutationFailure::command(Diagnostic::internal_error())])?
            .join()
            .map_err(|_| vec![MutationFailure::command(Diagnostic::internal_error())])?
    })
}

#[allow(clippy::too_many_arguments)]
fn test_locked(
    program: &Program,
    goals: &[GoalId],
    source: &str,
    file: &str,
    lock: &Lock,
    store: &Store,
    options: &Options,
    command: &Arc<Watchdog>,
    load_time: &mut Duration,
) -> Result<Vec<MutationReport>, Vec<MutationFailure>> {
    let analysis = Analysis {
        baseline: |replay| replay.baseline(),
        analyze: |replay, (suite, coverage)| analyze(replay, &suite, coverage),
    };
    analyze_locked(
        program, goals, source, file, lock, store, options, command, load_time, &analysis,
    )
}

/// What a locked analysis does with each selected goal: `baseline` replays the locked body and keeps what `analyze`
/// needs, which starts only once every goal's baseline has passed (R-SYNTH-86, R-SYNTH-88).
pub(crate) struct Analysis<S, R> {
    pub(crate) baseline: fn(&Replay<'_>) -> Result<S, Vec<Diagnostic>>,
    pub(crate) analyze: fn(&Replay<'_>, S) -> Result<R, Vec<Diagnostic>>,
}

/// Runs `analysis` on the selected goals, in source order, after the preflight every locked analysis shares.
#[allow(clippy::too_many_arguments)]
pub(crate) fn analyze_locked<S, R>(
    program: &Program,
    goals: &[GoalId],
    source: &str,
    file: &str,
    lock: &Lock,
    store: &Store,
    options: &Options,
    command: &Arc<Watchdog>,
    load_time: &mut Duration,
    analysis: &Analysis<S, R>,
) -> Result<Vec<R>, Vec<MutationFailure>> {
    let mut goals = goals.to_vec();
    goals.sort_unstable_by_key(|goal| goal.0);
    goals.dedup();
    let selected = goals
        .into_iter()
        .map(|id| program.goals.get(id.0).map(|goal| (id, goal)))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| vec![MutationFailure::command(Diagnostic::internal_error())])?;
    let Some(&(_, first)) = selected.first() else {
        return Ok(Vec::new());
    };
    let original = Arc::new(program.clone());
    let mut loads = PreflightLoads::default();
    let mut failures = example_contradictions_by_goal(
        &original,
        source,
        file,
        Some(lock.pins()),
        store,
        options,
        Some(command),
        &mut loads,
    );
    *load_time += loads.time;
    if let Some(diagnostic) = failures
        .iter()
        .find_map(|(_, d)| (d.code == Code::InternalError).then_some(d))
    {
        return Err(vec![MutationFailure::command(diagnostic.clone())]);
    }
    within(command, first).map_err(command_failure)?;
    let load_failure = |goal: GoalId, diagnostic, version: Option<&String>| {
        let mut failure = MutationFailure::for_goal(goal, diagnostic);
        if let Some(version) = version {
            failure.trust.compiler_version = Some(version.clone());
            failure.trust.validation_cached = Some(false);
            failure.trust.examples_rerun = program
                .goals
                .get(goal.0)
                .filter(|g| !g.examples.is_empty())
                .map(|_| false);
        }
        failure
    };
    if !failures.is_empty() {
        if !loads.failures.is_empty() && !failures.iter().any(|(_, d)| d.code == Code::Timeout) {
            let loaded_failures: BTreeMap<_, _> = loads.failures.into_iter().collect();
            let mut lock_failures = Vec::new();
            for &(root, _) in &selected {
                lock_failures.extend(
                    reachable_goals(program, root)
                        .filter_map(|(id, _)| loaded_failures.get(&id).map(|diagnostic| (root, diagnostic.clone()))),
                );
            }
            lock_failures.append(&mut failures);
            failures = lock_failures;
            failures.sort_by_key(|(goal, _)| goal.0);
        }
        return Err(failures
            .into_iter()
            .map(|(goal, diagnostic)| load_failure(goal, diagnostic, loads.versions.get(&goal)))
            .collect());
    }
    let mut registries = Vec::with_capacity(selected.len());
    for &(goal, target) in &selected {
        within(command, target).map_err(command_failure)?;
        let start = std::time::Instant::now();
        let mut version = None;
        let registry = Registry::load_observed(program, goal, file, lock, store, |root| {
            version = Some(root.manifest.compiler_version.clone());
        });
        *load_time += start.elapsed();
        if let Err(found) = &registry
            && let Some(diagnostic) = found.iter().find(|d| d.code == Code::InternalError)
        {
            return Err(vec![MutationFailure::command(diagnostic.clone())]);
        }
        registries.push((registry, version));
    }
    let options = Options {
        backend: Backend::Interp,
        keep_events: false,
        record_events: false,
        commit_writes: false,
        ..options.clone()
    };
    let mut prepared = Vec::new();
    let mut failures = Vec::new();
    // Keep lock and replay diagnostics in source order for the ordinary command exit precedence.
    for ((goal, target), (registry, version)) in selected.into_iter().zip(&registries) {
        let registry = match registry {
            Ok(registry) => registry,
            Err(found) => {
                failures.extend(found.iter().cloned().map(|d| load_failure(goal, d, version.as_ref())));
                continue;
            }
        };
        let mut options = options.clone();
        options.evidence = Some(Default::default());
        options.effect_limits = velme_runtime_core::effects::EffectLimits::ceilings();
        let replay = Replay {
            program: Arc::clone(&original),
            goal,
            target,
            source,
            registry,
            options,
            command,
        };
        match within(command, target).and_then(|()| (analysis.baseline)(&replay)) {
            Ok(kept) => prepared.push((replay, kept)),
            Err(found)
                if found
                    .iter()
                    .any(|d| matches!(d.code, Code::InternalError | Code::Timeout)) =>
            {
                return Err(found.into_iter().map(|d| replay.failure(d)).collect());
            }
            Err(found) => failures.extend(found.into_iter().map(|d| replay.failure(d))),
        }
    }
    within(command, first).map_err(command_failure)?;
    if !failures.is_empty() {
        return Err(failures);
    }
    prepared
        .into_iter()
        .map(|(replay, kept)| {
            (analysis.analyze)(&replay, kept).map_err(|found| found.into_iter().map(|d| replay.failure(d)).collect())
        })
        .collect()
}

fn command_failure(found: Vec<Diagnostic>) -> Vec<MutationFailure> {
    found.into_iter().map(MutationFailure::command).collect()
}

fn analyze(
    replay: &Replay<'_>,
    suite: &TestInputs,
    branch_coverage: BranchCoverage,
) -> Result<MutationReport, Vec<Diagnostic>> {
    let Replay {
        program,
        goal,
        target,
        registry,
        command,
        ..
    } = replay;
    within(command, target)?;
    let locked = registry.get(*goal).ok_or_else(|| vec![Diagnostic::internal_error()])?;
    let catalogue = enumerate_watched(
        locked.ir.goal(),
        &Request {
            program,
            goal: *goal,
            calls: &locked.ir.goal().calls,
            origin: Origin::Complete,
        },
        &|| deadline(command, target),
    )
    .map_err(|diagnostic| vec![diagnostic])?;
    let mut trust = replay.options.locked_trust(target, &locked.manifest.compiler_version);
    trust.examples_rerun = (suite.examples > 0).then_some(true);
    let mut report = MutationReport {
        trust,
        goal: *goal,
        artifact_hash: locked.artifact,
        language_version: locked.manifest.language_version.clone(),
        examples: suite.examples,
        generated_inputs: suite.inputs.len() - suite.examples,
        candidates: Vec::new(),
        branch_coverage,
        counts: MutationCounts {
            attempted: catalogue.entries.len(),
            omitted: catalogue.omitted,
            ..MutationCounts::default()
        },
    };
    for entry in catalogue.entries {
        within(command, replay.target)?;
        let candidate = match entry.outcome {
            Outcome::Candidate(candidate) => candidate,
            Outcome::Invalid => {
                report.counts.invalid += 1;
                continue;
            }
            Outcome::Duplicate => {
                report.counts.duplicates += 1;
                continue;
            }
        };
        let verdict = replay.classify(suite, &Arc::from(candidate))?;
        match verdict {
            MutationVerdict::Caught { .. } => report.counts.caught += 1,
            MutationVerdict::Stopped { .. } => report.counts.stopped += 1,
            MutationVerdict::Survived => report.counts.survived += 1,
            MutationVerdict::Untested => report.counts.untested += 1,
        }
        report.candidates.push(MutationResult {
            path: entry.path,
            operator: entry.operator,
            verdict,
        });
    }
    within(command, target)?;
    if let Some(log) = &replay.options.evidence {
        log.finish(&mut report.trust);
    }
    Ok(report)
}

/// Sees each case the locked body completed, with its index in the suite, before its checks run.
pub(crate) type Completed<'a> = dyn FnMut(usize, &Invocation, &VerificationMeter) + 'a;

/// One selected goal whose locks are current, ready to replay on its suite.
pub(crate) struct Replay<'a> {
    pub(crate) program: Arc<Program>,
    pub(crate) goal: GoalId,
    pub(crate) target: &'a Goal,
    pub(crate) source: &'a str,
    pub(crate) registry: &'a Registry,
    pub(crate) options: Options,
    pub(crate) command: &'a Arc<Watchdog>,
}

impl Replay<'_> {
    fn failure(&self, diagnostic: Diagnostic) -> MutationFailure {
        let mut failure = MutationFailure::for_goal(self.goal, diagnostic);
        if let Some(locked) = self.registry.get(self.goal) {
            failure.trust = self
                .options
                .locked_trust(self.target, &locked.manifest.compiler_version);
            failure.trust.examples_rerun = (!self.target.examples.is_empty()).then_some(true);
            if let Some(log) = &self.options.evidence {
                log.finish(&mut failure.trust);
            }
        }
        failure
    }

    /// The baseline of a mutation analysis, with the branch outcomes it selects (R-RUN-40).
    fn baseline(&self) -> Result<(TestInputs, BranchCoverage), Vec<Diagnostic>> {
        let locked = self
            .registry
            .get(self.goal)
            .ok_or_else(|| vec![Diagnostic::internal_error()])?;
        let observer = (self.target.kind != GoalKind::Wired)
            .then(|| BranchObserver::new(&locked.ir, || deadline(self.command, self.target)).map(Arc::new))
            .transpose()
            .map_err(|d| vec![d])?;
        let suite = self.replay(observer.as_ref(), &mut |_, _, _| ())?;
        Ok((
            suite,
            observer
                .as_deref()
                .map_or_else(BranchCoverage::default, BranchObserver::report),
        ))
    }

    /// Replays the locked body on its whole suite, which must pass, and returns the suite.
    pub(crate) fn replay(
        &self,
        observer: Option<&Arc<BranchObserver>>,
        completed: &mut Completed<'_>,
    ) -> Result<TestInputs, Vec<Diagnostic>> {
        let mut checks = GoalChecks::new(&self.program, self.goal, self.source).map_err(|d| vec![d])?;
        let mut failures = Vec::new();
        // Preserve ordinary example diagnostics and their precedence before generation. The generated replay starts
        // after these examples, so each example's root checks run exactly once.
        for (case, example) in checks.examples().to_vec().into_iter().enumerate() {
            let watchdog = Watchdog::within(&self.options, self.command);
            checks.watch(Some(watchdog.interrupt()));
            let found = match self.invoke(
                None,
                observer,
                example.args.clone(),
                &VerificationEffects::Given(example.stubs.clone()),
                &watchdog,
            ) {
                Ok((invocation, meter)) => {
                    completed(case, &invocation, &meter);
                    let (found, fuel, _) = example_failures(&checks, &example, &invocation);
                    if let Some(abort) = found
                        .iter()
                        .find(|d| matches!(d.code, Code::InternalError | Code::Timeout))
                    {
                        return Err(vec![abort.clone()]);
                    }
                    meter.finish_checks(fuel).map_or_else(|limit| vec![limit], |()| found)
                }
                Err(found) => found,
            };
            if found
                .iter()
                .any(|d| matches!(d.code, Code::InternalError | Code::Timeout))
            {
                return Err(found);
            }
            within(&watchdog, self.target)?;
            failures.extend(found);
        }
        if !failures.is_empty() {
            return Err(failures);
        }
        let key = contract_key(&self.program, self.goal).map_err(|_| vec![Diagnostic::internal_error()])?;
        let suite = goal_inputs_watched(
            &self.program,
            self.goal,
            self.source,
            key,
            Some(self.command.interrupt()),
        )
        .map_err(|d| vec![d])?;
        within(self.command, self.target)?;
        test_verdict(
            self.target,
            self.verify_seen(&suite, suite.examples, None, observer, completed).0,
        )?;
        within(self.command, self.target)?;
        Ok(suite)
    }

    fn classify(&self, suite: &TestInputs, candidate: &Arc<ValidIr>) -> Result<MutationVerdict, Vec<Diagnostic>> {
        if suite.inputs.is_empty() {
            return Ok(MutationVerdict::Untested);
        }
        let (verdict, case) = self.verify(suite, 0, Some(candidate), None);
        match verdict {
            Verdict::Accepted(_) => Ok(MutationVerdict::Survived),
            Verdict::Rejected(rejection) => {
                let code = rejection.cause.code;
                let case = MutationCase::at(case, suite.examples);
                if matches!(
                    code,
                    Code::ExampleFailed | Code::CheckFailed | Code::OutputOutsideDomain
                ) {
                    Ok(MutationVerdict::Caught { code, case })
                } else {
                    Ok(MutationVerdict::Stopped { code, case })
                }
            }
            Verdict::Watchdog(diagnostic) | Verdict::Internal(diagnostic) | Verdict::RunLimit(diagnostic) => {
                Err(vec![diagnostic])
            }
        }
    }

    fn verify(
        &self,
        suite: &TestInputs,
        first_case: usize,
        candidate: Option<&Arc<ValidIr>>,
        observer: Option<&Arc<BranchObserver>>,
    ) -> (Verdict, usize) {
        self.verify_seen(suite, first_case, candidate, observer, &mut |_, _, _| ())
    }

    fn verify_seen(
        &self,
        suite: &TestInputs,
        first_case: usize,
        candidate: Option<&Arc<ValidIr>>,
        observer: Option<&Arc<BranchObserver>>,
        completed: &mut Completed<'_>,
    ) -> (Verdict, usize) {
        let mut last = first_case;
        let verdict = verify_from(
            &self.program,
            self.goal,
            self.source,
            suite,
            first_case,
            |case, inputs, effects| {
                last = case;
                let watchdog = Watchdog::within(&self.options, self.command);
                let invocation = self.invoke(candidate, observer, inputs, effects, &watchdog);
                if let Ok((invocation, meter)) = &invocation {
                    completed(case, invocation, meter);
                }
                (invocation, Some(watchdog.interrupt()))
            },
            Some(VerificationMeter::finish_checks),
        );
        (verdict, last)
    }

    fn invoke(
        &self,
        candidate: Option<&Arc<ValidIr>>,
        observer: Option<&Arc<BranchObserver>>,
        inputs: Vec<Value>,
        effects: &VerificationEffects,
        watchdog: &Arc<Watchdog>,
    ) -> Result<(Invocation, VerificationMeter), Vec<Diagnostic>> {
        within(watchdog, self.target)?;
        let options = crate::verification::options(&self.program, &self.options, effects);
        let invocation = verification_invocation(&self.program, self.goal, || {
            Ok(run_verification_case(
                &self.program,
                self.goal,
                self.source,
                self.registry,
                inputs,
                options,
                VerificationCase {
                    candidate: candidate.cloned(),
                    observer: observer.cloned(),
                    watchdog: Arc::clone(watchdog),
                },
            ))
        });
        if !invocation
            .as_ref()
            .is_err_and(|found| found.iter().any(|d| d.code == Code::InternalError))
        {
            within(watchdog, self.target)?;
        }
        let (invocation, meter) = invocation?;
        let meter = meter.ok_or_else(|| vec![Diagnostic::internal_error()])?;
        Ok((invocation, meter))
    }
}

pub(crate) fn within(watchdog: &Watchdog, goal: &Goal) -> Result<(), Vec<Diagnostic>> {
    deadline(watchdog, goal).map_err(|d| vec![d])
}

fn deadline(watchdog: &Watchdog, goal: &Goal) -> Result<(), Diagnostic> {
    if watchdog.timed_out() {
        return Err(Failure::from(Error::Interrupted).diagnostic(&goal.name, goal.span));
    }
    Ok(())
}
