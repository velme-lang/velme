//! The record of a run (`runtime/30` R-RUN-38, D-205): what replay needs to answer every effect again,
//! as canonical JSON with a newline. Its schemas are in `docs/schemas/`.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;

use serde_json::{Value as Json, json};
use velme_builtins::BUILTINS_VERSION;
use velme_ir::{Fingerprint, IR_VERSION, execution_id, to_canonical_string};
use velme_sema::hir::{GoalId, Program};

use crate::config::{ApprovalDocument, EffectConfig, FetchAuthBinding};
use crate::events::{
    EffectEvent, EncodeError, EventArgs, EventFailure, EventResult, RecordPolicy, canonical, path_json,
};
use crate::registry::Registry;
use crate::sched::GoalRun;
use crate::trace::{OrderedValue, failure_json};

/// The format name a record carries.
pub const RUN_FORMAT: &str = "velme-run/1";
pub(crate) const BOUND_RUN_FORMAT: &str = "velme-run/2";
pub(crate) const SEND_RUN_FORMAT: &str = "velme-run/3";

/// Maximum serialized record bytes, including its trailing newline (D-290).
pub const MAX_RECORD_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ValueDigest {
    pub(crate) digest: Fingerprint,
    pub(crate) bytes: usize,
}

impl ValueDigest {
    pub(crate) fn of(value: &velme_builtins::Value) -> Option<Self> {
        let text = canonical(value).ok()?;
        Some(Self::of_text(&text))
    }

    pub(crate) fn of_text(text: &str) -> Self {
        Self {
            digest: Fingerprint::of_bytes(text.as_bytes()),
            bytes: text.len(),
        }
    }
}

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
    /// Resolved public outbound destinations and their limits.
    pub send: &'a crate::send::SendConfig,
    /// `[effects.record]`, which approval leaves out.
    pub policy: RecordPolicy,
}

/// Capabilities declared by the root or any of its transitive callees.
pub fn transitive_effects(program: &Program, root: GoalId) -> std::collections::BTreeSet<&str> {
    let mut pending = vec![root];
    let mut visited = std::collections::HashSet::new();
    let mut effects = std::collections::BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.0) {
            continue;
        }
        if let Some(goal) = program.goals.get(id.0) {
            effects.extend(goal.effects.iter().map(String::as_str));
            pending.extend(goal.bindings.iter().map(|binding| binding.callee));
        }
    }
    effects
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
fn send_event(event: &EffectEvent) -> std::io::Result<Json> {
    let mut fields = serde_json::Map::from_iter([
        ("op".into(), json!(event.op)),
        ("ordinal".into(), json!(event.ordinal)),
        ("path".into(), path_json(&event.path)),
    ]);
    if let EventArgs::Send(send) = &event.args {
        fields.extend([
            ("encounter_index".into(), json!(send.encounter_index)),
            ("label".into(), json!(send.label)),
            ("method".into(), json!(send.method)),
            ("mode".into(), json!(send.mode)),
            ("request_bytes".into(), json!(send.request_bytes)),
            ("request_digest".into(), json!(send.request_digest)),
        ]);
    }
    let (key, value) = match &event.outcome {
        Err(EventFailure::SendStopped) => ("stopped", Json::Bool(true)),
        Err(EventFailure::SendRefused(reason)) => (
            "failure",
            json!({"kind": "send_refused", "code": "VL0805", "reason": reason}),
        ),
        Err(failure) => ("failure", failure_json(failure)),
        Ok(EventResult::Value(velme_builtins::Value::Boolean(true))) => ("result", Json::Bool(true)),
        Ok(EventResult::SendResponse {
            value, digest, bytes, ..
        }) => {
            fields.insert("result_digest".into(), json!({"digest": digest, "bytes": bytes}));
            ("result", serde_json::to_value(OrderedValue(value))?)
        }
        Ok(_) => return Err(std::io::Error::other(EncodeError)),
    };
    fields.insert(key.into(), value);
    Ok(Json::Object(fields))
}

fn send_outcomes(run: &GoalRun) -> std::io::Result<Vec<Json>> {
    let Some(execution) = &run.send_execution else {
        return Ok(Vec::new());
    };
    let mut events: Vec<_> = run
        .record_events
        .iter()
        .filter_map(|event| match &event.args {
            EventArgs::Send(send) => Some((send, event)),
            _ => None,
        })
        .collect();
    events.sort_by_key(|(send, _)| send.encounter_index);
    if events.len() != execution.dispatch.len() {
        return Err(std::io::Error::other("outbound events and outcomes differ"));
    }
    events
        .into_iter()
        .zip(&execution.dispatch)
        .map(|((send, event), fact)| {
            if fact.encounter_index != send.encounter_index {
                return Err(std::io::Error::other("outbound outcome identity differs"));
            }
            let mut delivery = serde_json::Map::from_iter([
                ("state".into(), json!(fact.state)),
                ("authority".into(), json!(fact.authority)),
                ("unattended_charge".into(), json!(fact.unattended_charge)),
            ]);
            for (key, value) in [
                ("attempt_index", json!(fact.attempt_index)),
                ("staged_index", json!(fact.staged_index)),
                ("status", json!(fact.status)),
                ("reason", json!(fact.reason)),
            ] {
                if !value.is_null() {
                    delivery.insert(key.into(), value);
                }
            }
            Ok(json!({
                "encounter_index": send.encounter_index, "invocation": path_json(&event.path), "ordinal": event.ordinal,
                "operation": event.op, "mode": send.mode, "label": send.label, "method": send.method,
                "request_digest": send.request_digest, "substitutions": {"state": "unavailable"},
                "historical_delivery": delivery,
            }))
        })
        .collect()
}

