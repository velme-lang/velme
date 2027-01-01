//! Strict run-record reading and effect replay (R-RUN-38, D-205).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};
use velme_builtins::Value;
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_builtins::execution::{Error, Failure};
use velme_builtins::limits::MAX_LIST_SIZE;
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_ir::{Fingerprint, Node, ReservedKeys, decode_value, from_json_str};
use velme_sema::hir::{GoalId, Program, Type};

use crate::config::FetchAuthDestinations;
use crate::events::{PathStep, canonical, event_key_order, failed, internal, path_json};
use crate::record::{BOUND_RUN_FORMAT, MAX_RECORD_BYTES, SEND_RUN_FORMAT};
use crate::send as outbound;

mod send;
use crate::{EffectConfig, EffectLimits, FetchAuthBinding, GoalRun, Options, Policy, RecordPolicy, Registry};

fn unavailable(reason: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(
        Code::ReplayUnavailable,
        Span::default(),
        format!("This record can't be replayed: {reason}."),
    )
}

/// Report a record larger than the D-290 serialized size limit.
pub fn oversized_record() -> Diagnostic {
    Diagnostic::new(
        Code::ReplayUnavailable,
        Span::default(),
        "This record exceeds the 512 MiB replay limit.",
    )
}

#[cfg(test)]
#[test]
fn ac_run_42_all_record_versions_count_serialized_utf8_bytes_before_decoding() {
    for format in [crate::RUN_FORMAT, BOUND_RUN_FORMAT, SEND_RUN_FORMAT] {
        let text = format!("{{\"format\":\"{format}\",\"goal\":\"é\"}}\n");
        let at_limit = RunRecord::parse_with_limit(&text, text.len()).expect_err("missing required fields");
        let error = RunRecord::parse_with_limit(&text, text.len() - 1).expect_err("newline over limit");
        assert_eq!(error.code, Code::ReplayUnavailable, "{format}");
        assert_eq!(
            error.message, "This record exceeds the 512 MiB replay limit.",
            "{format}"
        );
        assert_ne!(at_limit.message, error.message, "{format}");
    }
}

// Only the keywords of the committed run schemas are accepted. Unknown keywords fail closed.
fn conforms(root: &Json, schema: &Json, value: &Json) -> bool {
    let Some(rules) = schema.as_object() else { return false };
    rules.iter().all(|(key, rule)| match key.as_str() {
        "$schema" | "$id" | "title" | "description" | "$defs" => true,
        "$ref" => rule
            .as_str()
            .and_then(|r| r.strip_prefix('#'))
            .and_then(|r| root.pointer(r))
            .is_some_and(|s| conforms(root, s, value)),
        "type" => match rule.as_str() {
            Some("object") => value.is_object(),
            Some("array") => value.is_array(),
            Some("string") => value.is_string(),
            Some("boolean") => value.is_boolean(),
            Some("integer") => value.as_u64().is_some() || value.as_i64().is_some(),
            _ => false,
        },
        "const" => value == rule,
        "enum" => rule.as_array().is_some_and(|items| items.contains(value)),
        "required" => rule
            .as_array()
            .is_some_and(|names| names.iter().all(|n| n.as_str().is_some_and(|n| value.get(n).is_some()))),
        "properties" => rule.as_object().is_some_and(|properties| {
            properties
                .iter()
                .all(|(name, s)| value.get(name).is_none_or(|v| conforms(root, s, v)))
        }),
        "additionalProperties" => value.as_object().is_none_or(|object| {
            object.iter().all(|(name, member)| {
                schema.get("properties").and_then(|p| p.get(name)).is_some()
                    || (rule.is_object() && conforms(root, rule, member))
            })
        }),
        "minProperties" => value
            .as_object()
            .zip(rule.as_u64())
            .is_some_and(|(object, min)| object.len() as u64 >= min),
        "maxProperties" => value
            .as_object()
            .zip(rule.as_u64())
            .is_some_and(|(object, max)| object.len() as u64 <= max),
        "items" => value
            .as_array()
            .is_none_or(|items| items.iter().all(|v| conforms(root, rule, v))),
        "minimum" => value.as_u64().zip(rule.as_u64()).is_some_and(|(v, bound)| v >= bound),
        "maximum" => value.as_u64().zip(rule.as_u64()).is_some_and(|(v, bound)| v <= bound),
        "pattern" => value.as_str().is_some_and(|s| match rule.as_str() {
            Some("^b3:[0-9a-f]{64}$") => s
                .strip_prefix("b3:")
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
            Some("^VL[0-9]{4}$") => s
                .strip_prefix("VL")
                .is_some_and(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit())),
            _ => false,
        }),
        "allOf" | "anyOf" | "oneOf" => rule.as_array().is_some_and(|items| match key.as_str() {
            "allOf" => items.iter().all(|s| conforms(root, s, value)),
            "anyOf" => items.iter().any(|s| conforms(root, s, value)),
            _ => items.iter().filter(|s| conforms(root, s, value)).take(2).count() == 1,
        }),
        _ => false,
    })
}

