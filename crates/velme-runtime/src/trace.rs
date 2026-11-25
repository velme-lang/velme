//! The trace (`runtime/30` §8): the tree of what a run did, made from its [`GoalRun`] records, ordered by source order
//! and never by completion time. Everything in it but the `*_us` timing fields is the same for every `--jobs` and every
//! run (R-RUN-12); comparisons ignore those.

use std::cell::Cell;
use std::fmt::Write as _;
use std::time::Duration;

use serde::Serialize;
use serde::ser::{Error as _, SerializeMap, SerializeSeq as _, Serializer};
use serde_json::Value as Json;
use velme_builtins::Value;
use velme_builtins::limits::MAX_TRACE_VALUE_BYTES;
use velme_ir::{display_value, encode_value};

use crate::sched::{CallRun, CallStatus, CheckRun, GateRun, GoalRun};

/// The version of the trace JSON, which changes only by adding fields (R-RUN-19).
pub const TRACE_VERSION: u32 = 1;

/// A value that serializes as JSON by the one mapping (D-23, `language/11` R-TYP-23): records' fields in declaration
/// order, numbers as R-TYP-08 spells them. (A `serde_json::Value` would sort the fields.) Canonical JSON for hashing
/// stays sorted and is `velme-ir`'s.
#[derive(Debug, Clone, Copy)]
pub struct OrderedValue<'a>(pub &'a Value);

impl Serialize for OrderedValue<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Number(n) => {
                let number: serde_json::Number = n.to_string().parse().map_err(S::Error::custom)?;
                number.serialize(serializer)
            }
            Value::Text(text) => serializer.serialize_str(text),
            Value::Boolean(b) => serializer.serialize_bool(*b),
            Value::Nothing => serializer.serialize_none(),
            Value::List(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items.iter() {
                    seq.serialize_element(&OrderedValue(item))?;
                }
                seq.end()
            }
            Value::Record(record) => {
                let mut map = serializer.serialize_map(Some(record.fields.len()))?;
                for (name, item) in &record.fields {
                    map.serialize_entry(name, &OrderedValue(item))?;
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
}

impl Trace<'_> {
    /// The trace as a `serde_json::Value`, whose object keys are sorted: for looking at, not for output.
    pub fn to_json(&self) -> Json {
        serde_json::to_value(self).unwrap_or(Json::Null)
    }

    #[cfg(test)]
    pub(crate) fn goal_json_with_limit(&self, limit: u64) -> Json {
        serde_json::to_value(GoalEvent(self.run, &ValueBudget::new(limit))).unwrap_or(Json::Null)
    }
}

impl GoalRun {
    /// This run's trace, for `file` (project-relative).
    pub fn trace<'a>(&'a self, file: &'a str) -> Trace<'a> {
        Trace { run: self, file }
    }

    /// The trace for a person, indented by nesting and without timings (`runtime/30` R-RUN-19, R-RUN-20).
    pub fn trace_text(&self) -> String {
        let mut out = String::new();
        if !self.reproducible() {
            out.push_str("This run isn't reproducible: it was stopped by the clock.\n");
        }
        goal_text(self, 0, &mut out);
        out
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
        map.serialize_entry("file", self.file)?;
        map.serialize_entry("reproducible", &self.run.reproducible())?;
        if let Some(stopped) = &self.run.stopped_by {
            map.serialize_entry("stopped", &true)?;
            map.serialize_entry("stopped_by", &stopped.0)?;
        }
        if let Some(seed) = self.run.run_seed {
            map.serialize_entry("run_seed", &seed)?;
        }
        let budget = ValueBudget::new(MAX_TRACE_VALUE_BYTES);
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
struct ValueBudget {
    remaining: Cell<u64>,
    cut: Cell<bool>,
}

impl ValueBudget {
    fn new(bytes: u64) -> Self {
        Self {
            remaining: Cell::new(bytes),
            cut: Cell::new(false),
        }
    }

    fn keep(&self, value: &Value) -> bool {
        if self.cut.get() {
            return false;
        }
        let Ok(encoded) = encode_value(value) else {
            return false;
        };
        let size = u64::try_from(encoded.len()).unwrap_or(u64::MAX);
        if size > self.remaining.get() {
            self.cut.set(true);
            return false;
        }
        self.remaining.set(self.remaining.get() - size);
        true
    }
}

fn entry<M: SerializeMap>(map: &mut M, value: &Value, budget: &ValueBudget) -> Result<(), M::Error> {
    if budget.keep(value) {
        map.serialize_entry("value", &OrderedValue(value))
    } else {
        map.serialize_entry("truncated", &true)
    }
}

/// A value in a list of an event, with its name if it has one.
struct Slot<'a>(Option<&'a str>, &'a Value, &'a ValueBudget);

impl Serialize for Slot<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(name) = self.0 {
            map.serialize_entry("name", name)?;
        }
        entry(&mut map, self.1, self.2)?;
        map.end()
    }
}

/// A serializable view of one event of the trace.
enum Event<'a> {
    Call(&'a CallRun, &'a ValueBudget),
    Check(&'a CheckRun, &'a ValueBudget),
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

