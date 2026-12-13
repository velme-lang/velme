//! Host-supplied rendering and screening for sensitive effect data (R-SEC-14).

use std::{borrow::Cow, fmt};
use velme_builtins::Value;

/// Redacts and detects sensitive material in runtime reports (R-SEC-14).
pub trait Redaction: fmt::Debug + Send + Sync {
    /// Redacts sensitive text.
    fn redact<'a>(&self, text: &'a str) -> Cow<'a, str>;
    /// Renders a redacted value for people.
    fn display_value(&self, value: &Value) -> String;
    /// Detects sensitive material in text.
    fn contains_in(&self, text: &str) -> bool;
    /// Detects sensitive material in structured JSON.
    fn contains_json(&self, json: &serde_json::Value) -> bool;
    /// Detects sensitive material in a Velme value.
    fn sensitive_value(&self, value: &Value) -> bool {
        serde_json::to_value(crate::trace::OrderedValue(value)).map_or(true, |json| self.contains_json(&json))
    }
    /// Streams text with sensitive material redacted.
    fn write_redacted(&self, text: &str, writer: &mut dyn fmt::Write) -> fmt::Result;
}

pub(crate) fn redacted<'a>(snapshot: Option<&dyn Redaction>, text: &'a str) -> Cow<'a, str> {
    snapshot.map_or_else(|| Cow::Borrowed(text), |snapshot| snapshot.redact(text))
}
