//! Effect handlers supplied to the execution backends (R-RUN-05).

use std::sync::Mutex;

use velme_builtins::Value;
use velme_builtins::effect::{EffectHandler, InvocationStep};
use velme_builtins::execution::Failure;

/// A call received by a stub effect handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectCall {
    /// The path from the entry goal.
    pub path: Vec<InvocationStep>,
    /// This invocation's operation ordinal.
    pub ordinal: u64,
    /// Operation name.
    pub operation: String,
    /// Evaluated arguments.
    pub args: Vec<Value>,
}

/// A handler that records calls and answers with a supplied value or failure.
#[derive(Debug)]
pub struct StubEffectHandler {
    answer: Result<Value, Failure>,
    calls: Mutex<Vec<EffectCall>>,
}

impl StubEffectHandler {
    /// A stub returning `answer` on each call.
    pub fn new(answer: Result<Value, Failure>) -> Self {
        Self {
            answer,
            calls: Mutex::new(Vec::new()),
        }
    }

    /// The calls observed so far, including calls whose answer failed.
    pub fn calls(&self) -> Vec<EffectCall> {
        self.calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl EffectHandler for StubEffectHandler {
    fn perform(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
    ) -> Result<Value, Failure> {
        self.calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(EffectCall {
                path: path.to_vec(),
                ordinal,
                operation: operation.to_owned(),
                args: args.to_vec(),
            });
        self.answer.clone()
    }
}

/// The production handler, whose operations are added in later slices.
#[derive(Debug)]
pub struct RealEffectHandler {
    _config: crate::EffectConfig,
    _root: std::path::PathBuf,
}

impl RealEffectHandler {
    /// Create the run handler with the approved grant and project root.
    pub fn new(config: crate::EffectConfig, root: std::path::PathBuf) -> Self {
        Self {
            _config: config,
            _root: root,
        }
    }
}

#[derive(Debug)]
pub(crate) struct DenyEffectHandler;

impl EffectHandler for DenyEffectHandler {
    fn perform(
        &self,
        _path: &[InvocationStep],
        _ordinal: u64,
        operation: &str,
        _args: &[Value],
    ) -> Result<Value, Failure> {
        Err(velme_builtins::execution::Error::EffectUnavailable {
            operation: operation.to_owned(),
        }
        .into())
    }
}

impl EffectHandler for RealEffectHandler {
    fn perform(
        &self,
        _path: &[InvocationStep],
        _ordinal: u64,
        operation: &str,
        _args: &[Value],
    ) -> Result<Value, Failure> {
        Err(velme_builtins::execution::Error::EffectUnavailable {
            operation: operation.to_owned(),
        }
        .into())
    }
}
