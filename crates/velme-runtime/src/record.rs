//! The record of a run (`runtime/30` R-RUN-38, D-205): what replay needs to answer every effect again,
//! as canonical JSON with a newline. Its schemas are in `docs/schemas/`.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;

use serde_json::{Value as Json, json};
use velme_builtins::BUILTINS_VERSION;
use velme_ir::{Fingerprint, IR_VERSION, execution_id, to_canonical_string};
use velme_sema::hir::{GoalId, Program};

use crate::config::{ApprovalDocument, EffectConfig, FetchAuthBinding};
use crate::events::{EffectEvent, EncodeError, EventArgs, EventResult, RecordPolicy, canonical, path_json};
use crate::registry::Registry;
use crate::sched::GoalRun;
use crate::trace::{OrderedValue, failure_json};

/// The format name a record carries.
pub const RUN_FORMAT: &str = "velme-run/1";
pub(crate) const BOUND_RUN_FORMAT: &str = "velme-run/2";

/// What a record holds besides the run itself.
#[derive(Debug, Clone, Copy)]
pub struct RecordMeta<'a> {
    /// The entry goal.
    pub goal: &'a str,
    /// The exact tree identity of what ran (`runtime/32` §2).
    pub execution_id: Fingerprint,
    /// The effective effect config that approval hashes (`tooling/40` R-CLI-31).
    pub config: &'a EffectConfig,
    /// Approved fetch credential bindings (names and placements only).
    pub fetch_auth: &'a BTreeMap<String, FetchAuthBinding>,
    /// `[effects.record]`, which approval leaves out.
    pub policy: RecordPolicy,
}

/// The `execution_id` of the goal `goal` run from `registry`: its artifact and its callees' ids in binding order. `None`
/// if an artifact is missing.
pub fn execution_id_of(program: &Program, registry: &Registry, goal: GoalId) -> Option<Fingerprint> {
    fn walk(
        program: &Program,
        registry: &Registry,
        goal: GoalId,
        known: &mut HashMap<usize, Fingerprint>,
    ) -> Option<Fingerprint> {
        if let Some(id) = known.get(&goal.0) {
            return Some(*id);
        }
        let artifact = registry.get(goal)?.artifact;
        let target = program.goals.get(goal.0)?;
        let mut children = Vec::new();
        for binding in &target.bindings {
            children.push(walk(program, registry, binding.callee, known)?);
        }
        let id = execution_id(artifact, &children);
        known.insert(goal.0, id);
        Some(id)
    }
    walk(program, registry, goal, &mut HashMap::new())
}

/// Canonical JSON of a small JSON value.
fn small(value: &Json) -> std::io::Result<String> {
    to_canonical_string(value).map_err(std::io::Error::other)
}

/// Writes `"key":text` members, separated by commas, in the order they are given.
struct Members<'a> {
    out: &'a mut dyn Write,
    first: bool,
}

impl Members<'_> {
    fn put(&mut self, key: &str, text: &str) -> std::io::Result<()> {
        if !self.first {
            self.out.write_all(b",")?;
        }
        self.first = false;
        self.out.write_all(small(&Json::String(key.to_owned()))?.as_bytes())?;
        self.out.write_all(b":")?;
        self.out.write_all(text.as_bytes())
    }
}

/// One event as canonical JSON, its members in D-21 order, with the values written straight from the event.
fn write_event(event: &EffectEvent, out: &mut dyn Write) -> std::io::Result<()> {
    let failed = |_| std::io::Error::other(EncodeError);
    out.write_all(b"{")?;
    let mut members = Members { out, first: true };
    if let EventArgs::Values(values) = &event.args {
        let slots = values
            .iter()
            .map(|value| canonical(value).map(|text| format!("{{\"value\":{text}}}")))
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        members.put("args", &format!("[{}]", slots.join(",")))?;
    }
    if let EventArgs::Digest(digest) = &event.args {
        members.put("args_digest", &small(&json!(digest))?)?;
    }
    if let Ok(EventResult::Digest { digest, bytes, .. }) = &event.outcome {
        members.put("digest", &small(&json!({"digest": digest, "bytes": bytes}))?)?;
    }
    if let Err(failure) = &event.outcome {
        members.put("failure", &small(&failure_json(failure))?)?;
    }
    members.put("op", &small(&json!(event.op))?)?;
    members.put("ordinal", &event.ordinal.to_string())?;
    members.put("path", &small(&path_json(&event.path))?)?;
    if event.proxy {
        members.put("proxy", "true")?;
    }
    if let Ok(EventResult::Value(value)) = &event.outcome {
        members.put("result", &canonical(value).map_err(failed)?)?;
    }
    if let Some(retries) = event.retries {
        members.put("retries", &retries.to_string())?;
    }
    if let Ok(EventResult::Digest {
        status: Some(status), ..
    }) = &event.outcome
    {
        members.put("status", &small(&serde_json::to_value(OrderedValue(status))?)?)?;
    }
    out.write_all(b"}")
}

