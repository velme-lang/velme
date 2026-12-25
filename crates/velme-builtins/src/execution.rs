//! The execution types both backends share (D-114): what an invocation may spend and has spent, how it is stopped
//! from outside, and how it fails, with the wording of each failure (`reference/90`), so the interpreter and the
//! WASM backend report the same failure in the same words (INV-3).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use velme_diagnostics::{Code, Diagnostic, Span};

use crate::limits::{MAX_FUEL, MAX_LIST_SIZE, MAX_MEMORY, MIB};

/// What one goal invocation may spend (`runtime/30` §7, R-RUN-16): its `max_fuel` and `max_memory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Velme fuel (R-RUN-04).
    pub fuel: u64,
    /// Bytes allocated (§7.1).
    pub memory: u64,
}

impl Limits {
    /// The system caps.
    pub const SYSTEM: Limits = Limits {
        fuel: MAX_FUEL,
        memory: MAX_MEMORY,
    };
}

/// The bytes a scratch-stack frame takes before its items (`runtime/30` R-RUN-39).
pub const SCRATCH_FRAME_BYTES: u64 = 64;

/// The bytes a scratch-stack frame takes per item of the list it visits (R-RUN-39).
pub const SCRATCH_ITEM_BYTES: u64 = 24;

/// The scratch stack of one invocation (`runtime/30` R-RUN-39, D-182): the bytes of the frames open at once, within
/// `SCRATCH_STACK_BYTES`. It is never memory (§7.1). A collection node pushes [`Scratch::frame`] of its list's length
/// when it starts and pops it when it ends, failing or not; a list being decoded pushes [`SCRATCH_FRAME_BYTES`] at its
/// `[` and pushes [`SCRATCH_ITEM_BYTES`] more per item appended, popping the total when it closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scratch {
    open: u64,
    max: u64,
}

impl Scratch {
    /// An empty stack of `max` bytes.
    pub const fn new(max: u64) -> Scratch {
        Scratch { open: 0, max }
    }

    /// The frame of a collection node over a list of `items`: 64 + 24 × n bytes.
    pub fn frame(items: usize) -> u64 {
        let items = u64::try_from(items).unwrap_or(u64::MAX);
        SCRATCH_FRAME_BYTES.saturating_add(SCRATCH_ITEM_BYTES.saturating_mul(items))
    }

    /// Opens `bytes` more, or fails with `VL0610` and opens nothing if the open frames would pass the budget.
    pub fn push(&mut self, bytes: u64) -> Result<(), Error> {
        match self.open.checked_add(bytes) {
            Some(open) if open <= self.max => {
                self.open = open;
                Ok(())
            }
            _ => Err(Error::ScratchFull { max_bytes: self.max }),
        }
    }

    /// Closes `bytes` that were pushed.
    pub fn pop(&mut self, bytes: u64) {
        self.open = self.open.saturating_sub(bytes);
    }

    /// The bytes open now.
    pub fn open(&self) -> u64 {
        self.open
    }
}

/// What an invocation has spent so far, against its [`Limits`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spent {
    /// Velme fuel.
    pub fuel: u64,
    /// Cumulative bytes allocated (D-53).
    pub memory: u64,
}

/// Optional host resource reservations, separate from language budgets (RFC 0008 D-295).
#[derive(Debug)]
pub struct HostBudget {
    remaining: AtomicU64,
    max_frames: usize,
    exhausted: AtomicBool,
    portable: bool,
}

/// What a [`HostBudget::portable`] budget charges for a `Value`, and for a list of them before its items.
pub const PORTABLE_VALUE_BYTES: usize = 48;
/// See [`PORTABLE_VALUE_BYTES`].
pub const PORTABLE_LIST_BYTES: usize = 24;
const _: () = assert!(size_of::<crate::Value>() <= PORTABLE_VALUE_BYTES);
const _: () = assert!(size_of::<Vec<crate::Value>>() <= PORTABLE_LIST_BYTES);

impl HostBudget {
    /// Starts with the bytes available after fixed and already held allocations.
    pub fn new(bytes: u64, max_frames: usize) -> Self {
        Self {
            remaining: AtomicU64::new(bytes),
            max_frames,
            exhausted: AtomicBool::new(false),
            portable: false,
        }
    }

