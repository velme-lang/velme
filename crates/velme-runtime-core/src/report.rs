//! Shared Check and Run machine reports (R-CLI-08/15/17/27).

use std::io::{self, Write};

use serde::Serialize;
use velme_diagnostics::render::{self, JsonDiagnostic, JsonSpan};

use crate::files::PublicationState;
use crate::sched::{CallRun, CallStatus};
use crate::trace::{DisplayValue, Trace};

/// The Check and Run machine-report format (D-49).
pub const JSON_FORMAT: &str = "velme-cli/1";

/// The machine-report envelope, with results in caller order (R-CLI-15).
#[derive(Serialize)]
pub struct Envelope<R> {
    /// Report format identifier (D-49).
    pub format: &'static str,
    /// Report status (R-CLI-15).
    pub status: &'static str,
    /// Per-goal results (R-CLI-15).
    pub results: Vec<R>,
    /// Diagnostics in report order (R-CLI-08).
    pub diagnostics: Vec<JsonDiagnostic>,
    /// Display notices in emission order (R-CLI-15).
    pub notices: Vec<String>,
    /// Optional build summary (R-SYNTH-21).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<serde_json::Value>,
}

/// One goal in the `--json` envelope (R-CLI-15).
#[derive(Serialize)]
pub struct JsonResult<'a, A = (), M = (), B = (), P = (), O = (), S = ()> {
    /// Operation evidence, omitted by the Stage 1 adapter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trust: Option<&'a crate::trust::Trust>,
    /// Reported goal name (R-CLI-15).
    pub goal: String,
    /// Report status (R-CLI-15).
    pub status: &'static str,
    /// Diagnostics in report order (R-CLI-08).
    pub diagnostics: Vec<JsonDiagnostic>,
    /// Result value in type-field order (R-CLI-27).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<DisplayValue<'a>>,
    /// What `velme artifact` shows, beside `result`, which is only ever a goal's value (D-111).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<A>,
    /// Optional run trace (R-RUN-19).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace: Option<Trace<'a>>,
    /// Optional mutation analysis (R-CLI-36).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mutation: Option<M>,
    /// Optional branch coverage (R-CLI-36).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_coverage: Option<B>,
    /// Optional shortcut probe (R-CLI-42).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shortcuts: Option<S>,
    /// Its checks that tested nothing, in source order: empty if there are none, and left out if nobody looked (R-CLI-41).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weak_checks: Option<Vec<WeakCheckJson>>,
    /// The goals it called, in source order (R-CLI-27).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<CallJson>,
    /// The files a run saved, in staging order (R-CLI-27, 0.3).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub saved: Vec<SavedJson>,
    /// Optional outbound preview (R-CLI-37).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outbound_preview: Option<P>,
    /// Optional delivery report (R-CLI-37).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outbound: Option<O>,
    /// Optional replay delivery claims (R-CLI-33).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub historical_send: Option<&'a serde_json::Value>,
    /// Optional file publication state (R-RUN-34).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_publication: Option<PublicationState>,
}

/// One check that tested nothing, in the `--json` envelope (R-CLI-41).
#[derive(Debug, Clone, Serialize)]
pub struct WeakCheckJson {
    /// Why, from an open set of names.
    pub kind: &'static str,
    /// The source to change: a check part, or the goal's name for a whole-goal finding.
    pub span: JsonSpan,
}

/// One file a run saved, in the `--json` envelope (R-CLI-27, D-201).
#[derive(Debug, Clone, Serialize)]
pub struct SavedJson {
    /// Project-relative slash path (R-CLI-19).
    pub path: String,
}

/// One call of a goal in the `--json` envelope (R-CLI-27): its binding, the goal called and how it ended.
#[derive(Serialize, Clone)]
pub struct CallJson {
    binding: String,
    goal: String,
    /// A `for` iteration's item index (R-CLI-27, `runtime/30` R-RUN-30).
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<usize>,
    status: &'static str,
}

impl CallJson {
    /// Projects one completed call, keeping binding order and redaction (R-CLI-27).
    pub fn of(call: &CallRun, redact: &impl Fn(&str) -> String) -> CallJson {
        CallJson {
            binding: redact(&call.binding),
            goal: redact(&call.callee),
            index: call.index,
            status: match call.status() {
                CallStatus::Ok => "ok",
                CallStatus::Failed => "failed",
                CallStatus::Skipped => "skipped",
            },
        }
    }
}

