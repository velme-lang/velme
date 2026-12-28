//! Locked pure-goal admission and execution (RFC 0009 §§2–5).
#![allow(clippy::expect_used)] // The fixture helpers are test code too.

use serde_json::{Value, json};
use velme_diagnostics::Code;
use velme_ir::{Fingerprint, to_canonical_string};
use velme_runtime_core::embed::{self, Event, Failure, Handle, HostReason, Kind, Snapshot, bindings};
use velme_runtime_core::lock::{Entry, Lock};
use velme_runtime_core::store;
use velme_sema::hir::GoalId;
use velme_test_support::ir_json::{input, literal};
use velme_test_support::{fixture_manifest, program, valid_ir};

const FILE: &str = "test.velme";
const SOURCE: &str = r#"language: velme/0.3
goal Echo(x: Number) -> Number:
    plan: "Echo."
goal A(x: Number) -> Number:
    call:
        result = Echo(x)
    plan: "First."
goal B(x: Number) -> Number:
    call:
        result = Echo(x)
    plan: "Second."
"#;

struct Fixture {
    source: String,
    lock: Lock,
    artifacts: Vec<(Fingerprint, Vec<u8>)>,
}

impl Fixture {
    fn build(source: &str, bodies: &[(&str, Value)]) -> Self {
        let program = program(source);
        let mut lock = Lock::new(program.language_version.clone());
        let mut artifacts = Vec::new();
        for (i, goal) in program.goals.iter().enumerate() {
            let mut ir = velme_check::wired_goal(&program, GoalId(i)).expect("valid fixture");
            if let Some((_, body)) = bodies.iter().find(|(name, _)| *name == goal.name) {
                ir.body = serde_json::from_value(body.clone()).expect("valid fixture");
            }
            let ir = valid_ir(&program, &serde_json::to_string(&ir).expect("valid fixture"));
            let manifest = fixture_manifest(&program, &ir);
            let (artifact, bytes) = store::encode(&manifest, &ir).expect("valid fixture");
            lock.entries.insert(Entry {
                file: FILE.into(),
                name: goal.name.clone(),
                signature: manifest.signature,
                contract_key: manifest.contract_key,
                artifact,
            });
            artifacts.push((artifact, bytes.into_bytes()));
        }
        Self {
            source: source.into(),
            lock,
            artifacts,
        }
    }

    fn echo() -> Self {
        Self::build(SOURCE, &[("Echo", input("x"))])
    }

