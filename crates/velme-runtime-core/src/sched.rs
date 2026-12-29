//! The wave scheduler (`runtime/30` §2 Scheduler, §4, §5) runs a goal's calls through its wave executor and
//! applies D-9 when one fails. Results and failures are in source order so a run is the same for every `--jobs`
//! (R-RUN-07, R-RUN-12). Every invocation leaves a
//! [`GoalRun`], the record a trace is made from (§8).

use std::future::Future;
use std::mem::size_of_val;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use velme_builtins::Value;
use velme_builtins::effect::InvocationStep;
use velme_builtins::limits::{MAX_GOAL_CALLS, MAX_RUN_FUEL, MAX_RUN_OUTPUT_BYTES, MAX_WALL_CLOCK_MS};
use velme_check::{Membership, Outside, Part, Refused};
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_interp::{Budget, Error, Failure, Interrupt, Limits, Spent};
use velme_ir::{Fingerprint, ValidCalls, ValidIr};
use velme_sema::hir::{Expr, ExprKind, GateForm, Goal, GoalId, GoalKind, Program};
use velme_synth::WallClock;

use crate::clock::{Clock, RebuildBudget, Watchdog};
use crate::effects::EffectLimits;
use crate::events::EffectEvent;
use crate::files::{RunFiles, fold};
use crate::leaf::{Body, LeafInvoker, ObservedBody, Progress, limits, run_body};
use crate::plan::{Unit, lines, steps, waves};
use crate::redaction::{Redaction, redacted};
use crate::registry::Registry;
use crate::wave::{AdmittedCall, CallPosition, Wave, WaveExecutor};

use velme_builtins::execution::{HostBudget, PORTABLE_VALUE_BYTES};

/// How a run is scheduled and watched.
#[derive(Debug, Clone)]
pub struct Options {
    /// Optional operation-local evidence (D-347).
    pub evidence: Option<crate::trust::Observations>,
    /// Whether send preparation uses recorded authority.
    pub replaying: bool,
    /// The most goal bodies evaluated at once (`--jobs`, R-RUN-07); at least 1. It changes when things run, never what
    /// they produce.
    pub jobs: usize,
    /// The watchdog's clock, injectable so tests need no real time (`runtime/30` R-RUN-24, R-QA-02).
    pub clock: Arc<dyn Clock>,
    /// Separate monotonic source for trace timing (R-RUN-24).
    pub timing_clock: Arc<dyn Clock>,
    /// How long the whole run may take by that clock before the watchdog stops it with `VL0603`: `max_wall_clock`, 300 s
    /// (D-51). Only a safety net: the deterministic limits stop a run long before.
    pub max_wall_clock: Duration,
    /// The calendar clock for the time of each synth-log line (`compiler/22` R-SYNTH-23), injectable so tests read the
    /// log exactly.
    pub wall_clock: Arc<dyn WallClock>,
    /// What evaluates leaf goal bodies (`--backend`, `runtime/31` R-SBX-02): the interpreter unless `run`, `test` or
    /// `trace` asks otherwise, since build verification is the interpreter's (R-SBX-17).
    pub leaf: Arc<dyn LeafInvoker>,
    /// Handler shared by all effectful invocations.
    pub effects: Arc<dyn velme_builtins::effect::EffectHandler>,
    /// Credential snapshot used to sanitize diagnostics at their render sites.
    pub fetch_credentials: Option<Arc<dyn Redaction>>,
    /// The run counters of `[effects.limits]`, metered here whatever handler performs the operations (`runtime/30`
    /// R-RUN-31).
    pub effect_limits: EffectLimits,
    /// Configured outbound operation cap for an evaluation-only preview.
    pub preview_send_limit: Option<u64>,
    /// Live outbound host for a preflighted transitive send run.
    pub live_send: Option<Arc<dyn crate::send::LiveSend>>,
    /// Where `write` may save: with a grant, a goal declaring `write` stages the `OutputFile`s of its output and a
    /// successful run commits them (R-RUN-33, R-RUN-34); without one (`build`, `test`) nothing is staged or saved.
    pub writes: Option<Arc<dyn RunFiles>>,
    /// Commit staged files after validation; replay disables only this disk operation.
    pub commit_writes: bool,
    /// The run seed `fresh_seed()` derives from, recorded in the trace of a run whose goals declare `random`
    /// (R-RUN-05).
    pub run_seed: Option<u64>,
    /// The run's one clock reading, recorded in the trace of a run whose root declares `clock` (R-RUN-37).
    pub now_ms: Option<u64>,
    /// What `[effects.record]` keeps of each read and fetch event (R-RUN-37).
    pub record_policy: crate::events::RecordPolicy,
    /// Whether each invocation keeps its read and fetch events for the trace: `false` by default, so a run that shows no
    /// trace and writes no record holds none (R-RUN-38); `velme trace` and `--record` opt in.
    pub keep_events: bool,
    /// Whether the run keeps every invocation's events for a record (`--record`); `false` by default.
    pub record_events: bool,
    /// Run-wide fuel and output caps (R-RUN-26).
    pub limits: (u64, u64),
    /// Optional physical-resource reservations for a browser run (D-295).
    pub host_budget: Option<Arc<HostBudget>>,
    /// Optional counter for a clock driven by charged fuel (R-QA-02).
    #[doc(hidden)]
    pub test_fuel_clock: Option<Arc<AtomicU64>>,
}

impl crate::clock::WatchdogOptions for Options {
    fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }
    fn wall_limit(&self) -> Duration {
        self.max_wall_clock
    }
}

impl Options {
    /// Prepares an interpreter run using injected clocks and no host effects (R-CMP-21).
    pub fn new(clock: Arc<dyn Clock>, timing_clock: Arc<dyn Clock>, wall_clock: Arc<dyn WallClock>) -> Self {
        Self {
            jobs: 1,
            clock,
            timing_clock,
            max_wall_clock: Duration::from_millis(MAX_WALL_CLOCK_MS),
            wall_clock,
            leaf: Arc::new(crate::leaf::Interpreter),
            evidence: None,
            replaying: false,
            effects: Arc::new(crate::effects::DenyEffectHandler),
            fetch_credentials: None,
            effect_limits: EffectLimits::default(),
            preview_send_limit: None,
            live_send: None,
            writes: None,
            commit_writes: true,
            run_seed: None,
            now_ms: None,
            record_policy: crate::events::RecordPolicy::default(),
            keep_events: false,
            record_events: false,
            limits: (MAX_RUN_FUEL, MAX_RUN_OUTPUT_BYTES),
            host_budget: None,
            test_fuel_clock: None,
        }
    }
}

/// When a goal ran, as offsets from the start of the run. Timing differs from run to run, so it is excluded from
/// comparisons: any two timings are equal (`runtime/30` §8).
#[derive(Debug, Clone, Copy, Default)]
pub struct Timing {
    /// When the goal started: a leaf's body started being evaluated, a goal with calls started running its first wave.
    /// A goal waiting for a worker hasn't started.
    pub start: Duration,
    /// When it finished.
    pub end: Duration,
}

impl Timing {
    /// Whether the two ran at the same time for a while.
    pub fn overlaps(&self, other: &Timing) -> bool {
        self.start < other.end && other.start < self.end
    }
}

impl PartialEq for Timing {
    fn eq(&self, _: &Timing) -> bool {
        true
    }
}

impl Eq for Timing {}

/// Why a goal failed: the chain of goals from the one that ran down to the one whose own work failed, and the failure of
/// that one (R-RUN-10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    /// The goals from the one that failed, outermost first, to the one where it failed. Its length is 1 for a goal that
    /// failed in its own body or checks.
    path: Vec<String>,
    immediate_dispatch_failed: bool,
    /// What the innermost goal reported: its failure, or every failed check in source order (R-CHK-09).
    diagnostics: Vec<Diagnostic>,
    commit_display: Option<Diagnostic>,
    /// The other calls that failed in the same wave, in source order (R-RUN-09).
    notes: Vec<String>,
}

impl Failed {
    /// Creates a failure at the given goal.
    pub fn new(goal: &str, diagnostics: Vec<Diagnostic>) -> Failed {
        Failed {
            path: vec![goal.to_owned()],
            immediate_dispatch_failed: false,
            diagnostics,
            commit_display: None,
            notes: Vec::new(),
        }
    }

    fn is_gate_closed(&self) -> bool {
        self.diagnostics.first().is_some_and(|diagnostic| {
            diagnostic.code == Code::SendNotConfirmed && diagnostic.notes.iter().any(|note| note == "gate_closed")
        })
    }

    fn is_send_omission(&self) -> bool {
        self.diagnostics.first().is_some_and(Diagnostic::is_send_omission)
    }

    fn internal(goal: &str) -> Failed {
        Failed::new(goal, vec![Diagnostic::internal_error()])
    }

    /// Bounds the browser's working space for projecting the diagnostic chain, before cloning it.
    pub fn diagnostic_projection_bytes(&self) -> usize {
        let chain_bytes = self
            .path
            .iter()
            .map(|goal| goal.len() + size_of::<String>() + 24)
            .sum::<usize>();
        let notes = self
            .notes
            .iter()
            .map(|note| size_of::<String>() + note.len())
            .sum::<usize>();
        let diagnostics = self
            .diagnostics
            .iter()
            .map(|d| size_of::<Diagnostic>() + d.clone_heap_bytes() + chain_bytes)
            .sum::<usize>();
        (diagnostics + notes) * 4
    }

    /// The diagnostics to report. A goal that failed itself reports its own; one that failed because a call did reports
    /// the root cause's, with its code, worded `A failed because B failed: …` and carrying the other failed calls of
    /// the wave as notes (R-RUN-09, R-RUN-10); so does a goal's own failure that a call of its wave failed beside.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        if self.path.len() < 2 {
            let mut own = self.diagnostics.clone();
            if let Some(first) = own.first_mut() {
                first.notes.extend(self.notes.iter().cloned());
            }
            return own;
        }
        // Every failed check of the root cause is kept, in source order (R-CHK-09); the notes go with the first.
        let mut wrapped: Vec<Diagnostic> = self
            .diagnostics
            .iter()
            .map(|d| {
                let mut d = d.clone();
                d.message = chain(&self.path, &d.message);
                d
            })
            .collect();
        if let Some(first) = wrapped.first_mut() {
            first.notes.extend(self.notes.iter().cloned());
        }
        wrapped
    }

    /// Redacts sensitive material before presenting the failure.
    pub fn redact(&mut self, credentials: &dyn Redaction) {
        if let Some(diagnostic) = self.commit_display.take() {
            self.diagnostics = vec![diagnostic];
            for goal in &mut self.path {
                *goal = credentials.redact(goal).into_owned();
            }
            return;
        }
        for diagnostic in &mut self.diagnostics {
            Self::redact_diagnostic(diagnostic, self.path.last().map(String::as_str), credentials);
        }
        for goal in &mut self.path {
            *goal = credentials.redact(goal).into_owned();
        }
    }

    fn redact_diagnostic(diagnostic: &mut Diagnostic, goal: Option<&str>, credentials: &dyn Redaction) {
        diagnostic.render_message_fields(&|text| credentials.redact(text).into_owned());
        if let Some(file) = &mut diagnostic.file {
            **file = credentials.redact(file).into_owned();
        }
        if let Some(goal) = goal
            && diagnostic.message.starts_with(&format!("`{goal}`"))
        {
            let replacement = credentials.redact(goal).into_owned();
            diagnostic.message.replace_range(1..goal.len() + 1, &replacement);
        }
    }

    /// The goals from the one that ran down to the root cause: `BuildPlayerSummary › FindBadge` (`runtime/30` §8).
    pub fn path(&self) -> &[String] {
        &self.path
    }

    /// The code of the root cause, which decides the exit status (R-RUN-10).
    pub fn code(&self) -> Option<velme_diagnostics::Code> {
        self.diagnostics.first().map(|d| d.code)
    }

    /// The failure as notes of the goal `parent`, which it didn't stop: one line per diagnostic, `A failed because B
    /// failed: …` and its code, then the notes it carries of its own failed calls.
    fn into_notes(mut self, parent: &str, credentials: Option<&dyn Redaction>) -> Vec<String> {
        if let Some(snapshot) = credentials {
            self.redact(snapshot);
        }
        let parent = redacted(credentials, parent);
        let mut notes: Vec<String> = self
            .diagnostics
            .iter()
            .map(|d| {
                format!(
                    "`{parent}` also failed because {} [{}]",
                    chain(&self.path, &d.message),
                    d.code.as_str()
                )
            })
            .collect();
        notes.append(&mut self.notes);
        notes
    }
}

/// Where a failure stands in its wave: its binding and, for a `for` binding's call, the item's index (R-RUN-30).
type At = (usize, Option<usize>);

/// What fails goal `name` when calls of a wave failed (D-9, R-RUN-09): the first failure in source order, among a `for`
/// binding's calls the lowest index first, and `own`, the goal's own failure assembling binding `i`'s list, at that
/// binding's position (R-RUN-30, D-194); the others are its notes. The immediate preview refusal takes precedence
/// when it stopped evaluation (R-RUN-43). `None` if nothing failed.
fn first_failure(
    name: &str,
    failures: Vec<(At, Failed)>,
    own: Option<(usize, Diagnostic)>,
    preview_ended: bool,
    credentials: Option<&dyn Redaction>,
) -> Option<Failed> {
    let mut causes: Vec<(At, Result<Failed, Diagnostic>)> = failures
        .into_iter()
        .map(|(at, failed)| (at, Ok(failed)))
        .chain(own.map(|(i, diagnostic)| ((i, None), Err(diagnostic))))
        .collect();
    causes.sort_by_key(|(at, cause)| {
        let immediate = preview_ended
            && cause
                .as_ref()
                .is_ok_and(|failed| failed.code() == Some(Code::SendNotConfirmed));
        (
            !immediate,
            cause
                .as_ref()
                .is_ok_and(|failed| failed.is_send_omission() || failed.is_gate_closed()),
            *at,
        )
    });
    let mut causes = causes.into_iter().map(|(_, cause)| cause);
    let mut failed = match causes.next()? {
        Ok(first) => {
            let mut path = vec![name.to_owned()];
            path.extend(first.path);
            Failed {
                path,
                immediate_dispatch_failed: first.immediate_dispatch_failed,
                diagnostics: first.diagnostics,
                commit_display: first.commit_display,
                notes: first.notes,
            }
        }
        Err(diagnostic) => Failed::new(name, vec![diagnostic]),
    };
    for cause in causes {
        match cause {
            Ok(other) if other.is_send_omission() => {}
            Ok(other) => failed.notes.extend(other.into_notes(name, credentials)),
            Err(diagnostic) => {
                let diagnostic = {
                    let mut diagnostic = diagnostic;
                    if let Some(snapshot) = credentials {
                        Failed::redact_diagnostic(&mut diagnostic, Some(name), snapshot);
                    }
                    diagnostic
                };
                let name = redacted(credentials, name);
                failed.notes.push(format!(
                    "`{name}` also failed: {} [{}]",
                    diagnostic.message,
                    diagnostic.code.as_str()
                ));
            }
        }
    }
    Some(failed)
}

