//! The wave scheduler (`runtime/30` §2 Scheduler, §4, §5): runs a goal's calls wave by wave on Tokio, each wave's calls
//! at the same time, and applies D-9 when one fails. Results and failures are in source order, never in the order
//! things finished, so a run is the same for every `--jobs` (R-RUN-07, R-RUN-12). Every invocation leaves a
//! [`GoalRun`], the record a trace is made from (§8).

use std::sync::Arc;
use std::time::Duration;

use velme_builtins::Value;
use velme_builtins::limits::MAX_WALL_CLOCK_MS;
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_ir::ValidIr;
use velme_sema::hir::{GoalId, Program};
use velme_synth::{SystemWallClock, WallClock};

use crate::backend::Backend;
use crate::clock::{Clock, RebuildBudget, SystemClock, Watchdog};
use crate::effects::EffectLimits;
use crate::mutation::BranchObserver;
use crate::registry::Registry;
use crate::scope::{Capability, CommitError, Grants, Refusal, out_of_scope};
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use velme_runtime_core::sched as core;
pub(crate) use velme_runtime_core::sched::VerificationMeter;
pub use velme_runtime_core::sched::{CallRun, CallStatus, CheckRun, Failed, GateRun, GoalRun, NotTaken, Timing};

/// Stack of each thread that evaluates a goal, as the CLI's is: the limits bound how deep evaluation and value
/// rendering recurse, and a blocking-pool thread's default stack is smaller than that needs on some platforms.
pub(crate) const EVAL_STACK: usize = 64 * 1024 * 1024;

/// How a run is scheduled and watched.
#[derive(Debug, Clone)]
pub struct Options {
    /// Optional operation-local evidence (D-347).
    pub evidence: Option<velme_runtime_core::trust::Observations>,
    /// Whether send preparation uses recorded authority.
    pub replaying: bool,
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
    /// Inject whole-run fuel and retained-output limits for differential tests (AC-RUN-67).
    #[cfg(any(test, feature = "test-scheduler-limits"))]
    pub test_limits: (u64, u64),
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
            evidence: None,
            replaying: false,
            effects: Arc::new(velme_runtime_core::effects::DenyEffectHandler),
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
            #[cfg(any(test, feature = "test-scheduler-limits"))]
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

use std::future::Future;
#[cfg(any(test, feature = "test-scheduler-limits"))]
use velme_builtins::limits::{MAX_RUN_FUEL, MAX_RUN_OUTPUT_BYTES};
use velme_interp::{Error, Failure, Spent};
#[cfg(test)]
use velme_ir::ValidCalls;
use velme_runtime_core::files::{Publication, RunFiles, StagedFile};
use velme_runtime_core::leaf::{LeafCall, LeafInvoker, ObservedBody};
#[cfg(test)]
use velme_runtime_core::wave::CallPosition;
use velme_runtime_core::wave::{Wave, WaveExecutor, WaveOutcomes, WaveRunError};

impl velme_runtime_core::clock::WatchdogOptions for Options {
    fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }
    fn wall_limit(&self) -> Duration {
        self.max_wall_clock
    }
}

impl Options {
    pub(crate) fn executor(&self) -> Arc<TokioWaveExecutor> {
        Arc::new(TokioWaveExecutor {
            #[cfg(test)]
            delay_mid: self.test_delay_mid,
            #[cfg(test)]
            completion_order: None,
        })
    }

    /// Resolve the same ceilings passed to the portable scheduler.
    pub fn locked_trust(&self, goal: &velme_sema::hir::Goal, version: &str) -> velme_runtime_core::trust::Trust {
        velme_runtime_core::trust::Trust::for_run(goal, version, &self.portable())
    }

    pub(crate) fn portable(&self) -> core::Options {
        let mut options = core::Options::new(
            Arc::clone(&self.clock),
            Arc::new(SystemClock::default()),
            Arc::clone(&self.wall_clock),
        );
        options.evidence = self.evidence.clone();
        options.replaying = self.replaying;
        options.jobs = self.jobs;
        options.max_wall_clock = self.max_wall_clock;
        options.leaf = Arc::new(self.backend.clone());
        options.effects = Arc::clone(&self.effects);
        #[cfg(feature = "fetch")]
        {
            options.fetch_credentials = self
                .fetch_credentials
                .clone()
                .map(|credentials| Arc::new(credentials) as _);
        }
        options.effect_limits = self.effect_limits;
        options.preview_send_limit = self.preview_send_limit;
        options.live_send = self.live_send.clone();
        options.writes = self.writes.clone().map(|grants| {
            Arc::new(NativeFiles {
                replaying: self.replaying,
                grants,
                #[cfg(feature = "fetch")]
                credentials: self.fetch_credentials.clone(),
            }) as _
        });
        options.commit_writes = self.commit_writes;
        options.run_seed = self.run_seed;
        options.now_ms = self.now_ms;
        options.record_policy = self.record_policy;
        options.keep_events = self.keep_events;
        options.record_events = self.record_events;
        #[cfg(any(test, feature = "test-scheduler-limits"))]
        {
            options.limits = self.test_limits;
        }
        #[cfg(test)]
        {
            options.test_fuel_clock = self.test_fuel_clock.clone();
        }
        options
    }
}

