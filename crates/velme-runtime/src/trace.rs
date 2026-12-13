//! The trace (`runtime/30` §8): the tree of what a run did, made from its [`GoalRun`] records, ordered by source order
//! and never by completion time. Everything in it but the `*_us` timing fields is the same for every `--jobs` and every
//! run (R-RUN-12); comparisons ignore those.

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt::{self, Write as _};
use std::io;
use std::time::Duration;

use serde::Serialize;
use serde::ser::{Error as _, SerializeMap, SerializeSeq as _, Serializer};
use serde_json::Value as Json;
use velme_builtins::Value;
use velme_builtins::effect::InvocationStep;
use velme_builtins::limits::{MAX_OUTPUT_BYTES, MAX_TRACE_VALUE_BYTES};
use velme_ir::display_value;

use crate::events::{EffectEvent, EventArgs, EventFailure, EventResult};
use crate::sched::{CallRun, CallStatus, CheckRun, GateRun, GoalRun};

#[cfg(feature = "fetch")]
type Credentials = crate::FetchCredentials;
#[cfg(not(feature = "fetch"))]
type Credentials = ();

#[derive(Debug, Clone, Copy, Default)]
struct DisplayFields<'a>(Option<&'a Credentials>);

impl DisplayFields<'_> {
    fn text(self, text: &str) -> Cow<'_, str> {
        #[cfg(feature = "fetch")]
        {
            crate::credentials::redacted(self.0, text)
        }
        #[cfg(not(feature = "fetch"))]
        {
            Cow::Borrowed(text)
        }
    }

    fn human_value(self, value: &Value) -> String {
        #[cfg(feature = "fetch")]
        if let Some(snapshot) = self.0 {
            return snapshot.display_value(value);
        }
        display_value(value)
    }

    fn failure(self, failed: &crate::sched::Failed) -> Cow<'_, crate::sched::Failed> {
        #[cfg(feature = "fetch")]
        if let Some(snapshot) = self.0 {
            let mut failed = failed.clone();
            failed.redact(snapshot);
            return Cow::Owned(failed);
        }
        Cow::Borrowed(failed)
    }

    fn number<T: Copy + fmt::Display>(self, number: Option<T>) -> Option<T> {
        #[cfg(feature = "fetch")]
        if let Some(snapshot) = self.0 {
            return number.filter(|n| !snapshot.contains_in(&n.to_string()));
        }
        number
    }
}

struct DisplayText<'a>(&'a str, DisplayFields<'a>);

impl fmt::Display for DisplayText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(feature = "fetch")]
        if let Some(snapshot) = self.1.0 {
            return snapshot.write_redacted(self.0, f);
        }
        f.write_str(self.0)
    }
}

impl Serialize for DisplayText<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.1.0.is_some() {
            serializer.collect_str(self)
        } else {
            serializer.serialize_str(self.0)
        }
    }
}

/// The version of the trace JSON, which changes only by adding fields (R-RUN-19).
pub const TRACE_VERSION: u32 = 1;

/// A value that serializes as JSON by the one mapping (D-23, `language/11` R-TYP-23): records' fields in declaration
/// order, numbers as R-TYP-08 spells them. (A `serde_json::Value` would sort the fields.) Canonical JSON for hashing
/// stays sorted and is `velme-ir`'s.
#[derive(Debug, Clone, Copy)]
pub struct OrderedValue<'a>(pub &'a Value);

#[cfg(feature = "fetch")]
impl<'a> OrderedValue<'a> {
    /// Serialize a display value with credentials masked, without copying the value tree (R-CLI-17).
    pub fn redacting(self, credentials: Option<&'a crate::FetchCredentials>) -> DisplayValue<'a> {
        DisplayValue(self.0, DisplayFields(credentials))
    }
}

impl Serialize for OrderedValue<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        DisplayValue(self.0, DisplayFields::default()).serialize(serializer)
    }
}

/// A borrowed JSON value for display, with optional credential redaction (R-CLI-17).
pub struct DisplayValue<'a>(&'a Value, DisplayFields<'a>);

