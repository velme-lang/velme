//! Effect events (`runtime/30` R-RUN-37, D-205): what a run's `read_text`, `list_files`, `fetch` and `fetch_text`
//! calls did, kept as the handler answered and shown or recorded as `[effects.record]` says. Clock and random have no
//! per-call events: the trace holds `now_ms` and `run_seed` instead.

use std::cmp::Ordering;
use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};
use velme_builtins::Value;
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_builtins::execution::{Error, Failure};
use velme_ir::{display_value, encode_canonical};

use crate::config::EffectConfig;

/// How much of an effect's payload a trace or record keeps (`tooling/40` R-CLI-30).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// The result itself.
    Full,
    /// The arguments in full and a digest of the result.
    Digest,
    /// Digests of the arguments and of the result.
    None,
}

impl Policy {
    /// The policy a `[effects.record]` value names.
    pub fn parse(text: &str) -> Option<Policy> {
        match text {
            "full" => Some(Policy::Full),
            "digest" => Some(Policy::Digest),
            "none" => Some(Policy::None),
            _ => None,
        }
    }

    /// The spelling in `velme.toml` and in a record.
    pub fn as_str(self) -> &'static str {
        match self {
            Policy::Full => "full",
            Policy::Digest => "digest",
            Policy::None => "none",
        }
    }
}

/// `[effects.record]`: the policy of `read` and of `fetch` (`clock` and `random` have no events).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordPolicy {
    /// `read_text` and `list_files`.
    pub read: Policy,
    /// `fetch` and `fetch_text`.
    pub fetch: Policy,
}

impl Default for RecordPolicy {
    fn default() -> Self {
        RecordPolicy {
            read: Policy::Digest,
            fetch: Policy::Digest,
        }
    }
}

impl RecordPolicy {
    /// The policy of a resolved config; an unknown value can't arrive, since the config refused it.
    pub fn of(config: &EffectConfig) -> RecordPolicy {
        let get = |key: &str| {
            config
                .record
                .get(key)
                .and_then(|value| Policy::parse(value))
                .unwrap_or(Policy::Digest)
        };
        RecordPolicy {
            read: get("read"),
            fetch: get("fetch"),
        }
    }

    /// The policy of the operation `op`, if it has events at all.
    pub fn of_op(self, op: &str) -> Option<Policy> {
        match op {
            "read_text" | "list_files" => Some(self.read),
            "fetch" | "fetch_text" => Some(self.fetch),
            _ => None,
        }
    }
}

/// Why an operation failed, as structured data rather than message text, so a replay can rebuild the identical
/// diagnostic (D-205 (3)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventFailure {
    /// `VL0608` or `VL0803`.
    Effect {
        /// The diagnostic code.
        code: String,
        /// What it tried.
        action: String,
        /// The path or URL, quoted even under `none`.
        target: String,
        /// Why, in words.
        reason: String,
        /// What to do about it.
        help: Option<String>,
    },
    /// `VL0609`.
    Limit {
        /// The configured `fetch_max_wait`, in milliseconds.
        cap_ms: u64,
    },
    /// A prepared immediate request was refused before transport.
    SendRefused(crate::send::SendRefusal),
    /// A prepared call stopped before its effect completed.
    SendStopped,
    /// Any other code a handler can answer with (a stub's `VL0505`, or the internal `VL0607`): recorded by its code alone,
    /// and replayed as an internal error (`runtime/30` R-RUN-37).
    Other {
        /// The diagnostic code.
        code: String,
    },
}

impl EventFailure {
    fn of(failure: &Failure) -> EventFailure {
        let code = failure.code().as_str().to_owned();
        match &failure.error {
            Error::EffectFailed(f) | Error::EffectOutOfScope(f) => EventFailure::Effect {
                code,
                action: f.at.action.clone(),
                target: f.at.target.clone(),
                reason: f.reason.clone(),
                help: f.help.clone(),
            },
            Error::EffectLimitExceeded { cap_ms, .. } | Error::SendWaitExceeded { limit_ms: cap_ms } => {
                EventFailure::Limit { cap_ms: *cap_ms }
            }
            _ => EventFailure::Other { code },
        }
    }