/// `` `A` failed because `B` failed: message ``.
fn chain(path: &[String], message: &str) -> String {
    let goals: Vec<String> = path.iter().map(|goal| format!("`{goal}`")).collect();
    format!("{} failed: {message}", goals.join(" failed because "))
}

/// What became of one `call` binding of a goal (`runtime/30` §8 `call`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallRun {
    /// The bound name.
    pub binding: Arc<str>,
    /// The goal called.
    pub callee: Arc<str>,
    /// The wave it belongs to, from 1 (R-RUN-06).
    pub wave: usize,
    /// For a `for` binding, its item's index in the list, from 0: one call per item (R-RUN-30). `None` for any other
    /// call, and for a `for` binding whose wave never started, whose items are unknown.
    pub index: Option<usize>,
    /// The arguments it was called with, one per parameter; empty if it never started.
    pub args: Vec<Value>,
    /// The callee's run; `None` if no later wave than a failed one starts, so this one never did (`skipped`, R-RUN-09).
    pub run: Option<GoalRun>,
}

/// The outcome of a call in a trace (`runtime/30` §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallStatus {
    /// It ran and produced a value.
    Ok,
    /// It ran and failed.
    Failed,
    /// It never started, because a wave before it failed (D-9).
    Skipped,
}

impl CallRun {
    /// How the call ended.
    pub fn status(&self) -> CallStatus {
        match &self.run {
            None => CallStatus::Skipped,
            Some(GoalRun { outcome: Ok(_), .. }) => CallStatus::Ok,
            Some(_) => CallStatus::Failed,
        }
    }
}

/// One conditional block of a goal's invocation that was evaluated (`runtime/30` §8 `gate`, R-RUN-29, D-189).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRun {
    /// Which block: its index among the goal's, in source order.
    pub block: usize,
    /// `when` or `choose`.
    pub form: GateForm,
    /// Each condition evaluated, in source order, as written and with its value: one for `when`, up to the first true
    /// one for `choose`. On a value error, the failing one is last and has no value.
    pub conds: Vec<(String, Option<bool>)>,
    /// The arm taken, from 0 in source order with `otherwise` last; `None` when no arm is taken or a condition failed.
    pub taken: Option<usize>,
    /// The lines of the arms not taken, in source order: not calls, so they have no [`CallRun`]. Each line of the block
    /// is a call or here, once; empty when a condition failed, since then every line is a `skipped` call (D-192).
    pub not_taken: Vec<NotTaken>,
}

/// A line of an arm not taken (`runtime/30` §8 `gate`, D-192).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotTaken {
    /// Its arm, counted as [`GateRun::taken`] is: from 0 in source order, `otherwise` last.
    pub arm: usize,
    /// The name it binds.
    pub binding: String,
    /// The goal it would call.
    pub goal: String,
}

/// One check item of a goal's invocation (`runtime/30` §8 `check`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRun {
    /// The item as written.
    pub text: String,
    /// Where it is in the source.
    pub span: Span,
    /// Whether it held.
    pub passed: bool,
    /// For a failed item, the value of every path and helper call in it, and the operands never evaluated
    /// (`language/13` R-CHK-10); empty for an item that held.
    pub values: Vec<Part>,
}

/// One invocation of a goal: what its calls did in source order, and how it ended. Nothing in it depends on how the run
/// was scheduled except the timings, which comparisons ignore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalRun {
    /// The goal.
    pub goal: String,
    /// The hash of the locked artifact it ran; `None` if it never got that far.
    pub artifact: Option<Fingerprint>,
    /// What is synthesized for it.
    pub kind: GoalKind,
    /// Its inputs, by parameter name, in order.
    pub inputs: Vec<(String, Value)>,
    /// One record per `call` binding, in block order, whether or not it ran, except the lines of a conditional block's
    /// arms not taken, which are not calls (R-RUN-29).
    pub calls: Vec<CallRun>,
    /// One record per conditional block evaluated, in source order (R-RUN-29).
    pub gates: Vec<GateRun>,
    /// One record per check item in source order, if its checks ran.
    pub checks: Vec<CheckRun>,
    /// One value per name its calls make, in [`Goal::names`] order, once they have all run: what its body and checks
    /// read, a `for` binding's being the list of its calls' outputs (R-RUN-30). Empty otherwise.
    pub bindings: Vec<Value>,
    /// Fuel its body used; 0 if it never ran.
    pub fuel: u64,
    /// Memory its body used, in cumulative bytes allocated (`runtime/30` §7.1); 0 if it never ran.
    pub memory: u64,
    /// Its value, once its calls, body and checks have all succeeded; otherwise why not.
    pub outcome: Result<Value, Failed>,
    /// When it ran.
    pub timing: Timing,
    /// The first run limit crossed, if the whole run stopped (a timing-dependent field).
    pub stopped_by: Option<StoppedBy>,
    /// The `OutputFile`s this invocation staged, path (in the grant's form) and text, in its output's type order
    /// (`runtime/30` R-RUN-33); empty unless its goal declares `write` and the run has a `write` grant.
    pub staged: Vec<(String, Arc<str>)>,
    /// Whether the run staged any files, including before clearing child results on a run-wide stop.
    pub had_staged_files: bool,
    /// The top-level run only: the files its commit saved, in staging order (R-RUN-34, `tooling/40` R-CLI-27).
    pub saved: Vec<String>,
    /// The publication outcome of an evaluated live send root.
    pub local_publication: Option<crate::PublicationState>,
    /// Consent, dispatch and gate facts of an evaluated live send root.
    /// Recorded approval, dispatch and gate decisions.
    pub send_execution: Option<crate::send::SendExecution>,
    /// Whether the root or any reachable goal declares send effects.
    pub transitive_send: bool,
    /// Fingerprint of the successfully evaluated result before publication or dispatch.
    pub precommit_result: Option<crate::run_record::ValueDigest>,
    /// Entry goal's compatibility units (R-RUN-38).
    pub versions: velme_ir::Versions,
    /// Credential metadata required to replay this run.
    pub record_credentials: Option<crate::run_record::RecordCredentials>,
    /// Why the run record cannot be saved.
    pub record_suppression: Option<&'static str>,
    /// The top-level run only: the run seed, when a goal of the run declares `random` (R-RUN-05, `tooling/40` §2.1).
    pub run_seed: Option<u64>,
    /// The top-level run only: the run's clock reading, when its goal declares `clock` (R-RUN-37).
    pub now_ms: Option<u64>,
    /// This invocation's read and fetch events in ordinal order (R-RUN-37); the top-level run keeps its own after a
    /// stop, which clears the invocations below it.
    pub effects: Vec<Arc<EffectEvent>>,
    /// The top-level run only: every invocation's events in record order (R-RUN-38), whether or not the run stopped.
    pub record_events: Vec<Arc<EffectEvent>>,
    /// The top-level run only: whether its outcome is a failed commit (`VL0803`, `VL0608`), which a record marks.
    pub commit_failed: bool,
}

/// A timing-dependent stop key, excluded from comparisons.
#[derive(Debug, Clone)]
pub struct StoppedBy(pub String);

impl PartialEq for StoppedBy {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for StoppedBy {}

impl GoalRun {
    /// A run of `goal` that has not got anywhere: an internal error until something else is known.
    pub fn unstarted(goal: &str, kind: GoalKind) -> GoalRun {
        GoalRun {
            goal: goal.to_owned(),
            artifact: None,
            kind,
            inputs: Vec::new(),
            calls: Vec::new(),
            gates: Vec::new(),
            checks: Vec::new(),
            bindings: Vec::new(),
            fuel: 0,
            memory: 0,
            outcome: Err(Failed::internal(goal)),
            timing: Timing::default(),
            stopped_by: None,
            staged: Vec::new(),
            had_staged_files: false,
            saved: Vec::new(),
            run_seed: None,
            now_ms: None,
            effects: Vec::new(),
            record_events: Vec::new(),
            commit_failed: false,
            local_publication: None,
            send_execution: None,
            transitive_send: false,
            precommit_result: None,
            versions: velme_ir::Versions::select(velme_sema::LanguageVersion::DEFAULT, &[]),
            record_credentials: None,
            record_suppression: None,
        }
    }

    /// Collect prospective writes without invoking the publication hook (R-RUN-33, R-RUN-44).
    pub fn staged_files(&self) -> Result<Vec<(String, Arc<str>)>, StagingConflict> {
        let mut staged = Vec::new();
        staging_order(self, &mut staged);
        deduplicate(staged)
    }

    /// Whether the run would end the same way every time (`runtime/30` R-RUN-14, D-10): `false` if this invocation or any
    /// call under it was stopped by the wall-clock watchdog, `VL0603`, whatever else the run reports. Such an outcome
    /// is never cached and never a verification verdict.
    pub fn reproducible(&self) -> bool {
        let timed_out = self
            .outcome
            .as_ref()
            .err()
            .is_some_and(|failed| failed.diagnostics.iter().any(|d| d.code == Code::Timeout));
        !timed_out
            && self
                .calls
                .iter()
                .all(|call| call.run.as_ref().is_none_or(GoalRun::reproducible))
    }

    /// The value, or the diagnostics of the failure.
    pub fn result(&self) -> Result<Value, Vec<Diagnostic>> {
        match &self.outcome {
            Ok(value) => Ok(value.clone()),
            Err(failed) => Err(failed.diagnostics()),
        }
    }
}

/// What every invocation of a run shares.
struct Shared<E> {
    evidence: Option<crate::trust::Observations>,
    replaying: bool,
    executor: Arc<E>,
    program: Program,
    source: String,
    registry: Registry,
    origin: Duration,
    timing_clock: Arc<dyn Clock>,
    /// The run's watchdog (once out of time, always out, so every invocation stops).
    watchdog: Arc<Watchdog>,
    rebuild_budget: Option<Arc<RebuildBudget>>,
    /// How many goal bodies are being evaluated now, and the most there have been at once.
    in_flight: AtomicUsize,
    peak: AtomicUsize,
    /// The goal whose own checks are not run (verification runs them, `compiler/22` §6).
    unchecked: Option<GoalId>,
    verification: Option<VerificationCase>,
    /// Observed bodies of an ordinary run, by goal (R-RUN-45).
    observers: Observers,
    example_bindings: Option<(GoalId, Arc<ExampleBindings>)>,
    leaf: Arc<dyn LeafInvoker>,
    preview_send: bool,
    live_send: Option<Arc<dyn crate::send::LiveSend>>,
    send_gate_closure: Mutex<Option<crate::send::GateClosure>>,
    next_send_encounter: AtomicUsize,
    preview_ended: AtomicBool,
    effects: Arc<dyn velme_builtins::effect::EffectHandler>,
    writes: Option<Arc<dyn RunFiles>>,
    fetch_credentials: Option<Arc<dyn Redaction>>,
    /// The program's domains, for the requested goal's input walk and every output walk (`runtime/30` R-RUN-26–28).
    membership: Arc<Membership>,
    meter: Mutex<RunMeter>,
    host_budget: Option<Arc<HostBudget>>,
    /// Every read and fetch event of the run, in arrival order (sorted when the run ends).
    events: Mutex<Vec<Arc<EffectEvent>>>,
    record_policy: crate::events::RecordPolicy,
    keep_events: bool,
    record_events: bool,
    record_suppression: Mutex<Option<&'static str>>,
}

struct RunMeter {
    calls: u64,
    call_limit: u64,
    fuel: u64,
    output: u64,
    /// Ordinary verification retains its root's output only after the checks run outside the scheduler.
    defer_root_output: bool,
    pending_root_output: Option<u64>,
    /// The effect counters (R-RUN-31). Outbound reservations are enabled in verification and preview.
    sends: Option<(u64, u64)>,
    reads: u64,
    fetches: u64,
    files: u64,
    bytes: u64,
    /// The folded paths staged so far, and each (folded path, text digest) whose bytes were counted: staging an
    /// identical file again is free (D-206).
    staged_paths: std::collections::HashSet<String>,
    staged_texts: std::collections::HashSet<(String, blake3::Hash)>,
    effect_limits: EffectLimits,
    stopped_by: Option<String>,
    finish_timed_out: bool,
    /// The run's watchdog: once it has fired no counter counts, so `stopped_by` is only ever set by a crossing before
    /// the timeout (D-207).
    watchdog: Option<Arc<Watchdog>>,
    fuel_limit: u64,
    output_limit: u64,
    host_budget: Option<Arc<HostBudget>>,
    test_fuel_clock: Option<Arc<AtomicU64>>,
}

impl Default for RunMeter {
    fn default() -> Self {
        Self {
            calls: 0,
            call_limit: MAX_GOAL_CALLS,
            fuel: 0,
            output: 0,
            defer_root_output: false,
            pending_root_output: None,
            sends: None,
            reads: 0,
            fetches: 0,
            files: 0,
            bytes: 0,
            staged_paths: std::collections::HashSet::new(),
            staged_texts: std::collections::HashSet::new(),
            effect_limits: EffectLimits::default(),
            stopped_by: None,
            finish_timed_out: false,
            watchdog: None,
            fuel_limit: MAX_RUN_FUEL,
            output_limit: MAX_RUN_OUTPUT_BYTES,
            host_budget: None,
            test_fuel_clock: None,
        }
    }
}

struct Subtree {
    calls: AtomicU64,
    limit: u64,
    key: String,
}

impl RunMeter {
    /// Whether the watchdog has fired: every counter then refuses without counting (D-207).
    fn late(&self) -> bool {
        self.watchdog.as_ref().is_some_and(|watchdog| watchdog.timed_out())
    }

    /// Counts an invocation toward `max_goal_calls` and each enclosing `budget calls=`, or refuses it: after a stop, at
    /// a cap (which stops the run), or once the watchdog has fired (uncounted, D-207).
    fn start(&mut self, subtrees: &[Arc<Subtree>]) -> bool {
        if self.stopped_by.is_some() || self.late() {
            return false;
        }
        if self.calls >= self.call_limit {
            self.stopped_by = Some("max_goal_calls".into());
            return false;
        }
        for subtree in subtrees {
            if subtree.calls.load(Ordering::Relaxed) >= subtree.limit {
                self.stopped_by = Some(subtree.key.clone());
                return false;
            }
        }
        // Each admitted invocation can leave a call, its metrics and a trace node live until the report.
        if self.host_budget.as_ref().is_some_and(|host| !host.reserve(4096)) {
            return false;
        }
        self.calls += 1;
        for subtree in subtrees {
            subtree.calls.fetch_add(1, Ordering::Relaxed);
        }
        true
    }

    /// Counts the effect operation `operation`, or stops the run if it would pass its counter, which then isn't
    /// performed; after any stop or the watchdog firing, no operation is (R-RUN-31, D-207).
    fn effect(&mut self, operation: &str) -> bool {
        if self.stopped_by.is_some() || self.late() {
            return false;
        }
        let (count, limit, key) = match operation {
            "read_text" | "list_files" => (&mut self.reads, self.effect_limits.read_max_ops, "read_max_ops"),
            "fetch" | "fetch_text" => (&mut self.fetches, self.effect_limits.fetch_max_ops, "fetch_max_ops"),
            _ => match &mut self.sends {
                Some((count, limit)) if velme_builtins::send::is_operation(operation) => {
                    (count, *limit, "send_max_ops")
                }
                _ => return true,
            },
        };
        if *count >= limit {
            self.stopped_by = Some(key.into());
            return false;
        }
        *count += 1;
        true
    }