impl Serialize for DisplayValue<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Number(n) => {
                let spelling = n.to_string();
                let shown = self.1.text(&spelling);
                if shown != spelling {
                    return serializer.serialize_str(&shown);
                }
                let number: serde_json::Number = spelling.parse().map_err(S::Error::custom)?;
                number.serialize(serializer)
            }
            Value::Text(text) => DisplayText(text, self.1).serialize(serializer),
            Value::Date(date) => DisplayText(&date.to_string(), self.1).serialize(serializer),
            Value::Boolean(b) => {
                let spelling = if *b { "true" } else { "false" };
                let shown = self.1.text(spelling);
                if shown != spelling {
                    serializer.serialize_str(&shown)
                } else {
                    serializer.serialize_bool(*b)
                }
            }
            Value::Nothing => serializer.serialize_none(),
            Value::Map(_) | Value::Entry(_) => Err(S::Error::custom("body-only map values have no JSON mapping")),
            Value::List(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items.iter() {
                    seq.serialize_element(&DisplayValue(item, self.1))?;
                }
                seq.end()
            }
            Value::Record(record) => {
                let mut map = serializer.serialize_map(Some(record.fields.len()))?;
                for (name, item) in &record.fields {
                    map.serialize_entry(&DisplayText(name, self.1), &DisplayValue(item, self.1))?;
                }
                map.end()
            }
        }
    }
}

/// The run's trace as a serializable tree (`velme trace --json`, `tooling/40` §3.2): `version`, `file`
/// (project-relative, R-CLI-19), `reproducible` (D-10) and the root `goal` event, with its `call` events nested in
/// source order. Timing fields and `stopped_by` can differ between runs. Oversized values and values past the trace
/// value budget are left out and `"truncated": true` stands in their place (R-RUN-20).
#[derive(Debug, Clone, Copy)]
pub struct Trace<'a> {
    run: &'a GoalRun,
    file: &'a str,
    fields: DisplayFields<'a>,
}

impl<'a> Trace<'a> {
    /// Use the run's credential snapshot when rendering this trace (R-CLI-17).
    #[cfg(feature = "fetch")]
    pub fn redacting(mut self, credentials: Option<&'a crate::FetchCredentials>) -> Self {
        self.fields = DisplayFields(credentials);
        self
    }

    /// The failed run's diagnostics as shown to the user (R-RUN-09, R-CLI-17).
    pub fn diagnostics(&self) -> Vec<velme_diagnostics::Diagnostic> {
        match &self.run.outcome {
            Ok(_) => Vec::new(),
            Err(failed) => self.fields.failure(failed).diagnostics(),
        }
    }

    /// The seed, if it can be shown (R-CLI-17, D-201).
    pub fn seed(&self) -> Option<u64> {
        self.fields.number(self.run.run_seed)
    }

    /// The run limit reached, with its goal name safe for display (R-CLI-17, D-187).
    pub fn stopped_by(&self) -> Option<Cow<'a, str>> {
        let stopped = &self.run.stopped_by.as_ref()?.0;
        if let Some(goal) = stopped.strip_prefix("calls:")
            && let Cow::Owned(goal) = self.fields.text(goal)
        {
            return Some(Cow::Owned(format!("calls:{goal}")));
        }
        Some(Cow::Borrowed(stopped))
    }

    /// The human trace, indented by nesting and without timings (R-RUN-19, R-RUN-20).
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        if !self.run.reproducible() {
            out.push_str("This run isn't reproducible: it was stopped by the clock.\n");
        }
        goal_text(self.run, 0, &mut out, self.fields);
        out
    }

    /// The trace as a `serde_json::Value`, whose object keys are sorted: for looking at, not for output.
    pub fn to_json(&self) -> Json {
        serde_json::to_value(self).unwrap_or(Json::Null)
    }

    #[cfg(test)]
    pub(crate) fn goal_json_with_limit(&self, limit: u64) -> Json {
        serde_json::to_value(GoalEvent(self.run, &ValueBudget::with_fields(limit, self.fields))).unwrap_or(Json::Null)
    }
}

impl GoalRun {
    /// This run's trace, for `file` (project-relative).
    pub fn trace<'a>(&'a self, file: &'a str) -> Trace<'a> {
        Trace {
            run: self,
            file,
            fields: DisplayFields::default(),
        }
    }

    /// The trace for a person, indented by nesting and without timings (`runtime/30` R-RUN-19, R-RUN-20).
    pub fn trace_text(&self) -> String {
        self.trace("").to_text()
    }

    /// Hands this run to `write` to be stored — as a cached result, a verification verdict or a saved trace — unless it
    /// isn't reproducible, when nothing is written and `None` is returned (`runtime/30` R-RUN-14, D-10). Every such
    /// write goes through here.
    pub fn persist_if_reproducible<T>(&self, write: impl FnOnce(&GoalRun) -> T) -> Option<T> {
        self.reproducible().then(|| write(self))
    }
}