fn field<'a>(value: &'a Json, key: &str) -> &'a Json {
    value.get(key).unwrap_or(&Json::Null)
}

fn string<'a>(value: &'a Json, key: &str) -> &'a str {
    value.get(key).and_then(Json::as_str).unwrap_or_default()
}

fn event_order(a: &Json, b: &Json) -> Ordering {
    let a_path = field(a, "path").as_array().map(Vec::as_slice).unwrap_or_default();
    let b_path = field(b, "path").as_array().map(Vec::as_slice).unwrap_or_default();
    event_key_order(
        a_path.iter().map(PathStep::from),
        field(a, "ordinal").as_u64(),
        b_path.iter().map(PathStep::from),
        field(b, "ordinal").as_u64(),
    )
}

fn invocation_goals(program: &Program, root: GoalId, mut path: &[Json]) -> BTreeSet<GoalId> {
    let mut goals = BTreeSet::from([root]);
    while let Some((step, rest)) = path.split_first() {
        let Some(name) = step.as_str() else {
            return BTreeSet::new();
        };
        let indexed = if let Some((index, tail)) = rest.split_first().filter(|(step, _)| step.is_number()) {
            if !index.as_u64().is_some_and(|index| index < MAX_LIST_SIZE) {
                return BTreeSet::new();
            }
            path = tail;
            true
        } else {
            path = rest;
            false
        };
        // Conditional arms can share a binding name. Keep every matching callee without evaluating the gate.
        goals = goals
            .iter()
            .filter_map(|id| program.goals.get(id.0))
            .flat_map(|goal| &goal.bindings)
            .filter(|binding| binding.name == name && binding.each.is_some() == indexed)
            .map(|binding| binding.callee)
            .collect();
        if goals.is_empty() {
            break;
        }
    }
    goals
}

fn policy(document: &Json) -> RecordPolicy {
    let p = field(document, "record_policy");
    RecordPolicy {
        read: Policy::parse(string(p, "read")).unwrap_or(Policy::Digest),
        fetch: Policy::parse(string(p, "fetch")).unwrap_or(Policy::Digest),
    }
}

/// A schema-checked `velme-run/1`, `velme-run/2` or `velme-run/3` record, with policy and send checks (R-RUN-38).
#[derive(Debug, Clone)]
pub struct RunRecord {
    document: Json,
    event_index: HashMap<(String, u64), usize>,
    fetch_auth: BTreeMap<String, FetchAuthBinding>,
    send: outbound::SendConfig,
}

impl RunRecord {
    /// Read JSON strictly, before loading the current artifacts. File access belongs to the caller.
    pub fn parse(text: &str) -> Result<Self, Diagnostic> {
        Self::parse_with_limit(text, MAX_RECORD_BYTES)
    }