    /// As [`HostBudget::new`], but the same run spends the same on every platform, so the budget refuses it on all or
    /// on none (INV-3).
    pub fn portable(bytes: u64, max_frames: usize) -> Self {
        Self {
            portable: true,
            ..Self::new(bytes, max_frames)
        }
    }

    /// The charge for something that takes `actual` bytes here and at most `bound` on any platform.
    pub fn size(&self, actual: usize, bound: usize) -> usize {
        debug_assert!(actual <= bound, "{actual} bytes, more than the {bound} of any platform");
        if self.portable { bound } else { actual }
    }

    /// Reserves working space while the caller holds it.
    pub fn reserve(&self, bytes: u64) -> bool {
        if self.exhausted() {
            return false;
        }
        if self
            .remaining
            .fetch_update(Relaxed, Relaxed, |left| left.checked_sub(bytes))
            .is_err()
        {
            self.exhausted.store(true, Relaxed);
            return false;
        }
        true
    }

    /// Returns bytes successfully reserved by the caller. A previous refusal still stops the run.
    pub fn release(&self, bytes: u64) {
        self.remaining.fetch_add(bytes, Relaxed);
    }

    /// Reserves stack headroom before an evaluator enters another node.
    pub fn enter(&self, frames: usize) -> bool {
        if frames > self.max_frames {
            self.exhausted.store(true, Relaxed);
        }
        !self.exhausted()
    }

    /// Whether any host reservation was refused.
    pub fn exhausted(&self) -> bool {
        self.exhausted.load(Relaxed)
    }

    /// Working space remaining for the final report.
    pub fn remaining(&self) -> u64 {
        self.remaining.load(Relaxed)
    }
}

/// A question asked of the outside at fixed points of the fuel meter: has the run been stopped? It is how the
/// wall-clock watchdog reaches an evaluation without the interpreter holding a clock (`runtime/30` R-RUN-05, D-10): a
/// run that is never stopped never notices it.
#[derive(Clone)]
pub struct Interrupt {
    stopped: Arc<dyn Fn() -> bool + Send + Sync>,
    fuel: Option<SharedFuel>,
    host: Option<Arc<HostBudget>>,
}

#[derive(Clone)]
struct SharedFuel {
    remaining: Arc<dyn Fn() -> u64 + Send + Sync>,
    charge: Arc<dyn Fn(u64) -> bool + Send + Sync>,
}

impl Interrupt {
    /// An interrupt that fires once `stopped` returns `true`.
    pub fn new(stopped: impl Fn() -> bool + Send + Sync + 'static) -> Interrupt {
        Interrupt {
            stopped: Arc::new(stopped),
            fuel: None,
            host: None,
        }
    }

    /// Also stop when a fuel charge is refused by the shared replay allowance (R-CLI-35).
    pub fn with_fuel_meter(
        mut self,
        remaining: impl Fn() -> u64 + Send + Sync + 'static,
        charge: impl Fn(u64) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.fuel = Some(SharedFuel {
            remaining: Arc::new(remaining),
            charge: Arc::new(charge),
        });
        self
    }

    /// Includes a host's resource reservations in this evaluation.
    pub fn with_host_budget(mut self, host: Arc<HostBudget>) -> Self {
        self.host = Some(host);
        self
    }

    /// The host budget, when evaluation is admitted under one.
    pub fn host_budget(&self) -> Option<&HostBudget> {
        self.host.as_deref()
    }

    /// Fuel a builtin may still spend from the shared replay allowance (R-CLI-35).
    pub fn fuel_left(&self) -> Option<u64> {
        self.fuel.as_ref().map(|fuel| (fuel.remaining)())
    }

    /// Whether the shared replay allowance accepted this evaluator's fuel charge (R-CLI-35).
    pub fn charge_fuel(&self, fuel: u64) -> bool {
        self.fuel.as_ref().is_none_or(|meter| (meter.charge)(fuel))
    }

    /// Whether the run has been stopped.
    pub fn stopped(&self) -> bool {
        (self.stopped)() || self.host_budget().is_some_and(HostBudget::exhausted)
    }
}

