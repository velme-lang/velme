//! Atomic locked admission and synchronous pure calls (RFC 0009 §§1–5).
mod admission;
/// Offline binding identity and trusted policy.
pub mod bindings;
mod limits;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use velme_builtins::Value;
use velme_builtins::execution::HostBudget;
use velme_builtins::limits::MAX_WALL_CLOCK_MS;
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::Fingerprint;
use velme_sema::hir::{GoalId, Program};

use crate::clock::{Clock, Watchdog};
use crate::input::{MAX_INPUT_BYTES, decode_reporting};
use crate::registry::Registry;
use crate::sched::{Embedded, GoalRun, Options};
use crate::trace::Trace;
use limits::{Bounds, SLOT, reserve, resource};

/// Borrowed program bytes, read only during load (D-335).
#[derive(Clone, Copy)]
pub struct Snapshot<'a> {
    /// Normalized project-relative source file.
    pub path: &'a str,
    /// UTF-8 source.
    pub source: &'a [u8],
    /// Optional project defaults.
    pub config: Option<&'a [u8]>,
    /// Complete velme.lock.
    pub lock: &'a [u8],
    /// Exact artifact bytes indexed by their declared address.
    pub artifacts: &'a [(Fingerprint, &'a [u8])],
}

/// A trusted dispatch mapping, with source type names (RFC 0009 §2).
#[derive(Clone, Copy)]
pub struct Event<'a> {
    /// Unique application key.
    pub kind: &'a str,
    /// Selected goal name.
    pub goal: &'a str,
    /// First parameter and returned state type.
    pub state: &'a str,
    /// Second parameter, absent on payload-free events.
    pub payload: Option<&'a str>,
}

/// Failure selection shared by all hosts (D-338).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Kind {
    /// Invalid program, policy, input or operation.
    Refused,
    /// Language or physical ceiling.
    Limit,
    /// Failure during admitted evaluation.
    RuntimeError,
    /// Descriptor mismatch.
    StaleBinding,
}

/// Failures outside the language diagnostics (D-338).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum HostReason {
    /// Invalid framing, encoding or selection.
    MalformedFrame,
    /// Selected signature outside the supported boundary.
    UnsupportedType,
    /// Another operation is active.
    Busy,
    /// The host stopped an active operation.
    Cancelled,
    /// The handle has been retired.
    Disposed,
    /// A physical envelope bound was reached.
    ResourceLimit,
    /// A host deadline elapsed.
    Deadline,
}

/// Native trace retained by the caller, never by the handle (D-338).
#[derive(Debug)]
pub struct Execution {
    run: Box<GoalRun>,
    total_fuel: u64,
    path: String,
}

impl Execution {
    /// Borrow a completed value without re-parsing canonical output (D-307).
    pub fn result(&self) -> Option<&Value> {
        self.run.outcome.as_ref().ok()
    }

    /// The native trace including the stopped projection (R-RUN-31).
    pub fn trace(&self) -> Trace<'_> {
        self.run.trace(&self.path)
    }

    /// Fuel charged to the run across all child and root invocations.
    pub fn total_fuel(&self) -> u64 {
        self.total_fuel
    }

    /// Root fuel and value memory spent (R-RUN-16).
    pub fn spent(&self) -> (u64, u64) {
        (self.run.fuel, self.run.memory)
    }
}

/// A completed call and its canonical UTF-8 result (D-336).
#[derive(Debug)]
pub struct Completed {
    /// Evidence captured for this invocation.
    pub trust: crate::trust::Trust,
    /// Canonical value, in declaration order.
    pub value: String,
    /// The completed invocation's trace.
    pub execution: Execution,
}

/// Digests for a stale expectation.
#[derive(Debug, PartialEq, Eq)]
pub struct Identities {
    /// Supplied digest.
    pub expected: String,
    /// Verified digest.
    pub actual: String,
}