fn historical_send(run: &GoalRun) -> Option<Json> {
    let facts = run.send_execution.as_ref()?;
    let mut fields = serde_json::Map::from_iter([
        ("approval".into(), json!(facts.approval)),
        ("local_publication".into(), json!(run.local_publication?)),
    ]);
    if let Some(closure) = facts.gate_closure.as_ref().filter(|closure| !closure.synthetic_stop) {
        fields.insert(
            "gate_closure".into(),
            json!({
                "invocation": path_json(&closure.path), "next_encounter_index": closure.next_encounter_index,
            }),
        );
    }
    Some(Json::Object(fields))
}

fn format_of(run: &GoalRun, meta: &RecordMeta<'_>) -> &'static str {
    if run.transitive_send || !meta.send.destinations.is_empty() {
        SEND_RUN_FORMAT
    } else if meta.fetch_auth.is_empty() {
        RUN_FORMAT
    } else {
        BOUND_RUN_FORMAT
    }
}

fn write_event(event: &EffectEvent, out: &mut dyn Write) -> std::io::Result<()> {
    if matches!(event.args, EventArgs::Send(_) | EventArgs::SendPreparationRefused) {
        return out.write_all(small(&send_event(event)?)?.as_bytes());
    }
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

#[cfg(feature = "fetch")]
#[derive(Debug, Clone)]
pub(crate) struct RecordCredentials(pub(crate) crate::FetchCredentials);

// The host snapshot is used only for publication and does not enter goal result equality.
#[cfg(feature = "fetch")]
impl PartialEq for RecordCredentials {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

#[cfg(feature = "fetch")]
impl Eq for RecordCredentials {}

/// A record whose credential checks have completed, ready for atomic publication.
pub struct CheckedRecord<'a> {
    run: &'a GoalRun,
    meta: &'a RecordMeta<'a>,
}

/// Screen the record before opening its destination.
pub fn prepare_record<'a>(run: &'a GoalRun, meta: &'a RecordMeta<'a>) -> std::io::Result<CheckedRecord<'a>> {
    if run.transitive_send && run.send_execution.is_none() {
        return Err(std::io::Error::other("the run has no screened outbound history"));
    }
    if run.send_execution.as_ref().is_some_and(|facts| facts.suppress_record) {
        return Err(std::io::Error::other(
            "the outbound preparation refused sensitive material",
        ));
    }
    #[cfg(feature = "fetch")]
    if let Some(credentials) = &run.record_credentials {
        check_record_credentials(run, meta, &credentials.0)?;
    }
    Ok(CheckedRecord { run, meta })
}

impl CheckedRecord<'_> {
    /// Stream canonical JSON and a newline in D-21 order (R-RUN-38).
    pub fn write(self, out: &mut dyn Write) -> std::io::Result<()> {
        self.write_with_limit(out, MAX_RECORD_BYTES)
    }

    /// Stream the record with a caller-supplied ceiling up to the D-290 bound.
    pub fn write_with_limit(self, out: &mut dyn Write, limit: usize) -> std::io::Result<()> {
        self.write_json(&mut RecordOutput {
            out,
            remaining: limit.min(MAX_RECORD_BYTES),
        })
    }

    fn write_json(self, out: &mut dyn Write) -> std::io::Result<()> {
        let Self { run, meta } = self;
        let failed = |_| std::io::Error::other(EncodeError);
        let mut inputs = Vec::new();
        for (name, value) in &run.inputs {
            inputs.push((name.as_str(), canonical(value).map_err(failed)?));
        }
        inputs.sort_by(|a, b| a.0.cmp(b.0));
        let format = format_of(run, meta);
        let outbound = format == SEND_RUN_FORMAT;
        let outcome = match &run.outcome {
            Ok(value) => {
                let text = canonical(value).map_err(failed)?;
                json!({"code": "ok", "result": {"digest": Fingerprint::of_bytes(text.as_bytes()).to_string(), "bytes": text.len()}})
            }
            Err(error) => {
                // Every failed outcome has a `failure` (the schema's `oneOf`), even one with no diagnostic.
                let (code, message) = outcome_failure(error);
                let mut outcome = json!({"code": code, "failure": {"code": code, "message": message}});
                if let (true, Some(map)) = (outbound, outcome.as_object_mut()) {
                    map.insert("failure_phase".into(), json!(failure_phase(run, code)));
                } else if let (true, Some(map)) = (run.commit_failed, outcome.as_object_mut()) {
                    map.insert("commit".into(), Json::Bool(true));
                }
                outcome
            }
        };
        out.write_all(b"{")?;
        let mut top = Members { out, first: true };
        let approval = ApprovalDocument::with_send(meta.config, meta.fetch_auth, meta.send);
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
        top.put("format", &small(&json!(format))?)?;
        top.put("goal", &small(&json!(meta.goal))?)?;
        if let Some(history) = historical_send(run) {
            top.put("historical_send", &small(&history)?)?;
        }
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
        if outbound && let Some(precommit) = &run.precommit_result {
            top.put("precommit_result", &small(&json!(precommit))?)?;
        }
        let policy = json!({"read": meta.policy.read.as_str(), "fetch": meta.policy.fetch.as_str()});
        top.put("record_policy", &small(&policy)?)?;
        if let Some(seed) = run.run_seed {
            top.put("run_seed", &seed.to_string())?;
        }
        if outbound {
            top.put("send_outcomes", &small(&json!(send_outcomes(run)?))?)?;
        }
        let builtins_version = if outbound {
            run.builtins_version
        } else {
            BUILTINS_VERSION
        };
        let versions =
            json!({"velme": env!("CARGO_PKG_VERSION"), "ir_version": IR_VERSION, "builtins_version": builtins_version});
        top.put("versions", &small(&versions)?)?;
        out.write_all(b"}\n")
    }
}