    /// Counts the staged `files` toward `write_max_files` and `write_max_bytes`, or stops the run at the first that
    /// would pass either (R-RUN-33, R-RUN-31). Files count by distinct path under [`fold`], bytes by distinct (folded
    /// path, text), so a file an ancestor stages again costs nothing more (D-206). Once the watchdog has fired nothing
    /// is staged or counted (D-207).
    fn stage(&mut self, files: &[(String, Arc<str>)]) -> bool {
        if self.late() {
            return false;
        }
        for (path, text) in files {
            if self.stopped_by.is_some() {
                return false;
            }
            let folded = fold(path);
            let key = (folded, blake3::hash(text.as_bytes()));
            if self.staged_texts.contains(&key) {
                continue;
            }
            let new_path = !self.staged_paths.contains(&key.0);
            let bytes = self.bytes.saturating_add(text.len() as u64);
            if new_path && self.files >= self.effect_limits.write_max_files {
                self.stopped_by = Some("write_max_files".into());
            } else if bytes > self.effect_limits.write_max_bytes {
                self.stopped_by = Some("write_max_bytes".into());
            } else {
                if new_path {
                    self.files += 1;
                    self.staged_paths.insert(key.0.clone());
                }
                self.bytes = bytes;
                self.staged_texts.insert(key);
            }
        }
        self.stopped_by.is_none()
    }

    /// Adds a finished invocation's fuel and output bytes to the run's totals, stopping the run past either limit; once
    /// the watchdog has fired neither counts (D-207).
    fn finish(&mut self, run: &GoalRun, output_bytes: Option<u64>) {
        if !self.charge_fuel(run.fuel) {
            self.finish_timed_out = true;
            return;
        }
        if let Some(bytes) = output_bytes {
            self.retain_output(bytes);
        }
    }

    fn retain_output(&mut self, bytes: u64) {
        self.output = self.output.saturating_add(bytes);
        if self.output > self.output_limit && self.stopped_by.is_none() {
            self.stopped_by = Some("max_run_output_bytes".into());
        } else if self.stopped_by.is_none()
            && let Some(host) = &self.host_budget
        {
            // Keep room for the retained value and metadata while its parent and the report use it.
            host.reserve(bytes.saturating_mul(2));
        }
    }

    fn charge_fuel(&mut self, fuel: u64) -> bool {
        if let Some(clock) = &self.test_fuel_clock {
            clock.fetch_add(fuel, Ordering::Relaxed);
        }
        if self.late() {
            return false;
        }
        self.fuel = self.fuel.saturating_add(fuel);
        if self.fuel > self.fuel_limit && self.stopped_by.is_none() {
            self.stopped_by = Some("max_run_fuel".into());
        }
        true
    }
}

/// The scheduler's invocation totals, held open for verification's root checks.
pub struct VerificationMeter {
    evidence: Option<crate::trust::Observations>,
    meter: RunMeter,
    goal: String,
    span: Span,
}

impl VerificationMeter {
    /// An interrupt that keeps checks within the run’s remaining budget.
    pub fn interrupt(&self) -> Option<velme_interp::Interrupt> {
        self.meter.watchdog.as_ref().map(|watchdog| watchdog.interrupt())
    }

    /// The fuel the run may still spend before `max_run_fuel` stops it.
    pub fn fuel_left(&self) -> u64 {
        self.meter.fuel_limit.saturating_sub(self.meter.fuel)
    }

    /// Charges checks against the remaining run budget.
    pub fn finish_checks(self, fuel: u64) -> Result<(), Diagnostic> {
        self.finish_root_checks(fuel, false)
    }

    /// Finishes verification and publishes the run’s final budget state.
    pub fn finish_root_checks(mut self, fuel: u64, checks_passed: bool) -> Result<(), Diagnostic> {
        let charged = self.meter.charge_fuel(fuel);
        if charged
            && checks_passed
            && let Some(bytes) = self.meter.pending_root_output
        {
            self.meter.retain_output(bytes);
        }
        if (!charged || self.meter.stopped_by.is_some())
            && let Some(log) = &self.evidence
        {
            log.stopped();
        }
        if let Some(key) = &self.meter.stopped_by {
            return Err(run_limit_diagnostic(self.span, key, None));
        }
        if !charged {
            return Err(Failure::from(Error::Interrupted).diagnostic(&self.goal, self.span));
        }
        Ok(())
    }
}

/// Runs the goal `goal` of `program`, whose source is `source`, on `inputs`, with every locked artifact it needs in
/// `registry` (`runtime/30` §4): its calls wave by wave, then its body, then its checks. Bodies are evaluated on at most
/// `options.jobs` threads at once.
/// `program` must have passed `velme_synth::domain_passes` after analysis: an example input outside its domain is
/// `VL0607`, a Velme bug, only because that pass refused it first (R-RUN-28).
pub fn run_goal<E: WaveExecutor>(
    executor: &Arc<E>,
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
) -> GoalRun {
    run_goal_peak(executor, program, goal, source, registry, inputs, options).0
}

/// [`run_goal`], and the most goal bodies that were being evaluated at the same time: at most `options.jobs`, and more
/// than 1 only if bodies really ran concurrently. It differs with `--jobs`, so it is not part of the run.
pub fn run_goal_peak<E: WaveExecutor>(
    executor: &Arc<E>,
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
) -> (GoalRun, usize) {
    let (run, peak, _) = run_goal_with(
        executor,
        program,
        goal,
        source,
        registry,
        inputs,
        options,
        RunPurpose::Checked,
    );
    (run, peak)
}

/// [`run_goal`] without the checks of `goal` itself, which the caller judges: what verification runs a candidate with
/// (`compiler/22` R-SYNTH-14). Its children run and are checked as usual.
pub fn run_goal_unchecked<E: WaveExecutor>(
    executor: &Arc<E>,
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
) -> GoalRun {
    run_goal_with(
        executor,
        program,
        goal,
        source,
        registry,
        inputs,
        options,
        RunPurpose::Unchecked,
    )
    .0
}

/// Runs a goal with its root checks delegated to the caller.
pub fn run_goal_metered<E: WaveExecutor>(
    executor: &Arc<E>,
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
) -> (GoalRun, Option<VerificationMeter>) {
    let (run, _, meter) = run_goal_with(
        executor,
        program,
        goal,
        source,
        registry,
        inputs,
        options,
        RunPurpose::Metered,
    );
    (run, meter)
}

/// The root and watchdog of one locked mutation replay. A candidate has no artifact identity.
pub struct VerificationCase {
    /// An unpinned candidate body to use for this replay.
    pub candidate: Option<Arc<ValidIr>>,
    /// The body observer used during branch probing.
    pub observer: Option<Arc<dyn ObservedBody>>,
    /// The watchdog shared by verification invocations.
    pub watchdog: Arc<Watchdog>,
}

/// Runs a locked verification replay through the scheduler.
#[allow(clippy::too_many_arguments)]
pub fn run_verification_case<E: WaveExecutor>(
    executor: &Arc<E>,
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
    case: VerificationCase,
) -> (GoalRun, Option<VerificationMeter>) {
    let (run, _, meter) = run_goal_with(
        executor,
        program,
        goal,
        source,
        registry,
        inputs,
        options,
        RunPurpose::Verification(case),
    );
    (run, meter)
}

/// Replays a verification answer with the allowance shared by the whole rebuild notice pass (R-CLI-35).
#[allow(clippy::too_many_arguments)]
pub fn run_rebuild_answer<E: WaveExecutor>(
    executor: &Arc<E>,
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    mut options: Options,
    budget: Arc<RebuildBudget>,
) -> Option<Value> {
    if budget.stopped() {
        return None;
    }
    options.jobs = 1;
    let answer = run_goal_with(
        executor,
        program,
        goal,
        source,
        registry,
        inputs,
        options,
        RunPurpose::Rebuild(Arc::clone(&budget)),
    )
    .0
    .outcome
    .ok();
    answer.filter(|_| !budget.deadline_elapsed())
}

/// The body observers of a run, by goal.
pub(crate) type Observers = std::collections::BTreeMap<GoalId, Arc<dyn ObservedBody>>;

/// What a whole run took.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Spending {
    pub(crate) fuel: u64,
    /// Its goal invocations.
    pub(crate) calls: u64,
}

pub(crate) struct Embedded {
    pub(crate) watchdog: Arc<Watchdog>,
    pub(crate) limits: velme_interp::Limits,
    /// The most invocations of the whole run, at most `max_goal_calls`.
    pub(crate) calls: u64,
    /// Observing a body changes nothing a run shows and costs no fuel (R-RUN-40).
    pub(crate) observers: Observers,
}

impl Embedded {
    pub(crate) fn run(
        self,
        program: &Program,
        goal: GoalId,
        source: &str,
        registry: &Registry,
        inputs: Vec<Value>,
        options: Options,
    ) -> (GoalRun, Spending) {
        let (run, _, meter) = run_goal_with(
            &Arc::new(crate::wave::SerialWaveExecutor),
            program,
            goal,
            source,
            registry,
            inputs,
            options,
            RunPurpose::Embedded(self),
        );
        let spending = meter.map_or(Spending::default(), |m| Spending {
            fuel: m.meter.fuel,
            calls: m.meter.calls,
        });
        (run, spending)
    }
}

enum RunPurpose {
    Embedded(Embedded),
    Checked,
    Unchecked,
    Metered,
    Verification(VerificationCase),
    Rebuild(Arc<RebuildBudget>),
    ExampleBindings(Arc<ExampleBindings>, Option<Arc<Watchdog>>),
}

struct ExampleBindings {
    calls: ValidCalls,
    values: Mutex<Vec<Option<Value>>>,
    report_aborts: bool,
}

impl ExampleBindings {
    fn save(&self, values: Vec<Option<Value>>) {
        *self.values.lock().unwrap_or_else(|e| e.into_inner()) = values;
    }
}

/// Resolves the example's call bindings from already locked callees, without running the goal's body (R-CHK-17).
#[allow(clippy::too_many_arguments)]
pub fn run_example_bindings<E: WaveExecutor>(
    executor: &Arc<E>,
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
    calls: ValidCalls,
    watchdog: Option<Arc<Watchdog>>,
) -> Result<Vec<Option<Value>>, Diagnostic> {
    let state = Arc::new(ExampleBindings {
        calls,
        values: Mutex::default(),
        report_aborts: watchdog.is_some(),
    });
    let (run, _, _) = run_goal_with(
        executor,
        program,
        goal,
        source,
        registry,
        inputs,
        options,
        RunPurpose::ExampleBindings(Arc::clone(&state), watchdog),
    );
    if state.report_aborts {
        if let Some(diagnostic) = verification_abort(&run) {
            return Err(diagnostic);
        }
    } else if run.stopped_by.is_some() {
        return Ok(Vec::new());
    }
    Ok(std::mem::take(
        &mut *state.values.lock().unwrap_or_else(|e| e.into_inner()),
    ))
}

