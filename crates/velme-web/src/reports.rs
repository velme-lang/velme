//! The browser subset of the shared CLI report format.

use velme_diagnostics::Diagnostic;
use velme_diagnostics::render::{JsonDiagnostic, JsonLabel, LineIndex};
use velme_runtime_core::report::{CallJson, EncodeError, Envelope, JSON_FORMAT, JsonResult};
use velme_runtime_core::sched::GoalRun;
use velme_runtime_core::trace::OrderedValue;

use crate::project::{MAX_MESSAGE_BYTES, REPORT_HEADER_BYTES, spend};
use crate::{HostTag, Outcome};

pub(super) struct Report<'a> {
    path: &'a str,
    lines: LineIndex<'a>,
    envelope: Envelope<JsonResult<'a>>,
    remaining: usize,
    serializer_scratch: usize,
}

impl<'a> Report<'a> {
    pub(super) fn new(
        path: &'a str,
        source: &'a str,
        diagnostics: &[Diagnostic],
        mut remaining: usize,
    ) -> Result<Self, HostTag> {
        let lines = source.bytes().filter(|&byte| byte == b'\n').count() + 1;
        spend(
            &mut remaining,
            lines.max(4) * 2 * (size_of::<usize>() + size_of::<bool>()),
        )?;
        let mut report = Self {
            path,
            lines: LineIndex::new(source),
            remaining,
            serializer_scratch: 0,
            envelope: Envelope {
                format: JSON_FORMAT,
                status: "ok",
                results: Vec::new(),
                diagnostics: Vec::new(),
                notices: Vec::new(),
                summary: None,
            },
        };
        report.diagnostics(diagnostics)?;
        Ok(report)
    }

    pub(super) fn diagnostics(&mut self, diagnostics: &[Diagnostic]) -> Result<(), HostTag> {
        self.reserve_diagnostics(diagnostics)?;
        if diagnostics.iter().any(Diagnostic::is_error) {
            self.envelope.status = "failed";
        }
        self.envelope.diagnostics.extend(
            diagnostics
                .iter()
                .map(|d| JsonDiagnostic::new(d, self.path, &self.lines)),
        );
        Ok(())
    }

    fn reserve_diagnostics(&mut self, diagnostics: &[Diagnostic]) -> Result<(), HostTag> {
        for d in diagnostics {
            let file = d.file.as_ref().map_or(self.path.len(), |file| file.len());
            let labels = d
                .labels
                .iter()
                .map(|label| size_of::<JsonLabel>() + label.text.len())
                .sum::<usize>();
            let notes = d
                .notes
                .iter()
                .map(|note| size_of::<String>() + note.len())
                .sum::<usize>();
            let heap = file + d.message.len() + labels + notes + d.help.as_ref().map_or(0, |help| help.len());
            spend(&mut self.remaining, 4 * size_of::<JsonDiagnostic>() + heap)?;
        }
        Ok(())
    }

    fn goal(&mut self, goal: &str, diagnostics: &[Diagnostic]) -> Result<JsonResult<'a>, HostTag> {
        // Vec growth can briefly overlap the old buffer.
        spend(&mut self.remaining, 4 * size_of::<JsonResult<'a>>() + goal.len())?;
        self.reserve_diagnostics(diagnostics)?;
        Ok(JsonResult {
            goal: goal.to_owned(),
            status: if diagnostics.is_empty() { "ok" } else { "failed" },
            diagnostics: diagnostics
                .iter()
                .map(|d| JsonDiagnostic::new(d, self.path, &self.lines))
                .collect(),
            result: None,
            artifact: None,
            trace: None,
            mutation: None,
            branch_coverage: None,
            calls: Vec::new(),
            saved: Vec::new(),
            outbound_preview: None,
            outbound: None,
            historical_send: None,
            local_publication: None,
        })
    }

    pub(super) fn failed(&mut self, goal: &str, diagnostics: &[Diagnostic]) -> Result<(), HostTag> {
        self.envelope.status = "failed";
        let result = self.goal(goal, diagnostics)?;
        self.envelope.results.push(result);
        Ok(())
    }

