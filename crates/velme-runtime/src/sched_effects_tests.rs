//! The run counters of `[effects.limits]` and the stop as the scheduler meters them (`runtime/30` R-RUN-31).
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use super::*;
use crate::{Lock, Store, StubEffectHandler};
use serde_json::{Value as Json, json};
use velme_builtins::{BUILTINS_VERSION, Number};
use velme_check::calls;
use velme_ir::IR_VERSION;
use velme_test_support::ir_json::{local, number, numbers};
use velme_test_support::{goal_id, install, program};

const SOURCE: &str = "language: velme/0.3\n\ngoal Read(n: Number) -> Text?:\n    effects read\n    plan: \"Read a file.\"\n\ngoal Reads(xs: List<Number>) -> List<Text?>:\n    effects read\n    call:\n        ys = for x in xs: Read(x)\n    plan: \"Return ys.\"\n";
const FILE: &str = "reads.velme";

/// R-RUN-31: once any cap is crossed, every further effect operation is refused unperformed, whichever counter it
/// would count toward or none; a counter refuses the operation that would pass it.
#[test]
fn r_run_31_no_effect_operation_runs_after_a_stop() {
    let mut meter = RunMeter {
        effect_limits: EffectLimits {
            read_max_ops: 1,
            ..EffectLimits::default()
        },
        ..RunMeter::default()
    };
    assert!(meter.effect("now_ms"));
    assert!(meter.effect("read_text"));
    assert!(!meter.effect("list_files"));
    assert_eq!(meter.stopped_by.as_deref(), Some("read_max_ops"));
    assert_eq!(meter.reads, 1);
    let mut meter = RunMeter {
        stopped_by: Some("max_run_fuel".into()),
        ..RunMeter::default()
    };
    for operation in ["now_ms", "fresh_seed", "read_text", "list_files", "fetch", "fetch_text"] {
        assert!(!meter.effect(operation), "{operation}");
    }
    assert!(!meter.stage(&[("out/a".into(), "x".into())]));
    assert_eq!((meter.reads, meter.files), (0, 0));
    assert_eq!(meter.stopped_by.as_deref(), Some("max_run_fuel"));
}

/// AC-RUN-26, its `read_max_ops` half: a run whose complete execution would pass both `max_run_fuel` and
/// `read_max_ops` reports the same `VL0611`, message and trace (`stopped_by` excluded) for `--jobs 1` and `--jobs 8`,
/// whichever it reaches first, with no notes, and `stopped_by` naming that key.
#[test]
fn ac_run_26_fuel_or_read_max_ops_stop_is_the_same_across_jobs() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/run-limits/reads");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("project directory");
    let program = program(SOURCE);
    let text = json!({"t": "Text"});
    let optional = json!({"t": "Optional", "of": text});
    let read =
        json!({"kind": "effect", "op": "read_text", "args": [{"kind": "literal", "type": text, "value": "data/a"}]});
    for (name, inputs, output, body) in [
        ("Read", json!([["n", number()]]), optional.clone(), read),
        (
            "Reads",
            json!([["xs", numbers()]]),
            json!({"t": "List", "of": optional}),
            local("ys"),
        ),
    ] {
        let calls = calls(&program, goal_id(&program, name)).expect("calls");
        let ir = json!({"effects": ["read"], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION,
            "goal": name, "types": {}, "domains": {}, "inputs": inputs, "output": output, "calls": calls, "body": body});
        install(&dir, FILE, &program, &ir.to_string());
    }
    let id = goal_id(&program, "Reads");
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    let registry = Registry::load(&program, id, FILE, &lock, &Store::new(&dir)).expect("registry");
    let without_stop = |value: &Json| -> Json {
        fn strip(value: &Json) -> Json {
            match value {
                Json::Object(fields) => Json::Object(
                    fields
                        .iter()
                        .filter(|(k, _)| !k.ends_with("_us") && *k != "stopped_by")
                        .map(|(k, v)| (k.clone(), strip(v)))
                        .collect(),
                ),
                Json::Array(items) => Json::Array(items.iter().map(strip).collect()),
                other => other.clone(),
            }
        }
        strip(value)
    };
    let mut expected = None;
    for jobs in [1, 8] {
        let handler = Arc::new(StubEffectHandler::new(Ok(Value::text("x"))));
        let mut options = Options {
            effects: handler.clone(),
            jobs,
            test_limits: (60, u64::MAX),
            ..Options::default()
        };
        options.effect_limits.read_max_ops = 12;
        let items = Value::list((0..40_i64).map(|n| Value::from(Number::from(n))).collect());
        let run = run_goal(&program, id, SOURCE, &registry, vec![items], options);
        let errors = run.result().expect_err("a cap");
        assert_eq!(errors[0].code, Code::RunLimitExceeded);
        assert!(errors[0].notes.is_empty());
        let key = run.stopped_by.as_ref().map(|s| s.0.clone()).expect("stopped");
        assert!(key == "max_run_fuel" || key == "read_max_ops", "{key}");
        assert!(handler.calls().len() <= 12);
        let seen = (errors.clone(), without_stop(&run.trace(FILE).to_json()));
        match &expected {
            Some(expected) => assert_eq!(&seen, expected),
            None => expected = Some(seen),
        }
    }
}

