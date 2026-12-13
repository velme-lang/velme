//! `velme build` (`compiler/20` R-CMP-20, `runtime/32` R-ART-15, `compiler/22` R-SYNTH-02): every goal of a file gets a
//! verified artifact and a lock entry, in post-order, one goal at a time (R-SYNTH-01, D-93). The lookup order is the lock,
//! then the store by `synthesis_key` after the identity step, then the provider; a goal that needs no provider makes no
//! contact with one (D-92).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use tokio::runtime::Builder;
use velme_builtins::Value;
use velme_check::{GoalChecks, Invocation, Membership, Refused, calls};
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_interp::Budget;
use velme_ir::{
    Fingerprint, Origin, Request, Synthesis, ValidIr, contract_key, signature, synthesis_key, to_canonical_string,
    validate,
};
use velme_sema::hir::{GoalId, GoalKind, Program};
use velme_synth::{
    AttemptFeedback, ChildRunner, Identity, Outcome, Rejection, Session, SynthBackend, SynthOptions, SynthProvider,
    Task, TestInput, TestInputs, Usage, Verdict, VerificationEffects, Verified, goal_inputs, provider_diagnostic,
    reaches_no_further, synthesize_with_prior_run_limit, verify,
};

use crate::artifact::{ArtifactFormat, Child, Manifest, Verification};
use crate::backend::Backend;
use crate::clock::{RebuildBudget, Watchdog};
use crate::leaf::limits;
use crate::lock::{Entry, Lock};
use crate::locked::{LockedGoal, load, load_for_rebuild};
use crate::registry::Registry;
use crate::sched::{GoalRun, Options, VerificationMeter, generated_outside, run_goal_metered, run_rebuild_answer};
use crate::store::{Store, StoreError};
use crate::synth_log;

mod stub_literals;

/// The compiler's version, recorded in every manifest (`runtime/32` R-ART-04).
const COMPILER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The provider id of an artifact the compiler wrote (`runtime/32` R-ART-07).
const COMPILER: &str = "compiler";

/// The provider id of an external backend, whose identity step can fail before its own name is known.
const EXTERNAL: &str = "external";

/// What a manifest records of who wrote the artifact (`runtime/32` R-ART-07, R-ART-21).
struct Provenance<'a> {
    provider: &'a str,
    prompt_version: Option<String>,
    model_version: Option<String>,
    backend: Option<String>,
}

impl Provenance<'_> {
    /// An artifact the compiler wrote.
    const COMPILER: Provenance<'static> = Provenance {
        provider: COMPILER,
        prompt_version: None,
        model_version: None,
        backend: None,
    };

    /// An artifact a provider wrote, under `identity`.
    fn of<'a>(identity: &'a Identity, input_version: &str) -> Provenance<'a> {
        Provenance {
            provider: &identity.provider,
            prompt_version: Some(input_version.to_owned()),
            model_version: Some(identity.model.clone()),
            backend: identity.backend.clone(),
        }
    }
}

/// What a build may do (`tooling/40` R-CLI-04, R-CLI-05, D-106).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    /// `velme build`: synthesize what has no fresh lock entry, and write the store and the lock.
    #[default]
    Build,
    /// `--offline`: no contact of any kind, the identity step and the store included, so a goal that isn't fresh in
    /// the lock is `VL0404`.
    Offline,
    /// `--locked`: no synthesis and no write. A goal whose lock entry is missing or changed, or whose locked artifact
    /// no longer passes its examples, is `VL0702`; a missing or damaged artifact file is `VL0701`/`VL0703`.
    /// Crossing a whole-run cap during verification reports `VL0611`.
    Locked,
}

/// What a build works on.
pub struct BuildInput<'a> {
    /// The checked program.
    pub program: &'a Program,
    /// Its source text.
    pub source: &'a str,
    /// The project root, where `velme.lock` and `.velme/` live.
    pub project: &'a Path,
    /// The file's path from the project root, as the lock names it (`tooling/40` R-CLI-19).
    pub file: &'a str,
    /// What the build may do.
    pub mode: Mode,
    /// The provider, or `None` where synthesis is impossible by construction (`compiler/20` R-CMP-19).
    pub backend: Option<&'a dyn SynthBackend>,
    /// The `[synthesis]` settings.
    pub options: SynthOptions,
    /// How verification runs are scheduled and watched. Their backend is always the interpreter, whatever this says
    /// (`runtime/31` R-SBX-17, D-80).
    pub run: Options,
}

/// Where a goal's artifact came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The lock entry was fresh (`runtime/32` R-ART-14).
    Lock,
    /// The lock entry was fresh and the artifact passed its examples and checks again against a changed child (R-ART-22).
    Reverified,
    /// The store held an artifact built under the same `synthesis_key`.
    Store,
    /// The provider wrote it and it passed verification.
    Synthesized,
    /// The compiler wrote it: a wired goal (D-4).
    Compiler,
}

/// How one goal ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// It has an artifact, from `Source`.
    Built(Source),
    /// It has none: `VL04xx` other than the two below, `VL0503`, `VL0603`, `VL0607`, `VL0611`, `VL0901`.
    Failed,
    /// `VL0408`: queued for a person or tool.
    Pending,
    /// `VL0409`: a goal it calls has none.
    Blocked,
}

/// One goal of the build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalOutcome {
    /// The goal's name.
    pub goal: String,
    /// How it ended.
    pub status: Status,
    /// Why it has no artifact.
    pub diagnostics: Vec<Diagnostic>,
    /// What the learner should also know: a checked-again failure (R-SYNTH-46).
    pub notes: Vec<String>,
    /// One line per failed attempt, for `--verbose` (R-SYNTH-13).
    pub attempts: Vec<String>,
    /// Generated inputs omitted because they reached an outbound operation.
    pub omitted_inputs: u64,
}

impl GoalOutcome {
    fn with_omissions(mut self, count: u64) -> Self {
        self.omitted_inputs = count;
        if count != 0 {
            self.notes.push(format!(
                "Omitted {count} generated inputs. Add examples with send fixtures."
            ));
        }
        self
    }
}

/// The build summary (`compiler/22` R-SYNTH-21).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    /// Provider calls made.
    pub calls: usize,
    /// Tokens used.
    pub usage: Usage,
    /// Goals whose lock entry was fresh.
    pub lock_hits: usize,
    /// Goals taken from the store.
    pub store_hits: usize,
    /// Goals the provider wrote.
    pub synthesized: usize,
}

/// What a build did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildReport {
    /// One per goal, in the order they were built.
    pub goals: Vec<GoalOutcome>,
    /// Problems that belong to no goal: an unreadable or unwritable lock.
    pub diagnostics: Vec<Diagnostic>,
    /// Changed answers on same-signature rebuilds (R-CLI-35).
    pub notices: Vec<String>,
    /// The summary.
    pub summary: Summary,
}

/// Builds every goal of `input.program` that has no fresh lock entry and writes the store and the lock. `first_contact`
/// is called once, before anything reaches a provider, the identity step included, so the caller can print what is sent
/// (`tooling/41` R-SEC-12); a build that contacts none never calls it.
/// `program` must have passed `velme_synth::domain_passes` after analysis: an example input outside its domain is
/// `VL0607`, a Velme bug, only because that pass refused it first (R-RUN-28).
pub fn build(input: &BuildInput<'_>, first_contact: &mut dyn FnMut()) -> BuildReport {
    let failed = |diagnostic| BuildReport {
        goals: Vec::new(),
        diagnostics: vec![diagnostic],
        notices: Vec::new(),
        summary: Summary::default(),
    };
    let runtime = match Builder::new_current_thread().build() {
        Ok(runtime) => runtime,
        Err(_) => return failed(Diagnostic::internal_error()),
    };
    let lock = match Lock::read(input.project) {
        Ok(lock) => lock.unwrap_or_else(|| Lock::new(input.program.language_version.clone())),
        Err(error) => return failed(error.diagnostic()),
    };
    runtime.block_on(Build::new(input, lock).run(first_contact))
}

/// The state of one build.
struct Build<'a> {
    input: &'a BuildInput<'a>,
    verification_program: Arc<Program>,
    /// The input's run options on the interpreter: verification, the `--locked` one too, never runs on WASM
    /// (`runtime/31` R-SBX-17).
    verification: Options,
    store: Store,
    lock: Lock,
    session: Session,
    /// The goals with an artifact, loaded or built.
    built: BTreeMap<GoalId, LockedGoal>,
    /// The goals with none, and the code each ended with (R-SYNTH-42).
    failed: BTreeMap<GoalId, Code>,
    /// The goals whose artifact changed, or that were checked again against a child that did (R-ART-22).
    touched: BTreeSet<GoalId>,
    /// The goals whose failed locked artifact must be replaced or unpinned in this build.
    rejected: BTreeSet<GoalId>,
    /// Each goal's inputs for checking what the lock and the store hold, made and walked once (D-167).
    inputs: BTreeMap<GoalId, Result<Arc<TestInputs>, Diagnostic>>,
    identity: Option<Result<Identity, velme_synth::ProviderError>>,
    provider: Option<Box<dyn SynthProvider>>,
    summary: Summary,
}

impl<'a> Build<'a> {
    fn new(input: &'a BuildInput<'a>, lock: Lock) -> Self {
        Build {
            input,
            verification_program: Arc::new(input.program.clone()),
            verification: Options {
                backend: Backend::Interp,
                ..input.run.clone()
            },
            store: Store::new(input.project),
            lock,
            session: Session::new(input.options.clone()).with_wall_clock(Arc::clone(&input.run.wall_clock)),
            built: BTreeMap::new(),
            failed: BTreeMap::new(),
            touched: BTreeSet::new(),
            rejected: BTreeSet::new(),
            inputs: BTreeMap::new(),
            identity: None,
            provider: None,
            summary: Summary::default(),
        }
    }