    fn parse_with_limit(text: &str, limit: usize) -> Result<Self, Diagnostic> {
        if text.len() > limit {
            return Err(oversized_record());
        }
        let document: Json = match from_json_str(text, ReservedKeys::Reject) {
            Err(refused @ velme_ir::ParseError::ReservedKey { .. }) => {
                match from_json_str::<Json>(text, ReservedKeys::Ordinary) {
                    Ok(doc) if string(field(&doc, "versions"), "ir_version") == velme_ir::API_IR_VERSION => doc,
                    _ => return Err(unavailable(refused)),
                }
            }
            other => other.map_err(unavailable)?,
        };
        let format = string(&document, "format");
        let schema = match format {
            crate::RUN_FORMAT => include_str!("../schemas/velme-run-1.schema.json"),
            BOUND_RUN_FORMAT => include_str!("../schemas/velme-run-2.schema.json"),
            SEND_RUN_FORMAT => include_str!("../schemas/velme-run-3.schema.json"),
            _ => {
                return Err(unavailable(format_args!(
                    "the supported formats are {}, {BOUND_RUN_FORMAT} and {SEND_RUN_FORMAT}",
                    crate::RUN_FORMAT
                )));
            }
        };
        let schema: Json = serde_json::from_str(schema).map_err(unavailable)?;
        let events = field(&document, "events").as_array();
        if format == SEND_RUN_FORMAT {
            for event in events.into_iter().flatten() {
                if string(event, "op") == velme_builtins::send::REQUEST
                    && let Some(response) = event.get("result")
                    && !conforms(&schema, field(field(&schema, "$defs"), "response"), response)
                {
                    return Err(send::response_type_error(event));
                }
            }
        }
        if !conforms(&schema, &schema, &document) {
            return Err(unavailable(format!("the format or schema doesn't match {format}")));
        }
        let config = field(&document, "effect_config");
        let invalid_binding = || unavailable("a recorded fetch credential binding is invalid");
        let bindings = field(config, "fetch_auth").as_object();
        let mut destinations =
            FetchAuthDestinations::new(bindings.map_or(0, serde_json::Map::len)).map_err(|_| invalid_binding())?;
        let mut fetch_auth = BTreeMap::new();
        for (grant, binding) in bindings.into_iter().flatten() {
            let binding = FetchAuthBinding::from_canonical(string(binding, "secret"), string(binding, "as"))
                .ok_or_else(invalid_binding)?;
            let granted = field(config, "fetch")
                .as_array()
                .is_some_and(|grants| grants.iter().any(|candidate| candidate.as_str() == Some(grant)));
            destinations.insert(grant, granted).map_err(|_| invalid_binding())?;
            fetch_auth.insert(grant.clone(), binding);
        }
        let send = if format == SEND_RUN_FORMAT {
            let send = send::config(config)?;
            send::validate(&document, &send)?;
            send
        } else {
            outbound::SendConfig::default()
        };
        let policies = policy(&document);
        for event in events.into_iter().flatten() {
            let op = string(event, "op");
            if velme_builtins::send::is_operation(op) {
                if format != SEND_RUN_FORMAT {
                    return Err(unavailable("legacy run records cannot contain send events"));
                }
                continue;
            }
            let fetch = matches!(op, "fetch" | "fetch_text");
            let p = policies.of_op(op);
            let failure = event.get("failure");
            if p.is_some_and(|p| {
                (event.get("args_digest").is_some() != (p == Policy::None))
                    || (failure.is_none() && (event.get("result").is_some() != (p == Policy::Full)))
            }) || event.get("retries").is_some() != fetch
                || (event.get("status").is_some() && (op != "fetch" || p != Some(Policy::Digest) || failure.is_some()))
                || (event.get("proxy").is_some() && !fetch)
                || (op == "fetch"
                    && p == Some(Policy::Digest)
                    && event.get("digest").is_some()
                    && event.get("status").is_none())
            {
                return Err(unavailable("an event doesn't match its operation and record policy"));
            }
            if let Some(f) = failure {
                let keys: &[&str] = match string(f, "code") {
                    "VL0608" | "VL0803" => &["code", "action", "target", "reason", "help"],
                    "VL0609" => &["code", "cap_ms"],
                    _ => &["code"],
                };
                if f.as_object()
                    .is_none_or(|o| o.keys().any(|k| !keys.contains(&k.as_str())))
                    || keys.iter().filter(|k| **k != "help").any(|k| f.get(*k).is_none())
                {
                    return Err(unavailable("an event failure has the wrong shape"));
                }
            }
        }
        let events = events.ok_or_else(|| unavailable("events are missing"))?;
        let mut event_index = HashMap::with_capacity(events.len());
        for (index, event) in events.iter().enumerate() {
            let key = (
                field(event, "path").to_string(),
                field(event, "ordinal").as_u64().unwrap_or(0),
            );
            if event_index.insert(key, index).is_some() {
                return Err(unavailable("an event key is repeated"));
            }
        }
        let outcome = field(&document, "outcome");
        let ok = string(outcome, "code") == "ok";
        if ok != outcome.get("result").is_some()
            || (ok && (outcome.get("failure").is_some() || outcome.get("commit").is_some()))
            || (!ok && outcome.get("failure").is_none())
        {
            return Err(unavailable("the outcome doesn't match its code"));
        }
        let record = Self {
            document,
            event_index,
            fetch_auth,
            send,
        };
        record.config()?;
        Ok(record)
    }

    /// The recorded entry goal.
    pub fn goal(&self) -> &str {
        string(&self.document, "goal")
    }

    /// Input JSON for the ordinary typed input decoder.
    pub fn inputs(&self) -> String {
        field(&self.document, "inputs").to_string()
    }

    /// Check the locked execution identity and runtime versions, after artifacts have loaded.
    pub fn identity(&self, goal: &str, execution: Fingerprint, root: velme_ir::Versions) -> Result<(), Diagnostic> {
        if self.goal() != goal || string(&self.document, "execution_id") != execution.to_string() {
            return Err(unavailable("the goal or execution_id changed"));
        }
        let versions = field(&self.document, "versions");
        if string(versions, "ir_version") != root.ir || string(versions, "builtins_version") != root.builtins {
            return Err(unavailable("the IR or builtins version changed"));
        }
        Ok(())
    }

