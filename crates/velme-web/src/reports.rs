//! The browser subset of the shared CLI report format.

use velme_builtins::execution::HostBudget;
use velme_diagnostics::Diagnostic;
use velme_diagnostics::render::{JsonDiagnostic, JsonLabel, LineIndex};
use velme_runtime_core::embed::bindings;
use velme_runtime_core::locked;
use velme_runtime_core::report::{self, CallJson, EncodeError, Envelope, JSON_FORMAT, JsonResult};
use velme_runtime_core::sched::GoalRun;
use velme_runtime_core::trace::OrderedValue;
use velme_sema::hir::{GoalId, Program};

use crate::project::{MAX_MESSAGE_BYTES, REPORT_HEADER_BYTES, spend};
use crate::{HostTag, Outcome};

type BrowserResult<'a> = JsonResult<'a, (), (), (), crate::preview::Preview<'a>>;

// Separate from the small terminal host tag. A maximum-size body may expand sixfold
// when escaped. Always fit the actual complete envelope, even with this reserve.
const PREVIEW_RESERVE: u64 = 512 * 1024;

pub(super) fn preview(
    path: &str,
    source: &str,
    diagnostics: &[Diagnostic],
    goal: &str,
    requests: &crate::preview::Requests,
    host: &HostBudget,
    schedule: impl FnOnce() -> Result<GoalRun, HostTag>,
) -> Result<Outcome, HostTag> {
    let reserved = PREVIEW_RESERVE.min(host.remaining());
    if !host.reserve(reserved) {
        return Err(HostTag::BrowserResourceLimit);
    }
    let execution = schedule();
    host.release(reserved);
    let log = requests.take()?;
    let remaining = host.remaining() as usize;
    let run = match execution {
        Ok(run) => run,
        Err(HostTag::BrowserResourceLimit) => return overflow(goal, &log, false, remaining),
        Err(tag) => return Err(tag),
    };
    if host.exhausted() {
        return overflow(goal, &log, run.had_staged_files, remaining);
    }
    if !run.reproducible() {
        return Err(HostTag::WatchdogStop);
    }

    let render = || {
        // A staging conflict leaves no final batch, even though the run staged files.
        let batch = run.staged_files().unwrap_or_default();
        let mut available = remaining;
        spend(
            &mut available,
            batch
                .iter()
                .map(|(path, _)| size_of::<velme_runtime_core::files::StagedFile>() + path.len())
                .sum(),
        )?;
        let mut report = Report::new(path, source, diagnostics, available)?;
        report.run(goal, &run, false)?;
        report.preview(&log, &batch, run.outcome.is_err(), run.had_staged_files)?;
        report.finish()
    };
    match render() {
        Err(HostTag::BrowserResourceLimit | HostTag::ReportTooLarge) => {
            overflow(goal, &log, run.had_staged_files, remaining)
        }
        outcome => outcome,
    }
}

fn overflow(goal: &str, log: &crate::preview::PreviewLog, staged: bool, remaining: usize) -> Result<Outcome, HostTag> {
    // No diagnostic projections or run values compete with the retained requests.
    let mut report = Report::new("", "", &[], remaining)?;
    report.envelope.status = "failed";
    let mut result = report.goal(goal, &[])?;
    result.status = "failed";
    let mut preview = crate::preview::Preview::new(log, &[], true, staged);
    preview.mark_overflow();
    result.outbound_preview = Some(preview);
    report.envelope.results.push(result);
    report.finish()
}

/// A Check report with the goals' signature and the ones that can run, which the CLI's envelope never has (R-WEB-16,
/// R-WEB-18).
#[derive(serde::Serialize)]
struct Signed<'a, 'b> {
    #[serde(flatten)]
    envelope: &'b Envelope<BrowserResult<'a>>,
    signature: Option<&'b serde_json::Value>,
    locked: Option<&'b [&'b str]>,
}

/// The browser-only members of a Check report. Each part that fitted holds what `remaining` was before it.
struct Extras<'a> {
    signature: Option<(serde_json::Value, usize)>,
    locked: Option<(Vec<&'a str>, usize)>,
}