    async fn run(mut self, first_contact: &mut dyn FnMut()) -> BuildReport {
        let diagnostics = crate::verification::example_contradictions(
            &self.verification_program,
            self.input.source,
            self.input.file,
            Some(&self.lock),
            &self.store,
            &self.verification,
            None,
        );
        if !diagnostics.is_empty() {
            return BuildReport {
                goals: Vec::new(),
                diagnostics,
                notices: Vec::new(),
                summary: self.summary,
            };
        }
        let before = self.lock.clone();
        let mut goals = Vec::new();
        for id in post_order(self.input.program) {
            let outcome = self.goal(id, first_contact).await;
            if let Some(code) = outcome.diagnostics.first().map(|d| d.code)
                && !matches!(outcome.status, Status::Built(_))
            {
                self.failed.insert(id, code);
                // Drop an unreplaced pin after a conclusive failed recheck (R-ART-22, D-100, D-261). Callers are
                // blocked and `velme run` asks for a build when it reaches the missing entry.
                if self.rejected.contains(&id)
                    && let Some(target) = self.input.program.goals.get(id.0)
                {
                    self.lock.remove(self.input.file, &target.name);
                }
            }
            goals.push(outcome);
        }
        let mut diagnostics = Vec::new();
        let names: Vec<&str> = self.input.program.goals.iter().map(|g| g.name.as_str()).collect();
        // A locked build writes nothing, and ignores the entries of goals no longer in the source (D-106).
        if self.input.mode != Mode::Locked {
            self.lock.retain_declared(self.input.file, &names);
            self.lock.language.clone_from(&self.input.program.language_version);
        }
        let mut notices = Vec::new();
        if self.input.mode != Mode::Locked && self.lock != before {
            match self.lock.write(self.input.project) {
                Ok(()) => notices = self.rebuild_notices(&before),
                Err(error) => diagnostics.push(
                    Diagnostic::new(
                        Code::FileError,
                        Span::default(),
                        format!("I couldn't write `velme.lock`: {error}."),
                    )
                    .with_file(crate::lock::LOCK_FILE),
                ),
            }
        }
        self.summary.calls = self.session.calls();
        self.summary.usage = self.session.usage();
        BuildReport {
            goals,
            diagnostics,
            notices,
            summary: self.summary,
        }
    }

    fn rebuild_notices(&mut self, before: &Lock) -> Vec<String> {
        let BuildInput { program, file, .. } = self.input;
        let mut current = None;
        let mut budget = None;
        let mut notices = Vec::new();
        for (index, target) in program.goals.iter().enumerate() {
            let (Some(old), Some(new)) = (before.entry(file, &target.name), self.lock.entry(file, &target.name)) else {
                continue;
            };
            if old.signature != new.signature || old.artifact == new.artifact {
                continue;
            }
            let id = GoalId(index);
            let key = new.contract_key;
            let budget = budget.get_or_insert_with(|| Arc::new(RebuildBudget::start(&self.verification)));
            let mut answers = RebuildAnswers::default();
            if let Some(Ok(inputs)) = self.inputs.get(&id) {
                answers.unavailable_tail = 0..inputs.inputs.len();
                if let Some(previous) = load_for_rebuild(program, &target.name, file, before, &self.store, budget) {
                    let current = current.get_or_insert_with(|| Registry::of(std::mem::take(&mut self.built)));
                    if current.get(id).is_some() {
                        answers = self.changed_inputs(id, inputs, key, &previous, current, budget);
                    }
                }
            }
            notices.push(rebuild_notice(&target.name, &answers));
        }
        notices
    }

    fn changed_inputs(
        &self,
        id: GoalId,
        inputs: &TestInputs,
        key: Fingerprint,
        previous: &(Program, GoalId, Registry),
        current: &Registry,
        budget: &Arc<RebuildBudget>,
    ) -> RebuildAnswers {
        let BuildInput { program, source, .. } = self.input;
        let mut answers = RebuildAnswers {
            unavailable_tail: 0..inputs.inputs.len(),
            ..RebuildAnswers::default()
        };
        if budget.stopped() {
            return answers;
        }
        let Ok(checks) = GoalChecks::new(program, id, source) else {
            return answers;
        };
        for (index, input) in inputs.inputs.iter().enumerate() {
            if budget.stopped() {
                break;
            }
            let example = checks.examples().get(index);
            let label = || {
                if budget.deadline_elapsed() {
                    return format!("input {}", index + 1);
                }
                if example.is_some_and(|example| !example.stubs.is_empty())
                    && let Ok(identity) = serde_json::from_str::<serde_json::Value>(&input.json)
                    && let Some(inputs) = identity.get("inputs")
                {
                    return format!("example {} at {}", index + 1, inputs);
                }
                input.json.clone()
            };
            let effects = match example {
                Some(example) => VerificationEffects::Given(example.stubs.clone()),
                None => VerificationEffects::Generated {
                    contract_key: key,
                    case: index - inputs.examples,
                    results: Arc::default(),
                },
            };
            let options = crate::verification::options(&self.verification_program, &self.verification, &effects);
            let answer = |program, goal, registry| {
                // The scheduler runs a runtime of its own, which can't start inside the build's.
                std::thread::scope(|scope| {
                    scope
                        .spawn(|| {
                            run_rebuild_answer(
                                program,
                                goal,
                                source,
                                registry,
                                input.args.clone(),
                                options.clone(),
                                Arc::clone(budget),
                            )
                        })
                        .join()
                })
                .ok()
                .flatten()
            };
            let pair = answer(&previous.0, previous.1, &previous.2)
                .and_then(|old| answer(program, id, current).map(|new| (old, new)));
            if let Some((old, new)) = pair {
                let changed = old != new;
                if budget.deadline_elapsed() {
                    break;
                }
                answers.compared += 1;
                if changed {
                    answers.changed.insert(label());
                }
            } else {
                if budget.stopped() {
                    break;
                }
                answers.unavailable.insert(label());
            }
            answers.unavailable_tail.start = index + 1;
        }
        answers
    }

    async fn goal(&mut self, id: GoalId, first_contact: &mut dyn FnMut()) -> GoalOutcome {
        let program = self.input.program;
        let Some(target) = program.goals.get(id.0) else {
            return outcome("", Status::Failed, vec![Diagnostic::internal_error()]);
        };
        let (name, span) = (target.name.clone(), target.span);
        if self.input.mode == Mode::Locked {
            return self.locked(id, &name, span);
        }
        if let Some(blocked) = self.blocked(id, &name, span) {
            return blocked;
        }
        let mut notes = Vec::new();
        let mut feedback = Vec::new();
        let mut run_limit = None;
        if let Ok(locked) = load(program, id, self.input.file, &self.lock, &self.store) {
            // The manifest doesn't record the artifacts of its children, so every locked goal is checked again against
            // the current ones on every build, on the interpreter and with no provider (R-ART-22). One that no longer
            // passes is stale and goes through ordinary synthesis.
            let candidate = locked.ir.clone();
            let verdict = match self.verify(id, &candidate) {
                Ok(verdict) => verdict,
                Err(d) => return outcome(&name, Status::Failed, vec![d]),
            };
            match verdict {
                Verdict::Accepted(verified) => {
                    self.summary.lock_hits += 1;
                    // Only a goal with a callee that changed is itself changed for the note of its own callers.
                    if target_calls(program, id).any(|c| self.touched.contains(&c)) {
                        self.touched.insert(id);
                    }
                    self.built.insert(id, locked);
                    let source = if target.bindings.is_empty() {
                        Source::Lock
                    } else {
                        Source::Reverified
                    };
                    return done(&name, Status::Built(source), notes).with_omissions(verified.omitted_inputs);
                }
                Verdict::Rejected(rejection) => {
                    // Offline nothing is synthesized, so the entry isn't dropped: only a failed re-verification and a
                    // failed re-synthesis together drop it (D-100, D-106).
                    if self.input.mode != Mode::Offline {
                        self.rejected.insert(id);
                    }
                    notes.push(self.recheck_note(id, &rejection.line));
                    feedback.push(previous(program, id, &candidate, &rejection));
                }
                Verdict::RunLimit(d) if self.input.mode != Mode::Offline => {
                    // A changed child and an ancestor that exceeds the cap cannot be pinned together (D-261).
                    if target_calls(program, id).any(|c| self.touched.contains(&c)) {
                        self.rejected.insert(id);
                    }
                    let rejection = Rejection::run_limit(&d);
                    notes.push(self.recheck_note(id, &rejection.line));
                    feedback.push(previous(program, id, &candidate, &rejection));
                    run_limit = Some(retarget(d, span));
                }
                Verdict::Watchdog(d) | Verdict::RunLimit(d) => {
                    return outcome(&name, Status::Failed, vec![retarget(d, span)]);
                }
                Verdict::Internal(d) => return outcome(&name, Status::Failed, vec![d]),
            }
        }
        let mut result = if self.input.mode == Mode::Offline {
            // Not fresh in the lock, and nothing may be contacted or looked up (R-CLI-05).
            outcome(&name, Status::Failed, vec![velme_synth::offline(&name, span)])
        } else if target.kind == GoalKind::Wired {
            self.wired(id, &name, span)
        } else {
            self.synthesize(id, &name, span, feedback, run_limit, first_contact)
                .await
        };
        notes.append(&mut result.notes);
        noted(result, notes)
    }

    /// `id` blocked by a goal it calls that has no artifact, if there is one (`VL0409`).
    fn blocked(&self, id: GoalId, name: &str, span: Span) -> Option<GoalOutcome> {
        let program = self.input.program;
        let target = program.goals.get(id.0)?;
        let (child, code) = target
            .bindings
            .iter()
            .find_map(|b| self.failed.get(&b.callee).map(|code| (b.callee, *code)))?;
        let child_name = program.goals.get(child.0).map_or("", |g| g.name.as_str());
        // A locked build builds nothing, so it says what it did not do (`reference/90` VL0409).
        let message = if self.input.mode == Mode::Locked {
            format!("`{name}` wasn't checked because `{child_name}` isn't usable.")
        } else {
            format!("`{name}` wasn't built because `{child_name}` couldn't be built.")
        };
        let d = Diagnostic::new(Code::SynthesisBlocked, span, message)
            .with_note(format!("`{child_name}` ended with {}", code.as_str()));
        Some(outcome(name, Status::Blocked, vec![d]))
    }

