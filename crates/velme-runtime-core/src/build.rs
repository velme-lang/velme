//! `velme build` (`compiler/20` R-CMP-20, `runtime/32` R-ART-15, `compiler/22` R-SYNTH-02): every goal of a file gets a
//! verified artifact and a lock entry, in post-order, one goal at a time (R-SYNTH-01, D-93). The lookup order is the lock,
//! a recheck of the locked artifact when only examples or checks were added (R-ART-31), then the store by
//! `synthesis_key` after the identity step, then the provider; a goal that needs no provider makes no contact with one
//! (D-92).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use velme_builtins::Value;
pub use velme_check::Invocation;
use velme_check::{WeakCheck, calls};
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_ir::{
    Fingerprint, Origin, Request, Synthesis, ValidIr, contract_key, signature, synthesis_key, to_canonical_string,
    validate,
};
use velme_sema::hir::{GoalId, GoalKind, Program};
use velme_synth::{
    AttemptFeedback, CallRecord, ChildRunner, FailedCheck, Identity, MonotonicClock, Outcome, Rejection, Session,
    SynthBackend, SynthOptions, SynthProvider, Task, TestInput, TestInputs, Usage, Verdict, VerificationEffects,
    Verified, WallClock, goal_inputs, provider_diagnostic, reaches_no_further, synthesize_with_prior_run_limit, verify,
};

use crate::artifact::{ArtifactFormat, Child, Manifest, Verification};
use crate::lock::{Entry, Lock};
use crate::locked::{LockedGoal, load, load_extended};
use crate::registry::Registry;
use crate::store::{ArtifactReader, BuildStore, PublishError, StoreError};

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

/// Why a verified artifact was not stored.
enum Unstored {
    /// The store would refuse to read it back (R-ART-09).
    Refused,
    /// Anything else.
    Failed(Diagnostic),
}

impl From<Diagnostic> for Unstored {
    fn from(d: Diagnostic) -> Self {
        Self::Failed(d)
    }
}

impl Unstored {
    /// The goal's failure; a refusal is `VL0607` (R-SYNTH-47).
    fn diagnostic(self) -> Diagnostic {
        match self {
            Self::Refused => Diagnostic::internal_error(),
            Self::Failed(d) => d,
        }
    }
}

/// What a build may do (`tooling/40` R-CLI-04, R-CLI-05, D-106).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    /// `velme build`: synthesize what has no fresh lock entry, and write the store and the lock.
    #[default]
    Build,
    /// `--offline`: no contact of any kind, the identity step and the store included, so a goal that neither the lock nor
    /// a recheck of its locked artifact (R-ART-31) settles is `VL0404`.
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
    /// The file's path from the project root, as the lock names it (`tooling/40` R-CLI-19).
    pub file: &'a str,
    /// What the build may do.
    pub mode: Mode,
    /// The provider, or `None` where synthesis is impossible by construction (`compiler/20` R-CMP-19).
    pub backend: Option<&'a dyn SynthBackend>,
    /// The `[synthesis]` settings.
    pub options: SynthOptions,
}

/// The scheduler and host services needed to verify build candidates.
pub trait VerificationHost: Sync {
    /// Checks source examples with the currently locked artifacts.
    fn example_contradictions(&self, lock: &Lock, store: &dyn ArtifactReader) -> Vec<Diagnostic>;
    /// Applies the scheduler's input admission limits.
    fn admit(&self, goal: GoalId, inputs: &[TestInput]) -> Result<(), Diagnostic>;
    /// Runs with the supplied verification inputs and no physical effects (R-SYNTH-74).
    fn invoke(
        &self,
        goal: GoalId,
        registry: Registry,
        inputs: Vec<Value>,
        effects: &VerificationEffects,
    ) -> Result<(Invocation, Option<velme_synth::CheckMeter>), Vec<Diagnostic>>;
    /// Records the provider calls made for one goal.
    fn log(&self, goal: LogGoal<'_>, records: &[CallRecord]) -> Result<(), String>;
}

/// The goal and backend identity for a batch of synthesis records.
pub struct LogGoal<'a> {
    /// The source path from the project root.
    pub file: &'a str,
    /// The goal name.
    pub goal: &'a str,
    /// The synthesis key.
    pub key: Fingerprint,
    /// The provider name.
    pub provider: &'a str,
    /// The model name.
    pub model: &'a str,
}