    /// Recorded grants and limits, filling absent keys at current defaults (D-205 (33)).
    pub fn config(&self) -> Result<EffectConfig, Diagnostic> {
        let value = field(&self.document, "effect_config");
        let mut config = EffectConfig {
            clock: field(value, "clock") == true,
            random: field(value, "random") == true,
            ..EffectConfig::default()
        };
        for (name, target) in [
            ("read", &mut config.read),
            ("fetch", &mut config.fetch),
            ("write", &mut config.write),
        ] {
            *target = field(value, name)
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Json::as_str)
                .map(str::to_owned)
                .collect();
        }
        for (key, v) in field(value, "limits").as_object().into_iter().flatten() {
            if self.send.limits.contains_key(key) {
                continue;
            }
            let limit = v
                .as_u64()
                .ok_or_else(|| unavailable("a limit isn't an unsigned integer"))?;
            if EffectConfig::ceilings()
                .limits
                .get(key)
                .is_none_or(|ceiling| limit > *ceiling)
                || (limit == 0 && key != "fetch_retries")
            {
                return Err(unavailable(format!("recorded limit {key} is outside its bounds")));
            }
            config.limits.insert(key.clone(), limit);
        }
        for (key, v) in field(value, "options").as_object().into_iter().flatten() {
            config.options.insert(key.clone(), v.clone());
        }
        Ok(config)
    }

    /// Validate the recorded send boundary before looking up credentials or requesting approval.
    pub fn check_send_root(&self, root_sends: bool, live: bool) -> Result<(), Diagnostic> {
        let has_history = self.document.get("historical_send").is_some();
        if live && (root_sends || has_history) {
            return Err(unavailable(
                "live replay cannot run a goal or record with send activity",
            ));
        }
        if has_history != root_sends {
            return Err(unavailable("send history does not match the root's capabilities"));
        }
        Ok(())
    }

    /// The canonical outbound grant, including an unused grant eligible for live GET or read replay.
    pub fn send_config(&self) -> &outbound::SendConfig {
        &self.send
    }

    /// Require available payloads, before live config and approval.
    pub fn payloads(&self, live: bool) -> Result<(), Diagnostic> {
        if !live && self.events().iter().any(|e| e.get("digest").is_some()) {
            return Err(unavailable(if self.document.get("historical_send").is_some() {
                "a mixed record with digest-only read or fetch results is audit-only"
            } else {
                "read or fetch payloads need `--live`"
            }));
        }
        Ok(())
    }

    fn fetch_events(&self) -> impl Iterator<Item = &Json> {
        self.events()
            .iter()
            .filter(|event| matches!(string(event, "op"), "fetch" | "fetch_text"))
    }

    /// Reject fetch operations absent from every locked body at the recorded invocation path (D-272).
    pub fn check_fetch_events(&self, program: &Program, registry: &Registry, root: GoalId) -> Result<(), Diagnostic> {
        let mut operations = BTreeMap::new();
        let impossible = self
            .fetch_events()
            .filter(|event| {
                let path = field(event, "path").as_array().map(Vec::as_slice).unwrap_or_default();
                let op = string(event, "op");
                !invocation_goals(program, root, path).into_iter().any(|id| {
                    operations
                        .entry(id)
                        .or_insert_with(|| {
                            registry
                                .get(id)
                                .into_iter()
                                .flat_map(|goal| goal.ir.goal().body.preorder())
                                .filter_map(|node| match node {
                                    Node::Effect { op, .. } => Some(op.as_str()),
                                    _ => None,
                                })
                                .collect::<BTreeSet<_>>()
                        })
                        .contains(op)
                })
            })
            .min_by(|a, b| event_order(a, b));
        if let Some(event) = impossible {
            let path = field(event, "path");
            let op = string(event, "op");
            return Err(unavailable(format!(
                "invocation path `{path}` can't perform the recorded `{op}` operation"
            )));
        }
        Ok(())
    }

    /// Whether live replay needs the network, excluding full results and failures.
    pub fn live_fetch(&self) -> bool {
        self.fetch_events().any(|event| event.get("digest").is_some())
    }

    /// Canonical bindings recorded with the approved config. Version 1 carries no bindings.
    pub fn fetch_auth(&self) -> &BTreeMap<String, FetchAuthBinding> {
        &self.fetch_auth
    }

    /// The current credential binding metadata differs from the record.
    pub fn binding_mismatch(&self) -> Diagnostic {
        unavailable("the fetch credential bindings changed")
    }

    /// A config mismatch names the version that produced the record.
    pub fn config_mismatch(&self) -> Diagnostic {
        unavailable(format!(
            "the effect config differs from recorded Velme {}",
            string(field(&self.document, "versions"), "velme")
        ))
    }

    fn events(&self) -> &[Json] {
        field(&self.document, "events")
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Make a fresh replay handler; `live` is used only for digest results.
    pub fn handler(self: &Arc<Self>, program: &Program, live: Option<Arc<dyn EffectHandler>>) -> Replay {
        Replay {
            evidence: Default::default(),
            record: Arc::clone(self),
            program: program.clone(),
            live,
            #[cfg(feature = "fetch")]
            credentials: None,
            state: Mutex::new(State {
                used: vec![false; self.events().len()],
                issues: Vec::new(),
                missing_stop: false,
                substitutions: Vec::new(),
                send_stopped: false,
            }),
        }
    }
}

#[derive(Debug)]
struct State {
    used: Vec<bool>,
    /// Each divergence found, with the (path, ordinal) of the operation it was found at.
    issues: Vec<(Json, Diagnostic)>,
    missing_stop: bool,
    substitutions: Vec<BTreeMap<String, outbound::Substitution>>,
    send_stopped: bool,
}

/// Answers effect calls from a record, retaining divergence for the CLI (R-RUN-38).
#[derive(Debug)]
pub struct Replay {
    evidence: std::sync::OnceLock<crate::Grants>,
    record: Arc<RunRecord>,
    program: Program,
    live: Option<Arc<dyn EffectHandler>>,
    #[cfg(feature = "fetch")]
    credentials: Option<crate::FetchCredentials>,
    state: Mutex<State>,
}

