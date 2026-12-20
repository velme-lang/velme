//! Private buffer transport for the pure interpreter (RFC 0009 §§1, 5, 7).
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;
use velme_runtime_core::embed::bindings::{self, Binding, Policy};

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
    // Captured by the host before transport, without decoding the policy under invalid limits.
    root_count: Option<String>,
    limits: Limits,
}

#[derive(Deserialize)]
struct Expected {
    body: String,
    digest: String,
    slots: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct Metadata {
    config: bool,
    expected: Option<Expected>,
}

// Field order is all the binding needs. Refer to each record by index so
// repeated nested types never expand into a tree in the load reply.
fn field<'a>(name: &'a str, mut ty: &velme_sema::hir::Type) -> (&'a str, Option<usize>) {
    use velme_sema::hir::Type;
    while let Type::List(item) | Type::Optional(item) = ty {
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
struct Outcome<'a, T> {
    trust: T,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    identities: Option<Digests>,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<JsonDiagnostic>,
}

#[derive(Serialize)]
struct Digests {
    expected: String,
    actual: String,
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
            trust: failure.trust,
            ok: false,
            value: None,
            failure: Some(Problem {
                identities: failure.identities.map(|ids| Digests {
                    expected: ids.expected,
                    actual: ids.actual,
                }),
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

    /// Metadata, policy, path, source, optional config, lock, then fingerprint/bytes pairs.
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
                    trust: done.trust,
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
        let roots = match settings.root_count {
            Some(count) => count.parse::<usize>().ok().filter(|n| (1..=size).contains(n))?,
            None => 1,
        };
        let limits = pairs(&settings.limits);
        let mut budget = match Transport::load(&limits) {
            Ok(budget) => budget,
            Err(mut error) => {
                error.trust = embed::FailureTrust::Load(roots);
                return Some(failed(error, "", "", false, MAX_MESSAGE_BYTES));
            }
        };
        if budget.reserve(size, metadata).is_err() {
            return Some(RESOURCE.to_vec());
        }
        let meta: Metadata = serde_json::from_str(metadata).ok()?;
        let raw = section(&mut frame)?;
        if budget.reserve(0, std::str::from_utf8(raw).ok()?).is_err() {
            return Some(RESOURCE.to_vec());
        }
        let policy = match Policy::parse(raw) {
            Ok(policy) => policy,
            Err(mut error) => {
                error.trust = embed::FailureTrust::Load(roots);
                return Some(failed(error, "", "", false, MAX_MESSAGE_BYTES));
            }
        };
        let expected = if let Some(Expected { body, digest, slots }) = meta.expected {
            let mut bytes = u32::try_from(body.len()).ok()?.to_le_bytes().to_vec();
            bytes.extend_from_slice(body.as_bytes());
            Some(Binding {
                bytes,
                digest,
                slots: slots
                    .into_iter()
                    .map(|(i, name)| Some((i.parse().ok()?, name)))
                    .collect::<Option<_>>()?,
            })
        } else {
            None
        };
        let path = std::str::from_utf8(section(&mut frame)?).ok()?;
        let source = section(&mut frame)?;
        let config = if meta.config { Some(section(&mut frame)?) } else { None };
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
        let roots = policy.roots();
        let result =
            bindings::load(snapshot, &policy, expected.as_ref(), &limits, self.clock.clone()).map(|(handle, _)| handle);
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
                    trust: &'a [velme_runtime_core::trust::Trust],
                    ok: bool,
                    value: Layout<'a>,
                }
                let reply = encode(
                    budget.message.min(available / 2),
                    Loaded {
                        trust: &handle.trust,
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
        policy.push_str(r#"""],"events":[]}"#);
        let meta = br#"{"config":false,"limits":[]}"#;
        let mut frame = (meta.len() as u32).to_le_bytes().to_vec();
        frame.extend_from_slice(meta);
        frame.extend_from_slice(&(policy.len() as u32).to_le_bytes());
        frame.extend_from_slice(policy.as_bytes());
        assert_eq!(Pure::new().load(&frame), RESOURCE);
    }

    #[test]
    fn p9c2_r1_reduced_storage_precedes_root_decoding() {
        // The malformed final root would fail deserialization if reached.
        let policy = format!(r#"{{"roots":[{}false],"events":[]}}"#, r#""","#.repeat(10_000));
        let meta = br#"{"config":false,"limits":[["live_bytes","5000000"]]}"#;
        let mut frame = (meta.len() as u32).to_le_bytes().to_vec();
        frame.extend_from_slice(meta);
        frame.extend_from_slice(&(policy.len() as u32).to_le_bytes());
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
            let roots = case["roots"].as_array().unwrap().len();
            push(&json!({"limits":limits,"config":false,"root_count":roots.to_string()}).to_string());
            push(&json!({"roots":case["roots"],"events":[]}).to_string());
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
            // Invalid limits reject before the remaining sections are decoded.
            if case["name"] != "p9d3_r2_f3_invalid_limits" {
                assert_eq!(pure.load(&frame[..frame.len() - 1]), MALFORMED);
            }
            let mut output = pure.load(&frame);
            let admission: Value = serde_json::from_slice(&output).unwrap();
            if case["name"] == "p9d3_r2_f3_invalid_limits" {
                assert_eq!(admission["trust"].as_array().unwrap().len(), roots, "{admission}");
            }
            if admission["ok"] == true {
                // P9d3 R1 F12. Keep admission evidence independently of the call.
                let key = format!("{}-load", case["name"].as_str().unwrap());
                assert!(results.insert(key, admission["trust"].to_string()).is_none());
                // P9d2 review finding 1: native verdicts and locations for the JS codec corpus.
                if case["name"] == "exact" {
                    for raw in fixture["rawFrames"].as_array().unwrap() {
                        let bytes = pure.call(0, raw["input"].as_str().unwrap().as_bytes(), b"[]", false, 0);
                        let reply: Value = serde_json::from_slice(&bytes).unwrap();
                        assert_eq!(reply["ok"], raw["path"].is_null(), "{raw}");
                        let diag = &reply["failure"]["diagnostics"][0];
                        assert_eq!(diag["message"], raw["message"]);
                        assert_eq!(diag["notes"][0], raw["nativeNote"]);
                    }
                }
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
                    .insert(
                        case["name"].as_str().unwrap().to_owned(),
                        String::from_utf8(output).unwrap()
                    )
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
            assert_eq!(project(&result), project(&expected[&name]), "{name}");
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