    /// A goal of a `--locked` build: its locked artifact loaded and verified as `build` does, with no provider and no
    /// write; whatever is wrong is reported and nothing is dropped or replaced (R-ART-15, D-106).
    fn locked(&mut self, id: GoalId, name: &str, span: Span) -> GoalOutcome {
        let program = self.input.program;
        let locked = match load(program, id, self.input.file, &self.lock, &self.store) {
            Ok(locked) => locked,
            Err(error) => return outcome(name, Status::Failed, vec![error.diagnostic(name, span)]),
        };
        if let Some(blocked) = self.blocked(id, name, span) {
            return blocked;
        }
        let verdict = match self.verify(id, &locked.ir) {
            Ok(verdict) => verdict,
            Err(d) => return outcome(name, Status::Failed, vec![d]),
        };
        match verdict {
            Verdict::Accepted(verified) => {
                self.summary.lock_hits += 1;
                let source = if program.goals.get(id.0).is_some_and(|g| g.bindings.is_empty()) {
                    Source::Lock
                } else {
                    Source::Reverified
                };
                self.built.insert(id, locked);
                done(name, Status::Built(source), Vec::new()).with_omissions(verified.omitted_inputs)
            }
            Verdict::Rejected(rejection) => {
                let d = Diagnostic::new(
                    Code::LockStale,
                    span,
                    format!("`{name}` no longer passes its examples — run `velme build`."),
                )
                .with_note(rejection.line);
                outcome(name, Status::Failed, vec![d])
            }
            Verdict::Watchdog(d) | Verdict::RunLimit(d) => outcome(name, Status::Failed, vec![retarget(d, span)]),
            Verdict::Internal(d) => outcome(name, Status::Failed, vec![d]),
        }
    }

    /// The children of `id` that changed in this build, quoted and named (R-SYNTH-46).
    fn changed_children(&self, id: GoalId) -> Vec<String> {
        let program = self.input.program;
        target_calls(program, id)
            .filter(|c| self.touched.contains(c))
            .filter_map(|c| program.goals.get(c.0).map(|g| format!("`{}`", g.name)))
            .collect()
    }

    /// The note of a goal that was checked again and no longer passes, naming the children that changed (R-SYNTH-46).
    fn recheck_note(&self, id: GoalId, line: &str) -> String {
        let name = self.input.program.goals.get(id.0).map_or("", |g| g.name.as_str());
        let changed = self.changed_children(id);
        if changed.is_empty() && target_calls(self.input.program, id).next().is_none() {
            format!("the locked version of `{name}` was checked again, and no longer passes: {line}")
        } else if changed.is_empty() {
            format!("`{name}` was checked again against the goals it calls, and no longer passes: {line}")
        } else {
            format!(
                "`{name}` was checked again because {} changed, and no longer passes: {line}",
                changed.join(" and ")
            )
        }
    }

    /// The note of a stored version of a goal that doesn't pass, naming the children that changed (R-SYNTH-46).
    fn stored_note(&self, id: GoalId, line: &str) -> String {
        let name = self.input.program.goals.get(id.0).map_or("", |g| g.name.as_str());
        let changed = self.changed_children(id);
        if changed.is_empty() {
            format!("a stored version of `{name}` didn't pass: {line}")
        } else {
            format!(
                "a stored version of `{name}` didn't pass after {} changed: {line}",
                changed.join(" and ")
            )
        }
    }

    /// Verifies `candidate` for `id` against the children built so far, on the goal's inputs. A domain predicate out of
    /// budget while they are made or walked is the goal's failure, not a verdict: a lock hit in this state is that stop,
    /// not a stale entry going on to a billed synthesis (R-SYNTH-63, D-167).
    fn verify(&mut self, id: GoalId, candidate: &ValidIr) -> Result<Verdict, Diagnostic> {
        let inputs = self.goal_inputs(id)?;
        let (program, source) = (self.input.program, self.input.source);
        let runner = Runner { build: self, goal: id };
        Ok(verify(program, id, source, &inputs, candidate, &runner))
    }

    /// The inputs of `id`, made and walked on its first verification in this build and reused by the rest (D-167).
    fn goal_inputs(&mut self, id: GoalId) -> Result<Arc<TestInputs>, Diagnostic> {
        if let Some(made) = self.inputs.get(&id) {
            return made.clone();
        }
        let made = self.make_inputs(id).map(Arc::new);
        self.inputs.insert(id, made.clone());
        made
    }

    fn make_inputs(&self, id: GoalId) -> Result<TestInputs, Diagnostic> {
        let (program, source) = (self.input.program, self.input.source);
        let contract = contract_key(program, id).map_err(|_| Diagnostic::internal_error())?;
        let made = goal_inputs(program, id, source, contract)?;
        Runner { build: self, goal: id }.admit(&made.inputs)?;
        Ok(made)
    }

    /// A wired goal: the compiler's IR, verified like any candidate, needing no provider (D-4, AC-CMP-06).
    fn wired(&mut self, id: GoalId, name: &str, span: Span) -> GoalOutcome {
        let program = self.input.program;
        let internal = || outcome(name, Status::Failed, vec![Diagnostic::internal_error()]);
        let Ok(compiler_calls) = calls(program, id) else {
            return internal();
        };
        let Ok(goal) = velme_ir::wired_goal(program, id, compiler_calls.clone()) else {
            return internal();
        };
        let Ok(text) = to_canonical_string(&goal) else {
            return internal();
        };
        let request = Request {
            program,
            goal: id,
            calls: &compiler_calls,
            origin: Origin::Complete,
        };
        let Ok(ir) = validate(&text, &request) else {
            return internal();
        };
        let verdict = match self.verify(id, &ir) {
            Ok(verdict) => verdict,
            Err(d) => return outcome(name, Status::Failed, vec![d]),
        };
        let verified = match verdict {
            Verdict::Accepted(verified) => verified,
            Verdict::Rejected(rejection) => {
                let check = if rejection.cause.name.is_empty() {
                    "its run"
                } else {
                    rejection.cause.name.as_str()
                };
                let d = Diagnostic::new(
                    Code::VerificationFailed,
                    span,
                    format!("The generated program didn't pass `{check}` for {}.", rejection.input),
                )
                .with_help("check the goal's examples and checks against what its calls give");
                return outcome(name, Status::Failed, vec![d]);
            }
            Verdict::Watchdog(d) | Verdict::RunLimit(d) => {
                return outcome(name, Status::Failed, vec![retarget(d, span)]);
            }
            Verdict::Internal(d) => return outcome(name, Status::Failed, vec![d]),
        };
        let synthesis = Synthesis {
            input_version: COMPILER,
            compiler_version: COMPILER_VERSION,
            provider: COMPILER,
            model: "",
        };
        let omitted = verified.omitted_inputs;
        match self.store_artifact(id, name, span, ir, verified, &synthesis, Provenance::COMPILER) {
            Ok(()) => done(name, Status::Built(Source::Compiler), Vec::new()).with_omissions(omitted),
            Err(d) => outcome(name, Status::Failed, vec![d]),
        }
    }

    async fn synthesize(
        &mut self,
        id: GoalId,
        name: &str,
        span: Span,
        mut feedback: Vec<AttemptFeedback>,
        mut run_limit: Option<Diagnostic>,
        first_contact: &mut dyn FnMut(),
    ) -> GoalOutcome {
        let mut notes: Vec<String> = Vec::new();
        let fail = |d: Diagnostic| {
            let status = if d.code == Code::SynthesisPending {
                Status::Pending
            } else {
                Status::Failed
            };
            outcome(name, status, vec![d])
        };
        let program = self.input.program;
        let Some(backend) = self.input.backend else {
            let d = run_limit
                .unwrap_or_else(|| velme_synth::unavailable(name, span, Some("this build may not use a provider")));
            return fail(d);
        };
        if self.identity.is_none() {
            first_contact();
            let identity = backend.identify_for_language(program.version()).await;
            if let Err(error) = &identity
                && reaches_no_further(error)
            {
                self.session.stop(error);
            }
            self.identity = Some(identity);
        }
        let identity = match &self.identity {
            Some(Ok(identity)) => identity.clone(),
            Some(Err(error)) => return fail(provider_diagnostic(error, EXTERNAL, name, span)),
            None => return fail(Diagnostic::internal_error()),
        };
        let Ok(contract) = contract_key(program, id) else {
            return fail(Diagnostic::internal_error());
        };
        let pinned = self.lock.entry(self.input.file, name).map(|e| e.artifact);
        let Some(goal) = program.goals.get(id.0) else {
            return fail(Diagnostic::internal_error());
        };
        let input_version = velme_synth::goal_input_version(&identity.input_version, program.builtins_version(goal));
        let synthesis = Synthesis {
            input_version: &input_version,
            compiler_version: COMPILER_VERSION,
            provider: &identity.provider,
            model: &identity.model,
        };
        let Ok(key) = synthesis_key(contract, &synthesis) else {
            return fail(Diagnostic::internal_error());
        };
        // Step 2 of the lookup: an artifact built under the same key, loaded like any other (R-ART-10).
        for artifact in self.store.find_by_synthesis_key(key) {
            let Ok(signature) = signature(program, id) else {
                continue;
            };
            let mut probe = Lock::new(program.language_version.clone());
            probe.insert(Entry {
                file: self.input.file.to_owned(),
                name: name.to_owned(),
                signature,
                contract_key: contract,
                artifact,
            });
            if let Ok(locked) = load(program, id, self.input.file, &probe, &self.store) {
                // A hit is verified like any candidate before it is pinned, whoever wrote it (D-46, T-12): the store
                // checks its hashes, not its behaviour. A hit already found to fail in this build (the lock's own
                // artifact) isn't tried again.
                if pinned == Some(artifact) && !feedback.is_empty() {
                    continue;
                }
                let verdict = match self.verify(id, &locked.ir) {
                    Ok(verdict) => verdict,
                    Err(d) => return fail(d),
                };
                let omitted = match verdict {
                    Verdict::Accepted(verified) => verified.omitted_inputs,
                    Verdict::Rejected(rejection) => {
                        notes.push(self.stored_note(id, &rejection.line));
                        feedback.push(previous(program, id, &locked.ir, &rejection));
                        run_limit = None;
                        continue;
                    }
                    Verdict::RunLimit(d) => {
                        let rejection = Rejection::run_limit(&d);
                        notes.push(self.stored_note(id, &rejection.line));
                        if run_limit.is_some() || feedback.is_empty() {
                            run_limit = Some(retarget(d, span));
                        }
                        feedback.push(previous(program, id, &locked.ir, &rejection));
                        continue;
                    }
                    Verdict::Watchdog(d) => return fail(retarget(d, span)),
                    Verdict::Internal(d) => return fail(d),
                };
                // A locked build writes nothing, not even a modification time (D-111).
                if self.input.mode != Mode::Locked {
                    self.store.touch(artifact);
                }
                self.pin(id, name, signature, contract, artifact, pinned);
                self.built.insert(id, locked);
                self.summary.store_hits += 1;
                // The stored versions that failed before this one are of no interest once one is taken.
                return done(name, Status::Built(Source::Store), Vec::new()).with_omissions(omitted);
            }
        }
        // Step 3: after one `VL0404` the provider is contacted no more, so every goal that gets this far ends with it and
        // no request (R-SYNTH-45, D-93).
        if let Some(error) = self.session.stopped() {
            return noted(fail(velme_synth::stopped_diagnostic(error, name, span)), notes);
        }
        if self.provider.is_none() {
            match backend.open(&identity) {
                Ok(provider) => self.provider = Some(provider),
                Err(error) => return fail(provider_diagnostic(&error, &identity.provider, name, span)),
            }
        }
        let Some(provider) = self.provider.take() else {
            return fail(Diagnostic::internal_error());
        };
        let task = Task {
            program,
            goal: id,
            source: self.input.source,
            contract_key: contract,
            synthesis_key: key,
            feedback,
        };
        let mut session = std::mem::replace(
            &mut self.session,
            Session::new(self.input.options.clone()).with_wall_clock(Arc::clone(&self.input.run.wall_clock)),
        );
        let synthesized = {
            let runner = Runner { build: self, goal: id };
            synthesize_with_prior_run_limit(&mut session, provider.as_ref(), &task, &runner, run_limit).await
        };
        let records = session.take_records();
        self.session = session;
        self.provider = Some(provider);
        // Never a build failure: a log that can't be written is a line for `-v` (R-SYNTH-23, D-109).
        let logged = synth_log::append(
            self.input.project,
            &synth_log::Goal {
                file: self.input.file,
                goal: name,
                key,
                provider: &identity.provider,
                model: &identity.model,
            },
            &records,
        );
        let unlogged = logged.err();
        let mut result = match synthesized {
            Outcome::Failed(failure) => {
                let mut result = noted(fail(failure.diagnostic), notes);
                result.attempts = failure.attempts;
                result
            }
            Outcome::Built(built) => {
                let omitted = built.verified.omitted_inputs;
                let stored = self.store_artifact(
                    id,
                    name,
                    span,
                    built.ir,
                    built.verified,
                    &synthesis,
                    Provenance::of(&identity, &input_version),
                );
                match stored {
                    Ok(()) => {
                        if pinned.is_some() {
                            self.inputs.insert(id, Ok(Arc::new(built.inputs)));
                        }
                        self.summary.synthesized += 1;
                        done(name, Status::Built(Source::Synthesized), notes).with_omissions(omitted)
                    }
                    Err(d) => noted(fail(d), notes),
                }
            }
        };
        result.attempts.extend(unlogged);
        result
    }