    pub(super) fn run(&mut self, goal: &str, run: &'a GoalRun, trace: bool) -> Result<(), HostTag> {
        let mut result = match &run.outcome {
            Ok(value) => {
                let mut result = self.goal(goal, &[])?;
                result.result = Some(OrderedValue(value).redacting(None));
                result
            }
            Err(failed) => {
                self.envelope.status = "failed";
                let scratch = failed.diagnostic_projection_bytes();
                spend(&mut self.remaining, scratch)?;
                let result = self.goal(goal, &failed.diagnostics())?;
                self.remaining += scratch;
                result
            }
        };
        for call in &run.calls {
            spend(
                &mut self.remaining,
                size_of::<CallJson>() + call.binding.len() + call.callee.len(),
            )?;
        }
        result.calls = run
            .calls
            .iter()
            .map(|call| CallJson::of(call, &str::to_owned))
            .collect();
        for path in &run.saved {
            spend(
                &mut self.remaining,
                size_of::<velme_runtime_core::report::SavedJson>() + path.len(),
            )?;
        }
        result.saved = run
            .saved
            .iter()
            .map(|path| velme_runtime_core::report::SavedJson { path: path.clone() })
            .collect();
        if trace {
            self.serializer_scratch = trace_scratch(run);
            result.trace = Some(run.trace(self.path));
        }
        self.envelope.results.push(result);
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<Outcome, HostTag> {
        spend(&mut self.remaining, self.serializer_scratch)?;
        let message_limit = MAX_MESSAGE_BYTES - REPORT_HEADER_BYTES;
        let byte_limit = message_limit.min(self.remaining);
        self.envelope
            .encode(byte_limit)
            .map(|json| Outcome::Report(json.into_bytes()))
            .map_err(|error| match error {
                EncodeError::Limit if byte_limit == message_limit => HostTag::ReportTooLarge,
                EncodeError::Limit => HostTag::BrowserResourceLimit,
                EncodeError::Serialization => HostTag::MalformedProtocol,
            })
    }
}

// Trace is borrowed. The serializer creates temporary arrays of views and diagnostic chains; a
// child's scratch overlaps its ancestors', while sibling projections run one at a time.
fn trace_scratch(run: &GoalRun) -> usize {
    const VIEW_BYTES: usize = 128;
    let gate_views = run
        .gates
        .iter()
        .map(|gate| gate.conds.len() + gate.not_taken.len())
        .max()
        .unwrap_or(0);
    let check_views = run.checks.iter().map(|check| check.values.len()).max().unwrap_or(0);
    let calls = run
        .calls
        .iter()
        .map(|call| call.args.len() * VIEW_BYTES + call.run.as_ref().map_or(0, trace_scratch))
        .max()
        .unwrap_or(0);
    let failure = run
        .outcome
        .as_ref()
        .err()
        .map_or(0, |failed| failed.diagnostic_projection_bytes());
    (run.inputs.len() + run.calls.len() + run.gates.len() + run.checks.len()) * VIEW_BYTES
        + calls.max(failure).max(gate_views.max(check_views) * VIEW_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{TERMINAL_REPLY_BYTES, WORKING_BYTES};
    use velme_builtins::Value;
    use velme_runtime_core::sched::CallRun;
    use velme_sema::hir::GoalKind;

    #[test]
    fn report_projection_reserves_line_index_diagnostics_calls_and_trace() {
        let source = "\n".repeat(1_024);
        assert!(matches!(
            Report::new("a.velme", &source, &[], 1_024),
            Err(HostTag::BrowserResourceLimit)
        ));

        let mut report = Report::new("a.velme", "", &[], 1_024).expect("empty projection");
        let mut diagnostic = Diagnostic::internal_error();
        diagnostic.message = "x".repeat(1_024);
        assert_eq!(report.diagnostics(&[diagnostic]), Err(HostTag::BrowserResourceLimit));
        assert!(report.envelope.diagnostics.is_empty());

        let mut run = GoalRun::unstarted("Example", GoalKind::Leaf);
        run.outcome = Ok(Value::text("result"));
        run.calls.push(CallRun {
            binding: "binding".repeat(1_024),
            callee: "Callee".into(),
            wave: 1,
            index: None,
            args: Vec::new(),
            run: None,
        });
        let mut report = Report::new("a.velme", "", &[], 4_096).expect("empty projection");
        assert_eq!(report.run("Example", &run, false), Err(HostTag::BrowserResourceLimit));
        assert!(report.envelope.results.is_empty());

        run.inputs = (0..64).map(|_| (String::new(), Value::text(""))).collect();
        let mut report = Report::new("a.velme", "", &[], WORKING_BYTES).expect("empty projection");
        report.run("Example", &run, true).expect("trace views");
        report.remaining = trace_scratch(&run) - 1;
        assert!(matches!(report.finish(), Err(HostTag::BrowserResourceLimit)));
    }

    #[test]
    fn report_limit_counts_the_complete_frame_with_an_independent_terminal_reserve() {
        let mut report = Report::new("a.velme", "", &[], WORKING_BYTES).expect("empty projection");
        report.envelope.notices.push(String::new());
        let overhead = REPORT_HEADER_BYTES + report.envelope.encode(MAX_MESSAGE_BYTES).expect("empty notice").len();
        for size in [MAX_MESSAGE_BYTES - 1, MAX_MESSAGE_BYTES, MAX_MESSAGE_BYTES + 1] {
            let mut report = Report::new("a.velme", "", &[], WORKING_BYTES).expect("empty projection");
            report.envelope.notices.push("x".repeat(size - overhead));
            match report.finish() {
                Ok(Outcome::Report(bytes)) if size <= MAX_MESSAGE_BYTES => {
                    assert_eq!(REPORT_HEADER_BYTES + bytes.len(), size);
                }
                Err(tag @ HostTag::ReportTooLarge) if size > MAX_MESSAGE_BYTES => {
                    let message = tag.report_message().expect("learner message");
                    assert_eq!(tag.as_str(), "browser_resource_limit");
                    assert_eq!(
                        message,
                        "This report is too large for the Playground. No files were saved."
                    );
                    assert!(2 * REPORT_HEADER_BYTES + tag.as_str().len() + message.len() <= TERMINAL_REPLY_BYTES);
                }
                _ => panic!("wrong report outcome at {size} bytes"),
            }
        }
    }
}