impl std::fmt::Debug for Interrupt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Interrupt")
    }
}

/// Why evaluation stopped without a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// An internal failure with diagnostic context supplied by the runtime.
    Internal(Box<Diagnostic>),
    /// A local value was not bound. Preflight checks can leave call bindings unbound (R-CHK-17).
    UnboundLocal,
    /// An effect operation is not implemented by this runtime yet.
    EffectUnavailable {
        /// The requested operation.
        operation: String,
    },
    /// `VL0608`: an effect failed for a reason outside the program (`reference/90`, `runtime/30` R-RUN-32). Boxed, like
    /// [`Error::EffectOutOfScope`], so a failure stays small on the interpreter's stack.
    EffectFailed(Box<EffectFailure>),
    /// `VL0505`: the running example has no answer for this call.
    EffectNotGiven {
        /// The call in pasteable Velme source syntax.
        call: String,
    },
    /// A valid outbound call in a generated verification case has no fixture.
    SendOmission,
    /// A live outbound request was not authorized.
    SendRefused {
        /// A safe, stable refusal reason.
        reason: &'static str,
    },
    /// Outbound attempts consumed the run's total send-wait allowance.
    SendWaitExceeded {
        /// The run allowance in milliseconds.
        limit_ms: u64,
    },
    /// `VL0805`: preview prepared an immediate request and cannot supply its response.
    PreviewImmediate,
    /// `VL0609`: the fetch wall-time limit ran out.
    EffectLimitExceeded {
        /// The configured cap, in milliseconds.
        cap_ms: u64,
        /// The formatted configured ceiling.
        ceiling: String,
    },
    /// `VL0803`: an operation's path or host is outside the grant or refused by the fixed floor (`tooling/41` R-SEC-14);
    /// nothing was read or written. The reason says which rule refused it.
    EffectOutOfScope(Box<EffectFailure>),
    /// `VL0611`: the run had already crossed a whole-run cap, or this operation would cross an effect counter, so it was
    /// not performed (`runtime/30` R-RUN-31). The scheduler reports the run's one `VL0611` in its place.
    RunStopped,
    /// A built-in or operator had no answer: `VL0602`, `VL0606`, or `VL0607` for IR the validator should have rejected.
    Builtin(crate::Error),
    /// `VL0601`: the invocation needed more than its `max_fuel` (R-RUN-16).
    OutOfFuel {
        /// The limit it hit.
        max_fuel: u64,
    },
    /// `VL0604`: the invocation allocated more than its `max_memory` (R-RUN-16, §7.1).
    OutOfMemory {
        /// The limit it hit.
        max_memory: u64,
    },
    /// `VL0603`: the run was stopped from outside, by the wall-clock watchdog (D-10).
    Interrupted,
    /// `VL0610`: an `apply` would open more frames of local recursion than `max_recursion_depth` (`runtime/30`
    /// R-RUN-35).
    TooDeep {
        /// The limit it hit, in frames.
        max_depth: u64,
    },
    /// `VL0610`: a collection node's scratch-stack push would take the open frames past `SCRATCH_STACK_BYTES`
    /// (`runtime/30` R-RUN-39).
    ScratchFull {
        /// The limit it hit, in bytes.
        max_bytes: u64,
    },
}

/// What an effect operation was doing: `read`, `list` or `save`, and the path or host it named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectTarget {
    /// What the goal tried to do.
    pub action: String,
    /// The path or host.
    pub target: String,
}

/// Why an effect operation failed, "`{goal}` couldn't {action} `{target}`: {reason}." (`reference/90` `VL0608`), or was
/// refused, "`{goal}` tried to {action} `{target}`, which this project doesn't allow: {reason}." (`VL0803`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectFailure {
    /// What it tried, on what.
    pub at: EffectTarget,
    /// Why it failed, in words.
    pub reason: String,
    /// What to do about it, if anything can be.
    pub help: Option<String>,
}