    /// The diagnostic code.
    pub fn code(&self) -> &str {
        match self {
            EventFailure::Effect { code, .. } | EventFailure::Other { code } => code,
            EventFailure::Limit { .. } => "VL0609",
            EventFailure::SendRefused(_) => "VL0805",
            EventFailure::SendStopped => "VL0603",
        }
    }

    fn short(&self) -> String {
        match self {
            EventFailure::Effect { code, reason, .. } => format!("{code} {reason}"),
            EventFailure::Limit { cap_ms } => format!("VL0609 fetch_max_wait of {cap_ms} ms"),
            EventFailure::SendRefused(reason) => format!("VL0805 {}", reason.as_str()),
            EventFailure::SendStopped => "VL0603 stopped".to_owned(),
            EventFailure::Other { code } => code.clone(),
        }
    }
}

/// The arguments of an event: the values, or under `none` only the digest of their canonical JSON array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventArgs {
    /// The evaluated arguments.
    Values(Vec<Value>),
    /// `b3:<hex>` of the canonical JSON of the argument array.
    Digest(String),
    /// Safe metadata for a prepared outbound request.
    Send(SendEvent),
    /// A send handler refused preparation before a request digest existed.
    SendPreparationRefused,
}

/// The safe identity and canonical request digest of a prepared send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendEvent {
    /// Immediate or staged dispatch.
    pub mode: &'static str,
    /// Approved HTTP method.
    pub method: velme_builtins::send::Method,
    /// Approved destination label.
    pub label: String,
    /// Zero-based preparation order.
    pub encounter_index: usize,
    /// BLAKE3 digest of the screened canonical request tuple.
    pub request_digest: String,
    /// Byte length of the canonical request tuple.
    pub request_bytes: usize,
}

/// What a successful call answered, as the policy keeps it. Under `digest` and `none` the value is dropped as soon as the
/// digest is taken, so a run's events cost memory in proportion to their number, not their payloads (INV-5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventResult {
    /// The result itself (`full`).
    Value(Value),
    /// `b3:<hex>` and the byte count of the result's canonical JSON (D-202 (10)), and a `fetch` result's HTTP status
    /// under `digest` (`none` keeps only digests: the result digest covers the status).
    Digest {
        /// The digest.
        digest: String,
        /// The length of the canonical JSON.
        bytes: usize,
        /// The status of a `fetch`.
        status: Option<Value>,
    },
    /// Screened immediate response retained for recording, projected as a digest in a trace.
    SendResponse {
        /// The original handler value.
        value: Value,
        /// Canonical result digest.
        digest: String,
        /// Canonical result byte length.
        bytes: usize,
        /// Checked response status.
        status: Option<Value>,
    },
}

/// A value that couldn't be encoded as canonical JSON, which only a result past every size cap can be: a bug of ours,
/// reported as `VL0607` and never written as a digest of nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodeError;

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a value couldn't be encoded as canonical JSON")
    }
}

impl std::error::Error for EncodeError {}

/// One handler call of an invocation that was answered (`runtime/30` R-RUN-37).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectEvent {
    /// The invocation's path from the entry goal.
    pub path: Vec<InvocationStep>,
    /// The call's ordinal in its invocation, counting every effect operation from 0.
    pub ordinal: u64,
    /// The operation.
    pub op: String,
    /// The arguments.
    pub args: EventArgs,
    /// What the handler answered.
    pub outcome: Result<EventResult, EventFailure>,
    /// Retries after the first attempt, for a fetch.
    pub retries: Option<u32>,
    /// Whether a request went through a proxy.
    pub proxy: bool,
}