impl Serialize for Trace<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("version", &TRACE_VERSION)?;
        map.serialize_entry("file", &self.fields.text(self.file))?;
        map.serialize_entry("reproducible", &self.run.reproducible())?;
        if let Some(stopped) = self.stopped_by() {
            map.serialize_entry("stopped", &true)?;
            map.serialize_entry("stopped_by", &stopped)?;
        }
        if let Some(seed) = self.seed() {
            map.serialize_entry("run_seed", &seed)?;
        }
        if let Some(now) = self.fields.number(self.run.now_ms) {
            map.serialize_entry("now_ms", &now)?;
        }
        let budget = ValueBudget::with_fields(MAX_TRACE_VALUE_BYTES, self.fields);
        map.serialize_entry("goal", &GoalEvent(self.run, &budget))?;
        map.end()
    }
}

/// Microseconds, saturating.
fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// The shared budget for value entries, which become `truncated` when oversized or past the budget (R-RUN-20): never
/// `null`, which is what `nothing` is.
struct ValueBudget<'a> {
    remaining: Cell<u64>,
    cut: Cell<bool>,
    fields: DisplayFields<'a>,
}

impl<'a> ValueBudget<'a> {
    #[cfg(test)]
    fn new(bytes: u64) -> Self {
        Self::with_fields(bytes, DisplayFields::default())
    }

    fn with_fields(bytes: u64, fields: DisplayFields<'a>) -> Self {
        Self {
            remaining: Cell::new(bytes),
            cut: Cell::new(false),
            fields,
        }
    }

    fn keep(&self, value: &Value) -> bool {
        if self.cut.get() {
            return false;
        }
        // Measure the masked JSON without allocating it. An individually oversized slot is skipped without spending
        // the shared budget, as before, so the measure must distinguish the two limits.
        let mut size = ValueSize(0);
        if serde_json::to_writer(&mut size, &DisplayValue(value, self.fields)).is_err() {
            return false;
        }
        if size.0 > self.remaining.get() {
            self.cut.set(true);
            return false;
        }
        self.remaining.set(self.remaining.get() - size.0);
        true
    }
}

struct ValueSize(u64);

impl io::Write for ValueSize {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if len > MAX_OUTPUT_BYTES - self.0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        self.0 += len;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn entry<M: SerializeMap>(map: &mut M, value: &Value, budget: &ValueBudget) -> Result<(), M::Error> {
    entry_as(map, "value", value, budget)
}

/// [`entry`] under the member name `key`: an effect event's `result` is cut like a goal's `value`.
fn entry_as<M: SerializeMap>(map: &mut M, key: &str, value: &Value, budget: &ValueBudget) -> Result<(), M::Error> {
    if budget.keep(value) {
        map.serialize_entry(key, &DisplayValue(value, budget.fields))
    } else {
        map.serialize_entry("truncated", &true)
    }
}

/// A value in a list of an event, with its name if it has one.
struct Slot<'a>(Option<&'a str>, &'a Value, &'a ValueBudget<'a>);

impl Serialize for Slot<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(name) = self.0 {
            map.serialize_entry("name", &self.2.fields.text(name))?;
        }
        entry(&mut map, self.1, self.2)?;
        map.end()
    }
}

/// A serializable view of one event of the trace.
enum Event<'a> {
    Call(&'a CallRun, &'a ValueBudget<'a>),
    Check(&'a CheckRun, &'a ValueBudget<'a>),
    Slot(Slot<'a>),
}

impl Serialize for Event<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Event::Call(call, budget) => call_event(call, budget, serializer),
            Event::Check(check, budget) => check_event(check, budget, serializer),
            Event::Slot(slot) => slot.serialize(serializer),
        }
    }
}

struct GoalEvent<'a>(&'a GoalRun, &'a ValueBudget<'a>);

impl Serialize for GoalEvent<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let run = self.0;
        let budget = self.1;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("goal", &budget.fields.text(&run.goal))?;
        map.serialize_entry("artifact", &run.artifact.map(|a| a.to_string()))?;
        map.serialize_entry("kind", &run.kind)?;
        let inputs: Vec<Event<'_>> = run
            .inputs
            .iter()
            .map(|(name, value)| Event::Slot(Slot(Some(name), value, budget)))
            .collect();
        map.serialize_entry("inputs", &inputs)?;
        // 0.3's optional `effects[]`, in ordinal order, before the goal's value (R-RUN-37, D-191).
        if !run.effects.is_empty() {
            let effects: Vec<EffectView<'_>> = run.effects.iter().map(|e| EffectView(e, Some(budget))).collect();
            map.serialize_entry("effects", &effects)?;
        }
        match &run.outcome {
            Ok(value) => {
                map.serialize_entry("outcome", "ok")?;
                entry(&mut map, value, budget)?;
            }
            Err(failed) => {
                map.serialize_entry("outcome", "failed")?;
                let failed = budget.fields.failure(failed);
                if let Some(first) = failed.diagnostics().first() {
                    map.serialize_entry(
                        "failure",
                        &Failure {
                            code: first.code.as_str(),
                            message: &first.message,
                            path: failed.path(),
                        },
                    )?;
                }
            }
        }
        map.serialize_entry("fuel", &run.fuel)?;
        map.serialize_entry("memory", &run.memory)?;
        map.serialize_entry("start_us", &micros(run.timing.start))?;
        map.serialize_entry("end_us", &micros(run.timing.end))?;
        map.serialize_entry("duration_us", &micros(run.timing.end.saturating_sub(run.timing.start)))?;
        let calls: Vec<Event<'_>> = run.calls.iter().map(|call| Event::Call(call, budget)).collect();
        map.serialize_entry("calls", &calls)?;
        // 0.3's optional `gates[]`, present when a conditional block was evaluated (R-RUN-29, D-189).
        if !run.gates.is_empty() {
            let gates: Vec<GateEvent<'_>> = run.gates.iter().map(|gate| GateEvent(gate, budget.fields)).collect();
            map.serialize_entry("gates", &gates)?;
        }
        let checks: Vec<Event<'_>> = run.checks.iter().map(|check| Event::Check(check, budget)).collect();
        map.serialize_entry("checks", &checks)?;
        map.end()
    }
}