    /// Writes the artifact of a verified `ir` and pins it (R-ART-11); the store refusing it is `VL0607` (R-SYNTH-47).
    #[allow(clippy::too_many_arguments)]
    fn store_artifact(
        &mut self,
        id: GoalId,
        name: &str,
        span: Span,
        ir: ValidIr,
        verified: Verified,
        synthesis: &Synthesis<'_>,
        provenance: Provenance<'_>,
    ) -> Result<(), Diagnostic> {
        let program = self.input.program;
        let (Ok(contract), Ok(sig)) = (contract_key(program, id), signature(program, id)) else {
            return Err(Diagnostic::internal_error());
        };
        let key = synthesis_key(contract, synthesis)?;
        let mut manifest = manifest(program, id, &ir, key)?;
        manifest.provider = provenance.provider.to_owned();
        manifest.prompt_version = provenance.prompt_version;
        manifest.model_version = provenance.model_version;
        manifest.backend = provenance.backend;
        manifest.verification = Verification {
            examples: verified.examples,
            generated_inputs: verified.generated_inputs,
            input_set: verified.input_set,
            max_fuel_observed: verified.max_fuel_observed,
        };
        let artifact = match self.store.put(&manifest, &ir) {
            Ok(artifact) => artifact,
            Err(StoreError::Io(error)) => {
                return Err(Diagnostic::new(
                    Code::FileError,
                    span,
                    format!("I couldn't store the built version of `{name}`: {error}."),
                ));
            }
            Err(_) => return Err(Diagnostic::internal_error()),
        };
        let previous = self.lock.entry(self.input.file, name).map(|e| e.artifact);
        self.pin(id, name, sig, contract, artifact, previous);
        self.built.insert(id, LockedGoal { artifact, manifest, ir });
        Ok(())
    }

    /// Pins `artifact` for the goal, and marks it touched if that changes what the lock held (R-ART-22).
    fn pin(
        &mut self,
        id: GoalId,
        name: &str,
        signature: Fingerprint,
        contract_key: Fingerprint,
        artifact: Fingerprint,
        previous: Option<Fingerprint>,
    ) {
        if previous != Some(artifact) {
            self.touched.insert(id);
        }
        self.lock.insert(Entry {
            file: self.input.file.to_owned(),
            name: name.to_owned(),
            signature,
            contract_key,
            artifact,
        });
    }
}

/// The goals `id` calls.
fn target_calls(program: &Program, id: GoalId) -> impl Iterator<Item = GoalId> + '_ {
    program
        .goals
        .get(id.0)
        .into_iter()
        .flat_map(|g| g.bindings.iter().map(|b| b.callee))
}

fn outcome(goal: &str, status: Status, diagnostics: Vec<Diagnostic>) -> GoalOutcome {
    GoalOutcome {
        goal: goal.to_owned(),
        status,
        diagnostics,
        notes: Vec::new(),
        attempts: Vec::new(),
        omitted_inputs: 0,
    }
}

fn done(goal: &str, status: Status, notes: Vec<String>) -> GoalOutcome {
    GoalOutcome {
        goal: goal.to_owned(),
        status,
        diagnostics: Vec::new(),
        notes,
        attempts: Vec::new(),
        omitted_inputs: 0,
    }
}

/// `outcome` with `notes` as its notes.
fn noted(mut outcome: GoalOutcome, notes: Vec<String>) -> GoalOutcome {
    outcome.notes = notes;
    outcome
}

/// A watchdog failure, pointing at the goal.
fn retarget(mut d: Diagnostic, span: Span) -> Diagnostic {
    d.span = span;
    d
}

/// The earlier attempt a checked-again failure becomes in the first request (R-SYNTH-46). Replay builds use this same
/// path. For send, verification already makes the provider diagnostics structural (a run limit has a fixed message).
fn previous(program: &Program, id: GoalId, ir: &ValidIr, rejection: &Rejection) -> AttemptFeedback {
    let reply = if stub_literals::matches(program, id, ir) {
        String::new()
    } else {
        let mut goal = ir.goal().clone();
        goal.calls.clear();
        to_canonical_string(&goal).unwrap_or_default()
    };
    AttemptFeedback {
        reply,
        diagnostics: rejection.diagnostics.clone(),
    }
}

/// The goals in a topological order: each after every goal it calls, always the ready goal with the lowest source index
/// next (`compiler/22` R-SYNTH-01, D-93).
fn post_order(program: &Program) -> Vec<GoalId> {
    let mut order: Vec<GoalId> = Vec::new();
    let mut done = vec![false; program.goals.len()];
    while order.len() < program.goals.len() {
        let ready = (0..program.goals.len()).find(|&i| {
            !done.get(i).copied().unwrap_or(true)
                && target_calls(program, GoalId(i)).all(|c| done.get(c.0).copied().unwrap_or(true))
        });
        // A call cycle is an error of the program, which never gets this far; nothing ready ends the walk.
        let Some(next) = ready else { break };
        if let Some(slot) = done.get_mut(next) {
            *slot = true;
        }
        order.push(GoalId(next));
    }
    order
}

/// The manifest of `ir` under `key`, before the provider and verification are filled in (`runtime/32` §3).
pub(crate) fn manifest(program: &Program, id: GoalId, ir: &ValidIr, key: Fingerprint) -> Result<Manifest, Diagnostic> {
    let target = program.goals.get(id.0).ok_or_else(Diagnostic::internal_error)?;
    let goal = ir.goal();
    // Every call a run may make, a gate's arms' included (INV-6).
    let children = goal
        .flat_calls()
        .map(|call| {
            Ok(Child {
                binding: call.binding.clone(),
                goal: call.goal.clone(),
                signature: call.goal_signature.parse().map_err(|_| Diagnostic::internal_error())?,
            })
        })
        .collect::<Result<Vec<_>, Diagnostic>>()?;
    Ok(Manifest {
        format: ArtifactFormat,
        goal: goal.goal.clone(),
        effects: target.effects.clone(),
        kind: target.kind.into(),
        signature: signature(program, id)?,
        contract_key: contract_key(program, id)?,
        synthesis_key: key,
        language_version: program.language_version.clone(),
        compiler_version: COMPILER_VERSION.to_owned(),
        ir_version: goal.ir_version.clone(),
        builtins_version: goal.builtins_version.clone(),
        prompt_version: None,
        provider: COMPILER.to_owned(),
        backend: None,
        model_version: None,
        children,
        verification: Verification {
            examples: 0,
            generated_inputs: 0,
            input_set: Fingerprint::of_bytes(b""),
            max_fuel_observed: 0,
        },
    })
}

/// Runs a candidate of one goal through the scheduler with the goals built so far (`compiler/22` R-SYNTH-14, D-98).
struct Runner<'b, 'a> {
    build: &'b Build<'a>,
    goal: GoalId,
}

impl ChildRunner for Runner<'_, '_> {
    fn run(
        &self,
        candidate: &ValidIr,
        inputs: Vec<Value>,
        effects: &velme_synth::VerificationEffects,
    ) -> Result<Invocation, Vec<Diagnostic>> {
        self.run_metered(candidate, inputs, effects)
            .map(|(invocation, _)| invocation)
    }

    fn run_metered(
        &self,
        candidate: &ValidIr,
        inputs: Vec<Value>,
        effects: &velme_synth::VerificationEffects,
    ) -> Result<(Invocation, Option<velme_synth::CheckMeter>), Vec<Diagnostic>> {
        let input = self.build.input;
        let stand_in =
            manifest(input.program, self.goal, candidate, Fingerprint::of_bytes(b"candidate")).map_err(|d| vec![d])?;
        let mut goals = self.build.built.clone();
        goals.insert(
            self.goal,
            LockedGoal {
                artifact: Fingerprint::of_bytes(b"candidate"),
                manifest: stand_in,
                ir: candidate.clone(),
            },
        );
        let registry = Registry::of(goals);
        let options = crate::verification::options(&self.build.verification_program, &self.build.verification, effects);
        invoke_registry(input.program, self.goal, input.source, &registry, &options, inputs).and_then(check_meter)
    }