pub(super) struct Report<'a> {
    path: &'a str,
    lines: LineIndex<'a>,
    envelope: Envelope<BrowserResult<'a>>,
    remaining: usize,
    serializer_scratch: usize,
    extras: Option<Extras<'a>>,
    #[cfg(feature = "parity")]
    report_limit: Option<usize>,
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
            extras: None,
            #[cfg(feature = "parity")]
            report_limit: None,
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
            let heap = file
                + d.message.len()
                + labels
                + notes
                + d.help.as_ref().map_or(0, |help| help.len())
                + d.input_heap_bytes();
            spend(&mut self.remaining, 4 * size_of::<JsonDiagnostic>() + heap)?;
        }
        Ok(())
    }

    /// Adds the signature of the goals of `program` and those that can run, given the ones whose own artifact `loaded`.
    /// Either is `null` when its working memory doesn't fit what the rest of the report left, the signature last
    /// (R-WEB-16, R-WEB-18).
    pub(super) fn signature(&mut self, program: &'a Program, source: &str, loaded: &[GoalId]) {
        let signature = self.admitted(|reserve| bindings::signature(program, source, reserve));
        let locked = signature
            .is_some()
            .then(|| self.admitted(|reserve| locked::runnable(program, loaded, reserve)))
            .flatten();
        self.extras = Some(Extras { signature, locked });
    }

    fn admitted<T>(&mut self, make: impl FnOnce(&mut dyn FnMut(u64) -> bool) -> Option<T>) -> Option<(T, usize)> {
        let before = self.remaining;
        let made =
            make(&mut |bytes| usize::try_from(bytes).is_ok_and(|bytes| spend(&mut self.remaining, bytes).is_ok()));
        if made.is_none() {
            self.remaining = before;
        }
        made.map(|made| (made, before))
    }

    /// Encodes the report with both extras, or without `locked`, or without either, the first that fits.
    fn encode_extras(&mut self, extras: &Extras<'_>, limit: usize) -> Result<String, EncodeError> {
        let mut signature = extras.signature.as_ref();
        let mut locked = extras.locked.as_ref();
        loop {
            let signed = Signed {
                envelope: &self.envelope,
                signature: signature.map(|(signature, _)| signature),
                locked: locked.map(|(locked, _)| locked.as_slice()),
            };
            let encoded = report::encode(&signed, limit.min(self.remaining));
            let given_up = locked.take().map(|&(_, before)| before);
            match given_up.or_else(|| signature.take().map(|&(_, before)| before)) {
                Some(before) if matches!(encoded, Err(EncodeError::Limit)) => self.remaining = before,
                _ => return encoded,
            }
        }
    }

    fn goal(&mut self, goal: &str, diagnostics: &[Diagnostic]) -> Result<BrowserResult<'a>, HostTag> {
        // Vec growth can briefly overlap the old buffer.
        spend(&mut self.remaining, 4 * size_of::<BrowserResult<'a>>() + goal.len())?;
        self.reserve_diagnostics(diagnostics)?;
        Ok(JsonResult {
            trust: None,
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
            shortcuts: None,
            weak_checks: None,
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

    pub(super) fn trust(&mut self, trust: &'a velme_runtime_core::trust::Trust) -> Result<(), HostTag> {
        self.envelope
            .results
            .last_mut()
            .ok_or(HostTag::MalformedProtocol)?
            .trust = Some(trust);
        Ok(())
    }

    pub(super) fn preview(
        &mut self,
        log: &'a crate::preview::PreviewLog,
        batch: &'a [velme_runtime_core::files::StagedFile],
        incomplete: bool,
        local_files_staged: bool,
    ) -> Result<(), HostTag> {
        spend(&mut self.remaining, batch.len() * 64)?;
        let result = self.envelope.results.last_mut().ok_or(HostTag::MalformedProtocol)?;
        result.outbound_preview = Some(crate::preview::Preview::new(log, batch, incomplete, local_files_staged));
        Ok(())
    }

    // Fit a whole-request prefix, counting the actual escaped JSON envelope (R-RUN-44).
    fn encode(&mut self, limit: usize) -> Result<String, EncodeError> {
        match self.envelope.encode(limit) {
            Err(EncodeError::Limit) => {}
            other => return other,
        }
        let result = self.envelope.results.last_mut().ok_or(EncodeError::Limit)?;
        let preview = result.outbound_preview.as_mut().ok_or(EncodeError::Limit)?;
        preview.mark_overflow();
        result.result = None;
        result.trace = None;
        result.calls.clear();
        let requests = preview.requests;
        // Keep requests first. A large access log must not crowd out the terminal report.
        let accesses = preview.data_access;
        let mut low = 0;
        let mut high = requests.len() + accesses.len();
        while low < high {
            let count = (low + high).div_ceil(2);
            self.prefix(requests, accesses, count)?;
            match self.envelope.encode(limit) {
                Ok(_) => low = count,
                Err(EncodeError::Limit) => high = count - 1,
                Err(error) => return Err(error),
            }
        }
        self.prefix(requests, accesses, low)?;
        self.envelope.encode(limit)
    }

    fn prefix(
        &mut self,
        requests: &'a [crate::preview::Prepared],
        accesses: &'a [crate::preview::DataAccess],
        count: usize,
    ) -> Result<(), EncodeError> {
        let preview = self
            .envelope
            .results
            .last_mut()
            .and_then(|r| r.outbound_preview.as_mut())
            .ok_or(EncodeError::Limit)?;
        preview.requests = requests.get(..count.min(requests.len())).ok_or(EncodeError::Limit)?;
        preview.data_access = accesses
            .get(..count.saturating_sub(requests.len()))
            .ok_or(EncodeError::Limit)?;
        Ok(())
    }

    #[cfg(feature = "parity")]
    pub(super) fn tighten(&mut self, probe: &crate::parity::Probe) {
        self.report_limit = probe.report;
        if let Some(result) = self.envelope.results.last_mut()
            && let Some(limit) = probe.trace
        {
            result.trace = result.trace.take().map(|trace| trace.with_value_limit(limit));
        }
    }

    pub(super) fn finish(mut self) -> Result<Outcome, HostTag> {
        spend(&mut self.remaining, self.serializer_scratch)?;
        let message_limit = MAX_MESSAGE_BYTES - REPORT_HEADER_BYTES;
        #[cfg(feature = "parity")]
        let message_limit = message_limit.min(self.report_limit.unwrap_or(message_limit));
        let encoded = match self.extras.take() {
            Some(extras) => self.encode_extras(&extras, message_limit),
            None => self.encode(message_limit.min(self.remaining)),
        };
        let byte_limit = message_limit.min(self.remaining);
        encoded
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
            binding: "binding".repeat(1_024).into(),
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

    /// AC-WEB-15 and AC-WEB-18: a report whose signature or `locked` doesn't fit its working memory, or whose encoding with
    /// it doesn't fit, arrives with `null` and otherwise as it would without one, `locked` giving way first. If even that
    /// doesn't fit, the report's own limit applies.
    #[test]
    fn ac_web_15_signature_gives_way_to_the_report() {
        let source = "language: velme/0.3\ngoal Echo(x: Number) -> Number:\n    plan: \"Echo.\"\n";
        let program = velme_sema::analyze(&velme_syntax::SourceFile::new("a.velme", source))
            .0
            .expect("a program");
        let encoded = |remaining: usize, signed: bool| {
            let mut report = Report::new("a.velme", source, &[], WORKING_BYTES).expect("report");
            report.remaining = remaining;
            if signed {
                report.signature(&program, source, &[GoalId(0)]);
            }
            report.finish().map(|outcome| match outcome {
                Outcome::Report(bytes) => String::from_utf8(bytes).expect("UTF-8"),
                other => panic!("{other:?}"),
            })
        };
        let plain = encoded(WORKING_BYTES, false).expect("a report");
        let full = encoded(WORKING_BYTES, true).expect("a report");
        assert!(full.contains("\"signature\"") && !plain.contains("\"signature\""));
        let unsigned = plain.replace("\n}\n", ",\n  \"signature\": null,\n  \"locked\": null\n}\n");
        let locked = ",\n  \"locked\": [\n    \"Echo\"\n  ]\n}\n";
        assert!(full.ends_with(locked), "{full}");
        let signed = full.replace(locked, ",\n  \"locked\": null\n}\n");
        // What each part takes: the projection, then the walk over the calls.
        let (mut projection, mut walk) = (0, 0);
        bindings::signature(&program, source, |bytes| {
            projection = bytes as usize;
            true
        })
        .expect("a signature");
        locked::runnable(&program, &[GoalId(0)], |bytes| {
            walk = bytes as usize;
            true
        })
        .expect("the goals");
        assert!(projection > unsigned.len() && walk > 0);
        // Too little for the projection, then enough for it but one byte short of the encoding with it. The same follows
        // for the goals that can run, whose memory comes out of what the signature left.
        let both = projection + walk + full.len();
        for (remaining, expected) in [
            (unsigned.len(), &unsigned),
            (projection - 1, &unsigned),
            (projection, &unsigned),
            (projection + signed.len() - 1, &unsigned),
            (projection + signed.len(), &signed),
            (both - 1, &signed),
            (both, &full),
        ] {
            assert_eq!(
                &encoded(remaining, true).expect("the report arrives"),
                expected,
                "{remaining}"
            );
        }
        assert_eq!(encoded(unsigned.len() - 1, true), Err(HostTag::BrowserResourceLimit));
    }

    #[test]
    fn preview_fits_whole_escaped_requests_and_flags_the_truncated_prefix() {
        use velme_runtime_core::config::ProjectConfig;

        let config = ProjectConfig::parse(
            r#"[effects.send]
events = { origin = "https://api.example.net", path = "/events/{id}", params = { id = "uint" }, methods = ["POST"] }
"#,
            "velme.toml",
        )
        .expect("route");
        let host = HostBudget::new(WORKING_BYTES as u64, 128);
        let requests = crate::preview::Requests::default();
        for ordinal in 0..3 {
            let args = [
                Value::text("events"),
                Value::text(r#"{"id":4}"#),
                Value::text(&"\"".repeat(512)),
            ];
            requests
                .prepare(&config.send, &host, &[], ordinal, "notify", &args)
                .expect("prepared");
        }
        let requests = requests.take().expect("requests");
        let mut run = GoalRun::unstarted("Preview", GoalKind::Leaf);
        run.outcome = Ok(Value::Boolean(true));
        let mut report = Report::new("a.velme", "", &[], WORKING_BYTES).expect("report");
        report.run("Preview", &run, false).expect("result");
        report.preview(&requests, &[], false, false).expect("preview");
        let json = report.encode(3500).expect("fitted preview");
        assert!(json.contains(r#""truncated": true"#));
        assert!(json.contains(r#""public_path": "/events/4""#));
        assert!(json.contains(r#""ordinal": 0"#));
        assert!(!json.contains(r#""ordinal": 1"#));
        assert!(json.len() <= 3500);
    }

    #[test]
    fn preview_host_budget_exhaustion_retains_a_whole_screened_prefix() {
        let config = velme_runtime_core::config::ProjectConfig::parse(
            r#"[effects.send]
events = { origin = "https://api.example.net", path = "/events", methods = ["POST"] }
"#,
            "velme.toml",
        )
        .expect("route");
        let requests = crate::preview::Requests::default();
        let host = HostBudget::new(PREVIEW_RESERVE + 150 * 1024, 128);
        let outcome = preview("a.velme", "", &[], "Preview", &requests, &host, || {
            let args = [
                Value::text("events"),
                Value::text("{}"),
                Value::text(&"\u{1}".repeat(65536)),
            ];
            for ordinal in 0..2 {
                requests
                    .prepare(&config.send, &host, &[], ordinal, "notify", &args)
                    .expect("prepared");
            }
            assert!(requests.prepare(&config.send, &host, &[], 2, "notify", &args).is_err());
            assert!(host.exhausted());
            let mut run = GoalRun::unstarted("Preview", GoalKind::Leaf);
            run.had_staged_files = true;
            Ok(run)
        })
        .expect("terminal report");
        let Outcome::Report(bytes) = outcome else {
            panic!("expected prefix")
        };
        let json = String::from_utf8(bytes).expect("UTF-8");
        for field in [
            r#""truncated": true"#,
            r#""incomplete": true"#,
            r#""local_files_staged": true"#,
            r#""overflow": "browser_resource_limit""#,
            r#""prepared_count": 2"#,
            r#""encounter_index": 0"#,
        ] {
            assert!(json.contains(field), "{field}");
        }
        assert!(!json.contains(r#""encounter_index": 1"#));
        assert_eq!(json.matches(r"\u0001").count(), 65536);

        // Exhaustion before the first request is distinguishable unless even the header cannot fit.
        for bytes in [8192, 1] {
            let host = HostBudget::new(bytes, 128);
            let outcome = preview("a.velme", "", &[], "Preview", &requests, &host, || {
                assert!(!host.reserve(1));
                Err(HostTag::BrowserResourceLimit)
            });
            if bytes == 1 {
                assert!(matches!(outcome, Err(HostTag::BrowserResourceLimit)));
            } else {
                let Ok(Outcome::Report(bytes)) = outcome else {
                    panic!("expected empty prefix")
                };
                assert!(
                    String::from_utf8(bytes)
                        .expect("JSON")
                        .contains(r#""prepared_count": 0"#)
                );
            }
        }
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
