//! Private buffer transport for the pure interpreter (RFC 0009 §§1, 5, 7).
use std::borrow::Cow;
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use velme_diagnostics::render::{JsonDiagnostic, LineIndex};
use velme_runtime_core::embed::{self, CallInput, Failure, Handle, HostReason, Kind, Transport};
use velme_runtime_core::memory::MAX_MESSAGE_BYTES;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

// Real deadlines are supervised outside the Worker. The parity driver can
// inject a jump after Watchdog::start independently of host termination.
#[derive(Debug, Default)]
struct ProbeClock(AtomicU8);

impl velme_runtime_core::clock::Clock for ProbeClock {
    fn now(&self) -> Duration {
        match self.0.compare_exchange(1, 2, Ordering::Relaxed, Ordering::Relaxed) {
            Err(2) => Duration::from_secs(301),
            _ => Duration::ZERO,
        }
    }
}

type Limits = Vec<(String, String)>;
fn pairs(limits: &Limits) -> Vec<(&str, &str)> {
    limits.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

#[derive(Deserialize)]
struct Settings {
    limits: Limits,
}

// Put the borrow on the string itself so serde can borrow unescaped names
// even inside the policy collections.
#[derive(Deserialize)]
struct Name<'a>(#[serde(borrow)] Cow<'a, str>);

type EventNames<'a> = (Name<'a>, Name<'a>, Name<'a>, Option<Name<'a>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy<'a> {
    #[serde(borrow)]
    roots: Vec<Name<'a>>,
    #[serde(borrow)]
    events: Vec<EventNames<'a>>,
    #[serde(rename = "limits")]
    _limits: serde::de::IgnoredAny,
    config: bool,
}

// Field order is all the binding needs. Refer to each record by index so
// repeated nested types never expand into a tree in the load reply.
fn field<'a>(name: &'a str, mut ty: &velme_sema::hir::Type) -> (&'a str, Option<usize>) {
    use velme_sema::hir::Type;
    while let Type::List(item) = ty {
        ty = item;
    }
    (name, if let Type::Record(id) = ty { Some(id.0) } else { None })
}