#[allow(clippy::too_many_arguments)]
fn run_goal_with<E: WaveExecutor>(
    executor: &Arc<E>,
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
    purpose: RunPurpose,
) -> (GoalRun, usize, Option<VerificationMeter>) {
    let name = program.goals.get(goal.0).map_or("", |g| g.name.as_str());
    let Ok(membership) = Membership::new(program, source) else {
        let kind = program.goals.get(goal.0).map_or(GoalKind::Leaf, |g| g.kind);
        return (GoalRun::unstarted(name, kind), 0, None);
    };
    let watchdog = match &purpose {
        RunPurpose::Embedded(call) => Arc::clone(&call.watchdog),
        RunPurpose::Verification(case) => Arc::clone(&case.watchdog),
        RunPurpose::ExampleBindings(_, Some(watchdog)) => Arc::clone(watchdog),
        _ => Arc::new(Watchdog::start(&options)),
    };
    let hold_meter = matches!(purpose, RunPurpose::Metered | RunPurpose::Verification(_));
    let embedded = matches!(purpose, RunPurpose::Embedded(_));
    let defer_root_output = matches!(purpose, RunPurpose::Metered);
    let unchecked = matches!(
        purpose,
        RunPurpose::Unchecked | RunPurpose::Metered | RunPurpose::Rebuild(_) | RunPurpose::Verification(_)
    )
    .then_some(goal);
    // D-337: narrow only the scheduler's private execution copy, after locked admission.
    // Membership, arguments, bodies and checks all read the same per-goal allowance.
    let mut execution = program.clone();
    if let RunPurpose::Embedded(call) = &purpose {
        for target in &mut execution.goals {
            target.budget.max_fuel = target.budget.max_fuel.min(call.limits.fuel);
            target.budget.max_memory = target.budget.max_memory.min(call.limits.memory);
        }
    }
    let (call_limit, observers) = match &purpose {
        RunPurpose::Embedded(call) => (call.calls.min(MAX_GOAL_CALLS), call.observers.clone()),
        _ => (MAX_GOAL_CALLS, Observers::new()),
    };
    let (rebuild_budget, verification, example_bindings) = match purpose {
        RunPurpose::Rebuild(budget) => (Some(budget), None, None),
        RunPurpose::Verification(case) => (None, Some(case), None),
        RunPurpose::ExampleBindings(state, _) => (None, None, Some((goal, state))),
        _ => (None, None, None),
    };
    let send_limit = options
        .live_send
        .as_ref()
        .map(|handler| handler.operation_limit())
        .or(options.preview_send_limit);
    let meter = RunMeter {
        call_limit,
        effect_limits: options.effect_limits,
        sends: send_limit
            .or_else(|| {
                (program.version().features().send && (hold_meter || example_bindings.is_some()))
                    .then_some(velme_builtins::send::MAX_OPS)
            })
            .map(|limit| (0, limit)),
        defer_root_output,
        fuel_limit: options.limits.0,
        output_limit: options.limits.1,
        host_budget: options.host_budget.clone(),
        test_fuel_clock: options.test_fuel_clock.clone(),
        watchdog: Some(Arc::clone(&watchdog)),
        ..RunMeter::default()
    };

    let shared = Arc::new(Shared {
        program: execution,
        source: source.to_owned(),
        registry: registry.clone(),
        origin: options.timing_clock.now(),
        timing_clock: options.timing_clock.clone(),
        executor: executor.clone(),
        watchdog,
        rebuild_budget,
        in_flight: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        unchecked,
        verification,
        observers,
        example_bindings,
        leaf: options.leaf.clone(),
        preview_send: options.preview_send_limit.is_some(),
        live_send: options.live_send.clone(),
        send_gate_closure: Mutex::new(None),
        next_send_encounter: AtomicUsize::new(0),
        preview_ended: AtomicBool::new(false),
        evidence: options.evidence.clone(),
        replaying: options.replaying,
        effects: Arc::clone(&options.effects),
        fetch_credentials: options.fetch_credentials.clone(),
        writes: options.writes.clone(),
        membership: Arc::new(membership),
        meter: Mutex::new(meter),
        host_budget: options.host_budget.clone(),
        events: Mutex::new(Vec::new()),
        record_policy: options.record_policy,
        keep_events: options.keep_events,
        record_events: options.record_events,
        record_suppression: Mutex::default(),
    });
    let Ok(mut run) = executor.run(
        options.jobs,
        invocation(Arc::clone(&shared), goal, inputs, true, Vec::new(), Vec::new()),
    ) else {
        let kind = program.goals.get(goal.0).map_or(GoalKind::Leaf, |g| g.kind);
        return (GoalRun::unstarted(name, kind), 0, None);
    };
    let mut meter = shared.meter.lock().unwrap_or_else(|e| e.into_inner());
    run.had_staged_files = !meter.staged_paths.is_empty();
    let span = program
        .goals
        .get(goal.0)
        .map_or_else(Span::default, |target| target.span);
    let stopped = || shared.timed_out();
    if shared.live_send.is_some() && run.outcome.is_err() {
        shared.close_send_gate(&[]);
    }
    let evaluated = run.outcome.is_ok() && meter.stopped_by.is_none() && !meter.finish_timed_out;
    if let Some(target) = program.goals.get(goal.0) {
        run.versions = velme_ir::Versions::select(program.version(), &target.effects);
    }
    {
        run.record_credentials = options
            .fetch_credentials
            .clone()
            .map(crate::run_record::RecordCredentials);
        run.record_suppression = *shared.record_suppression.lock().unwrap_or_else(|e| e.into_inner());
    }
    if evaluated
        && (options.record_events || shared.live_send.is_some())
        && let Ok(value) = &run.outcome
    {
        if options
            .fetch_credentials
            .as_ref()
            .is_some_and(|credentials| credentials.sensitive_value(value))
        {
            run.record_suppression = run.record_suppression.or(Some("precommit result"));
        } else {
            run.precommit_result = crate::run_record::ValueDigest::of(value);
        }
    }
    use crate::send::FailurePhase;
    let mut failure_phase = None;
    let mut send_admitted = false;
    if evaluated && let Some(handler) = &shared.live_send {
        match handler.admit(&run, &stopped) {
            Ok(admitted) => send_admitted = admitted,
            Err(failure) => {
                failure_phase = Some(FailurePhase::Consent);
                run.outcome = Err(Failed::new(&run.goal, vec![failure.diagnostic(&run.goal, span)]));
            }
        }
    }
    if shared.live_send.is_some() {
        run.local_publication = Some(crate::PublicationState::NotStarted);
    }
    if let Some(diagnostic) = shared
        .reports_verification_aborts()
        .then(|| verification_abort(&run))
        .flatten()
    {
        run.outcome = Err(Failed::new(&run.goal, vec![diagnostic]));
    } else if let Some(key) = meter.stopped_by.clone() {
        run.calls.clear();
        run.checks.clear();
        run.bindings.clear();
        run.outcome = Err(Failed::new(
            &run.goal,
            vec![run_limit_diagnostic(span, &key, send_limit)],
        ));
        run.stopped_by = Some(StoppedBy(key));
    } else if meter.finish_timed_out {
        if !run
            .outcome
            .as_ref()
            .is_err_and(|failed| failed.diagnostics.iter().any(is_verification_abort))
        {
            let diagnostic = Failure::from(Error::Interrupted).diagnostic(&run.goal, span);
            run.outcome = Err(Failed::new(&run.goal, vec![diagnostic]));
        }
    } else if let (Ok(_), Some(writes)) = (&run.outcome, &options.writes) {
        let span = program
            .goals
            .get(goal.0)
            .map_or_else(Span::default, |target| target.span);
        let show = |text: &str| redacted(options.fetch_credentials.as_deref(), text).into_owned();
        match run.staged_files() {
            Ok(files) if options.commit_writes => {
                let publication = writes.publish(&files, &run.goal, span, shared.live_send.is_some(), &stopped);
                if let Some(state) = publication.state {
                    run.local_publication = Some(state);
                }
                run.saved = publication.saved;
                if let Some((diagnostic, display)) = publication.failed {
                    run.commit_failed = true;
                    run.outcome = Err(Failed {
                        commit_display: display,
                        ..Failed::new(&run.goal, vec![diagnostic])
                    });
                }
            }
            Ok(_) => {}
            Err(conflict) => {
                if shared.live_send.is_some() {
                    run.commit_failed = true;
                }
                let failed = Failed::new(&run.goal, vec![conflict.diagnostic(span, &str::to_owned)]);
                let failed = Failed {
                    commit_display: options
                        .fetch_credentials
                        .as_ref()
                        .map(|_| conflict.diagnostic(span, &show)),
                    ..failed
                };
                run.outcome = Err(failed);
            }
        }
    }
    if run.outcome.is_ok() && run.local_publication == Some(crate::PublicationState::NotStarted) {
        run.local_publication = Some(crate::PublicationState::Committed);
    }
    if run.outcome.is_ok()
        && send_admitted
        && let Some(handler) = &shared.live_send
        && let Err(failure) = handler.dispatch(crate::send::Stop {
            check: &stopped,
            deadline: shared.watchdog.deadline(),
        })
    {
        failure_phase = Some(FailurePhase::Dispatch);
        run.outcome = Err(Failed::new(&run.goal, vec![failure.diagnostic(&run.goal, span)]));
    }
    if program
        .goals
        .get(goal.0)
        .is_some_and(|target| target.effects.iter().any(|e| e == "random"))
    {
        run.run_seed = options.run_seed;
    }
    if program
        .goals
        .get(goal.0)
        .is_some_and(|target| target.effects.iter().any(|e| e == "clock"))
    {
        run.now_ms = options.now_ms;
    }
    let mut events = std::mem::take(&mut *shared.events.lock().unwrap_or_else(|e| e.into_inner()));
    events.sort_by(|a, b| crate::events::event_order(a, b));
    run.record_events = events;
    run.transitive_send = crate::transitive_effects(program, goal).contains(velme_builtins::send::CAPABILITY);
    if let Some(handler) = &shared.live_send {
        let (approval, dispatch) = handler.dispatch_facts();
        run.send_execution = Some(crate::send::SendExecution {
            approval,
            dispatch,
            suppress_record: handler.suppress_record(),
            failure_phase: run.outcome.as_ref().err().map(|failure| {
                failure_phase.unwrap_or(if run.commit_failed {
                    FailurePhase::LocalCommit
                } else if failure.immediate_dispatch_failed {
                    FailurePhase::ImmediateDispatch
                } else {
                    FailurePhase::Evaluation
                })
            }),
            gate_closure: shared
                .send_gate_closure
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        });
    }
    if let Some(log) = &shared.evidence
        && (meter.stopped_by.is_some()
            || meter.finish_timed_out
            || run
                .outcome
                .as_ref()
                .is_err_and(|failure| failure.diagnostics.iter().any(|d| d.code == Code::Timeout)))
    {
        log.stopped();
    }
    let meter = (hold_meter || embedded).then(|| VerificationMeter {
        evidence: shared.evidence.clone(),
        meter: std::mem::take(&mut *meter),
        goal: run.goal.clone(),
        span,
    });
    (run, shared.peak.load(Ordering::SeqCst), meter)
}

fn run_limit_diagnostic(span: Span, key: &str, preview_send_limit: Option<u64>) -> Diagnostic {
    let diagnostic = Diagnostic::new(
        Code::RunLimitExceeded,
        span,
        "This run went past a whole-run limit and was stopped.",
    );
    if key == "send_max_ops" {
        if let Some(limit) = preview_send_limit {
            return diagnostic.with_help(format!("The approved send_max_ops limit is {limit}."));
        }
        return diagnostic.with_help(format!(
            "Verification allows up to {} outbound operations per case.",
            velme_builtins::send::MAX_OPS
        ));
    }
    let calls = grouped(MAX_GOAL_CALLS);
    let fuel = if MAX_RUN_FUEL.is_multiple_of(1_000_000_000) {
        format!("{} × 10⁹", MAX_RUN_FUEL / 1_000_000_000)
    } else {
        grouped(MAX_RUN_FUEL)
    };
    let output = if MAX_RUN_OUTPUT_BYTES.is_multiple_of(velme_builtins::limits::MIB) {
        format!("{} MiB", MAX_RUN_OUTPUT_BYTES / velme_builtins::limits::MIB)
    } else {
        format!("{} bytes", grouped(MAX_RUN_OUTPUT_BYTES))
    };
    diagnostic.with_help(format!("The limits are `max_goal_calls` = {calls} invocations, `max_run_fuel` = {fuel} steps, `max_run_output_bytes` = {output} of results, and the project's `read_max_ops`, `fetch_max_ops`, `write_max_files` and `write_max_bytes`, or a goal's `budget calls=`; the four run counters can be raised in `[effects.limits]` up to their ceilings, and a goal's `budget calls=` up to the system cap."))
}

/// Aborts in any binding from the same wave take precedence over the first failure or a whole-run limit.
fn verification_abort(run: &GoalRun) -> Option<Diagnostic> {
    if !run.staged.is_empty() || !run.saved.is_empty() {
        return Some(Diagnostic::internal_error());
    }
    run.outcome
        .as_ref()
        .err()
        .into_iter()
        .flat_map(Failed::diagnostics)
        .filter(is_verification_abort)
        .chain(
            run.calls
                .iter()
                .filter_map(|call| call.run.as_ref())
                .filter_map(verification_abort),
        )
        .min_by_key(|diagnostic| diagnostic.code != Code::InternalError)
}

fn is_verification_abort(diagnostic: &Diagnostic) -> bool {
    matches!(diagnostic.code, Code::InternalError | Code::Timeout)
}

/// The files `run` and the invocations under it staged, in staging order: invocations in invocation-path order (source
/// order of bindings, `for` index ascending, depth-first, each before its calls), then each output's type-order walk
/// (`runtime/30` R-RUN-33).
fn staging_order(run: &GoalRun, files: &mut Vec<(String, Arc<str>)>) {
    files.extend(run.staged.iter().cloned());
    for call in &run.calls {
        if let Some(child) = &call.run {
            staging_order(child, files);
        }
    }
}

/// `files` in staging order without duplicates (`runtime/30` R-RUN-33): one path staged again with the same text is
/// kept once, at its first place; one path staged with different texts, or two spellings of a path equal under
/// [`fold`], is `VL0612` (D-201), so the outcome is the same whether or not the file system ignores case.
pub fn deduplicate(files: Vec<(String, Arc<str>)>) -> Result<Vec<(String, Arc<str>)>, StagingConflict> {
    let mut seen: std::collections::HashMap<String, (String, Arc<str>)> =
        std::collections::HashMap::with_capacity(files.len());
    let mut kept: Vec<(String, Arc<str>)> = Vec::with_capacity(files.len());
    for (path, text) in files {
        match seen.entry(fold(&path)) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert((path.clone(), Arc::clone(&text)));
                kept.push((path, text));
            }
            std::collections::hash_map::Entry::Occupied(slot) => {
                let (first, first_text) = slot.get();
                if *first != path || *first_text != text {
                    return Err(StagingConflict {
                        other_spelling: (*first != path).then(|| first.clone()),
                        path,
                    });
                }
            }
        }
    }
    Ok(kept)
}

#[derive(Debug)]
/// Two invocations staged different contents for the same path.
pub struct StagingConflict {
    other_spelling: Option<String>,
    path: String,
}

impl StagingConflict {
    /// Reports the staging conflict using the host’s path renderer.
    pub fn diagnostic(&self, span: Span, show: &dyn Fn(&str) -> String) -> Diagnostic {
        let path = show(&self.path);
        match &self.other_spelling {
            Some(first) => Diagnostic::new(
                Code::WriteConflict,
                span,
                format!("`{}` and `{path}` were both saved, so nothing was saved.", show(first)),
            )
            .with_note("the two spellings name one file on a file system that ignores case, so neither can be saved"),
            None => Diagnostic::new(
                Code::WriteConflict,
                span,
                format!("Different texts were saved to `{path}`, so nothing was saved."),
            ),
        }
    }
}

/// The diagnostic of a failed commit of the run of `goal`, declared at `span`, and the files saved before it failed
/// (`runtime/30` R-RUN-34).
struct Metered<E> {
    shared: Arc<Shared<E>>,
    /// This invocation's events, taken when its body ends.
    sink: Arc<Mutex<Vec<Arc<EffectEvent>>>>,
}

impl<E> std::fmt::Debug for Metered<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Metered")
    }
}

impl<E: WaveExecutor> velme_builtins::effect::EffectHandler for Metered<E> {
    /// The caller's stop is ignored: the run's own stop is the one that counts here.
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
        _stopped: &velme_builtins::effect::StopCheck<'_>,
    ) -> velme_builtins::effect::EffectOutcome {
        match self.reserve(operation) {
            Ok(()) => self.perform_reserved(path, ordinal, operation, args),
            Err(error) => crate::events::failed(error),
        }
    }

    fn perform_send(
        &self,
        call: velme_builtins::send::Call<'_>,
        _stopped: &velme_builtins::effect::StopCheck<'_>,
        charge: &mut dyn FnMut(u64) -> Result<(), Failure>,
    ) -> Result<Value, Failure> {
        self.reserve(call.operation)?;
        let body_limit = self
            .shared
            .live_send
            .as_ref()
            .map(|host| host.body_limit())
            .or_else(|| self.shared.effects.send_body_limit());
        let args = call.validate(body_limit, charge)?;
        let shared = &self.shared;
        if let Some(handler) = &shared.live_send {
            let answer = handler.perform(
                crate::send::Invocation {
                    path: call.path,
                    ordinal: call.ordinal,
                    operation: call.operation,
                    args: &args,
                    gate_closed: shared
                        .send_gate_closure
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .is_some_and(|closure| !closure.synthetic_stop),
                },
                crate::send::Stop {
                    check: &|| shared.timed_out(),
                    deadline: shared.watchdog.deadline(),
                },
            );
            if let Some(log) = &shared.evidence {
                let mode = if shared.replaying { "replayed" } else { "live" };
                log.effect(call.operation, mode);
                if let Some(send) = &answer.prepared {
                    log.grant("send", &send.label, mode);
                }
            }
            if answer.prepared.is_some() {
                shared.next_send_encounter.fetch_add(1, Ordering::Relaxed);
            }
            if answer.result.is_err() {
                shared.close_send_gate(call.path);
            }
            let event = Arc::new(EffectEvent::from_send(
                call.path,
                call.ordinal,
                call.operation,
                answer.prepared,
                &answer.result,
                answer.refusal,
            ));
            shared
                .events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(Arc::clone(&event));
            if shared.keep_events {
                self.sink.lock().unwrap_or_else(|e| e.into_inner()).push(event);
            }
            return answer.result;
        }
        self.perform_reserved(call.path, call.ordinal, call.operation, &args)
            .result
    }
}

impl<E: WaveExecutor> Metered<E> {
    fn reserve(&self, operation: &str) -> Result<(), Error> {
        let shared = &self.shared;
        // A run out of time performs, and counts, no further operation (R-RUN-24, R-RUN-31).
        if shared.timed_out() {
            return Err(Error::Interrupted);
        }
        if shared.meter.lock().unwrap_or_else(|e| e.into_inner()).effect(operation) {
            Ok(())
        } else if shared.timed_out() {
            Err(Error::Interrupted)
        } else {
            Err(Error::RunStopped)
        }
    }

