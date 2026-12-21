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
    while let Type::List(item) | Type::Optional(item) | Type::Domain(_, item) = ty {
        ty = item;
    }
    (name, if let Type::Record(id) = ty { Some(id.0) } else { None })
}

#[derive(Serialize)]
struct Layout<'a> {
    available: usize,
    terminal: usize,
    params: Vec<Vec<(&'a str, Option<usize>)>>,
    records: Vec<Vec<(&'a str, Option<usize>)>>,
}

/// One immutable program per binding-owned Worker (D-337).
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
#[derive(Default)]
pub struct Pure {
    handle: Option<Handle>,
    terminal: usize,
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

fn compact(cap: usize, trust: impl Serialize) -> Vec<u8> {
    encode(
        cap,
        Outcome {
            trust,
            ok: false,
            value: None,
            failure: Some(Problem {
                identities: None,
                kind: "limit",
                reason: Some("resource_limit"),
                diagnostics: Vec::new(),
            }),
            trace: None,
        },
    )
}

fn outcome(cap: usize, result: Outcome<'_, impl Serialize>) -> Vec<u8> {
    let reply = encode(cap, &result);
    if reply == RESOURCE {
        compact(cap, result.trust)
    } else {
        reply
    }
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
    outcome(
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
        budget.available -= self.terminal * 7;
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
        // The compact outcome fits even when the request consumed the remaining room.
        let cap = budget.message.min(budget.available / 2).max(self.terminal);
        match handle.invoke(slot, frame, &pairs(&limits)) {
            Ok(done) => outcome(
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
        let Ok(mut budget) = Transport::envelope(&limits) else {
            return Some(RESOURCE.to_vec());
        };
        let Ok(minimum) = budget.select(roots, size) else {
            return Some(compact(budget.message, embed::FailureTrust::Load(1)));
        };
        let exhausted = || Some(compact(minimum, embed::FailureTrust::Load(roots)));
        if budget.reserve(size, metadata).is_err() {
            return exhausted();
        }
        let reject = |mut error: Failure, budget: Transport| {
            error.trust = embed::FailureTrust::Load(roots);
            Some(failed(
                error,
                "",
                "",
                false,
                budget.message.min(budget.available / 2).max(minimum),
            ))
        };
        if let Err(error) = Transport::load(&limits) {
            return reject(error, budget);
        }
        let meta: Metadata = serde_json::from_str(metadata).ok()?;
        let raw = section(&mut frame)?;
        if budget.reserve(0, std::str::from_utf8(raw).ok()?).is_err() {
            return exhausted();
        }
        let policy = match Policy::parse(raw) {
            Ok(policy) if policy.roots().len() == roots => policy,
            Ok(_) => return None,
            Err(error) => return reject(error, budget),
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
                return exhausted();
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
                // Call reductions can only shorten the integer ceilings in admitted trust.
                let room = handle.transport().ok()?.available;
                let cap = budget.message.min(room / 7);
                let mut terminal = 0;
                for trust in &handle.trust {
                    let reply = compact(cap, trust);
                    if reply == RESOURCE {
                        return exhausted();
                    }
                    terminal = terminal.max(reply.len());
                }
                let available = room - terminal * 7;
                let layout = Layout {
                    available,
                    terminal,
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
                    return exhausted();
                }
                self.terminal = terminal;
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
                budget.message.min(budget.available / 2).max(minimum),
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
        // P9 gate B3: the resource reply now carries the established load trust (one unavailable observation).
        assert_eq!(Pure::new().load(&frame), unavailable_reply(1));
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
        // P9 gate B3: the resource reply now carries the established load trust (one unavailable observation).
        assert_eq!(Pure::new().load(&frame), unavailable_reply(1));
    }

    fn unavailable_reply(count: usize) -> Vec<u8> {
        let trust = vec![velme_runtime_core::trust::Trust::default(); count];
        format!(
            r#"{{"trust":{},"ok":false,"failure":{{"kind":"limit","reason":"resource_limit"}}}}"#,
            serde_json::to_string(&trust).unwrap()
        )
        .into_bytes()
    }

    fn push_section(frame: &mut Vec<u8>, text: &str) {
        frame.extend_from_slice(&(text.len() as u32).to_le_bytes());
        frame.extend_from_slice(text.as_bytes());
    }

    #[test]
    fn p9_gate_b2_policy_error_at_evidence_boundary() {
        let roots = vec!["A"; 1000];
        let minimum = unavailable_reply(roots.len()).len();
        assert_eq!(minimum, 126_075);
        for cap in [65536, minimum - 1, minimum, minimum + 1, minimum + 3] {
            for policy in [json!({"roots": roots}), json!({"roots": roots, "extra": true})] {
                let mut frame = Vec::new();
                let meta = json!({"config":false,"root_count":"1000","limits":[["message_bytes", cap.to_string()]]});
                push_section(&mut frame, &meta.to_string());
                push_section(&mut frame, &policy.to_string());
                assert!(frame.len() < cap);
                let reply = Pure::new().load(&frame);
                assert!(reply.len() <= cap);
                let n = if cap < minimum { 1 } else { roots.len() };
                if cap < minimum + 3 {
                    assert_eq!(reply, unavailable_reply(n));
                } else {
                    let result: Value = serde_json::from_slice(&reply).unwrap();
                    assert_eq!(result["failure"]["reason"], "malformed_frame");
                    assert_eq!(
                        result["trust"],
                        json!(vec![velme_runtime_core::trust::Trust::default(); n])
                    );
                }
            }
        }
    }

    #[test]
    fn p9_gate_b3_escaped_echo_and_domain_keep_call_evidence() {
        for (fixture, domain) in [
            (include_str!("../../../tests/browser/embed.json"), false),
            (include_str!("../../../tests/browser/embed-domain.json"), true),
        ] {
            let data: Value = serde_json::from_str(fixture).unwrap();
            let mut frame = Vec::new();
            push_section(&mut frame, r#"{"roots":["Echo"]}"#);
            for key in ["path", "source", "lock"] {
                push_section(&mut frame, data[key].as_str().unwrap());
            }
            for pair in data["artifacts"].as_array().unwrap() {
                let body = pair[1].as_str().unwrap();
                if serde_json::from_str::<Value>(body).unwrap()["manifest"]["goal"] == "Echo" {
                    push_section(&mut frame, pair[0].as_str().unwrap());
                    push_section(&mut frame, body);
                }
            }
            let load = |cap: &str| {
                let mut request = Vec::new();
                let meta = json!({"config":false,"limits":[["message_bytes",cap]]});
                push_section(&mut request, &meta.to_string());
                request.extend_from_slice(&frame);
                let mut pure = Pure::new();
                let loaded: Value = serde_json::from_slice(&pure.load(&request)).unwrap();
                assert_eq!(loaded["ok"], true, "{loaded}");
                (pure, loaded)
            };
            let (pure, loaded) = load("16384");
            let mut expected = loaded["trust"][0].clone();
            assert_eq!(expected["compiler_version"], "0.5.0-alpha.1");
            assert_eq!(expected["examples_rerun"], false);
            assert_eq!(expected["validation_cached"], false);
            assert_eq!(expected["effects"], json!([]));
            assert_eq!(expected["grants"], json!([]));
            assert_eq!(expected["effective_limits"]["message_bytes"], 16384);
            expected["effective_limits"]["max_run_fuel"] = json!(200000);
            let (input, small) = if domain {
                let row = r#"{"low":1,"high":4,"a":19,"b":20,"c":"Z","d":"A","spare":["TEXT"]}"#
                    .replace("TEXT", &r#"\""#.repeat(5000));
                let text = format!(r#"{{"orders":[{row}{}]}}"#, ",null".repeat(449));
                (text, r#"{"orders":[]}"#)
            } else {
                let item = json!({"amount":1,"day":"2024-02-29"});
                (
                    json!({"order":{"items":vec![item;450]}}).to_string(),
                    r#"{"order":{"items":[]}}"#,
                )
            };
            let limits = br#"[["max_run_fuel","200000"]]"#;
            // The value itself succeeds. Only escaping the result into its envelope exceeds the cap.
            let (wide, _) = load("65536");
            let full = wide.call(0, input.as_bytes(), limits, false, 0);
            let success: Value = serde_json::from_slice(&full).unwrap();
            assert_eq!(success["ok"], true);
            assert!(success["value"].as_str().unwrap().len() < 16384 && full.len() > 16384);
            let run = |text: &str| {
                assert!(text.len() < 16384);
                let bytes = pure.call(0, text.as_bytes(), limits, false, 0);
                assert!(bytes.len() <= 16384);
                serde_json::from_slice::<Value>(&bytes).unwrap()
            };
            let result = run(&input);
            assert_eq!(result["failure"]["reason"], "resource_limit", "{result}");
            assert_eq!(result["trust"], expected);
            assert_eq!(run(small)["ok"], true);
        }
    }

    #[test]
    fn ac_emb_03_native_embedding_corpus() {
        corpus();
    }

    #[test]
    fn ac_emb_11_membership_order_and_diagnostics() {
        let replies = corpus();
        // P9e2 review 5: declaration order wins before later fields and rows.
        let competing = &replies["domain-competing"];
        let first = &competing["failure"]["diagnostics"][0];
        assert_eq!(first["code"], "VL0902");
        assert_eq!(
            first["message"],
            "Input `orders[1].a` is outside `A`: it must be at least 18."
        );
        let calls = competing["trace"]["goal"]["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["goal"], "Echo");
        assert_eq!(calls[0]["outcome"], "skipped");
        assert!(calls[0].get("run").is_none());
        assert_eq!(competing["trace"]["goal"]["fuel"], 63);
        for (case, path) in [
            ("a", "orders[2].a"),
            ("c", "orders[2].c"),
            ("low", "orders[2]"),
            ("high", "orders[2]"),
        ] {
            let reply = &replies[&format!("domain-{case}")];
            let diagnostic = &reply["failure"]["diagnostics"][0];
            assert_eq!(diagnostic["code"], "VL0902");
            assert!(diagnostic["message"].as_str().unwrap().contains(path));
            assert_eq!(reply["trace"]["goal"]["calls"], json!([]));
        }
        assert_eq!(
            replies["domain-high"]["failure"]["diagnostics"][0]["notes"],
            json!(["cause: VL0602"])
        );
        let output = &replies["domain-Shift-bad"];
        assert_eq!(output["failure"]["diagnostics"][0]["code"], "VL0504");
        assert_eq!(output["trace"]["goal"]["checks"], json!([]));
    }

    #[test]
    fn ac_emb_12_entry_body_and_output_limits() {
        let replies = corpus();
        // P9e2 review 6: exhaustion precedes a predicate value error.
        for (fuel, code) in [(56, "VL0601"), (57, "VL0902")] {
            let reply = &replies[&format!("domain-reject{fuel}")];
            assert_eq!(reply["trace"]["goal"]["fuel"], fuel);
            assert_eq!(reply["failure"]["diagnostics"][0]["code"], code);
        }
        assert_eq!(
            replies["domain-reject57"]["failure"]["diagnostics"][0]["notes"],
            json!(["cause: VL0602"])
        );
        // Say spends 8/4/8 fuel and 24 bytes at each stage. Relay calls
        // Append with plain Text, isolating child body and output costs.
        for (goal, key, stops, pass, code) in [
            ("Say", "fuel", &[7, 8, 11, 12, 19][..], 20, "VL0601"),
            ("Say", "memory", &[23, 24, 47, 48, 71], 72, "VL0604"),
            ("Relay", "fuel", &[1, 3, 4, 11], 12, "VL0601"),
            ("Relay", "memory", &[23, 24, 47], 48, "VL0604"),
        ] {
            let reply = |n| &replies[&format!("domain-{goal}max_{key}{n}")];
            for &n in stops {
                assert_eq!(reply(n)["failure"]["kind"], "limit");
                assert_eq!(reply(n)["failure"]["diagnostics"][0]["code"], code);
            }
            assert_eq!(reply(pass)["ok"], true);
        }
    }

    #[test]
    fn ac_emb_13_direct_and_child_membership_charges() {
        let replies = corpus();
        // P9e2 review 4: a required list saves one parent debit before Echo.
        for (fuel, outcome) in [(85, "failed"), (86, "ok")] {
            let reply = &replies[&format!("domain-child{fuel}")];
            let parent = &reply["trace"]["goal"];
            let child = &parent["calls"][0]["run"];
            assert_eq!(parent["fuel"], fuel);
            assert_eq!(child["goal"], "Echo");
            assert_eq!(child["fuel"], fuel);
            assert_eq!(child["memory"], 0);
            assert_eq!(child["outcome"], outcome);
            assert_eq!(reply["ok"], fuel == 86);
        }
        assert_eq!(replies["domain-child85"]["failure"]["diagnostics"][0]["code"], "VL0601");
        for (suffix, entry) in [("", 85), ("-absent", 21), ("-null", 1)] {
            let direct = &replies[&format!("domain-Echo{suffix}")]["trace"]["goal"];
            let parent = &replies[&format!("domain-Parent{suffix}")]["trace"]["goal"];
            assert_eq!(direct["fuel"], 2 * entry + 1);
            assert_eq!(parent["calls"][0]["run"]["fuel"], entry + 1);
            assert_eq!(parent["fuel"], 2 * entry + 2);
        }
        for (goal, cost) in [("Echo", 171), ("Parent", 172)] {
            let reply = |n| &replies[&format!("domain-{goal}max_fuel{n}")];
            assert_eq!(reply(cost)["ok"], true);
            assert_eq!(reply(cost - 1)["failure"]["diagnostics"][0]["code"], "VL0601");
        }
    }

    fn corpus() -> &'static std::collections::BTreeMap<String, Value> {
        static RESULTS: std::sync::OnceLock<std::collections::BTreeMap<String, Value>> = std::sync::OnceLock::new();
        RESULTS.get_or_init(run_corpus)
    }

    #[test]
    fn p9e2_rr2_native_domain_fixture_parity() {
        let replies = corpus();
        let expected: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../../tests/browser/embed-domain-native.json")).unwrap();
        let data: Value = serde_json::from_str(include_str!("../../../tests/browser/embed-domain.json")).unwrap();
        let cases = data["cases"].as_array().unwrap();
        assert_eq!(expected.len(), cases.len() * 2);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            for key in [name.to_owned(), format!("{name}-load")] {
                assert_eq!(project(&expected[&key]), replies[&key], "{key}");
            }
        }
    }

    fn compare_native(data: &Value, case: &Value, reply: &Value) {
        use crate::{ArtifactBytes, Files, HandlePurpose, Options, Project, SerialWaveExecutor, Update, ZeroClock};
        use std::sync::Arc;
        let artifacts: Vec<_> = data["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pair| {
                let bytes = pair[1].as_str().unwrap().as_bytes();
                let id = velme_ir::Fingerprint::of_bytes(bytes);
                assert_eq!(pair[0], id.to_string());
                ArtifactBytes { id, bytes }
            })
            .collect();
        let path = data["path"].as_str().unwrap();
        let source = data["source"].as_str().unwrap();
        let project = Project {
            path: path.as_bytes(),
            source: source.as_bytes(),
            config: None,
            lock: Some(data["lock"].as_str().unwrap().as_bytes()),
            artifacts: &artifacts,
        };
        let name = &case["name"];
        let (_, Update::Replace(mut loaded)) = crate::load(
            project,
            case["roots"][0].as_str().unwrap(),
            HandlePurpose::Run,
            &Files::default(),
            Default::default(),
            0,
        )
        .unwrap() else {
            panic!("{name}")
        };
        // Apply the case caps after checking the original locked contracts.
        for limit in case["limits"].as_array().unwrap() {
            let cap = limit[1].as_str().unwrap().parse::<u64>().unwrap();
            for goal in &mut loaded.program.goals {
                let bound = match limit[0].as_str().unwrap() {
                    "max_fuel" => &mut goal.budget.max_fuel,
                    "max_memory" => &mut goal.budget.max_memory,
                    key => panic!("{key}"),
                };
                *bound = cap.min(*bound);
            }
        }
        let inputs = crate::decode_inputs(&loaded.program, loaded.goal, case["input"].as_str(), &[]).unwrap();
        let mut options = Options::new(Arc::new(ZeroClock), Arc::new(ZeroClock), Arc::new(ZeroClock));
        options.limits.0 = 200_000;
        let run = crate::sched::run_goal(
            &Arc::new(SerialWaveExecutor),
            &loaded.program,
            loaded.goal,
            source,
            &loaded.registry,
            inputs,
            options,
        );
        let native = project_trace(run.trace(path).to_json());
        assert_eq!(native["goal"], reply["trace"]["goal"], "{name}");
        assert_eq!(reply["ok"], run.outcome.is_ok(), "{name}");
        if let Err(failed) = run.outcome {
            let lines = LineIndex::new(source);
            let diagnostics: Vec<_> = failed
                .diagnostics()
                .iter()
                .map(|d| JsonDiagnostic::new(d, path, &lines))
                .collect();
            assert_eq!(json!(diagnostics), reply["failure"]["diagnostics"], "{name}");
        }
    }

    fn run_corpus() -> std::collections::BTreeMap<String, Value> {
        let fixture: Value = serde_json::from_str(include_str!("../../../tests/browser/embed.json")).unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        let mut results = std::collections::BTreeMap::new();
        let domains: Value = serde_json::from_str(include_str!("../../../tests/browser/embed-domain.json")).unwrap();
        assert!(!domains["cases"].as_array().unwrap().is_empty());
        for (case, data) in cases
            .iter()
            .map(|c| (c, &fixture))
            .chain(domains["cases"].as_array().unwrap().iter().map(|c| (c, &domains)))
        {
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
                push(data[key].as_str().unwrap());
            }
            for (i, pair) in data["artifacts"].as_array().unwrap().iter().enumerate() {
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
        let mut expected: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../../tests/browser/embed-native.json")).unwrap();
        expected.extend(
            serde_json::from_str::<std::collections::BTreeMap<String, String>>(include_str!(
                "../../../tests/browser/embed-domain-native.json"
            ))
            .unwrap(),
        );
        assert_eq!(results.len(), expected.len());
        let replies: std::collections::BTreeMap<_, _> = results
            .into_iter()
            .map(|(name, result)| {
                let actual = project(&result);
                assert_eq!(actual, project(&expected[&name]), "{name}");
                (name, actual)
            })
            .collect();
        for case in domains["cases"].as_array().unwrap() {
            compare_native(&domains, case, &replies[case["name"].as_str().unwrap()]);
        }
        replies
    }

    // AC-RUN-67. serde_json's arbitrary_precision preserves user number tokens.
    fn project(text: &str) -> Value {
        let mut result: Value = serde_json::from_str(text).unwrap();
        if let Some(trace) = result.get_mut("trace") {
            *trace = project_trace(trace.take());
        }
        result
    }

    fn project_trace(mut trace: Value) -> Value {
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
        trace.as_object_mut().unwrap().remove("stopped_by");
        invocation(&mut trace["goal"]);
        trace
    }
}