/// An `effect` entry of a goal's `effects[]` (`runtime/30` R-RUN-37, D-205): `path`, `ordinal`, `op`, `args` (or
/// `args_digest` under `none`), then `result`, `digest` or `failure`, `status` for a fetch's digest, `retries` and
/// `proxy`. Without a budget nothing is cut, as in a record (D-191).
struct EffectView<'a>(&'a EffectEvent, Option<&'a ValueBudget<'a>>);

impl Serialize for EffectView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (event, budget) = (self.0, self.1);
        let fields = budget.map_or_else(DisplayFields::default, |budget| budget.fields);
        let mut map = serializer.serialize_map(None)?;
        let path: Vec<PathStep<'_>> = event.path.iter().map(|step| PathStep(step, fields)).collect();
        map.serialize_entry("path", &path)?;
        map.serialize_entry("ordinal", &event.ordinal)?;
        map.serialize_entry("op", &event.op)?;
        match &event.args {
            EventArgs::Send(send) => {
                map.serialize_entry("mode", send.mode)?;
                map.serialize_entry("method", &send.method)?;
                map.serialize_entry("label", &send.label)?;
                map.serialize_entry("encounter_index", &send.encounter_index)?;
                map.serialize_entry("request_digest", &send.request_digest)?;
                map.serialize_entry("request_bytes", &send.request_bytes)?;
            }
            EventArgs::SendPreparationRefused => {}
            EventArgs::Digest(digest) => map.serialize_entry("args_digest", digest)?,
            EventArgs::Values(values) => {
                let args: Vec<Cut<'_>> = values.iter().map(|arg| Cut(arg, budget)).collect();
                map.serialize_entry("args", &args)?;
            }
        }
        match &event.outcome {
            Err(EventFailure::SendStopped) => map.serialize_entry("stopped", &true)?,
            Err(failure) => map.serialize_entry("failure", &FailureView(failure, fields))?,
            Ok(EventResult::Value(Value::Boolean(true))) if matches!(&event.args, EventArgs::Send(_)) => {
                map.serialize_entry("result", &true)?;
            }
            Ok(EventResult::Value(value)) => match budget {
                Some(budget) => entry_as(&mut map, "result", value, budget)?,
                None => map.serialize_entry("result", &OrderedValue(value))?,
            },
            Ok(
                EventResult::Digest { digest, bytes, status }
                | EventResult::SendResponse {
                    digest, bytes, status, ..
                },
            ) => {
                map.serialize_entry("digest", &serde_json::json!({"digest": digest, "bytes": bytes}))?;
                if let Some(status) = status {
                    map.serialize_entry("status", &DisplayValue(status, fields))?;
                }
            }
        }
        if let Some(retries) = event.retries {
            map.serialize_entry("retries", &retries)?;
        }
        if event.proxy {
            map.serialize_entry("proxy", &true)?;
        }
        map.end()
    }
}

/// One step of an invocation path: a binding name, or a `for` iteration's index (`language/14` §6).
struct PathStep<'a>(&'a InvocationStep, DisplayFields<'a>);

impl Serialize for PathStep<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            InvocationStep::Binding(name) => serializer.serialize_str(&self.1.text(name)),
            InvocationStep::Index(index) => serializer.serialize_u64(u64::try_from(*index).unwrap_or(u64::MAX)),
        }
    }
}

/// An argument as a value slot: `{"value": …}`, or `{"truncated": true}` past the budget.
struct Cut<'a>(&'a Value, Option<&'a ValueBudget<'a>>);