/// Writes the record of `run`, the top-level run of a goal, to `out` as canonical JSON and a newline (R-RUN-38), key by key
/// in D-21 order and without building the document: the events and their values are written from where they are held.
/// An error is a failed write, or a value that wouldn't encode (a bug of ours).
pub fn write_record(run: &GoalRun, meta: &RecordMeta<'_>, out: &mut dyn Write) -> std::io::Result<()> {
    let failed = |_| std::io::Error::other(EncodeError);
    let mut inputs = Vec::new();
    for (name, value) in &run.inputs {
        inputs.push((name.as_str(), canonical(value).map_err(failed)?));
    }
    inputs.sort_by(|a, b| a.0.cmp(b.0));
    let outcome = match &run.outcome {
        Ok(value) => {
            let text = canonical(value).map_err(failed)?;
            json!({"code": "ok", "result": {"digest": Fingerprint::of_bytes(text.as_bytes()).to_string(), "bytes": text.len()}})
        }
        Err(error) => {
            // Every failed outcome has a `failure` (the schema's `oneOf`), even one with no diagnostic.
            let (code, message) = outcome_failure(error);
            let mut outcome = json!({"code": code, "failure": {"code": code, "message": message}});
            if let (true, Some(map)) = (run.commit_failed, outcome.as_object_mut()) {
                map.insert("commit".into(), Json::Bool(true));
            }
            outcome
        }
    };
    out.write_all(b"{")?;
    let mut top = Members { out, first: true };
    let approval = ApprovalDocument::new(meta.config, meta.fetch_auth);
    top.put("effect_config", &small(&serde_json::to_value(approval)?)?)?;
    top.out.write_all(b",\"events\":[")?;
    top.first = false;
    for (i, event) in run.record_events.iter().enumerate() {
        if i > 0 {
            top.out.write_all(b",")?;
        }
        write_event(event, top.out)?;
    }
    top.out.write_all(b"]")?;
    top.put("execution_id", &small(&json!(meta.execution_id.to_string()))?)?;
    let format = if meta.fetch_auth.is_empty() {
        RUN_FORMAT
    } else {
        BOUND_RUN_FORMAT
    };
    top.put("format", &small(&json!(format))?)?;
    top.put("goal", &small(&json!(meta.goal))?)?;
    let mut object = String::from("{");
    for (i, (name, text)) in inputs.iter().enumerate() {
        if i > 0 {
            object.push(',');
        }
        object.push_str(&small(&json!(name))?);
        object.push(':');
        object.push_str(text);
    }
    object.push('}');
    top.put("inputs", &object)?;
    if let Some(now) = run.now_ms {
        top.put("now_ms", &now.to_string())?;
    }
    top.put("outcome", &small(&outcome)?)?;
    let policy = json!({"read": meta.policy.read.as_str(), "fetch": meta.policy.fetch.as_str()});
    top.put("record_policy", &small(&policy)?)?;
    if let Some(seed) = run.run_seed {
        top.put("run_seed", &seed.to_string())?;
    }
    let versions =
        json!({"velme": env!("CARGO_PKG_VERSION"), "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION});
    top.put("versions", &small(&versions)?)?;
    out.write_all(b"}\n")
}

/// Check the clear fields of a record before opening its destination.
#[cfg(feature = "fetch")]
pub fn check_record_credentials(
    run: &GoalRun,
    meta: &RecordMeta<'_>,
    credentials: &crate::FetchCredentials,
) -> std::io::Result<()> {
    use crate::trace::effect_json;

    let check = |value: &Json| {
        if credentials.contains_json(value) {
            Err(std::io::Error::other("the record would contain a fetch credential"))
        } else {
            Ok(())
        }
    };
    let approval = ApprovalDocument::new(meta.config, meta.fetch_auth);
    check(&serde_json::to_value(approval)?)?;
    check(&json!(meta.goal))?;
    if let Some(now) = run.now_ms {
        check(&json!(now))?;
    }
    if let Some(seed) = run.run_seed {
        check(&json!(seed))?;
    }
    check(&json!({"read": meta.policy.read.as_str(), "fetch": meta.policy.fetch.as_str()}))?;
    for (name, value) in &run.inputs {
        check(&json!(name))?;
        check(&serde_json::to_value(OrderedValue(value))?)?;
    }
    match &run.outcome {
        Ok(value) => {
            let bytes = canonical(value).map_err(std::io::Error::other)?.len();
            check(&json!({"code": "ok", "result": {"bytes": bytes}}))?;
        }
        Err(error) => {
            let (code, message) = outcome_failure(error);
            check(&json!({"code": code, "message": message}))?;
            if run.commit_failed {
                check(&json!(true))?;
            }
        }
    }
    for event in &run.record_events {
        let mut fields = effect_json(event).map_err(std::io::Error::other)?;
        if let Some(fields) = fields.as_object_mut() {
            fields.remove("args_digest");
            if let Some(digest) = fields.get_mut("digest").and_then(Json::as_object_mut) {
                digest.remove("digest");
            }
        }
        check(&fields)?;
    }
    Ok(())
}

fn outcome_failure(error: &crate::sched::Failed) -> (&'static str, String) {
    error
        .diagnostics()
        .into_iter()
        .next()
        .map_or(("VL0607", "internal error".to_owned()), |d| {
            (d.code.as_str(), d.message)
        })
}

/// The record of `run` in memory, for tests and small runs: [`write_record`] into a buffer.
pub fn record_text(run: &GoalRun, meta: &RecordMeta<'_>) -> Result<String, String> {
    let mut buffer = Vec::new();
    write_record(run, meta, &mut buffer).map_err(|e| e.to_string())?;
    String::from_utf8(buffer).map_err(|e| e.to_string())
}