impl Error {
    /// `VL0608` for `action` on `target`, failed because of `reason`.
    pub fn effect_failed(action: &str, target: &str, reason: &str, help: Option<String>) -> Error {
        Error::EffectFailed(Box::new(EffectFailure {
            at: EffectTarget {
                action: action.to_owned(),
                target: target.to_owned(),
            },
            reason: reason.to_owned(),
            help,
        }))
    }

    /// `VL0803` for `action` on `target`, refused because of `reason`.
    pub fn out_of_scope(action: &str, target: &str, reason: &str, help: Option<String>) -> Error {
        Error::EffectOutOfScope(Box::new(EffectFailure {
            at: EffectTarget {
                action: action.to_owned(),
                target: target.to_owned(),
            },
            reason: reason.to_owned(),
            help,
        }))
    }
}

/// The "at item i of a list" notes a failure's diagnostic shows, the innermost ones; one more note counts the lists
/// that enclose them (D-196). Recursion through lambdas (D-182) can nest about a thousand.
pub const MAX_ITEM_NOTES: usize = 8;

/// A failed evaluation: the error, and where in the lists being visited it happened (`language/14` R-BLT-07).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// What went wrong.
    pub error: Error,
    /// The index of the element each enclosing collection node was visiting, innermost first.
    pub elements: Vec<usize>,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Failure {
        Failure {
            error,
            elements: Vec::new(),
        }
    }
}

impl From<crate::Error> for Failure {
    fn from(error: crate::Error) -> Failure {
        Error::Builtin(error).into()
    }
}

impl Failure {
    /// The diagnostic code.
    pub fn code(&self) -> Code {
        match &self.error {
            Error::PreviewImmediate | Error::SendRefused { .. } => Code::SendNotConfirmed,
            Error::SendWaitExceeded { .. } => Code::EffectLimitExceeded,
            Error::Internal(_) | Error::UnboundLocal | Error::EffectUnavailable { .. } => Code::InternalError,
            Error::EffectFailed(_) => Code::EffectFailed,
            Error::EffectNotGiven { .. } | Error::SendOmission => Code::EffectNotGiven,
            Error::EffectLimitExceeded { .. } => Code::EffectLimitExceeded,
            Error::EffectOutOfScope(_) => Code::EffectOutOfScope,
            Error::RunStopped => Code::RunLimitExceeded,
            Error::Builtin(error) => error.code(),
            Error::OutOfFuel { .. } => Code::BudgetExceeded,
            Error::OutOfMemory { .. } => Code::MemoryLimitExceeded,
            Error::Interrupted => Code::Timeout,
            Error::TooDeep { .. } | Error::ScratchFull { .. } => Code::NestingTooDeep,
        }
    }