struct RecordOutput<'a> {
    out: &'a mut dyn Write,
    remaining: usize,
}

impl Write for RecordOutput<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(std::io::Error::other("the record exceeds the 512 MiB replay limit"));
        }
        let written = self.out.write(bytes)?;
        self.remaining -= written;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// Write a screened record to an existing stream.
pub fn write_record(run: &GoalRun, meta: &RecordMeta<'_>, out: &mut dyn Write) -> std::io::Result<()> {
    prepare_record(run, meta)?.write(out)
}

#[cfg(feature = "fetch")]
pub(crate) fn sensitive_value(credentials: &crate::FetchCredentials, value: &velme_builtins::Value) -> bool {
    serde_json::to_value(OrderedValue(value)).map_or(true, |json| credentials.contains_json(&json))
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
    if run.send_execution.as_ref().is_some_and(|facts| facts.suppress_record) {
        return Err(std::io::Error::other(
            "the outbound preparation refused sensitive material",
        ));
    }
    if run
        .outcome
        .as_ref()
        .is_ok_and(|value| sensitive_value(credentials, value))
    {
        return Err(std::io::Error::other(
            "the record final result contains sensitive material",
        ));
    }
    if let Some(field) = run.record_suppression {
        return Err(std::io::Error::other(format!(
            "the record {field} contains sensitive material"
        )));
    }
    let approval = ApprovalDocument::with_send(meta.config, meta.fetch_auth, meta.send);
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
    let outbound = format_of(run, meta) == SEND_RUN_FORMAT;
    match &run.outcome {
        Ok(value) => {
            let bytes = canonical(value).map_err(std::io::Error::other)?.len();
            check(&json!({"code": "ok", "result": {"bytes": bytes}}))?;
        }
        Err(error) => {
            let (code, message) = outcome_failure(error);
            check(&json!({"code": code, "message": message}))?;
            if outbound {
                check(&json!({"failure_phase": failure_phase(run, code)}))?;
            } else if run.commit_failed {
                check(&json!(true))?;
            }
        }
    }
    if outbound {
        if let Some(history) = historical_send(run) {
            check(&history)?;
        }
        if let Some(digest) = &run.precommit_result {
            check(&json!(digest.bytes))?;
        }
        for mut outcome in send_outcomes(run)? {
            if let Some(fields) = outcome.as_object_mut() {
                fields.remove("request_digest");
            }
            check(&outcome)?;
        }
    }
    for event in &run.record_events {
        let send = matches!(event.args, EventArgs::Send(_) | EventArgs::SendPreparationRefused);
        let mut fields = if send {
            send_event(event)?
        } else {
            effect_json(event).map_err(std::io::Error::other)?
        };
        if let Some(fields) = fields.as_object_mut() {
            fields.remove("args_digest");
            fields.remove("request_digest");
            if let Some(digest) = fields.get_mut("result_digest").and_then(Json::as_object_mut) {
                digest.remove("digest");
            }
            if let Some(digest) = fields.get_mut("digest").and_then(Json::as_object_mut) {
                digest.remove("digest");
            }
        }
        check(&fields)?;
    }
    Ok(())
}

fn failure_phase(run: &GoalRun, code: &str) -> crate::send::FailurePhase {
    use crate::send::FailurePhase;
    use velme_diagnostics::Code;

    run.send_execution
        .as_ref()
        .and_then(|facts| facts.failure_phase)
        .unwrap_or_else(|| {
            // A staging conflict happens before publication and leaves the legacy flag unset.
            if run.commit_failed || (code == Code::WriteConflict.as_str() && run.precommit_result.is_some()) {
                FailurePhase::LocalCommit
            } else {
                FailurePhase::Evaluation
            }
        })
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