fn digest(value: &Value) -> Option<Json> {
    let text = canonical(value).ok()?;
    Some(json!({"digest": Fingerprint::of_bytes(text.as_bytes()).to_string(), "bytes": text.len()}))
}

impl Replay {
    /// Give live replay the same presentation snapshot as its HTTP handler.
    #[cfg(feature = "fetch")]
    pub fn with_fetch_credentials(mut self, credentials: Option<crate::FetchCredentials>) -> Self {
        self.credentials = credentials;
        self
    }

    /// Install recorded limits, grants, seed, clock and policy; stage normally, but skip disk commit.
    pub fn options(self: &Arc<Self>, mut options: Options) -> Result<Options, Diagnostic> {
        let config = self.record.config()?;
        options.replaying = true;
        // D-349: neither a stored response nor repeating a digest reveals the original redirect hops.
        if let Some(log) = &options.evidence
            && config.options.get("fetch_redirects").and_then(Json::as_str) != Some("none")
            && self
                .record
                .events()
                .iter()
                .any(|event| matches!(string(event, "op"), "fetch" | "fetch_text"))
        {
            log.missing_grants();
        }
        self.evidence.get_or_init(|| {
            crate::Grants::new(config.clone(), Default::default()).with_evidence(options.evidence.clone())
        });
        options.effect_limits = EffectLimits::of(&config);
        options.effects = Arc::clone(self) as Arc<dyn EffectHandler>;
        if self.record.document.get("historical_send").is_some() {
            self.record.check_send_root(true, self.live.is_some())?;
            options.live_send = Some(Arc::clone(self) as Arc<dyn outbound::LiveSend>);
        }
        if string(&self.record.document, "format") == SEND_RUN_FORMAT {
            options.record_events = true;
        }
        #[cfg(feature = "fetch")]
        {
            options.fetch_credentials = self.credentials.clone();
        }
        options.run_seed = self.record.document.get("run_seed").and_then(Json::as_u64);
        options.now_ms = self.record.document.get("now_ms").and_then(Json::as_u64);
        options.record_policy = policy(&self.record.document);
        // Staging checks only grant text and limits; the unused root is never opened without commit.
        options.writes = Some(Arc::new(
            crate::Grants::new(config, Default::default()).with_evidence(options.evidence.clone()),
        ));
        options.commit_writes = false;
        Ok(options)
    }

    /// Historical outbound summary after successful replay validation (R-CLI-33, D-291).
    pub fn historical_send(&self) -> Option<Json> {
        let mut history = self.record.document.get("historical_send")?.clone();
        let requests: Vec<_> = send::receipts(&self.record.document)
            .iter()
            .map(|receipt| {
                let delivery = field(receipt, "historical_delivery");
                let mut request = serde_json::Map::from_iter([
                    ("encounter_index".into(), field(receipt, "encounter_index").clone()),
                    ("state".into(), field(delivery, "state").clone()),
                    ("authority".into(), field(delivery, "authority").clone()),
                ]);
                if let Some(index) = delivery.get("attempt_index") {
                    request.insert("attempt_index".into(), index.clone());
                }
                Json::Object(request)
            })
            .collect();
        history.as_object_mut()?.insert("requests".into(), json!(requests));
        Some(history)
    }

    /// Historical receipt details for the human replay report (R-CLI-33).
    pub fn historical_send_details(&self) -> Option<Json> {
        let mut history = self.record.document.get("historical_send")?.clone();
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut receipts = send::receipts(&self.record.document).to_vec();
        for (receipt, substitutions) in receipts.iter_mut().zip(&state.substitutions) {
            receipt.as_object_mut()?.insert(
                "substitutions".into(),
                json!({"state": "available", "values": substitutions}),
            );
        }
        history.as_object_mut()?.insert("send_outcomes".into(), json!(receipts));
        Some(history)
    }

    fn divergence(&self, reason: &str) -> Diagnostic {
        let version = string(field(&self.record.document, "versions"), "velme");
        if version != env!("CARGO_PKG_VERSION") {
            unavailable(format!("{reason}; recorded Velme {version}"))
        } else {
            Diagnostic::new(
                Code::InternalError,
                Span::default(),
                format!("Replay diverged: {reason}."),
            )
        }
    }

    fn issue(&self, at: Json, diagnostic: Diagnostic) -> EffectOutcome {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .issues
            .push((at, diagnostic));
        internal()
    }