impl EffectEvent {
    /// Creates an event for one intercepted send.
    pub fn from_send(
        path: &[InvocationStep],
        ordinal: u64,
        op: &str,
        prepared: Option<SendEvent>,
        answer: &Result<Value, Failure>,
        refusal: Option<crate::send::SendRefusal>,
    ) -> Self {
        let outcome = match answer {
            Err(failure) if prepared.is_none() => Err(EventFailure::Other {
                code: failure.code().as_str().to_owned(),
            }),
            Err(failure) if failure.code() == velme_diagnostics::Code::Timeout => Err(EventFailure::SendStopped),
            Err(failure) if failure.code() == velme_diagnostics::Code::SendNotConfirmed => {
                Err(refusal.map_or_else(|| EventFailure::of(failure), EventFailure::SendRefused))
            }
            Err(failure) => Err(EventFailure::of(failure)),
            Ok(Value::Boolean(true)) => Ok(EventResult::Value(Value::Boolean(true))),
            Ok(value) => digest(value)
                .map(|(digest, bytes)| EventResult::SendResponse {
                    value: value.clone(),
                    digest,
                    bytes,
                    status: match value {
                        Value::Record(record) => record.get("status").cloned(),
                        _ => None,
                    },
                })
                .map_err(|_| EventFailure::Other {
                    code: "VL0607".to_owned(),
                }),
        };
        Self {
            path: path.to_vec(),
            ordinal,
            op: op.to_owned(),
            args: prepared.map_or(EventArgs::SendPreparationRefused, EventArgs::Send),
            outcome,
            retries: None,
            proxy: false,
        }
    }

    /// The event of a handler's answer as `policy` keeps it, or `None` for an operation with no events.
    pub fn from_answer(
        path: &[InvocationStep],
        ordinal: u64,
        op: &str,
        args: &[Value],
        answer: &velme_builtins::effect::EffectOutcome,
        policy: RecordPolicy,
    ) -> Result<Option<EffectEvent>, EncodeError> {
        let Some(policy) = policy.of_op(op) else {
            return Ok(None);
        };
        let fetch = matches!(op, "fetch" | "fetch_text");
        let args = match policy {
            Policy::None => {
                let items = args.iter().map(canonical).collect::<Result<Vec<_>, _>>()?;
                let text = format!("[{}]", items.join(","));
                EventArgs::Digest(format!("b3:{}", blake3::hash(text.as_bytes()).to_hex()))
            }
            _ => EventArgs::Values(args.to_vec()),
        };
        let outcome = match &answer.result {
            Err(failure) => Err(EventFailure::of(failure)),
            Ok(value) if policy == Policy::Full => Ok(EventResult::Value(value.clone())),
            Ok(value) => {
                let (digest, bytes) = digest(value)?;
                let status = match (op, value) {
                    ("fetch", Value::Record(record)) if policy == Policy::Digest => record.get("status").cloned(),
                    _ => None,
                };
                Ok(EventResult::Digest { digest, bytes, status })
            }
        };
        Ok(Some(EffectEvent {
            path: path.to_vec(),
            ordinal,
            op: op.to_owned(),
            args,
            outcome,
            retries: fetch.then_some(answer.retries),
            proxy: fetch && answer.proxied,
        }))
    }

    /// The event as the record renders it, nothing cut (`runtime/30` R-RUN-38).
    pub fn to_json(&self) -> Result<serde_json::Value, EncodeError> {
        crate::trace::effect_json(self)
    }

    /// The event for a person (`runtime/30` R-RUN-37): `op(args) → value`, or `✗ VLxxxx reason`; a digest is `b3:` and
    /// 12 hex digits with its byte count.
    pub fn line(&self) -> String {
        self.line_with(&display_value)
    }

    /// Serializes the event using the supplied value renderer.
    pub fn line_with(&self, show: &impl Fn(&Value) -> String) -> String {
        let args = match &self.args {
            EventArgs::Send(send) => format!(
                "{}, {} {}, encounter {}, {}",
                send.mode,
                send.method.as_str(),
                send.label,
                send.encounter_index,
                send.request_digest
            ),
            EventArgs::Digest(digest) => format!("{}…", &digest[..15]),
            EventArgs::SendPreparationRefused => String::new(),
            EventArgs::Values(values) => values.iter().map(show).collect::<Vec<_>>().join(", "),
        };
        let shown = match &self.outcome {
            Err(failure) => format!("✗ {}", failure.short()),
            Ok(EventResult::Value(value)) => show(value),
            Ok(EventResult::Digest { digest, bytes, .. } | EventResult::SendResponse { digest, bytes, .. }) => {
                format!("{}… ({bytes} bytes)", &digest[..15])
            }
        };
        format!("{}({args}) → {shown}", self.op)
    }
}

