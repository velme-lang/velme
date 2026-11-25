//! The execution types both backends share (D-114): what an invocation may spend and has spent, how it is stopped
//! from outside, and how it fails, with the wording of each failure (`reference/90`), so the interpreter and the
//! WASM backend report the same failure in the same words (INV-3).

use std::sync::Arc;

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

/// A question asked of the outside at fixed points of the fuel meter: has the run been stopped? It is how the
/// wall-clock watchdog reaches an evaluation without the interpreter holding a clock (`runtime/30` R-RUN-05, D-10): a
/// run that is never stopped never notices it.
#[derive(Clone)]
pub struct Interrupt(Arc<dyn Fn() -> bool + Send + Sync>);

impl Interrupt {
    /// An interrupt that fires once `stopped` returns `true`.
    pub fn new(stopped: impl Fn() -> bool + Send + Sync + 'static) -> Interrupt {
        Interrupt(Arc::new(stopped))
    }

    /// Whether the run has been stopped.
    pub fn stopped(&self) -> bool {
        (self.0)()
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
    /// An effect operation is not implemented by this runtime yet.
    EffectUnavailable {
        /// The requested operation.
        operation: String,
    },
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
            Error::EffectUnavailable { .. } => Code::InternalError,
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
            Error::EffectUnavailable { operation } => {
                return Diagnostic::internal_error().with_note(format!(
                    "effect operation `{operation}` is not available until a later slice"
                ));
            }
            Error::Builtin(crate::Error::Arithmetic { op }) => Diagnostic::new(
                Code::ArithmeticError,
                span,
                format!("`{goal}` tried to {op}, which has no answer."),
            ),
            Error::Builtin(crate::Error::ListTooLong { length }) => Diagnostic::new(
                Code::SizeLimitExceeded,
                span,
                format!("`{goal}` made a list or answer that's too big."),
            )
            .with_note(format!(
                "it asked for a list of {length} items; at most {} are allowed",
                MAX_LIST_SIZE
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
    use super::{Error, Scratch};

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