    /// Check consumed events and the final outcome; return timeout or commit notes, never save files. Of the
    /// divergences found, the one at the lowest (path, ordinal) is reported, whatever order they were found in.
    pub fn finish(&self, run: &mut GoalRun) -> Result<Vec<String>, Diagnostic> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // A live divergence can stop siblings outside the scheduler. Recorded stops can also
        // replace the outcome here, after the scheduler has published its observations.
        if (self.halted(&state) || state.missing_stop || state.send_stopped)
            && let Some(log) = self.evidence.get().and_then(|grants| grants.evidence.as_ref())
        {
            log.stopped();
        }
        if let Some((_, diagnostic)) = state.issues.iter().min_by(|(a, _), (b, _)| event_order(a, b)) {
            return Err(diagnostic.clone());
        }
        let expected = field(&self.record.document, "outcome");
        let code = string(expected, "code");
        let mut recorded_failure = state.missing_stop;
        if string(&self.record.document, "format") == SEND_RUN_FORMAT {
            let precommit = run.precommit_result.as_ref().map(|digest| json!(digest));
            if self.record.document.get("precommit_result") != precommit.as_ref()
                && !(code == Code::Timeout.as_str()
                    && precommit.is_some()
                    && self.record.document.get("precommit_result").is_none())
            {
                return Err(self.divergence("the precommit result changed"));
            }
            if matches!(
                string(expected, "failure_phase"),
                "consent" | "local_commit" | "dispatch"
            ) || state.send_stopped
            {
                if !state.send_stopped && state.used.iter().any(|used| !used) {
                    return Err(self.divergence("unused recorded event"));
                }
                recorded_failure = true;
            }
        }
        if let Some(history) = self.record.document.get("historical_send") {
            let closure = run
                .send_execution
                .as_ref()
                .and_then(|execution| execution.gate_closure.as_ref())
                .filter(|gate| !gate.synthetic_stop)
                .map(|gate| {
                    json!({"invocation": path_json(&gate.path), "next_encounter_index": gate.next_encounter_index})
                });
            if (!state.missing_stop || closure.is_some()) && closure.as_ref() != history.get("gate_closure") {
                return Err(self.divergence("the send gate closure changed"));
            }
            if !send::batch_matches(run, send::receipts(&self.record.document)) {
                return Err(self.divergence("the staged dispatch order changed"));
            }
            if string(expected, "failure_phase") == "local_commit"
                && string(history, "local_publication") == "committed"
                && !run.had_staged_files
            {
                return Err(unavailable("the committed cleanup failure had no staged files"));
            }
        }
        if recorded_failure {
            run.outcome = Err(crate::sched::Failed::new(
                &run.goal,
                vec![Diagnostic::new(
                    Code::ALL
                        .iter()
                        .copied()
                        .find(|known| known.as_str() == code)
                        .unwrap_or(Code::InternalError),
                    Span::default(),
                    string(field(expected, "failure"), "message"),
                )],
            ));
            return Ok(Vec::new());
        }
        if let Some(phase) = run.send_execution.as_ref().and_then(|facts| facts.failure_phase)
            && self.record.document.get("historical_send").is_some()
            && code != Code::Timeout.as_str()
            && &json!(phase) != field(expected, "failure_phase")
        {
            return Err(self.divergence("the evaluation or immediate dispatch failure phase changed"));
        }
        if code != Code::RunLimitExceeded.as_str()
            && code != Code::Timeout.as_str()
            && state.used.iter().any(|used| !used)
        {
            return Err(self.divergence("unused recorded event"));
        }
        if expected.get("commit") == Some(&Json::Bool(true)) {
            if run.outcome.is_err() {
                return Err(self.divergence("the pre-commit outcome changed"));
            }
            return Ok(vec![format!("Replay skipped the recorded commit failure {code}.")]);
        }
        if code == Code::Timeout.as_str() {
            return Ok(vec![
                "The recorded run timed out (VL0603); replay finished before that timeout.".into(),
            ]);
        }
        let actual = run
            .result()
            .err()
            .and_then(|d| d.first().map(|d| d.code.as_str()))
            .unwrap_or("ok");
        if actual != code
            || run
                .outcome
                .as_ref()
                .ok()
                .is_some_and(|v| digest(v).as_ref() != expected.get("result"))
        {
            return Err(self.divergence("the final code or result digest changed"));
        }
        Ok(Vec::new())
    }

    /// Whether a divergence or a missing event's stop refuses every later operation: only under `--live`, where an
    /// operation may be real I/O (R-RUN-38). Plain replay performs none, so it answers on and every divergence is
    /// found, which keeps the one reported independent of `--jobs`.
    fn halted(&self, state: &State) -> bool {
        self.live.is_some() && (!state.issues.is_empty() || state.missing_stop)
    }

    fn decode(&self, op: &str, value: &Json) -> Result<Value, Failure> {
        let ty = match op {
            "read_text" | "fetch_text" => Type::Optional(Box::new(Type::Text)),
            "list_files" => Type::List(Box::new(Type::Text)),
            "fetch" | velme_builtins::send::REQUEST => self
                .program
                .types
                .iter()
                .position(|t| t.name == "HttpResponse")
                .map(|id| Type::Record(velme_sema::hir::TypeId(id)))
                .ok_or_else(|| Failure::from(velme_builtins::Error::Internal))?,
            _ => return Err(velme_builtins::Error::Internal.into()),
        };
        decode_value(value, &ty, &self.program).map_err(|_| velme_builtins::Error::Internal.into())
    }
}

