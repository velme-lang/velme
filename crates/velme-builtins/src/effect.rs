//! The effect boundary shared by the interpreter, runtime and sandbox (R-RUN-05).

use crate::{Value, execution::Failure};

/// One step in a goal invocation's path from the entry goal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvocationStep {
    /// A call binding.
    Binding(String),
    /// An iteration of a `for` binding.
    Index(usize),
}

/// Performs an effect on behalf of one invocation. Implementations must be safe to share across workers.
pub trait EffectHandler: std::fmt::Debug + Send + Sync {
    /// Perform an operation at `path` and `ordinal` with its evaluated arguments.
    fn perform(&self, path: &[InvocationStep], ordinal: u64, operation: &str, args: &[Value])
    -> Result<Value, Failure>;
}
