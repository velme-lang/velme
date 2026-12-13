//! The wave scheduler (`runtime/30` §2 Scheduler, §4, §5): runs a goal's calls wave by wave on Tokio, each wave's calls
//! at the same time, and applies D-9 when one fails. Results and failures are in source order, never in the order
//! things finished, so a run is the same for every `--jobs` (R-RUN-07, R-RUN-12). Every invocation leaves a
//! [`GoalRun`], the record a trace is made from (§8).

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::runtime::Builder;
use tokio::task::JoinSet;
use velme_builtins::Value;
use velme_builtins::limits::{MAX_GOAL_CALLS, MAX_RUN_FUEL, MAX_RUN_OUTPUT_BYTES, MAX_WALL_CLOCK_MS};
use velme_check::{Membership, Outside, Part, Refused};
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_interp::{Budget, Error, Failure, Interrupt, Limits, Spent};
use velme_ir::{Fingerprint, ValidCalls, ValidIr};
use velme_sema::hir::{Expr, ExprKind, GateForm, Goal, GoalId, GoalKind, Program};
use velme_synth::{SystemWallClock, WallClock};

use crate::backend::Backend;
use crate::clock::{Clock, RebuildBudget, SystemClock, Watchdog};
use crate::effects::EffectLimits;
use crate::events::EffectEvent;
use crate::leaf::{Body, Progress, limits, run_body};
use crate::mutation::BranchObserver;
use crate::plan::{Unit, lines, steps, waves};
use crate::registry::Registry;
use crate::scope::{Capability, CommitError, Grants, Refusal, fold, out_of_scope};

/// Stack of each thread that evaluates a goal, as the CLI's is: the limits bound how deep evaluation and value
/// rendering recurse, and a blocking-pool thread's default stack is smaller than that needs on some platforms.
pub(crate) const EVAL_STACK: usize = 64 * 1024 * 1024;

/// How a run is scheduled and watched.
#[derive(Debug, Clone)]
pub struct Options {
    /// The most goal bodies evaluated at once (`--jobs`, R-RUN-07); at least 1. It changes when things run, never what
    /// they produce.
    pub jobs: usize,
    /// The watchdog's clock, injectable so tests need no real time (`runtime/30` R-RUN-24, R-QA-02).
    pub clock: Arc<dyn Clock>,
    /// How long the whole run may take by that clock before the watchdog stops it with `VL0603`: `max_wall_clock`, 300 s
    /// (D-51). Only a safety net: the deterministic limits stop a run long before.
    pub max_wall_clock: Duration,
    /// The calendar clock for the time of each synth-log line (`compiler/22` R-SYNTH-23), injectable so tests read the
    /// log exactly.
    pub wall_clock: Arc<dyn WallClock>,
    /// What evaluates leaf goal bodies (`--backend`, `runtime/31` R-SBX-02): the interpreter unless `run`, `test` or
    /// `trace` asks otherwise, since build verification is the interpreter's (R-SBX-17).
    pub backend: Backend,
    /// Handler shared by all effectful invocations.
    pub effects: Arc<dyn velme_builtins::effect::EffectHandler>,
    /// Credential snapshot used to sanitize diagnostics at their render sites.
    #[cfg(feature = "fetch")]
    pub fetch_credentials: Option<crate::FetchCredentials>,
    /// The run counters of `[effects.limits]`, metered here whatever handler performs the operations (`runtime/30`
    /// R-RUN-31).
    pub effect_limits: EffectLimits,
    /// Configured outbound operation cap for an evaluation-only preview.
    pub preview_send_limit: Option<u64>,
    /// Live outbound host for a preflighted transitive send run.
    pub live_send: Option<Arc<dyn crate::send::LiveSend>>,
    /// Where `write` may save: with a grant, a goal declaring `write` stages the `OutputFile`s of its output and a
    /// successful run commits them (R-RUN-33, R-RUN-34); without one (`build`, `test`) nothing is staged or saved.
    pub writes: Option<Arc<Grants>>,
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
    #[cfg(test)]
    pub(crate) test_limits: (u64, u64),
    #[cfg(test)]
    pub(crate) test_fuel_clock: Option<Arc<AtomicU64>>,
    #[cfg(test)]
    pub(crate) test_delay_mid: u64,
}

impl Default for Options {
    /// One job per available CPU, the host's clock and the system `max_wall_clock`, keeping no effect events.
    fn default() -> Self {
        Options {
            jobs: std::thread::available_parallelism().map_or(1, usize::from),
            clock: Arc::new(SystemClock::new()),
            max_wall_clock: Duration::from_millis(MAX_WALL_CLOCK_MS),
            wall_clock: Arc::new(SystemWallClock),
            backend: Backend::Interp,
            effects: Arc::new(crate::effects::DenyEffectHandler),
            #[cfg(feature = "fetch")]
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
            #[cfg(test)]
            test_limits: (MAX_RUN_FUEL, MAX_RUN_OUTPUT_BYTES),
            #[cfg(test)]
            test_fuel_clock: None,
            #[cfg(test)]
            test_delay_mid: 0,
        }
    }
}

impl Options {
    /// The same options with `jobs` workers.
    pub fn with_jobs(mut self, jobs: usize) -> Options {
        self.jobs = jobs;
        self
    }

    /// The same options for a run whose effects reach what `grants` allow, seeded with `run_seed` and reading the
    /// clock as `now_ms` (`runtime/30` R-RUN-05): the real handler, the project's run counters and its `write` grant.
    pub fn with_effects(self, grants: Arc<Grants>, run_seed: u64, now_ms: u64) -> Options {
        self.with_effects_and_proxy(grants, run_seed, now_ms, crate::effects::ProxyEnvironment::default())
    }

    /// Configure effects with proxy settings captured by the caller for this run.
    pub fn with_effects_and_proxy(
        self,
        grants: Arc<Grants>,
        run_seed: u64,
        now_ms: u64,
        proxy: crate::effects::ProxyEnvironment,
    ) -> Options {
        self.with_real_effects(
            grants,
            run_seed,
            now_ms,
            proxy,
            #[cfg(feature = "fetch")]
            None,
        )
    }

    /// Configure the shared host handler with this live run's private credential snapshot (R-RUN-41).
    #[cfg(feature = "fetch")]
    pub fn with_live_effects(
        self,
        grants: Arc<Grants>,
        run_seed: u64,
        now_ms: u64,
        proxy: crate::effects::ProxyEnvironment,
        credentials: Option<crate::FetchCredentials>,
    ) -> Options {
        self.with_real_effects(grants, run_seed, now_ms, proxy, credentials)
    }