/// Encodes a value in canonical event format.
pub fn canonical(value: &Value) -> Result<String, EncodeError> {
    encode_canonical(value, usize::MAX)
        .map(|c| c.text)
        .map_err(|_| EncodeError)
}

fn digest(value: &Value) -> Result<(String, usize), EncodeError> {
    let text = canonical(value)?;
    Ok((format!("b3:{}", blake3::hash(text.as_bytes()).to_hex()), text.len()))
}

/// A handler that passes every call to `inner` and keeps the events it would show under each of several policies: the
/// scheduler's collection (`Metered`) in a form a test can wrap round any handler, so what is compared is what a run
/// collects (`runtime/31` AC-SBX-17, AC-SBX-18).
#[derive(Debug)]
pub struct Collecting {
    inner: Arc<dyn EffectHandler>,
    policies: Vec<RecordPolicy>,
    events: Mutex<Vec<Vec<EffectEvent>>>,
}

impl Collecting {
    /// Collects under each of `policies`, in that order.
    pub fn new(inner: Arc<dyn EffectHandler>, policies: Vec<RecordPolicy>) -> Collecting {
        let events = Mutex::new(policies.iter().map(|_| Vec::new()).collect());
        Collecting {
            inner,
            policies,
            events,
        }
    }

    /// The events collected under each policy, in call order.
    pub fn events(&self) -> Vec<Vec<EffectEvent>> {
        self.events.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl EffectHandler for Collecting {
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        let answer = self.inner.perform_with_stop(path, ordinal, operation, args, stopped);
        // A `RunStopped` answer is not the operation's, so it has no event.
        if matches!(&answer.result, Err(failure) if matches!(failure.error, Error::RunStopped)) {
            return answer;
        }
        let mut kept = self.events.lock().unwrap_or_else(|e| e.into_inner());
        for (policy, events) in self.policies.iter().zip(kept.iter_mut()) {
            match EffectEvent::from_answer(path, ordinal, operation, args, &answer, *policy) {
                Ok(Some(event)) => events.push(event),
                Ok(None) => {}
                Err(_) => return internal(),
            }
        }
        answer
    }
}

/// The answer for a call whose event couldn't be made (`VL0607`).
pub fn internal() -> EffectOutcome {
    EffectOutcome {
        result: Err(Failure::from(velme_builtins::Error::Internal)),
        retries: 0,
        proxied: false,
    }
}

/// Converts an effect error into an outcome with no host metadata.
pub fn failed(error: Error) -> EffectOutcome {
    EffectOutcome {
        result: Err(error.into()),
        retries: 0,
        proxied: false,
    }
}

/// Encodes the invocation path in trace format.
pub fn path_json(path: &[InvocationStep]) -> Json {
    Json::Array(
        path.iter()
            .map(|step| match step {
                InvocationStep::Binding(name) => json!(name),
                InvocationStep::Index(index) => json!(index),
            })
            .collect(),
    )
}

// Names precede indices, including in mixed paths. Keep replay's missing-number fallback.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
/// Sortable components of an invocation path.
pub enum PathStep<'a> {
    /// A source binding.
    Binding(&'a str),
    /// A loop index, including missing values in replay.
    Index(Option<u64>),
}

impl<'a> From<&'a InvocationStep> for PathStep<'a> {
    fn from(step: &'a InvocationStep) -> Self {
        match step {
            InvocationStep::Binding(name) => Self::Binding(name),
            InvocationStep::Index(index) => Self::Index(Some(*index as u64)),
        }
    }
}

impl<'a> From<&'a Json> for PathStep<'a> {
    fn from(step: &'a Json) -> Self {
        match step.as_str() {
            Some(name) => Self::Binding(name),
            None => Self::Index(step.as_u64()),
        }
    }
}

/// Orders events by admission path and operation ordinal.
pub fn event_key_order<'a>(
    a_path: impl Iterator<Item = PathStep<'a>>,
    a_ordinal: Option<u64>,
    b_path: impl Iterator<Item = PathStep<'a>>,
    b_ordinal: Option<u64>,
) -> Ordering {
    a_path.cmp(b_path).then(a_ordinal.cmp(&b_ordinal))
}