    fn perform_reserved(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
    ) -> velme_builtins::effect::EffectOutcome {
        let shared = &self.shared;
        // Only a fetch stops the watchdog's clock while it waits, bounded by `fetch_max_wait` (R-RUN-24, R-RUN-32).
        let _waiting = (shared.verification.is_none() && matches!(operation, "fetch" | "fetch_text"))
            .then(|| shared.watchdog.waiting());
        #[cfg(test)]
        tests::OPERATIONS.with(|n| n.set(n.get() + 1));
        let mut answer = shared.effects.perform_with_stop(path, ordinal, operation, args, &|| {
            shared
                .meter
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .stopped_by
                .is_some()
                || shared.timed_out()
        });
        if shared.preview_send
            && matches!(&answer.result, Err(failure) if matches!(failure.error, Error::PreviewImmediate))
        {
            shared.preview_ended.store(true, Ordering::Relaxed);
        }
        if shared.verification.is_some() && (answer.proxied || answer.retries != 0) {
            return crate::events::internal();
        }
        // A `RunStopped` answer is not the operation's: the run stopped, so there is nothing to show or replay.
        let stopped = matches!(&answer.result, Err(failure) if matches!(failure.error, Error::RunStopped));
        // Stopped by the watchdog rather than a run counter: a timeout (VL0603), as the interpreter reports it.
        if stopped
            && shared
                .meter
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .stopped_by
                .is_none()
            && shared.timed_out()
        {
            answer.result = Err(Error::Interrupted.into());
        }
        if !stopped && (shared.keep_events || shared.record_events) {
            if shared.record_policy.of_op(operation).is_some()
                && let Some(credentials) = &shared.fetch_credentials
            {
                let sensitive = |value| credentials.sensitive_value(value);
                let field = if args.iter().any(sensitive) {
                    Some("effect operands")
                } else if answer.result.as_ref().is_ok_and(sensitive) {
                    Some("effect result")
                } else {
                    None
                };
                if let Some(field) = field {
                    if shared.record_events {
                        let mut suppression = shared.record_suppression.lock().unwrap_or_else(|e| e.into_inner());
                        *suppression = Some(suppression.map_or(field, |earlier| earlier.min(field)));
                    }
                    return answer;
                }
            }
            match EffectEvent::from_answer(path, ordinal, operation, args, &answer, shared.record_policy) {
                Ok(Some(event)) => {
                    let event = Arc::new(event);
                    if shared.keep_events {
                        self.sink
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(Arc::clone(&event));
                    }
                    if shared.record_events {
                        shared.events.lock().unwrap_or_else(|e| e.into_inner()).push(event);
                    }
                }
                Ok(None) => {}
                // An event that can't be made is a bug of ours, not an answer to show or replay (VL0607).
                Err(_) => return crate::events::internal(),
            }
        }
        answer
    }
}

/// The `OutputFile`s in `value`, in type order (`runtime/30` R-RUN-33): record fields in declaration order, list items
/// in order. A user record can't take the prelude's name (`VL0203`), so the name finds them.
fn output_files(value: &Value, files: &mut Vec<(Arc<str>, Arc<str>)>) {
    match value {
        Value::Record(record) if record.name == "OutputFile" => {
            if let (Some(Value::Text(path)), Some(Value::Text(text))) = (record.get("path"), record.get("text")) {
                files.push((Arc::clone(path), Arc::clone(text)));
            }
        }
        Value::Record(record) => record.fields.iter().for_each(|(_, field)| output_files(field, files)),
        Value::List(items) => items.iter().for_each(|item| output_files(item, files)),
        Value::Number(_)
        | Value::Text(_)
        | Value::Date(_)
        | Value::Boolean(_)
        | Value::Nothing
        | Value::Map(_)
        | Value::Entry(_) => {}
    }
}

/// Render a limit in human-readable groups without rounding it.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut result = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            result.push(' ');
        }
        result.push(digit);
    }
    result
}

impl<E> Shared<E> {
    fn elapsed(&self) -> Duration {
        self.timing_clock.now().saturating_sub(self.origin)
    }

    fn close_send_gate(&self, path: &[InvocationStep]) {
        if let Some(handler) = &self.live_send {
            self.send_gate_closure
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(|| crate::send::GateClosure {
                    path: path.to_vec(),
                    next_encounter_index: self.next_send_encounter.load(Ordering::Relaxed),
                    synthetic_stop: handler.replay_missing_stop(),
                });
        }
    }

    fn candidate(&self, goal: GoalId) -> Option<&ValidIr> {
        self.verification
            .as_ref()
            .filter(|_| self.unchecked == Some(goal))?
            .candidate
            .as_deref()
    }

    fn observer(&self, goal: GoalId) -> Option<&Arc<dyn ObservedBody>> {
        match &self.verification {
            Some(case) => case.observer.as_ref().filter(|_| self.unchecked == Some(goal)),
            None => self.observers.get(&goal),
        }
    }

    fn ir(&self, goal: GoalId) -> Option<&ValidIr> {
        self.candidate(goal)
            .or_else(|| self.observer(goal).map(|observer| observer.ir()))
            .or_else(|| self.registry.get(goal).map(|locked| &locked.ir))
    }

    fn example_bindings_for(&self, goal: GoalId) -> Option<&ExampleBindings> {
        self.example_bindings
            .as_ref()
            .filter(|(id, _)| *id == goal)
            .map(|(_, state)| state.as_ref())
    }

    fn reports_verification_aborts(&self) -> bool {
        self.verification.is_some()
            || self
                .example_bindings
                .as_ref()
                .is_some_and(|(_, state)| state.report_aborts)
    }

    /// Whether the watchdog or rebuild allowance has stopped the run (R-RUN-24, R-CLI-35).
    fn timed_out(&self) -> bool {
        self.watchdog.timed_out() || self.rebuild_budget.as_ref().is_some_and(|budget| budget.stopped())
    }
}

/// The watchdog as the interpreter sees it: asked every so often, it says whether the run is out of time.
fn watchdog<E>(shared: &Shared<E>) -> Interrupt {
    let interrupt = match &shared.rebuild_budget {
        Some(budget) => budget.interrupt(&shared.watchdog),
        None => shared.watchdog.interrupt(),
    };
    match &shared.host_budget {
        Some(host) => interrupt.with_host_budget(Arc::clone(host)),
        None => interrupt,
    }
}

/// `run`, which started at `started`, ending now with `failed`.
fn fail<E>(shared: &Shared<E>, mut run: GoalRun, started: Duration, failed: Failed) -> GoalRun {
    run.outcome = Err(failed);
    run.timing = Timing {
        start: started,
        end: shared.elapsed(),
    };
    run
}

/// A placeholder for the run meter's stop. `run_goal_with` reports the limit after collecting genuine failures.
fn limited(goal: &str, span: Span) -> Failed {
    let diagnostic = Failure::from(Error::RunStopped).diagnostic(goal, span);
    Failed::new(goal, vec![diagnostic])
}

/// `run`, its goal declared at `span` and started at `started`, stopped by the watchdog before it finished.
fn stop_timed_out<E>(shared: &Shared<E>, run: GoalRun, span: Span, started: Duration) -> GoalRun {
    let diagnostic = Failure::from(Error::Interrupted).diagnostic(&run.goal, span);
    let failed = Failed::new(&run.goal, vec![diagnostic]);
    fail(shared, run, started, failed)
}

/// Why the requested goal's input `param` was refused at its entry: `VL0902` for the caller's JSON, and a bug of
/// ours (`VL0607`) for an example or generated input that verification runs, which is a member by construction; a
/// budget failure keeps its code either way (R-RUN-28).
fn entry_refusal<E>(shared: &Shared<E>, target: &Goal, param: usize, refused: &Refused) -> Diagnostic {
    match refused {
        Refused::Outside(outside) if shared.unchecked.is_some() => generated_outside(outside),
        _ => refused.input_diagnostic(target, param),
    }
}

/// `VL0607` for an input that verification generated or took from an example, which is a member by construction, yet
/// the walk found `outside` its domain: the generator and the walk disagree (R-RUN-28).
pub fn generated_outside(outside: &Outside) -> Diagnostic {
    Diagnostic::internal_error().with_note(format!(
        "an input verification ran, `{}`, is outside `{}`: {}",
        outside.path, outside.domain, outside.reason
    ))
}

/// One invocation, boxed because a goal's calls are invocations too; `entry` for the requested goal's, whose inputs
/// are walked for membership (`runtime/30` R-RUN-28), a call's arguments being typed already.
fn invocation<E: WaveExecutor>(
    shared: Arc<Shared<E>>,
    goal: GoalId,
    inputs: Vec<Value>,
    entry: bool,
    subtrees: Vec<Arc<Subtree>>,
    path: Vec<InvocationStep>,
) -> Pin<Box<dyn Future<Output = GoalRun> + Send>> {
    Box::pin(invocation_task(shared, goal, inputs, entry, subtrees, path))
}

async fn invocation_task<E: WaveExecutor>(
    shared: Arc<Shared<E>>,
    goal: GoalId,
    inputs: Vec<Value>,
    entry: bool,
    mut subtrees: Vec<Arc<Subtree>>,
    path: Vec<InvocationStep>,
) -> GoalRun {
    let Some(target) = shared.program.goals.get(goal.0) else {
        return GoalRun::unstarted("", GoalKind::Leaf);
    };
    if shared.rebuild_budget.as_ref().is_some_and(|budget| budget.stopped()) {
        return GoalRun::unstarted(&target.name, target.kind);
    }
    if target.budget.max_goal_calls < MAX_GOAL_CALLS {
        subtrees.push(Arc::new(Subtree {
            calls: AtomicU64::new(0),
            limit: target.budget.max_goal_calls,
            key: format!("calls:{}", target.name),
        }));
    }
    let started = shared.meter.lock().unwrap_or_else(|e| e.into_inner()).start(&subtrees);
    // A start refused once the watchdog has fired is uncounted, and the call ends as the timeout `invoke` reports
    // before any work, VL0603 (D-207); one refused by a stop never runs.
    if !started && !shared.timed_out() {
        return GoalRun {
            outcome: Err(limited(&target.name, target.span)),
            ..GoalRun::unstarted(&target.name, target.kind)
        };
    }
    shared.executor.before_invocation(&target.name, &inputs).await;
    let run = invoke(Arc::clone(&shared), goal, inputs, entry, subtrees, path).await;
    let output_bytes = run.outcome.as_ref().ok().and_then(crate::trace::value_size);
    let mut meter = shared.meter.lock().unwrap_or_else(|e| e.into_inner());
    if entry && meter.defer_root_output {
        meter.finish(&run, None);
        meter.pending_root_output = output_bytes;
    } else {
        meter.finish(&run, output_bytes);
    }
    run
}

