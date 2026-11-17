//! The wave scheduler (`runtime/30` §2 Scheduler, §4, §5): runs a goal's calls wave by wave on Tokio, each wave's calls
//! at the same time, and applies D-9 when one fails. Results and failures are in source order, never in the order
//! things finished, so a run is the same for every `--jobs` (R-RUN-07, R-RUN-12). Every invocation leaves a
//! [`GoalRun`], the record a trace is made from (§8).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::runtime::Builder;
use tokio::task::JoinSet;
use velme_builtins::Value;
use velme_builtins::limits::MAX_WALL_CLOCK_MS;
use velme_check::{Membership, Outside, Part, Refused};
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_interp::{Budget, Error, Failure, Interrupt, Limits, Spent};
use velme_ir::Fingerprint;
use velme_sema::hir::{Expr, ExprKind, GateForm, Goal, GoalId, GoalKind, Program};
use velme_synth::{SystemWallClock, WallClock};

use crate::backend::Backend;
use crate::clock::{Clock, SystemClock, Watchdog};
use crate::leaf::{Body, Progress, limits, run_body};
use crate::plan::{Unit, lines, steps, waves};
use crate::registry::Registry;

/// Stack of each thread that evaluates a goal, as the CLI's is: the limits bound how deep evaluation and value
/// rendering recurse, and a blocking-pool thread's default stack is smaller than that needs on some platforms.
const EVAL_STACK: usize = 64 * 1024 * 1024;

/// How a run is scheduled and watched.
#[derive(Debug, Clone)]
pub struct Options {
    /// The most goal bodies evaluated at once (`--jobs`, R-RUN-07); at least 1. It changes when things run, never what
    /// they produce.
    pub jobs: usize,
    /// The watchdog's clock, injectable so tests need no real time (`runtime/30` R-RUN-24, R-QA-02).
    pub clock: Arc<dyn Clock>,
    /// How long the whole run may take by that clock before the watchdog stops it with `VL0603`: `max_wall_clock`, 60 s
    /// (D-51). Only a safety net: the deterministic limits stop a run long before.
    pub max_wall_clock: Duration,
    /// The calendar clock for the time of each synth-log line (`compiler/22` R-SYNTH-23), injectable so tests read the
    /// log exactly.
    pub wall_clock: Arc<dyn WallClock>,
    /// What evaluates leaf goal bodies (`--backend`, `runtime/31` R-SBX-02): the interpreter unless `run`, `test` or
    /// `trace` asks otherwise, since build verification is the interpreter's (R-SBX-17).
    pub backend: Backend,
}

impl Default for Options {
    /// One job per available CPU, the host's clock and the system `max_wall_clock`.
    fn default() -> Self {
        Options {
            jobs: std::thread::available_parallelism().map_or(1, usize::from),
            clock: Arc::new(SystemClock::new()),
            max_wall_clock: Duration::from_millis(MAX_WALL_CLOCK_MS),
            wall_clock: Arc::new(SystemWallClock),
            backend: Backend::Interp,
        }
    }
}