impl EffectHandler for Replay {
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.halted(&state) || stopped() {
                return failed(Error::RunStopped);
            }
        }
        if matches!(operation, "now_ms" | "today" | "fresh_seed") {
            if let Some(g) = self.evidence.get() {
                g.observe(operation, args, "replayed");
            }
            let number = if matches!(operation, "now_ms" | "today") {
                self.record.document.get("now_ms").and_then(Json::as_u64)
            } else {
                self.record
                    .document
                    .get("run_seed")
                    .and_then(Json::as_u64)
                    .and_then(|seed| crate::fresh_seed(seed, path, ordinal))
            };
            return EffectOutcome {
                result: number
                    .ok_or_else(|| Failure::from(velme_builtins::Error::Internal))
                    .and_then(|n| {
                        if operation == "today" {
                            crate::effects::today(n.into())
                        } else {
                            Ok(Value::Number(n.into()))
                        }
                    }),
                retries: 0,
                proxied: false,
            };
        }
        let key = path_json(path);
        let index = self.record.event_index.get(&(key.to_string(), ordinal)).copied();
        let at = json!({"path": key, "ordinal": ordinal});
        let Some(index) = index else {
            let code = string(field(&self.record.document, "outcome"), "code");
            if code == Code::Timeout.as_str() || code == Code::RunLimitExceeded.as_str() {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).missing_stop = true;
                return failed(Error::RunStopped);
            }
            return self.issue(at, self.divergence("missing recorded event"));
        };
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.halted(&state) || stopped() {
                return failed(Error::RunStopped);
            }
            if state.used.get(index) == Some(&true) {
                drop(state);
                return self.issue(at, self.divergence("event consumed twice"));
            }
            if let Some(used) = state.used.get_mut(index) {
                *used = true;
            }
        }
        let Some(event) = self.record.events().get(index) else {
            return internal();
        };
        let args_text = args
            .iter()
            .map(canonical)
            .collect::<Result<Vec<_>, _>>()
            .map(|items| format!("[{}]", items.join(",")));
        let matching_args = args_text.ok().is_some_and(|text| {
            if let Some(expected) = event.get("args_digest") {
                expected.as_str() == Some(Fingerprint::of_bytes(text.as_bytes()).to_string().as_str())
            } else {
                let expected: Vec<Json> = field(event, "args")
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| field(a, "value").clone())
                    .collect();
                from_json_str::<Json>(&text, ReservedKeys::Ordinary).ok() == Some(json!(expected))
            }
        });
        if string(event, "op") != operation || !matching_args {
            return self.issue(at, self.divergence("operation or arguments changed"));
        }
        if (event.get("digest").is_none() || self.live.is_none())
            && let Some(g) = self.evidence.get()
        {
            g.observe(operation, args, "replayed");
        }
        let result = if let Some(f) = event.get("failure") {
            Err(match string(f, "code") {
                "VL0608" => Error::effect_failed(
                    string(f, "action"),
                    string(f, "target"),
                    string(f, "reason"),
                    field(f, "help").as_str().map(str::to_owned),
                )
                .into(),
                "VL0803" => Error::out_of_scope(
                    string(f, "action"),
                    string(f, "target"),
                    string(f, "reason"),
                    field(f, "help").as_str().map(str::to_owned),
                )
                .into(),
                "VL0609" => Error::EffectLimitExceeded {
                    cap_ms: field(f, "cap_ms").as_u64().unwrap_or(0),
                    ceiling: crate::config::fetch_wait_ceiling(),
                }
                .into(),
                _ => velme_builtins::Error::Internal.into(),
            })
        } else if let Some(value) = event.get("result") {
            self.decode(operation, value)
        } else if let Some(live) = &self.live {
            let answer = live.perform_with_stop(path, ordinal, operation, args, stopped);
            match answer.result {
                Ok(value) if digest(&value).as_ref() == event.get("digest") => Ok(value),
                result => {
                    let target = args
                        .first()
                        .map(|value| {
                            #[cfg(feature = "fetch")]
                            if let Some(snapshot) = &self.credentials {
                                return snapshot.display_value(value);
                            }
                            velme_ir::display_value(value)
                        })
                        .unwrap_or_default();
                    let shown_path = key.clone();
                    #[cfg(feature = "fetch")]
                    let shown_path = {
                        let mut shown_path = shown_path;
                        if let (Some(snapshot), Some(steps)) = (&self.credentials, shown_path.as_array_mut()) {
                            for step in steps {
                                if let Some(binding) = step.as_str() {
                                    *step = Json::String(snapshot.redact(binding).into_owned());
                                }
                            }
                        }
                        shown_path
                    };
                    let d = unavailable(format!(
                        "live {operation} at path {shown_path}, ordinal {ordinal}, {target} changed"
                    ));
                    let d = match result {
                        Err(f) => d.with_note(format!("The live operation failed: {}.", f.code().as_str())),
                        Ok(_) => d,
                    };
                    return self.issue(at, d);
                }
            }
        } else {
            return self.issue(at, unavailable("a payload needs `--live`"));
        };
        EffectOutcome {
            result,
            retries: field(event, "retries")
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0),
            proxied: field(event, "proxy") == true,
        }
    }
}