/// Where a goal's artifact came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The lock entry was fresh (`runtime/32` R-ART-14).
    Lock,
    /// The locked artifact passed its examples and checks again: against its children with a fresh entry (R-ART-22), or
    /// under a contract with added examples or checks, pinned anew (R-ART-31).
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
    /// Evidence collected for this build attempt.
    pub trust: crate::trust::Trust,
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
    /// Its checks that tested nothing (`tooling/40` R-CLI-41), in source order; `None` if they weren't looked
    /// at, as when verification didn't accept it.
    pub weak_checks: Option<Vec<WeakCheck>>,
    /// The check its last attempt that broke one broke, for a goal that ended failed: for a host's page, never for the
    /// CLI's output or a log (R-WEB-21).
    pub failed_check: Option<Box<FailedCheck>>,
}

impl GoalOutcome {
    /// What its accepted verification left out or found weak.
    fn verified(mut self, count: u64, weak_checks: Option<Vec<WeakCheck>>) -> Self {
        self.weak_checks = weak_checks;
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
    /// Goals whose lock entry was fresh, or whose locked artifact passed a recheck (R-ART-31).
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

/// Host time and retry services for synthesis.
pub struct SynthesisTiming {
    /// Clock for timestamps in synthesis records.
    pub wall: Arc<dyn WallClock>,
    /// Clock for request and verification durations.
    pub monotonic: Arc<dyn MonotonicClock>,
    /// Delay service for provider transport retries.
    pub sleeper: Arc<dyn velme_synth::Sleeper>,
}

/// Builds every goal of `input.program` that has no fresh lock entry and writes the store and the lock. `first_contact`
/// is called once, before anything reaches a provider, the identity step included, so the caller can print what is sent
/// (`tooling/41` R-SEC-12); a build that contacts none never calls it.
/// `program` must have passed `velme_synth::domain_passes` after analysis: an example input outside its domain is
/// `VL0607`, a Velme bug, only because that pass refused it first (R-RUN-28).
/// A host refusal replaces the report and never publishes a rebuild (D-295).
pub async fn build<S: BuildStore>(
    input: &BuildInput<'_>,
    mut store: S,
    host: &dyn VerificationHost,
    timing: SynthesisTiming,
    first_contact: &mut dyn FnMut(),
) -> Result<(BuildReport, Option<Rebuild>), S::Rejection> {
    let lock = match store.lock() {
        Ok(lock) => lock.unwrap_or_else(|| Lock::new(input.program.language_version.clone())),
        Err(error) => return Ok((BuildReport::failed(error.diagnostic()), None)),
    };
    Build::new(input, lock, &mut store, host, timing)
        .run(first_contact)
        .await
}

impl BuildReport {
    /// A build that could not start.
    pub fn failed(diagnostic: Diagnostic) -> Self {
        Self {
            goals: Vec::new(),
            diagnostics: vec![diagnostic],
            notices: Vec::new(),
            summary: Summary::default(),
        }
    }
}

/// State used by the native host to compare historical answers after lock publication.
pub struct Rebuild {
    /// The lock before publication.
    pub before: Lock,
    /// The published lock.
    pub after: Lock,
    /// The usable artifacts and validated IR after the build.
    pub built: BTreeMap<GoalId, LockedGoal>,
    /// The inputs generated for verification during the build.
    pub inputs: BTreeMap<GoalId, Result<Arc<TestInputs>, Diagnostic>>,
}

struct Build<'a, E> {
    input: &'a BuildInput<'a>,
    store: &'a mut dyn BuildStore<Rejection = E>,
    host: &'a dyn VerificationHost,
    lock: Lock,
    session: Session,
    /// Observations for the current goal survive failed verification and publication.
    loaded_compiler: Option<String>,
    validated: bool,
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
    backend_with_sleeper: Option<Box<dyn SynthBackend>>,
    sleeper: Arc<dyn velme_synth::Sleeper>,
    provider: Option<Box<dyn SynthProvider>>,
    summary: Summary,
}

impl<'a, E> Build<'a, E> {
    fn new(
        input: &'a BuildInput<'a>,
        lock: Lock,
        store: &'a mut dyn BuildStore<Rejection = E>,
        host: &'a dyn VerificationHost,
        timing: SynthesisTiming,
    ) -> Self {
        Build {
            input,
            store,
            host,
            lock,
            session: Session::with_clocks(input.options.clone(), timing.wall, timing.monotonic),
            sleeper: timing.sleeper,
            backend_with_sleeper: None,
            built: BTreeMap::new(),
            loaded_compiler: None,
            validated: false,
            failed: BTreeMap::new(),
            touched: BTreeSet::new(),
            rejected: BTreeSet::new(),
            inputs: BTreeMap::new(),
            identity: None,
            provider: None,
            summary: Summary::default(),
        }
    }