/// Context for reporting binding failures without assigning a CLI diagnostic.
#[derive(Debug)]
pub enum BindingDetail {
    /// Goal, signature path, type and goal span.
    Unsupported(String, String, String, velme_diagnostics::Span),
    /// Target, event kind and incompatibility.
    Event(String, String, &'static str),
    /// Policy parse error.
    Policy(String),
    /// Root responsible for each native diagnostic.
    Roots(Vec<String>),
}

/// Failure evidence. A refused load may have an untrusted root count,
/// so stream its unavailable observations without allocating a vector.
#[derive(Debug)]
pub enum FailureTrust {
    /// Number of requested roots, in policy order.
    Load(usize),
    /// Evidence captured before starting or retiring the invocation.
    Call(Box<crate::trust::Trust>),
}

impl serde::Serialize for FailureTrust {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Load(n) => serializer.collect_seq((0..*n).map(|_| crate::trust::Trust::default())),
            Self::Call(trust) => trust.serialize(serializer),
        }
    }
}

/// One failure with its native diagnostics in order, or a host reason (D-338).
#[derive(Debug)]
pub struct Failure {
    /// Evidence for the failed operation.
    pub trust: FailureTrust,
    /// Stable category.
    pub kind: Kind,
    /// Present only for host failures.
    pub reason: Option<HostReason>,
    /// Primary followed by all secondary diagnostics.
    pub diagnostics: Vec<Diagnostic>,
    /// Present when execution failed in the language runtime.
    pub execution: Option<Execution>,
    /// Expected and verified descriptor digests on a stale load.
    pub identities: Option<Box<Identities>>,
    /// Additional binding context.
    pub detail: Option<Box<BindingDetail>>,
}

impl Failure {
    fn with_detail(mut self, detail: BindingDetail) -> Self {
        self.detail = Some(Box::new(detail));
        self
    }

    fn host(reason: HostReason) -> Self {
        let kind = match reason {
            HostReason::ResourceLimit | HostReason::Deadline => Kind::Limit,
            HostReason::MalformedFrame
            | HostReason::UnsupportedType
            | HostReason::Busy
            | HostReason::Cancelled
            | HostReason::Disposed => Kind::Refused,
        };
        Self {
            kind,
            reason: Some(reason),
            diagnostics: Vec::new(),
            execution: None,
            identities: None,
            detail: None,
            trust: FailureTrust::Call(Box::default()),
        }
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self::from(Diagnostic::new(Code::InvalidInput, Default::default(), message))
    }

    fn language(diagnostics: Vec<Diagnostic>) -> Self {
        let Some(primary) = diagnostics.first() else {
            return Self::from(Diagnostic::internal_error());
        };
        let kind = match primary.code {
            Code::BudgetExceeded
            | Code::MemoryLimitExceeded
            | Code::CallLimitExceeded
            | Code::SizeLimitExceeded
            | Code::NestingTooDeep
            | Code::RunLimitExceeded
            | Code::Timeout => Kind::Limit,
            Code::CheckFailed | Code::OutputOutsideDomain | Code::ArithmeticError | Code::InternalError => {
                Kind::RuntimeError
            }
            _ => Kind::Refused,
        };
        Self {
            kind,
            diagnostics,
            reason: None,
            execution: None,
            identities: None,
            detail: None,
            trust: FailureTrust::Call(Box::default()),
        }
    }
}

impl From<Diagnostic> for Failure {
    fn from(diagnostic: Diagnostic) -> Self {
        Self::language(vec![diagnostic])
    }
}

fn malformed() -> Failure {
    Failure::host(HostReason::MalformedFrame)
}

struct Admitted {
    program: Arc<Program>,
    path: String,
    source: String,
    registry: Registry,
    roots: Vec<GoalId>,
    events: std::collections::BTreeMap<String, usize>,
    held: u64,
}

enum Active {
    Starting,
    Running(Arc<Watchdog>),
}