    fn admit(&self, inputs: &[TestInput]) -> Result<(), Diagnostic> {
        let input = self.build.input;
        let target = input
            .program
            .goals
            .get(self.goal.0)
            .ok_or_else(Diagnostic::internal_error)?;
        let membership = Membership::new(input.program, input.source)?;
        // Watched like the scheduler's entry walk, so a pow-heavy predicate ends in `VL0603` (D-168).
        let watchdog = Arc::new(Watchdog::start(&self.build.input.run));
        for test in inputs {
            let budget = Budget::new(limits(target)).watched(Some(watchdog.interrupt()));
            let (walked, _) = membership.inputs(target, &test.args, budget);
            let refusal = match walked {
                Err((_, Refused::Outside(outside))) => generated_outside(&outside),
                Err((param, refused)) => refused.input_diagnostic(target, param),
                Ok(_) => continue,
            };
            let plain = target
                .params
                .iter()
                .zip(&test.args)
                .map(|(param, value)| {
                    let value = velme_ir::encode_value(value)
                        .ok()
                        .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
                        .ok_or_else(Diagnostic::internal_error)?;
                    Ok((param.name.clone(), value))
                })
                .collect::<Result<serde_json::Map<_, _>, Diagnostic>>()?;
            let plain = velme_ir::to_canonical_string(&serde_json::Value::Object(plain))
                .map_err(|_| Diagnostic::internal_error())?;
            return Err(refusal.with_note(format!("input: {plain}")));
        }
        Ok(())
    }
}

#[derive(Default)]
struct RebuildAnswers {
    changed: BTreeSet<String>,
    unavailable: BTreeSet<String>,
    unavailable_tail: Range<usize>,
    compared: usize,
}

fn rebuild_preview(text: &str) -> String {
    const MAX_CHARS: usize = 160;
    let mut chars = text.chars();
    let mut preview: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        preview.push('…');
    }
    preview
}

fn rebuild_notice(goal: &str, answers: &RebuildAnswers) -> String {
    let goal = rebuild_preview(goal);
    let mut notice = if answers.changed.is_empty() {
        let detail = if answers.compared == 0 {
            "Previous verification answers were unavailable"
        } else {
            "Comparable verification answers stayed the same"
        };
        format!("Rebuilt `{goal}`. {detail}.")
    } else {
        let changed = rebuild_input_list(&answers.changed, 0..0);
        format!("Rebuilt `{goal}` with changed answers for {changed}.")
    };
    if !answers.unavailable.is_empty() || !answers.unavailable_tail.is_empty() {
        let unavailable = rebuild_input_list(&answers.unavailable, answers.unavailable_tail.clone());
        notice.push_str(&format!(" Verification answers were unavailable for {unavailable}."));
    }
    notice
}

fn rebuild_input_list(inputs: &BTreeSet<String>, tail: Range<usize>) -> String {
    const MAX_INPUTS: usize = 5;
    let count = inputs.len() + tail.len();
    let mut listed = inputs
        .iter()
        .map(|input| rebuild_preview(input))
        .chain(tail.map(|index| format!("input {}", index + 1)))
        .take(MAX_INPUTS)
        .collect::<Vec<_>>()
        .join(", ");
    if count > MAX_INPUTS {
        listed.push_str(&format!(", and {} more", count - MAX_INPUTS));
    }
    listed
}

/// One invocation of `goal` on `inputs` through the scheduler, with the artifacts of `registry` for it and its children, its
/// checks left to the caller: how verification runs a goal, in `velme build` and `velme test` alike (`compiler/22`
/// R-SYNTH-14, D-98, D-107).
pub(crate) fn invoke_registry(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    options: &Options,
    inputs: Vec<Value>,
) -> Result<(Invocation, VerificationMeter), Vec<Diagnostic>> {
    verification_invocation(program, goal, || {
        Ok(run_goal_metered(
            program,
            goal,
            source,
            registry,
            inputs,
            options.clone(),
        ))
    })
    .and_then(|(invocation, meter)| {
        meter
            .map(|meter| (invocation, meter))
            .ok_or_else(|| vec![Diagnostic::internal_error()])
    })
}

pub(crate) fn check_meter(
    (invocation, meter): (Invocation, VerificationMeter),
) -> Result<(Invocation, Option<velme_synth::CheckMeter>), Vec<Diagnostic>> {
    let interrupt = meter.interrupt().ok_or_else(|| vec![Diagnostic::internal_error()])?;
    Ok((
        invocation,
        Some(velme_synth::CheckMeter {
            interrupt,
            charge: Box::new(move |fuel, checks_passed| meter.finish_root_checks(fuel, checks_passed)),
        }),
    ))
}

pub(crate) fn verification_invocation<T: Send>(
    program: &Program,
    goal: GoalId,
    run: impl FnOnce() -> Result<(GoalRun, T), Vec<Diagnostic>> + Send,
) -> Result<(Invocation, T), Vec<Diagnostic>> {
    let internal = || vec![Diagnostic::internal_error()];
    // The scheduler runs a runtime of its own, which can't start inside the build's.
    let (run, extra) = std::thread::scope(|scope| scope.spawn(run).join()).map_err(|_| internal())??;
    let result = run.result()?;
    // One value per name, in the order the checks' scope has them (`Goal::names`): a block's name is its taken arm's
    // line, or `nothing` when no arm ran (R-GOAL-28, R-RUN-29); a `for` binding's, the list (R-RUN-30).
    let target = program.goals.get(goal.0).ok_or_else(internal)?;
    if run.bindings.len() != target.names().count() {
        return Err(internal());
    }
    Ok((
        Invocation {
            inputs: run.inputs.iter().map(|(_, v)| v.clone()).collect(),
            bindings: run.bindings.clone(),
            result,
            fuel: run.fuel,
            memory: run.memory,
        },
        extra,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::time::Duration;

    use serde_json::json;
    use velme_builtins::Number;
    use velme_interp::{Evaluator, Interrupt, Limits};
    use velme_test_support::{goal_id, install_artifact, program, valid_ir};

    use super::*;
    use crate::clock::{Clock, Watchdog};

    const REPLAY_SOURCE: &str = "language: velme/0.3\n\ngoal Compare(a: List<Number>, b: List<Number>) -> Boolean:\n    plan: \"Compare the lists.\"\n";
    const REPLAY_FILE: &str = "compare.velme";

    #[derive(Debug)]
    struct FinalDebitClock(Arc<AtomicU64>);

    impl Clock for FinalDebitClock {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::Relaxed).min(1) * 2)
        }
    }

    #[test]
    fn gate_f1_final_debit_supersedes_a_failed_verification_body() {
        use crate::{run_goal_unchecked, test_goal};
        use velme_builtins::limits::MAX_LIST_SIZE;
        use velme_synth::{ReplyFormat, Scripted};
        use velme_test_support::install;

        let source = "goal Root() -> List<Number>:\n    plan: \"Return too many items.\"\n    check:\n        - sum(result) == 1\n";
        let program = program(source);
        let goal = goal_id(&program, "Root");
        let file = "root.velme";
        let body = json!({
            "kind": "builtin", "name": "range",
            "args": [{"kind": "literal", "type": {"t": "Number"}, "value": MAX_LIST_SIZE + 1}]
        });
        let mut ir = serde_json::to_value(velme_ir::wired_goal(&program, goal, Vec::new()).expect("goal")).expect("IR");
        ir["body"] = body.clone();
        let locked = tempfile::tempdir().expect("locked project");
        install(locked.path(), file, &program, &ir.to_string());
        let lock = Lock::require(locked.path()).expect("lock");
        let registry = Registry::load(&program, goal, file, &lock, &Store::new(locked.path())).expect("registry");
        let failed = run_goal_unchecked(&program, goal, source, &registry, Vec::new(), Options::default());
        assert_eq!(
            failed.result().expect_err("oversized list")[0].code,
            Code::SizeLimitExceeded
        );

        let fuel = Arc::new(AtomicU64::new(0));
        let options = Options {
            clock: Arc::new(FinalDebitClock(Arc::clone(&fuel))),
            max_wall_clock: Duration::from_millis(1),
            test_fuel_clock: Some(Arc::clone(&fuel)),
            ..Options::default()
        };
        let fresh = tempfile::tempdir().expect("fresh project");
        let provider = Scripted::replies([json!({"body": body}).to_string()]);
        for (project, mode, backend) in [
            (fresh.path(), Mode::Build, Some(&provider as &dyn SynthBackend)),
            (locked.path(), Mode::Locked, None),
        ] {
            fuel.store(0, Ordering::Relaxed);
            let report = build(
                &BuildInput {
                    program: &program,
                    source,
                    project,
                    file,
                    mode,
                    backend,
                    options: SynthOptions {
                        reply_format: ReplyFormat::IrJson,
                        max_retries: 0,
                        ..SynthOptions::default()
                    },
                    run: options.clone(),
                },
                &mut || {},
            );
            assert_eq!(report.goals[0].diagnostics[0].code, Code::Timeout, "{report:#?}");
            assert!(fuel.load(Ordering::Relaxed) > 0, "clock expired at the only fuel debit");
        }
        assert_eq!(provider.calls(), 1);
        assert!(Lock::read(fresh.path()).expect("read fresh lock").is_none());

        fuel.store(0, Ordering::Relaxed);
        let failures = test_goal(&program, goal, source, &registry, &options).expect_err("watchdog abort");
        assert_eq!(failures[0].code, Code::Timeout);
        assert!(fuel.load(Ordering::Relaxed) > 0, "clock expired at the only fuel debit");
    }

    #[test]
    fn gate_f2_first_capped_candidate_retries_and_pins_the_second() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::literal;

        let dir = tempfile::tempdir().expect("project");
        let provider = Scripted::replies([gate_f2_expensive(2), literal(2)].map(gate_f2_reply));
        let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&provider), 1, 1);

        assert_eq!(report.goals[0].status, Status::Built(Source::Synthesized));
        let requests = provider.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].attempts[0].diagnostics[0].code,
            Code::RunLimitExceeded.as_str()
        );
        let locked = gate_f2_locked(GATE_F2_LEAF, dir.path(), "Root");
        assert_eq!(serde_json::to_value(&locked.ir.goal().body).expect("body"), literal(2));
    }

    #[test]
    fn gate_f2_all_capped_candidates_report_the_run_limit() {
        use velme_synth::Scripted;

        for max_retries in [1, 3] {
            let dir = tempfile::tempdir().expect("project");
            let provider = Scripted::replies([2, 3].map(|value| gate_f2_reply(gate_f2_expensive(value))));
            let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&provider), 1, max_retries);

            assert_eq!(provider.calls(), 2);
            assert_eq!(report.goals[0].status, Status::Failed);
            assert_eq!(report.goals[0].diagnostics[0].code, Code::RunLimitExceeded);
            assert!(Lock::read(dir.path()).expect("read lock").is_none());
        }
    }

    #[test]
    fn gate_review_1_call_quota_after_capped_candidate_reports_vl0403() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::literal;

        let dir = tempfile::tempdir().expect("project");
        let provider = Scripted::replies([gate_f2_expensive(2), literal(2)].map(gate_f2_reply));
        let report = build(
            &BuildInput {
                program: &program(GATE_F2_LEAF),
                source: GATE_F2_LEAF,
                project: dir.path(),
                file: GATE_F2_FILE,
                mode: Mode::Build,
                backend: Some(&provider),
                options: SynthOptions {
                    reply_format: velme_synth::ReplyFormat::IrJson,
                    max_retries: 1,
                    max_calls_per_build: 1,
                    ..SynthOptions::default()
                },
                run: Options {
                    test_limits: (1, u64::MAX),
                    ..Options::default()
                },
            },
            &mut || {},
        );

        assert_eq!(provider.calls(), 1);
        assert_eq!(report.goals[0].status, Status::Failed);
        let diagnostic = &report.goals[0].diagnostics[0];
        assert_eq!(diagnostic.code, Code::SynthesisFailed);
        assert!(
            diagnostic
                .notes
                .iter()
                .any(|note| note.contains("`max_calls_per_build` = 1"))
        );
    }

    #[test]
    fn gate_f2_mixed_candidate_failures_keep_the_synthesis_summary() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::input;

        let dir = tempfile::tempdir().expect("project");
        let provider = Scripted::replies([gate_f2_expensive(2), input("missing")].map(gate_f2_reply));
        let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&provider), 1, 1);

        assert_eq!(provider.calls(), 2);
        assert_eq!(report.goals[0].status, Status::Failed);
        assert_eq!(report.goals[0].diagnostics[0].code, Code::SynthesisFailed);
    }

    #[test]
    fn gate_f2_child_rebuild_drops_the_unreplaced_capped_parent() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::{literal, local};

        let source = "goal Child() -> Number:\n    plan: \"Return one.\"\n\n\
                      goal Root() -> Number:\n    call:\n        child = Child()\n    plan: \"Return child.\"\n";
        let dir = tempfile::tempdir().expect("project");
        let initial = Scripted::replies([literal(1), local("child")].map(gate_f2_reply));
        let report = gate_f2_build(source, dir.path(), Some(&initial), u64::MAX, 0);
        assert_eq!(report.summary.synthesized, 2, "{report:#?}");
        let child_before = gate_f2_locked(source, dir.path(), "Child");

        let changed = source.replace("Return one.", "Return two.");
        let provider = Scripted::replies([gate_f2_expensive(2), local("child")].map(gate_f2_reply));
        let report = gate_f2_build(&changed, dir.path(), Some(&provider), 3, 0);
        assert_eq!(
            report.goals[0].status,
            Status::Built(Source::Synthesized),
            "{report:#?}"
        );
        assert_eq!(report.goals[1].status, Status::Failed, "{report:#?}");
        assert_eq!(report.goals[1].diagnostics[0].code, Code::RunLimitExceeded);
        let requests = provider.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].attempts[0].diagnostics[0].code,
            Code::RunLimitExceeded.as_str()
        );

        let lock = Lock::read(dir.path()).expect("read lock").expect("lock");
        let child = lock.entry(GATE_F2_FILE, "Child").expect("new child pin");
        assert_ne!(child.artifact, child_before.artifact);
        assert!(lock.entry(GATE_F2_FILE, "Root").is_none());
        let program = program(&changed);
        let root = goal_id(&program, "Root");
        let store = Store::new(dir.path());
        let Err(diagnostics) = Registry::load(&program, root, GATE_F2_FILE, &lock, &store) else {
            panic!("run loaded the root and its child");
        };
        assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
        assert_eq!(diagnostics[0].code, Code::LockStale);
    }

    #[test]
    fn ac_synth_123_cached_candidate_ir_cannot_carry_authored_send_stub_values_after_the_run_cap() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::literal;

        let source = r#"language: velme/0.5