    fn snapshot<T>(&self, apply: impl FnOnce(Snapshot<'_>) -> T) -> T {
        let artifacts = self
            .artifacts
            .iter()
            .map(|(id, bytes)| (*id, bytes.as_slice()))
            .collect::<Vec<_>>();
        apply(Snapshot {
            path: FILE,
            source: self.source.as_bytes(),
            config: None,
            lock: self.lock.to_text().as_bytes(),
            artifacts: &artifacts,
        })
    }

    fn load(&self, roots: &[&str], limits: &[(&str, &str)]) -> Result<Handle, Failure> {
        self.snapshot(|s| embed::load(s, roots, &[], limits))
    }

    fn reject(&self, roots: &[&str]) -> Failure {
        self.load(roots, &[]).err().expect("load must be atomic")
    }

    fn entry(&self, name: &str) -> Entry {
        self.lock.entries.entry(FILE, name).expect("valid fixture").clone()
    }

    fn change(&mut self, name: &str, edit: impl FnOnce(&mut Value)) {
        let mut entry = self.entry(name);
        let (id, bytes) = self
            .artifacts
            .iter_mut()
            .find(|(id, _)| *id == entry.artifact)
            .expect("valid fixture");
        let mut doc = serde_json::from_slice(bytes).expect("valid fixture");
        edit(&mut doc);
        *bytes = to_canonical_string(&doc).expect("valid fixture").into_bytes();
        *id = Fingerprint::of_bytes(bytes);
        entry.artifact = *id;
        self.lock.entries.insert(entry);
    }
}

fn codes(error: &Failure) -> Vec<Code> {
    error.diagnostics.iter().map(|d| d.code).collect()
}

fn host(error: Failure, reason: HostReason) {
    assert_eq!(error.reason, Some(reason), "{error:?}");
    assert!(error.diagnostics.is_empty() && error.execution.is_none());
}

#[test]
fn ac_emb_01_atomic_pure_closure() {
    let source = r#"language: velme/0.3
goal Echo(x: Number) -> Number:
    plan: "Echo."
goal Time(x: Number) -> Number:
    effects clock
    plan: "Even an unused clock is an effect."
goal Child(x: Number) -> Number:
    effects clock
    call:
        result = Time(x)
    plan: "Forward."
goal Skipped(x: Number) -> Number:
    effects clock
    call:
        when x < 0:
            result = Time(x)
        otherwise:
            result = Echo(x)
    plan: "Conditional."
goal Empty(xs: List<Number>) -> List<Number>:
    effects clock
    call:
        result = for x in xs: Time(x)
    plan: "Loop."
"#;
    let mut f = Fixture::build(
        source,
        &[
            ("Echo", input("x")),
            ("Time", json!({"kind":"effect","op":"now_ms","args":[]})),
        ],
    );
    for name in ["Time", "Child", "Skipped", "Empty"] {
        let failure = f.reject(&["Echo", name]);
        assert_eq!(failure.kind, Kind::Refused);
        assert_eq!(codes(&failure), [Code::EffectNotAllowed], "{failure:?}");
        let d = &failure.diagnostics[0];
        assert!(d.message.contains("clock") && d.span.end > d.span.start);
        let help = d.help.as_ref().unwrap();
        assert!(help.contains("pure") && !help.contains("grant") && !help.contains("allow"));
        assert!(failure.execution.is_none());
    }
    let missing = f.entry("Time").artifact;
    f.artifacts.retain(|(id, _)| *id != missing);
    for name in ["Skipped", "Empty"] {
        assert_eq!(codes(&f.reject(&[name])), [Code::ArtifactUnavailable]);
    }
    let h = f.load(&["Echo"], &[]).unwrap();
    assert_eq!(h.call(0, br#"{"x":123}"#, &[]).unwrap().value, "123");
}

#[test]
fn p9_gate_b2_selection_reserves_ordered_evidence() {
    let fixture = Fixture::echo();
    let roots = vec!["A"; 1000];
    let unavailable = vec![velme_runtime_core::trust::Trust::default(); roots.len()];
    let minimum = json!({
        "trust": unavailable, "ok": false, "failure": {"kind": "limit", "reason": "resource_limit"}
    })
    .to_string()
    .len();
    assert_eq!(minimum, 126_075);
    for cap in [65536, minimum - 1, minimum, minimum + 1] {
        for invalid in [false, true] {
            let text = cap.to_string();
            let mut limits = vec![("message_bytes", text.as_str())];
            if invalid {
                limits.insert(0, ("max_fuel", "0"));
            }
            let failure = fixture.load(&roots, &limits).err().expect("invalid selection");
            let selected = cap >= minimum;
            assert_eq!(
                json!(failure.trust),
                json!(if selected { &unavailable[..] } else { &unavailable[..1] })
            );
            if !selected {
                host(failure, HostReason::ResourceLimit);
            } else if invalid {
                assert_eq!(codes(&failure), [Code::InvalidInput]);
            } else {
                host(failure, HostReason::MalformedFrame);
            }
        }
    }
    let rejected = fixture
        .load(&roots, &[("live_bytes", "4800000")])
        .err()
        .expect("live limit");
    assert_eq!(json!(rejected.trust), json!(&unavailable[..1]));
    host(rejected, HostReason::ResourceLimit);
}

#[test]
fn p9_gate_r7_snapshot_bounds_precede_root_selection() {
    let f = Fixture::echo();
    let roots = ["A", "B"];
    assert_eq!(f.load(&roots, &[]).unwrap().trust.len(), 2);
    let unavailable = json!([velme_runtime_core::trust::Trust::default()]);
    for limits in [
        &[("snapshot_bytes", "128")][..],
        &[("max_fuel", "0"), ("snapshot_bytes", "128")],
        &[("message_bytes", "512")],
        &[("live_bytes", "4200000")],
    ] {
        let failure = f.load(&roots, limits).err().expect("snapshot exceeds budget");
        assert_eq!(json!(failure.trust), unavailable, "{limits:?}");
        host(failure, HostReason::ResourceLimit);
    }
    f.snapshot(|s| {
        let path = "a/".repeat(33);
        let oversized = Snapshot { path: &path, ..s };
        let failure = embed::load(oversized, &roots, &[], &[]).err().unwrap();
        assert_eq!(json!(failure.trust), unavailable);
        host(failure, HostReason::ResourceLimit);
    });
}

#[test]
fn p9d3_r2_f3_invalid_limits_preserve_root_count() {
    let f = Fixture::echo();
    let failure = f.load(&["B", "A"], &[("max_fuel", "0")]).err().expect("zero fuel");
    assert_eq!(codes(&failure), [Code::InvalidInput]);
    assert_eq!(
        json!(failure.trust),
        json!(vec![velme_runtime_core::trust::Trust::default(); 2])
    );
}

#[test]
fn p9d3_r1_f9_f13_ordered_evidence_survives_failure() {
    let mut f = Fixture::echo();
    f.change("A", |doc| doc["manifest"]["compiler_version"] = json!("0.55.1"));
    let h = f.load(&["B", "A"], &[("max_fuel", "100")]).unwrap();
    let refused = f.reject(&["A", "Missing"]);
    assert_eq!(
        serde_json::to_value(&refused.trust).unwrap(),
        json!(vec![velme_runtime_core::trust::Trust::default(); 2])
    );
    let first = &h.trust[0];
    assert_eq!(h.call(0, br#"{"x":1}"#, &[]).unwrap().trust, *first);
    assert_eq!(first.examples_rerun, Some(false));
    assert_eq!(first.validation_cached, Some(false));
    assert_ne!(first.compiler_version.as_deref(), Some("0.55.1"));
    let limits = [("max_fuel", "1")];
    let failure = h.call(1, br#"{"x":1}"#, &limits).unwrap_err();
    let embed::FailureTrust::Call(second) = failure.trust else {
        panic!("expected call evidence")
    };
    assert_eq!(second.compiler_version.as_deref(), Some("0.55.1"));
    assert_eq!(second.effective_limits.unwrap()["max_fuel"], 1);
    assert_eq!(first.effective_limits.as_ref().unwrap()["max_fuel"], 100);
}

#[test]
fn ac_emb_02_order_and_snapshot_isolation() {
    let mut f = Fixture::echo();
    let h = f.load(&["A", "B"], &[]).unwrap();
    f.snapshot(|mut s| {
        s.lock = &[255];
        // p9c1_r1_6: encoding precedes selection, TOML syntax follows it.
        host(
            embed::load(s, &["Gone"], &[], &[]).err().unwrap(),
            HostReason::MalformedFrame,
        );
        s.lock = b"invalid";
        let fail = |roots: &[&str]| embed::load(s, roots, &[], &[]).err().unwrap();
        let unknown = fail(&["A", "Gone", "Later"]);
        assert_eq!(codes(&unknown), [Code::GoalNotFound]);
        assert!(unknown.diagnostics[0].message.contains("Gone"));
        assert_eq!(codes(&fail(&["A"])), [Code::FileError]);
    });
    let missing = f.entry("A").artifact;
    f.artifacts.retain(|(id, _)| *id != missing);
    let mut stale = f.entry("B");
    stale.contract_key = missing;
    f.lock.entries.insert(stale);
    f.lock.entries.remove(FILE, "Echo");
    let error = f.reject(&["A", "B"]);
    assert_eq!(
        codes(&error),
        [Code::ArtifactUnavailable, Code::LockStale, Code::LockStale]
    );
    for (d, name) in error.diagnostics.iter().zip(["A", "Echo", "B"]) {
        assert!(d.message.contains(name), "{d:?}");
        assert!(d.message.contains("velme build") && !d.notes.is_empty());
    }
    assert_eq!(
        codes(&f.reject(&["B", "A"])),
        [Code::LockStale, Code::LockStale, Code::ArtifactUnavailable]
    );
    f.source.clear();
    f.artifacts.clear();
    for slot in 0..2 {
        assert_eq!(
            h.call(slot, br#"{"x":9007199254740993.5}"#, &[]).unwrap().value,
            "9007199254740993.5"
        );
    }
    host(h.call(2, b"{}", &[]).unwrap_err(), HostReason::MalformedFrame);
}

#[test]
fn ac_emb_02_exact_bytes_and_revalidation() {
    let mut f = Fixture::echo();
    f.artifacts[0].1.push(b' ');
    assert_eq!(codes(&f.reject(&["A"])), [Code::ArtifactCorrupt]);
    let mut f = Fixture::echo();
    // Even matching the lock to the altered bytes must not admit noncanonical JSON.
    let mut entry = f.entry("Echo");
    let (id, bytes) = f.artifacts.iter_mut().find(|(id, _)| *id == entry.artifact).unwrap();
    bytes.push(b' ');
    *id = Fingerprint::of_bytes(bytes);
    entry.artifact = *id;
    f.lock.entries.insert(entry);
    assert_eq!(codes(&f.reject(&["A"])), [Code::ArtifactCorrupt]);
    let mut f = Fixture::echo();
    let mut child = f.entry("Echo");
    child.artifact = f.entry("B").artifact;
    f.lock.entries.insert(child);
    assert_eq!(codes(&f.reject(&["A"])), [Code::LockStale]);
    for (key, value) in [
        ("format", json!("wrong")),
        ("goal", json!("B")),
        ("effects", json!(["clock"])),
        ("contract_key", json!(f.entry("B").contract_key)),
        ("signature", json!(Fingerprint::of_bytes(b"wrong"))),
        ("ir_version", json!("99.0")),
        ("builtins_version", json!("99.0")),
        ("kind", json!("unknown")),
    ] {
        let mut f = Fixture::echo();
        f.change("Echo", |d| d["manifest"][key] = value);
        assert_eq!(codes(&f.reject(&["A"])), [Code::LockStale], "{key}");
    }
    let mut f = Fixture::echo();
    f.change("Echo", |doc| doc["ir"]["body"] = input("unknown"));
    assert_eq!(codes(&f.reject(&["A"])), [Code::LockStale]);
}

#[test]
fn ac_emb_02_run_does_not_recheck_examples_or_classify_manifest_kind() {
    let source = SOURCE.replace(
        "    plan: \"Echo.\"",
        "    plan: \"Echo.\"\n    examples:\n        - Echo(1) == 1",
    );
    let mut f = Fixture::build(&source, &[("Echo", literal(2))]);
    f.change("Echo", |doc| {
        let m = &mut doc["manifest"];
        m["kind"] = json!("composite");
        m["compiler_version"] = json!("0.55.1");
        m["model_version"] = json!("other");
    });
    let h = f.load(&["A"], &[]).unwrap();
    assert_eq!(h.call(0, br#"{"x":1}"#, &[]).unwrap().value, "2");
}

#[test]
fn ac_emb_14_closed_policy_and_domains() {
    let source = r#"language: velme/0.4
type State:
    count: Number
type Intent:
    kind: Text
    target: Text
type Step:
    state: State
    intents: List<Intent>
goal Echo(n: State, x: Step) -> Step:
    plan: "Echo."
goal Update(n: State, payload: Step) -> Step:
    call:
        result = Echo(n, payload)
    plan: "Next."
goal Other(n: State, payload: Step) -> Step:
    call:
        result = Echo(n, payload)
    plan: "Next."
goal Maybe(xs: List<Number?>) -> List<Number?>:
    plan: "Optional."
"#;
    let f = Fixture::build(source, &[("Echo", input("x")), ("Maybe", input("xs"))]);
    let event = Event {
        kind: "advance",
        goal: "Update",
        state: "State",
        payload: Some("Step"),
    };
    let constrained = Fixture::build(
        &source.replace("type State:", "type State where value.count >= 0:"),
        &[("Echo", input("x")), ("Maybe", input("xs"))],
    );
    constrained.snapshot(|s| {
        let h = embed::load(s, &["Update"], &[event], &[]).unwrap();
        assert_eq!(h.event_slot("advance").unwrap(), 0);
    });
    f.snapshot(|s| {
        let load = |events: &[Event<'_>]| embed::load(s, &["Update"], events, &[]);
        // p9c1_r1_9: Echo is compatible and reachable, but not selected by Update's policy.
        let child = Event { goal: "Echo", ..event };
        let direct = embed::load(s, &["Echo"], &[child], &[]).unwrap();
        assert_eq!(direct.event_slot("advance").unwrap(), 0);
        let h = load(&[event]).unwrap();
        assert_eq!(h.event_slot("advance").unwrap(), 0);
        host(h.event_slot("other").unwrap_err(), HostReason::MalformedFrame);
        for events in [
            vec![event, event],
            vec![child],
            vec![Event { payload: None, ..event }],
            vec![Event { state: "Text", ..event }],
        ] {
            host(load(&events).err().unwrap(), HostReason::MalformedFrame);
        }
    });
    f.snapshot(|s| {
        let policy = |name: &str| {
            bindings::Policy::parse(
                json!({"roots":["Update","Other"],"events":[["advance",name,"State","Step"]]})
                    .to_string()
                    .as_bytes(),
            )
            .unwrap()
        };
        let (_, old) = bindings::load(s, &policy("Update"), None, &[], embed::native_clock()).unwrap();
        bindings::load(s, &policy("Update"), Some(&old), &[], embed::native_clock()).unwrap();
        for (name, kind) in [("Other", Kind::StaleBinding), ("Echo", Kind::Refused)] {
            assert_eq!(
                bindings::load(s, &policy(name), Some(&old), &[], embed::native_clock())
                    .err()
                    .unwrap()
                    .kind,
                kind
            );
        }
    });
    let maybe = f.load(&["Maybe"], &[]).unwrap();
    assert_eq!(maybe.call(0, br#"{"xs":[1,null]}"#, &[]).unwrap().value, "[1,null]");
    let domain = Fixture::build(
        "language: velme/0.3\ntype Age = Number where value >= 18\ngoal Adult(x: Age) -> Age:\n    plan: \"Echo.\"\n",
        &[("Adult", input("x"))],
    );
    domain.load(&["Adult"], &[]).unwrap();
    host(f.reject(&[]), HostReason::MalformedFrame);
    host(f.reject(&["Update", "Update"]), HostReason::MalformedFrame);
}

#[test]
fn internal_domain_literal_precedes_lock() {
    let source = r#"language: velme/0.3
type Age = Number where value >= 18
goal Adult(age: Age) -> Age:
    plan: "Echo."
    examples:
        - Adult(12) == 20
goal Main() -> Number:
    plan: "One."
"#;
    Fixture::echo().snapshot(|s| {
        let s = Snapshot {
            source: source.as_bytes(),
            lock: b"invalid",
            ..s
        };
        let error = embed::load(s, &["Main"], &[], &[]).err().unwrap();
        assert_eq!(codes(&error), [Code::TypeMismatch], "{error:?}");
    });
}

#[test]
fn canonical_frame_shape_and_exact_values() {
    let source = r#"language: velme/0.4
type Entry:
    z: Number
    a: List<Date>
goal Echo(z: Entry, a: Boolean) -> Entry:
    plan: "Echo."
"#;
    let f = Fixture::build(source, &[("Echo", input("z"))]);
    let h = f.load(&["Echo"], &[]).unwrap();
    let good = r#"{"z":{"z":2.5,"a":["2024-02-29"]},"a":true}"#;
    assert_eq!(
        h.call(0, good.as_bytes(), &[]).unwrap().value,
        r#"{"z":2.5,"a":["2024-02-29"]}"#
    );
    for bad in [
        good.replace("2.5", "2.50"),
        good.replace("2.5", "1e0"),
        good.replace("2.5", "-0"),
        good.replace("2.5", &"9".repeat(32)),
        good.replace("2.5", "79228162514264337593543950336"),
        good.replace("2024", "2023"),
        good.replace("true", "1"),
        good.replace("true", "true,\"a\":true"),
        good.replace("true", "true,\"x\":0"),
        good.replace("2.5", "\"2.5\""),
        "{}".into(),
        r#"{"a":true,"z":{"z":2.5,"a":[]}}"#.into(),
    ] {
        let error = h.call(0, bad.as_bytes(), &[]).unwrap_err();
        assert_eq!(error.diagnostics[0].code, Code::InvalidInput, "{bad}");
    }
    host(h.call(0, &[255], &[]).unwrap_err(), HostReason::MalformedFrame);
}

// The browser gate also exercises Worker timeout, cancellation and late replies.
#[test]
fn ac_emb_04_lowered_instance_and_call_limits_are_closed() {
    let f = Fixture::echo();
    for pair in [
        ("max_fuel", "0"),
        ("max_fuel", "10000001"),
        ("run_ms", "1s"),
        ("frames", "129"),
        ("max_memory", "1.5"),
        ("calls", "1"),
        ("snapshot_bytes", "-1"),
        ("live_bytes", "134217729"),
    ] {
        let failure = f.load(&["A"], &[pair]).err().unwrap();
        assert_eq!(codes(&failure), [Code::InvalidInput]);
    }
    let h = f
        .load(&["A"], &[("max_fuel", "100"), ("max_run_output_bytes", "20")])
        .unwrap();
    for pair in [
        ("max_fuel", "101"),
        ("max_run_output_bytes", "21"),
        ("frames", "1"),
        ("max_run_fuel", "oops"),
    ] {
        let failure = h.call(0, b"{}", &[pair]).unwrap_err();
        assert_eq!(codes(&failure), [Code::InvalidInput]);
    }
    for _ in 0..3 {
        assert_eq!(
            h.call(0, br#"{"x":123}"#, &[("max_run_output_bytes", "6")])
                .unwrap()
                .value,
            "123"
        );
        let error = h
            .call(0, br#"{"x":123}"#, &[("max_run_output_bytes", "5")])
            .unwrap_err();
        assert_eq!(codes(&error), [Code::RunLimitExceeded]);
        assert!(error.diagnostics[0].notes.is_empty());
        let trace = error.execution.unwrap().trace().to_json();
        assert_eq!(trace["stopped"], true);
        assert_eq!(trace["stopped_by"], "max_run_output_bytes");
        for field in ["calls", "checks"] {
            assert_eq!(trace["goal"][field], json!([]));
        }
        assert_eq!(
            h.call(0, br#"{"x":123}"#, &[("max_run_output_bytes", "7")])
                .unwrap()
                .value,
            "123"
        );
    }
    h.dispose();
    h.dispose();
    host(h.call(99, b"", &[]).unwrap_err(), HostReason::Disposed);
}

#[test]
fn snapshot_and_section_bounds() {
    use velme_runtime_core::memory::{ARTIFACT_HEADER_BYTES, PROJECT_HEADER_BYTES};
    let f = Fixture::echo();
    f.snapshot(|s| {
        let bytes = PROJECT_HEADER_BYTES
            + FILE.len()
            + s.source.len()
            + s.lock.len()
            + s.artifacts
                .iter()
                .map(|(_, a)| ARTIFACT_HEADER_BYTES + a.len())
                .sum::<usize>();
        for size in [bytes - 1, bytes, bytes + 1] {
            let loaded = embed::load(s, &["Echo"], &[], &[("snapshot_bytes", &size.to_string())]);
            assert_eq!(loaded.is_ok(), size >= bytes);
        }
        for path in ["../test.velme", "/test.velme", "dir//test.velme", "./test.velme"] {
            host(
                embed::load(Snapshot { path, ..s }, &["Echo"], &[], &[]).err().unwrap(),
                HostReason::MalformedFrame,
            );
        }
        fn load(s: Snapshot<'_>) -> Failure {
            embed::load(s, &["Echo"], &[], &[]).err().unwrap()
        }
        host(load(Snapshot { source: &[255], ..s }), HostReason::MalformedFrame);
        host(
            load(Snapshot {
                lock: &vec![0; 16 * 1024 * 1024 + 1],
                ..s
            }),
            HostReason::ResourceLimit,
        );
        host(
            load(Snapshot {
                source: &vec![0; 256 * 1024 + 1],
                ..s
            }),
            HostReason::ResourceLimit,
        );
        host(
            load(Snapshot {
                config: Some(&vec![0; 64 * 1024 + 1]),
                ..s
            }),
            HostReason::ResourceLimit,
        );
        host(
            load(Snapshot {
                artifacts: &[s.artifacts[0]; 2],
                ..s
            }),
            HostReason::MalformedFrame,
        );
        let big = vec![0; store::MAX_ARTIFACT_BYTES as usize + 1];
        host(
            load(Snapshot {
                artifacts: &[(s.artifacts[0].0, &big)],
                ..s
            }),
            HostReason::ResourceLimit,
        );
        let error = load(Snapshot {
            config: Some(b"[budget]\ncpu = \"1ms\""),
            ..s
        });
        assert_eq!(codes(&error), [Code::LockStale]);
    });
    for pair in [("live_bytes", "1024"), ("frames", "1"), ("message_bytes", "32")] {
        host(f.load(&["A"], &[pair]).err().unwrap(), HostReason::ResourceLimit);
    }
}

#[test]
fn static_and_metered_calls() {
    let f = Fixture::echo();
    f.snapshot(|s| {
        for limit in ["calls=1","depth=1"] {
            let source = format!("{SOURCE}goal Top(x: Number) -> Number:\n    budget {limit}\n    call:\n        result = A(x)\n    plan: \"Top.\"\n");
            let s = Snapshot {source:source.as_bytes(), ..s};
            let error = embed::load(s,&["A"],&[],&[]).err().unwrap();
            assert_eq!(error.diagnostics[0].code,Code::CallLimitExceeded,"{error:?}");
        }
    });
    let source = r#"language: velme/0.3
goal Echo(x: Number) -> Number:
    budget cpu=1ms
    plan: "Echo."
goal Many(xs: List<Number>) -> List<Number>:
    budget calls=3
    call:
        ys = for x in xs: Echo(x)
    plan: "Collect."
"#;
    let f = Fixture::build(
        source,
        &[("Echo", input("x")), ("Many", velme_test_support::ir_json::local("ys"))],
    );
    let h = f.load(&["Many"], &[("max_fuel", "500000")]).unwrap();
    assert_eq!(
        h.call(0, br#"{"xs":[1,2]}"#, &[("max_fuel", "200000")]).unwrap().value,
        "[1,2]"
    );
    let error = h.call(0, br#"{"xs":[1,2,3]}"#, &[]).unwrap_err();
    assert_eq!(codes(&error), [Code::RunLimitExceeded]);
    assert_eq!(error.kind, Kind::Limit);
    let error = h.call(0, br#"{"xs":[1,2]}"#, &[("max_run_fuel", "1")]).unwrap_err();
    assert_eq!(codes(&error), [Code::RunLimitExceeded]);
    let error = h.call(0, br#"{"xs":[1,2]}"#, &[("max_fuel", "1")]).unwrap_err();
    assert_eq!(codes(&error), [Code::BudgetExceeded]);
    assert!(error.execution.unwrap().trace().stopped_by().is_none());
}

#[test]
fn p9d3_r3_independent_load_and_run_deadlines() {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    use std::time::Duration;
    #[derive(Debug, Default)]
    struct Ticks(AtomicU64, AtomicU64);
    impl velme_runtime_core::clock::Clock for Ticks {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.fetch_add(self.1.load(Ordering::SeqCst), Ordering::SeqCst))
        }
    }
    Fixture::echo().snapshot(|s| {
        let load = |limits: &[(&str, &str)]| {
            embed::load_with_clock(
                s,
                &["A"],
                &[],
                limits,
                Arc::new(Ticks(AtomicU64::new(0), AtomicU64::new(2))),
            )
        };
        let clock = Arc::new(Ticks::default());
        let h = embed::load_with_clock(s, &["A"], &[], &[], clock.clone()).unwrap();
        clock.1.store(300_001, Ordering::SeqCst);
        let timed_out = h.call(0, br#"{"x":2}"#, &[]).unwrap_err();
        assert_eq!(codes(&timed_out), [Code::Timeout]);
        assert_eq!(json!(timed_out.trust), json!(h.trust[0]));
        host(h.call(0, b"", &[]).unwrap_err(), HostReason::Disposed);
        host(load(&[("load_ms", "1")]).err().unwrap(), HostReason::Deadline);
        let h = load(&[]).unwrap();
        let deadline = h.call(0, br#"{"x":2}"#, &[("run_ms", "1")]).unwrap_err();
        assert_eq!(
            json!(deadline.trust),
            json!(velme_runtime_core::trust::Trust::default())
        );
        host(deadline, HostReason::Deadline);
        host(h.call(0, br#"{"x":2}"#, &[]).unwrap_err(), HostReason::Disposed);
    });
}

#[test]
fn p9d3_r3_concurrent_call_cancel_and_dispose_drop_outstanding_reply() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };
    use std::time::Duration;
    #[derive(Debug)]
    struct Pause {
        remaining: AtomicUsize,
        entered: mpsc::Sender<()>,
        resume: Mutex<mpsc::Receiver<()>>,
    }
    impl velme_runtime_core::clock::Clock for Pause {
        fn now(&self) -> Duration {
            if self
                .remaining
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                == Ok(1)
            {
                self.entered.send(()).expect("test waiting for call");
                self.resume
                    .lock()
                    .expect("receiver")
                    .recv_timeout(Duration::from_secs(5))
                    .expect("resume");
            }
            Duration::ZERO
        }
    }
    for cancel in [true, false] {
        let (entered, rx) = mpsc::channel();
        let (tx, resume) = mpsc::channel();
        let clock = Arc::new(Pause {
            remaining: AtomicUsize::new(0),
            entered,
            resume: Mutex::new(resume),
        });
        let h = Fixture::echo()
            .snapshot(|s| embed::load_with_clock(s, &["A"], &[], &[], clock.clone()))
            .unwrap();
        clock.remaining.store(2, Ordering::SeqCst);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| h.call(0, br#"{"x":1}"#, &[]));
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            host(h.call(0, b"{}", &[]).unwrap_err(), HostReason::Busy);
            if cancel {
                h.cancel();
            } else {
                h.dispose();
            }
            tx.send(()).unwrap();
            let expected = if cancel {
                HostReason::Cancelled
            } else {
                HostReason::Disposed
            };
            let retired = worker.join().unwrap().unwrap_err();
            assert_eq!(json!(retired.trust), json!(velme_runtime_core::trust::Trust::default()));
            host(retired, expected);
            host(h.call(0, b"{}", &[]).unwrap_err(), HostReason::Disposed);
        });
    }
}

#[test]
fn invocation_fuel_memory_and_run_fuel_boundaries() {
    use velme_test_support::ir_json::builtin;
    let f = Fixture::build(SOURCE, &[("Echo", builtin("sum", &[builtin("range", &[input("x")])]))]);
    let h = f.load(&["Echo"], &[]).unwrap();
    let frame = br#"{"x":4}"#;
    let (fuel, memory) = h.call(0, frame, &[]).unwrap().execution.spent();
    assert!(fuel > 1 && memory > 1, "{fuel} {memory}");
    for (name, used, code) in [
        ("max_fuel", fuel, Code::BudgetExceeded),
        ("max_memory", memory, Code::MemoryLimitExceeded),
        ("max_run_fuel", fuel, Code::RunLimitExceeded),
    ] {
        let call = |n: u64| h.call(0, frame, &[(name, &n.to_string())]);
        assert_eq!(codes(&call(used - 1).unwrap_err()), [code]);
        for n in [used, used + 1, used] {
            assert_eq!(call(n).unwrap().value, "6");
        }
    }
}

#[test]
fn child_keeps_its_tighter_source_budget() {
    use velme_test_support::ir_json::{binary, builtin, local};
    let range = builtin("range", &[input("x")]);
    let inner = json!({"kind":"reduce","list":range,"init":local("outer"),
        "fn":{"acc":"sum","param":"k","body":binary("add",local("sum"),literal(1))}});
    let count = json!({"kind":"reduce","list":range,"init":literal(0),
        "fn":{"acc":"outer","param":"i","body":inner}});
    let source = SOURCE.replacen("    plan:", "    budget cpu=1ms\n    plan:", 1);
    let f = Fixture::build(&source, &[("Echo", count)]);
    let h = f.load(&["A"], &[("max_fuel", "500000")]).unwrap();
    let error = h.call(0, br#"{"x":200}"#, &[("max_fuel", "400000")]).unwrap_err();
    assert_eq!(codes(&error), [Code::BudgetExceeded]);
    let d = &error.diagnostics[0];
    assert!(
        d.message.contains("Echo") && d.notes.iter().any(|n| n.contains("100000")),
        "{d:?}"
    );
}

#[test]
fn child_failure_and_competing_run_cap() {
    use velme_test_support::ir_json::binary;
    let source = r#"language: velme/0.3
goal Divide(x: Number) -> Number:
    plan: "Divide."
goal Pair(x: Number) -> Number:
    call:
        first = Divide(x)
        result = Divide(x)
    plan: "Two failures."
"#;
    let f = Fixture::build(source, &[("Divide", binary("div", literal(1), input("x")))]);
    let h = f.load(&["Pair"], &[]).unwrap();
    // P9c2 R1: a wired step reports its children as well as its root.
    let done = h.call(0, br#"{"x":1}"#, &[]).unwrap();
    let child = f.load(&["Divide"], &[]).unwrap().call(0, br#"{"x":1}"#, &[]).unwrap();
    assert_eq!(
        done.execution.total_fuel(),
        done.execution.spent().0 + 2 * child.execution.spent().0
    );
    assert!(done.execution.total_fuel() > done.execution.spent().0);
    let error = h.call(0, br#"{"x":0}"#, &[]).unwrap_err();
    assert_eq!(error.kind, Kind::RuntimeError);
    assert_eq!(codes(&error), [Code::ArithmeticError]);
    assert!(!error.diagnostics[0].notes.is_empty());
    let error = h.call(0, br#"{"x":0}"#, &[("max_run_fuel", "1")]).unwrap_err();
    assert_eq!(codes(&error), [Code::RunLimitExceeded]);
    assert!(error.diagnostics[0].notes.is_empty());
}

#[test]
fn input_collection_and_message_boundaries() {
    let source = "language: velme/0.4\ngoal Echo(x: List<Number>) -> List<Number>:\n    plan: \"Echo.\"\n";
    let f = Fixture::build(source, &[("Echo", input("x"))]);
    let h = f.load(&["Echo"], &[]).unwrap();
    for n in [9999, 10000, 10001] {
        let frame = format!(r#"{{"x":[{}0]}}"#, "0,".repeat(n - 1));
        let result = h.call(0, frame.as_bytes(), &[]);
        if n <= 10000 {
            assert_eq!(result.unwrap().value.len(), 2 * n + 1);
        } else {
            assert_eq!(codes(&result.unwrap_err()), [Code::SizeLimitExceeded]);
        }
    }
    let f = Fixture::build(&source.replace("List<Number>", "Text"), &[("Echo", input("x"))]);
    let h = f.load(&["Echo"], &[("message_bytes", "8192")]).unwrap();
    for len in [8191, 8192, 8193] {
        let frame = format!(r#"{{"x":"{}"}}"#, "[".repeat(len - 8));
        let result = h.call(0, frame.as_bytes(), &[]);
        if len <= 8192 {
            assert_eq!(result.unwrap().value.len(), len - 6);
        } else {
            host(result.unwrap_err(), HostReason::ResourceLimit);
        }
    }
}

#[test]
fn frame_depth_is_checked_before_decoding() {
    let h = Fixture::echo().load(&["Echo"], &[("frames", "12")]).unwrap();
    for depth in [11, 12, 13] {
        let frame = format!(r#"{{"x":{}0{}}}"#, "[".repeat(depth - 1), "]".repeat(depth - 1));
        let failure = h.call(0, frame.as_bytes(), &[]).unwrap_err();
        if depth <= 12 {
            assert_eq!(codes(&failure), [Code::InvalidInput]);
        } else {
            host(failure, HostReason::ResourceLimit);
        }
    }
    assert_eq!(h.call(0, br#"{"x":2}"#, &[]).unwrap().value, "2");
}

#[test]
fn p9c1_r1_3_watchdog_start_outside_handle_lock() {
    use std::sync::{Arc, OnceLock, Weak, mpsc};
    use std::time::Duration;

    #[derive(Debug)]
    struct Reentrant {
        handle: OnceLock<Weak<Handle>>,
        cancel: bool,
    }
    impl velme_runtime_core::clock::Clock for Reentrant {
        fn now(&self) -> Duration {
            if let Some(handle) = self.handle.get().and_then(Weak::upgrade) {
                host(handle.call(0, b"{}", &[]).unwrap_err(), HostReason::Busy);
                if self.cancel {
                    handle.cancel();
                } else {
                    handle.dispose();
                }
            }
            Duration::ZERO
        }
    }
    for cancel in [false, true] {
        let clock = Arc::new(Reentrant {
            handle: OnceLock::new(),
            cancel,
        });
        let handle = Arc::new(
            Fixture::echo()
                .snapshot(|s| embed::load_with_clock(s, &["A"], &[], &[], clock.clone()))
                .unwrap(),
        );
        assert!(clock.handle.set(Arc::downgrade(&handle)).is_ok());
        let (tx, rx) = mpsc::channel();
        let caller = Arc::clone(&handle);
        let thread = std::thread::spawn(move || tx.send(caller.call(0, b"{}", &[]).unwrap_err()).unwrap());
        host(
            rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            if cancel {
                HostReason::Cancelled
            } else {
                HostReason::Disposed
            },
        );
        thread.join().unwrap();
        host(handle.call(0, b"{}", &[]).unwrap_err(), HostReason::Disposed);
    }
}

#[test]
fn p9c1_r1_4_language_input_limit_precedes_host_limit() {
    let f = Fixture::echo();
    let bytes = vec![255; velme_runtime_core::input::MAX_INPUT_BYTES as usize + 1];
    for h in [
        f.load(&["A"], &[]).unwrap(),
        f.load(&["A"], &[("message_bytes", "8192")]).unwrap(),
    ] {
        let error = h.call(0, &bytes, &[]).unwrap_err();
        assert_eq!(codes(&error), [Code::InvalidInput]);
        assert!(error.diagnostics[0].message.contains("too big"));
    }
}

#[test]
fn p9c1_r1_2_bounded_selection_and_suggestion_deadline() {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    use std::time::Duration;
    #[derive(Debug, Default)]
    struct Ticks(AtomicU64);
    impl velme_runtime_core::clock::Clock for Ticks {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.fetch_add(1, Ordering::SeqCst))
        }
    }
    let f = Fixture::echo();
    host(f.reject(&[&"x".repeat(1025)]), HostReason::ResourceLimit);
    assert_eq!(codes(&f.reject(&[&"x".repeat(1024)])), [Code::GoalNotFound]);
    assert!(f.reject(&["Ech"]).diagnostics[0].message.contains("Echo"));
    let mut source = String::from("language: velme/0.3\n");
    for i in 0..100 {
        source.push_str(&format!("goal Item{i}(n: Number) -> Number:\n    plan: \"Echo.\"\n"));
    }
    f.snapshot(|s| {
        let s = Snapshot {
            source: source.as_bytes(),
            artifacts: &[],
            ..s
        };
        let load = |name| {
            embed::load_with_clock(s, &[name], &[], &[("load_ms", "20")], Arc::new(Ticks::default()))
                .err()
                .unwrap()
        };
        assert_eq!(codes(&load("Item99")), [Code::LockStale]);
        host(load("ItemXX"), HostReason::Deadline);
    });
}

#[test]
fn p9c1_r1_5_preflight_result_storage_and_size() {
    use velme_test_support::ir_json::builtin;
    let source = "language: velme/0.4\ngoal Items(n: Number) -> List<Number>:\n    plan: \"Range.\"\n";
    let f = Fixture::build(source, &[("Items", builtin("range", &[input("n")]))]);
    let h = f.load(&["Items"], &[("message_bytes", "8192")]).unwrap();
    host(
        h.call(0, br#"{"n":10000}"#, &[]).unwrap_err(),
        HostReason::ResourceLimit,
    );
    assert_eq!(h.call(0, br#"{"n":3}"#, &[]).unwrap().value, "[0,1,2]");
    let frame = br#"{"n":10000}"#;
    for size in [48890, 48891, 48892] {
        let h = f.load(&["Items"], &[("message_bytes", &size.to_string())]).unwrap();
        let result = h.call(0, frame, &[]);
        if size < 48891 {
            host(result.unwrap_err(), HostReason::ResourceLimit);
        } else {
            assert_eq!(result.unwrap().value.len(), 48891);
        }
    }
}

#[test]
fn p9c1_r1_1_diagnostic_fanout_respects_both_budgets() {
    let f = Fixture::echo();
    let mut object = json!({"x":1});
    for i in 0..600 {
        object[format!("k{i}")] = json!(0);
    }
    let frame = object.to_string();
    assert!(frame.len() < 8192);
    let unbounded = f.load(&["Echo"], &[]).unwrap();
    assert_eq!(
        unbounded.call(0, frame.as_bytes(), &[]).unwrap_err().diagnostics.len(),
        600
    );
    for bound in [("message_bytes", "8192"), ("live_bytes", "4400000")] {
        let h = f.load(&["Echo"], &[bound]).unwrap();
        let error = h.call(0, frame.as_bytes(), &[]).unwrap_err();
        assert!(error.execution.is_none());
        host(error, HostReason::ResourceLimit);
        let small = h.call(0, br#"{"x":1,"a":0,"b":1}"#, &[]).unwrap_err();
        assert_eq!(codes(&small), [Code::InvalidInput, Code::InvalidInput]);
        assert!(small.diagnostics[0].message.contains("`a`"));
        assert_eq!(h.call(0, br#"{"x":1}"#, &[]).unwrap().value, "1");
    }
}

#[test]
fn p9c1_r1_7_decimal_path_in_nested_record_and_list() {
    let source = "language: velme/0.4\ntype Entry:\n    tag: Text\n    values: List<Number>\ngoal Echo(row: Entry) -> Entry:\n    plan: \"Echo.\"\n";
    let f = Fixture::build(source, &[("Echo", input("row"))]);
    let h = f.load(&["Echo"], &[]).unwrap();
    let frame = br#"{"row":{"tag":"a,\"]","values":[0,1,99999999999999999999999999999999]}}"#;
    let error = h.call(0, frame, &[]).unwrap_err();
    assert_eq!(codes(&error), [Code::InvalidInput]);
    assert_eq!(error.diagnostics[0].notes, ["at `/row/values/2`"]);
    let path: Vec<_> = error.diagnostics[0].input().iter().map(ToString::to_string).collect();
    assert_eq!(path, ["row", "values", "2"]);
}

#[test]
fn p9c1_r2_2_selection_polls_deadline_and_stops_at_message_limit() {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    use std::time::Duration;

    #[derive(Debug, Default)]
    struct Ticks(AtomicU64);
    impl velme_runtime_core::clock::Clock for Ticks {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.fetch_add(1, Ordering::SeqCst))
        }
    }
    Fixture::echo().snapshot(|s| {
        let s = Snapshot { artifacts: &[], ..s };
        let clock = Arc::new(Ticks::default());
        let load = |roots: &[&str], ms| {
            embed::load_with_clock(
                s,
                roots,
                &[],
                &[("message_bytes", "8192"), ("load_ms", ms)],
                clock.clone(),
            )
            .err()
            .unwrap()
        };
        // P9 gate B2: reject an unreservable count before scanning names (D-352).
        let many = vec!["A"; 100_000];
        for ms in ["1", "10000"] {
            host(load(&many, ms), HostReason::ResourceLimit);
            assert!(clock.0.swap(0, Ordering::SeqCst) <= 2);
        }
        // Ordered evidence fits, but the names still exceed the message limit.
        let name = "A".repeat(256);
        let roots = vec![name.as_str(); 64];
        host(load(&roots, "1"), HostReason::Deadline);
        assert!(clock.0.swap(0, Ordering::SeqCst) <= 4);
        host(load(&roots, "10000"), HostReason::ResourceLimit);
        assert!((3..8192).contains(&clock.0.load(Ordering::SeqCst)));
    });
}

#[test]
fn p9c1_r2_3_clock_unwind_releases_call() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;

    #[derive(Debug, Default)]
    struct PanicsOnce(AtomicBool);
    impl velme_runtime_core::clock::Clock for PanicsOnce {
        fn now(&self) -> Duration {
            assert!(!self.0.swap(false, Ordering::SeqCst), "host clock panic");
            Duration::ZERO
        }
    }
    Fixture::echo().snapshot(|s| {
        let clock = Arc::new(PanicsOnce::default());
        let h = embed::load_with_clock(s, &["Echo"], &[], &[], clock.clone()).unwrap();
        clock.0.store(true, Ordering::SeqCst);
        let call = || h.call(0, br#"{"x":2}"#, &[]);
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)).is_err());
        assert_eq!(call().unwrap().value, "2");
    });
}

fn bind(f: &Fixture, roots: &[&str], old: Option<&bindings::Binding>) -> Result<bindings::Binding, Failure> {
    let policy = bindings::Policy::parse(json!({"roots":roots}).to_string().as_bytes()).expect("valid policy");
    f.snapshot(|s| bindings::load(s, &policy, old, &[], embed::native_clock()).map(|(_, b)| b))
}

#[test]
fn ac_emb_08_binding_precedence_and_identity() {
    let mut f = Fixture::echo();
    let old = bind(&f, &["A"], None).unwrap();
    assert_eq!(bind(&f, &["A"], Some(&old)).unwrap().digest, old.digest);
    let stale = |f: &Fixture, roots: &[&str]| {
        let error = bind(f, roots, Some(&old)).unwrap_err();
        assert_eq!(error.kind, Kind::StaleBinding);
        let fresh = bind(f, roots, None).unwrap();
        assert_eq!(
            *error.identities.unwrap(),
            embed::Identities {
                expected: old.digest.clone(),
                actual: fresh.digest.clone()
            }
        );
        bind(f, roots, Some(&fresh)).unwrap();
    };
    stale(&f, &["B"]);
    let mut edited = Fixture::echo();
    edited.source.push('\n');
    stale(&edited, &["A"]);
    let mut duplicate = old.clone();
    let mut doc: Value = serde_json::from_slice(&old.bytes[4..]).unwrap();
    let pin = doc[5][0].clone();
    doc[5].as_array_mut().unwrap().push(pin);
    let payload = to_canonical_string(&doc).unwrap();
    duplicate.bytes = [(payload.len() as u32).to_le_bytes().as_slice(), payload.as_bytes()].concat();
    duplicate.digest = Fingerprint::of_bytes(&duplicate.bytes).hex();
    assert_eq!(bind(&f, &["A"], Some(&duplicate)).unwrap_err().kind, Kind::Refused);
    let mut other = Fixture::echo();
    other.lock.entries.remove(FILE, "B");
    stale(&other, &["A"]);
    let changed = Fixture::build(SOURCE, &[("Echo", literal(2))]);
    stale(&changed, &["A"]);
    let mut bad = old.clone();
    bad.bytes.push(0);
    bad.digest = Fingerprint::of_bytes(&bad.bytes).hex();
    assert_eq!(bind(&f, &["A"], Some(&bad)).unwrap_err().kind, Kind::Refused);
    let mut bad = old.clone();
    bad.slots.first_mut().unwrap().0 = 1;
    assert_eq!(bind(&f, &["A"], Some(&bad)).unwrap_err().kind, Kind::Refused);
    let mut child = f.entry("Echo");
    child.artifact = f.entry("B").artifact;
    f.lock.entries.insert(child);
    assert_eq!(codes(&bind(&f, &["A"], Some(&old)).unwrap_err()), [Code::LockStale]);
}

#[test]
fn ac_emb_09_selected_and_private_types() {
    let source = "language: velme/0.4\ntype Private:\n    maybe: Number?\ngoal Child(x: Number) -> Private:\n    plan: \"Child.\"\ngoal Root(x: Number) -> Number:\n    call:\n        unused = Child(x)\n    plan: \"Return x.\"\n";
    let child = json!({"kind":"literal","type":{"t":"Record","name":"Private"},"value":{"maybe":null}});
    let f = Fixture::build(source, &[("Child", child.clone()), ("Root", input("x"))]);
    let old = bind(&f, &["Root"], None).unwrap();
    let doc: Value = serde_json::from_slice(&old.bytes[4..]).unwrap();
    assert_eq!(doc[7], json!([]));
    assert_eq!(doc[5][0][0], "Child");
    let selected = bind(&f, &["Child"], None).unwrap();
    assert!(String::from_utf8_lossy(&selected.bytes).contains("optional"));
    assert_eq!(bind(&f, &["Child"], Some(&old)).unwrap_err().kind, Kind::StaleBinding);

    let source = source
        .replace("type Private:", "type Age = Number where value >= 18\ntype Private:")
        .replace("maybe: Number?", "maybe: Age?");
    let f = Fixture::build(&source, &[("Child", child), ("Root", input("x"))]);
    let root = bind(&f, &["Root"], None).unwrap();
    let doc: Value = serde_json::from_slice(&root.bytes[4..]).unwrap();
    assert_eq!(doc[7], json!([]));
    assert_eq!(doc[5][0][0], "Child");
    bind(&f, &["Child"], None).unwrap();
}

#[test]
fn ac_emb_08_signature_changes() {
    let base = r#"language: velme/0.4
type State:
    z: Number
    a: Text
type Intent:
    kind: Text
    target: Text
type Step:
    state: State
    intents: List<Intent>
goal Update(state: State, step: Step, x: Number) -> Step:
    plan: "Update."
"#;
    let make = |source: &str| Fixture::build(source, &[("Update", input("step"))]);
    let old = bind(&make(base), &["Update"], None).unwrap();
    let reordered = make(&base.replace("z: Number\n    a: Text", "a: Text\n    z: Number"));
    assert_eq!(
        bind(&reordered, &["Update"], Some(&old)).unwrap_err().kind,
        Kind::StaleBinding
    );
    let fresh = bind(&reordered, &["Update"], None).unwrap();
    bind(&reordered, &["Update"], Some(&fresh)).unwrap();
    for n in [18, 19] {
        let domain = make(
            &base
                .replace(
                    "type State:",
                    &format!("type Age = Number where value >= {n}\ntype State:"),
                )
                .replace("x: Number", "x: Age"),
        );
        assert_eq!(
            bind(&domain, &["Update"], Some(&old)).unwrap_err().kind,
            Kind::StaleBinding
        );
        bind(&domain, &["Update"], None).unwrap();
    }
    let event = |payload: &str, old: Option<&bindings::Binding>| {
        let source = base.replace("step: Step, x: Number", &format!("payload: {payload}"));
        let f = Fixture::build(
            &source,
            &[(
                "Update",
                json!({"kind":"record","type":"Step","fields":{"state":input("state"),"intents":{"kind":"literal","type":{"t":"List","of":{"t":"Record","name":"Intent"}},"value":[]}}}),
            )],
        );
        let policy = bindings::Policy::parse(
            json!({"roots":["Update"],"events":[["𐀀","Update","State",payload],["\u{e000}","Update","State",payload]]})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        f.snapshot(|s| bindings::load(s, &policy, old, &[], embed::native_clock()).map(|(_, b)| b))
    };
    let old = event("Number", None).unwrap();
    let doc: Value = serde_json::from_slice(&old.bytes[4..]).unwrap();
    assert_eq!(doc[8][0][0], "\u{e000}");
    assert_eq!(event("Text", Some(&old)).unwrap_err().kind, Kind::StaleBinding);
    event("Text", Some(&event("Text", None).unwrap())).unwrap();
}

#[test]
fn p9d1_r4_unknown_format_and_codec_precede_v1_shape() {
    let f = Fixture::echo();
    let old = bind(&f, &["A"], None).unwrap();
    let mut codec: Value = serde_json::from_slice(&old.bytes[4..]).unwrap();
    codec[1] = json!(2);
    for doc in [
        codec,
        json!(["velme-bindings/2",1,{"future":true}]),
        json!(["velme-bindings/1", 2]),
    ] {
        let mut changed = old.clone();
        let body = to_canonical_string(&doc).unwrap();
        changed.bytes = [(body.len() as u32).to_le_bytes().as_slice(), body.as_bytes()].concat();
        changed.digest = Fingerprint::of_bytes(&changed.bytes).hex();
        // A9: even a future format cannot bypass slot validation.
        for slots in [vec![(1, "A".into())], vec![(0, "A".into()), (1, "A".into())]] {
            let mut bad = changed.clone();
            bad.slots = slots;
            assert_eq!(bind(&f, &["A"], Some(&bad)).unwrap_err().kind, Kind::Refused);
        }
        let error = bind(&f, &["A"], Some(&changed)).unwrap_err();
        assert_eq!(error.kind, Kind::StaleBinding);
        assert_eq!(
            *error.identities.unwrap(),
            embed::Identities {
                expected: changed.digest,
                actual: old.digest.clone()
            }
        );
    }
}

#[test]
fn p9d1_r5_corrupt_expectation_digest_is_refused() {
    let f = Fixture::echo();
    let mut bad = bind(&f, &["A"], None).unwrap();
    bad.digest = "0".repeat(64);
    assert_eq!(bind(&f, &["A"], Some(&bad)).unwrap_err().kind, Kind::Refused);
}

#[test]
fn ac_emb_08_verified_frame_matches_independent_assembly() {
    let f = Fixture::echo();
    let actual = bind(&f, &["B", "A"], None).unwrap();
    let pins = ["A", "B", "Echo"].map(|name| {
        let e = f.entry(name);
        json!([name, e.signature.hex(), e.contract_key.hex(), e.artifact.hex()])
    });
    let doc = json!([
        "velme-bindings/1",
        1,
        FILE,
        Fingerprint::of_bytes(SOURCE.as_bytes()).hex(),
        Fingerprint::of_bytes(f.lock.to_text().as_bytes()).hex(),
        pins,
        [["B", [["x", "Number"]], "Number"], ["A", [["x", "Number"]], "Number"]],
        [],
        []
    ]);
    let body = to_canonical_string(&doc).unwrap();
    let bytes = [(body.len() as u32).to_le_bytes().as_slice(), body.as_bytes()].concat();
    // AC-EMB-08 "a compiler minor or patch change alone preserves identity": the expectation below is assembled
    // independently from source, lock and artifact bytes only. Nothing under `embed/` reads the running
    // compiler's version (only `build.rs` stamps it into new artifacts), so the same lock and artifacts give
    // these exact bytes under any running compiler the lock's D-85 compatibility rule accepts.
    let baseline = bindings::Binding {
        digest: Fingerprint::of_bytes(&bytes).hex(),
        bytes,
        slots: vec![(0, "B".into()), (1, "A".into())],
    };
    let loaded = bind(&f, &["B", "A"], Some(&baseline)).unwrap();
    for binding in [actual, loaded] {
        assert_eq!(binding.bytes, baseline.bytes);
        assert_eq!(binding.digest, baseline.digest);
        assert_eq!(binding.slots, baseline.slots);
    }
}

#[test]
fn a1_binding_scratch_is_not_retained() {
    let f = Fixture::echo();
    let policy = bindings::Policy::parse(br#"{"roots":["A"]}"#).unwrap();
    let old = bind(&f, &["A"], None).unwrap();
    let available = f.load(&["A"], &[]).unwrap().transport().unwrap().available;
    for expected in [None, Some(&old)] {
        let (handle, _) = f
            .snapshot(|s| bindings::load(s, &policy, expected, &[], embed::native_clock()))
            .unwrap();
        assert_eq!(handle.transport().unwrap().available, available);
    }
}

#[test]
fn a4_binding_deadline_precedes_admission_failure() {
    #[derive(Debug, Default)]
    struct Clock(std::sync::atomic::AtomicU64);
    impl velme_runtime_core::clock::Clock for Clock {
        fn now(&self) -> std::time::Duration {
            std::time::Duration::from_secs(self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
        }
    }
    let p = bindings::Policy::parse(br#"{"roots":["A"]}"#).unwrap();
    Fixture::echo().snapshot(|mut s| {
        s.source = &[0; 262145];
        let e = bindings::load(s, &p, None, &[("load_ms", "1")], std::sync::Arc::new(Clock::default()))
            .err()
            .unwrap();
        assert_eq!(e.reason, Some(HostReason::Deadline));
    });
}

#[test]
fn a10_lowered_expectation_frames_are_a_resource_limit() {
    let f = Fixture::echo();
    let p = bindings::Policy::parse(br#"{"roots":["A"]}"#).unwrap();
    let mut old = bind(&f, &["A"], None).unwrap();
    let mut doc: Value = serde_json::from_slice(&old.bytes[4..]).unwrap();
    for _ in 0..40 {
        doc[6][0][2] = json!(["list", doc[6][0][2]]);
    }
    let body = to_canonical_string(&doc).unwrap();
    old.bytes = [(body.len() as u32).to_le_bytes().as_slice(), body.as_bytes()].concat();
    old.digest = Fingerprint::of_bytes(&old.bytes).hex();
    assert_eq!(bind(&f, &["A"], Some(&old)).unwrap_err().kind, Kind::StaleBinding);
    f.snapshot(|s| {
        let load = |expected| bindings::load(s, &p, expected, &[("frames", "32")], embed::native_clock());
        load(None).unwrap();
        assert_eq!(load(Some(&old)).err().unwrap().reason, Some(HostReason::ResourceLimit));
    });
}

#[test]
fn a8_nested_optional_signature_charged_before_projection() {
    let ty = format!("{}Number?{}", "List<".repeat(12), ">".repeat(12));
    let params = (0..24).map(|i| format!("x{i}: {ty}")).collect::<Vec<_>>().join(", ");
    let source = format!("language: velme/0.4\ngoal A({params}) -> Number:\n    plan: \"Return one.\"\n");
    let f = Fixture::build(&source, &[("A", literal(1))]);
    let p = bindings::Policy::parse(br#"{"roots":["A"]}"#).unwrap();
    // The signature needs 5,899,047 bytes plus 24 optional nodes at 4096 bytes each.
    let limits = [("live_bytes", "5940000")];
    let control = Fixture::build(&source.replace("Number?", "Number"), &[("A", literal(1))]);
    control.snapshot(|s| {
        assert!(bindings::load(s, &p, None, &limits, embed::native_clock()).is_ok());
    });
    f.snapshot(|s| {
        let load = |limits| bindings::load(s, &p, None, limits, embed::native_clock());
        assert!(load(&[]).is_ok());
        assert!(f.load(&["A"], &limits).is_ok());
        assert_eq!(load(&limits).err().unwrap().reason, Some(HostReason::ResourceLimit));
    });
}

#[test]
fn a7_event_rejection_names_kind_and_reason() {
    let source =
        "language: velme/0.4\ntype State:\n    x: Number\ngoal A(s: State) -> State:\n    plan: \"Return state.\"\n";
    let f = Fixture::build(source, &[("A", input("s"))]);
    for (target, state, payload, reason) in [
        ("B", "State", None, "unknown goal"),
        ("A", "Number", None, "record"),
        ("A", "State", Some("Number"), "payload mismatch"),
        ("A", "State", None, "Step shape"),
    ] {
        let value = json!({"roots":["A"],"events":[["advance",target,state,payload]]});
        let policy = bindings::Policy::parse(value.to_string().as_bytes()).unwrap();
        assert_eq!(policy.events().len(), 1);
        let error = f
            .snapshot(|s| bindings::load(s, &policy, None, &[], embed::native_clock()))
            .err()
            .unwrap();
        let Some(embed::BindingDetail::Event(goal, kind, why)) = error.detail.as_deref() else {
            panic!("missing event detail")
        };
        assert_eq!(goal, target);
        assert_eq!(kind, "advance");
        assert!(why.contains(reason));
    }
}

// AC-EMB-10: the same signature and canonical values run in Node and Chromium.
#[test]
fn ac_emb_10_nullable_records_and_lists() {
    let data: Value = serde_json::from_str(include_str!("../../../tests/browser/embed-optional.json")).unwrap();
    let mut f = Fixture::build(data["source"].as_str().unwrap(), &[("Maybe", input("x"))]);
    let h = f.load(&["Maybe"], &[]).unwrap();
    for x in [
        "null",
        "[]",
        r#"[null,{"z":"x","a":null},{"z":"y","a":[]},{"z":"z","a":[1,null]}]"#,
    ] {
        assert_eq!(h.call(0, format!(r#"{{"x":{x}}}"#).as_bytes(), &[]).unwrap().value, x);
    }
    for bad in [r#"{"x":[{"z":"x"}]}"#, r#"{"x":[{"z":null,"a":null}]}"#] {
        let error = h.call(0, bad.as_bytes(), &[]).unwrap_err();
        assert_eq!(error.diagnostics[0].code, Code::InvalidInput);
    }

    f.source
        .push_str("    examples:\n        - Maybe([Boxed(z: \"x\")]) == []\n");
    let failure = f.reject(&["Maybe"]);
    assert_eq!(codes(&failure), [Code::TypeMismatch]);
    assert_eq!(failure.diagnostics[0].message, "This `Boxed` is missing `a`.");
}

#[test]
fn domain_fixture_matches_locked_inputs() {
    let f = Fixture::build(
        r#"language: velme/0.4
type A = Number where value >= 18
type B = Number where value >= 18
type C = Text one of "Z", "A"
type D = Text one of "Z", "A"
type Loud = Text where concat(value, "!") != "!"
goal Append(t: Text) -> Loud:
    plan: "Append."
goal Relay(t: Text) -> Text:
    call:
        result = Append(t)
    plan: "Forward."
goal Say(t: Loud) -> Loud:
    plan: "Append."
goal Speak(t: Loud) -> Loud:
    call:
        result = Say(t)
    plan: "Forward."
type Row where value.low <= value.high and 10 / value.high > 0:
    low: Number
    high: Number
    a: A?
    b: B?
    c: C?
    d: D?
    spare: List<Text>
goal Echo(orders: List<Row?>?) -> List<Row?>?:
    plan: "Echo."
goal Parent(orders: List<Row?>?) -> List<Row?>?:
    call:
        result = Echo(orders)
    plan: "Forward."
goal Boundary(orders: List<Row?>) -> Number:
    call:
        rows = Echo(orders)
    plan: "Return one."
goal Choices(xs: List<C>) -> List<C>:
    plan: "Echo."
goal Shift(n: Number) -> A:
    plan: "Decrement."
    check:
        - result >= 18
goal Outer(n: Number) -> A:
    call:
        result = Shift(n)
    plan: "Forward."
"#,
        &[
            ("Echo", input("orders")),
            ("Boundary", literal(1)),
            ("Choices", input("xs")),
            (
                "Append",
                velme_test_support::ir_json::builtin("concat", &[input("t"), input("t")]),
            ),
            (
                "Say",
                velme_test_support::ir_json::builtin("concat", &[input("t"), input("t")]),
            ),
            (
                "Shift",
                velme_test_support::ir_json::binary("sub", input("n"), literal(1)),
            ),
        ],
    );
    let artifacts: Vec<_> = f
        .artifacts
        .iter()
        .map(|(id, v)| (id.to_string(), std::str::from_utf8(v).unwrap()))
        .collect();
    let data = json!({"source":f.source,"path":FILE,"lock":f.lock.to_text(),"artifacts":artifacts});
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/browser/embed-domain.json");
    let mut text = std::fs::read_to_string(path).unwrap();
    let mut fixture: Value = serde_json::from_str(&text).unwrap();
    // A version bump changes the artifacts and the lock: VELME_BLESS=1 replaces them in place.
    if std::env::var_os("VELME_BLESS").is_some() {
        let strings = |v: &Value| {
            let artifacts = v["artifacts"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|a| a.as_array().unwrap());
            artifacts.chain([&v["lock"]]).map(Value::to_string).collect::<Vec<_>>()
        };
        for (old, new) in strings(&fixture).iter().zip(strings(&data)) {
            text = text.replace(old, &new);
        }
        std::fs::write(path, &text).unwrap();
        fixture = serde_json::from_str(&text).unwrap();
    }
    fixture.as_object_mut().unwrap().remove("cases");
    assert_eq!(data, fixture);
    f.load(&["Echo", "Parent"], &[]).unwrap();
}

#[test]
fn domain_base_charged_before_projection() {
    let policy = bindings::Policy::parse(br#"{"roots":["A"]}"#).unwrap();
    for base in ["Number", "Rating"] {
        let ty = format!("{}{base}{}", "List<".repeat(12), ">".repeat(12));
        let params = (0..24).map(|i| format!("x{i}: {ty}")).collect::<Vec<_>>().join(", ");
        let source = format!(
            "language: velme/0.4\ntype Rating = Number where value >= 0\ngoal A({params}) -> Number:\n    plan: \"One.\"\n"
        );
        let f = Fixture::build(&source, &[("A", literal(1))]);
        f.snapshot(|s| {
            let load = |limits| bindings::load(s, &policy, None, limits, embed::native_clock());
            assert!(load(&[]).is_ok());
            let result = load(&[("live_bytes", "5940000")]);
            if base == "Rating" {
                assert_eq!(result.err().map(|e| e.reason), Some(Some(HostReason::ResourceLimit)));
            } else {
                assert!(result.is_ok());
            }
        });
    }
}

#[test]
fn p9_gate_a1_signature_paths_and_output_last() {
    let f = Fixture::build(
        r#"language: velme/0.4
type Inner:
    zed: List<Nothing>?
    alpha: List<Nothing>
type Boxed where value.n >= 0:
    n: Number
    rows: List<Inner?>?
    later: List<Nothing>
goal First(z: List<Boxed?>?, a: List<Nothing>) -> List<Nothing>:
    plan: "First."
goal Last(x: Number) -> List<Nothing>:
    plan: "Last."
"#,
        &[
            ("First", input("a")),
            (
                "Last",
                json!({"kind":"literal","type":{"t":"List","of":{"t":"Nothing"}},"value":[]}),
            ),
        ],
    );
    for (roots, expected) in [
        (["First", "Last"], "First.z[].rows[].zed[]"),
        (["Last", "First"], "Last.output[]"),
    ] {
        host(f.reject(&roots), HostReason::UnsupportedType);
        let error = bind(&f, &roots, None).err().unwrap();
        let Some(embed::BindingDetail::Unsupported(goal, path, ty, _)) = error.detail.as_deref() else {
            panic!("{error:?}");
        };
        assert_eq!(goal, roots[0]);
        assert_eq!(path, expected);
        assert_eq!(ty, "Nothing");
        host(error, HostReason::UnsupportedType);
    }
}

#[test]
fn p9_gate_a1_wide_record_long_prefix_live_limit() {
    let fields = (0..2048).map(|i| format!("    f{i}: Number\n")).collect::<String>();
    let source = format!(
        "language: velme/0.4\ntype Wide:\n{fields}goal Read({}: Wide) -> Number:\n    plan: \"Read.\"\n",
        "p".repeat(64 * 1024)
    );
    let f = Fixture::build(&source, &[("Read", literal(1))]);
    let policy = bindings::Policy::parse(br#"{"roots":["Read"]}"#).unwrap();
    let generate =
        |limits: &[(&str, &str)]| f.snapshot(|s| bindings::load(s, &policy, None, limits, embed::native_clock()));
    // The old pending paths alone exceeded 128 MiB. Both entries fit well below that.
    let enough = [("live_bytes", "67108864")];
    f.load(&["Read"], &enough).unwrap();
    generate(&enough).unwrap();
    let tight = [("live_bytes", "8388608")];
    host(f.load(&["Read"], &tight).err().unwrap(), HostReason::ResourceLimit);
    host(generate(&tight).err().unwrap(), HostReason::ResourceLimit);
}

#[test]
fn p9_gate_a4_reader_shares_admission_deadline() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[derive(Debug, Default)]
    struct Clock(AtomicBool);
    impl velme_runtime_core::clock::Clock for Clock {
        fn now(&self) -> std::time::Duration {
            if self.0.load(Ordering::SeqCst) {
                std::time::Duration::MAX
            } else {
                std::time::Duration::ZERO
            }
        }
    }

    let clock = Arc::new(Clock::default());
    let policy = bindings::Policy::parse(br#"{"roots":["A"]}"#).unwrap();
    Fixture::echo().snapshot(|s| {
        let snapshot = Snapshot { artifacts: &[], ..s };
        let result = bindings::generate(snapshot, &policy, clock.clone(), |id, limit| {
            assert!(!clock.0.swap(true, Ordering::SeqCst), "read after deadline");
            let (_, bytes) = s.artifacts.iter().find(|(pin, _)| *pin == id).unwrap();
            assert!(bytes.len() < limit);
            Ok(Some(bytes.to_vec()))
        });
        host(result.err().unwrap(), HostReason::Deadline);
    });
}

#[test]
fn p9_gate_r1_independent_slots_and_names_charged_before_validation() {
    let f = Fixture::echo();
    let policy = bindings::Policy::parse(br#"{"roots":["A"]}"#).unwrap();
    let limit = (5 * 1024 * 1024).to_string();
    let load = |old: &bindings::Binding| {
        f.snapshot(|s| {
            bindings::load(s, &policy, Some(old), &[("live_bytes", &limit)], embed::native_clock()).map(|(_, b)| b)
        })
    };
    let mut old = bind(&f, &["A"], None).unwrap();
    assert!(load(&old).is_ok());

    old.slots = vec![(0, "B".into())];
    host(load(&old).unwrap_err(), HostReason::MalformedFrame);
    // A single v1 goal cannot have two slots, even if both names are unique.
    old.slots = vec![(0, "A".into()), (1, "B".into())];
    host(load(&old).unwrap_err(), HostReason::MalformedFrame);
    old.slots = (0..16_384).map(|i| (i, format!("A{i}"))).collect();
    let error = load(&old).unwrap_err();
    assert_eq!(error.kind, Kind::Limit);
    host(error, HostReason::ResourceLimit);

    old.slots = vec![(0, "A".repeat(2 * 1024 * 1024))];
    host(load(&old).unwrap_err(), HostReason::ResourceLimit);
    let error = f.snapshot(|s| {
        bindings::load(
            s,
            &policy,
            Some(&old),
            &[("message_bytes", "1048576")],
            embed::native_clock(),
        )
        .err()
        .unwrap()
    });
    host(error, HostReason::ResourceLimit);
}

#[test]
fn p9_gate_r2_predicate_only_record_checked_at_admission() {
    let f = Fixture::build(
        r#"language: velme/0.4
type Pt:
    x: Number
    ys: List<Nothing>
type Age = Number where Pt(x: 1, ys: []).x < value
goal Other(x: Number) -> Number:
    plan: "Unrelated."
goal Identity(x: Age) -> Age:
    plan: "Identity."
"#,
        &[("Other", input("x")), ("Identity", input("x"))],
    );
    assert!(bind(&f, &["Other"], None).is_ok());
    host(f.reject(&["Identity"]), HostReason::UnsupportedType);
    let error = bind(&f, &["Other", "Identity"], None).unwrap_err();
    assert_eq!(error.kind, Kind::Refused);
    let Some(embed::BindingDetail::Unsupported(goal, path, ty, _)) = error.detail.as_deref() else {
        panic!("{error:?}");
    };
    assert_eq!(goal, "Identity");
    assert_eq!(path, "Identity.Pt.ys[]");
    assert_eq!(ty, "Nothing");
    host(error, HostReason::UnsupportedType);
}

#[test]
fn p9_gate_r6_plain_load_marks_signature_rejections_only() {
    let f = Fixture::build(
        r#"language: velme/0.4
type State:
    n: Number
type Intent:
    kind: Text
    target: Number
type Step:
    state: State
    intents: List<Intent>
goal NoState() -> Number:
    plan: "Constant."
goal Scalar(x: Number) -> Number:
    plan: "Scalar."
goal Extra(s: State, x: Number, y: Number) -> State:
    plan: "Too many."
goal WrongStep(s: State) -> State:
    plan: "Not a step."
goal WrongIntent(s: State, x: Step) -> Step:
    plan: "Wrong intent."
"#,
        &[
            ("NoState", literal(0)),
            ("Scalar", input("x")),
            ("Extra", input("s")),
            ("WrongStep", input("s")),
            ("WrongIntent", input("x")),
        ],
    );
    let reject = |root: &str, goal: &str, payload: Option<&str>| {
        let event = Event {
            kind: "go",
            goal,
            state: "State",
            payload,
        };
        f.snapshot(|s| embed::load(s, &[root], &[event], &[]).err().unwrap())
    };
    for (goal, payload) in [
        ("NoState", None),
        ("Scalar", None),
        ("Extra", Some("Number")),
        ("WrongStep", Some("Number")),
        ("WrongStep", None),
        ("WrongIntent", Some("Step")),
    ] {
        let error = reject(goal, goal, payload);
        assert!(
            matches!(error.detail.as_deref(), Some(embed::BindingDetail::Event(g, k, _)) if g == goal && k == "go")
        );
        host(error, HostReason::MalformedFrame);
    }
    let error = reject("Scalar", "NoState", None);
    assert!(error.detail.is_none());
    host(error, HostReason::MalformedFrame);
}