impl Serialize for Cut<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        match self.1 {
            Some(budget) => entry(&mut map, self.0, budget)?,
            None => map.serialize_entry("value", &OrderedValue(self.0))?,
        }
        map.end()
    }
}

/// An effect's structured failure (D-205 (3)): kept in full under every policy.
struct FailureView<'a>(&'a EventFailure, DisplayFields<'a>);

impl Serialize for FailureView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("code", self.0.code())?;
        match self.0 {
            EventFailure::Effect {
                action,
                target,
                reason,
                help,
                ..
            } => {
                map.serialize_entry("action", action)?;
                map.serialize_entry("target", &self.1.text(target))?;
                map.serialize_entry("reason", reason)?;
                if let Some(help) = help {
                    map.serialize_entry("help", help)?;
                }
            }
            EventFailure::Limit { cap_ms } => map.serialize_entry("cap_ms", cap_ms)?,
            EventFailure::SendRefused(reason) => map.serialize_entry("reason", reason)?,
            EventFailure::Other { .. } | EventFailure::SendStopped => {}
        }
        map.end()
    }
}

/// A structured effect failure as JSON (D-205 (3)).
pub(crate) fn failure_json(failure: &EventFailure) -> Json {
    serde_json::to_value(FailureView(failure, DisplayFields::default())).unwrap_or(Json::Null)
}

/// `event` as JSON with nothing cut, for a record (`runtime/30` R-RUN-38): its keys are sorted when the document is
/// written canonically.
pub(crate) fn effect_json(event: &EffectEvent) -> Result<Json, crate::events::EncodeError> {
    serde_json::to_value(EffectView(event, None)).map_err(|_| crate::events::EncodeError)
}

/// A `gate` entry (`runtime/30` §8): `form`, `conds` as `{text, value}` (no `value` on a failing one), `taken` unless
/// no arm was, and `not_taken` as `{arm, binding, goal}` (D-192).
struct GateEvent<'a>(&'a GateRun, DisplayFields<'a>);

impl Serialize for GateEvent<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Cond<'a> {
            text: Cow<'a, str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            value: Option<bool>,
        }
        #[derive(Serialize)]
        struct Line<'a> {
            arm: usize,
            binding: Cow<'a, str>,
            goal: Cow<'a, str>,
        }
        let gate = self.0;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("form", gate.form.as_str())?;
        let conds: Vec<Cond<'_>> = gate
            .conds
            .iter()
            .map(|(text, value)| Cond {
                text: self.1.text(text),
                value: *value,
            })
            .collect();
        map.serialize_entry("conds", &conds)?;
        if let Some(taken) = gate.taken {
            map.serialize_entry("taken", &taken)?;
        }
        let not_taken: Vec<Line<'_>> = gate
            .not_taken
            .iter()
            .map(|line| Line {
                arm: line.arm,
                binding: self.1.text(&line.binding),
                goal: self.1.text(&line.goal),
            })
            .collect();
        map.serialize_entry("not_taken", &not_taken)?;
        map.end()
    }
}

#[derive(Serialize)]
struct Failure<'a> {
    code: &'a str,
    message: &'a str,
    path: &'a [String],
}

fn call_event<S: Serializer>(call: &CallRun, budget: &ValueBudget, serializer: S) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(None)?;
    map.serialize_entry("binding", &budget.fields.text(&call.binding))?;
    map.serialize_entry("goal", &budget.fields.text(&call.callee))?;
    map.serialize_entry("wave", &call.wave)?;
    if let Some(index) = call.index {
        map.serialize_entry("index", &index)?;
    }
    let args: Vec<Event<'_>> = call
        .args
        .iter()
        .map(|arg| Event::Slot(Slot(None, arg, budget)))
        .collect();
    map.serialize_entry("args", &args)?;
    map.serialize_entry("outcome", status(call.status()))?;
    if let Some(run) = &call.run {
        if let Ok(value) = &run.outcome {
            entry(&mut map, value, budget)?;
        }
        map.serialize_entry("run", &GoalEvent(run, budget))?;
    }
    map.end()
}

fn check_event<S: Serializer>(check: &CheckRun, budget: &ValueBudget, serializer: S) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(None)?;
    map.serialize_entry("text", &budget.fields.text(&check.text))?;
    map.serialize_entry(
        "span",
        &Span {
            start: check.span.start,
            end: check.span.end,
        },
    )?;
    map.serialize_entry("passed", &check.passed)?;
    let values: Vec<Part<'_>> = check
        .values
        .iter()
        .map(|p| Part(&p.text, p.value.as_ref(), budget))
        .collect();
    map.serialize_entry("values", &values)?;
    map.end()
}