async fn invoke<E: WaveExecutor>(
    shared: Arc<Shared<E>>,
    goal: GoalId,
    inputs: Vec<Value>,
    entry: bool,
    subtrees: Vec<Arc<Subtree>>,
    path: Vec<InvocationStep>,
) -> GoalRun {
    let started = shared.elapsed();
    let Some(target) = shared.program.goals.get(goal.0) else {
        return GoalRun::unstarted("", GoalKind::Leaf);
    };
    let name = target.name.as_str();
    let mut run = GoalRun {
        inputs: target
            .params
            .iter()
            .map(|param| param.name.clone())
            .zip(inputs.iter().cloned())
            .collect(),
        artifact: shared
            .candidate(goal)
            .is_none()
            .then(|| shared.registry.get(goal))
            .flatten()
            .map(|locked| locked.artifact),
        calls: target
            .bindings
            .iter()
            .map(|binding| CallRun {
                binding: Arc::from(binding.name.as_str()),
                callee: shared
                    .program
                    .goals
                    .get(binding.callee.0)
                    .map_or_else(Arc::default, |g| Arc::from(g.name.as_str())),
                wave: binding.wave,
                index: None,
                args: Vec::new(),
                run: None,
            })
            .collect(),
        ..GoalRun::unstarted(name, target.kind)
    };
    let example_bindings = shared.example_bindings_for(goal);
    if example_bindings.is_none() && shared.ir(goal).is_none() {
        if shared.example_bindings.is_some() && shared.reports_verification_aborts() {
            // Source preflight uses a partial registry. An unavailable callee leaves its binding unbound.
            let missing = Diagnostic::new(
                Code::LockStale,
                target.span,
                "The callee has no current locked artifact.",
            );
            run.outcome = Err(Failed::new(name, vec![missing]));
        }
        return run;
    }
    // One slot per name the calls make, which arguments, conditions and the body read: a conditional block's names
    // are filled by its taken arm, or are `nothing` when no arm runs (R-RUN-29).
    let names: Vec<&str> = target.names().map(|(_, b)| b.name.as_str()).collect();
    let slot = |name: &str| names.iter().position(|n| *n == name);
    let slots: Vec<Option<usize>> = target.bindings.iter().map(|b| slot(&b.name)).collect();
    let mut values: Vec<Option<Value>> = vec![None; names.len()];
    // Where each binding's records are in `run.calls`, as (first, count): one until its arm is not taken (none) or
    // its `for` list is known (one per item).
    let mut records: Vec<(usize, usize)> = (0..target.bindings.len()).map(|i| (i, 1)).collect();
    // The outputs of each `for` binding's calls so far, by item (R-RUN-30).
    let mut items: Vec<Option<Vec<Option<Value>>>> = vec![None; target.bindings.len()];
    let limits = limits(target);
    // What this invocation has spent on its input walk and its calls' arguments, which its body spends after (R-RUN-17,
    // R-RUN-27).
    let mut spent = Spent::default();
    if entry {
        let walked = {
            let shared = Arc::clone(&shared);
            let (inputs, interrupt) = (inputs.clone(), watchdog(&shared));
            let executor = Arc::clone(&shared.executor);
            executor
                .blocking(move || {
                    let Some(target) = shared.program.goals.get(goal.0) else {
                        return (Err(Diagnostic::internal_error()), Spent::default());
                    };
                    let budget = Budget::new(limits).watched(Some(interrupt));
                    let (walked, spent) = shared.membership.inputs(target, &inputs, budget);
                    let walked = walked.map_err(|(param, refused)| entry_refusal(&shared, target, param, &refused));
                    (walked, spent)
                })
                .await
        };
        let Some((walked, total)) = walked else {
            return run;
        };
        spent = total;
        (run.fuel, run.memory) = (spent.fuel, spent.memory);
        if let Err(diagnostic) = walked {
            return fail(&shared, run, started, Failed::new(name, vec![diagnostic]));
        }
    }
    let mut omission: Option<Failed> = None;
    for wave in waves(target) {
        // The arms taken in this wave, whose later sub-waves run after its first (R-RUN-29).
        let mut arms: Vec<(usize, usize)> = Vec::new();
        // The calls of the wave that failed, by binding and item, and the lines left `skipped` because they use one,
        // directly or not: the other lines of the wave still run to completion (R-RUN-09, D-192).
        let mut failures: Vec<(At, Failed)> = Vec::new();
        let mut blocked: Vec<usize> = Vec::new();
        let mut work = wave;
        for step in 1.. {
            if shared.timed_out() {
                return stop_timed_out(&shared, run, target.span, started);
            }
            // Arguments and conditions are evaluated first, on the parent's budget. A regular wave starts only if
            // all of it can; preflight keeps the calls whose arguments could be opened.
            let Some(opened) = open(
                &shared,
                goal,
                limits,
                spent,
                &inputs,
                &values,
                (
                    work,
                    omission.is_some() || failures.iter().any(|(_, failed)| failed.is_send_omission()),
                ),
            )
            .await
            else {
                return run;
            };
            // Spent whether everything evaluated or not: a failure's figures are what it spent before stopping.
            spent = opened.spent;
            (run.fuel, run.memory) = (spent.fuel, spent.memory);
            for gate in opened.gates {
                let Some(block) = target.gates.get(gate.block) else {
                    return run;
                };
                // After a condition's value error every line of the block stays, `skipped`.
                if gate.conds.last().is_some_and(|(_, value)| value.is_some()) {
                    let arm_of = |i: usize| target.bindings.get(i).and_then(|b| b.arm).map(|a| a.arm);
                    let dropped: Vec<usize> = lines(target, gate.block).filter(|&i| arm_of(i) != gate.taken).collect();
                    if !dropped.is_empty()
                        && !rebuild(&mut run, &mut records, shared.host_budget.as_deref(), |i| {
                            dropped.contains(&i).then_some(0)
                        })
                    {
                        return run;
                    }
                    match gate.taken {
                        Some(arm) => arms.push((gate.block, arm)),
                        None => {
                            for (name, _) in &block.names {
                                if let Some(value) = slot(name).and_then(|k| values.get_mut(k)) {
                                    *value = Some(Value::Nothing);
                                }
                            }
                        }
                    }
                }
                let at = run.gates.partition_point(|g| g.block < gate.block);
                run.gates.insert(at, gate);
            }
            if let Some(diagnostic) = opened.failed
                && (example_bindings.is_none()
                    || shared.reports_verification_aborts() && is_verification_abort(&diagnostic))
            {
                // The parent's own failure; a call of the wave that failed before it is a note.
                let mut failed = Failed::new(name, vec![diagnostic]);
                for (_, other) in failures {
                    if other.is_send_omission() {
                        continue;
                    }
                    failed
                        .notes
                        .extend(other.into_notes(name, shared.fetch_credentials.as_deref()));
                }
                return fail(&shared, run, started, failed);
            }
            // The arguments already have a reservation. Admit the whole wave before cloning
            // paths, allocating futures or expanding a single loop record (D-295).
            let ordered = shared.preview_send || shared.live_send.is_some();
            let loops = opened.loops;
            if let Some(host) = &shared.host_budget {
                let bytes = wave_bytes(&shared, host, target, &opened.starts, &path, subtrees.len(), ordered);
                if !host.reserve(bytes.map_or(u64::MAX, |n| n as u64)) {
                    return run;
                }
            }
            if !loops.is_empty()
                && !rebuild(&mut run, &mut records, shared.host_budget.as_deref(), |i| {
                    loops.iter().find(|&&(j, _)| j == i).map(|&(_, n)| n)
                })
            {
                return run;
            }
            for &(i, n) in &loops {
                if let Some(slot) = items.get_mut(i) {
                    *slot = Some(vec![None; n]);
                }
            }
            let mut calls: Vec<AdmittedCall> = Vec::with_capacity(opened.starts.len());
            let ordered_count = if ordered { opened.starts.len() } else { 0 };
            let mut ordered_calls = Vec::with_capacity(ordered_count);
            let mut paths = Vec::with_capacity(ordered_count);
            for (i, index, args) in opened.starts {
                let Some(binding) = target.bindings.get(i) else {
                    return run;
                };
                if !ordered && let Some(call) = record(&records, i, index).and_then(|r| run.calls.get_mut(r)) {
                    call.args.clone_from(&args);
                }
                let mut child_path = Vec::with_capacity(path.len() + 1 + usize::from(index.is_some()));
                child_path.extend_from_slice(&path);
                child_path.push(InvocationStep::Binding(binding.name.clone()));
                if let Some(index) = index {
                    child_path.push(InvocationStep::Index(index));
                }
                if ordered {
                    ordered_calls.push(((i, index), args.clone()));
                    paths.push(((i, index), child_path.clone()));
                }
                calls.push((
                    (i, index),
                    invocation(
                        Arc::clone(&shared),
                        binding.callee,
                        args,
                        false,
                        subtrees.clone(),
                        child_path,
                    ),
                ));
            }
            let stop_after = ordered.then(|| {
                let shared = Arc::clone(&shared);
                paths.sort_unstable_by_key(|(position, _)| *position);
                ordered_calls.sort_unstable_by_key(|(position, _)| *position);
                Box::new(move |position, child: &GoalRun| {
                    if child.outcome.is_err()
                        && let Ok(i) = paths.binary_search_by_key(&position, |(key, _)| *key)
                        && let Some((_, child_path)) = paths.get(i)
                    {
                        shared.close_send_gate(child_path);
                    }
                    shared.preview_ended.load(Ordering::Relaxed)
                        || shared
                            .meter
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .stopped_by
                            .is_some()
                }) as _
            });
            // D-9: a sibling's local failure does not change the admitted batch.
            let outcomes = shared.executor.execute(Wave { calls, stop_after }).await;
            let mut done = outcomes.completed;
            for &((i, index), _) in &done {
                if let Ok(k) = ordered_calls.binary_search_by_key(&(i, index), |(key, _)| *key)
                    && let Some((_, args)) = ordered_calls.get_mut(k)
                    && let Some(call) = record(&records, i, index).and_then(|r| run.calls.get_mut(r))
                {
                    call.args = std::mem::take(args);
                }
            }
            let lost = outcomes.lost;
            done.sort_unstable_by_key(|(position, _)| *position);
            let preview_ended = shared.preview_ended.load(Ordering::Relaxed);
            // P4d2 review F1: a stopped wave must not assemble or open any later work.
            if shared
                .meter
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .stopped_by
                .is_some()
            {
                if let Some(state) = example_bindings {
                    // Only use bindings resolved before this wave, whose calls raced for the remaining budget.
                    state.save(values);
                }
                if shared.reports_verification_aborts() {
                    let abort = if lost {
                        Some(Diagnostic::internal_error())
                    } else {
                        done.iter()
                            .filter_map(|(_, child)| verification_abort(child))
                            .min_by_key(|diagnostic| diagnostic.code != Code::InternalError)
                    };
                    if let Some(diagnostic) = abort {
                        return fail(&shared, run, started, Failed::new(name, vec![diagnostic]));
                    }
                }
                return fail(&shared, run, started, limited(name, target.span));
            }
            for ((i, index), child) in done {
                let record = record(&records, i, index).and_then(|r| run.calls.get_mut(r));
                // A plain call's output is its name's value; a `for` call's is its item's place in the list.
                let value = match index {
                    Some(k) => items.get_mut(i).and_then(Option::as_mut).and_then(|v| v.get_mut(k)),
                    None => slots.get(i).copied().flatten().and_then(|k| values.get_mut(k)),
                };
                match (&child.outcome, value, record) {
                    (Ok(out), Some(value), Some(call)) => {
                        *value = Some(out.clone());
                        call.run = Some(child);
                    }
                    (Err(failed), _, Some(call)) => {
                        failures.push(((i, index), failed.clone()));
                        if !blocked.contains(&i) {
                            blocked.push(i);
                        }
                        call.run = Some(child);
                    }
                    _ => return run,
                }
            }
            if lost {
                return run;
            }
            if preview_ended {
                let failed = first_failure(name, failures, None, true, shared.fetch_credentials.as_deref())
                    .unwrap_or_else(|| Failed::internal(name));
                return fail(&shared, run, started, failed);
            }
            // Each `for` binding of this (sub-)wave whose calls all succeeded becomes the list of their outputs, in
            // list order, assembled on the parent's budget (R-RUN-30); a failed one stays unmade.
            for &(i, _) in &loops {
                if blocked.contains(&i) {
                    continue;
                }
                let (Some(binding), Some(Some(outputs))) = (target.bindings.get(i), items.get_mut(i).map(Option::take))
                else {
                    return run;
                };
                let Some(outputs) = outputs.into_iter().collect::<Option<Vec<Value>>>() else {
                    return run;
                };
                let optional = shared
                    .program
                    .goals
                    .get(binding.callee.0)
                    .is_some_and(|g| matches!(g.output, velme_sema::hir::Type::Optional(_)));
                let budget = Budget::new(limits).after(spent).watched(Some(watchdog(&shared)));
                let (list, total) = velme_interp::assemble(outputs, optional, budget);
                spent = total;
                (run.fuel, run.memory) = (spent.fuel, spent.memory);
                match (list, slots.get(i).copied().flatten().and_then(|k| values.get_mut(k))) {
                    (Ok(list), Some(value)) => *value = Some(list),
                    // Out of fuel or memory: the parent's own failure, ranked at the binding's source position among
                    // the wave's failed calls (R-RUN-09, R-RUN-30, D-194); the others are its notes.
                    (Err(failure), _) => {
                        let own = (i, failure.diagnostic(name, binding.span));
                        let failed =
                            first_failure(name, failures, Some(own), false, shared.fetch_credentials.as_deref())
                                .unwrap_or_else(|| Failed::internal(name));
                        return fail(&shared, run, started, failed);
                    }
                    (Ok(_), None) => return run,
                }
            }
            // The taken arms' next sub-wave, in source order, in lockstep across the wave's blocks (R-RUN-29, D-192):
            // without the lines that use a failed or skipped one, which stay `skipped`.
            work = Vec::new();
            for &(gate, arm) in &arms {
                for i in steps(target, gate, arm).into_iter().nth(step).unwrap_or_default() {
                    if example_bindings.is_none()
                        && target
                            .bindings
                            .get(i)
                            .is_some_and(|binding| used(binding.exprs()).iter().any(|u| blocked.contains(u)))
                    {
                        blocked.push(i);
                    } else {
                        work.push(Unit::Call(i));
                    }
                }
            }
            if work.is_empty() {
                break;
            }
        }
        if example_bindings.is_none()
            && let Some(failed) = first_failure(name, failures, None, false, shared.fetch_credentials.as_deref())
        {
            if !failed.is_send_omission() {
                return fail(&shared, run, started, failed);
            }
            omission.get_or_insert(failed);
        }
    }
    if let Some(mut failed) = omission {
        let Some(ir) = shared.ir(goal) else {
            return fail(&shared, run, started, Failed::internal(name));
        };
        let handler = Metered {
            shared: Arc::clone(&shared),
            sink: Arc::default(),
        };
        let (result, spent) = velme_interp::run_with_partial_bindings(
            ir,
            inputs.clone(),
            values.iter().cloned(),
            Budget::new(limits).after(spent).watched(Some(watchdog(&shared))),
            &handler,
            &path,
        );
        (run.fuel, run.memory) = (spent.fuel, spent.memory);
        let result = match result {
            Ok(result) => Some(result),
            Err(failure) if matches!(failure.error, Error::UnboundLocal | Error::SendOmission) => None,
            Err(failure) => {
                let diagnostic = failure.diagnostic(name, target.span);
                return fail(&shared, run, started, Failed::new(name, vec![diagnostic]));
            }
        };
        let checks = velme_check::GoalChecks::new(&shared.program, goal, &shared.source)
            .map(|checks| checks.watched(Some(watchdog(&shared))));
        match checks {
            Ok(checks) => {
                let (diagnostic, spent) = checks.after_omission(&inputs, &values, result.as_ref(), spent);
                (run.fuel, run.memory) = (spent.fuel, spent.memory);
                if let Some(diagnostic) = diagnostic {
                    failed = Failed::new(name, vec![diagnostic]);
                }
            }
            Err(diagnostic) => failed = Failed::new(name, vec![diagnostic]),
        }
        return fail(&shared, run, started, failed);
    }
    if let Some(state) = example_bindings {
        state.save(values);
        if state.report_aborts {
            run.outcome = Ok(Value::Nothing);
        }
        return run;
    }
    let bindings: Vec<Value> = values.into_iter().flatten().collect();
    let has_calls = !bindings.is_empty();
    run.bindings.clone_from(&bindings);
    if shared.timed_out() {
        return stop_timed_out(&shared, run, target.span, started);
    }
    let sink = Arc::new(Mutex::new(Vec::new()));
    let body = {
        let progress = Progress {
            spent,
            interrupt: Some(watchdog(&shared)),
            leaf: shared.leaf.clone(),
            membership: Some(Arc::clone(&shared.membership)),
            observer: shared.observer(goal).cloned(),
            effects: Some(Arc::new(Metered {
                shared: Arc::clone(&shared),
                sink: Arc::clone(&sink),
            })),
            path: path.clone(),
            fetch_credentials: shared.fetch_credentials.clone(),
        };
        let checked = shared.unchecked != Some(goal);
        let shared = Arc::clone(&shared);
        let executor = Arc::clone(&shared.executor);
        executor
            .blocking(move || {
                let now = shared.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                shared.peak.fetch_max(now, Ordering::SeqCst);
                let start = shared.elapsed();
                let result = match shared.ir(goal) {
                    Some(ir) => run_body(
                        &shared.program,
                        goal,
                        &shared.source,
                        ir,
                        inputs,
                        bindings,
                        progress,
                        checked,
                    ),
                    None => Body::internal(),
                };
                let end = shared.elapsed();
                shared.in_flight.fetch_sub(1, Ordering::SeqCst);
                (result, start, end)
            })
            .await
    };
    run.effects = std::mem::take(&mut *sink.lock().unwrap_or_else(|e| e.into_inner()));
    run.effects.sort_by_key(|event| event.ordinal);
    match body {
        Some((body, start, end)) => {
            run.fuel = body.fuel;
            run.memory = body.memory;
            run.checks = body.checks;
            run.outcome = body.result.map_err(|diagnostics| {
                let mut failed = Failed::new(name, diagnostics);
                if shared.live_send.is_some() {
                    failed.immediate_dispatch_failed = shared
                        .events
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .rev()
                        .find(|event| event.path == path)
                        .is_some_and(|event| {
                            matches!(&event.args, crate::EventArgs::Send(send) if send.mode == "immediate")
                                && matches!(&event.outcome, Err(error)
                                    if !matches!(error, crate::EventFailure::SendRefused(_))
                                        && failed.code().is_some_and(|code| code.as_str() == error.code()))
                        });
                }
                failed
            });
            run.timing = Timing {
                start: if has_calls { started } else { start },
                end,
            };
        }
        None => run.timing = Timing::default(),
    }
    if let (Ok(value), Some(writes)) = (&run.outcome, &shared.writes)
        && target.effects.iter().any(|e| e == "write")
    {
        let mut found = Vec::new();
        output_files(value, &mut found);
        let mut staged = Vec::new();
        for (path, text) in found {
            match writes.stage_path(&path, name, target.span) {
                Ok(path) => staged.push((path, text)),
                Err(diagnostic) => {
                    run.outcome = Err(Failed::new(name, vec![diagnostic]));
                    return run;
                }
            }
        }
        if !shared.meter.lock().unwrap_or_else(|e| e.into_inner()).stage(&staged) {
            // Refused uncounted because the watchdog has fired: a timeout, not a write limit (D-207).
            if shared.timed_out() {
                return stop_timed_out(&shared, run, target.span, started);
            }
            let failure = Failure::from(Error::RunStopped);
            run.outcome = Err(Failed::new(name, vec![failure.diagnostic(name, target.span)]));
            return run;
        }
        writes.staged(&staged);
        run.staged = staged;
    }
    run
}