/// F4, D-201 (R-RUN-33, R-RUN-34): duplicates are found before the commit, in one pass over the staging order. One
/// path with one text is kept once, at its first place; one path with two texts is `VL0612`; two spellings equal under
/// folding are `VL0612` even with one text, on every platform.
#[test]
fn f4_duplicates_and_conflicts_are_found_before_the_commit() {
    let files = |list: &[(&str, &str)]| -> Vec<(String, Arc<str>)> {
        list.iter()
            .map(|(path, text)| ((*path).to_owned(), Arc::from(*text)))
            .collect()
    };
    let kept = deduplicate(files(&[("out/b", "x"), ("out/a", "y"), ("out/b", "x")])).expect("kept");
    assert_eq!(kept, files(&[("out/b", "x"), ("out/a", "y")]));
    let conflict = deduplicate(files(&[("out/a", "x"), ("out/b", "z"), ("out/a", "y")]))
        .expect_err("two texts")
        .diagnostic(Span::default(), &str::to_owned);
    assert_eq!(conflict.code, Code::WriteConflict);
    assert_eq!(
        conflict.message,
        "Different texts were saved to `out/a`, so nothing was saved."
    );
    for (first, second) in [("out/Report.txt", "out/report.txt"), ("out/K.txt", "out/\u{212a}.txt")] {
        let spelled = deduplicate(files(&[(first, "x"), (second, "x")]))
            .expect_err("two spellings")
            .diagnostic(Span::default(), &str::to_owned);
        assert_eq!(spelled.code, Code::WriteConflict);
        assert_eq!(
            spelled.message,
            format!("`{first}` and `{second}` were both saved, so nothing was saved.")
        );
    }
    // Many distinct paths are all kept.
    let many: Vec<(String, Arc<str>)> = (0..20_000).map(|i| (format!("out/{i}"), Arc::from("x"))).collect();
    assert_eq!(deduplicate(many).expect("distinct").len(), 20_000);
}

#[cfg(feature = "fetch")]
#[test]
fn s2c_review_5_commit_conflict_and_partial_save_paths_redacted() {
    use std::collections::BTreeMap;

    let credentials =
        crate::FetchCredentials::new(BTreeMap::new(), BTreeMap::from([("wire".into(), "example-key".into())]));
    let show = |text: &str| credentials.redact(text).into_owned();
    let conflict = CommitError::Conflict {
        first: "out/example-key.txt".into(),
        path: "/project/out/example-key.txt".into(),
    };
    let rendered = commit_diagnostic("Save", Span::default(), &conflict, &show);
    assert_eq!(rendered.code, Code::WriteConflict);
    assert_eq!(
        rendered.message,
        "Different texts were saved to `out/«wire».txt` and `/project/out/«wire».txt`, so nothing was saved."
    );
    let (raw, _) = commit_failure("Save", Span::default(), conflict);
    assert!(raw.message.contains("out/example-key.txt"));

    let partial = CommitError::Failed {
        path: "out/example-key.txt".into(),
        reason: "the rename failed".into(),
        saved: vec!["out/first-example-key.txt".into()],
    };
    let rendered = commit_diagnostic("Save", Span::default(), &partial, &show);
    assert!(rendered.message.contains("out/«wire».txt"));
    assert_eq!(
        rendered.notes,
        ["these files were saved before it failed: out/first-«wire».txt"]
    );

    // P6s gate B also reports paths that an interrupted rollback could not restore.
    let rollback = CommitError::Rollback {
        cause: Box::new(partial),
        unrestored: vec![
            crate::scope::Unrestored {
                path: "out/second-example-key.txt".into(),
                set_aside: Some("/project/example-key/.velme-test.tmp".into()),
            },
            crate::scope::Unrestored {
                path: "out/third-example-key.txt".into(),
                set_aside: None,
            },
        ],
    };
    let rendered = commit_diagnostic("Save", Span::default(), &rollback, &show);
    assert_eq!(rendered.code, Code::EffectFailed);
    assert_eq!(
        rendered.notes,
        [
            "these files were saved before it failed: out/first-«wire».txt",
            "couldn't restore `out/second-«wire».txt` (set-aside path: `/project/«wire»/.velme-test.tmp`)",
            "couldn't restore `out/third-«wire».txt` (it had no previous file)",
        ]
    );
    assert_eq!(commit_saved(rollback), ["out/first-example-key.txt"]);
}