#[derive(Serialize)]
struct Span {
    start: usize,
    end: usize,
}

/// A path or helper call of a failed check and its value, if it was evaluated.
struct Part<'a>(&'a str, Option<&'a Value>, &'a ValueBudget<'a>);

impl Serialize for Part<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("text", &self.2.fields.text(self.0))?;
        if let Some(value) = self.1 {
            entry(&mut map, value, self.2)?;
        }
        map.end()
    }
}

fn status(status: CallStatus) -> &'static str {
    match status {
        CallStatus::Ok => "ok",
        CallStatus::Failed => "failed",
        CallStatus::Skipped => "skipped",
    }
}

fn mark(ok: bool) -> &'static str {
    if ok { "✓" } else { "✗" }
}

/// One goal event and everything under it, `depth` levels in. Values are cut as R-RUN-20 says.
fn goal_text(run: &GoalRun, depth: usize, out: &mut String, fields: DisplayFields<'_>) {
    let pad = "  ".repeat(depth);
    let kind = serde_json::to_value(run.kind)
        .ok()
        .and_then(|k| k.as_str().map(str::to_owned))
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "{pad}{}  {kind}  {}  fuel {}, memory {} bytes",
        fields.text(&run.goal),
        mark(run.outcome.is_ok()),
        run.fuel,
        run.memory
    );
    if let Some(artifact) = run.artifact {
        let _ = writeln!(out, "{pad}  artifact {artifact}");
    }
    for (name, value) in &run.inputs {
        let _ = writeln!(
            out,
            "{pad}  input {} = {}",
            fields.text(name),
            fields.human_value(value)
        );
    }
    for effect in &run.effects {
        let _ = writeln!(
            out,
            "{pad}  effect {}",
            effect.line_with(&|value| fields.human_value(value))
        );
    }
    for call in &run.calls {
        let shown = match &call.run {
            Some(GoalRun { outcome: Ok(value), .. }) => format!("{}  {}", mark(true), fields.human_value(value)),
            Some(_) => mark(false).to_owned(),
            None => "skipped".to_owned(),
        };
        let args: Vec<String> = call.args.iter().map(|value| fields.human_value(value)).collect();
        let index = call.index.map(|k| format!("[{k}]")).unwrap_or_default();
        let _ = writeln!(
            out,
            "{pad}  wave {}: {}{index} = {}({})  {shown}",
            call.wave,
            fields.text(&call.binding),
            fields.text(&call.callee),
            args.join(", ")
        );
        if let Some(child) = &call.run {
            goal_text(child, depth + 2, out, fields);
        }
    }
    for gate in &run.gates {
        let conds: Vec<String> = gate
            .conds
            .iter()
            .map(|(text, value)| match value {
                Some(value) => format!("`{}` = {value}", fields.text(text)),
                None => format!("`{}` failed", fields.text(text)),
            })
            .collect();
        let _ = writeln!(out, "{pad}  {}: {}", gate.form.as_str(), conds.join(", "));
        for line in &gate.not_taken {
            let _ = writeln!(
                out,
                "{pad}    {} = {}(…)  not taken",
                fields.text(&line.binding),
                fields.text(&line.goal)
            );
        }
    }
    for check in &run.checks {
        let _ = writeln!(
            out,
            "{pad}  check `{}`  {}",
            fields.text(&check.text),
            mark(check.passed)
        );
        for part in &check.values {
            match &part.value {
                Some(value) => {
                    let _ = writeln!(
                        out,
                        "{pad}    `{}` = {}",
                        fields.text(&part.text),
                        fields.human_value(value)
                    );
                }
                None => {
                    let _ = writeln!(out, "{pad}    `{}` was not evaluated", fields.text(&part.text));
                }
            }
        }
    }
    if let Err(failed) = &run.outcome {
        let failed = fields.failure(failed);
        if let Some(first) = failed.diagnostics().first() {
            let _ = writeln!(
                out,
                "{pad}  {}  [{}]  ({})",
                first.message,
                first.code.as_str(),
                failed.path().join(" › ")
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{GoalEvent, Part, Slot, ValueBudget};
    use crate::sched::{CallRun, GoalRun, Timing};
    use serde_json::json;
    use velme_builtins::Value;

    #[test]
    fn dates_use_the_same_json_in_a_trace() {
        let date = Value::Date(velme_builtins::Date::parse("0001-01-01").expect("date"));
        assert_eq!(
            serde_json::to_string(&super::OrderedValue(&date)).expect("trace JSON"),
            velme_ir::encode_canonical(&date, usize::MAX)
                .expect("canonical JSON")
                .text,
        );
    }
    use velme_sema::hir::GoalKind;

    #[cfg(feature = "fetch")]
    #[test]
    fn p6s_gate_a2_large_masked_text_obeys_trace_budgets_and_human_cutoff() {
        use std::collections::BTreeMap;
        use velme_builtins::limits::MAX_OUTPUT_BYTES;

        let name = "b".repeat(63);
        let credentials = crate::FetchCredentials::new(BTreeMap::new(), BTreeMap::from([(name.clone(), "x".into())]));
        let raw_len = usize::try_from(MAX_OUTPUT_BYTES - 2).expect("value limit fits usize");
        let mut run = GoalRun::unstarted("Main", GoalKind::Leaf);
        run.inputs = vec![
            ("payload".into(), Value::text(&"x".repeat(raw_len))),
            ("cutoff".into(), Value::text(&format!("{}%78", "a".repeat(79)))),
            ("after".into(), Value::text("ok")),
        ];
        let trace = run.trace("test.velme").redacting(Some(&credentials));

        let bytes = serde_json::to_vec(&trace).expect("trace JSON");
        let size = bytes.len() as u64;
        assert!(size < 1024, "rendered {size} bytes");
        let json: serde_json::Value = serde_json::from_slice(&bytes).expect("valid trace JSON");
        let slots = &json["goal"]["inputs"];
        assert_eq!(slots[0], json!({"name":"payload","truncated":true}));
        assert_eq!(slots[1]["value"], format!("{}«{name}»", "a".repeat(79)));
        assert_eq!(slots[2]["value"], "ok");
        let limited = trace.goal_json_with_limit(100);
        assert_eq!(limited["inputs"][1], json!({"name":"cutoff","truncated":true}));
        assert_eq!(limited["inputs"][2], json!({"name":"after","truncated":true}));

        let human = trace.to_text();
        let elided = raw_len * (name.len() + 2) - 80;
        assert!(human.contains(&format!(
            "input payload = \"«{name}»«{}\"…(+{elided} characters)",
            "b".repeat(14)
        )));
        assert!(human.contains(&format!("input cutoff = \"{}«\"…(+64 characters)", "a".repeat(79))));
        assert!(!human.contains('%') && human.len() < 1024, "{human}");
    }

    #[test]
    fn body_only_maps_and_entries_have_no_trace_json_mapping() {
        let key = Value::text("k");
        let value = Value::text("v");
        let map = Value::map_of(vec![(key.clone(), value.clone())], false).expect("map");
        let entry = Value::entry_of(key, value, false);
        for value in [map, entry] {
            for value in [value.clone(), Value::list(vec![value])] {
                let error = serde_json::to_value(super::OrderedValue(&value)).expect_err("body-only value");
                assert!(error.to_string().contains("body-only map values"));
            }
        }
    }

    #[test]
    fn value_budget_cuts_the_first_overflow_and_all_later_slots() {
        let budget = ValueBudget::new(5);
        let small = Value::text("a");
        let empty = Value::text("");
        assert_eq!(
            serde_json::to_value(Slot(None, &small, &budget)).ok(),
            Some(json!({"value": "a"}))
        );
        assert_eq!(
            serde_json::to_value(Part("check", Some(&empty), &budget)).ok(),
            Some(json!({"text": "check", "value": ""}))
        );
        assert_eq!(
            serde_json::to_value(Slot(None, &empty, &budget)).ok(),
            Some(json!({"truncated": true}))
        );
        assert_eq!(
            serde_json::to_value(Part("later", Some(&empty), &budget)).ok(),
            Some(json!({"text": "later", "truncated": true}))
        );
    }

    #[test]
    fn iterations_consume_value_budget_in_trace_order() {
        let value = Value::text("x");
        let child = GoalRun {
            goal: "Child".into(),
            artifact: None,
            kind: GoalKind::Leaf,
            inputs: vec![("x".into(), value.clone())],
            calls: vec![],
            gates: vec![],
            checks: vec![],
            bindings: vec![],
            fuel: 0,
            memory: 0,
            outcome: Ok(value.clone()),
            timing: Timing::default(),
            stopped_by: None,
            staged: vec![],
            had_staged_files: false,
            saved: vec![],
            run_seed: None,
            now_ms: None,
            effects: vec![],
            record_events: vec![],
            send_execution: None,
            commit_failed: false,
            local_publication: None,
        };
        let mut root = child.clone();
        root.inputs.clear();
        root.calls = (0..2)
            .map(|index| CallRun {
                binding: "xs".into(),
                callee: "Child".into(),
                wave: 1,
                index: Some(index),
                args: vec![value.clone()],
                run: Some(child.clone()),
            })
            .collect();
        let budget = ValueBudget::new(9);
        let trace = serde_json::to_value(GoalEvent(&root, &budget)).unwrap_or_default();
        assert_eq!(trace["value"], "x");
        assert_eq!(trace["calls"][0]["args"][0]["value"], "x");
        assert_eq!(trace["calls"][0]["value"], "x");
        assert_eq!(trace["calls"][0]["run"]["inputs"][0]["truncated"], true);
        assert_eq!(trace["calls"][1]["args"][0]["truncated"], true);
        assert_eq!(root.outcome, Ok(value));
    }

    #[test]
    fn ac_run_45_three_hundred_large_arguments_cut_in_iteration_order() {
        let text = Value::text(&"x".repeat(1024 * 1024 - 2));
        let child = GoalRun {
            goal: "Child".into(),
            artifact: None,
            kind: GoalKind::Leaf,
            inputs: vec![("x".into(), text.clone())],
            calls: vec![],
            gates: vec![],
            checks: vec![],
            bindings: vec![],
            fuel: 0,
            memory: 0,
            outcome: Ok(Value::Nothing),
            timing: Timing::default(),
            stopped_by: None,
            staged: vec![],
            had_staged_files: false,
            saved: vec![],
            run_seed: None,
            now_ms: None,
            effects: vec![],
            record_events: vec![],
            send_execution: None,
            commit_failed: false,
            local_publication: None,
        };
        let mut root = child.clone();
        root.inputs.clear();
        root.calls = (0..300)
            .map(|index| CallRun {
                binding: "xs".into(),
                callee: "Child".into(),
                wave: 1,
                index: Some(index),
                args: vec![text.clone()],
                run: Some(child.clone()),
            })
            .collect();
        // AC-RUN-45: exercise the actual 256 MiB budget, including child inputs and outputs in render order.
        let trace = serde_json::to_value(GoalEvent(
            &root,
            &ValueBudget::new(velme_builtins::limits::MAX_TRACE_VALUE_BYTES),
        ))
        .unwrap_or_default();
        let calls = trace["calls"].as_array().expect("calls");
        let slots: Vec<_> = calls
            .iter()
            .flat_map(|call| [&call["args"][0], &call["run"]["inputs"][0]])
            .collect();
        let first_cut = slots
            .iter()
            .position(|slot| slot.get("truncated").is_some())
            .expect("cut");
        assert!((200..300).contains(&first_cut), "first cut: {first_cut}");
        assert!(slots[..first_cut].iter().all(|slot| slot.get("value").is_some()));
        assert!(
            slots[first_cut..]
                .iter()
                .all(|slot| slot["truncated"] == true && slot.get("value").is_none())
        );
        assert_eq!(root.outcome, Ok(Value::Nothing));
    }
    /// D-191 as amended by D-205 (6): a leaf's effect args and results come after its inputs and before its value, each a
    /// value slot that is cut once the budget is spent, and a digest is never cut.
    #[test]
    fn effects_consume_the_value_budget_between_inputs_and_value() {
        use crate::events::{EffectEvent, EventArgs, EventResult};
        let event = |full: bool, ordinal| {
            std::sync::Arc::new(EffectEvent {
                path: vec![],
                ordinal,
                op: "read_text".into(),
                args: EventArgs::Values(vec![Value::text("aaaaaaaa")]),
                outcome: Ok(if full {
                    EventResult::Value(Value::text("bbbbbbbb"))
                } else {
                    EventResult::Digest {
                        digest: format!("b3:{}", "0".repeat(64)),
                        bytes: 10,
                        status: None,
                    }
                }),
                retries: None,
                proxy: false,
            })
        };
        let mut run = GoalRun::unstarted("Leaf", GoalKind::Leaf);
        run.inputs = vec![("x".into(), Value::text("x"))];
        run.outcome = Ok(Value::text("v"));
        // Each text is 3 bytes plus 8 for the effect's: the input takes 3, the first arg 10 leaves 7 of 14.
        run.effects = vec![event(true, 0), event(false, 1)];
        let trace = run.trace("f.velme").goal_json_with_limit(14);
        assert_eq!(trace["inputs"][0]["value"], "x");
        assert_eq!(trace["effects"][0]["args"][0]["value"], "aaaaaaaa");
        assert_eq!(
            trace["effects"][0]["truncated"], true,
            "the 10-byte result passes the budget"
        );
        assert_eq!(
            trace["effects"][1]["args"][0]["truncated"], true,
            "and every slot after it is cut"
        );
        assert!(
            trace["effects"][1]["digest"]["digest"]
                .as_str()
                .is_some_and(|d| d.starts_with("b3:"))
        );
        assert_eq!(trace["truncated"], true, "the goal's own value comes after the effects");
    }
}