struct GoalEvent<'a>(&'a GoalRun, &'a ValueBudget);

impl Serialize for GoalEvent<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let run = self.0;
        let budget = self.1;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("goal", &run.goal)?;
        map.serialize_entry("artifact", &run.artifact.map(|a| a.to_string()))?;
        map.serialize_entry("kind", &run.kind)?;
        let inputs: Vec<Event<'_>> = run
            .inputs
            .iter()
            .map(|(name, value)| Event::Slot(Slot(Some(name), value, budget)))
            .collect();
        map.serialize_entry("inputs", &inputs)?;
        match &run.outcome {
            Ok(value) => {
                map.serialize_entry("outcome", "ok")?;
                entry(&mut map, value, budget)?;
            }
            Err(failed) => {
                map.serialize_entry("outcome", "failed")?;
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
            let gates: Vec<GateEvent<'_>> = run.gates.iter().map(GateEvent).collect();
            map.serialize_entry("gates", &gates)?;
        }
        let checks: Vec<Event<'_>> = run.checks.iter().map(|check| Event::Check(check, budget)).collect();
        map.serialize_entry("checks", &checks)?;
        map.end()
    }
}

/// A `gate` entry (`runtime/30` §8): `form`, `conds` as `{text, value}` (no `value` on a failing one), `taken` unless
/// no arm was, and `not_taken` as `{arm, binding, goal}` (D-192).
struct GateEvent<'a>(&'a GateRun);

impl Serialize for GateEvent<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Cond<'a> {
            text: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            value: Option<bool>,
        }
        #[derive(Serialize)]
        struct Line<'a> {
            arm: usize,
            binding: &'a str,
            goal: &'a str,
        }
        let gate = self.0;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("form", gate.form.as_str())?;
        let conds: Vec<Cond<'_>> = gate
            .conds
            .iter()
            .map(|(text, value)| Cond { text, value: *value })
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
                binding: &line.binding,
                goal: &line.goal,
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
    map.serialize_entry("binding", &call.binding)?;
    map.serialize_entry("goal", &call.callee)?;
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
    map.serialize_entry("text", &check.text)?;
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
struct Part<'a>(&'a str, Option<&'a Value>, &'a ValueBudget);

impl Serialize for Part<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("text", self.0)?;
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
fn goal_text(run: &GoalRun, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    let kind = serde_json::to_value(run.kind)
        .ok()
        .and_then(|k| k.as_str().map(str::to_owned))
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "{pad}{}  {kind}  {}  fuel {}, memory {} bytes",
        run.goal,
        mark(run.outcome.is_ok()),
        run.fuel,
        run.memory
    );
    if let Some(artifact) = run.artifact {
        let _ = writeln!(out, "{pad}  artifact {artifact}");
    }
    for (name, value) in &run.inputs {
        let _ = writeln!(out, "{pad}  input {name} = {}", display_value(value));
    }
    for call in &run.calls {
        let shown = match (&call.run, call.status()) {
            (Some(GoalRun { outcome: Ok(value), .. }), _) => format!("{}  {}", mark(true), display_value(value)),
            (Some(_), _) => mark(false).to_owned(),
            (None, _) => "skipped".to_owned(),
        };
        let args: Vec<String> = call.args.iter().map(display_value).collect();
        let index = call.index.map(|k| format!("[{k}]")).unwrap_or_default();
        let _ = writeln!(
            out,
            "{pad}  wave {}: {}{index} = {}({})  {shown}",
            call.wave,
            call.binding,
            call.callee,
            args.join(", ")
        );
        if let Some(child) = &call.run {
            goal_text(child, depth + 2, out);
        }
    }
    for gate in &run.gates {
        let conds: Vec<String> = gate
            .conds
            .iter()
            .map(|(text, value)| match value {
                Some(value) => format!("`{text}` = {value}"),
                None => format!("`{text}` failed"),
            })
            .collect();
        let _ = writeln!(out, "{pad}  {}: {}", gate.form.as_str(), conds.join(", "));
        for line in &gate.not_taken {
            let _ = writeln!(out, "{pad}    {} = {}(…)  not taken", line.binding, line.goal);
        }
    }
    for check in &run.checks {
        let _ = writeln!(out, "{pad}  check `{}`  {}", check.text, mark(check.passed));
        for part in &check.values {
            match &part.value {
                Some(value) => {
                    let _ = writeln!(out, "{pad}    `{}` = {}", part.text, display_value(value));
                }
                None => {
                    let _ = writeln!(out, "{pad}    `{}` was not evaluated", part.text);
                }
            }
        }
    }
    if let Err(failed) = &run.outcome
        && let Some(first) = failed.diagnostics().first()
    {
        let _ = writeln!(
            out,
            "{pad}  {}  [{}]  ({})",
            first.message,
            first.code.as_str(),
            failed.path().join(" › ")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{GoalEvent, Part, Slot, ValueBudget};
    use crate::sched::{CallRun, GoalRun, Timing};
    use serde_json::json;
    use velme_builtins::Value;
    use velme_sema::hir::GoalKind;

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
            saved: vec![],
            run_seed: None,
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
            saved: vec![],
            run_seed: None,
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
}