/// Failure to encode a machine report within the host's byte allowance (D-295).
#[derive(Debug)]
pub enum EncodeError {
    /// The complete escaped report, including its newline, exceeds the allowance.
    Limit,
    /// Serialization or UTF-8 validation failed.
    Serialization,
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Limit => f.write_str("the report exceeds its byte limit"),
            Self::Serialization => f.write_str("the report could not be serialized"),
        }
    }
}

impl<R: Serialize> Envelope<R> {
    /// Encodes the canonical UTF-8 report, including the CLI's escaping and newline (R-CLI-17, D-295).
    pub fn encode(&self, limit: usize) -> Result<String, EncodeError> {
        encode(self, limit)
    }
}

/// Encodes a host's own `report` around an [`Envelope`] as [`Envelope::encode`] would.
pub fn encode(report: &impl Serialize, limit: usize) -> Result<String, EncodeError> {
    let available = limit.checked_sub(1).ok_or(EncodeError::Limit)?;
    let mut count = ReportSink::new(available, ByteCount);
    count.write_report(report)?;
    let size = limit - count.remaining;

    let mut output = String::new();
    output.try_reserve_exact(size).map_err(|_| EncodeError::Limit)?;
    ReportSink::new(size - 1, &mut output).write_report(report)?;
    output.push('\n');
    Ok(output)
}

struct ByteCount;

impl std::fmt::Write for ByteCount {
    fn write_str(&mut self, _: &str) -> std::fmt::Result {
        Ok(())
    }
}

struct ReportSink<W> {
    remaining: usize,
    out: W,
    limit_hit: bool,
}

impl<W: std::fmt::Write> ReportSink<W> {
    fn new(remaining: usize, out: W) -> Self {
        Self {
            remaining,
            out,
            limit_hit: false,
        }
    }

    fn write_report(&mut self, value: &impl Serialize) -> Result<(), EncodeError> {
        serde_json::to_writer_pretty(&mut *self, value).map_err(|_| {
            if self.limit_hit {
                EncodeError::Limit
            } else {
                EncodeError::Serialization
            }
        })
    }
}

impl<W: std::fmt::Write> std::fmt::Write for ReportSink<W> {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let Some(remaining) = self.remaining.checked_sub(text.len()) else {
            self.limit_hit = true;
            return Err(std::fmt::Error);
        };
        self.remaining = remaining;
        self.out.write_str(text)
    }
}

impl<W: std::fmt::Write> Write for ReportSink<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // The pretty formatter writes ASCII fragments and whole UTF-8 string or raw JSON fragments.
        let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
        render::write_escaped_json(text, self).map_err(io::Error::other)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_is_counted_with_canonical_escaping_before_the_write_pass() {
        use std::cell::Cell;

        struct Measured<'a>(&'a Cell<usize>);
        impl Serialize for Measured<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                self.0.set(self.0.get() + 1);
                serializer.serialize_str("quote: \" • bidi: \u{202e} • ß")
            }
        }
        let visits = Cell::new(0);
        let envelope = Envelope {
            format: JSON_FORMAT,
            status: "ok",
            results: vec![Measured(&visits)],
            diagnostics: Vec::new(),
            notices: Vec::new(),
            summary: None,
        };
        let prior = serde_json::to_string_pretty(&envelope).expect("unescaped JSON");
        let expected = render::escape_json(&prior) + "\n";
        visits.set(0);
        assert!(matches!(envelope.encode(expected.len() - 1), Err(EncodeError::Limit)));
        assert_eq!(visits.get(), 1, "an oversized report gets no write pass");
        visits.set(0);
        assert_eq!(envelope.encode(expected.len()).expect("fits exactly"), expected);
        assert_eq!(visits.get(), 2, "the same writer counts, then emits");
    }

    #[test]
    fn output_limit_counts_escaping_and_newline() {
        let mut envelope = Envelope::<()> {
            format: JSON_FORMAT,
            status: "ok",
            results: Vec::new(),
            diagnostics: Vec::new(),
            notices: vec!["test \u{202e} and ß".into()],
            summary: None,
        };
        let base = envelope.encode(1024).expect("report bytes");
        let target = 32 * 1024 * 1024;
        for size in [target - 1, target, target + 1] {
            envelope.notices[0].truncate("test \u{202e} and ß".len());
            envelope.notices[0].extend(std::iter::repeat_n('a', size - base.len()));
            match envelope.encode(target) {
                Ok(bytes) => {
                    assert!(size <= target);
                    assert_eq!(bytes.len(), size);
                    assert!(bytes.contains("\\u202e and ß"));
                    assert!(bytes.ends_with('\n'));
                }
                Err(EncodeError::Limit) => assert_eq!(size, target + 1),
                Err(error) => panic!("{error}"),
            }
        }
    }
}