// The host clock can unwind during startup or execution. Keep the slot
// occupied until the last state check, and release it on every exit.
struct ActiveCall<'a>(Option<&'a Handle>);

impl ActiveCall<'_> {
    fn finish(mut self, state: &mut State) {
        state.active = None;
        self.0 = None;
    }
}

impl Drop for ActiveCall<'_> {
    fn drop(&mut self) {
        if let Some(handle) = self.0 {
            handle.state().active = None;
        }
    }
}

struct State {
    admitted: Option<Arc<Admitted>>,
    active: Option<Active>,
    cancelled: bool,
}

/// One immutable selected program with at most one call in flight (D-335, D-337).
pub struct Handle {
    /// Successful admission evidence in selection order.
    pub trust: Vec<crate::trust::Trust>,
    state: Mutex<State>,
    bounds: Bounds,
    clock: Arc<dyn Clock>,
}

#[derive(Debug)]
struct Monotonic(Instant);
impl Clock for Monotonic {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

#[derive(Debug)]
struct PureClock;
impl velme_synth::WallClock for PureClock {
    fn unix_millis(&self) -> i64 {
        0
    }
}
impl Clock for PureClock {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
}

/// Native monotonic clock for embedding outside WebAssembly.
pub fn native_clock() -> Arc<dyn Clock> {
    Arc::new(Monotonic(Instant::now()))
}

/// Load selected roots in order (D-335). Limits are decimal counts in bytes, frames, fuel or milliseconds.
/// Load accepts snapshot_bytes, message_bytes, live_bytes, frames, load_ms and all call ceilings.
pub fn load(
    snapshot: Snapshot<'_>,
    roots: &[&str],
    events: &[Event<'_>],
    limits: &[(&str, &str)],
) -> Result<Handle, Failure> {
    load_with_clock(snapshot, roots, events, limits, native_clock())
}

/// Load with a host monotonic watchdog clock (R-RUN-24).
pub fn load_with_clock(
    snapshot: Snapshot<'_>,
    roots: &[&str],
    events: &[Event<'_>],
    limits: &[(&str, &str)],
    clock: Arc<dyn Clock>,
) -> Result<Handle, Failure> {
    load_inner(snapshot, roots, events, limits, clock, None)
}

fn load_inner(
    snapshot: Snapshot<'_>,
    roots: &[&str],
    events: &[Event<'_>],
    limits: &[(&str, &str)],
    clock: Arc<dyn Clock>,
    request: Option<&mut bindings::Request<'_>>,
) -> Result<Handle, Failure> {
    let mut selected = 1;
    let admit = || {
        let start = clock.now();
        let options = Bounds::SYSTEM.lower(limits, true);
        let bounds = options.as_ref().copied().unwrap_or_else(|_| Bounds::envelope(limits));
        let check = || {
            if clock.now().saturating_sub(start) > Duration::from_millis(bounds.load_ms) {
                Err(Failure::host(HostReason::Deadline))
            } else {
                Ok(())
            }
        };
        // D-352. Admit the snapshot before selecting roots, even with an invalid option.
        let budget = admission::snapshot_budget(snapshot, bounds, &check);
        if budget.is_err() {
            check()?;
        }
        let budget = budget?;
        Transport {
            message: bounds.message as usize,
            available: budget.host.remaining() as usize,
        }
        .select(roots.len().max(1), 0)?;
        selected = roots.len().max(1);
        options?;
        let admitted = admission::admit(snapshot, roots, events, bounds, budget, &check, request);
        check()?;
        let admitted = admitted?;
        let trust = admitted.roots.iter().map(|&id| admitted.evidence(id, bounds)).collect();
        Ok(Handle {
            trust,
            state: Mutex::new(State {
                admitted: Some(Arc::new(admitted)),
                active: None,
                cancelled: false,
            }),
            bounds,
            clock,
        })
    };
    admit().map_err(|mut failure: Failure| {
        failure.trust = FailureTrust::Load(selected);
        failure
    })
}

impl State {
    fn retired(&self) -> Failure {
        Failure::host(if self.cancelled {
            HostReason::Cancelled
        } else {
            HostReason::Disposed
        })
    }
}

/// Input captured by a pure binding. Raw bytes must already be canonical.
pub enum CallInput<'a> {
    /// Canonical JSON from a byte-oriented caller.
    Canonical(&'a [u8]),
    /// A binding saw the language list limit before encoding.
    OversizedList,
    /// A binding saw the language byte limit before copying.
    OversizedInput,
}

/// Storage available to the buffer transport after fixed and retained charges.
#[derive(Clone, Copy)]
pub struct Transport {
    /// Maximum bytes including the envelope.
    pub message: usize,
    /// Live bytes available after reservations.
    pub available: usize,
}

impl Transport {
    /// Apply transport ceilings even to an invalid option list (D-352).
    pub fn envelope(limits: &[(&str, &str)]) -> Result<Self, Failure> {
        Self::new(Bounds::envelope(limits), 0)
    }

    /// Reserve the minimum ordered terminal reply before root selection (D-352).
    pub fn select(&mut self, count: usize, frame: usize) -> Result<usize, Failure> {
        // Compact resource_limit envelope plus six nulls and a separator per root.
        let wire = count.saturating_mul(126).saturating_add(75);
        // Seven copies cover decoding or, on retirement, seven 96-byte slots per observation.
        let charge = wire.saturating_mul(7);
        if wire > self.message || charge.saturating_add(frame.saturating_mul(2)) > self.available {
            return Err(resource());
        }
        self.available -= charge;
        Ok(wire)
    }

    /// Validate load options before decoding the remaining sections.
    pub fn load(limits: &[(&str, &str)]) -> Result<Self, Failure> {
        Self::new(Bounds::SYSTEM.lower(limits, true)?, 0)
    }

    fn new(bounds: Bounds, held: u64) -> Result<Self, Failure> {
        Ok(Self {
            message: bounds.message as usize,
            available: bounds.budget(held)?.remaining() as usize,
        })
    }

    /// Reserve frame copies, decoded strings, slots and temporary reference vectors
    /// before serde can grow a collection from untrusted metadata.
    pub fn reserve(&mut self, bytes: usize, metadata: &str) -> Result<(), Failure> {
        if bytes > self.message {
            return Err(resource());
        }
        let slots = limits::slots(metadata, limits::MAX_FRAMES).ok_or_else(resource)?;
        let charge = bytes as u64 * 2 + metadata.len() as u64 * 2 + slots * SLOT;
        self.available = self.available.checked_sub(charge as usize).ok_or_else(resource)?;
        Ok(())
    }
}

impl Handle {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Share the verified types for release-specific schema projections (D-334).
    pub fn program(&self) -> Result<Arc<Program>, Failure> {
        self.state()
            .admitted
            .as_ref()
            .map(|a| Arc::clone(&a.program))
            .ok_or_else(|| Failure::host(HostReason::Disposed))
    }

    /// Resolve only application-approved events to selected slots (D-335).
    pub fn event_slot(&self, kind: &str) -> Result<usize, Failure> {
        let state = self.state();
        let admitted = state
            .admitted
            .as_ref()
            .ok_or_else(|| Failure::host(HostReason::Disposed))?;
        admitted.events.get(kind).copied().ok_or_else(malformed)
    }

    /// Interrupt an in-flight call and retire its instance (D-337).
    pub fn cancel(&self) {
        let mut state = self.state();
        if state.active.is_some() && state.admitted.is_some() {
            if let Some(Active::Running(active)) = &state.active {
                active.stop();
            }
            state.cancelled = true;
            state.admitted = None;
        }
    }

    /// Release this program and invalidate outstanding replies, idempotently (D-337).
    pub fn dispose(&self) {
        let mut state = self.state();
        if let Some(Active::Running(active)) = &state.active {
            active.stop();
        }
        state.admitted = None;
    }

    /// Remaining instance storage for binding buffers.
    pub fn transport(&self) -> Result<Transport, Failure> {
        let state = self.state();
        let program = state.admitted.as_ref().ok_or_else(|| state.retired())?;
        Transport::new(self.bounds, program.held)
    }

    /// Invoke a selected slot with a canonical input object (D-336). Call ceilings are
    /// max_fuel, max_memory, max_run_fuel, max_run_output_bytes and run_ms.
    pub fn call(&self, slot: usize, frame: &[u8], limits: &[(&str, &str)]) -> Result<Completed, Failure> {
        self.invoke(slot, CallInput::Canonical(frame), limits)
    }

    /// Invoke from a binding with canonical input or a preflight size finding.
    pub fn invoke(&self, slot: usize, input: CallInput<'_>, limits: &[(&str, &str)]) -> Result<Completed, Failure> {
        let (program, id, bounds) = {
            let mut state = self.state();
            let admitted = state
                .admitted
                .as_ref()
                .ok_or_else(|| Failure::host(HostReason::Disposed))?;
            if state.active.is_some() {
                return Err(Failure::host(HostReason::Busy));
            }
            let id = *admitted.roots.get(slot).ok_or_else(malformed)?;
            let bounds = self.bounds.lower(limits, false)?;
            let program = Arc::clone(admitted);
            state.active = Some(Active::Starting);
            (program, id, bounds)
        };
        let trust = program.evidence(id, bounds);
        let invoke = || {
            let active = ActiveCall(Some(self));
            // Clock callbacks may re-enter this handle, including cancelling this call.
            let mut options = Options::new(self.clock.clone(), Arc::new(PureClock), Arc::new(PureClock));
            options.limits = (bounds.fuel, bounds.output);
            options.max_wall_clock = Duration::from_millis(bounds.run_ms);
            let watchdog = Arc::new(Watchdog::start(&options));
            {
                let mut state = self.state();
                if state.admitted.is_none() {
                    return Err(state.retired());
                }
                state.active = Some(Active::Running(Arc::clone(&watchdog)));
            }
            let result = program.execute(id, input, bounds, options, &watchdog);
            let expired = watchdog.timed_out();
            let mut state = self.state();
            active.finish(&mut state);
            if state.admitted.is_none() {
                return Err(state.retired());
            }
            if expired {
                state.admitted = None;
                let code = result
                    .as_ref()
                    .err()
                    .and_then(|failure| failure.diagnostics.first())
                    .map(|d| d.code);
                if code != Some(Code::RunLimitExceeded) {
                    if bounds.run_ms < MAX_WALL_CLOCK_MS {
                        return Err(Failure::host(HostReason::Deadline));
                    }
                    if code != Some(Code::Timeout) {
                        let target = program.program.goals.get(id.0).ok_or_else(Diagnostic::internal_error)?;
                        let failure =
                            velme_builtins::execution::Failure::from(velme_builtins::execution::Error::Interrupted);
                        return Err(failure.diagnostic(&target.name, target.span).into());
                    }
                }
            }
            result
        };
        match invoke() {
            Ok((value, execution)) => Ok(Completed {
                trust,
                value,
                execution,
            }),
            Err(mut failure) => {
                // Host retirement discards the outstanding reply, as it does in a Worker (D-350).
                if !matches!(
                    failure.reason,
                    Some(HostReason::Cancelled | HostReason::Disposed | HostReason::Deadline)
                ) {
                    failure.trust = FailureTrust::Call(Box::new(trust));
                }
                Err(failure)
            }
        }
    }
}

impl Admitted {
    fn evidence(&self, id: GoalId, b: Bounds) -> crate::trust::Trust {
        let (Some(goal), Some(locked)) = (self.program.goals.get(id.0), self.registry.get(id)) else {
            return Default::default();
        };
        let mut trust =
            crate::trust::Trust::locked(goal, &locked.manifest.compiler_version, (b.fuel, b.output), b.run_ms);
        let Some(caps) = trust.effective_limits.as_mut() else {
            return trust;
        };
        caps.entry("max_fuel").and_modify(|v| *v = (*v).min(b.invocation.fuel));
        caps.entry("max_memory")
            .and_modify(|v| *v = (*v).min(b.invocation.memory));
        caps.extend([
            ("snapshot_bytes", b.snapshot),
            ("message_bytes", b.message),
            ("live_bytes", b.live),
            ("frames", b.frames),
            ("load_ms", b.load_ms),
        ]);
        trust
    }

    fn execute(
        &self,
        id: GoalId,
        input: CallInput<'_>,
        bounds: Bounds,
        mut options: Options,
        watchdog: &Arc<Watchdog>,
    ) -> Result<(String, Execution), Failure> {
        let frame = match input {
            CallInput::Canonical(bytes) => bytes,
            CallInput::OversizedInput => return Err(crate::input::too_large().into()),
            CallInput::OversizedList => {
                let target = self.program.goals.get(id.0).ok_or_else(Diagnostic::internal_error)?;
                return Err(limits::list_limit(target));
            }
        };
        let len = frame.len() as u64;
        if len > MAX_INPUT_BYTES {
            return Err(crate::input::too_large().into());
        }
        if len > bounds.message {
            return Err(resource());
        }
        let host = Arc::new(bounds.budget(self.held)?);
        let text = std::str::from_utf8(frame).map_err(|_| malformed())?;
        let target = self.program.goals.get(id.0).ok_or_else(Diagnostic::internal_error)?;
        // Hold decoded input and source names while scanning. The scanner reserves
        // escaped decimal paths separately, before formatting the diagnostic.
        let scratch = 1024 + self.source.len() as u64 * 4;
        reserve(
            &host,
            len.checked_mul(3)
                .and_then(|n| n.checked_add(scratch))
                .ok_or_else(resource)?,
        )?;
        let mut remaining = bounds.message;
        let count = match limits::measure(text, bounds.frames as usize, Some((target, &host))) {
            Ok(count) => count,
            Err(error) => {
                for diag in &error.diagnostics {
                    limits::charge_diagnostic(&host, &mut remaining, diag)?;
                }
                return Err(error);
            }
        };
        reserve(&host, count * SLOT)?;
        let mut diagnostics = Vec::new();
        let inputs = decode_reporting(&self.program, id, Some(text), &[], |diag| {
            limits::charge_diagnostic(&host, &mut remaining, &diag)?;
            diagnostics.push(diag);
            Ok::<_, Failure>(())
        })?;
        if !diagnostics.is_empty() {
            return Err(Failure::language(diagnostics));
        }
        host.release(scratch);
        let fields = target
            .params
            .iter()
            .map(|p| p.name.clone())
            .zip(inputs.iter().cloned())
            .collect();
        let object = Value::record("", fields);
        let encoded = serde_json::to_vec(&crate::trace::OrderedValue(&object)).map_err(|_| malformed())?;
        if encoded != frame {
            return Err(Diagnostic::new(
                Code::InvalidInput,
                target.span,
                "Give the inputs as canonical JSON in parameter order.",
            )
            .into());
        }
        drop(encoded);
        drop(object);
        host.release(len);
        // The scheduler owns its program and registry during the run.
        reserve(&host, self.held)?;
        options.host_budget = Some(Arc::clone(&host));
        let call = Embedded {
            watchdog: Arc::clone(watchdog),
            limits: bounds.invocation,
        };
        let (run, total_fuel) = call.run(&self.program, id, &self.source, &self.registry, inputs, options);
        host.release(self.held);
        if host.exhausted() && run.stopped_by.is_none() {
            return Err(resource());
        }
        let execution = Execution {
            run: Box::new(run),
            total_fuel,
            path: self.path.clone(),
        };
        match &execution.run.outcome {
            Ok(value) => {
                let value = encode_result(value, bounds, &host)?;
                Ok((value, execution))
            }
            Err(failed) => {
                let mut failure = Failure::language(failed.diagnostics());
                failure.execution = Some(execution);
                Err(failure)
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    static MATERIALIZATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn materialize(value: &Value, bytes: u64) -> Result<String, Failure> {
    #[cfg(test)]
    MATERIALIZATIONS.set(MATERIALIZATIONS.get() + 1);
    let mut json = Vec::with_capacity(bytes as usize);
    serde_json::to_writer(&mut json, &crate::trace::OrderedValue(value)).map_err(|_| Diagnostic::internal_error())?;
    String::from_utf8(json).map_err(|_| Diagnostic::internal_error().into())
}

fn encode_result(value: &Value, bounds: Bounds, host: &HostBudget) -> Result<String, Failure> {
    let bytes = crate::trace::value_size(value).ok_or_else(Diagnostic::internal_error)?;
    if bytes > bounds.message || !within_depth(value, bounds.frames) {
        return Err(resource());
    }
    reserve(host, bytes)?;
    materialize(value, bytes)
}

fn within_depth(value: &Value, frames: u64) -> bool {
    match value {
        Value::List(items) => frames > 0 && items.iter().all(|item| within_depth(item, frames - 1)),
        Value::Record(record) => frames > 0 && record.fields.iter().all(|(_, item)| within_depth(item, frames - 1)),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velme_builtins::limits::MIB;

    #[test]
    fn p9c1_r2_1_decimal_path_precedes_diagnostic_charge() {
        let p =
            velme_test_support::program("language: velme/0.3\ngoal Echo(x: Number) -> Number:\n    plan: \"Echo.\"\n");
        let frame = format!(
            r#"{{"{}":99999999999999999999999999999999}}"#,
            "/".repeat(4 * MIB as usize)
        );
        let mut bounds = Bounds::SYSTEM;
        bounds.live = 18 * MIB;
        let host = bounds.budget(0).unwrap();
        reserve(&host, 1024 + frame.len() as u64 * 3).unwrap();
        // Inspect the scanner's failure before the caller charges the retained note.
        let error = limits::measure(&frame, bounds.frames as usize, Some((&p.goals[0], &host))).unwrap_err();
        assert_eq!(error.reason, Some(HostReason::ResourceLimit));
        let host = bounds.budget(0).unwrap();
        let frame = r#"{"a~/b":99999999999999999999999999999999}"#;
        let error = limits::measure(frame, bounds.frames as usize, Some((&p.goals[0], &host))).unwrap_err();
        assert_eq!(error.diagnostics[0].notes, ["at `/a~0~1b`"]);
    }

    #[test]
    fn p9c1_r2_4_preflight_before_materializing_range() {
        let range = Value::list((0_i64..10000).map(|n| Value::Number(n.into())).collect());
        MATERIALIZATIONS.set(0);
        for (message, live) in [(8192, 48891), (48890, 48891), (48891, 48890), (48891, 48891)] {
            let bounds = Bounds {
                message,
                ..Bounds::SYSTEM
            };
            let host = HostBudget::new(live, bounds.frames as usize);
            let result = encode_result(&range, bounds, &host);
            if message < 48891 || live < 48891 {
                assert_eq!(result.unwrap_err().reason, Some(HostReason::ResourceLimit));
                assert_eq!(MATERIALIZATIONS.get(), 0);
            } else {
                assert_eq!(result.unwrap().len(), 48891);
                assert_eq!(MATERIALIZATIONS.get(), 1);
            }
        }
    }
}