goal Child() -> Number:
    effects send
    plan: "Return one."
    examples:
        - Child() == 1 given:
            request("dst", "POST", "{}", "{}") == HttpResponse(status: 200, headers: [], body: "cached-cap-sentinel")

goal Root() -> Text:
    effects send
    call:
        child = Child()
    plan: "Return text."
"#;
        let dir = tempfile::tempdir().expect("project");
        let old_text = serde_json::json!({"kind":"literal","type":{"t":"Text"},"value":"cached-cap-sentinel"});
        let initial = Scripted::replies([literal(1), old_text].map(gate_f2_reply));
        let report = gate_f2_build(source, dir.path(), Some(&initial), u64::MAX, 0);
        assert_eq!(report.summary.synthesized, 2, "{report:#?}");

        let changed = source
            .replace("Return one.", "Return two.")
            .replace("Child() == 1", "Child() == 2");
        let new_text = serde_json::json!({"kind":"literal","type":{"t":"Text"},"value":"replacement"});
        let provider = Scripted::replies([gate_f2_expensive(2), new_text].map(gate_f2_reply));
        let report = gate_f2_build(&changed, dir.path(), Some(&provider), 3, 0);
        assert_eq!(
            report.goals[0].status,
            Status::Built(Source::Synthesized),
            "{report:#?}"
        );
        assert_eq!(report.goals[1].diagnostics[0].code, Code::RunLimitExceeded);
        let requests = provider.requests();
        assert_eq!(requests.len(), 2);
        let request = &requests[1];
        assert!(
            !serde_json::to_string(request)
                .expect("request")
                .contains("cached-cap-sentinel")
        );
        assert_eq!(
            request.attempts,
            [Rejection::run_limit(&report.goals[1].diagnostics[0]).feedback()]
        );
    }

    #[test]
    fn gate_f2_store_lookup_skips_a_capped_hit() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::literal;

        let dir = tempfile::tempdir().expect("store project");
        let store = Store::new(dir.path());
        let seed = |body| {
            let scratch = tempfile::tempdir().expect("seed project");
            let provider = Scripted::replies([gate_f2_reply(body)]);
            let report = gate_f2_build(GATE_F2_LEAF, scratch.path(), Some(&provider), u64::MAX, 0);
            assert_eq!(report.summary.synthesized, 1, "{report:#?}");
            let locked = gate_f2_locked(GATE_F2_LEAF, scratch.path(), "Root");
            assert_eq!(
                store.put(&locked.manifest, &locked.ir).expect("seed artifact"),
                locked.artifact
            );
            locked
        };
        let fits = seed(literal(2));
        // Store lookup walks addresses, so seed capped candidates until one sorts before the fitting artifact.
        let capped = (0..64)
            .map(|value| seed(gate_f2_expensive(value)))
            .find(|artifact| artifact.artifact < fits.artifact)
            .expect("a capped artifact before the fitting artifact");
        assert_eq!(
            store.find_by_synthesis_key(fits.manifest.synthesis_key)[0],
            capped.artifact
        );

        let provider = Scripted::replies(Vec::<String>::new());
        let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&provider), 1, 0);
        assert_eq!(report.goals[0].status, Status::Built(Source::Store), "{report:#?}");
        assert_eq!(provider.calls(), 0);
        assert_eq!(gate_f2_locked(GATE_F2_LEAF, dir.path(), "Root").artifact, fits.artifact);
    }

    #[test]
    fn gate_f2_capped_pin_with_unchanged_children_fails_and_keeps_the_pin() {
        use velme_synth::Scripted;

        let dir = tempfile::tempdir().expect("project");
        let initial = Scripted::replies([gate_f2_reply(gate_f2_expensive(2))]);
        let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&initial), u64::MAX, 0);
        assert_eq!(report.goals[0].status, Status::Built(Source::Synthesized));
        let before = Lock::read(dir.path()).expect("read lock").expect("lock");

        let provider = Scripted::replies([gate_f2_reply(gate_f2_expensive(3))]);
        for backend in [Some(&provider as &dyn SynthBackend), None] {
            let report = gate_f2_build(GATE_F2_LEAF, dir.path(), backend, 1, 0);
            assert_eq!(report.goals[0].status, Status::Failed, "{report:#?}");
            assert_eq!(report.goals[0].diagnostics[0].code, Code::RunLimitExceeded);
            assert_eq!(Lock::read(dir.path()).expect("read lock").as_ref(), Some(&before));
        }
        assert_eq!(provider.calls(), 1);
    }

    const GATE_F2_LEAF: &str = "goal Root() -> Number:\n    plan: \"Return a number.\"\n";
    const GATE_F2_FILE: &str = "root.velme";

    fn gate_f2_reply(body: serde_json::Value) -> String {
        json!({"body": body}).to_string()
    }

    fn gate_f2_expensive(value: i64) -> serde_json::Value {
        use velme_test_support::ir_json::{binary, literal};
        binary("add", literal(value), literal(0))
    }

    fn gate_f2_build(
        source: &str,
        project: &Path,
        backend: Option<&dyn SynthBackend>,
        cap: u64,
        max_retries: u32,
    ) -> BuildReport {
        build(
            &BuildInput {
                program: &program(source),
                source,
                project,
                file: GATE_F2_FILE,
                mode: Mode::Build,
                backend,
                options: SynthOptions {
                    reply_format: velme_synth::ReplyFormat::IrJson,
                    max_retries,
                    ..SynthOptions::default()
                },
                run: Options {
                    test_limits: (cap, u64::MAX),
                    ..Options::default()
                },
            },
            &mut || {},
        )
    }

    fn gate_f2_locked(source: &str, project: &Path, name: &str) -> LockedGoal {
        let program = program(source);
        let lock = Lock::read(project).expect("read lock").expect("lock");
        load(
            &program,
            goal_id(&program, name),
            GATE_F2_FILE,
            &lock,
            &Store::new(project),
        )
        .expect("load goal")
    }

    #[test]
    fn gate_f4_verification_retains_root_output_only_after_checks_pass() {
        use crate::{Wasm, run_goal, test_goal};
        use velme_synth::{ReplyFormat, Scripted};
        use velme_test_support::{install, ir_json::literal};

        for (expected, code) in [(1, Code::CheckFailed), (2, Code::RunLimitExceeded)] {
            let source = format!(
                "goal Child() -> Number:\n    plan: \"Return one.\"\n\ngoal Root() -> Number:\n    call:\n        child = Child()\n    plan: \"Return two.\"\n    check:\n        - result == {expected}\n"
            );
            let program = program(&source);
            let goal = goal_id(&program, "Root");
            let file = "root.velme";
            let dir = tempfile::tempdir().expect("project");
            let provider = Scripted::replies([1, 2].map(|value| json!({"body": literal(value)}).to_string()));
            let options = Options {
                test_limits: (u64::MAX, 1),
                ..Options::default()
            };
            let build_at = |mode, backend: Option<&dyn SynthBackend>| {
                build(
                    &BuildInput {
                        program: &program,
                        source: &source,
                        project: dir.path(),
                        file,
                        mode,
                        backend,
                        options: SynthOptions {
                            reply_format: ReplyFormat::IrJson,
                            max_retries: 0,
                            ..SynthOptions::default()
                        },
                        run: options.clone(),
                    },
                    &mut || {},
                )
            };
            let report = build_at(Mode::Build, Some(&provider));
            assert!(matches!(report.goals[0].status, Status::Built(_)), "{report:#?}");
            let root = &report.goals[1];
            if code == Code::CheckFailed {
                assert_eq!(root.diagnostics[0].code, Code::SynthesisFailed, "{report:#?}");
                assert!(root.attempts[0].starts_with("attempt 1: VL0503"), "{report:#?}");
                let log = std::fs::read_to_string(dir.path().join(".velme").join(crate::SYNTH_LOG_FILE)).expect("log");
                let attempt = log
                    .lines()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("log line"))
                    .find(|entry| entry["goal"] == "Root")
                    .expect("root attempt");
                assert_eq!(attempt["outcome"], Code::CheckFailed.as_str());
            } else {
                assert_eq!(root.diagnostics[0].code, code, "{report:#?}");
            }

            let calls = velme_check::calls(&program, goal).expect("calls");
            let mut ir = serde_json::to_value(velme_ir::wired_goal(&program, goal, calls).expect("goal")).expect("IR");
            ir["body"] = literal(2);
            install(dir.path(), file, &program, &ir.to_string());
            let lock = Lock::require(dir.path()).expect("lock");
            let registry = Registry::load(&program, goal, file, &lock, &Store::new(dir.path())).expect("registry");
            let locked = build_at(Mode::Locked, None);
            let replay_code = if code == Code::CheckFailed {
                Code::LockStale
            } else {
                code
            };
            assert_eq!(locked.goals[1].diagnostics[0].code, replay_code, "{locked:#?}");
            for backend in [Backend::Interp, Backend::Wasm(Arc::new(Wasm::new(None)))] {
                let options = Options {
                    backend,
                    ..options.clone()
                };
                let run = run_goal(&program, goal, &source, &registry, Vec::new(), options.clone());
                assert_eq!(run.result().expect_err("root did not pass")[0].code, code);
                if code == Code::CheckFailed {
                    assert!(!run.checks[0].passed);
                } else {
                    assert_eq!(run.stopped_by.expect("output cap").0, "max_run_output_bytes");
                }
                let tested = test_goal(&program, goal, &source, &registry, &options);
                assert_eq!(tested.expect_err("test did not pass")[0].code, code);
            }
        }
    }

    #[test]
    fn ac_run_58_root_check_fuel_at_the_whole_run_cutoff() {
        use crate::{Wasm, run_goal, run_goal_unchecked, test_goal};
        use velme_synth::{ReplyFormat, Scripted};

        for examples in ["", "    examples:\n        - Root() == 1\n"] {
            let source = format!(
                "goal Root() -> Number:\n    plan: \"Return one.\"\n    check:\n        - sum(range(64)) > 0 and result == 1\n{examples}"
            );
            let program = program(&source);
            let goal = goal_id(&program, "Root");
            let dir = tempfile::tempdir().expect("project");
            let file = "root.velme";
            let provider = || Scripted::replies([r#"{"body":{"kind":"literal","type":{"t":"Number"},"value":1}}"#]);
            let build_at = |project: &Path, backend: Option<&dyn SynthBackend>, mode, cap| {
                build(
                    &BuildInput {
                        program: &program,
                        source: &source,
                        project,
                        file,
                        mode,
                        backend,
                        options: SynthOptions {
                            reply_format: ReplyFormat::IrJson,
                            max_retries: 0,
                            ..SynthOptions::default()
                        },
                        run: Options {
                            test_limits: (cap, u64::MAX),
                            ..Options::default()
                        },
                    },
                    &mut || {},
                )
            };
            let initial = build_at(dir.path(), Some(&provider()), Mode::Build, u64::MAX);
            assert!(matches!(initial.goals[0].status, Status::Built(_)), "{initial:#?}");
            let lock = Lock::read(dir.path()).expect("read lock").expect("lock");
            let registry = Registry::load(&program, goal, file, &lock, &Store::new(dir.path())).expect("registry");
            let body = run_goal_unchecked(&program, goal, &source, &registry, Vec::new(), Options::default());
            let total = run_goal(&program, goal, &source, &registry, Vec::new(), Options::default()).fuel;
            assert!(body.result().is_ok() && body.fuel < total);

            for (cap, passes) in [(total, true), (total - 1, false)] {
                let fresh = tempfile::tempdir().expect("fresh project");
                for report in [
                    build_at(fresh.path(), Some(&provider()), Mode::Build, cap),
                    build_at(dir.path(), None, Mode::Locked, cap),
                ] {
                    if passes {
                        assert!(matches!(report.goals[0].status, Status::Built(_)), "{report:#?}");
                    } else {
                        assert_eq!(report.goals[0].diagnostics[0].code, Code::RunLimitExceeded);
                    }
                }
                let fresh_lock = Lock::read(fresh.path()).expect("read new lock");
                assert_eq!(fresh_lock.is_some(), passes);
                let registry = fresh_lock.map_or_else(
                    || registry.clone(),
                    |lock| {
                        Registry::load(&program, goal, file, &lock, &Store::new(fresh.path())).expect("fresh registry")
                    },
                );
                for backend in [Backend::Interp, Backend::Wasm(Arc::new(Wasm::new(None)))] {
                    let options = Options {
                        backend,
                        test_limits: (cap, u64::MAX),
                        ..Options::default()
                    };
                    let run = run_goal(&program, goal, &source, &registry, Vec::new(), options.clone());
                    let tested = test_goal(&program, goal, &source, &registry, &options);
                    if passes {
                        assert_eq!(run.result(), body.result());
                        assert!(tested.is_ok(), "{tested:?}");
                    } else {
                        assert_eq!(run.stopped_by.as_ref().expect("stopped").0, "max_run_fuel");
                        assert_eq!(run.result().expect_err("run capped")[0].code, Code::RunLimitExceeded);
                        assert_eq!(tested.expect_err("test capped")[0].code, Code::RunLimitExceeded);
                    }
                }
            }
        }
    }

    #[derive(Debug, Default)]
    struct ReplayClock {
        readings: AtomicUsize,
        expire_at: Option<usize>,
    }

    impl Clock for ReplayClock {
        fn now(&self) -> Duration {
            let reading = self.readings.fetch_add(1, Ordering::Relaxed);
            if self.expire_at.is_some_and(|at| reading >= at) {
                Duration::from_millis(500)
            } else {
                Duration::ZERO
            }
        }
    }

    fn replay_input<'a>(project: &'a Path, program: &'a Program, clock: Arc<dyn Clock>) -> BuildInput<'a> {
        BuildInput {
            program,
            source: REPLAY_SOURCE,
            project,
            file: REPLAY_FILE,
            mode: Mode::Build,
            backend: None,
            options: SynthOptions::default(),
            run: Options {
                clock,
                ..Options::default()
            },
        }
    }

    fn replay_comparison(program: &Program, op: &str) -> ValidIr {
        let list = json!({"t": "List", "of": {"t": "Number"}});
        valid_ir(
            program,
            &json!({
                "ir_version": "0.4", "builtins_version": "0.4", "goal": "Compare",
                "effects": [], "types": {}, "domains": {}, "inputs": [["a", list], ["b", list]],
                "output": {"t": "Boolean"}, "body": {
                    "kind": "binary", "op": op,
                    "left": {"kind": "input", "name": "a"}, "right": {"kind": "input", "name": "b"}
                }
            })
            .to_string(),
        )
    }

    fn replay_cases(count: i64) -> TestInputs {
        let inputs = (1..=count)
            .map(|number| {
                let items = [number; 1_000];
                TestInput {
                    json: json!({"a": items.as_slice(), "b": items.as_slice()}).to_string(),
                    args: (0..2)
                        .map(|_| Value::list(vec![Value::Number(Number::from(number)); 1_000]))
                        .collect(),
                }
            })
            .collect::<Vec<_>>();
        TestInputs {
            random: inputs.len(),
            inputs,
            examples: 0,
            boundary: 0,
            pairwise: 0,
            retries: 0,
        }
    }

    #[test]
    fn p6x_gate_f4_shared_fuel_caps_equal_lists_and_marks_input_unavailable() {
        let dir = tempfile::tempdir().expect("project");
        let program = program(REPLAY_SOURCE);
        let input = replay_input(dir.path(), &program, Arc::new(ReplayClock::default()));
        let old = replay_comparison(&program, "eq");
        let new = replay_comparison(&program, "ne");
        let (before, _) = pin_replay_comparison(&input, &old);
        let (after, current) = pin_replay_comparison(&input, &new);
        let id = goal_id(&program, "Compare");
        let entries = Registry::of(BTreeMap::from([(id, current)]));
        let build = Build::new(&input, after);
        let budget = Arc::new(RebuildBudget::start(&input.run));
        let previous = load_for_rebuild(&program, "Compare", input.file, &before, &build.store, &budget)
            .expect("valid historical comparison");
        let key = contract_key(&program, id).expect("contract key");
        let cases = replay_cases(1);
        assert!(
            !build
                .changed_inputs(id, &cases, key, &previous, &entries, &budget)
                .changed
                .is_empty()
        );

        let budget = Arc::new(RebuildBudget::start(&input.run));
        let meter = budget.interrupt(&Arc::new(Watchdog::start(&input.run)));
        assert!(meter.charge_fuel(999_950));
        let answers = build.changed_inputs(id, &cases, key, &previous, &entries, &budget);
        assert_eq!(answers.compared, 0);
        assert_eq!(answers.unavailable_tail, 0..1);
        assert!(rebuild_notice("Compare", &answers).ends_with("Verification answers were unavailable for input 1."));
        assert_eq!(meter.fuel_left(), Some(0));

        let budget = Arc::new(RebuildBudget::start(&input.run));
        let meter = budget.interrupt(&Arc::new(Watchdog::start(&input.run)));
        assert!(meter.charge_fuel(999_950));
        let remaining = meter.clone();
        let charge = meter.clone();
        let interrupt = Interrupt::new(move || meter.stopped()).with_fuel_meter(
            move || remaining.fuel_left().expect("shared meter"),
            move |fuel| {
                let accepted = charge.charge_fuel(fuel);
                assert!(accepted, "equality tried to spend past the shared limit");
                accepted
            },
        );
        let mut eval = Evaluator::new(Limits::SYSTEM).with_interrupt(Some(interrupt));
        let args = &cases.inputs[0].args;
        eval.bind_input("a", args[0].clone());
        eval.bind_input("b", args[1].clone());
        assert!(eval.eval(old.body()).is_err());
        assert!(budget.stopped());
    }

    #[test]
    fn p6x_gate_f4_local_builtin_exhaustion_debits_the_shared_meter() {
        let program = program(REPLAY_SOURCE);
        let ir = replay_comparison(&program, "eq");
        let options = Options {
            clock: Arc::new(ReplayClock::default()),
            ..Options::default()
        };
        let budget = Arc::new(RebuildBudget::start(&options));
        let meter = budget.interrupt(&Arc::new(Watchdog::start(&options)));
        let mut eval = Evaluator::new(Limits {
            fuel: 50,
            ..Limits::SYSTEM
        })
        .with_interrupt(Some(meter.clone()));
        let cases = replay_cases(1);
        let args = &cases.inputs[0].args;
        eval.bind_input("a", args[0].clone());
        eval.bind_input("b", args[1].clone());
        assert_eq!(
            eval.eval(ir.body()).expect_err("local fuel must run out").code(),
            Code::BudgetExceeded
        );
        assert_eq!(eval.spent().fuel, 50);
        assert_eq!(meter.fuel_left(), Some(999_950));
    }

    fn pin_replay_comparison(input: &BuildInput<'_>, ir: &ValidIr) -> (Lock, LockedGoal) {
        let manifest = velme_test_support::fixture_manifest(input.program, ir);
        install_artifact(input.project, input.file, input.program, &manifest, ir);
        let lock = Lock::require(input.project).expect("fixture lock");
        let id = goal_id(input.program, &ir.goal().goal);
        let goal = crate::load(input.program, id, input.file, &lock, &Store::new(input.project)).expect("fixture goal");
        (lock, goal)
    }

    #[test]
    fn p6x_gate_f5_expiry_during_historical_loading_bounds_unavailable_output() {
        let clock = Arc::new(ReplayClock {
            expire_at: Some(3),
            ..ReplayClock::default()
        });
        let (notices, reads, historical) = replay_with_large_lock(clock.clone(), 64);
        assert_eq!(reads, [historical]);
        assert_eq!(clock.readings.load(Ordering::Relaxed), 4);
        let [notice] = notices.as_slice() else {
            panic!("{notices:?}")
        };
        let labels = notice
            .split_once("Verification answers were unavailable for ")
            .expect("unavailable inputs")
            .1;
        assert_eq!(labels, "input 1, input 2, input 3, input 4, input 5, and 59 more.");
        assert!(labels.chars().count() <= 160);
    }

    #[test]
    fn p6x_gate_f5_replay_never_reads_unrelated_locked_artifacts() {
        let (notices, reads, historical) = replay_with_large_lock(Arc::new(ReplayClock::default()), 1);
        assert_eq!(reads, [historical]);
        let [notice] = notices.as_slice() else {
            panic!("{notices:?}")
        };
        assert!(
            notice.starts_with("Rebuilt `Compare` with changed answers for "),
            "{notice}"
        );
        assert!(
            notice.chars().count() <= "Rebuilt `Compare` with changed answers for ".len() + 160 + "….".chars().count()
        );
    }

    fn replay_with_large_lock(clock: Arc<dyn Clock>, cases: i64) -> (Vec<String>, Vec<Fingerprint>, Fingerprint) {
        let dir = tempfile::tempdir().expect("project");
        let program = program(REPLAY_SOURCE);
        let input = replay_input(dir.path(), &program, clock);
        let (mut before, old) = pin_replay_comparison(&input, &replay_comparison(&program, "eq"));
        let (after, new) = pin_replay_comparison(&input, &replay_comparison(&program, "ne"));
        let template = before.entry(input.file, "Compare").expect("historical entry").clone();
        for index in 0..1_024 {
            let name = format!("Unrelated{index}");
            let artifact = Fingerprint::of_bytes(name.as_bytes());
            before.insert(crate::Entry {
                name,
                artifact,
                ..template.clone()
            });
        }
        let id = goal_id(&program, "Compare");
        let mut build = Build::new(&input, after);
        build.built.insert(id, new);
        build.inputs.insert(id, Ok(Arc::new(replay_cases(cases))));
        let (notices, reads) = Store::record_reads(|| build.rebuild_notices(&before));
        (notices, reads, old.artifact)
    }

    #[test]
    fn rebuild_notice_bounds_unicode_and_reports_unavailable_answers() {
        let goal = "é".repeat(161);
        let input = "à".repeat(161);
        let notice = rebuild_notice(
            &goal,
            &RebuildAnswers {
                changed: BTreeSet::from([input]),
                compared: 1,
                ..RebuildAnswers::default()
            },
        );
        assert_eq!(
            notice,
            format!(
                "Rebuilt `{}…` with changed answers for {}….",
                "é".repeat(160),
                "à".repeat(160)
            )
        );
        assert_eq!(
            rebuild_notice("Measure", &RebuildAnswers::default()),
            "Rebuilt `Measure`. Previous verification answers were unavailable."
        );
    }

    #[test]
    fn ac_art_17_manifest_records_declared_effects() {
        let source = "language: velme/0.3\n\ngoal Read() -> Text:\n    effects read\n    plan: \"Read a file.\"\n\ngoal Pure() -> Text:\n    plan: \"Return text.\"\n";
        let program = program(source);
        for (name, effects) in [("Read", vec!["read"]), ("Pure", vec![])] {
            let document = serde_json::json!({"ir_version":"0.4", "builtins_version":"0.4", "goal":name,
                "effects":effects, "types":{}, "domains":{}, "inputs":[], "output":{"t":"Text"},
                "body":{"kind":"literal", "type":{"t":"Text"}, "value":"ok"}});
            let ir = velme_test_support::valid_ir(&program, &document.to_string());
            let id = goal_id(&program, name);
            let manifest = manifest(&program, id, &ir, Fingerprint::of_bytes(b"test")).expect("manifest");
            let json = serde_json::to_value(manifest).expect("json");
            assert_eq!(json["format"], "velme-artifact/1");
            if name == "Read" {
                assert_eq!(json["effects"], serde_json::json!(["read"]));
            } else {
                assert!(json.get("effects").is_none());
            }
        }
    }

    /// Gate F4: the generator and the walk can only disagree through a bug of ours, and no source can make them (the
    /// analyzer refuses a literal outside its domain), so `admit` is called with the input they would disagree on. It
    /// ends the goal with `VL0607`, naming the input, before the first request.
    #[test]
    fn gate_f4_admit_refuses_a_non_member_as_vl0607() {
        let source = "language: velme/0.3\n\ntype Age = Number where value >= 18\n\ngoal Keep(n: Age) -> Number:\n    plan: \"Return n.\"\n";
        let program = program(source);
        let goal = goal_id(&program, "Keep");
        let dir = Path::new("unused");
        let input = BuildInput {
            program: &program,
            source,
            project: dir,
            file: "keep.velme",
            mode: Mode::Build,
            backend: None,
            options: SynthOptions::default(),
            run: Options::default(),
        };
        let build = Build::new(&input, Lock::new("velme/0.3"));
        let runner = Runner { build: &build, goal };
        let member = TestInput {
            json: "{\"n\":20}".to_owned(),
            args: vec![Value::Number(Number::from(20_i64))],
        };
        let outside = TestInput {
            json: "{\"n\":5}".to_owned(),
            args: vec![Value::Number(Number::from(5_i64))],
        };
        assert!(runner.admit(std::slice::from_ref(&member)).is_ok());
        let d = runner.admit(&[member, outside]).expect_err("a non-member is refused");
        assert_eq!(d.code, Code::InternalError, "{d:?}");
        assert!(d.notes.iter().any(|n| n.contains("is outside `Age`")), "{d:?}");
        assert!(d.notes.contains(&"input: {\"n\":5}".to_owned()), "{d:?}");
    }

    #[test]
    fn p4o_r1_f6_admit_refusal_only_prints_plain_inputs() {
        let source = "type Age = Number where value >= 18\n\ngoal Keep(n: Age) -> Number:\n    effects read\n    plan: \"Keep n.\"\n";
        let program = program(source);
        let goal = goal_id(&program, "Keep");
        let input = BuildInput {
            program: &program,
            source,
            project: Path::new("unused"),
            file: "keep.velme",
            mode: Mode::Build,
            backend: None,
            options: SynthOptions::default(),
            run: Options::default(),
        };
        let build = Build::new(&input, Lock::new("velme/0.3"));
        let runner = Runner { build: &build, goal };
        let stubs = (0..300)
            .map(|i| serde_json::json!({"op":"read_text","args":[i.to_string()],"result":"private stub ".repeat(1024)}))
            .collect::<Vec<_>>();
        let test = TestInput {
            json: serde_json::json!({"given":stubs,"inputs":{"n":5}}).to_string(),
            args: vec![Value::Number(Number::from(5_i64))],
        };
        let diagnostic = runner.admit(&[test]).expect_err("non-member");
        assert!(diagnostic.notes.contains(&"input: {\"n\":5}".to_owned()));
        assert!(!format!("{diagnostic:?}").contains("private stub"));
    }
}