type Start = (usize, Option<usize>, Vec<Value>);

/// What a [`HostBudget::portable`] budget charges for the parts of a wave: at least their size on any platform, which
/// the budget checks of a call's own future too.
mod portable {
    use super::*;

    /// An invocation's future, its admission and its run.
    pub(super) const TASK: usize = 4096;
    /// A `CallRun`.
    pub(super) const CALL: usize = 1024;
    /// An `InvocationStep`.
    pub(super) const STEP: usize = 32;
    /// A `Subtree`.
    pub(super) const SUBTREE: usize = 64;
    /// A named input.
    pub(super) const INPUT: usize = 96;
    /// A `Start`, or anything else of a position and a list or a value.
    pub(super) const START: usize = 64;

    const _: () = assert!(size_of::<CallRun>() <= CALL && size_of::<InvocationStep>() <= STEP);
    const _: () = assert!(size_of::<Subtree>() <= SUBTREE && size_of::<(String, Value)>() <= INPUT);
    const _: () = assert!(size_of::<Start>() <= START && size_of::<Option<Value>>() <= START);
}

/// Peak allocations made together for one admitted wave. Values share their payloads,
/// but invocation paths, child goal names and parameter names are owned. Measure the
/// executor-specific future without boxing it or polling an invocation.
fn wave_bytes<E: WaveExecutor>(
    shared: &Arc<Shared<E>>,
    host: &HostBudget,
    target: &Goal,
    starts: &[Start],
    path: &[InvocationStep],
    subtrees: usize,
    ordered: bool,
) -> Option<usize> {
    let future = invocation_task(Arc::clone(shared), GoalId(0), Vec::new(), false, Vec::new(), Vec::new());
    let task = size_of_val(&future) + size_of::<AdmittedCall>() + size_of::<(CallPosition, GoalRun)>();
    let pointer = host.size(size_of::<usize>(), 8);
    let step_bytes = host.size(size_of::<InvocationStep>(), portable::STEP);
    let call_bytes = host.size(size_of::<CallRun>(), portable::CALL);
    let fixed = host
        .size(task, portable::TASK)
        .checked_add(subtrees.checked_add(1)?.checked_mul(pointer)?)?;
    let ancestors = path.iter().try_fold(0usize, |bytes, step| {
        bytes.checked_add(match step {
            InvocationStep::Binding(name) => name.len(),
            InvocationStep::Index(_) => 0,
        })
    })?;
    let mut total = fixed.checked_mul(starts.len())?;
    let value_bytes = host.size(size_of::<Value>(), PORTABLE_VALUE_BYTES);
    for group in starts.chunk_by(|a, b| a.0 == b.0) {
        let (i, index, _) = group.first()?;
        let binding = target.bindings.get(*i)?;
        let child = shared.program.goals.get(binding.callee.0)?;
        let steps = path.len().checked_add(1 + usize::from(index.is_some()))?;
        let path_bytes = steps
            .checked_mul(step_bytes)?
            .checked_add(ancestors)?
            .checked_add(binding.name.len())?;
        // GoalRun and its initial failure each own the goal name. A tighter subtree
        // limit also owns a counter key. Nested call records share names per binding.
        let mut item = path_bytes.checked_add(child.name.len().checked_mul(2)?)?;
        if child.budget.max_goal_calls < MAX_GOAL_CALLS {
            item = item
                .checked_add(host.size(size_of::<Subtree>(), portable::SUBTREE) + "calls:".len())?
                .checked_add(child.name.len())?;
        }
        for param in &child.params {
            item = item
                .checked_add(host.size(size_of::<(String, Value)>(), portable::INPUT))?
                .checked_add(param.name.len())?;
        }
        for nested in &child.bindings {
            let callee = shared.program.goals.get(nested.callee.0)?;
            item = item
                .checked_add(call_bytes + 4 * pointer)?
                .checked_add(nested.name.len())?
                .checked_add(callee.name.len())?;
        }
        if index.is_some() {
            item = item.checked_add(call_bytes + host.size(size_of::<Option<Value>>(), portable::START))?;
        }
        if ordered {
            let position = size_of::<(CallPosition, Vec<InvocationStep>)>() + size_of::<(CallPosition, Vec<Value>)>();
            item = item
                .checked_add(path_bytes)?
                .checked_add(host.size(position, 2 * portable::START))?;
        }
        total = total.checked_add(item.checked_mul(group.len())?)?;
        for (_, _, args) in group {
            total = total.checked_add(args.len().checked_mul(value_bytes)?)?;
        }
    }
    Some(total)
}

/// What evaluating a wave's or sub-wave's arguments and conditions on the parent's budget gave (R-RUN-17, R-RUN-29).
struct Opened {
    /// Each call to start, in source order: its binding, its item's index for a `for` binding, and its arguments.
    starts: Vec<Start>,
    /// Each `for` binding opened, with how many items its list has (R-RUN-30).
    loops: Vec<(usize, usize)>,
    /// Each conditional block evaluated, in source order.
    gates: Vec<GateRun>,
    /// The first argument or condition failure. In an ordinary run, it prevents the wave from starting.
    failed: Option<Diagnostic>,
    /// What the invocation has spent in all.
    spent: Spent,
}

/// Evaluates `work` of `goal`'s invocation, after `spent`, in source order: a call's arguments; a conditional block's
/// conditions up to the first true one, then its taken arm's first sub-wave's arguments, since that sub-wave starts
/// with the wave (R-RUN-29). Example preflight continues past failures to resolve independent calls. `None` for a
/// bug of ours.
async fn open<E: WaveExecutor>(
    shared: &Arc<Shared<E>>,
    goal: GoalId,
    limits: Limits,
    spent: Spent,
    inputs: &[Value],
    values: &[Option<Value>],
    (work, missing): (Vec<Unit>, bool),
) -> Option<Opened> {
    let shared = Arc::clone(shared);
    let (inputs, values) = (inputs.to_vec(), values.to_vec());
    let interrupt = watchdog(&shared);
    let executor = Arc::clone(&shared.executor);
    executor
        .blocking(move || {
            let program = &shared.program;
            let target = program.goals.get(goal.0)?;
            let example = shared.example_bindings_for(goal);
            let ir = match example {
                Some(state) => &state.calls,
                None => shared.ir(goal)?.as_ref(),
            };
            let unavailable =
                |failure: &Failure| (example.is_some() || missing) && failure.error == Error::UnboundLocal;
            let mut out = Opened {
                starts: Vec::new(),
                loops: Vec::new(),
                gates: Vec::new(),
                failed: None,
                spent,
            };
            let budget = |spent: Spent| Budget::new(limits).after(spent).watched(Some(interrupt.clone()));
            let record_failure = |diagnostic, out: &mut Opened| {
                if example.is_some_and(|state| state.report_aborts) && is_verification_abort(&diagnostic) {
                    out.failed = Some(diagnostic);
                    return false;
                }
                out.failed.get_or_insert(diagnostic);
                example.is_some()
            };
            // A call's arguments; a `for` binding's list, then each item's arguments, one call per item (R-RUN-30).
            let args = |i: usize, out: &mut Opened| {
                let Some(binding) = target.bindings.get(i) else {
                    return true;
                };
                let each = binding.each.is_some();
                let (calls, total) = if each {
                    velme_interp::for_args(ir, i, &inputs, &values, budget(out.spent))
                } else {
                    let (args, total) = velme_interp::call_args(ir, i, &inputs, &values, budget(out.spent));
                    (args.map(|args| vec![args]), total)
                };
                if calls.as_ref().is_err_and(unavailable) {
                    return true;
                }
                out.spent = total;
                // Starts are collected across bindings before the wave can be admitted.
                if let (Ok(calls), Some(host)) = (&calls, &shared.host_budget) {
                    let start = host.size(size_of::<Start>(), portable::START);
                    let bytes = calls.len().checked_mul(start);
                    if !host.reserve(bytes.map_or(u64::MAX, |n| n as u64)) {
                        return false;
                    }
                    let scratch = (out.starts.len() * start) as u64;
                    if !host.reserve(scratch) {
                        return false;
                    }
                    out.starts.reserve_exact(calls.len());
                    host.release(scratch);
                }
                match calls {
                    Ok(calls) if each => {
                        out.loops.push((i, calls.len()));
                        out.starts
                            .extend(calls.into_iter().enumerate().map(|(k, args)| (i, Some(k), args)));
                    }
                    Ok(calls) => out.starts.extend(calls.into_iter().map(|args| (i, None, args))),
                    Err(failure) => {
                        return record_failure(failure.diagnostic(&target.name, target.span), out);
                    }
                }
                true
            };
            'unit: for unit in work {
                let g = match unit {
                    Unit::Call(i) => {
                        if !args(i, &mut out) {
                            break;
                        }
                        continue;
                    }
                    Unit::Gate(g) => g,
                };
                let block = target.gates.get(g)?;
                let mut run = GateRun {
                    block: g,
                    form: block.form,
                    conds: Vec::new(),
                    taken: None,
                    not_taken: Vec::new(),
                };
                let before_gate = out.spent;
                for (k, cond) in block.conds.iter().enumerate() {
                    let (holds, total) = velme_check::condition(ir, g, k, &inputs, &values, budget(out.spent));
                    if holds.as_ref().is_err_and(unavailable) {
                        if let Some(host) = &shared.host_budget {
                            host.release(run.conds.iter().map(|(text, _)| text.len() as u64).sum());
                        }
                        out.spent = before_gate;
                        continue 'unit;
                    }
                    out.spent = total;
                    let text = shared.source.get(cond.span.start..cond.span.end).unwrap_or_default();
                    // Each invocation retains its own condition text in the trace (D-295).
                    if shared
                        .host_budget
                        .as_ref()
                        .is_some_and(|host| !host.reserve(text.len() as u64))
                    {
                        return None;
                    }
                    let text = text.to_owned();
                    match holds {
                        Ok(holds) => {
                            run.conds.push((text, Some(holds)));
                            if holds {
                                run.taken = Some(k);
                                break;
                            }
                        }
                        // A value error fails the parent with the condition's own diagnostic (R-CHK-16).
                        Err(failure) => {
                            run.conds.push((text, None));
                            out.gates.push(run);
                            if !record_failure(failure.diagnostic(&target.name, cond.span), &mut out) {
                                break 'unit;
                            }
                            continue 'unit;
                        }
                    }
                }
                if run.taken.is_none() && block.otherwise {
                    run.taken = Some(block.conds.len());
                }
                run.not_taken = lines(target, g)
                    .filter_map(|i| target.bindings.get(i))
                    .filter_map(|b| Some((b, b.arm?.arm)))
                    .filter(|&(_, arm)| Some(arm) != run.taken)
                    .filter_map(|(b, arm)| {
                        Some(NotTaken {
                            arm,
                            binding: b.name.clone(),
                            goal: program.goals.get(b.callee.0)?.name.clone(),
                        })
                    })
                    .collect();
                let taken = run.taken;
                out.gates.push(run);
                for i in taken
                    .and_then(|arm| steps(target, g, arm).into_iter().next())
                    .unwrap_or_default()
                {
                    if !args(i, &mut out) {
                        break 'unit;
                    }
                }
            }
            if shared.host_budget.as_ref().is_some_and(|host| host.exhausted()) {
                return None;
            }
            Some(out)
        })
        .await
        .flatten()
}

/// The bindings `exprs` use, as indices into the goal's bindings.
fn used<'e>(exprs: impl IntoIterator<Item = &'e Expr>) -> Vec<usize> {
    let mut found = Vec::new();
    let mut stack: Vec<&Expr> = exprs.into_iter().collect();
    while let Some(e) = stack.pop() {
        if let ExprKind::Binding { index } = e.kind {
            found.push(index);
        }
        stack.extend(e.children());
    }
    found
}

/// Keep each binding's records in source order, dropping unselected lines or expanding
/// a previously unopened loop. Only the index differs between its shared call records.
fn rebuild(
    run: &mut GoalRun,
    records: &mut [(usize, usize)],
    host: Option<&HostBudget>,
    replace: impl Fn(usize) -> Option<usize>,
) -> bool {
    // The old buffer overlaps the replacement. Additional loop records have
    // already been charged to the wave and survive this move.
    let scratch = host.map_or(0, |host| {
        run.calls.len() as u64 * host.size(size_of::<CallRun>(), portable::CALL) as u64
    });
    if host.is_some_and(|host| !host.reserve(scratch)) {
        return false;
    }
    let count = records
        .iter()
        .enumerate()
        .map(|(i, &(_, n))| replace(i).unwrap_or(n))
        .sum();
    let mut old = std::mem::replace(&mut run.calls, Vec::with_capacity(count)).into_iter();
    for (i, (first, count)) in records.iter_mut().enumerate() {
        *first = run.calls.len();
        let mut calls = old.by_ref().take(*count);
        if let Some(n) = replace(i) {
            if let Some(call) = calls.next() {
                run.calls.extend((0..n).map(|k| CallRun {
                    index: Some(k),
                    ..call.clone()
                }));
            }
            calls.for_each(drop);
        } else {
            run.calls.extend(calls);
        }
        *count = run.calls.len() - *first;
    }
    drop(old);
    if let Some(host) = host {
        host.release(scratch);
    }
    true
}