    fn with_real_effects(
        mut self,
        grants: Arc<Grants>,
        run_seed: u64,
        now_ms: u64,
        proxy: crate::effects::ProxyEnvironment,
        #[cfg(feature = "fetch")] credentials: Option<crate::FetchCredentials>,
    ) -> Options {
        self.effect_limits = EffectLimits::of(&grants.config);
        self.record_policy = crate::events::RecordPolicy::of(&grants.config);
        let handler = crate::effects::RealEffectHandler::for_run(Arc::clone(&grants), run_seed, now_ms);
        #[cfg(feature = "fetch")]
        let handler = handler
            .with_proxy_environment(proxy)
            .with_credentials(credentials.clone());
        #[cfg(feature = "fetch")]
        {
            self.fetch_credentials = credentials;
        }
        #[cfg(not(feature = "fetch"))]
        let _ = proxy;
        self.effects = Arc::new(handler);
        self.writes = Some(grants);
        self.run_seed = Some(run_seed);
        self.now_ms = Some(now_ms);
        self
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
    #[cfg(feature = "fetch")]
    commit_display: Option<Diagnostic>,
    /// The other calls that failed in the same wave, in source order (R-RUN-09).
    notes: Vec<String>,
}

impl Failed {
    pub(crate) fn new(goal: &str, diagnostics: Vec<Diagnostic>) -> Failed {
        Failed {
            path: vec![goal.to_owned()],
            immediate_dispatch_failed: false,
            diagnostics,
            #[cfg(feature = "fetch")]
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

    #[cfg(feature = "fetch")]
    pub(crate) fn redact(&mut self, credentials: &crate::FetchCredentials) {
        if let Some(diagnostic) = self.commit_display.take() {
            self.diagnostics = vec![diagnostic];
            for goal in &mut self.path {
                credentials.redact_string(goal);
            }
            return;
        }
        for diagnostic in &mut self.diagnostics {
            Self::redact_diagnostic(diagnostic, self.path.last().map(String::as_str), credentials);
        }
        for goal in &mut self.path {
            credentials.redact_string(goal);
        }
    }

    #[cfg(feature = "fetch")]
    fn redact_diagnostic(diagnostic: &mut Diagnostic, goal: Option<&str>, credentials: &crate::FetchCredentials) {
        diagnostic.render_message_fields(&|text| credentials.redact(text).into_owned());
        if let Some(file) = &mut diagnostic.file {
            credentials.redact_string(file);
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
    fn into_notes(
        mut self,
        parent: &str,
        #[cfg(feature = "fetch")] credentials: Option<&crate::FetchCredentials>,
    ) -> Vec<String> {
        #[cfg(feature = "fetch")]
        if let Some(snapshot) = credentials {
            self.redact(snapshot);
        }
        #[cfg(feature = "fetch")]
        let parent = crate::credentials::redacted(credentials, parent);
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
    #[cfg(feature = "fetch")] credentials: Option<&crate::FetchCredentials>,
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
                #[cfg(feature = "fetch")]
                commit_display: first.commit_display,
                notes: first.notes,
            }
        }
        Err(diagnostic) => Failed::new(name, vec![diagnostic]),
    };
    for cause in causes {
        match cause {
            Ok(other) if other.is_send_omission() => {}
            Ok(other) => failed.notes.extend(other.into_notes(
                name,
                #[cfg(feature = "fetch")]
                credentials,
            )),
            Err(diagnostic) => {
                #[cfg(feature = "fetch")]
                let diagnostic = {
                    let mut diagnostic = diagnostic;
                    if let Some(snapshot) = credentials {
                        Failed::redact_diagnostic(&mut diagnostic, Some(name), snapshot);
                    }
                    diagnostic
                };
                #[cfg(feature = "fetch")]
                let name = crate::credentials::redacted(credentials, name);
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
    pub binding: String,
    /// The goal called.
    pub callee: String,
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
    pub send_execution: Option<crate::send::SendExecution>,
    pub(crate) transitive_send: bool,
    pub(crate) precommit_result: Option<crate::record::ValueDigest>,
    pub(crate) builtins_version: &'static str,
    #[cfg(feature = "fetch")]
    pub(crate) record_credentials: Option<crate::record::RecordCredentials>,
    #[cfg(feature = "fetch")]
    pub(crate) record_suppression: Option<&'static str>,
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
    pub(crate) fn unstarted(goal: &str, kind: GoalKind) -> GoalRun {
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
            builtins_version: velme_builtins::BUILTINS_VERSION,
            #[cfg(feature = "fetch")]
            record_credentials: None,
            #[cfg(feature = "fetch")]
            record_suppression: None,
        }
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
struct Shared {
    program: Program,
    source: String,
    registry: Registry,
    origin: Instant,
    /// The run's watchdog (once out of time, always out, so every invocation stops).
    watchdog: Arc<Watchdog>,
    rebuild_budget: Option<Arc<RebuildBudget>>,
    /// How many goal bodies are being evaluated now, and the most there have been at once.
    in_flight: AtomicUsize,
    peak: AtomicUsize,
    /// The goal whose own checks are not run (verification runs them, `compiler/22` §6).
    unchecked: Option<GoalId>,
    verification: Option<VerificationCase>,
    example_bindings: Option<(GoalId, Arc<ExampleBindings>)>,
    backend: Backend,
    preview_send: bool,
    live_send: Option<Arc<dyn crate::send::LiveSend>>,
    send_gate_closure: Mutex<Option<crate::send::GateClosure>>,
    next_send_encounter: AtomicUsize,
    preview_ended: AtomicBool,
    effects: Arc<dyn velme_builtins::effect::EffectHandler>,
    writes: Option<Arc<Grants>>,
    #[cfg(feature = "fetch")]
    fetch_credentials: Option<crate::FetchCredentials>,
    /// The program's domains, for the requested goal's input walk and every output walk (`runtime/30` R-RUN-26–28).
    membership: Arc<Membership>,
    meter: Mutex<RunMeter>,
    /// Every read and fetch event of the run, in arrival order (sorted when the run ends).
    events: Mutex<Vec<Arc<EffectEvent>>>,
    record_policy: crate::events::RecordPolicy,
    keep_events: bool,
    record_events: bool,
    #[cfg(feature = "fetch")]
    record_suppression: Mutex<Option<&'static str>>,
    #[cfg(test)]
    test_delay_mid: u64,
}

struct RunMeter {
    calls: u64,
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
    #[cfg(test)]
    test_fuel_clock: Option<Arc<AtomicU64>>,
}

impl Default for RunMeter {
    fn default() -> Self {
        Self {
            calls: 0,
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
            #[cfg(test)]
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
        if self.calls >= MAX_GOAL_CALLS {
            self.stopped_by = Some("max_goal_calls".into());
            return false;
        }
        for subtree in subtrees {
            if subtree.calls.load(Ordering::Relaxed) >= subtree.limit {
                self.stopped_by = Some(subtree.key.clone());
                return false;
            }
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
        }
    }

    fn charge_fuel(&mut self, fuel: u64) -> bool {
        #[cfg(test)]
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
pub(crate) struct VerificationMeter {
    meter: RunMeter,
    goal: String,
    span: Span,
}

impl VerificationMeter {
    pub(crate) fn interrupt(&self) -> Option<velme_interp::Interrupt> {
        self.meter.watchdog.as_ref().map(|watchdog| watchdog.interrupt())
    }

    pub(crate) fn finish_checks(self, fuel: u64) -> Result<(), Diagnostic> {
        self.finish_root_checks(fuel, false)
    }

    pub(crate) fn finish_root_checks(mut self, fuel: u64, checks_passed: bool) -> Result<(), Diagnostic> {
        let charged = self.meter.charge_fuel(fuel);
        if charged
            && checks_passed
            && let Some(bytes) = self.meter.pending_root_output
        {
            self.meter.retain_output(bytes);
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
pub fn run_goal(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
) -> GoalRun {
    run_goal_peak(program, goal, source, registry, inputs, options).0
}

/// [`run_goal`], and the most goal bodies that were being evaluated at the same time: at most `options.jobs`, and more
/// than 1 only if bodies really ran concurrently. It differs with `--jobs`, so it is not part of the run.
pub fn run_goal_peak(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
) -> (GoalRun, usize) {
    let (run, peak, _) = run_goal_with(program, goal, source, registry, inputs, options, RunPurpose::Checked);
    (run, peak)
}

/// [`run_goal`] without the checks of `goal` itself, which the caller judges: what verification runs a candidate with
/// (`compiler/22` R-SYNTH-14). Its children run and are checked as usual.
pub fn run_goal_unchecked(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
) -> GoalRun {
    run_goal_with(program, goal, source, registry, inputs, options, RunPurpose::Unchecked).0
}

pub(crate) fn run_goal_metered(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
) -> (GoalRun, Option<VerificationMeter>) {
    let (run, _, meter) = run_goal_with(program, goal, source, registry, inputs, options, RunPurpose::Metered);
    (run, meter)
}

/// The root and watchdog of one locked mutation replay. A candidate has no artifact identity.
pub(crate) struct VerificationCase {
    pub(crate) candidate: Option<Arc<ValidIr>>,
    pub(crate) observer: Option<Arc<BranchObserver>>,
    pub(crate) watchdog: Arc<Watchdog>,
}

pub(crate) fn run_verification_case(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
    case: VerificationCase,
) -> (GoalRun, Option<VerificationMeter>) {
    let (run, _, meter) = run_goal_with(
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
pub(crate) fn run_rebuild_answer(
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

enum RunPurpose {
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
pub(crate) fn run_example_bindings(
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

fn run_goal_with(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
    purpose: RunPurpose,
) -> (GoalRun, usize, Option<VerificationMeter>) {
    let name = program.goals.get(goal.0).map_or("", |g| g.name.as_str());
    let runtime = Builder::new_current_thread()
        .max_blocking_threads(options.jobs.max(1))
        .thread_stack_size(EVAL_STACK)
        .build();
    let (Ok(runtime), Ok(membership)) = (runtime, Membership::new(program, source)) else {
        let kind = program.goals.get(goal.0).map_or(GoalKind::Leaf, |g| g.kind);
        return (GoalRun::unstarted(name, kind), 0, None);
    };
    let watchdog = match &purpose {
        RunPurpose::Verification(case) => Arc::clone(&case.watchdog),
        RunPurpose::ExampleBindings(_, Some(watchdog)) => Arc::clone(watchdog),
        _ => Arc::new(Watchdog::start(&options)),
    };
    let hold_meter = matches!(purpose, RunPurpose::Metered | RunPurpose::Verification(_));
    let defer_root_output = matches!(purpose, RunPurpose::Metered);
    let unchecked = matches!(
        purpose,
        RunPurpose::Unchecked | RunPurpose::Metered | RunPurpose::Rebuild(_) | RunPurpose::Verification(_)
    )
    .then_some(goal);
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
        effect_limits: options.effect_limits,
        sends: send_limit
            .or_else(|| {
                (program.version().features().send && (hold_meter || example_bindings.is_some()))
                    .then_some(velme_builtins::send::MAX_OPS)
            })
            .map(|limit| (0, limit)),
        defer_root_output,
        watchdog: Some(Arc::clone(&watchdog)),
        ..RunMeter::default()
    };
    #[cfg(test)]
    let meter = RunMeter {
        fuel_limit: options.test_limits.0,
        output_limit: options.test_limits.1,
        test_fuel_clock: options.test_fuel_clock.clone(),
        ..meter
    };
    let shared = Arc::new(Shared {
        program: program.clone(),
        source: source.to_owned(),
        registry: registry.clone(),
        origin: Instant::now(),
        watchdog,
        rebuild_budget,
        in_flight: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        unchecked,
        verification,
        example_bindings,
        backend: options.backend.clone(),
        preview_send: options.preview_send_limit.is_some(),
        live_send: options.live_send.clone(),
        send_gate_closure: Mutex::new(None),
        next_send_encounter: AtomicUsize::new(0),
        preview_ended: AtomicBool::new(false),
        effects: Arc::clone(&options.effects),
        #[cfg(feature = "fetch")]
        fetch_credentials: options.fetch_credentials.clone(),
        writes: options.writes.clone(),
        membership: Arc::new(membership),
        meter: Mutex::new(meter),
        events: Mutex::new(Vec::new()),
        record_policy: options.record_policy,
        keep_events: options.keep_events,
        record_events: options.record_events,
        #[cfg(feature = "fetch")]
        record_suppression: Mutex::default(),
        #[cfg(test)]
        test_delay_mid: options.test_delay_mid,
    });
    let mut run = runtime.block_on(invocation(
        Arc::clone(&shared),
        goal,
        inputs,
        true,
        Vec::new(),
        Vec::new(),
    ));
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
        run.builtins_version = program.builtins_version(target);
    }
    #[cfg(feature = "fetch")]
    {
        run.record_credentials = options.fetch_credentials.clone().map(crate::record::RecordCredentials);
        run.record_suppression = *shared.record_suppression.lock().unwrap_or_else(|e| e.into_inner());
    }
    if evaluated
        && (options.record_events || shared.live_send.is_some())
        && let Ok(value) = &run.outcome
    {
        #[cfg(feature = "fetch")]
        if options
            .fetch_credentials
            .as_ref()
            .is_some_and(|credentials| crate::record::sensitive_value(credentials, value))
        {
            run.record_suppression = run.record_suppression.or(Some("precommit result"));
        } else {
            run.precommit_result = crate::record::ValueDigest::of(value);
        }
        #[cfg(not(feature = "fetch"))]
        {
            run.precommit_result = crate::record::ValueDigest::of(value);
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
        let mut staged = Vec::new();
        staging_order(&run, &mut staged);
        #[cfg(feature = "fetch")]
        let show = |text: &str| crate::credentials::redacted(options.fetch_credentials.as_ref(), text).into_owned();
        match deduplicate(staged).map(|files| {
            if options.commit_writes {
                if shared.live_send.is_some() {
                    let (state, result) = writes.commit_for_send(&files, &stopped);
                    run.local_publication = Some(state);
                    result
                } else {
                    writes.commit(&files)
                }
            } else {
                Ok(Vec::new())
            }
        }) {
            Ok(Ok(saved)) => {
                run.saved = saved;
            }
            Ok(Err(error)) => {
                #[cfg(feature = "fetch")]
                let display = options
                    .fetch_credentials
                    .as_ref()
                    .map(|_| commit_diagnostic(&show(&run.goal), span, &error, &show));
                let (diagnostic, saved) = commit_failure(&run.goal, span, error);
                run.saved = saved;
                run.commit_failed = true;
                let failed = Failed::new(&run.goal, vec![diagnostic]);
                #[cfg(feature = "fetch")]
                let failed = Failed {
                    commit_display: display,
                    ..failed
                };
                run.outcome = Err(failed);
            }
            Err(conflict) => {
                if shared.live_send.is_some() {
                    run.commit_failed = true;
                }
                let failed = Failed::new(&run.goal, vec![conflict.diagnostic(span, &str::to_owned)]);
                #[cfg(feature = "fetch")]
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
    let meter = hold_meter.then(|| VerificationMeter {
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
pub(crate) fn deduplicate(files: Vec<(String, Arc<str>)>) -> Result<Vec<(String, Arc<str>)>, StagingConflict> {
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
pub(crate) struct StagingConflict {
    other_spelling: Option<String>,
    path: String,
}

impl StagingConflict {
    pub(crate) fn diagnostic(&self, span: Span, show: &dyn Fn(&str) -> String) -> Diagnostic {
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
pub(super) fn commit_failure(goal: &str, span: Span, error: CommitError) -> (Diagnostic, Vec<String>) {
    let diagnostic = commit_diagnostic(goal, span, &error, &str::to_owned);
    (diagnostic, commit_saved(error))
}

fn commit_saved(error: CommitError) -> Vec<String> {
    match error {
        CommitError::HostFile { saved, .. }
        | CommitError::Failed { saved, .. }
        | CommitError::Cleanup { saved, .. } => saved,
        CommitError::Rollback { cause, .. } => commit_saved(*cause),
        _ => Vec::new(),
    }
}

fn commit_diagnostic(goal: &str, span: Span, error: &CommitError, show: &dyn Fn(&str) -> String) -> Diagnostic {
    match error {
        CommitError::Stopped => Failure::from(Error::Interrupted).diagnostic(goal, span),
        CommitError::Conflict { first, path } => Diagnostic::new(
            Code::WriteConflict,
            span,
            format!(
                "Different texts were saved to `{}` and `{}`, so nothing was saved.",
                show(first),
                show(path)
            ),
        )
        .with_note("the two paths reach one file"),
        CommitError::OutOfScope(path, refusal) => {
            out_of_scope("save", &show(path), Capability::Write, *refusal).diagnostic(goal, span)
        }
        CommitError::HostFile { path, saved } => commit_note(
            out_of_scope("save", &show(path), Capability::Write, Refusal::HostFile).diagnostic(goal, span),
            saved,
            show,
        ),
        CommitError::Failed { path, reason, saved } => {
            let diagnostic =
                Failure::from(Error::effect_failed("save", &show(path), reason, None)).diagnostic(goal, span);
            commit_note(diagnostic, saved, show)
        }
        CommitError::Cleanup { saved, remaining } => {
            let diagnostic = Diagnostic::new(Code::EffectFailed, span, "Files were saved. Cleanup did not finish.");
            let diagnostic = remaining.iter().fold(diagnostic, |diagnostic, file| {
                let path = file
                    .set_aside
                    .as_deref()
                    .map_or_else(|| file.path.clone(), |path| path.to_string_lossy().into_owned());
                diagnostic.with_note(format!("couldn't remove `{}`", show(&path)))
            });
            commit_note(diagnostic, saved, show)
        }
        CommitError::Rollback { cause, unrestored } => {
            let mut diagnostic = commit_diagnostic(goal, span, cause, show);
            for file in unrestored {
                let path = show(&file.path);
                let note = match &file.set_aside {
                    Some(set_aside) => format!(
                        "couldn't restore `{path}` (set-aside path: `{}`)",
                        show(&set_aside.to_string_lossy())
                    ),
                    None => format!("couldn't restore `{path}` (it had no previous file)"),
                };
                diagnostic = diagnostic.with_note(note);
            }
            diagnostic
        }
    }
}

fn commit_note(diagnostic: Diagnostic, saved: &[String], show: &dyn Fn(&str) -> String) -> Diagnostic {
    if saved.is_empty() {
        diagnostic
    } else {
        let saved: Vec<_> = saved.iter().map(|path| show(path)).collect();
        diagnostic.with_note(format!("these files were saved before it failed: {}", saved.join(", ")))
    }
}

/// The handler an invocation's body calls: the run's, behind the run counters, the stop and the watchdog (R-RUN-31,
/// R-RUN-24), with the watchdog's clock paused while a fetch waits (R-RUN-32).
struct Metered {
    shared: Arc<Shared>,
    /// This invocation's events, taken when its body ends.
    sink: Arc<Mutex<Vec<Arc<EffectEvent>>>>,
}

impl std::fmt::Debug for Metered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Metered")
    }
}

impl velme_builtins::effect::EffectHandler for Metered {
    /// The caller's stop is ignored: the run's own stop is the one that counts here.
    fn perform_with_stop(
        &self,
        path: &[velme_builtins::effect::InvocationStep],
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

impl Metered {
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
        path: &[velme_builtins::effect::InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
    ) -> velme_builtins::effect::EffectOutcome {
        let shared = &self.shared;
        // Only a fetch stops the watchdog's clock while it waits, bounded by `fetch_max_wait` (R-RUN-24, R-RUN-32).
        let _waiting = (shared.verification.is_none() && matches!(operation, "fetch" | "fetch_text"))
            .then(|| shared.watchdog.waiting());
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
            #[cfg(feature = "fetch")]
            if shared.record_policy.of_op(operation).is_some()
                && let Some(credentials) = &shared.fetch_credentials
            {
                let sensitive = |value| crate::record::sensitive_value(credentials, value);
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

impl Shared {
    fn close_send_gate(&self, path: &[velme_builtins::effect::InvocationStep]) {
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

    fn observer(&self, goal: GoalId) -> Option<&Arc<BranchObserver>> {
        self.verification
            .as_ref()
            .filter(|_| self.unchecked == Some(goal))?
            .observer
            .as_ref()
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
fn watchdog(shared: &Shared) -> Interrupt {
    match &shared.rebuild_budget {
        Some(budget) => budget.interrupt(&shared.watchdog),
        None => shared.watchdog.interrupt(),
    }
}

/// `run`, which started at `started`, ending now with `failed`.
fn fail(shared: &Shared, mut run: GoalRun, started: Duration, failed: Failed) -> GoalRun {
    run.outcome = Err(failed);
    run.timing = Timing {
        start: started,
        end: shared.origin.elapsed(),
    };
    run
}

/// A placeholder for the run meter's stop. `run_goal_with` reports the limit after collecting genuine failures.
fn limited(goal: &str, span: Span) -> Failed {
    let diagnostic = Failure::from(Error::RunStopped).diagnostic(goal, span);
    Failed::new(goal, vec![diagnostic])
}

/// `run`, its goal declared at `span` and started at `started`, stopped by the watchdog before it finished.
fn stop_timed_out(shared: &Shared, run: GoalRun, span: Span, started: Duration) -> GoalRun {
    let diagnostic = Failure::from(Error::Interrupted).diagnostic(&run.goal, span);
    let failed = Failed::new(&run.goal, vec![diagnostic]);
    fail(shared, run, started, failed)
}

/// Why the requested goal's input `param` was refused at its entry: `VL0902` for the caller's JSON, and a bug of
/// ours (`VL0607`) for an example or generated input that verification runs, which is a member by construction; a
/// budget failure keeps its code either way (R-RUN-28).
fn entry_refusal(shared: &Shared, target: &Goal, param: usize, refused: &Refused) -> Diagnostic {
    match refused {
        Refused::Outside(outside) if shared.unchecked.is_some() => generated_outside(outside),
        _ => refused.input_diagnostic(target, param),
    }
}

/// `VL0607` for an input that verification generated or took from an example, which is a member by construction, yet
/// the walk found `outside` its domain: the generator and the walk disagree (R-RUN-28).
pub(crate) fn generated_outside(outside: &Outside) -> Diagnostic {
    Diagnostic::internal_error().with_note(format!(
        "an input verification ran, `{}`, is outside `{}`: {}",
        outside.path, outside.domain, outside.reason
    ))
}

/// One invocation, boxed because a goal's calls are invocations too; `entry` for the requested goal's, whose inputs
/// are walked for membership (`runtime/30` R-RUN-28), a call's arguments being typed already.
fn invocation(
    shared: Arc<Shared>,
    goal: GoalId,
    inputs: Vec<Value>,
    entry: bool,
    mut subtrees: Vec<Arc<Subtree>>,
    path: Vec<velme_builtins::effect::InvocationStep>,
) -> Pin<Box<dyn Future<Output = GoalRun> + Send>> {
    Box::pin(async move {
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
        #[cfg(test)]
        if shared.test_delay_mid > 0
            && target.name == "Mid"
            && inputs.first() == Some(&Value::from(velme_builtins::Number::from(2_i64)))
        {
            let delay = shared.test_delay_mid;
            let _ = tokio::task::spawn_blocking(move || std::thread::sleep(Duration::from_millis(delay))).await;
        }
        let run = invoke(Arc::clone(&shared), goal, inputs, entry, subtrees, path).await;
        let output_bytes = run
            .outcome
            .as_ref()
            .ok()
            .and_then(|value| velme_ir::encode_value(value).ok())
            .map(|json| json.len() as u64);
        let mut meter = shared.meter.lock().unwrap_or_else(|e| e.into_inner());
        if entry && meter.defer_root_output {
            meter.finish(&run, None);
            meter.pending_root_output = output_bytes;
        } else {
            meter.finish(&run, output_bytes);
        }
        run
    })
}

async fn invoke(
    shared: Arc<Shared>,
    goal: GoalId,
    inputs: Vec<Value>,
    entry: bool,
    subtrees: Vec<Arc<Subtree>>,
    path: Vec<velme_builtins::effect::InvocationStep>,
) -> GoalRun {
    let started = shared.origin.elapsed();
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
                binding: binding.name.clone(),
                callee: shared
                    .program
                    .goals
                    .get(binding.callee.0)
                    .map_or_else(String::new, |g| g.name.clone()),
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
            tokio::task::spawn_blocking(move || {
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
        let Ok((walked, total)) = walked else {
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
                    drop_lines(&mut run, &mut records, &dropped);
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
                    failed.notes.extend(other.into_notes(
                        name,
                        #[cfg(feature = "fetch")]
                        shared.fetch_credentials.as_ref(),
                    ));
                }
                return fail(&shared, run, started, failed);
            }
            // A `for` binding's one record becomes one per item, each with its index (R-RUN-30).
            let loops = opened.loops;
            if !loops.is_empty() {
                rebuild(&mut run, &mut records, |i, calls| {
                    match (loops.iter().find(|&&(j, _)| j == i), calls.first()) {
                        (Some(&(_, n)), Some(call)) => (0..n)
                            .map(|k| CallRun {
                                index: Some(k),
                                ..call.clone()
                            })
                            .collect(),
                        _ => calls,
                    }
                });
            }
            for &(i, n) in &loops {
                if let Some(slot) = items.get_mut(i) {
                    *slot = Some(vec![None; n]);
                }
            }
            let mut children = JoinSet::new();
            let mut done = Vec::new();
            let mut preview_ended = false;
            for (i, index, args) in opened.starts {
                let Some(binding) = target.bindings.get(i) else {
                    return run;
                };
                if let Some(call) = record(&records, i, index).and_then(|r| run.calls.get_mut(r)) {
                    call.args.clone_from(&args);
                }
                let (shared, callee, subtrees) = (Arc::clone(&shared), binding.callee, subtrees.clone());
                let mut child_path = path.clone();
                child_path.push(velme_builtins::effect::InvocationStep::Binding(binding.name.clone()));
                if let Some(index) = index {
                    child_path.push(velme_builtins::effect::InvocationStep::Index(index));
                }
                if shared.preview_send || shared.live_send.is_some() {
                    let child =
                        invocation(Arc::clone(&shared), callee, args, false, subtrees, child_path.clone()).await;
                    if child.outcome.is_err() {
                        shared.close_send_gate(&child_path);
                    }
                    preview_ended = shared.preview_ended.load(Ordering::Relaxed);
                    done.push((i, index, child));
                    if preview_ended
                        || shared
                            .meter
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .stopped_by
                            .is_some()
                    {
                        break;
                    }
                } else {
                    children.spawn(async move {
                        (
                            i,
                            index,
                            invocation(shared, callee, args, false, subtrees, child_path).await,
                        )
                    });
                }
            }
            // Every call of the wave runs to completion, whatever the others do (D-9); they finish in any order.
            let mut lost = false;
            while let Some(joined) = children.join_next().await {
                match joined {
                    Ok(child) => done.push(child),
                    Err(_) => lost = true,
                }
            }
            done.sort_by_key(|(i, index, _)| (*i, *index));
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
                            .filter_map(|(_, _, child)| verification_abort(child))
                            .min_by_key(|diagnostic| diagnostic.code != Code::InternalError)
                    };
                    if let Some(diagnostic) = abort {
                        return fail(&shared, run, started, Failed::new(name, vec![diagnostic]));
                    }
                }
                return fail(&shared, run, started, limited(name, target.span));
            }
            for (i, index, child) in done {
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
                let failed = first_failure(
                    name,
                    failures,
                    None,
                    true,
                    #[cfg(feature = "fetch")]
                    shared.fetch_credentials.as_ref(),
                )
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
                        let failed = first_failure(
                            name,
                            failures,
                            Some(own),
                            false,
                            #[cfg(feature = "fetch")]
                            shared.fetch_credentials.as_ref(),
                        )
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
            && let Some(failed) = first_failure(
                name,
                failures,
                None,
                false,
                #[cfg(feature = "fetch")]
                shared.fetch_credentials.as_ref(),
            )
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
            backend: shared.backend.clone(),
            membership: Some(Arc::clone(&shared.membership)),
            observer: shared.observer(goal).cloned(),
            effects: Some(Arc::new(Metered {
                shared: Arc::clone(&shared),
                sink: Arc::clone(&sink),
            })),
            path: path.clone(),
            #[cfg(feature = "fetch")]
            fetch_credentials: shared.fetch_credentials.clone(),
        };
        let checked = shared.unchecked != Some(goal);
        let shared = Arc::clone(&shared);
        tokio::task::spawn_blocking(move || {
            let now = shared.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            shared.peak.fetch_max(now, Ordering::SeqCst);
            let start = shared.origin.elapsed();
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
            let end = shared.origin.elapsed();
            shared.in_flight.fetch_sub(1, Ordering::SeqCst);
            (result, start, end)
        })
        .await
    };
    run.effects = std::mem::take(&mut *sink.lock().unwrap_or_else(|e| e.into_inner()));
    run.effects.sort_by_key(|event| event.ordinal);
    match body {
        Ok((body, start, end)) => {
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
        Err(_) => run.timing = Timing::default(),
    }
    if let (Ok(value), Some(writes)) = (&run.outcome, &shared.writes)
        && target.effects.iter().any(|e| e == "write")
    {
        let mut found = Vec::new();
        output_files(value, &mut found);
        let mut staged = Vec::new();
        for (path, text) in found {
            match writes.check(Capability::Write, &path) {
                Ok(checked) => staged.push((checked.text, text)),
                Err(refusal) => {
                    let failure = out_of_scope("save", &path, Capability::Write, refusal);
                    run.outcome = Err(Failed::new(name, vec![failure.diagnostic(name, target.span)]));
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
        run.staged = staged;
    }
    run
}

/// What evaluating a wave's or sub-wave's arguments and conditions on the parent's budget gave (R-RUN-17, R-RUN-29).
struct Opened {
    /// Each call to start, in source order: its binding, its item's index for a `for` binding, and its arguments.
    starts: Vec<(usize, Option<usize>, Vec<Value>)>,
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
async fn open(
    shared: &Arc<Shared>,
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
    tokio::task::spawn_blocking(move || {
        let program = &shared.program;
        let target = program.goals.get(goal.0)?;
        let example = shared.example_bindings_for(goal);
        let ir = match example {
            Some(state) => &state.calls,
            None => shared.ir(goal)?.as_ref(),
        };
        let unavailable = |failure: &Failure| (example.is_some() || missing) && failure.error == Error::UnboundLocal;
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
                    out.spent = before_gate;
                    continue 'unit;
                }
                out.spent = total;
                let text = shared
                    .source
                    .get(cond.span.start..cond.span.end)
                    .unwrap_or_default()
                    .to_owned();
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
        Some(out)
    })
    .await
    .ok()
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

/// Drops the records of the bindings `lines` from `run.calls`: lines of arms not taken, which are not calls
/// (R-RUN-29). `records` maps each binding to its records, and is kept in step.
fn drop_lines(run: &mut GoalRun, records: &mut [(usize, usize)], lines: &[usize]) {
    if !lines.is_empty() {
        rebuild(
            run,
            records,
            |i, calls| if lines.contains(&i) { Vec::new() } else { calls },
        );
    }
}

/// Rebuilds `run.calls` binding by binding in source order, each binding's records replaced by what `f` makes of them;
/// `records` holds each binding's (first, count) in `run.calls`, and is kept in step.
fn rebuild(run: &mut GoalRun, records: &mut [(usize, usize)], mut f: impl FnMut(usize, Vec<CallRun>) -> Vec<CallRun>) {
    let mut old = std::mem::take(&mut run.calls).into_iter();
    for (i, (first, count)) in records.iter_mut().enumerate() {
        let calls = f(i, old.by_ref().take(*count).collect());
        (*first, *count) = (run.calls.len(), calls.len());
        run.calls.extend(calls);
    }
}

/// Where binding `i`'s record for item `index` (the only one, for a call that isn't a `for` binding's) is in
/// `run.calls`.
fn record(records: &[(usize, usize)], i: usize, index: Option<usize>) -> Option<usize> {
    let &(first, count) = records.get(i)?;
    let k = index.unwrap_or(0);
    (k < count).then_some(first + k)
}

#[cfg(test)]
mod run_limit_tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
    use super::*;

    use crate::{Lock, Store, Wasm};
    use serde_json::{Value as Json, json};
    use std::fs;
    use velme_builtins::limits::FUEL_PER_MS;
    use velme_builtins::{BUILTINS_VERSION, Number};
    use velme_check::calls;
    use velme_ir::IR_VERSION;
    use velme_test_support::ir_json::{binary, input, literal, local, number, numbers};
    use velme_test_support::{goal_id, install, program};

    const SOURCE: &str = "language: velme/0.3\n\ngoal Work(n: Number) -> Number:\n    plan: \"Divide 100 by n.\"\n\ngoal Main(xs: List<Number>) -> List<Number>:\n    call:\n        ys = for x in xs: Work(x)\n    plan: \"Return ys.\"\n\ngoal Small(text: Text) -> Number:\n    plan: \"Return one.\"\n\ngoal TraceMany(text: Text, xs: List<Number>) -> Number:\n    call:\n        ys = for x in xs: Small(text)\n    plan: \"Return one.\"\n\ngoal ReturnText(text: Text) -> Text:\n    plan: \"Return text.\"\n\ngoal BigOutputs(text: Text, xs: List<Number>) -> Number:\n    call:\n        ys = for x in xs: ReturnText(text)\n    plan: \"Return one.\"\n\ngoal Mid(n: Number, xs: List<Number>) -> List<Number>:\n    call:\n        ys = for x in xs: Work(x)\n    plan: \"Return ys.\"\n\ngoal Total(xss: List<List<Number>>) -> Number:\n    plan: \"Return one.\"\n\ngoal GateRoot(n: Number, xs: List<Number>) -> Number:\n    call:\n        when n > 0:\n            ys = for x in xs: Mid(x, xs)\n        otherwise:\n            ys = for x in xs: Mid(x, xs)\n        z = Total(ys)\n    plan: \"Return z.\"\n";
    const FILE: &str = "limits.velme";

    #[cfg(feature = "fetch")]
    #[test]
    fn p6s_gate_a1_secondary_for_assembly_note_masks_goal() {
        let goal = "AssembleCredential";
        let credentials = crate::FetchCredentials::new(
            Default::default(),
            std::collections::BTreeMap::from([("rates".into(), goal.into())]),
        );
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

    fn preflight_fixture() -> (Arc<Shared>, GoalId) {
        let source = "language: velme/0.3\n\ngoal Missing(n: Number) -> Number:\n    plan: \"Return n.\"\n\ngoal Pair(n: Number, other: Number) -> Number:\n    plan: \"Add the inputs.\"\n\ngoal Parent(n: Number) -> Number:\n    call:\n        unknown = Missing(n)\n        choose:\n            when sum(range(3)) < 0:\n                got = Missing(n)\n            when unknown > 0:\n                got = Missing(n)\n            otherwise:\n                got = Missing(n)\n        next = Pair(n, unknown)\n    plan: \"Return got.\"\n";
        let program = program(source);
        let id = goal_id(&program, "Parent");
        let membership = Arc::new(Membership::new(&program, source).expect("membership"));
        let calls =
            velme_ir::validate_calls(&program, id, calls(&program, id).expect("calls")).expect("validated calls");
        let options = Options::default();
        let shared = Arc::new(Shared {
            program,
            source: source.to_owned(),
            registry: Registry::of(Default::default()),
            origin: Instant::now(),
            watchdog: Arc::new(Watchdog::start(&options)),
            rebuild_budget: None,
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
            backend: options.backend,
            preview_send: false,
            live_send: None,
            send_gate_closure: Mutex::new(None),
            next_send_encounter: AtomicUsize::new(0),
            preview_ended: AtomicBool::new(false),
            effects: options.effects,
            #[cfg(feature = "fetch")]
            fetch_credentials: options.fetch_credentials,
            writes: None,
            membership,
            meter: Mutex::default(),
            events: Mutex::default(),
            record_policy: options.record_policy,
            keep_events: false,
            record_events: false,
            #[cfg(feature = "fetch")]
            record_suppression: Mutex::default(),
            test_delay_mid: 0,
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
            binding: "x".to_owned(),
            callee: child.goal.clone(),
            wave: 1,
            index: None,
            args: Vec::new(),
            run: Some(child),
        });
        assert_eq!(verification_abort(&root).map(|d| d.code), Some(Code::InternalError));
    }

    #[test]
    fn p6x_gate_f1_unbound_condition_restores_fuel_and_memory() {
        let (shared, goal) = preflight_fixture();
        let runtime = Builder::new_current_thread().build().expect("runtime");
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

        let opened = runtime
            .block_on(open(
                &shared,
                goal,
                Limits::SYSTEM,
                before,
                &inputs,
                &values,
                (vec![Unit::Gate(0)], false),
            ))
            .expect("opened wave");
        assert!(opened.failed.is_none());
        assert!(opened.gates.is_empty());
        assert!(opened.starts.is_empty());
        assert_eq!(opened.spent, before);
    }

    #[test]
    fn p6x_gate_r1_preflight_keeps_spent_and_opens_independent_work_after_a_gate_failure() {
        let (shared, goal) = preflight_fixture();
        let runtime = Builder::new_current_thread().build().expect("runtime");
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
        let opened = runtime
            .block_on(open(
                &shared,
                goal,
                limits,
                before,
                std::slice::from_ref(&input),
                &[None, None, None],
                (vec![Unit::Gate(0), Unit::Call(binding)], false),
            ))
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
        let runtime = Builder::new_current_thread().build().expect("runtime");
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
        let opened = runtime
            .block_on(open(
                &shared,
                goal,
                limits,
                before,
                &inputs,
                &[None, None, None],
                (vec![Unit::Call(binding)], false),
            ))
            .expect("opened wave");
        assert_eq!(
            opened.failed.expect("argument failed before the unbound read").code,
            Code::BudgetExceeded
        );
        assert!(opened.starts.is_empty());
    }

    fn fixture(name: &str) -> (Program, Registry) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/run-limits")
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("project directory");
        let program = program(SOURCE);
        for (name, inputs, output, body) in [
            (
                "Work",
                json!([["n", number()]]),
                number(),
                binary("div", literal(100), input("n")),
            ),
            ("Main", json!([["xs", numbers()]]), numbers(), local("ys")),
            (
                "Mid",
                json!([["n", number()], ["xs", numbers()]]),
                numbers(),
                local("ys"),
            ),
            (
                "Total",
                json!([["xss", {"t":"List", "of": numbers()}]]),
                number(),
                literal(1),
            ),
            (
                "GateRoot",
                json!([["n", number()], ["xs", numbers()]]),
                number(),
                local("z"),
            ),
            ("Small", json!([["text", {"t":"Text"}]]), number(), literal(1)),
            (
                "TraceMany",
                json!([["text", {"t":"Text"}], ["xs", numbers()]]),
                number(),
                literal(1),
            ),
            (
                "ReturnText",
                json!([["text", {"t":"Text"}]]),
                json!({"t":"Text"}),
                input("text"),
            ),
            (
                "BigOutputs",
                json!([["text", {"t":"Text"}], ["xs", numbers()]]),
                number(),
                literal(1),
            ),
        ] {
            let calls = calls(&program, goal_id(&program, name)).expect("calls");
            let ir = json!({"effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": name,
                "types": {}, "domains": {}, "inputs": inputs, "output": output, "calls": calls, "body": body});
            install(&dir, FILE, &program, &ir.to_string());
        }
        let id = goal_id(&program, "Main");
        let lock = Lock::read(&dir).expect("lock").expect("a lock");
        let registry = Registry::load(&program, id, FILE, &lock, &Store::new(&dir)).expect("registry");
        (program, registry)
    }

    fn run_fixture(program: &Program, registry: &Registry, options: Options, values: &[i64]) -> GoalRun {
        let values = Value::list(values.iter().map(|n| Value::from(Number::from(*n))).collect());
        run_goal(
            program,
            goal_id(program, "Main"),
            SOURCE,
            registry,
            vec![values],
            options,
        )
    }

    fn without_time(value: &Json) -> Json {
        match value {
            Json::Object(fields) => Json::Object(
                fields
                    .iter()
                    .filter(|(k, _)| !k.ends_with("_us") && *k != "stopped_by")
                    .map(|(k, v)| (k.clone(), without_time(v)))
                    .collect(),
            ),
            Json::Array(items) => Json::Array(items.iter().map(without_time).collect()),
            other => other.clone(),
        }
    }

    /// A clock one second further on at each reading.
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
                ..Options::default()
            };
            let mut meter = RunMeter {
                watchdog: Some(Arc::new(Watchdog::start(&options))),
                fuel_limit,
                ..RunMeter::default()
            };
            assert!(meter.charge_fuel(1), "the body finishes while the watchdog is live");
            let meter = VerificationMeter {
                meter,
                goal: "Root".into(),
                span: Span::default(),
            };
            let diagnostic = meter
                .finish_checks(0)
                .expect_err("the watchdog fires before the example closes");
            assert_eq!(diagnostic.code, expected);
        }
    }

    /// P4 gate R2: once the watchdog has fired no run counter counts. Each refuses without counting and without
    /// stopping the run, though every one would cross its limit here, so the run can only end as the timeout (D-207).
    #[test]
    fn p4_gate_r2_no_counter_counts_once_the_watchdog_has_fired() {
        let options = Options {
            clock: Arc::new(Seconds::default()),
            max_wall_clock: Duration::from_millis(1),
            ..Options::default()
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

    #[test]
    fn ac_run_26_fuel_stop_outranks_failure_across_jobs_and_backends() {
        let (program, registry) = fixture("fuel");
        let wasm = Arc::new(Wasm::new(None));
        let mut expected = None;
        for backend in [Backend::Interp, Backend::Wasm(Arc::clone(&wasm)), Backend::Auto(wasm)] {
            for jobs in [1, 8] {
                let options = Options {
                    backend: backend.clone(),
                    jobs,
                    test_limits: (1, u64::MAX),
                    ..Options::default()
                };
                let run = run_fixture(&program, &registry, options, &[0, 1, 2, 3, 4, 5]);
                let errors = run.result().expect_err("whole-run limit");
                assert_eq!(errors[0].code, Code::RunLimitExceeded);
                assert!(errors[0].notes.is_empty());
                assert_eq!(run.stopped_by.as_ref().map(|s| s.0.as_str()), Some("max_run_fuel"));
                let trace = run.trace(FILE).to_json();
                assert_eq!(trace["stopped"], true);
                assert_eq!(trace["goal"]["calls"], json!([]));
                assert_eq!(trace["goal"]["checks"], json!([]));
                let stable = without_time(&trace);
                if let Some(expected) = &expected {
                    assert_eq!(&stable, expected);
                } else {
                    expected = Some(stable);
                }
            }
        }
    }

    // P4d2 review F1 and F2: the first stopped wave fixes root costs and retains its evaluated gate.
    #[test]
    fn ac_run_26_stopped_nested_wave_keeps_root_cost_and_gate_across_jobs() {
        let (program, _) = fixture("nested-waves");
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/run-limits/nested-waves");
        let goal = goal_id(&program, "GateRoot");
        let lock = Lock::read(&dir).expect("lock").expect("a lock");
        let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(&dir)).expect("registry");
        let mut expected = None;
        let mut jitter = 0x91e1_0da5_u64;
        for (iteration, jobs) in (0..100).flat_map(|i| [1, 8].map(|jobs| (i, jobs))) {
            jitter ^= jitter << 13;
            jitter ^= jitter >> 7;
            jitter ^= jitter << 17;
            let options = Options {
                jobs,
                test_delay_mid: if jobs == 1 {
                    0
                } else if iteration == 0 {
                    20
                } else {
                    1 + jitter % 5
                },
                test_limits: (1, u64::MAX),
                ..Options::default()
            };
            let xs = Value::list((1_i64..=3).map(|n| Value::from(Number::from(n))).collect());
            let run = run_goal(
                &program,
                goal,
                SOURCE,
                &registry,
                vec![Value::from(Number::from(1_i64)), xs],
                options,
            );
            let diagnostic = run.result().expect_err("limit").remove(0);
            assert_eq!(diagnostic.code, Code::RunLimitExceeded);
            // P4d2 review F4 and F5: the diagnostic identifies the root and uses the reference wording.
            assert_eq!(diagnostic.span, program.goals[goal.0].span);
            assert!(
                diagnostic
                    .help
                    .as_deref()
                    .expect("help")
                    .contains("or a goal's `budget calls=`; the four run counters")
            );
            let trace = run.trace(FILE).to_json();
            assert_eq!(trace["stopped"], true);
            assert_eq!(trace["goal"]["gates"].as_array().expect("evaluated gate").len(), 1);
            let stable = without_time(&trace);
            if let Some(expected) = &expected {
                assert_eq!(&stable, expected);
            } else {
                expected = Some(stable);
            }
        }
    }

    #[derive(Debug)]
    struct FuelClock(Arc<AtomicU64>);
    impl Clock for FuelClock {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::Relaxed).min(1) * (MAX_RUN_FUEL / FUEL_PER_MS))
        }
    }

    #[test]
    fn gate_f1_final_debit_aborts_staged_write_unless_a_cap_already_latched() {
        let source = "goal Save() -> OutputFile:\n    effects write\n    plan: \"Save hello.\"\n    check:\n        - result.text == \"hello\"\n";
        let program = program(source);
        let goal = goal_id(&program, "Save");
        let mut ir = serde_json::to_value(velme_ir::wired_goal(&program, goal, Vec::new()).expect("goal")).expect("IR");
        let path = "out/hello.txt";
        ir["body"] = json!({
            "kind": "record", "type": "OutputFile",
            "fields": {
                "path": {"kind": "literal", "type": {"t": "Text"}, "value": path},
                "text": {"kind": "literal", "type": {"t": "Text"}, "value": "hello"}
            }
        });
        let config = crate::ProjectConfig::parse("[effects]\nwrite = [\"out\"]\n", "velme.toml")
            .expect("write grant")
            .effects;
        for backend in [Backend::Interp, Backend::Wasm(Arc::new(Wasm::new(None)))] {
            for (write_max_files, code) in [(1, Code::Timeout), (0, Code::RunLimitExceeded)] {
                let dir = tempfile::tempdir().expect("project");
                install(dir.path(), FILE, &program, &ir.to_string());
                let lock = Lock::require(dir.path()).expect("lock");
                let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(dir.path())).expect("registry");
                let fuel = Arc::new(AtomicU64::new(0));
                let mut options = Options {
                    backend: backend.clone(),
                    clock: Arc::new(FuelClock(Arc::clone(&fuel))),
                    max_wall_clock: Duration::from_millis(1),
                    test_fuel_clock: Some(Arc::clone(&fuel)),
                    ..Options::default()
                }
                .with_effects(Arc::new(Grants::new(config.clone(), dir.path().to_path_buf())), 0, 0);
                options.effect_limits.write_max_files = write_max_files;
                let run = run_goal(&program, goal, source, &registry, Vec::new(), options);
                assert_eq!(run.result().expect_err("aborted run")[0].code, code);
                assert!(fuel.load(Ordering::Relaxed) > 0, "clock expired at the only fuel debit");
                if code == Code::Timeout {
                    assert_eq!(run.checks.len(), 1);
                    assert!(run.checks[0].passed);
                    assert_eq!(run.staged[0].0, path);
                } else {
                    assert_eq!(run.stopped_by.expect("latched cap").0, "write_max_files");
                }
                assert!(run.saved.is_empty());
                assert!(!dir.path().join(path).exists(), "aborted run committed {path}");
            }
        }
    }

    // P4d2 review F3: one injected fuel unit represents the real whole-run fuel limit.
    #[test]
    fn ac_run_27_fuel_clock_reaches_run_limit_before_watchdog() {
        let (program, registry) = fixture("clock");
        let fuel = Arc::new(AtomicU64::new(0));
        let options = Options {
            clock: Arc::new(FuelClock(Arc::clone(&fuel))),
            test_fuel_clock: Some(Arc::clone(&fuel)),
            test_limits: (1, u64::MAX),
            ..Options::default().with_jobs(1)
        };
        let run = run_fixture(&program, &registry, options, &[1, 2, 3]);
        assert_eq!(run.result().expect_err("limit")[0].code, Code::RunLimitExceeded);
        assert!(fuel.load(Ordering::Relaxed) > 1);
        assert!(FuelClock(fuel).now() < Duration::from_millis(MAX_WALL_CLOCK_MS));
    }

    #[test]
    fn ac_run_44_output_stop_is_identical_across_jobs_and_backends() {
        let (program, _) = fixture("output");
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/run-limits/output");
        let goal = goal_id(&program, "BigOutputs");
        let lock = Lock::read(&dir).expect("lock").expect("a lock");
        let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(&dir)).expect("registry");
        let text = Value::text(&"x".repeat(1024 * 1024 - 2));
        let items = Value::list((0..300).map(|_| Value::from(Number::from(1_i64))).collect());
        let wasm = Arc::new(Wasm::new(None));
        let mut expected = None;
        for backend in [Backend::Interp, Backend::Wasm(Arc::clone(&wasm)), Backend::Auto(wasm)] {
            for jobs in [1, 8] {
                let options = Options {
                    backend: backend.clone(),
                    jobs,
                    test_limits: (
                        u64::MAX,
                        if matches!(backend, Backend::Interp) {
                            MAX_RUN_OUTPUT_BYTES
                        } else {
                            3 * 1024 * 1024
                        },
                    ),
                    ..Options::default()
                };
                let run = run_goal(
                    &program,
                    goal,
                    SOURCE,
                    &registry,
                    vec![text.clone(), items.clone()],
                    options,
                );
                assert_eq!(run.result().expect_err("limit")[0].code, Code::RunLimitExceeded);
                assert_eq!(
                    run.stopped_by.as_ref().map(|s| s.0.as_str()),
                    Some("max_run_output_bytes")
                );
                let trace = without_time(&run.trace(FILE).to_json());
                if let Some(expected) = &expected {
                    assert_eq!(&trace, expected);
                } else {
                    expected = Some(trace);
                }
            }
        }
    }

    #[test]
    fn ac_run_45_trace_cut_is_stable_across_jobs_and_backends() {
        let (program, _) = fixture("trace");
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/run-limits/trace");
        let goal = goal_id(&program, "TraceMany");
        let lock = Lock::read(&dir).expect("lock").expect("a lock");
        let registry = Registry::load(&program, goal, FILE, &lock, &Store::new(&dir)).expect("registry");
        let text = Value::text(&"x".repeat(1024 * 1024 - 2));
        let items = Value::list((0..300).map(|_| Value::from(Number::from(1_i64))).collect());
        let wasm = Arc::new(Wasm::new(None));
        let mut expected = None;
        for backend in [Backend::Interp, Backend::Wasm(Arc::clone(&wasm)), Backend::Auto(wasm)] {
            for jobs in [1, 8] {
                let options = Options {
                    backend: backend.clone(),
                    jobs,
                    ..Options::default()
                };
                let run = run_goal(
                    &program,
                    goal,
                    SOURCE,
                    &registry,
                    vec![text.clone(), items.clone()],
                    options,
                );
                assert_eq!(run.result(), Ok(Value::from(Number::from(1_i64))));
                let trace = run.trace(FILE).goal_json_with_limit(3 * 1024 * 1024);
                let calls = trace["calls"].as_array().expect("calls");
                assert_eq!(calls.len(), 300);
                let first = calls
                    .iter()
                    .position(|call| {
                        call["args"][0].get("truncated").is_some()
                            || call["run"]["inputs"][0].get("truncated").is_some()
                    })
                    .expect("cut");
                assert!(calls[299]["args"][0]["truncated"] == true);
                if let Some(expected) = expected {
                    assert_eq!(first, expected);
                } else {
                    expected = Some(first);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "sched_effects_tests.rs"]
mod effects_tests;