#[cfg(feature = "fetch")]
#[derive(Debug)]
struct ReviewF1Clock;
#[cfg(feature = "fetch")]
impl crate::FetchClock for ReviewF1Clock {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
    fn sleep(&self, _: Duration) {
        std::thread::sleep(Duration::from_millis(1500));
    }
}

#[cfg(feature = "fetch")]
#[test]
fn review_f1_parallel_for_stop_prevents_an_inflight_fetch_retry() {
    use crate::{EffectConfig, Grants, RealEffectHandler};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("address").port();
    let done = Arc::new(AtomicBool::new(false));
    let server_done = done.clone();
    let server = std::thread::spawn(move || {
        let mut count = 0;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !server_done.load(Ordering::SeqCst) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).expect("blocking");
                    stream.set_read_timeout(Some(Duration::from_secs(1))).expect("timeout");
                    let mut request = [0; 1024];
                    assert!(stream.read(&mut request).expect("request") > 0);
                    count += 1;
                    let _ = stream.write_all(b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
                Err(e) => panic!("accept: {e}"),
            }
        }
        count
    });
    let source = "language: velme/0.3\n\ngoal Mid(n: Number) -> Text?:\n    effects fetch\n    plan: \"Fetch.\"\n\ngoal Main(xs: List<Number>) -> List<Text?>:\n    effects fetch\n    call:\n        ys = for x in xs: Mid(x)\n    plan: \"Return ys.\"\n";
    let program = program(source);
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/run-limits/review-f1");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("directory");
    let text = json!({"t":"Text"});
    let optional = json!({"t":"Optional", "of":text});
    let url = format!("http://127.0.0.1:{port}/");
    for (name, inputs, output, body) in [
        (
            "Mid",
            json!([["n", number()]]),
            optional.clone(),
            json!({"kind":"effect", "op":"fetch_text", "args":[{"kind":"literal", "type":text, "value":url}]}),
        ),
        (
            "Main",
            json!([["xs", numbers()]]),
            json!({"t":"List", "of":optional}),
            local("ys"),
        ),
    ] {
        let calls = calls(&program, goal_id(&program, name)).expect("calls");
        let ir = json!({"effects":["fetch"], "ir_version":IR_VERSION, "builtins_version":BUILTINS_VERSION, "goal":name,
            "types":{"HttpHeader":{"fields":[["name",text],["value",text]]}, "HttpResponse":{"fields":[["status",number()],["headers",{"t":"List", "of":{"t":"Record", "name":"HttpHeader"}}],["body",text]]}},
            "domains":{}, "inputs":inputs, "output":output, "calls":calls, "body":body});
        install(&dir, "review-f1.velme", &program, &ir.to_string());
    }
    let goal = goal_id(&program, "Main");
    let lock = Lock::require(&dir).expect("lock");
    let registry = Registry::load(&program, goal, "review-f1.velme", &lock, &Store::new(&dir)).expect("registry");
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    let handler =
        RealEffectHandler::for_run(Arc::new(Grants::new(config, dir)), 0, 0).with_fetch_clock(Arc::new(ReviewF1Clock));
    let mut options = Options {
        effects: Arc::new(handler),
        test_delay_mid: 500,
        ..Options::default()
    }
    .with_jobs(2);
    options.effect_limits.fetch_max_ops = 1;
    let run = run_goal(
        &program,
        goal,
        source,
        &registry,
        vec![Value::list(vec![
            Value::from(Number::from(1_i64)),
            Value::from(Number::from(2_i64)),
        ])],
        options,
    );
    done.store(true, Ordering::SeqCst);
    assert_eq!(run.result().expect_err("fetch_max_ops")[0].code.as_str(), "VL0611");
    assert_eq!(server.join().expect("server"), 1, "stopped fetch sent another request");
}