#[derive(Debug)]
struct NativeFiles {
    replaying: bool,
    grants: Arc<Grants>,
    #[cfg(feature = "fetch")]
    credentials: Option<crate::FetchCredentials>,
}

impl RunFiles for NativeFiles {
    fn stage_path(&self, path: &str, goal: &str, span: Span) -> Result<String, Diagnostic> {
        self.grants
            .check(Capability::Write, path)
            .map(|checked| checked.text)
            .map_err(|refusal| out_of_scope("save", path, Capability::Write, refusal).diagnostic(goal, span))
    }

    fn staged(&self, files: &[StagedFile]) {
        let mode = if self.replaying { "replayed" } else { "live" };
        for (path, _) in files {
            self.grants.staged(path, mode);
        }
    }

    fn publish(
        &self,
        files: &[StagedFile],
        goal: &str,
        span: Span,
        for_send: bool,
        stopped: &velme_builtins::effect::StopCheck<'_>,
    ) -> Publication {
        let (state, result) = if for_send {
            let (state, result) = self.grants.commit_for_send(files, stopped);
            (Some(state), result)
        } else {
            (None, self.grants.commit(files))
        };
        match result {
            Ok(saved) => Publication {
                state,
                saved,
                failed: None,
            },
            Err(error) => {
                #[cfg(feature = "fetch")]
                let redacted = self.credentials.as_ref().map(|credentials| {
                    let show = |text: &str| credentials.redact(text).into_owned();
                    commit_diagnostic(&show(goal), span, &error, &show)
                });
                #[cfg(not(feature = "fetch"))]
                let redacted = None;
                let (diagnostic, saved) = commit_failure(goal, span, error);
                Publication {
                    state,
                    saved,
                    failed: Some((diagnostic, redacted)),
                }
            }
        }
    }
}

impl LeafInvoker for Backend {
    fn invoke(&self, call: LeafCall<'_>) -> (Result<Value, Diagnostic>, Spent) {
        crate::backend::eval_leaf_after_effects(
            self,
            call.target,
            call.ir,
            call.inputs,
            call.limits,
            call.spent,
            call.interrupt,
            (call.effects, call.path),
        )
    }
}

impl LeafInvoker for BranchObserver {
    fn invoke(&self, call: LeafCall<'_>) -> (Result<Value, Diagnostic>, Spent) {
        let budget = velme_interp::Budget::new(call.limits)
            .after(call.spent)
            .watched(call.interrupt);
        let (value, spent) = velme_interp::run_measured_probed_with_effects(
            call.ir,
            call.inputs,
            call.bindings,
            budget,
            call.effects.as_deref(),
            &call.path,
            &mut *self.probe(),
        );
        (
            value.map_err(|error| error.diagnostic(&call.target.name, call.target.span)),
            spent,
        )
    }
}

impl ObservedBody for BranchObserver {
    fn ir(&self) -> &ValidIr {
        self.ir()
    }
}

pub(crate) struct VerificationCase {
    pub candidate: Option<Arc<ValidIr>>,
    pub observer: Option<Arc<BranchObserver>>,
    pub watchdog: Arc<Watchdog>,
}

pub(crate) struct TokioWaveExecutor {
    #[cfg(test)]
    delay_mid: u64,
    #[cfg(test)]
    completion_order: Option<Arc<TestCompletionOrder>>,
}

#[cfg(test)]
#[derive(Default)]
struct TestCompletionOrder {
    positions: std::sync::Mutex<Vec<CallPosition>>,
    completed: std::sync::Condvar,
}