    async fn run(mut self, first_contact: &mut dyn FnMut()) -> Result<(BuildReport, Option<Rebuild>), E> {
        let diagnostics = self.host.example_contradictions(&self.lock, &*self.store);
        if !diagnostics.is_empty() {
            return Ok((
                BuildReport {
                    goals: Vec::new(),
                    diagnostics,
                    notices: Vec::new(),
                    summary: self.summary,
                },
                None,
            ));
        }
        let before = self.lock.clone();
        let mut goals = Vec::new();
        for id in post_order(self.input.program) {
            let mut outcome = self.goal(id, first_contact).await;
            // Verification can reject a valid artifact before it enters the registry.
            let loaded = self.loaded_compiler.take();
            if let Some(version) = self
                .built
                .get(&id)
                .map(|g| g.manifest.compiler_version.clone())
                .or(loaded)
            {
                outcome.trust.compiler_version = Some(version);
            }
            if std::mem::take(&mut self.validated) || outcome.trust.compiler_version.is_some() {
                outcome.trust.validation_cached = Some(false);
            }
            if let Some(code) = outcome.diagnostics.first().map(|d| d.code)
                && !matches!(outcome.status, Status::Built(_))
            {
                self.failed.insert(id, code);
                // Drop an unreplaced pin after a conclusive failed recheck (R-ART-22, D-100, D-261). Callers are
                // blocked and `velme run` asks for a build when it reaches the missing entry.
                if self.rejected.contains(&id)
                    && let Some(target) = self.input.program.goals.get(id.0)
                {
                    self.lock.entries.remove(self.input.file, &target.name);
                }
            }
            goals.push(outcome);
        }
        let mut diagnostics = Vec::new();
        let names: Vec<&str> = self.input.program.goals.iter().map(|g| g.name.as_str()).collect();
        // A locked build writes nothing, and ignores the entries of goals no longer in the source (D-106).
        if self.input.mode != Mode::Locked {
            self.lock.entries.retain_declared(self.input.file, &names);
            self.lock.language.clone_from(&self.input.program.language_version);
        }
        let mut rebuild = None;
        if self.input.mode != Mode::Locked {
            let successful = goals.iter().all(|outcome| matches!(outcome.status, Status::Built(_)));
            match self.store.publish(&self.lock, self.lock != before, successful) {
                Ok(true) => {
                    rebuild = Some(Rebuild {
                        before,
                        after: self.lock,
                        built: self.built,
                        inputs: self.inputs,
                    })
                }
                Ok(false) => {}
                Err(PublishError::Host(rejection)) => return Err(rejection),
                Err(PublishError::Io(error)) => diagnostics.push(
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
        Ok((
            BuildReport {
                goals,
                diagnostics,
                notices: Vec::new(),
                summary: self.summary,
            },
            rebuild,
        ))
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
        if let Ok(locked) = load(program, id, self.input.file, &self.lock.entries, &*self.store) {
            // The manifest doesn't record the artifacts of its children, so every locked goal is checked again against
            // the current ones on every build, on the interpreter and with no provider (R-ART-22). One that no longer
            // passes is stale and goes through ordinary synthesis.
            self.loaded_compiler = Some(locked.manifest.compiler_version.clone());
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
                    return done(&name, Status::Built(source), notes)
                        .verified(verified.omitted_inputs, verified.weak_checks);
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
        } else if target.kind != GoalKind::Wired
            && let Some(rechecked) = self.recheck(id, &name, span)
        {
            return rechecked;
        }
        let mut result = if self.input.mode == Mode::Offline {
            // Not settled by the lock, and nothing may be contacted or looked up (R-CLI-05).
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

    /// Tries the locked artifact of a goal whose source only gained examples or checks, before any provider (R-ART-31,
    /// D-386). One that passes the whole new contract is stored and pinned under it. `None` sends the goal on to ordinary
    /// synthesis as if nothing had been tried: its own contract changed, so its entry isn't dropped (R-ART-22).
    fn recheck(&mut self, id: GoalId, name: &str, span: Span) -> Option<GoalOutcome> {
        let program = self.input.program;
        let locked = load_extended(program, id, self.input.file, &self.lock.entries, &*self.store)?;
        let Manifest {
            provider,
            prompt_version,
            model_version,
            backend,
            compiler_version,
            ..
        } = locked.manifest;
        // Only an artifact the compiler wrote has neither, and this goal is none.
        let (input_version, model) = (prompt_version?, model_version?);
        self.loaded_compiler = Some(compiler_version);
        let failed = |d| Some(outcome(name, Status::Failed, vec![d]));
        let verified = match self.verify(id, &locked.ir) {
            Ok(Verdict::Accepted(verified)) => verified,
            Ok(Verdict::Rejected(_) | Verdict::RunLimit(_)) => return None,
            Ok(Verdict::Watchdog(d)) => return failed(retarget(d, span)),
            Ok(Verdict::Internal(d)) | Err(d) => return failed(d),
        };
        let synthesis = Synthesis {
            input_version: &input_version,
            compiler_version: COMPILER_VERSION,
            provider: &provider,
            model: &model,
        };
        let provenance = Provenance {
            provider: &provider,
            prompt_version: Some(input_version.clone()),
            model_version: Some(model.clone()),
            backend,
        };
        let (omitted, weak) = (verified.omitted_inputs, verified.weak_checks.clone());
        match self.store_artifact(id, name, span, locked.ir, verified, &synthesis, provenance) {
            Ok(()) => {}
            // Its new manifest can be too large beside an implementation near the cap, so it can't be used.
            Err(Unstored::Refused) => return None,
            Err(Unstored::Failed(d)) => return failed(d),
        }
        self.summary.lock_hits += 1;
        Some(done(name, Status::Built(Source::Reverified), Vec::new()).verified(omitted, weak))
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
        let locked = match load(program, id, self.input.file, &self.lock.entries, &*self.store) {
            Ok(locked) => locked,
            Err(error) => return outcome(name, Status::Failed, vec![error.diagnostic(name, span)]),
        };
        self.loaded_compiler = Some(locked.manifest.compiler_version.clone());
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
                done(name, Status::Built(source), Vec::new()).verified(verified.omitted_inputs, verified.weak_checks)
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
        self.validated = true;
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
        self.host.admit(id, &made.inputs)?;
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
        let (omitted, weak) = (verified.omitted_inputs, verified.weak_checks.clone());
        match self.store_artifact(id, name, span, ir, verified, &synthesis, Provenance::COMPILER) {
            Ok(()) => done(name, Status::Built(Source::Compiler), Vec::new()).verified(omitted, weak),
            Err(unstored) => outcome(name, Status::Failed, vec![unstored.diagnostic()]),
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
            self.backend_with_sleeper = backend.with_host_sleeper(Arc::clone(&self.sleeper));
            let configured = self.backend_with_sleeper.as_deref().unwrap_or(backend);
            let identity = configured.identify_for_language(program.version()).await;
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
        let pinned = self.lock.entries.entry(self.input.file, name).map(|e| e.artifact);
        let Some(goal) = program.goals.get(id.0) else {
            return fail(Diagnostic::internal_error());
        };
        let input_version = velme_synth::goal_input_version(
            &identity.input_version,
            velme_ir::Versions::select(program.version(), &goal.effects).builtins,
        );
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
        for artifact in self.store.candidates(key) {
            let Ok(signature) = signature(program, id) else {
                continue;
            };
            let mut probe = Lock::new(program.language_version.clone());
            probe.entries.insert(Entry {
                file: self.input.file.to_owned(),
                name: name.to_owned(),
                signature,
                contract_key: contract,
                artifact,
            });
            if let Ok(locked) = load(program, id, self.input.file, &probe.entries, &*self.store) {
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
                let (omitted, weak) = match verdict {
                    Verdict::Accepted(verified) => (verified.omitted_inputs, verified.weak_checks),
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
                return done(name, Status::Built(Source::Store), Vec::new()).verified(omitted, weak);
            }
        }
        // Step 3: after one `VL0404` the provider is contacted no more, so every goal that gets this far ends with it and
        // no request (R-SYNTH-45, D-93).
        if let Some(error) = self.session.stopped() {
            return noted(fail(velme_synth::stopped_diagnostic(error, name, span)), notes);
        }
        if self.provider.is_none() {
            let configured = self.backend_with_sleeper.as_deref().unwrap_or(backend);
            match configured.open(&identity) {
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
        let mut session = self.session.take();
        let synthesized = {
            let runner = Runner { build: self, goal: id };
            synthesize_with_prior_run_limit(&mut session, provider.as_ref(), &task, &runner, run_limit).await
        };
        let records = session.take_records();
        self.session = session;
        self.provider = Some(provider);
        // Never a build failure: a log that can't be written is a line for `-v` (R-SYNTH-23, D-109).
        let logged = self.host.log(
            LogGoal {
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
                result.failed_check = failure.failed_check.filter(|_| result.status == Status::Failed);
                result
            }
            Outcome::Built(built) => {
                let (omitted, weak) = (built.verified.omitted_inputs, built.verified.weak_checks.clone());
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
                        done(name, Status::Built(Source::Synthesized), notes).verified(omitted, weak)
                    }
                    Err(unstored) => noted(fail(unstored.diagnostic()), notes),
                }
            }
        };
        result.attempts.extend(unlogged);
        result
    }

    /// Writes the artifact of a verified `ir` and pins it (R-ART-11). On an error nothing is pinned.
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
    ) -> Result<(), Unstored> {
        let program = self.input.program;
        let (Ok(contract), Ok(sig)) = (contract_key(program, id), signature(program, id)) else {
            return Err(Diagnostic::internal_error().into());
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
        let artifact = match self.store.stage(&manifest, &ir) {
            Ok(artifact) => artifact,
            Err(StoreError::Io(error)) => {
                let message = format!("I couldn't store the built version of `{name}`: {error}.");
                return Err(Diagnostic::new(Code::FileError, span, message).into());
            }
            Err(StoreError::Canonical(_) | StoreError::TooLarge { .. } | StoreError::Unreadable(_)) => {
                return Err(Unstored::Refused);
            }
        };
        let previous = self.lock.entries.entry(self.input.file, name).map(|e| e.artifact);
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
        self.lock.entries.insert(Entry {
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
        trust: Default::default(),
        goal: goal.to_owned(),
        status,
        diagnostics,
        notes: Vec::new(),
        attempts: Vec::new(),
        omitted_inputs: 0,
        weak_checks: None,
        failed_check: None,
    }
}

fn done(goal: &str, status: Status, notes: Vec<String>) -> GoalOutcome {
    GoalOutcome {
        trust: Default::default(),
        goal: goal.to_owned(),
        status,
        diagnostics: Vec::new(),
        notes,
        attempts: Vec::new(),
        omitted_inputs: 0,
        weak_checks: None,
        failed_check: None,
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
/// Stable dependency order used by builds and manual continuations.
pub fn post_order(program: &Program) -> Vec<GoalId> {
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
pub fn manifest(program: &Program, id: GoalId, ir: &ValidIr, key: Fingerprint) -> Result<Manifest, Diagnostic> {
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
struct Runner<'b, 'a, E> {
    build: &'b Build<'a, E>,
    goal: GoalId,
}

impl<E> ChildRunner for Runner<'_, '_, E> {
    fn admit(&self, inputs: &[TestInput]) -> Result<(), Diagnostic> {
        self.build.host.admit(self.goal, inputs)
    }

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
        self.build.host.invoke(self.goal, Registry::of(goals), inputs, effects)
    }
}