#[derive(Serialize)]
struct Layout<'a> {
    available: usize,
    params: Vec<Vec<(&'a str, Option<usize>)>>,
    records: Vec<Vec<(&'a str, Option<usize>)>>,
}

/// One immutable program per binding-owned Worker (D-337).
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
#[derive(Default)]
pub struct Pure {
    handle: Option<Handle>,
    path: String,
    source: String,
    retired: bool,
    clock: Arc<ProbeClock>,
}

const MALFORMED: &[u8] = br#"{"ok":false,"failure":{"kind":"refused","reason":"malformed_frame"}}"#;
const RESOURCE: &[u8] = br#"{"ok":false,"failure":{"kind":"limit","reason":"resource_limit"}}"#;
const DISPOSED: &[u8] = br#"{"ok":false,"failure":{"kind":"refused","reason":"disposed"}}"#;
const OK: &[u8] = br#"{"ok":true,"value":null}"#;

struct Reply(Vec<u8>, usize);
impl Write for Reply {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.1 - self.0.len() {
            return Err(io::Error::other("message limit"));
        }
        let end = self.0.len() + bytes.len();
        if end > self.0.capacity() {
            let target = end.next_power_of_two().min(self.1);
            self.0
                .try_reserve_exact(target - self.0.len())
                .map_err(io::Error::other)?;
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(cap: usize, value: impl Serialize) -> Vec<u8> {
    let mut reply = Reply(Vec::new(), cap);
    match serde_json::to_writer(&mut reply, &value) {
        Ok(()) => reply.0,
        Err(_) => RESOURCE.to_vec(),
    }
}

#[derive(Serialize)]
struct Outcome<'a> {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<Problem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace: Option<velme_runtime_core::trace::Trace<'a>>,
}

#[derive(Serialize)]
struct Problem {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<JsonDiagnostic>,
}

fn failed(failure: Failure, path: &str, source: &str, trace: bool, cap: usize) -> Vec<u8> {
    let kind = match failure.kind {
        Kind::Refused => "refused",
        Kind::Limit => "limit",
        Kind::RuntimeError => "runtime_error",
        Kind::StaleBinding => "stale_binding",
    };
    let reason = failure.reason.map(|reason| match reason {
        HostReason::Busy => "busy",
        HostReason::Cancelled => "cancelled",
        HostReason::Disposed => "disposed",
        HostReason::Deadline => "deadline",
        HostReason::ResourceLimit => "resource_limit",
        HostReason::MalformedFrame => "malformed_frame",
        HostReason::UnsupportedType => "unsupported_type",
    });
    // A rejected oversized source has no diagnostics and needs no line index.
    let lines = LineIndex::new(if failure.diagnostics.is_empty() { "" } else { source });
    let diagnostics = failure
        .diagnostics
        .iter()
        .map(|d| JsonDiagnostic::new(d, path, &lines))
        .collect();
    encode(
        cap,
        Outcome {
            ok: false,
            value: None,
            failure: Some(Problem {
                kind,
                reason,
                diagnostics,
            }),
            trace: failure
                .execution
                .as_ref()
                .filter(|run| trace || run.trace().stopped_by().is_some())
                .map(embed::Execution::trace),
        },
    )
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Pure {
    /// Create an empty instance for an atomic load (D-335).
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new() -> Self {
        Self::default()
    }

    /// Policy, path, source, optional config, lock, then fingerprint/bytes pairs.
    pub fn load(&mut self, frame: &[u8]) -> Vec<u8> {
        if self.retired {
            return DISPOSED.to_vec();
        }
        if self.handle.is_some() {
            return MALFORMED.to_vec();
        }
        if frame.len() > MAX_MESSAGE_BYTES {
            return RESOURCE.to_vec();
        }
        self.open(frame).unwrap_or_else(|| MALFORMED.to_vec())
    }

    /// Invoke with canonical bytes, a size finding, or the parity clock.
    pub fn call(&self, slot: usize, input: &[u8], limits: &[u8], trace: bool, mode: u8) -> Vec<u8> {
        let Some(handle) = &self.handle else {
            return DISPOSED.to_vec();
        };
        let Ok(mut budget) = handle.transport() else {
            return DISPOSED.to_vec();
        };
        let Ok(text) = std::str::from_utf8(limits) else {
            return MALFORMED.to_vec();
        };
        if budget.reserve(limits.len().saturating_add(input.len()), text).is_err() {
            return RESOURCE.to_vec();
        }
        let Ok(limits) = serde_json::from_str::<Limits>(text) else {
            return MALFORMED.to_vec();
        };
        let frame = match mode {
            0 => CallInput::Canonical(input),

            2 => CallInput::OversizedList,
            3 => CallInput::OversizedInput,
            4 if trace => {
                self.clock.0.store(1, Ordering::Relaxed);
                CallInput::Canonical(input)
            }
            _ => return MALFORMED.to_vec(),
        };
        // Reserve both the encoded envelope and its JS copy. The fixed
        // working reservation already sets aside a terminal error.
        let cap = budget.message.min(budget.available / 2);
        match handle.invoke(slot, frame, &pairs(&limits)) {
            Ok(done) => encode(
                cap,
                Outcome {
                    ok: true,
                    value: Some(&done.value),
                    failure: None,
                    trace: trace.then(|| done.execution.trace()),
                },
            ),
            Err(failure) => failed(failure, &self.path, &self.source, trace, cap),
        }
    }

    /// Retire the instance even if it has no program yet (D-337).
    pub fn dispose(&mut self) -> Vec<u8> {
        if let Some(handle) = self.handle.take() {
            handle.dispose();
        }
        self.source = String::new();
        self.path = String::new();
        self.retired = true;
        OK.to_vec()
    }
}

impl Pure {
    fn open(&mut self, mut frame: &[u8]) -> Option<Vec<u8>> {
        fn section<'a>(frame: &mut &'a [u8]) -> Option<&'a [u8]> {
            crate::fence::section(frame).ok()
        }
        let size = frame.len();
        let metadata = std::str::from_utf8(section(&mut frame)?).ok()?;
        let mut system = Transport::load(&[]).ok()?;
        if system.reserve(size, metadata).is_err() {
            return Some(RESOURCE.to_vec());
        }
        // Skip root and event collections until the caller's lower ceilings
        // have also been charged. Settings themselves fit the system reserve.
        let settings: Settings = serde_json::from_str(metadata).ok()?;
        let limits = pairs(&settings.limits);
        let mut budget = match Transport::load(&limits) {
            Ok(budget) => budget,
            Err(error) => return Some(failed(error, "", "", false, MAX_MESSAGE_BYTES)),
        };
        if budget.reserve(size, metadata).is_err() {
            return Some(RESOURCE.to_vec());
        }
        let policy: Policy<'_> = serde_json::from_str(metadata).ok()?;
        let path = std::str::from_utf8(section(&mut frame)?).ok()?;
        let source = section(&mut frame)?;
        let config = if policy.config {
            Some(section(&mut frame)?)
        } else {
            None
        };
        let lock = section(&mut frame)?;
        let mut artifacts = Vec::new();
        while !frame.is_empty() {
            let id = std::str::from_utf8(section(&mut frame)?).ok()?.parse().ok()?;
            let Some(remaining) = budget.available.checked_sub(96) else {
                return Some(RESOURCE.to_vec());
            };
            budget.available = remaining;
            artifacts.push((id, section(&mut frame)?));
        }
        let snapshot = embed::Snapshot {
            path,
            source,
            config,
            lock,
            artifacts: &artifacts,
        };
        let roots = policy.roots.iter().map(|name| name.0.as_ref()).collect::<Vec<_>>();
        let events = policy
            .events
            .iter()
            .map(|(kind, goal, state, payload)| embed::Event {
                kind: &kind.0,
                goal: &goal.0,
                state: &state.0,
                payload: payload.as_ref().map(|name| name.0.as_ref()),
            })
            .collect::<Vec<_>>();
        // The binding supervises this instance from outside its terminable Worker.
        let result = embed::load_with_clock(snapshot, &roots, &events, &limits, self.clock.clone());
        let text = std::str::from_utf8(source).unwrap_or_default();
        match result {
            Ok(handle) => {
                let program = handle.program().ok()?;
                let available = handle.transport().ok()?.available;
                let layout = Layout {
                    available,
                    params: roots
                        .iter()
                        .map(|name| {
                            let goal = program.goals.iter().find(|goal| goal.name == *name)?;
                            Some(goal.params.iter().map(|p| field(&p.name, &p.ty)).collect())
                        })
                        .collect::<Option<_>>()?,
                    records: program
                        .types
                        .iter()
                        .map(|record| record.fields.iter().map(|f| field(&f.name, &f.ty)).collect())
                        .collect(),
                };
                #[derive(Serialize)]
                struct Loaded<'a> {
                    ok: bool,
                    value: Layout<'a>,
                }
                let reply = encode(
                    budget.message.min(available / 2),
                    Loaded {
                        ok: true,
                        value: layout,
                    },
                );
                if reply == RESOURCE {
                    return Some(reply);
                }
                self.path = path.to_owned();
                self.source = text.to_owned();
                self.handle = Some(handle);
                Some(reply)
            }
            Err(failure) => Some(failed(
                failure,
                path,
                text,
                false,
                budget.message.min(budget.available / 2),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn p9c2_r1_policy_slot_exhaustion() {
        let mut policy = String::from(r#"{"roots":["#);
        policy.push_str(&r#""","#.repeat(8_388_608));
        policy.push_str(r#"""],"events":[],"config":false,"limits":[]}"#);
        let mut frame = (policy.len() as u32).to_le_bytes().to_vec();
        frame.extend_from_slice(policy.as_bytes());
        assert_eq!(Pure::new().load(&frame), RESOURCE);
    }

    #[test]
    fn p9c2_r1_reduced_storage_precedes_root_decoding() {
        // The malformed final root would fail deserialization if reached.
        let policy = format!(
            r#"{{"roots":[{}false],"events":[],"config":false,"limits":[["live_bytes","5000000"]]}}"#,
            r#""","#.repeat(10_000)
        );
        let mut frame = (policy.len() as u32).to_le_bytes().to_vec();
        frame.extend_from_slice(policy.as_bytes());
        assert_eq!(Pure::new().load(&frame), RESOURCE);
    }

    #[test]
    fn ac_emb_03_native_embedding_corpus() {
        let fixture: Value = serde_json::from_str(include_str!("../../../tests/browser/embed.json")).unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        let mut results = std::collections::BTreeMap::new();
        for case in cases {
            let mut frame = Vec::new();
            let mut push = |text: &str| {
                frame.extend_from_slice(&(text.len() as u32).to_le_bytes());
                frame.extend_from_slice(text.as_bytes());
            };
            let limits = case.get("loadLimits").unwrap_or(&fixture["limits"]);
            push(&json!({"roots":case["roots"], "events":[], "limits":limits, "config":false}).to_string());
            for key in ["path", "source", "lock"] {
                push(fixture[key].as_str().unwrap());
            }
            for (i, pair) in fixture["artifacts"].as_array().unwrap().iter().enumerate() {
                if case["omit"].as_u64() != Some(i as u64) {
                    push(pair[0].as_str().unwrap());
                    push(pair[1].as_str().unwrap());
                }
            }
            let mut pure = Pure::new();
            assert_eq!(pure.load(&frame[..frame.len() - 1]), MALFORMED);
            let mut output = pure.load(&frame);
            if serde_json::from_slice::<Value>(&output).unwrap()["ok"] == true {
                output = pure.call(
                    0,
                    case["input"].as_str().unwrap().as_bytes(),
                    case["limits"].to_string().as_bytes(),
                    true,
                    if case["name"] == "watchdog" { 4 } else { 0 },
                );
            }
            assert!(
                results
                    .insert(case["name"].as_str().unwrap(), String::from_utf8(output).unwrap())
                    .is_none()
            );
            assert_eq!(pure.dispose(), OK);
            assert_eq!(pure.dispose(), OK);
            assert_eq!(pure.call(0, b"{}", b"[]", false, 0), DISPOSED);
            assert_eq!(pure.load(&frame), DISPOSED);
        }
        let expected: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../../tests/browser/embed-native.json")).unwrap();
        assert_eq!(results.len(), expected.len());
        for (name, result) in results {
            assert_eq!(project(&result), project(&expected[name]), "{name}");
        }
    }

    // AC-RUN-67. serde_json's arbitrary_precision preserves user number tokens.
    fn project(text: &str) -> Value {
        fn invocation(run: &mut Value) {
            let object = run.as_object_mut().unwrap();
            for key in ["start_us", "end_us", "duration_us"] {
                object.remove(key);
            }
            for call in object["calls"].as_array_mut().unwrap() {
                if let Some(child) = call.get_mut("run") {
                    invocation(child);
                }
            }
        }
        let mut result: Value = serde_json::from_str(text).unwrap();
        if let Some(trace) = result.get_mut("trace") {
            trace.as_object_mut().unwrap().remove("stopped_by");
            invocation(&mut trace["goal"]);
        }
        result
    }
}