impl WaveExecutor for TokioWaveExecutor {
    fn run<T: Send>(&self, jobs: usize, work: impl Future<Output = T> + Send) -> Result<T, WaveRunError> {
        let run = || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .max_blocking_threads(jobs.max(1))
                .thread_stack_size(EVAL_STACK)
                .build()
                .map_err(|_| WaveRunError::Unavailable)?;
            Ok(runtime.block_on(work))
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::scope(|scope| scope.spawn(run).join().map_err(|_| WaveRunError::Unavailable)?)
        } else {
            run()
        }
    }

    async fn execute(&self, wave: Wave) -> WaveOutcomes {
        if wave.is_ordered() {
            return wave.run_serial().await;
        }
        let mut children = tokio::task::JoinSet::new();
        for (position, child) in wave.into_calls() {
            children.spawn(async move { (position, child.await) });
        }
        let mut outcomes = WaveOutcomes::default();
        while let Some(child) = children.join_next().await {
            match child {
                Ok(child) => {
                    #[cfg(test)]
                    if let Some(order) = &self.completion_order {
                        order.positions.lock().unwrap_or_else(|e| e.into_inner()).push(child.0);
                        order.completed.notify_one();
                    }
                    outcomes.completed.push(child);
                }
                Err(_) => outcomes.lost = true,
            }
        }
        outcomes
    }

    async fn blocking<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        tokio::task::spawn_blocking(work).await.ok()
    }

    #[cfg(test)]
    async fn before_invocation(&self, goal: &str, inputs: &[Value]) {
        if goal != "Mid" || inputs.first() != Some(&Value::from(velme_builtins::Number::from(2_i64))) {
            return;
        }
        if let Some(order) = &self.completion_order {
            let order = Arc::clone(order);
            let _ = self
                .blocking(move || {
                    // Let Later finish first. Bound the wait so a missing sibling fails the assertion.
                    let positions = order.positions.lock().unwrap_or_else(|e| e.into_inner());
                    let _wait = order
                        .completed
                        .wait_timeout_while(positions, Duration::from_secs(1), |positions| {
                            !positions.contains(&(1, None))
                        });
                })
                .await;
        } else if self.delay_mid > 0 {
            let delay = self.delay_mid;
            let _ = self
                .blocking(move || std::thread::sleep(Duration::from_millis(delay)))
                .await;
        }
    }
}

/// Runs a checked goal using the native host.
pub fn run_goal(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
) -> GoalRun {
    core::run_goal(
        &options.executor(),
        program,
        goal,
        source,
        registry.core(),
        inputs,
        options.portable(),
    )
}

/// Runs a checked goal and returns its peak leaf concurrency.
pub fn run_goal_peak(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
) -> (GoalRun, usize) {
    core::run_goal_peak(
        &options.executor(),
        program,
        goal,
        source,
        registry.core(),
        inputs,
        options.portable(),
    )
}

/// Runs a goal with its root checks left to the caller.
pub fn run_goal_unchecked(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
) -> GoalRun {
    core::run_goal_unchecked(
        &options.executor(),
        program,
        goal,
        source,
        registry.core(),
        inputs,
        options.portable(),
    )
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
    core::run_verification_case(
        &options.executor(),
        program,
        goal,
        source,
        registry.core(),
        inputs,
        options.portable(),
        core::VerificationCase {
            candidate: case.candidate,
            observer: case
                .observer
                .map(|observer| observer as Arc<dyn velme_runtime_core::leaf::ObservedBody>),
            watchdog: case.watchdog,
        },
    )
}

pub(crate) fn run_rebuild_answer(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
    budget: Arc<RebuildBudget>,
) -> Option<Value> {
    core::run_rebuild_answer(
        &options.executor(),
        program,
        goal,
        source,
        registry.core(),
        inputs,
        options.portable(),
        budget,
    )
}

#[cfg(test)]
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
    core::run_example_bindings(
        &options.executor(),
        program,
        goal,
        source,
        registry.core(),
        inputs,
        options.portable(),
        calls,
        watchdog,
    )
}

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

