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

/// The final result of an effect and the number of retry attempts it needed.
///
/// A result of `RunStopped` is not an effect result: the run stopped before or while the operation waited, so the
/// outcome is never recorded or replayed as the operation's answer.
#[derive(Debug)]
pub struct EffectOutcome {
    /// The final effect value or failure, including timing failures.
    pub result: Result<Value, Failure>,
    /// Retries after the initial attempt.
    pub retries: u32,
    /// Whether a request of a fetch went through a proxy; the trace marks it, and never records the proxy's URL
    /// (`runtime/30` R-RUN-37).
    pub proxied: bool,
}

/// Whether the whole run has stopped; an operation that waits polls it between network requests.
pub type StopCheck<'a> = dyn Fn() -> bool + Send + Sync + 'a;

/// Performs an effect on behalf of one invocation. Implementations must be safe to share across workers.
///
/// `perform_with_stop` is the one required method; `perform` and `perform_with_outcome` call it with a run that never
/// stops.
pub trait EffectHandler: std::fmt::Debug + Send + Sync {
    /// Perform an operation at `path` and `ordinal` with its evaluated arguments, observing a whole-run stop between
    /// network requests.
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> EffectOutcome;

    /// Perform an effect and report whether it attempted the requested read or GET at the I/O boundary.
    fn perform_with_access(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> (EffectOutcome, bool) {
        (self.perform_with_stop(path, ordinal, operation, args, stopped), false)
    }

    /// The configured send body limit, beyond the fixed operand ceiling (RFC 0007 §6).
    fn send_body_limit(&self) -> Option<u64> {
        None
    }

    /// Validate and perform a send after checking stop state (RFC 0007 §6).
    fn perform_send(
        &self,
        call: crate::send::Call<'_>,
        stopped: &StopCheck<'_>,
        charge: &mut dyn FnMut(u64) -> Result<(), Failure>,
    ) -> Result<Value, Failure> {
        if stopped() {
            return Err(crate::execution::Error::RunStopped.into());
        }
        let args = call.validate(self.send_body_limit(), charge)?;
        self.perform_with_stop(call.path, call.ordinal, call.operation, &args, stopped)
            .result
    }

    /// Perform an operation, retaining its retry count with the final result for effect tracing.
    fn perform_with_outcome(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
    ) -> EffectOutcome {
        self.perform_with_stop(path, ordinal, operation, args, &|| false)
    }

    /// Perform an operation and return only its result.
    fn perform(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
    ) -> Result<Value, Failure> {
        self.perform_with_stop(path, ordinal, operation, args, &|| false).result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers with whether the run had stopped when it was asked.
    #[derive(Debug)]
    struct Probe;
    impl EffectHandler for Probe {
        fn perform_with_stop(
            &self,
            _: &[InvocationStep],
            _: u64,
            _: &str,
            _: &[Value],
            stopped: &StopCheck<'_>,
        ) -> EffectOutcome {
            EffectOutcome {
                result: Ok(Value::Boolean(stopped())),
                retries: 1,
                proxied: false,
            }
        }
    }

    /// Architect review M1: one required method backs every entry point, and the defaults pass "never stopped".
    #[test]
    fn arch_m1_one_required_method_backs_every_entry_point() {
        assert_eq!(Probe.perform(&[], 0, "now_ms", &[]).unwrap(), Value::Boolean(false));
        let outcome = Probe.perform_with_outcome(&[], 0, "now_ms", &[]);
        assert_eq!(outcome.result.unwrap(), Value::Boolean(false));
        assert_eq!(outcome.retries, 1);
        let outcome = Probe.perform_with_stop(&[], 0, "now_ms", &[], &|| true);
        assert_eq!(outcome.result.unwrap(), Value::Boolean(true));
    }
}

/// One literal answer to an effect operation in an example (R-GOAL-31).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectStub {
    /// The operation's catalog name.
    pub op: String,
    /// Its literal arguments, matched by value.
    pub args: Vec<Value>,
    /// The answer, kept exactly as authored.
    pub result: Value,
}

/// A whole Text literal in pasteable Velme syntax, without human-display truncation.
pub fn text_literal(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The exact call in a missing-answer diagnostic; catalog arguments are Text or absent.
pub fn effect_call(operation: &str, args: &[Value]) -> String {
    let args = args
        .iter()
        .map(|v| match v {
            Value::Text(text) => text_literal(text),
            _ => String::from("…"),
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("{operation}({args})")
}

/// Result Text bytes and list items, headers included, for effect fuel (R-IR-28, D-204).
pub fn effect_size(value: &Value) -> (u64, u64) {
    match value {
        Value::Text(text) => (u64::try_from(text.len()).unwrap_or(u64::MAX), 0),
        Value::List(items) => items.iter().fold(
            (0, u64::try_from(items.len()).unwrap_or(u64::MAX)),
            |(bytes, count), item| {
                let (more_bytes, more_items) = effect_size(item);
                (bytes.saturating_add(more_bytes), count.saturating_add(more_items))
            },
        ),
        Value::Record(record) => record.fields.iter().fold((0_u64, 0_u64), |(bytes, count), (_, value)| {
            let (more_bytes, more_items) = effect_size(value);
            (bytes.saturating_add(more_bytes), count.saturating_add(more_items))
        }),
        _ => (0, 0),
    }
}