    /// The failure of the goal `goal` declared at `span`, worded as in `reference/90`.
    pub fn diagnostic(&self, goal: &str, span: Span) -> Diagnostic {
        let diag = match &self.error {
            Error::Internal(diagnostic) => return diagnostic.as_ref().clone(),
            Error::UnboundLocal => return Diagnostic::internal_error(),
            Error::EffectUnavailable { operation } => {
                return Diagnostic::internal_error().with_note(format!(
                    "effect operation `{operation}` is not available until a later slice"
                ));
            }
            Error::PreviewImmediate => Diagnostic::new(
                Code::SendNotConfirmed,
                span,
                "Preview cannot perform this immediate request.",
            )
            .with_note("Downstream preview is unavailable."),
            Error::SendRefused { reason } => {
                Diagnostic::new(Code::SendNotConfirmed, span, "The outbound request was not authorized.")
                    .with_note(*reason)
            }
            Error::SendWaitExceeded { limit_ms } => Diagnostic::new(
                Code::EffectLimitExceeded,
                span,
                format!("Outbound requests reached the send_max_wait limit of {limit_ms} ms."),
            ),
            Error::SendOmission => {
                Diagnostic::new(Code::EffectNotGiven, span, "This generated input needs a send fixture.")
                    .with_send_omission()
            }
            Error::EffectNotGiven { call } => {
                let result = match call.split_once('(').map(|(operation, _)| operation) {
                    Some("fetch" | crate::send::REQUEST) => "HttpResponse(status: 200, headers: [], body: \"…\")",
                    Some(operation) if crate::send::is_operation(operation) => "true",
                    _ => "…",
                };
                Diagnostic::new(
                    Code::EffectNotGiven,
                    span,
                    format!("This example doesn't say what `{call}` gives."),
                )
                .with_help(format!("Add `given:` with `{call} == {result}`."))
                .with_effect_call(call.clone())
            }
            Error::EffectFailed(failure) => {
                let EffectFailure { at, reason, help } = failure.as_ref();
                let punctuation = if reason.ends_with('.') { "" } else { "." };
                let prefix = format!("`{goal}` couldn't {} `", at.action);
                let target = prefix.len()..prefix.len() + at.target.len();
                let diag = Diagnostic::new(
                    Code::EffectFailed,
                    span,
                    format!("{prefix}{}`: {reason}{punctuation}", at.target),
                )
                .with_message_fields([target]);
                match help {
                    Some(help) => diag.with_help(help.clone()),
                    None => diag,
                }
            }
            Error::EffectOutOfScope(refusal) => {
                let EffectFailure { at, reason, help } = refusal.as_ref();
                let prefix = format!("`{goal}` tried to {} `", at.action);
                let target = prefix.len()..prefix.len() + at.target.len();
                let diag = Diagnostic::new(
                    Code::EffectOutOfScope,
                    span,
                    format!("{prefix}{}`, which this project doesn't allow: {reason}.", at.target),
                )
                .with_message_fields([target]);
                match help {
                    Some(help) => diag.with_help(help.clone()),
                    None => diag,
                }
            }
            Error::EffectLimitExceeded { cap_ms, ceiling } => {
                let cap = if cap_ms % 60_000 == 0 {
                    format!("{} min", cap_ms / 60_000)
                } else if cap_ms % 1_000 == 0 {
                    format!("{} s", cap_ms / 1_000)
                } else {
                    format!("{cap_ms} ms")
                };
                Diagnostic::new(
                    Code::EffectLimitExceeded,
                    span,
                    format!("This run spent more than {cap} fetching (depends on network speed)."),
                )
                .with_help(format!(
                    "Raise `fetch_max_wait` in `[effects.limits]`, up to {ceiling}."
                ))
            }
            Error::RunStopped => Diagnostic::new(
                Code::RunLimitExceeded,
                span,
                "This run went past a whole-run limit and was stopped.",
            ),
            Error::Builtin(crate::Error::Arithmetic { op }) => {
                let text = op.as_str();
                if text.starts_with("list index ") || text == "a list index must be a whole number" {
                    Diagnostic::new(Code::ArithmeticError, span, text)
                        .with_message_fields(op.operands().iter().cloned())
                } else {
                    let prefix = format!("`{goal}` tried to ");
                    let offset = prefix.len();
                    Diagnostic::new(
                        Code::ArithmeticError,
                        span,
                        format!("{prefix}{op}, which has no answer."),
                    )
                    .with_message_fields(op.operands().iter().map(|r| r.start + offset..r.end + offset))
                }
            }
            Error::Builtin(crate::Error::ListTooLong { length }) => Diagnostic::new(
                Code::SizeLimitExceeded,
                span,
                format!("`{goal}` made a list or answer that's too big."),
            )
            .with_note(format!(
                "it asked for a list of {length} items; at most {} are allowed",
                MAX_LIST_SIZE
            )),
            Error::Builtin(crate::Error::ListCountCapped) => Diagnostic::new(
                Code::SizeLimitExceeded,
                span,
                format!("`{goal}` made a list or answer that's too big."),
            )
            .with_note(format!(
                "it asked for a list of more than {MAX_LIST_SIZE} items; at most {MAX_LIST_SIZE} are allowed"
            )),
            // The evaluator reports a built-in that ran out of fuel as `OutOfFuel`, so it never arrives wrapped.
            Error::Builtin(crate::Error::Internal | crate::Error::OutOfFuel | crate::Error::OutOfMemory) => {
                return Diagnostic::internal_error();
            }
            Error::OutOfFuel { max_fuel } => Diagnostic::new(
                Code::BudgetExceeded,
                span,
                format!("`{goal}` took too many steps and was stopped."),
            )
            .with_note(format!("it may take {max_fuel} steps (fuel)")),
            Error::OutOfMemory { max_memory } => Diagnostic::new(
                Code::MemoryLimitExceeded,
                span,
                format!("`{goal}` needed more memory than it's allowed."),
            )
            .with_note(format!("it may allocate {max_memory} bytes")),
            Error::Interrupted => {
                Diagnostic::new(Code::Timeout, span, format!("`{goal}` ran too long and was stopped."))
            }
            Error::TooDeep { max_depth } => Diagnostic::new(
                Code::NestingTooDeep,
                span,
                format!("`{goal}`'s code called itself too deeply (more than {max_depth} levels)."),
            ),
            Error::ScratchFull { max_bytes } => Diagnostic::new(
                Code::NestingTooDeep,
                span,
                format!(
                    "`{goal}`'s code nested too deeply: its lists inside lists needed more than {} of working space \
                     at once.",
                    working_space(*max_bytes)
                ),
            ),
        };
        // The innermost `MAX_ITEM_NOTES`, outermost of them first, then how many lists enclose those (D-196).
        let shown = self.elements.len().min(MAX_ITEM_NOTES);
        let diag = self.elements.iter().take(shown).rev().fold(diag, |diag, i| {
            diag.with_note(format!("this happened at item {i} of a list (counting from 0)"))
        });
        match self.elements.len() - shown {
            0 => diag,
            1 => diag.with_note("and 1 more enclosing list"),
            more => diag.with_note(format!("and {more} more enclosing lists")),
        }
    }
}