impl Options {
    /// The same options with `jobs` workers.
    pub fn with_jobs(mut self, jobs: usize) -> Options {
        self.jobs = jobs;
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
    /// What the innermost goal reported: its failure, or every failed check in source order (R-CHK-09).
    diagnostics: Vec<Diagnostic>,
    /// The other calls that failed in the same wave, in source order (R-RUN-09).
    notes: Vec<String>,
}

impl Failed {
    fn new(goal: &str, diagnostics: Vec<Diagnostic>) -> Failed {
        Failed {
            path: vec![goal.to_owned()],
            diagnostics,
            notes: Vec::new(),
        }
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
    fn as_notes(&self, parent: &str) -> Vec<String> {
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
        notes.extend(self.notes.iter().cloned());
        notes
    }
}

/// Where a failure stands in its wave: its binding and, for a `for` binding's call, the item's index (R-RUN-30).
type At = (usize, Option<usize>);

/// What fails goal `name` when calls of a wave failed (D-9, R-RUN-09): the first failure in source order, among a `for`
/// binding's calls the lowest index first, and `own`, the goal's own failure assembling binding `i`'s list, at that
/// binding's position (R-RUN-30, D-194); the others are its notes. `None` if nothing failed.
fn first_failure(name: &str, failures: Vec<(At, Failed)>, own: Option<(usize, Diagnostic)>) -> Option<Failed> {
    let mut causes: Vec<(At, Result<Failed, Diagnostic>)> = failures
        .into_iter()
        .map(|(at, failed)| (at, Ok(failed)))
        .chain(own.map(|(i, diagnostic)| ((i, None), Err(diagnostic))))
        .collect();
    causes.sort_by_key(|(at, _)| *at);
    let mut causes = causes.into_iter().map(|(_, cause)| cause);
    let mut failed = match causes.next()? {
        Ok(first) => {
            let mut path = vec![name.to_owned()];
            path.extend(first.path);
            Failed {
                path,
                diagnostics: first.diagnostics,
                notes: first.notes,
            }
        }
        Err(diagnostic) => Failed::new(name, vec![diagnostic]),
    };
    for cause in causes {
        match cause {
            Ok(other) => failed.notes.extend(other.as_notes(name)),
            Err(diagnostic) => failed.notes.push(format!(
                "`{name}` also failed: {} [{}]",
                diagnostic.message,
                diagnostic.code.as_str()
            )),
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
}

impl GoalRun {
    /// A run of `goal` that has not got anywhere: an internal error until something else is known.
    fn unstarted(goal: &str, kind: GoalKind) -> GoalRun {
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
    /// How many goal bodies are being evaluated now, and the most there have been at once.
    in_flight: AtomicUsize,
    peak: AtomicUsize,
    /// The goal whose own checks are not run (verification runs them, `compiler/22` §6).
    unchecked: Option<GoalId>,
    backend: Backend,
    /// The program's domains, for the requested goal's input walk and every output walk (`runtime/30` R-RUN-26–28).
    membership: Arc<Membership>,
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
    run_goal_with(program, goal, source, registry, inputs, options, false)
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
    run_goal_with(program, goal, source, registry, inputs, options, true).0
}

fn run_goal_with(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    inputs: Vec<Value>,
    options: Options,
    unchecked: bool,
) -> (GoalRun, usize) {
    let name = program.goals.get(goal.0).map_or("", |g| g.name.as_str());
    let runtime = Builder::new_current_thread()
        .max_blocking_threads(options.jobs.max(1))
        .thread_stack_size(EVAL_STACK)
        .build();
    let (Ok(runtime), Ok(membership)) = (runtime, Membership::new(program, source)) else {
        let kind = program.goals.get(goal.0).map_or(GoalKind::Leaf, |g| g.kind);
        return (GoalRun::unstarted(name, kind), 0);
    };
    let shared = Arc::new(Shared {
        program: program.clone(),
        source: source.to_owned(),
        registry: registry.clone(),
        origin: Instant::now(),
        watchdog: Arc::new(Watchdog::start(&options)),
        in_flight: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        unchecked: unchecked.then_some(goal),
        backend: options.backend.clone(),
        membership: Arc::new(membership),
    });
    let run = runtime.block_on(invocation(Arc::clone(&shared), goal, inputs, true));
    (run, shared.peak.load(Ordering::SeqCst))
}

impl Shared {
    /// Whether the run has been going longer than `max_wall_clock` by its clock (`runtime/30` R-RUN-24, D-10).
    fn timed_out(&self) -> bool {
        self.watchdog.timed_out()
    }
}

/// The watchdog as the interpreter sees it: asked every so often, it says whether the run is out of time.
fn watchdog(shared: &Shared) -> Interrupt {
    shared.watchdog.interrupt()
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
) -> Pin<Box<dyn Future<Output = GoalRun> + Send>> {
    Box::pin(invoke(shared, goal, inputs, entry))
}

async fn invoke(shared: Arc<Shared>, goal: GoalId, inputs: Vec<Value>, entry: bool) -> GoalRun {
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
        artifact: shared.registry.get(goal).map(|locked| locked.artifact),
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
    if shared.registry.get(goal).is_none() {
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
            // Arguments and conditions are evaluated first, so a wave or sub-wave starts only if all of it can; they are
            // the parent's expressions, so they run on the pool with its bodies and spend the parent's fuel.
            let Some(opened) = open(&shared, goal, limits, spent, &inputs, &values, work).await else {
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
            if let Some(diagnostic) = opened.failed {
                // The parent's own failure; a call of the wave that failed before it is a note.
                let mut failed = Failed::new(name, vec![diagnostic]);
                for (_, other) in &failures {
                    failed.notes.extend(other.as_notes(name));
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
            for (i, index, args) in opened.starts {
                let Some(binding) = target.bindings.get(i) else {
                    return run;
                };
                if let Some(call) = record(&records, i, index).and_then(|r| run.calls.get_mut(r)) {
                    call.args.clone_from(&args);
                }
                let (shared, callee) = (Arc::clone(&shared), binding.callee);
                children.spawn(async move { (i, index, invocation(shared, callee, args, false).await) });
            }
            // Every call of the wave runs to completion, whatever the others do (D-9); they finish in any order.
            let mut done = Vec::new();
            let mut lost = false;
            while let Some(joined) = children.join_next().await {
                match joined {
                    Ok(child) => done.push(child),
                    Err(_) => lost = true,
                }
            }
            done.sort_by_key(|(i, index, _)| (*i, *index));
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
                        let failed = first_failure(name, failures, Some(own)).unwrap_or_else(|| Failed::internal(name));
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
                    let uses = target.bindings.get(i).map(|b| used(b.exprs())).unwrap_or_default();
                    if uses.iter().any(|u| blocked.contains(u)) {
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
        if let Some(failed) = first_failure(name, failures, None) {
            return fail(&shared, run, started, failed);
        }
    }
    let bindings: Vec<Value> = values.into_iter().flatten().collect();
    let has_calls = !bindings.is_empty();
    run.bindings.clone_from(&bindings);
    if shared.timed_out() {
        return stop_timed_out(&shared, run, target.span, started);
    }
    let body = {
        let progress = Progress {
            spent,
            interrupt: Some(watchdog(&shared)),
            backend: shared.backend.clone(),
            membership: Some(Arc::clone(&shared.membership)),
        };
        let checked = shared.unchecked != Some(goal);
        let shared = Arc::clone(&shared);
        tokio::task::spawn_blocking(move || {
            let now = shared.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            shared.peak.fetch_max(now, Ordering::SeqCst);
            let start = shared.origin.elapsed();
            let result = match shared.registry.get(goal) {
                Some(locked) => run_body(
                    &shared.program,
                    goal,
                    &shared.source,
                    locked,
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
    match body {
        Ok((body, start, end)) => {
            run.fuel = body.fuel;
            run.memory = body.memory;
            run.checks = body.checks;
            run.outcome = body.result.map_err(|diagnostics| Failed::new(name, diagnostics));
            run.timing = Timing {
                start: if has_calls { started } else { start },
                end,
            };
        }
        Err(_) => run.timing = Timing::default(),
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
    /// The parent's own failure, if an argument or condition failed: then nothing of it starts.
    failed: Option<Diagnostic>,
    /// What the invocation has spent in all.
    spent: Spent,
}

/// Evaluates `work` of `goal`'s invocation, after `spent`, in source order: a call's arguments; a conditional block's
/// conditions up to the first true one, then its taken arm's first sub-wave's arguments, since that sub-wave starts
/// with the wave (R-RUN-29). It stops at the first failure. `None` for a bug of ours.
async fn open(
    shared: &Arc<Shared>,
    goal: GoalId,
    limits: Limits,
    spent: Spent,
    inputs: &[Value],
    values: &[Option<Value>],
    work: Vec<Unit>,
) -> Option<Opened> {
    let shared = Arc::clone(shared);
    let (inputs, values) = (inputs.to_vec(), values.to_vec());
    let interrupt = watchdog(&shared);
    tokio::task::spawn_blocking(move || {
        let program = &shared.program;
        let (target, locked) = (program.goals.get(goal.0)?, shared.registry.get(goal)?);
        let mut out = Opened {
            starts: Vec::new(),
            loops: Vec::new(),
            gates: Vec::new(),
            failed: None,
            spent,
        };
        let budget = |spent: Spent| Budget::new(limits).after(spent).watched(Some(interrupt.clone()));
        // A call's arguments; a `for` binding's list, then each item's arguments, one call per item (R-RUN-30).
        let args = |i: usize, out: &mut Opened| {
            let each = target.bindings.get(i).is_some_and(|b| b.each.is_some());
            let (calls, total) = if each {
                velme_interp::for_args(&locked.ir, i, &inputs, &values, budget(out.spent))
            } else {
                let (args, total) = velme_interp::call_args(&locked.ir, i, &inputs, &values, budget(out.spent));
                (args.map(|args| vec![args]), total)
            };
            out.spent = total;
            match calls {
                Ok(calls) if each => {
                    out.loops.push((i, calls.len()));
                    out.starts
                        .extend(calls.into_iter().enumerate().map(|(k, args)| (i, Some(k), args)));
                }
                Ok(calls) => out.starts.extend(calls.into_iter().map(|args| (i, None, args))),
                Err(failure) => out.failed = Some(failure.diagnostic(&target.name, target.span)),
            }
        };
        for unit in work {
            let g = match unit {
                Unit::Call(i) => {
                    args(i, &mut out);
                    if out.failed.is_some() {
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
            for (k, cond) in block.conds.iter().enumerate() {
                let (holds, total) = velme_check::condition(&locked.ir, g, k, &inputs, &values, budget(out.spent));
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
                        out.failed = Some(failure.diagnostic(&target.name, cond.span));
                        break;
                    }
                }
            }
            if out.failed.is_some() {
                out.gates.push(run);
                break;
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
                args(i, &mut out);
                if out.failed.is_some() {
                    break;
                }
            }
            if out.failed.is_some() {
                break;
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