/// Where binding `i`'s record for item `index` (the only one, for a call that isn't a `for` binding's) is in
/// `run.calls`.
fn record(records: &[(usize, usize)], i: usize, index: Option<usize>) -> Option<usize> {
    let &(first, count) = records.get(i)?;
    let k = index.unwrap_or(0);
    (k < count).then_some(first + k)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
    use super::*;
    use crate::{leaf::Interpreter, wave::SerialWaveExecutor};
    use velme_builtins::Number;
    use velme_check::calls;
    use velme_test_support::{goal_id, program};

    thread_local! {
        pub(super) static OPERATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn p9c1_r1_8_effectful_admission_performs_no_operations() {
        use crate::embed::{self, Snapshot};
        use crate::lock::{Entry, Lock};
        use crate::locked::LockedGoal;
        use velme_test_support::{fixture_manifest, valid_ir};

        let source = "language: velme/0.3\ngoal Now() -> Number:\n    effects clock\n    plan: \"Read the clock.\"\n";
        let p = program(source);
        let goal = GoalId(0);
        let mut doc = velme_check::wired_goal(&p, goal).unwrap();
        doc.body = serde_json::from_str(r#"{"kind":"effect","op":"now_ms","args":[]}"#).unwrap();
        let ir = valid_ir(&p, &serde_json::to_string(&doc).unwrap());
        // Test support links the non-test build of core; cross that boundary as data.
        let manifest = serde_json::from_value(serde_json::to_value(fixture_manifest(&p, &ir)).unwrap()).unwrap();
        let (artifact, text) = crate::store::encode(&manifest, &ir).unwrap();
        let mut lock = Lock::new(p.language_version.clone());
        let path = "test.velme";
        lock.entries.insert(Entry {
            file: path.into(),
            name: "Now".into(),
            signature: manifest.signature,
            contract_key: manifest.contract_key,
            artifact,
        });
        let lock = lock.to_text();
        let snapshot = Snapshot {
            path,
            source: source.as_bytes(),
            config: None,
            lock: lock.as_bytes(),
            artifacts: &[(artifact, text.as_bytes())],
        };
        OPERATIONS.set(0);
        let failure = embed::load(snapshot, &["Now"], &[], &[]).err().unwrap();
        assert_eq!(failure.diagnostics[0].code, Code::EffectNotAllowed);
        assert_eq!(OPERATIONS.get(), 0);

        // Positive control: the same body really dispatches through this counter.
        let registry = Registry::of([(goal, LockedGoal { artifact, manifest, ir })].into());
        run_goal(
            &Arc::new(SerialWaveExecutor),
            &p,
            goal,
            source,
            &registry,
            vec![],
            test_options(),
        );
        assert_eq!(OPERATIONS.get(), 1);
    }

    fn test_options() -> Options {
        Options::new(
            Arc::new(Seconds::default()),
            Arc::new(Seconds::default()),
            Arc::new(velme_synth::SystemWallClock),
        )
    }
    #[test]
    fn p6s_gate_a1_secondary_for_assembly_note_masks_goal() {
        let goal = "AssembleCredential";
        #[derive(Debug)]
        struct Mask(&'static str);
        impl Redaction for Mask {
            fn redact<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
                text.replace(self.0, "«rates»").into()
            }
            fn display_value(&self, value: &Value) -> String {
                self.redact(&format!("{value:?}")).into_owned()
            }
            fn contains_in(&self, text: &str) -> bool {
                text.contains(self.0)
            }
            fn contains_json(&self, value: &serde_json::Value) -> bool {
                self.contains_in(&value.to_string())
            }
            fn write_redacted(&self, text: &str, writer: &mut dyn std::fmt::Write) -> std::fmt::Result {
                writer.write_str(&self.redact(text))
            }
        }
        let credentials = Mask(goal);
        let span = Span::default();
        let limits = Limits {
            memory: 1,
            ..Limits::SYSTEM
        };
        let (list, _) = velme_interp::assemble(vec![Value::from(Number::ONE)], false, Budget::new(limits));
        let assembly = list
            .expect_err("the list exceeds the memory limit")
            .diagnostic(goal, span);
        let child = Failed::new(
            "Child",
            vec![Diagnostic::new(Code::CheckFailed, span, "A check failed.")],
        );
        let failure = first_failure(
            goal,
            vec![((0, Some(0)), child)],
            Some((1, assembly)),
            false,
            Some(&credentials),
        )
        .expect("the child failure stays primary");
        assert_eq!(failure.code(), Some(Code::CheckFailed));
        assert_eq!(failure.path(), [goal, "Child"]);
        let note = &failure.diagnostics()[0].notes[0];
        assert!(note.starts_with("`«rates»` also failed: `«rates»`"), "{note}");
        assert!(note.ends_with("[VL0604]") && !note.contains(goal), "{note}");
    }

    fn preflight_fixture() -> (Arc<Shared<SerialWaveExecutor>>, GoalId) {
        let source = "language: velme/0.3\n\ngoal Missing(n: Number) -> Number:\n    plan: \"Return n.\"\n\ngoal Pair(n: Number, other: Number) -> Number:\n    plan: \"Add the inputs.\"\n\ngoal Parent(n: Number) -> Number:\n    call:\n        unknown = Missing(n)\n        choose:\n            when sum(range(3)) < 0:\n                got = Missing(n)\n            when unknown > 0:\n                got = Missing(n)\n            otherwise:\n                got = Missing(n)\n        next = Pair(n, unknown)\n    plan: \"Return got.\"\n";
        let program = program(source);
        let id = goal_id(&program, "Parent");
        let membership = Arc::new(Membership::new(&program, source).expect("membership"));
        let calls =
            velme_ir::validate_calls(&program, id, calls(&program, id).expect("calls")).expect("validated calls");
        let options = test_options();
        let shared = Arc::new(Shared {
            executor: Arc::new(SerialWaveExecutor),
            program,
            source: source.to_owned(),
            registry: Registry::of(Default::default()),
            origin: Duration::ZERO,
            timing_clock: Arc::clone(&options.timing_clock),
            watchdog: Arc::new(Watchdog::start(&options)),
            rebuild_budget: None,
            observers: Observers::new(),
            verification: None,
            in_flight: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            unchecked: None,
            example_bindings: Some((
                id,
                Arc::new(ExampleBindings {
                    calls,
                    values: Mutex::default(),
                    report_aborts: false,
                }),
            )),
            leaf: Arc::new(Interpreter),
            preview_send: false,
            live_send: None,
            send_gate_closure: Mutex::new(None),
            next_send_encounter: AtomicUsize::new(0),
            preview_ended: AtomicBool::new(false),
            evidence: options.evidence.clone(),
            replaying: options.replaying,
            effects: options.effects,
            fetch_credentials: options.fetch_credentials,
            writes: None,
            membership,
            meter: Mutex::default(),
            host_budget: None,
            events: Mutex::default(),
            record_policy: options.record_policy,
            keep_events: false,
            record_events: false,
            record_suppression: Mutex::default(),
        });
        (shared, id)
    }

    #[test]
    fn verification_abort_keeps_an_internal_failure_observed_after_a_timeout() {
        let mut root = GoalRun::unstarted("Root", GoalKind::Composite);
        let timeout = Failure::from(Error::Interrupted).diagnostic("Root", Span::default());
        root.outcome = Err(Failed::new("Root", vec![timeout]));
        assert_eq!(verification_abort(&root).map(|d| d.code), Some(Code::Timeout));

        let child = GoalRun::unstarted("Child", GoalKind::Leaf);
        root.calls.push(CallRun {
            binding: "x".into(),
            callee: child.goal.clone().into(),
            wave: 1,
            index: None,
            args: Vec::new(),
            run: Some(child),
        });
        assert_eq!(verification_abort(&root).map(|d| d.code), Some(Code::InternalError));
    }

    #[test]
    fn p6x_gate_f1_unbound_condition_restores_fuel_and_memory() {
        let (mut shared, goal) = preflight_fixture();
        let host = Arc::new(HostBudget::new(4096, 128));
        Arc::get_mut(&mut shared).expect("fresh fixture").host_budget = Some(Arc::clone(&host));
        let available = host.remaining();
        let executor = SerialWaveExecutor;
        let before = Spent { fuel: 7, memory: 23 };
        let inputs = [Value::from(Number::from(1_i64))];
        let values = [None, None, None];
        let (_, state) = shared.example_bindings.as_ref().expect("preflight state");
        let (first, spent) = velme_check::condition(
            &state.calls,
            0,
            0,
            &inputs,
            &values,
            Budget::new(Limits::SYSTEM).after(before),
        );
        assert!(!first.expect("first guard"));
        assert!(spent.fuel > before.fuel && spent.memory > before.memory);

        let opened = executor
            .run(
                1,
                open(
                    &shared,
                    goal,
                    Limits::SYSTEM,
                    before,
                    &inputs,
                    &values,
                    (vec![Unit::Gate(0)], false),
                ),
            )
            .expect("serial scheduler completed")
            .expect("opened wave");
        assert!(opened.failed.is_none());
        assert!(opened.gates.is_empty());
        assert!(opened.starts.is_empty());
        assert_eq!(opened.spent, before);
        assert_eq!(host.remaining(), available, "release the first guard's text");
    }

    #[test]
    fn p6x_gate_r1_preflight_keeps_spent_and_opens_independent_work_after_a_gate_failure() {
        let (shared, goal) = preflight_fixture();
        let executor = SerialWaveExecutor;
        let target = &shared.program.goals[goal.0];
        let binding = target
            .bindings
            .iter()
            .position(|binding| binding.name == "unknown")
            .expect("independent binding");
        let limits = Limits {
            memory: 24,
            ..Limits::SYSTEM
        };
        let before = Spent { fuel: 7, memory: 23 };
        let input = Value::from(Number::ONE);
        let opened = executor
            .run(
                1,
                open(
                    &shared,
                    goal,
                    limits,
                    before,
                    std::slice::from_ref(&input),
                    &[None, None, None],
                    (vec![Unit::Gate(0), Unit::Call(binding)], false),
                ),
            )
            .expect("serial scheduler completed")
            .expect("opened wave");
        assert_eq!(opened.failed.expect("failed condition").code, Code::MemoryLimitExceeded);
        assert_eq!(opened.gates[0].taken, None);
        assert_eq!(opened.starts, vec![(binding, None, vec![input])]);
        assert_eq!(opened.spent.memory, limits.memory);
        assert!(opened.spent.fuel > before.fuel + 1);
    }

    #[test]
    fn p6x_gate_f1_argument_failure_keeps_its_diagnostic() {
        let (shared, goal) = preflight_fixture();
        let executor = SerialWaveExecutor;
        let target = &shared.program.goals[goal.0];
        let binding = target
            .bindings
            .iter()
            .position(|binding| binding.name == "next")
            .expect("next");
        let limits = Limits {
            fuel: 1,
            ..Limits::SYSTEM
        };
        let before = Spent { fuel: 1, memory: 0 };
        let inputs = [Value::from(Number::from(1_i64))];
        let opened = executor
            .run(
                1,
                open(
                    &shared,
                    goal,
                    limits,
                    before,
                    &inputs,
                    &[None, None, None],
                    (vec![Unit::Call(binding)], false),
                ),
            )
            .expect("serial scheduler completed")
            .expect("opened wave");
        assert_eq!(
            opened.failed.expect("argument failed before the unbound read").code,
            Code::BudgetExceeded
        );
        assert!(opened.starts.is_empty());
    }

    #[derive(Debug, Default)]
    struct Seconds(AtomicU64);

    impl Clock for Seconds {
        fn now(&self) -> Duration {
            Duration::from_secs(self.0.fetch_add(1, Ordering::SeqCst))
        }
    }

    #[test]
    fn p6f_r1_closing_example_meter_reports_late_watchdog() {
        for (fuel_limit, expected) in [(1, Code::Timeout), (0, Code::RunLimitExceeded)] {
            let options = Options {
                clock: Arc::new(Seconds::default()),
                max_wall_clock: Duration::from_secs(1),
                ..test_options()
            };
            let mut meter = RunMeter {
                watchdog: Some(Arc::new(Watchdog::start(&options))),
                fuel_limit,
                ..RunMeter::default()
            };
            assert!(meter.charge_fuel(1), "the body finishes while the watchdog is live");
            let log = crate::trust::Observations::default();
            // P9d3 R1 F2: late verification stops invalidate sibling membership.
            log.effect("read_text", "stubbed");
            let meter = VerificationMeter {
                evidence: Some(log.clone()),
                meter,
                goal: "Root".into(),
                span: Span::default(),
            };
            let diagnostic = meter
                .finish_checks(0)
                .expect_err("the watchdog fires before the example closes");
            assert_eq!(diagnostic.code, expected);
            let mut trust = crate::trust::Trust::default();
            log.finish(&mut trust);
            assert_eq!((trust.effects, trust.grants), (None, None));
        }
    }

    /// P4 gate R2: once the watchdog has fired no run counter counts. Each refuses without counting and without
    /// stopping the run, though every one would cross its limit here, so the run can only end as the timeout (D-207).
    #[test]
    fn p4_gate_r2_no_counter_counts_once_the_watchdog_has_fired() {
        let options = Options {
            clock: Arc::new(Seconds::default()),
            max_wall_clock: Duration::from_millis(1),
            ..test_options()
        };
        let mut meter = RunMeter {
            effect_limits: EffectLimits {
                read_max_ops: 0,
                write_max_files: 0,
                ..EffectLimits::default()
            },
            watchdog: Some(Arc::new(Watchdog::start(&options))),
            fuel_limit: 1,
            output_limit: 1,
            ..RunMeter::default()
        };
        let subtree = Arc::new(Subtree {
            calls: AtomicU64::new(0),
            limit: 0,
            key: "calls:Work".into(),
        });
        assert!(!meter.start(&[Arc::clone(&subtree)]));
        assert!(!meter.effect("read_text"));
        assert!(!meter.stage(&[("out/a.txt".into(), Arc::from("x"))]));
        let mut run = GoalRun::unstarted("Work", GoalKind::Leaf);
        run.fuel = 10;
        meter.finish(&run, Some(10));
        assert_eq!(meter.stopped_by, None);
        assert_eq!(
            (
                meter.calls,
                subtree.calls.load(Ordering::SeqCst),
                meter.reads,
                meter.files,
                meter.bytes
            ),
            (0, 0, 0, 0, 0)
        );
        assert_eq!((meter.fuel, meter.output), (0, 0));
    }

    #[test]
    fn ac_run_26_caps_are_strict_and_no_invocation_starts_after_a_stop() {
        let mut meter = RunMeter {
            fuel_limit: 10,
            output_limit: 2,
            ..RunMeter::default()
        };
        assert!(meter.start(&[]));
        let mut run = GoalRun::unstarted("Work", GoalKind::Leaf);
        run.fuel = 10;
        run.outcome = Ok(Value::from(Number::from(1_i64)));
        meter.finish(&run, Some(1));
        assert!(meter.stopped_by.is_none());
        assert!(meter.start(&[]));
        run.fuel = 1;
        meter.finish(&run, Some(1));
        assert_eq!(meter.stopped_by.as_deref(), Some("max_run_fuel"));
        assert!(!meter.start(&[]));
        assert_eq!(meter.calls, 2);
        meter.finish(&run, Some(1));
        assert_eq!(meter.stopped_by.as_deref(), Some("max_run_fuel"));
    }

    /// R-RUN-31: once any cap is crossed, every further effect operation is refused unperformed, whichever counter it
    /// would count toward or none; a counter refuses the operation that would pass it.
    #[test]
    fn r_run_31_no_effect_operation_runs_after_a_stop() {
        let mut meter = RunMeter {
            effect_limits: EffectLimits {
                read_max_ops: 1,
                ..EffectLimits::default()
            },
            ..RunMeter::default()
        };
        assert!(meter.effect("now_ms"));
        assert!(meter.effect("read_text"));
        assert!(!meter.effect("list_files"));
        assert_eq!(meter.stopped_by.as_deref(), Some("read_max_ops"));
        assert_eq!(meter.reads, 1);
        let mut meter = RunMeter {
            stopped_by: Some("max_run_fuel".into()),
            ..RunMeter::default()
        };
        for operation in ["now_ms", "fresh_seed", "read_text", "list_files", "fetch", "fetch_text"] {
            assert!(!meter.effect(operation), "{operation}");
        }
        assert!(!meter.stage(&[("out/a".into(), "x".into())]));
        assert_eq!((meter.reads, meter.files), (0, 0));
        assert_eq!(meter.stopped_by.as_deref(), Some("max_run_fuel"));
    }
}