impl outbound::LiveSend for Replay {
    fn replay_missing_stop(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).missing_stop
    }

    fn operation_limit(&self) -> u64 {
        send::limit(&self.record.send, "send_max_ops")
    }

    fn body_limit(&self) -> u64 {
        send::limit(&self.record.send, "send_max_bytes")
    }

    fn perform(&self, call: outbound::Invocation<'_>, _stop: outbound::Stop<'_>) -> outbound::SendAnswer {
        let answer = |error: Error| outbound::SendAnswer {
            result: Err(error.into()),
            prepared: None,
            refusal: None,
        };
        let key = path_json(call.path);
        let at = json!({"path": key, "ordinal": call.ordinal});
        let diverged = |reason| {
            self.issue(at.clone(), self.divergence(reason));
            answer(Error::Builtin(velme_builtins::Error::Internal))
        };
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state.send_stopped {
            return answer(Error::Interrupted);
        }
        let Some(&index) = self.record.event_index.get(&(key.to_string(), call.ordinal)) else {
            if matches!(
                string(field(&self.record.document, "outcome"), "code"),
                "VL0603" | "VL0611"
            ) {
                state.missing_stop = true;
                return answer(Error::RunStopped);
            }
            drop(state);
            return diverged("missing recorded send event");
        };
        let (Some(event), Some(used)) = (self.record.events().get(index), state.used.get_mut(index)) else {
            drop(state);
            return diverged("invalid send event index");
        };
        if *used || string(event, "op") != call.operation {
            drop(state);
            return diverged("send operation changed or event consumed twice");
        }
        *used = true;
        let failure = field(event, "failure");
        if event.get("encounter_index").is_none() {
            return answer(match string(failure, "code") {
                "VL0803" => Error::out_of_scope(
                    "prepare send",
                    "recorded request",
                    "the recorded preparation was refused",
                    None,
                ),
                _ => Error::Builtin(velme_builtins::Error::Internal),
            });
        }
        let replayed = (|| {
            let operands = outbound::operands(call.operation, call.args).ok()?;
            let (label, method, route, _) = operands;
            self.record.send.prepare_route(label, method, route).ok()?;
            let destination = self.record.send.destinations.get(label)?;
            let substitutions = destination.substitutions(route).ok()?;
            let prepared =
                outbound::request_event(call.operation, operands, &substitutions, state.substitutions.len()).ok()?;
            (event.get("encounter_index") == Some(&json!(prepared.encounter_index))
                && event.get("method") == Some(&json!(prepared.method))
                && string(event, "label") == prepared.label
                && string(event, "request_digest") == prepared.request_digest
                && event.get("request_bytes") == Some(&json!(prepared.request_bytes)))
            .then_some((prepared, substitutions))
        })();
        let Some((prepared, substitutions)) = replayed else {
            drop(state);
            return diverged("send preparation or encounter order changed");
        };
        let refusal: Option<outbound::SendRefusal> = failure
            .get("kind")
            .and_then(|_| serde_json::from_value(field(failure, "reason").clone()).ok());
        if call.operation == velme_builtins::send::REQUEST
            && call.gate_closed != (refusal == Some(outbound::SendRefusal::GateClosed))
        {
            drop(state);
            return diverged("the send gate differs at this ordinal");
        }
        state.substitutions.push(substitutions);
        let result = if field(event, "stopped") == true {
            state.send_stopped = true;
            Err(Error::Interrupted.into())
        } else if let Some(reason) = refusal {
            Err(Error::SendRefused {
                reason: reason.as_str(),
            }
            .into())
        } else if let Some(result) = event.get("result") {
            if call.operation == velme_builtins::send::REQUEST {
                self.decode(call.operation, result)
            } else {
                Ok(Value::Boolean(true))
            }
        } else {
            Err(match string(failure, "code") {
                "VL0803" => outbound::dns_policy_refusal(string(event, "label")),
                "VL0608" => Error::effect_failed(
                    string(failure, "action"),
                    string(failure, "target"),
                    string(failure, "reason"),
                    field(failure, "help").as_str().map(str::to_owned),
                ),
                "VL0609" => Error::SendWaitExceeded {
                    limit_ms: send::limit(&self.record.send, "send_max_wait"),
                },
                _ => Error::Builtin(velme_builtins::Error::Internal),
            }
            .into())
        };
        outbound::SendAnswer {
            result,
            prepared: Some(prepared),
            refusal,
        }
    }

    fn admit(&self, _run: &GoalRun, _stopped: &StopCheck<'_>) -> Result<bool, Failure> {
        Ok(false)
    }

    fn dispatch(&self, _stop: outbound::Stop<'_>) -> Result<(), Failure> {
        Err(Error::Builtin(velme_builtins::Error::Internal).into())
    }

    fn dispatch_facts(&self) -> (outbound::Approval, Vec<outbound::DispatchFact>) {
        (outbound::Approval::NotReached, Vec::new())
    }
}

#[test]
fn review_10_older_record_refuses_reserved_keys_before_schema_validation() {
    let result = RunRecord::parse(r#"{"versions":{"ir_version":"0.4"},"inputs":{"$serde_json::private::Number":"5"}}"#);
    assert!(result.expect_err("reserved").message.contains("reserved object key"));
}