/// `bytes` of scratch stack in words: whole MiB as such, anything else in bytes.
fn working_space(bytes: u64) -> String {
    if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{bytes} bytes")
    }
}

#[cfg(test)]
mod tests {
    use super::{Error, HostBudget, Scratch};

    #[test]
    fn host_budget_stays_exhausted_after_the_byte_or_frame_limit() {
        for bytes in [7, 8, 9] {
            let budget = HostBudget::new(bytes, 128);
            assert_eq!(budget.reserve(8), bytes >= 8);
            assert_eq!(budget.remaining(), if bytes >= 8 { bytes - 8 } else { bytes });
            assert_eq!(budget.exhausted(), bytes < 8);
        }
        let budget = HostBudget::new(0, 128);
        assert!(budget.enter(127));
        assert!(budget.enter(128));
        assert!(!budget.enter(129));
        assert!(!budget.enter(1));
        assert!(!budget.reserve(0));
    }

    /// Every evaluation step returns a `Result` holding an [`Error`], on the interpreter's Rust stack (R-RUN-25): an
    /// effect failure's text is boxed so an error is no bigger than the built-in error it wraps. Unboxed, P4m's effect
    /// errors overflowed the 64 MiB stack of AC-SBX-22's deepest local recursion in a debug build.
    #[test]
    fn an_error_is_no_bigger_than_a_builtin_error() {
        assert!(std::mem::size_of::<Error>() <= std::mem::size_of::<crate::Error>());
    }

    /// R-RUN-39: frames may fill the budget exactly; a push past it fails and opens nothing, as a growth by one more
    /// item does, and a pop gives the bytes back.
    #[test]
    fn the_scratch_stack_fills_exactly_and_a_push_past_it_opens_nothing() {
        assert_eq!(Scratch::frame(0), 64);
        assert_eq!(Scratch::frame(10_000), 64 + 24 * 10_000);
        let mut stack = Scratch::new(2 * Scratch::frame(1));
        assert_eq!(stack.push(Scratch::frame(1)), Ok(()));
        assert_eq!(stack.push(Scratch::frame(0)), Ok(()));
        assert_eq!(stack.push(24), Ok(()));
        assert_eq!(stack.push(1), Err(Error::ScratchFull { max_bytes: 176 }));
        assert_eq!(stack.open(), 176);
        stack.pop(Scratch::frame(0) + 24);
        assert_eq!(stack.open(), Scratch::frame(1));
        assert_eq!(stack.push(u64::MAX), Err(Error::ScratchFull { max_bytes: 176 }));
    }
}