/// AC-SBX-20: the WASM import reaches Metered, whose pause excludes an advancing effect clock while a fetch waits;
/// a read waiting as long is watched on both backends (P4 gate F2).
#[test]
fn ac_sbx_20_wasm_wait_pauses_the_watchdog_through_metered() {
    use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
    #[derive(Debug)]
    struct Advancing(Arc<AtomicU64>);
    impl crate::Clock for Advancing {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::SeqCst))
        }
    }
    impl EffectHandler for Advancing {
        fn perform_with_stop(
            &self,
            _: &[InvocationStep],
            _: u64,
            operation: &str,
            _: &[Value],
            stopped: &StopCheck<'_>,
        ) -> EffectOutcome {
            self.0.fetch_add(60_000, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(25));
            // A waiting fetch holds the watchdog's clock, so the stop it is given hasn't fired; a read's time counts.
            assert_eq!(stopped(), operation != "fetch_text", "{operation}");
            EffectOutcome {
                result: Ok(Value::text("answer")),
                retries: 0,
                proxied: false,
            }
        }
    }
    // P4p R1 finding 4: concurrent tests must not share scratch files; TempDir also cleans up on failure.
    let parent = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
    std::fs::create_dir_all(&parent).expect("scratch parent");
    let scratch = tempfile::Builder::new()
        .prefix("p4p-watchdog-")
        .tempdir_in(parent)
        .expect("scratch directory");
    let dir = scratch.path().to_path_buf();
    let source = "language: velme/0.3\n\ngoal Read(n: Number) -> List<Text?>:\n    effects read\n    plan: \"Read two files.\"\n\n\
                  goal Get(n: Number) -> Text?:\n    effects fetch\n    plan: \"Fetch a page.\"\n";
    let p = program(source);
    let text = json!({"t":"Text"});
    let fetched = json!({"HttpHeader":{"fields":[["name",text],["value",text]]}, "HttpResponse":{"fields":[["status",number()],["headers",{"t":"List", "of":{"t":"Record", "name":"HttpHeader"}}],["body",text]]}});
    let optional = json!({"t":"Optional","of":text});
    let effect =
        |op: &str, arg: &str| json!({"kind":"effect","op":op,"args":[{"kind":"literal","type":text,"value":arg}]});
    // The second read would be refused once the first has taken the run past its time.
    let reads = json!({"kind":"list","of":optional,"items":[effect("read_text", "a"), effect("read_text", "b")]});
    for (name, capability, types, output, body) in [
        ("Read", "read", json!({}), json!({"t":"List","of":optional}), reads),
        (
            "Get",
            "fetch",
            fetched,
            optional.clone(),
            effect("fetch_text", "https://example.test/a"),
        ),
    ] {
        let calls = calls(&p, goal_id(&p, name)).expect("calls");
        let ir = json!({"effects":[capability],"ir_version":IR_VERSION,"builtins_version":BUILTINS_VERSION,
            "goal":name,"types":types,"domains":{},"inputs":[["n",number()]],"output":output,"calls":calls,
            "body":body});
        install(&dir, FILE, &p, &ir.to_string());
    }
    let lock = Lock::read(&dir).expect("lock").expect("lock");
    let wasm = Arc::new(crate::Wasm::new(None));
    for (name, excluded) in [("Get", true), ("Read", false)] {
        let id = goal_id(&p, name);
        let registry = Registry::load(&p, id, FILE, &lock, &Store::new(&dir)).expect("registry");
        for backend in [Backend::Interp, Backend::Wasm(wasm.clone())] {
            let time = Arc::new(AtomicU64::new(0));
            let options = Options {
                backend,
                effects: Arc::new(Advancing(time.clone())),
                clock: Arc::new(Advancing(time)),
                max_wall_clock: Duration::from_millis(1),
                ..Options::default()
            };
            let run = run_goal(&p, id, source, &registry, vec![Value::Number(1_i64.into())], options);
            if excluded {
                assert_eq!(
                    run.result().expect("waiting on a fetch is excluded"),
                    Value::text("answer")
                );
            } else {
                assert_eq!(
                    run.result().expect_err("a read is watched")[0].code.as_str(),
                    "VL0603",
                    "{name}"
                );
            }
        }
    }
    assert!(wasm.cache_counts().1 > 0);
}