#[cfg(test)]
mod run_limit_tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
    use super::*;
    use std::sync::atomic::Ordering;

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

    #[test]
    fn serial_wave_matches_native_admission() {
        use crate::verification::tests::registry as test_registry;
        use velme_runtime_core::wave::SerialWaveExecutor;
        use velme_synth::VerificationEffects;

        let source = "goal Mid(n: Number) -> Number:\n    plan: \"Divide by n minus two.\"\n\ngoal Later(n: Number) -> Number:\n    plan: \"Divide by n minus two.\"\n\ngoal Parent(n: Number) -> Number:\n    call:\n        first = Mid(n)\n        second = Later(n)\n        sibling = Later(1)\n    plan: \"Return the sibling.\"\n";
        let program = program(source);
        let divide = binary("div", literal(100), binary("sub", input("n"), literal(2)));
        let registry = test_registry(
            &program,
            &[
                ("Mid", Some(divide.clone())),
                ("Later", Some(divide)),
                ("Parent", Some(local("sibling"))),
            ],
        );
        let goal = goal_id(&program, "Parent");
        let options = Options {
            jobs: 4,
            ..Options::default()
        };
        let serial = Arc::new(SerialWaveExecutor);
        let completion_order = Arc::new(TestCompletionOrder::default());
        let native_executor = Arc::new(TokioWaveExecutor {
            delay_mid: 0,
            completion_order: Some(Arc::clone(&completion_order)),
        });
        let inputs = vec![Value::from(Number::from(2_i64))];
        let native = core::run_goal(
            &native_executor,
            &program,
            goal,
            source,
            registry.core(),
            inputs.clone(),
            options.portable(),
        );
        // Both failures were admitted, and Mid finishes after the later source-order failure.
        let failing_completions: Vec<_> = completion_order
            .positions
            .lock()
            .expect("native completion order")
            .iter()
            .copied()
            .filter(|(position, _)| *position < 2)
            .collect();
        assert_eq!(failing_completions, [(1, None), (0, None)]);
        let portable = core::run_goal(
            &serial,
            &program,
            goal,
            source,
            registry.core(),
            inputs,
            options.portable(),
        );
        for run in [&native, &portable] {
            let failure = run.outcome.as_ref().expect_err("both failing siblings were admitted");
            assert_eq!(failure.path(), ["Parent", "Mid"]);
            assert!(failure.diagnostics()[0].notes.iter().any(|note| note.contains("Later")));
            assert_eq!(
                run.calls.iter().map(CallRun::status).collect::<Vec<_>>(),
                [CallStatus::Failed, CallStatus::Failed, CallStatus::Ok]
            );
            assert!(run.calls.iter().all(|call| call.wave == 1));
        }
        assert_eq!((portable.fuel, portable.memory), (native.fuel, native.memory));
        assert_eq!(
            without_time(&portable.trace(FILE).to_json()),
            without_time(&native.trace(FILE).to_json())
        );

        #[derive(Debug)]
        struct NoIo;
        impl velme_builtins::effect::EffectHandler for NoIo {
            fn perform_with_stop(
                &self,
                _: &[velme_builtins::effect::InvocationStep],
                _: u64,
                _: &str,
                _: &[Value],
                _: &velme_builtins::effect::StopCheck<'_>,
            ) -> velme_builtins::effect::EffectOutcome {
                panic!("verification reached the live effect handler")
            }
        }

        let source = "goal Mid(n: Number) -> Number:\n    effects random\n    plan: \"Draw a seed.\"\n\ngoal Parent(xs: List<Number>) -> List<Number>:\n    effects random\n    call:\n        result = for x in xs: Mid(x)\n    plan: \"Return the seeds.\"\n";
        let program = Arc::new(velme_test_support::program(source));
        let registry = test_registry(
            &program,
            &[
                ("Mid", Some(json!({"kind":"effect","op":"fresh_seed","args":[]}))),
                ("Parent", None),
            ],
        );
        let goal = goal_id(&program, "Parent");
        let options = Options {
            effects: Arc::new(NoIo),
            ..options
        };
        let inputs = vec![Value::list((1_i64..=3).map(|n| Value::from(Number::from(n))).collect())];
        let effects = VerificationEffects::Generated {
            contract_key: velme_ir::Fingerprint::of_bytes(b"wave parity"),
            case: 2,
            results: Arc::default(),
        };
        let (native, native_meter) = velme_runtime_core::verification::verify_run(
            &options.executor(),
            &program,
            goal,
            source,
            registry.core(),
            &options.portable(),
            inputs.clone(),
            &effects,
        )
        .expect("native verification");
        let (portable, portable_meter) = velme_runtime_core::verification::verify_run(
            &serial,
            &program,
            goal,
            source,
            registry.core(),
            &options.portable(),
            inputs,
            &effects,
        )
        .expect("serial verification");
        assert_eq!(native, portable);
        assert_eq!(native_meter.is_some(), portable_meter.is_some());
        let Value::List(values) = portable.result else {
            panic!("expected seeds")
        };
        assert_eq!(values.len(), 3);
        assert_ne!(values[0], values[1]);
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
                // P9d3 R1 F2. The watchdog can fire without latching a named cap.
                let log = velme_runtime_core::trust::Observations::default();
                options.evidence = Some(log.clone());
                options.effect_limits.write_max_files = write_max_files;
                let run = run_goal(&program, goal, source, &registry, Vec::new(), options);
                assert_eq!(run.result().expect_err("aborted run")[0].code, code);
                let mut trust = velme_runtime_core::trust::Trust::default();
                log.finish(&mut trust);
                assert!(trust.effects.is_none() && trust.grants.is_none());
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
