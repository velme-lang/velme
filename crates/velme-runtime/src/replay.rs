//! Strict run-record reading and effect replay (R-RUN-38, D-205).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};
use velme_builtins::Value;
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_builtins::execution::{Error, Failure};
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_ir::{Fingerprint, decode_value, from_json_str};
use velme_sema::hir::{Program, Type};

use crate::events::{canonical, internal};
use crate::{EffectConfig, EffectLimits, GoalRun, Options, Policy, RecordPolicy};

fn unavailable(reason: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(
        Code::ReplayUnavailable,
        Span::default(),
        format!("This record can't be replayed: {reason}."),
    )
}

// Only the keywords of the committed /1 schema are accepted. Unknown keywords fail closed.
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
        "additionalProperties" => {
            rule == &Json::Bool(false)
                && value.as_object().is_none_or(|object| {
                    object
                        .keys()
                        .all(|name| schema.get("properties").and_then(|p| p.get(name)).is_some())
                })
        }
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
    let empty = Vec::new();
    let a_path = field(a, "path").as_array().unwrap_or(&empty);
    let b_path = field(b, "path").as_array().unwrap_or(&empty);
    for (a, b) in a_path.iter().zip(b_path) {
        let order = match (a.as_str(), b.as_str()) {
            (Some(a), Some(b)) => a.cmp(b),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => a.as_u64().cmp(&b.as_u64()),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    a_path
        .len()
        .cmp(&b_path.len())
        .then_with(|| field(a, "ordinal").as_u64().cmp(&field(b, "ordinal").as_u64()))
}

fn policy(document: &Json) -> RecordPolicy {
    let p = field(document, "record_policy");
    RecordPolicy {
        read: Policy::parse(string(p, "read")).unwrap_or(Policy::Digest),
        fetch: Policy::parse(string(p, "fetch")).unwrap_or(Policy::Digest),
    }
}

/// A schema-checked `velme-run/1` record, with policy-dependent shapes checked too (R-RUN-38).
#[derive(Debug, Clone)]
pub struct RunRecord {
    document: Json,
    event_index: HashMap<(String, u64), usize>,
}

impl RunRecord {
    /// Read JSON strictly, before loading the current artifacts. File access belongs to the caller.
    pub fn parse(text: &str) -> Result<Self, Diagnostic> {
        let document: Json = from_json_str(text).map_err(unavailable)?;
        let schema: Json =
            serde_json::from_str(include_str!("../../../docs/schemas/velme-run-1.schema.json")).map_err(unavailable)?;
        if !conforms(&schema, &schema, &document) {
            return Err(unavailable("the format or schema doesn't match velme-run/1"));
        }
        let policies = policy(&document);
        for event in field(&document, "events").as_array().into_iter().flatten() {
            let op = string(event, "op");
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
        let events = field(&document, "events")
            .as_array()
            .ok_or_else(|| unavailable("events are missing"))?;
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
        let record = Self { document, event_index };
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
    pub fn identity(&self, goal: &str, execution: Fingerprint) -> Result<(), Diagnostic> {
        if self.goal() != goal || string(&self.document, "execution_id") != execution.to_string() {
            return Err(unavailable("the goal or execution_id changed"));
        }
        let versions = field(&self.document, "versions");
        if string(versions, "ir_version") != velme_ir::IR_VERSION
            || string(versions, "builtins_version") != velme_builtins::BUILTINS_VERSION
        {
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

    /// Require available payloads, before live config and approval.
    pub fn payloads(&self, live: bool) -> Result<(), Diagnostic> {
        if !live && self.events().iter().any(|e| e.get("digest").is_some()) {
            return Err(unavailable("read or fetch payloads need `--live`"));
        }
        Ok(())
    }

    /// Whether live replay needs the network, excluding full results and failures.
    pub fn live_fetch(&self) -> bool {
        self.events()
            .iter()
            .any(|e| matches!(string(e, "op"), "fetch" | "fetch_text") && e.get("digest").is_some())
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
            record: Arc::clone(self),
            program: program.clone(),
            live,
            state: Mutex::new(State {
                used: vec![false; self.events().len()],
                issues: Vec::new(),
                missing_stop: false,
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
}

/// Answers effect calls from a record, retaining divergence for the CLI (R-RUN-38).
#[derive(Debug)]
pub struct Replay {
    record: Arc<RunRecord>,
    program: Program,
    live: Option<Arc<dyn EffectHandler>>,
    state: Mutex<State>,
}

fn digest(value: &Value) -> Option<Json> {
    let text = canonical(value).ok()?;
    Some(json!({"digest": Fingerprint::of_bytes(text.as_bytes()).to_string(), "bytes": text.len()}))
}

impl Replay {
    /// Install recorded limits, grants, seed, clock and policy; stage normally, but skip disk commit.
    pub fn options(self: &Arc<Self>, mut options: Options) -> Result<Options, Diagnostic> {
        let config = self.record.config()?;
        options.effect_limits = EffectLimits::of(&config);
        options.effects = Arc::clone(self) as Arc<dyn EffectHandler>;
        options.run_seed = self.record.document.get("run_seed").and_then(Json::as_u64);
        options.now_ms = self.record.document.get("now_ms").and_then(Json::as_u64);
        options.record_policy = policy(&self.record.document);
        // Staging checks only grant text and limits; the unused root is never opened without commit.
        options.writes = Some(Arc::new(crate::Grants::new(config, Default::default())));
        options.commit_writes = false;
        Ok(options)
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
        if let Some((_, diagnostic)) = state.issues.iter().min_by(|(a, _), (b, _)| event_order(a, b)) {
            return Err(diagnostic.clone());
        }
        let expected = field(&self.record.document, "outcome");
        let code = string(expected, "code");
        if state.missing_stop {
            let stop = if code == Code::Timeout.as_str() {
                Code::Timeout
            } else {
                Code::RunLimitExceeded
            };
            run.outcome = Err(crate::sched::Failed::new(
                &run.goal,
                vec![Diagnostic::new(
                    stop,
                    Span::default(),
                    string(field(expected, "failure"), "message"),
                )],
            ));
            return Ok(Vec::new());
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
            "fetch" => self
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
                return EffectOutcome {
                    result: Err(Error::RunStopped.into()),
                    retries: 0,
                    proxied: false,
                };
            }
        }
        if matches!(operation, "now_ms" | "fresh_seed") {
            let number = if operation == "now_ms" {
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
                    .map(|n| Value::Number(n.into()))
                    .ok_or_else(|| velme_builtins::Error::Internal.into()),
                retries: 0,
                proxied: false,
            };
        }
        let key: Vec<Json> = path
            .iter()
            .map(|step| match step {
                InvocationStep::Binding(name) => json!(name),
                InvocationStep::Index(index) => json!(index),
            })
            .collect();
        let index = self.record.event_index.get(&(json!(key).to_string(), ordinal)).copied();
        let at = json!({"path": key, "ordinal": ordinal});
        let Some(index) = index else {
            let code = string(field(&self.record.document, "outcome"), "code");
            if code == Code::Timeout.as_str() || code == Code::RunLimitExceeded.as_str() {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).missing_stop = true;
                return EffectOutcome {
                    result: Err(Error::RunStopped.into()),
                    retries: 0,
                    proxied: false,
                };
            }
            return self.issue(at, self.divergence("missing recorded event"));
        };
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.halted(&state) || stopped() {
                return EffectOutcome {
                    result: Err(Error::RunStopped.into()),
                    retries: 0,
                    proxied: false,
                };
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
                from_json_str::<Json>(&text).ok() == Some(json!(expected))
            }
        });
        if string(event, "op") != operation || !matching_args {
            return self.issue(at, self.divergence("operation or arguments changed"));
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
                    let target = args.first().map(velme_ir::display_value).unwrap_or_default();
                    let d = unavailable(format!(
                        "live {operation} at path {}, ordinal {ordinal}, {target} changed",
                        json!(key)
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