/// The order of two events in a record: by path, a step at a time (binding names by code point, indices numerically, a
/// prefix before its extensions), then by ordinal (D-205 (12)).
pub fn event_order(a: &EffectEvent, b: &EffectEvent) -> Ordering {
    event_key_order(
        a.path.iter().map(PathStep::from),
        Some(a.ordinal),
        b.path.iter().map(PathStep::from),
        Some(b.ordinal),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(path: Vec<InvocationStep>, ordinal: u64) -> EffectEvent {
        let answer = velme_builtins::effect::EffectOutcome {
            result: Ok(Value::text("hello")),
            retries: 0,
            proxied: false,
        };
        let mut event = EffectEvent::from_answer(
            &path,
            ordinal,
            "read_text",
            &[Value::text("a.txt")],
            &answer,
            RecordPolicy::default(),
        )
        .expect("encodes")
        .expect("read has events");
        event.path = path;
        event
    }

    /// D-205 (12): a prefix sorts before its extensions, indices numerically (2 before 10), names by code point.
    #[test]
    fn events_sort_by_path_step_then_ordinal() {
        use InvocationStep::{Binding as B, Index as I};
        let mut events = [
            event(vec![B("b".into()), I(10)], 0),
            event(vec![B("b".into()), I(2)], 1),
            event(vec![B("b".into()), I(2)], 0),
            event(vec![B("b".into())], 3),
            event(vec![], 5),
            event(vec![B("B".into())], 0),
        ];
        events.sort_by(event_order);
        let keys: Vec<(usize, u64)> = events.iter().map(|e| (e.path.len(), e.ordinal)).collect();
        assert_eq!(keys, [(0, 5), (1, 0), (1, 3), (2, 0), (2, 1), (2, 0)]);
        assert_eq!(events[1].path, [B("B".into())]);
    }

    #[test]
    fn review3_ac_typ_39_digest_uses_sorted_wire_keys() {
        let value = Value::record_of_keyed(
            "Person",
            vec![("a".into(), Value::text("Z")), ("z".into(), Value::text("Ada"))],
            &[false, false],
            Some(["z_key".into(), "First name".into()].into()),
        );
        let wire = br#"{"First name":"Ada","z_key":"Z"}"#;
        assert_eq!(
            digest(&value).unwrap(),
            (format!("b3:{}", blake3::hash(wire).to_hex()), wire.len())
        );
    }

    #[test]
    fn digest_is_blake3_of_the_canonical_json_and_its_length() {
        let (hash, bytes) = digest(&Value::text("hello")).expect("encodes");
        assert_eq!(bytes, 7);
        assert_eq!(hash, format!("b3:{}", blake3::hash(b"\"hello\"").to_hex()));
    }

    /// P4q1 review F2: under `digest` and `none` the event holds no payload value, only its digest.
    #[test]
    fn f2_digest_policy_events_hold_no_value() {
        let answer = velme_builtins::effect::EffectOutcome {
            result: Ok(Value::text("secret payload")),
            retries: 0,
            proxied: false,
        };
        for policy in [Policy::Digest, Policy::None] {
            let kept = RecordPolicy {
                read: policy,
                fetch: policy,
            };
            let event = EffectEvent::from_answer(&[], 0, "read_text", &[Value::text("a")], &answer, kept)
                .expect("encodes")
                .expect("an event");
            assert!(matches!(event.outcome, Ok(EventResult::Digest { .. })), "{policy:?}");
            assert_eq!(matches!(event.args, EventArgs::Digest(_)), policy == Policy::None);
            assert!(!format!("{event:?}").contains("secret payload"), "{policy:?}");
        }
    }

    #[test]
    fn human_line_shows_twelve_hex_digits_and_the_byte_count() {
        let line = event(vec![], 0).line();
        assert!(line.starts_with("read_text(\"a.txt\") → b3:"), "{line}");
        assert!(line.ends_with("… (7 bytes)"), "{line}");
        assert_eq!(
            line.split("b3:")
                .nth(1)
                .map(|rest| rest.split('…').next().unwrap_or("").len()),
            Some(12)
        );
    }
}
