//! Local effects at run time (`runtime/30` R-RUN-05, R-RUN-13, R-RUN-31–34, `language/14` §6, `tooling/41` R-SEC-14):
//! the clock and the run seed, `read_text` and `list_files` inside the grant, the run counters, staging and commit.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value as Json, json};
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_builtins::execution::{Error, Failure};
use velme_builtins::{BUILTINS_VERSION, Number, Value};
use velme_diagnostics::Code;
use velme_ir::IR_VERSION;
use velme_runtime::{
    Clock, EffectConfig, GoalRun, Grants, HostFiles, Lock, Options, ProjectConfig, RealEffectHandler, Registry, Store,
    StubEffectHandler, fresh_seed, run_goal,
};
use velme_sema::hir::Program;
use velme_test_support::ir_json::{binary, input, literal, local, number, numbers};
use velme_test_support::{goal_id, install, program};

const FILE: &str = "effects.velme";
/// `fresh_seed(7, [], 0)`: the BLAKE3 of `{"n":0,"path":[],"run_seed":7}`, first 8 bytes little-endian, shifted right by 1.
const GOLDEN: u64 = 8_169_408_743_780_179_228;

const SOURCE: &str = "language: velme/0.3

goal Weather(c: Text) -> List<Number>:
    effects clock, random
    plan: \"Two seeds and the time.\"

goal Main(cities: List<Text>) -> List<List<Number>>:
    effects clock, random
    call:
        reports = for c in cities: Weather(c)
    plan: \"Return reports.\"

goal Stamp() -> Number:
    effects clock
    plan: \"The time.\"

goal Both(c: Text) -> List<List<Number>>:
    effects clock, random
    call:
        w = Weather(c)
        s = Stamp()
    plan: \"Both.\"

goal Add(n: Number) -> Number:
    plan: \"Add one.\"

goal Read(n: Number) -> Text?:
    effects read
    plan: \"Read data/a.\"

goal Get(n: Number) -> Text?:
    effects fetch
    plan: \"Fetch the page.\"

goal Reads(xs: List<Number>) -> List<Text?>:
    effects read
    call:
        ys = for x in xs: Read(x)
    plan: \"Return ys.\"

goal SaveTwo(t: Text) -> List<OutputFile>:
    effects write
    plan: \"Two files.\"

goal ReadBack(files: List<OutputFile>) -> Text?:
    effects read
    plan: \"Read out/a.txt.\"

goal Commit(t: Text) -> Text?:
    effects read, write
    call:
        x = SaveTwo(t)
        r = ReadBack(x)
    plan: \"Return r.\"

goal Fail(n: Number) -> Number:
    plan: \"Divide one by n.\"

goal Doomed(t: Text) -> Number:
    effects write
    call:
        x = SaveTwo(t)
        f = Fail(0)
    plan: \"Return one.\"

goal SaveText(t: Text) -> OutputFile:
    effects write
    plan: \"Save t.\"

goal Twice(a: Text, b: Text) -> Number:
    effects write
    call:
        x = SaveText(a)
        y = SaveText(b)
    plan: \"Return one.\"

goal SavePath(p: Text) -> OutputFile:
    effects write
    plan: \"Save x at p.\"

goal SaveAll(ps: List<Text>) -> List<OutputFile>:
    effects write
    call:
        files = for p in ps: SavePath(p)
    plan: \"Return files.\"

goal ReadTwice(n: Number) -> List<Text?>:
    effects read
    plan: \"Read data/a and data/b.\"

goal Gets(xs: List<Number>) -> List<Text?>:
    effects fetch
    call:
        ys = for x in xs: Get(x)
    plan: \"Return ys.\"
";

fn text_type() -> Json {
    json!({"t": "Text"})
}

fn text(value: &str) -> Json {
    json!({"kind": "literal", "type": text_type(), "value": value})
}

fn effect(op: &str, args: &[Json]) -> Json {
    json!({"kind": "effect", "op": op, "args": args})
}

fn file_type() -> Json {
    json!({"t": "Record", "name": "OutputFile"})
}

fn output_file(path: Json, text: Json) -> Json {
    json!({"kind": "record", "type": "OutputFile", "fields": {"path": path, "text": text}})
}

fn list(of: Json, items: Vec<Json>) -> Json {
    json!({"kind": "list", "of": of, "items": items})
}

/// A project in a fresh directory for `test`, with every goal of [`SOURCE`] installed from hand-written IR.
fn fixture(test: &str) -> (PathBuf, Program) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("local_effects").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("project directory");
    let program = program(SOURCE);
    let files = json!({"OutputFile": {"fields": [["path", text_type()], ["text", text_type()]]}});
    let none = json!({});
    let fetched = json!({
        "HttpHeader": {"fields": [["name", text_type()], ["value", text_type()]]},
        "HttpResponse": {"fields": [["status", number()], ["headers", {"t": "List", "of": {"t": "Record", "name": "HttpHeader"}}], ["body", text_type()]]}
    });
    let texts = json!({"t": "List", "of": text_type()});
    let optional_text = json!({"t": "Optional", "of": text_type()});
    let goals = [
        (
            "Weather",
            json!(["clock", "random"]),
            &none,
            json!([["c", text_type()]]),
            numbers(),
            list(
                number(),
                vec![
                    effect("fresh_seed", &[]),
                    effect("fresh_seed", &[]),
                    effect("now_ms", &[]),
                ],
            ),
        ),
        (
            "Main",
            json!(["clock", "random"]),
            &none,
            json!([["cities", texts.clone()]]),
            json!({"t": "List", "of": numbers()}),
            local("reports"),
        ),
        (
            "Stamp",
            json!(["clock"]),
            &none,
            json!([]),
            number(),
            effect("now_ms", &[]),
        ),
        (
            "Both",
            json!(["clock", "random"]),
            &none,
            json!([["c", text_type()]]),
            json!({"t": "List", "of": numbers()}),
            list(numbers(), vec![local("w"), list(number(), vec![local("s")])]),
        ),
        (
            "Add",
            json!([]),
            &none,
            json!([["n", number()]]),
            number(),
            binary("add", input("n"), literal(1)),
        ),
        (
            "Read",
            json!(["read"]),
            &none,
            json!([["n", number()]]),
            optional_text.clone(),
            effect("read_text", &[text("data/a")]),
        ),
        (
            "Get",
            json!(["fetch"]),
            &fetched,
            json!([["n", number()]]),
            optional_text.clone(),
            effect("fetch_text", &[text("https://example.test/a")]),
        ),
        (
            "Reads",
            json!(["read"]),
            &none,
            json!([["xs", numbers()]]),
            json!({"t": "List", "of": optional_text.clone()}),
            local("ys"),
        ),
        (
            "SaveTwo",
            json!(["write"]),
            &files,
            json!([["t", text_type()]]),
            json!({"t": "List", "of": file_type()}),
            list(
                file_type(),
                vec![
                    output_file(text("out/new/b.txt"), input("t")),
                    output_file(text("out/a.txt"), input("t")),
                ],
            ),
        ),
        (
            "ReadBack",
            json!(["read"]),
            &files,
            json!([["files", {"t": "List", "of": file_type()}]]),
            json!({"t": "Optional", "of": text_type()}),
            effect("read_text", &[text("out/a.txt")]),
        ),
        (
            "Commit",
            json!(["read", "write"]),
            &files,
            json!([["t", text_type()]]),
            json!({"t": "Optional", "of": text_type()}),
            local("r"),
        ),
        (
            "Fail",
            json!([]),
            &none,
            json!([["n", number()]]),
            number(),
            binary("div", literal(1), input("n")),
        ),
        (
            "Doomed",
            json!(["write"]),
            &files,
            json!([["t", text_type()]]),
            number(),
            literal(1),
        ),
        (
            "SaveText",
            json!(["write"]),
            &files,
            json!([["t", text_type()]]),
            file_type(),
            output_file(text("out/d.txt"), input("t")),
        ),
        (
            "Twice",
            json!(["write"]),
            &files,
            json!([["a", text_type()], ["b", text_type()]]),
            number(),
            literal(1),
        ),
        (
            "SavePath",
            json!(["write"]),
            &files,
            json!([["p", text_type()]]),
            file_type(),
            output_file(input("p"), text("x")),
        ),
        (
            "SaveAll",
            json!(["write"]),
            &files,
            json!([["ps", texts.clone()]]),
            json!({"t": "List", "of": file_type()}),
            local("files"),
        ),
        (
            "ReadTwice",
            json!(["read"]),
            &none,
            json!([["n", number()]]),
            json!({"t": "List", "of": optional_text.clone()}),
            list(
                optional_text.clone(),
                vec![
                    effect("read_text", &[text("data/a")]),
                    effect("read_text", &[text("data/b")]),
                ],
            ),
        ),
        (
            "Gets",
            json!(["fetch"]),
            &fetched,
            json!([["xs", numbers()]]),
            json!({"t": "List", "of": optional_text.clone()}),
            local("ys"),
        ),
    ];
    for (goal, effects, types, inputs, output, body) in goals {
        let calls = velme_check::calls(&program, goal_id(&program, goal)).expect("calls");
        let ir = json!({"ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": goal,
            "effects": effects, "types": types, "domains": {}, "inputs": inputs, "output": output, "calls": calls,
            "body": body});
        install(&dir, FILE, &program, &ir.to_string());
    }
    (dir, program)
}

/// Runs `goal` of the project at `dir` on `inputs`.
fn run(dir: &Path, program: &Program, goal: &str, inputs: Vec<Value>, options: Options) -> GoalRun {
    let id = goal_id(program, goal);
    let lock = Lock::require(dir).expect("lock");
    let registry = Registry::load(program, id, FILE, &lock, &Store::new(dir)).expect("registry");
    run_goal(program, id, SOURCE, &registry, inputs, options)
}

/// The effect config of a `velme.toml` holding `toml`.
fn config(toml: &str) -> EffectConfig {
    ProjectConfig::parse(toml, "velme.toml")
        .expect("a valid config")
        .effects
}

/// Options whose effects reach what `toml` grants in the project at `dir`, seeded with 7 at the clock reading 1234.
fn effects(dir: &Path, toml: &str) -> Options {
    Options::default().with_effects(Arc::new(Grants::new(config(toml), dir.to_path_buf())), 7, 1234)
}

fn n(value: u64) -> Value {
    Value::Number(Number::from(value))
}

fn texts(values: &[&str]) -> Value {
    Value::list(values.iter().map(|t| Value::text(t)).collect())
}

/// The code of the first diagnostic of `run`'s failure.
fn code(run: &GoalRun) -> Code {
    run.result().expect_err("the run fails")[0].code
}

/// A trace with its timing fields and `stopped_by` left out, which may differ between runs (`runtime/30` §8).
fn stable(value: &Json) -> Json {
    match value {
        Json::Object(fields) => Json::Object(
            fields
                .iter()
                .filter(|(k, _)| !k.ends_with("_us") && *k != "stopped_by")
                .map(|(k, v)| (k.clone(), stable(v)))
                .collect(),
        ),
        Json::Array(items) => Json::Array(items.iter().map(stable).collect()),
        other => other.clone(),
    }
}

/// The derivation of `language/14` §6, written out: BLAKE3 of the canonical document, first 8 bytes little-endian,
/// shifted right by 1.
fn derived(canonical: &str) -> u64 {
    let hash = blake3::hash(canonical.as_bytes());
    u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap()) >> 1
}

#[test]
fn ac_blt_29_fresh_seed_is_the_derivation_over_path_and_ordinal() {
    let (dir, program) = fixture("seed");
    let options = effects(&dir, "[effects]\nclock = true\nrandom = true\n");
    let run = run(&dir, &program, "Main", vec![texts(&["paris", "oslo"])], options);
    let Value::List(reports) = run.result().expect("the run succeeds") else {
        panic!("a list")
    };
    let expected = |path: &str, k: u64| n(derived(&format!(r#"{{"n":{k},"path":{path},"run_seed":7}}"#)));
    // The second iteration of `reports = for c in cities: Weather(c)` hashes `["reports", 1]`, its first call ordinal 0.
    assert_eq!(
        reports[0],
        Value::list(vec![
            expected(r#"["reports",0]"#, 0),
            expected(r#"["reports",0]"#, 1),
            n(1234)
        ])
    );
    assert_eq!(
        reports[1],
        Value::list(vec![
            expected(r#"["reports",1]"#, 0),
            expected(r#"["reports",1]"#, 1),
            n(1234)
        ])
    );
    let path = [InvocationStep::Binding("reports".into()), InvocationStep::Index(1)];
    assert_eq!(n(fresh_seed(7, &path, 0).unwrap()), expected(r#"["reports",1]"#, 0));
    let seeds: std::collections::BTreeSet<String> = reports
        .iter()
        .flat_map(|r| match r {
            Value::List(items) => items[..2].iter().map(|v| format!("{v:?}")).collect::<Vec<_>>(),
            _ => panic!("a list"),
        })
        .collect();
    assert_eq!(
        seeds.len(),
        4,
        "two calls of one invocation and two iterations all differ"
    );
    // The root is `[]`, and every value is in [0, 2⁶³).
    assert_eq!(
        fresh_seed(7, &[], 0),
        Some(derived(r#"{"n":0,"path":[],"run_seed":7}"#))
    );
    // F11: one value pinned, so the derivation can't drift with the canonical form it hashes.
    assert_eq!(fresh_seed(7, &[], 0), Some(GOLDEN));
    assert!(fresh_seed(u64::MAX, &path, u64::MAX).unwrap() < 1 << 63);
}

#[test]
fn ac_run_40_one_seed_gives_one_run_and_the_clock_is_read_once() {
    let (dir, program) = fixture("same_seed");
    let toml = "[effects]\nclock = true\nrandom = true\n";
    let first = run(
        &dir,
        &program,
        "Main",
        vec![texts(&["a", "b", "c"])],
        effects(&dir, toml).with_jobs(1),
    );
    let second = run(
        &dir,
        &program,
        "Main",
        vec![texts(&["a", "b", "c"])],
        effects(&dir, toml).with_jobs(8),
    );
    assert_eq!(first.result().expect("ok"), second.result().expect("ok"));
    assert_eq!(
        stable(&first.trace(FILE).to_json()),
        stable(&second.trace(FILE).to_json())
    );
    // Concurrent goals' first `fresh_seed()` differ.
    let Value::List(reports) = first.result().expect("ok") else {
        panic!("a list")
    };
    let firsts: Vec<&Value> = reports
        .iter()
        .map(|r| match r {
            Value::List(items) => &items[0],
            _ => panic!(),
        })
        .collect();
    assert!(firsts[0] != firsts[1] && firsts[1] != firsts[2] && firsts[0] != firsts[2]);
    let other = Options::default().with_effects(Arc::new(Grants::new(config(toml), dir.clone())), 8, 1234);
    let third = run(&dir, &program, "Main", vec![texts(&["a", "b", "c"])], other);
    assert_ne!(first.result().expect("ok"), third.result().expect("ok"));
}

#[test]
fn ac_blt_30_every_now_ms_of_a_run_in_any_goal_is_one_value() {
    let (dir, program) = fixture("clock");
    let options = effects(&dir, "[effects]\nclock = true\nrandom = true\n");
    let run = run(&dir, &program, "Both", vec![Value::text("x")], options);
    let Value::List(parts) = run.result().expect("ok") else {
        panic!("a list")
    };
    let (Value::List(weather), Value::List(stamp)) = (&parts[0], &parts[1]) else {
        panic!("lists")
    };
    assert_eq!(weather[2], n(1234));
    assert_eq!(stamp[0], n(1234));
}

#[test]
fn ac_run_43_a_pure_goal_is_the_same_with_any_seed_on_any_day() {
    let (dir, program) = fixture("pure");
    let toml = "[effects]\nclock = true\nrandom = true\n";
    let grants = || Arc::new(Grants::new(config(toml), dir.clone()));
    let a = run(
        &dir,
        &program,
        "Add",
        vec![n(1)],
        Options::default().with_effects(grants(), 1, 0),
    );
    let b = run(
        &dir,
        &program,
        "Add",
        vec![n(1)],
        Options::default().with_effects(grants(), 99, 4_102_444_800_000),
    );
    assert_eq!(a.result().expect("ok"), b.result().expect("ok"));
    let trace = stable(&a.trace(FILE).to_json());
    assert_eq!(trace, stable(&b.trace(FILE).to_json()));
    assert!(trace.get("run_seed").is_none(), "a pure run records no seed");
    // A run with `random` in its subtree records the seed it derives from (`tooling/40` §2.1).
    let random = run(
        &dir,
        &program,
        "Main",
        vec![texts(&["a"])],
        Options::default().with_effects(grants(), 99, 0),
    );
    assert_eq!(random.trace(FILE).to_json()["run_seed"], json!(99));
}

/// Runs `Reads` over `items` reads with `handler`, at most `read_max_ops` of them, on `jobs` workers.
fn reads(
    dir: &Path,
    program: &Program,
    handler: &Arc<StubEffectHandler>,
    items: u64,
    max: u64,
    jobs: usize,
) -> GoalRun {
    let mut options = kept(Options {
        effects: handler.clone(),
        ..Options::default()
    })
    .with_jobs(jobs);
    options.effect_limits.read_max_ops = max;
    run(
        dir,
        program,
        "Reads",
        vec![Value::list((0..items).map(n).collect())],
        options,
    )
}

#[test]
fn ac_run_28_the_257th_read_stops_the_run_and_is_never_performed() {
    let (dir, program) = fixture("read_max_ops");
    let mut expected = None;
    for jobs in [1, 8] {
        let handler = Arc::new(StubEffectHandler::new(Ok(Value::text("x"))));
        let stopped = reads(&dir, &program, &handler, 300, 256, jobs);
        let errors = stopped.result().expect_err("past read_max_ops");
        assert_eq!(errors[0].code, Code::RunLimitExceeded);
        assert!(errors[0].notes.is_empty());
        assert_eq!(stopped.stopped_by.as_ref().map(|s| s.0.as_str()), Some("read_max_ops"));
        // Neither the 257th nor any later operation reached the handler.
        assert_eq!(handler.calls().len(), 256, "jobs {jobs}");
        let trace = stable(&stopped.trace(FILE).to_json());
        assert_eq!(trace["stopped"], true);
        assert_eq!(trace["goal"]["calls"], json!([]));
        let seen = (errors[0].message.clone(), trace);
        match &expected {
            Some(expected) => assert_eq!(&seen, expected),
            None => expected = Some(seen),
        }
    }
    // Exactly the default is fine, and a project raising the limit lets the same run through.
    let handler = Arc::new(StubEffectHandler::new(Ok(Value::text("x"))));
    assert!(reads(&dir, &program, &handler, 256, 256, 8).result().is_ok());
    let handler = Arc::new(StubEffectHandler::new(Ok(Value::text("x"))));
    assert!(reads(&dir, &program, &handler, 300, 300, 8).result().is_ok());
    assert_eq!(handler.calls().len(), 300);
    assert_eq!(
        config("[effects.limits]\nread_max_ops = 300\n").limits["read_max_ops"],
        300
    );
    let above = ProjectConfig::parse("[effects.limits]\nread_max_ops = 10001\n", "velme.toml").expect_err("ceiling");
    assert_eq!(above.code, Code::InvalidInput);
}

/// A clock that moves only when told to.
#[derive(Debug, Default)]
struct FakeClock(AtomicU64);

impl Clock for FakeClock {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}

/// A handler that takes `seconds` of the fake clock to answer each call with `answer`, counting the calls.
#[derive(Debug)]
struct Slow {
    clock: Arc<FakeClock>,
    seconds: u64,
    answer: Value,
    calls: AtomicU64,
}

impl Slow {
    fn new(clock: &Arc<FakeClock>, seconds: u64, answer: Value) -> Slow {
        Slow {
            clock: Arc::clone(clock),
            seconds,
            answer,
            calls: AtomicU64::new(0),
        }
    }
}

impl EffectHandler for Slow {
    fn perform_with_stop(
        &self,
        _: &[InvocationStep],
        _: u64,
        _: &str,
        _: &[Value],
        _: &StopCheck<'_>,
    ) -> EffectOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.clock.0.fetch_add(self.seconds, Ordering::SeqCst);
        EffectOutcome {
            result: Ok(self.answer.clone()),
            retries: 0,
            proxied: false,
        }
    }
}

/// Options running on `clock` with `handler` answering.
fn slow(clock: &Arc<FakeClock>, handler: &Arc<Slow>) -> Options {
    Options {
        clock: clock.clone(),
        effects: handler.clone(),
        ..Options::default()
    }
}

#[test]
fn r_run_32_time_waiting_on_a_fetch_is_not_watched() {
    let (dir, program) = fixture("watchdog");
    let clock = Arc::new(FakeClock::default());
    let handler = Arc::new(Slow::new(&clock, 400, Value::text("page")));
    // Four fetches of 400 s each, far past `max_wall_clock` (300 s), none of it counted when `Gets` checks the
    // watchdog before its body.
    let done = run(
        &dir,
        &program,
        "Gets",
        vec![Value::list((0..4).map(n).collect())],
        slow(&clock, &handler),
    );
    assert_eq!(
        done.result().expect("not stopped by the watchdog"),
        Value::list(vec![Value::text("page"); 4])
    );
    assert_eq!(clock.now(), Duration::from_secs(1600));
    // Time outside effects still counts.
    let late = Options {
        clock: Arc::new(Ticking::default()),
        max_wall_clock: Duration::from_secs(0),
        ..Options::default()
    };
    assert_eq!(code(&run(&dir, &program, "Add", vec![n(1)], late)), Code::Timeout);
}

/// P4 gate F2: only a fetch pauses the watchdog. A read that blocks counts toward `max_wall_clock` (INV-5), and once the
/// watchdog has fired the run performs no further operation: `ReadTwice`'s second read never reaches the handler.
#[test]
fn p4_gate_f2_a_slow_read_is_watched_and_nothing_is_performed_after_the_timeout() {
    let (dir, program) = fixture("watchdog_read");
    let clock = Arc::new(FakeClock::default());
    let handler = Arc::new(Slow::new(&clock, 400, Value::text("x")));
    let timed_out = run(&dir, &program, "ReadTwice", vec![n(0)], slow(&clock, &handler));
    assert_eq!(code(&timed_out), Code::Timeout);
    assert_eq!(handler.calls.load(Ordering::SeqCst), 1);
    assert!(timed_out.stopped_by.is_none());
    // So are the clock and random operations: `Weather`'s first `fresh_seed` takes the run past its time.
    let clock = Arc::new(FakeClock::default());
    let handler = Arc::new(Slow::new(&clock, 400, n(1)));
    assert_eq!(
        code(&run(
            &dir,
            &program,
            "Weather",
            vec![Value::text("x")],
            slow(&clock, &handler)
        )),
        Code::Timeout
    );
    assert_eq!(handler.calls.load(Ordering::SeqCst), 1);
}

/// P4 gate F2: a timed-out run whose next operation would have passed a run counter is a timeout (VL0603): the
/// operation isn't counted, so no counter stops the run. A counter reached before the timeout is still VL0611.
#[test]
fn p4_gate_f2_a_timeout_is_never_reported_as_a_counter_stop() {
    let (dir, program) = fixture("watchdog_counter");
    for (seconds, expected, stopped_by) in [
        (400, Code::Timeout, None),
        (100, Code::RunLimitExceeded, Some("read_max_ops")),
    ] {
        let clock = Arc::new(FakeClock::default());
        let handler = Arc::new(Slow::new(&clock, seconds, Value::text("x")));
        let mut options = slow(&clock, &handler);
        options.effect_limits.read_max_ops = 1;
        let done = run(&dir, &program, "ReadTwice", vec![n(0)], options);
        assert_eq!(code(&done), expected, "{seconds} s");
        assert_eq!(
            done.stopped_by.as_ref().map(|s| s.0.as_str()),
            stopped_by,
            "{seconds} s"
        );
        assert_eq!(handler.calls.load(Ordering::SeqCst), 1, "{seconds} s");
    }
}

/// A clock that moves one second every time it is read.
#[derive(Debug, Default)]
struct Ticking(AtomicU64);

impl Clock for Ticking {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.fetch_add(1, Ordering::SeqCst))
    }
}

// ---- reading (`tooling/41` R-SEC-14, `language/14` §6) ----

/// The real handler of a run in `dir` granted what `toml` says.
fn handler(dir: &Path, toml: &str) -> RealEffectHandler {
    RealEffectHandler::new(Arc::new(Grants::new(config(toml), dir.to_path_buf())), 7, 1234)
}

fn perform(handler: &RealEffectHandler, op: &str, path: &str) -> Result<Value, Failure> {
    handler.perform(&[], 0, op, &[Value::text(path)])
}

/// The code `result` failed with.
fn failed(result: Result<Value, Failure>) -> Code {
    result.expect_err("the operation fails").code()
}

/// A fresh project directory for a test of the handler alone, with `files` written in it.
fn tree(test: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("local_effects_fs")
        .join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("project directory");
    for (path, bytes) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        std::fs::write(path, bytes).expect("file");
    }
    dir
}

#[test]
fn ac_sec_10_dotdot_and_paths_outside_the_read_grant_are_out_of_scope() {
    let dir = tree(
        "read_scope",
        &[("data/a.txt", b"a"), ("secret.txt", b"s"), ("data/sub/b.txt", b"b")],
    );
    let reader = handler(&dir, "[effects]\nread = [\"data\"]\n");
    for path in [
        "data/../secret.txt",
        "../secret.txt",
        "secret.txt",
        "other/a.txt",
        "data\\a.txt",
        "/data/a.txt",
        "dat/a.txt",
        "",
        &format!("data/{}", "x".repeat(1020)),
    ] {
        assert_eq!(
            failed(perform(&reader, "read_text", path)),
            Code::EffectOutOfScope,
            "{path}"
        );
        assert_eq!(
            failed(perform(&reader, "list_files", path)),
            Code::EffectOutOfScope,
            "{path}"
        );
    }
    let refused = perform(&reader, "read_text", "data/../secret.txt").expect_err("refused");
    assert_eq!(
        refused.diagnostic("Peek", velme_diagnostics::Span::default()).message,
        "`Peek` tried to read `data/../secret.txt`, which this project doesn't allow: a path can't contain `..`."
    );
    // Inside the grant: read in the grant's form, `.` and empty components dropped.
    assert_eq!(
        perform(&reader, "read_text", "data/a.txt").expect("read"),
        Value::text("a")
    );
    assert_eq!(
        perform(&reader, "read_text", "data/./sub//b.txt").expect("read"),
        Value::text("b")
    );
}

#[test]
fn language_14_read_text_and_list_files_semantics() {
    let big = vec![b'x'; 2049];
    let dir = tree(
        "read_semantics",
        &[
            ("data/b.txt", b"bee"),
            ("data/a.txt", b"a"),
            ("data/Z.txt", b"z"),
            ("data/sub/c.txt", b"c"),
            ("data/big.txt", &big),
            ("data/latin1.txt", &[0xe9]),
        ],
    );
    let reader = handler(
        &dir,
        "[effects]\nread = [\"data\"]\n[effects.limits]\nread_max_bytes = \"2 KiB\"\n",
    );
    assert_eq!(
        perform(&reader, "read_text", "data/missing.txt").expect("missing"),
        Value::Nothing
    );
    assert_eq!(
        perform(&reader, "read_text", "data/nowhere/x.txt").expect("missing"),
        Value::Nothing
    );
    assert_eq!(
        perform(&reader, "read_text", "data/b.txt/x").expect("not a directory"),
        Value::Nothing
    );
    let too_big = perform(&reader, "read_text", "data/big.txt").expect_err("past read_max_bytes");
    let diagnostic = too_big.diagnostic("Load", velme_diagnostics::Span::default());
    assert_eq!(diagnostic.code, Code::EffectFailed);
    assert_eq!(
        diagnostic.message,
        "`Load` couldn't read `data/big.txt`: it's bigger than `read_max_bytes` (2 KiB)."
    );
    assert!(diagnostic.help.as_deref().is_some_and(|h| h.contains("read_max_bytes")));
    // p7b_g8_r3_read_reason_parity: pin the original native VL0608 text.
    for (path, reason) in [
        ("data/latin1.txt", "it isn't UTF-8 text"),
        (
            "data/sub",
            "it isn't a regular file (only regular files are read, never a FIFO, device, socket or directory)",
        ),
        ("data", "it's a directory, not a file"),
    ] {
        let error = perform(&reader, "read_text", path).expect_err("invalid file");
        assert_eq!(error.code(), Code::EffectFailed);
        let diagnostic = error.diagnostic("Load", velme_diagnostics::Span::default());
        assert_eq!(diagnostic.message, format!("`Load` couldn't read `{path}`: {reason}."));
        assert!(diagnostic.help.is_none());
    }
    // Regular files directly in the directory, in byte order, as paths in the grant's form.
    assert_eq!(
        perform(&reader, "list_files", "data/").expect("listed"),
        texts(&[
            "data/Z.txt",
            "data/a.txt",
            "data/b.txt",
            "data/big.txt",
            "data/latin1.txt"
        ])
    );
    assert_eq!(
        perform(&reader, "list_files", "data/sub").expect("listed"),
        texts(&["data/sub/c.txt"])
    );
    assert_eq!(
        failed(perform(&reader, "list_files", "data/missing")),
        Code::EffectFailed
    );
    assert_eq!(failed(perform(&reader, "list_files", "data/a.txt")), Code::EffectFailed);
    // `fetch` exists since P4n; this grant has no hosts, so it is refused before any lookup.
    assert!(matches!(
        perform(&reader, "fetch", "https://example.com")
            .expect_err("no fetch grant")
            .error,
        Error::EffectOutOfScope(_)
    ));
}

#[cfg(unix)]
#[test]
fn ac_run_31_a_fifo_in_the_grant_is_vl0608_without_blocking() {
    let dir = tree("fifo", &[("data/a.txt", b"a")]);
    let made = velme_test_support::scrub::test_command("mkfifo")
        .arg(dir.join("data/pipe"))
        .status()
        .expect("mkfifo runs");
    assert!(made.success());
    // The entry check sees the FIFO directly. A followed link reaches the open handle check.
    std::os::unix::fs::symlink("pipe", dir.join("data/link")).expect("link to pipe");
    let reader = handler(
        &dir,
        "[effects]\nread = [\"data\"]\n[effects.options]\nread_follow_symlinks = true\n",
    );
    for path in ["data/pipe", "data/link"] {
        let fifo = perform(&reader, "read_text", path).expect_err("not a regular file");
        assert_eq!(fifo.code(), Code::EffectFailed);
        let diagnostic = fifo.diagnostic("G", velme_diagnostics::Span::default());
        assert_eq!(
            diagnostic.message,
            format!(
                "`G` couldn't read `{path}`: it isn't a regular file (only regular files are read, never a FIFO, device, socket or directory)."
            )
        );
        assert!(diagnostic.help.is_none());
    }
    assert_eq!(
        perform(&reader, "list_files", "data").expect("listed"),
        texts(&["data/a.txt"])
    );
}

#[cfg(unix)]
#[test]
fn ac_sec_11_read_links_are_followed_only_by_the_option_and_only_into_read_grants() {
    use std::os::unix::fs::symlink;
    let dir = tree(
        "read_links",
        &[("data/a.txt", b"a"), ("more/m.txt", b"m"), ("secret/s.txt", b"s")],
    );
    symlink(dir.join("secret/s.txt"), dir.join("data/out.txt")).expect("link");
    symlink(dir.join("more/m.txt"), dir.join("data/in.txt")).expect("link");
    symlink(dir.join("secret"), dir.join("data/outdir")).expect("link");
    symlink(dir.join("more"), dir.join("data/indir")).expect("link");
    let closed = handler(&dir, "[effects]\nread = [\"data\", \"more\"]\n");
    for path in ["data/out.txt", "data/in.txt", "data/outdir/s.txt", "data/indir/m.txt"] {
        assert_eq!(
            failed(perform(&closed, "read_text", path)),
            Code::EffectOutOfScope,
            "{path}"
        );
    }
    assert_eq!(
        perform(&closed, "list_files", "data").expect("listed"),
        texts(&["data/a.txt"])
    );
    let open = handler(
        &dir,
        "[effects]\nread = [\"data\", \"more\"]\n[effects.options]\nread_follow_symlinks = true\n",
    );
    assert_eq!(
        perform(&open, "read_text", "data/in.txt").expect("followed"),
        Value::text("m")
    );
    assert_eq!(
        perform(&open, "read_text", "data/indir/m.txt").expect("followed"),
        Value::text("m")
    );
    assert_eq!(
        failed(perform(&open, "read_text", "data/out.txt")),
        Code::EffectOutOfScope
    );
    assert_eq!(
        failed(perform(&open, "read_text", "data/outdir/s.txt")),
        Code::EffectOutOfScope
    );
    assert_eq!(
        perform(&open, "list_files", "data").expect("listed"),
        texts(&["data/a.txt", "data/in.txt"])
    );
}

/// P4l architect finding F8 (D-200): a relative grant's own components are walked from the project root without
/// following links, so a committed `data -> outside` is never project data, even with `read_follow_symlinks`.
#[cfg(unix)]
#[test]
fn p4l_arch_f8_a_linked_grant_directory_is_not_project_read() {
    use std::os::unix::fs::symlink;
    let outside = tree("linked_grant_outside", &[("s.txt", b"s")]);
    let dir = tree("linked_grant", &[]);
    symlink(&outside, dir.join("data")).expect("link");
    for toml in [
        "[effects]\nread = [\"data\"]\n",
        "[effects]\nread = [\"data\"]\n[effects.options]\nread_follow_symlinks = true\n",
    ] {
        let reader = handler(&dir, toml);
        assert_eq!(
            failed(perform(&reader, "read_text", "data/s.txt")),
            Code::EffectOutOfScope,
            "{toml}"
        );
        assert_eq!(
            failed(perform(&reader, "list_files", "data")),
            Code::EffectOutOfScope,
            "{toml}"
        );
    }
}

// ---- writing (`runtime/30` R-RUN-33, R-RUN-34) ----

const WRITE: &str = "[effects]\nwrite = [\"out\"]\nread = [\"out\"]\n";

/// The file at `path` under `dir`, if there is one.
fn content(dir: &Path, path: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(path)).ok()
}

/// The names in `dir/out`, temporary files included.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.join("out"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn ac_run_32_staged_files_are_saved_after_the_run_in_staging_order() {
    let mut saved = None;
    for jobs in [1, 8] {
        let (dir, program) = fixture(&format!("commit_{jobs}"));
        std::fs::create_dir_all(dir.join("out")).expect("out");
        std::fs::write(dir.join("out/a.txt"), "old").expect("an existing file");
        let options = effects(&dir, WRITE).with_jobs(jobs);
        let done = run(&dir, &program, "Commit", vec![Value::text("new")], options);
        // A read in the same run never sees its writes: they are committed only once the whole run succeeded.
        assert_eq!(done.result().expect("ok"), Value::text("old"));
        assert_eq!(
            content(&dir, "out/a.txt").as_deref(),
            Some("new"),
            "an existing file is replaced"
        );
        assert_eq!(
            content(&dir, "out/new/b.txt").as_deref(),
            Some("new"),
            "a missing directory is made"
        );
        assert_eq!(names(&dir), ["a.txt", "new"], "no temporary file is left");
        // The output's type order, not path order.
        assert_eq!(done.saved, ["out/new/b.txt", "out/a.txt"]);
        match &saved {
            Some(saved) => assert_eq!(&done.saved, saved),
            None => saved = Some(done.saved.clone()),
        }
    }
}

#[test]
fn p6s_gate_b_large_existing_files_do_not_count_against_the_write_quota() {
    let (dir, program) = fixture("p6s_gate_b_write_quota");
    std::fs::create_dir_all(dir.join("out/new")).expect("output directories");
    let paths = ["out/new/b.txt", "out/a.txt"];
    for path in paths {
        std::fs::File::create(dir.join(path))
            .expect("existing file")
            .set_len(1 << 20)
            .expect("old output larger than the quota");
    }
    let toml = format!("{WRITE}[effects.limits]\nwrite_max_bytes = \"2 B\"\n");
    let grants = Grants::new(config(&toml), dir.clone())
        .with_host_files(Arc::new(HostFiles::beside_config(Some(&dir.join("config.toml")))));
    let done = run(
        &dir,
        &program,
        "SaveTwo",
        vec![Value::text("x")],
        Options::default().with_effects(Arc::new(grants), 7, 1234),
    );
    done.result().expect("two bytes fit the quota exactly");
    assert_eq!(done.saved, paths);
    for path in paths {
        assert_eq!(content(&dir, path).as_deref(), Some("x"));
    }
    assert_eq!(names(&dir), ["a.txt", "new"]);
    assert_eq!(std::fs::read_dir(dir.join("out/new")).expect("out/new").count(), 1);
}

#[test]
fn ac_run_32_a_run_whose_later_sibling_fails_writes_nothing() {
    let (dir, program) = fixture("doomed");
    let failed = run(&dir, &program, "Doomed", vec![Value::text("new")], effects(&dir, WRITE));
    assert_eq!(code(&failed), Code::ArithmeticError);
    assert!(failed.saved.is_empty());
    assert!(!dir.join("out").exists(), "nothing written, no directory made");
}

#[cfg(unix)]
#[test]
fn ac_run_32_a_link_at_a_staged_path_is_refused_at_commit_and_nothing_is_written() {
    use std::os::unix::fs::symlink;
    let (dir, program) = fixture("commit_link");
    let outside = tree("commit_link_outside", &[("target.txt", b"keep")]);
    std::fs::create_dir_all(dir.join("out")).expect("out");
    symlink(outside.join("target.txt"), dir.join("out/a.txt")).expect("link");
    let refused = run(
        &dir,
        &program,
        "SaveTwo",
        vec![Value::text("new")],
        effects(&dir, WRITE),
    );
    let errors = refused.result().expect_err("refused at commit");
    assert_eq!(errors[0].code, Code::EffectOutOfScope);
    assert_eq!(
        errors[0].message,
        "`SaveTwo` tried to save `out/a.txt`, which this project doesn't allow: it goes through a symbolic link, and \
         `write_follow_symlinks` is off."
    );
    assert!(refused.saved.is_empty());
    assert_eq!(content(&outside, "target.txt").as_deref(), Some("keep"));
    assert_eq!(names(&dir), ["a.txt"], "out/new and every temporary file are removed");
    assert!(
        std::fs::symlink_metadata(dir.join("out/a.txt"))
            .expect("still there")
            .file_type()
            .is_symlink()
    );
}

#[test]
fn ac_run_33_same_text_twice_is_saved_once_and_different_texts_conflict() {
    let (dir, program) = fixture("conflict");
    let same = run(
        &dir,
        &program,
        "Twice",
        vec![Value::text("x"), Value::text("x")],
        effects(&dir, WRITE),
    );
    assert!(same.result().is_ok());
    assert_eq!(same.saved, ["out/d.txt"]);
    assert_eq!(content(&dir, "out/d.txt").as_deref(), Some("x"));
    std::fs::remove_dir_all(dir.join("out")).expect("cleared");
    let different = run(
        &dir,
        &program,
        "Twice",
        vec![Value::text("x"), Value::text("y")],
        effects(&dir, WRITE),
    );
    let errors = different.result().expect_err("a conflict");
    assert_eq!(errors[0].code, Code::WriteConflict);
    assert_eq!(
        errors[0].message,
        "Different texts were saved to `out/d.txt`, so nothing was saved."
    );
    assert!(different.saved.is_empty());
    assert!(!dir.join("out").exists());
}

#[test]
fn ac_run_34_staging_past_the_write_limits_is_vl0611_and_writes_nothing() {
    let (dir, program) = fixture("write_limits");
    for (limits, key) in [
        ("write_max_files = 1", "write_max_files"),
        ("write_max_bytes = \"5 B\"", "write_max_bytes"),
    ] {
        let toml = format!("{WRITE}[effects.limits]\n{limits}\n");
        let stopped = run(
            &dir,
            &program,
            "SaveTwo",
            vec![Value::text("abc")],
            effects(&dir, &toml),
        );
        assert_eq!(code(&stopped), Code::RunLimitExceeded, "{key}");
        assert_eq!(stopped.stopped_by.as_ref().map(|s| s.0.as_str()), Some(key));
        assert!(stopped.saved.is_empty());
        assert!(!dir.join("out").exists(), "{key}");
    }
    // Two files of 3 bytes fit 2 files and 6 bytes exactly.
    let toml = format!("{WRITE}[effects.limits]\nwrite_max_files = 2\nwrite_max_bytes = \"6 B\"\n");
    assert!(
        run(
            &dir,
            &program,
            "SaveTwo",
            vec![Value::text("abc")],
            effects(&dir, &toml)
        )
        .result()
        .is_ok()
    );
}

/// P4 gate F1 (D-206): a root returning its `for` children's files stages each again, and the write counters count
/// distinct files, so three files fit `write_max_files = 3` and their three bytes `write_max_bytes = 3 B`.
#[test]
fn p4_gate_f1_files_an_ancestor_stages_again_count_once() {
    let (dir, program) = fixture("write_distinct");
    let toml = format!("{WRITE}[effects.limits]\nwrite_max_files = 3\nwrite_max_bytes = \"3 B\"\n");
    let done = run(
        &dir,
        &program,
        "SaveAll",
        vec![texts(&["out/a.txt", "out/b.txt", "out/c.txt"])],
        effects(&dir, &toml),
    );
    assert!(done.result().is_ok(), "{:?}", done.result());
    assert_eq!(done.saved, ["out/a.txt", "out/b.txt", "out/c.txt"]);
    // A fourth distinct file is still past the limit.
    std::fs::remove_dir_all(dir.join("out")).expect("cleared");
    let four = texts(&["out/a.txt", "out/b.txt", "out/c.txt", "out/d.txt"]);
    let stopped = run(&dir, &program, "SaveAll", vec![four], effects(&dir, &toml));
    assert_eq!(code(&stopped), Code::RunLimitExceeded);
    assert!(!dir.join("out").exists());
}

/// P4 gate F1 (D-206): one path staged with two texts is one file, so at `write_max_files = 1` it reaches the commit's
/// conflict (VL0612) instead of the limit; the second text's bytes still count, and an identical text is free.
#[test]
fn p4_gate_f1_one_path_with_two_texts_at_the_file_limit_is_a_conflict() {
    let (dir, program) = fixture("write_distinct_conflict");
    let toml = format!("{WRITE}[effects.limits]\nwrite_max_files = 1\n");
    let different = run(
        &dir,
        &program,
        "Twice",
        vec![Value::text("x"), Value::text("y")],
        effects(&dir, &toml),
    );
    assert_eq!(code(&different), Code::WriteConflict);
    assert!(different.stopped_by.is_none());
    assert!(!dir.join("out").exists());
    let toml = format!("{WRITE}[effects.limits]\nwrite_max_files = 1\nwrite_max_bytes = \"1 B\"\n");
    let bytes = run(
        &dir,
        &program,
        "Twice",
        vec![Value::text("x"), Value::text("y")],
        effects(&dir, &toml),
    );
    assert_eq!(bytes.stopped_by.as_ref().map(|s| s.0.as_str()), Some("write_max_bytes"));
    let same = run(
        &dir,
        &program,
        "Twice",
        vec![Value::text("x"), Value::text("x")],
        effects(&dir, &toml),
    );
    assert!(same.result().is_ok(), "{:?}", same.result());
    assert_eq!(same.saved, ["out/d.txt"]);
}

#[test]
fn ac_sec_10_protected_and_escaping_write_paths_are_refused_at_staging() {
    let (dir, program) = fixture("write_scope");
    let protected =
        "a goal can never save Velme's own files (`velme.toml`, `velme.lock`, `.velme/` or a `*.velme` file)";
    let outside = "it isn't inside a directory granted to `write` in `velme.toml`";
    for (path, reason) in [
        ("out/velme.toml", protected),
        ("out/VELME.LOCK", protected),
        ("out/VELME.LOC\u{212a}", protected),
        ("out/.Velme/x", protected),
        ("out/a.VeLmE", protected),
        ("out/../x.txt", "a path can't contain `..`"),
        ("other/x.txt", outside),
        ("/tmp/x.txt", outside),
        ("out", outside),
        ("velme.toml", protected),
        (
            "out/CON.txt",
            "a name ending in a dot or a space, or a device name such as `CON` or `NUL`, means something else on Windows",
        ),
        (
            "out/a\u{1b}.txt",
            "a path can't contain `\\`, `:`, `<`, `>`, `\"`, `|`, `?`, `*`, or control or invisible formatting characters",
        ),
    ] {
        let refused = run(
            &dir,
            &program,
            "SavePath",
            vec![Value::text(path)],
            effects(&dir, WRITE),
        );
        let errors = refused.result().expect_err("refused");
        assert_eq!(errors[0].code, Code::EffectOutOfScope, "{path}");
        assert_eq!(
            errors[0].message,
            format!("`SavePath` tried to save `{path}`, which this project doesn't allow: {reason}.")
        );
    }
    assert!(!dir.join("out").exists());
    assert!(!dir.join("other").exists());
}

#[cfg(unix)]
#[test]
fn ac_sec_11_write_links_are_followed_only_by_the_option_and_only_into_write_grants() {
    use std::os::unix::fs::symlink;
    let (dir, program) = fixture("write_links");
    let outside = tree("write_links_outside", &[]);
    std::fs::create_dir_all(dir.join("out")).expect("out");
    std::fs::create_dir_all(dir.join("more")).expect("more");
    symlink(&outside, dir.join("out/away")).expect("link");
    symlink(dir.join("more"), dir.join("out/near")).expect("link");
    let closed = "[effects]\nwrite = [\"out\", \"more\"]\n";
    let open = "[effects]\nwrite = [\"out\", \"more\"]\n[effects.options]\nwrite_follow_symlinks = true\n";
    for (toml, path, written) in [
        (closed, "out/away/x.txt", None),
        (closed, "out/near/x.txt", None),
        (open, "out/away/x.txt", None),
        (open, "out/near/x.txt", Some("more/x.txt")),
    ] {
        let done = run(&dir, &program, "SavePath", vec![Value::text(path)], effects(&dir, toml));
        match written {
            Some(written) => {
                assert!(done.result().is_ok(), "{path}: {:?}", done.result());
                assert_eq!(done.saved, [path]);
                assert_eq!(content(&dir, written).as_deref(), Some("x"));
            }
            None => {
                assert_eq!(code(&done), Code::EffectOutOfScope, "{toml} {path}");
                assert!(done.saved.is_empty());
            }
        }
    }
    assert!(
        std::fs::read_dir(&outside).expect("outside").next().is_none(),
        "nothing written outside"
    );
    // A linked grant directory is never followed from the project root (D-200).
    let linked = tree("write_linked_grant", &[]);
    let (dir, program) = fixture("write_linked_grant_project");
    symlink(&linked, dir.join("out")).expect("link");
    for toml in [
        WRITE,
        &format!("{WRITE}[effects.options]\nwrite_follow_symlinks = true\n"),
    ] {
        let done = run(
            &dir,
            &program,
            "SavePath",
            vec![Value::text("out/x.txt")],
            effects(&dir, toml),
        );
        assert_eq!(code(&done), Code::EffectOutOfScope, "{toml}");
    }
    assert!(std::fs::read_dir(&linked).expect("linked").next().is_none());
}

/// Without a `write` grant (`velme build` and `velme test`), nothing is staged or saved.
#[test]
fn without_a_write_grant_nothing_is_staged() {
    let (dir, program) = fixture("no_writes");
    let done = run(&dir, &program, "SaveTwo", vec![Value::text("x")], Options::default());
    assert!(done.result().is_ok());
    assert!(done.staged.is_empty() && done.saved.is_empty());
    assert!(!dir.join("out").exists());
}

/// R-SEC-14: an absolute grant is reached by absolute paths only, and a relative path never by an absolute grant.
#[test]
fn ac_sec_10_an_absolute_grant_takes_absolute_paths_inside_it() {
    let outside = tree("absolute_outside", &[("s.txt", b"s")]);
    let dir = tree("absolute", &[("s.txt", b"project")]);
    // Effect paths use `/` on every platform (D-201 refuses `\`): a Windows root is written `D:/…`.
    let root = outside.to_str().expect("UTF-8").replace('\\', "/");
    let root = root.as_str();
    let reader = handler(&dir, &format!("[effects]\nread = [{root:?}]\n"));
    assert_eq!(
        perform(&reader, "read_text", &format!("{root}/s.txt")).expect("read"),
        Value::text("s")
    );
    assert_eq!(
        perform(&reader, "list_files", root).expect("listed"),
        texts(&[&format!("{root}/s.txt")])
    );
    assert_eq!(failed(perform(&reader, "read_text", "s.txt")), Code::EffectOutOfScope);
    assert_eq!(
        failed(perform(&reader, "read_text", &format!("{root}/../s.txt"))),
        Code::EffectOutOfScope
    );
    assert_eq!(
        failed(perform(&reader, "read_text", &format!("{root}x/s.txt"))),
        Code::EffectOutOfScope
    );
}

// ---- P4q1: effect events and the record (`runtime/30` R-RUN-37, R-RUN-38, D-205) ----

use velme_runtime::{Policy, RecordMeta, RecordPolicy, execution_id_of, record_text};

/// A handler answering every call with `answer`, after `retries` retries, through a proxy or not.
#[derive(Debug)]
struct Canned {
    answer: Result<Value, Failure>,
    retries: u32,
    proxied: bool,
}

impl EffectHandler for Canned {
    fn perform_with_stop(
        &self,
        _: &[InvocationStep],
        _: u64,
        _: &str,
        _: &[Value],
        _: &StopCheck<'_>,
    ) -> EffectOutcome {
        EffectOutcome {
            result: self.answer.clone(),
            retries: self.retries,
            proxied: self.proxied,
        }
    }
}

/// `options` answering with `handler` and keeping `toml`'s `[effects.record]`.
/// Options answered by `handler` under `toml`'s record policy, keeping events for the trace and a record as `velme trace
/// --record` does.
fn answering(handler: impl EffectHandler + 'static, toml: &str) -> Options {
    kept(Options {
        effects: Arc::new(handler),
        record_policy: RecordPolicy::of(&config(toml)),
        ..Options::default()
    })
}

/// `options` keeping every event, for the trace and for a record (`velme trace --record`); a run keeps none by default.
fn kept(mut options: Options) -> Options {
    options.keep_events = true;
    options.record_events = true;
    options
}

fn stub(text: &str) -> Canned {
    Canned {
        answer: Ok(Value::text(text)),
        retries: 0,
        proxied: false,
    }
}

/// The run and its record of `goal`, written as `toml`'s config says.
fn recorded(
    dir: &Path,
    program: &Program,
    goal: &str,
    inputs: Vec<Value>,
    options: Options,
    toml: &str,
) -> (GoalRun, Json) {
    let id = goal_id(program, goal);
    let lock = Lock::require(dir).expect("lock");
    let registry = Registry::load(program, id, FILE, &lock, &Store::new(dir)).expect("registry");
    let done = run_goal(program, id, SOURCE, &registry, inputs, options);
    let config = config(toml);
    let meta = RecordMeta {
        goal,
        execution_id: execution_id_of(program, &registry, id).expect("an execution id"),
        config: &config,
        fetch_auth: &Default::default(),
        send: &Default::default(),
        policy: RecordPolicy::of(&config),
    };
    let text = record_text(&done, &meta).expect("a record");
    assert!(
        text.ends_with("}\n") && !text[..text.len() - 1].contains('\n'),
        "one canonical line"
    );
    let document: Json = serde_json::from_str(&text).expect("JSON");
    velme_test_support::schema::assert_run_record(&document);
    (done, document)
}

/// The `effects` of the goal event `event` of a trace, empty when it has none.
fn effects_of(event: &Json) -> Vec<Json> {
    event["effects"].as_array().cloned().unwrap_or_default()
}

/// The invocation `Reads` makes for item `k`, in a trace of `Reads`.
fn iteration(trace: &Json, k: usize) -> Json {
    trace["goal"]["calls"][k]["run"].clone()
}

#[test]
fn r_run_37_read_events_are_digests_by_default_in_ordinal_order_on_any_jobs() {
    let (dir, program) = fixture("events_digest");
    let mut seen: Option<Json> = None;
    for jobs in [1, 8] {
        let options = answering(stub("xyz"), "").with_jobs(jobs);
        let done = run(&dir, &program, "Reads", vec![Value::list(vec![n(0), n(1)])], options);
        let trace = stable(&done.trace(FILE).to_json());
        assert!(effects_of(&trace["goal"]).is_empty(), "the root performed none");
        let first = effects_of(&iteration(&trace, 0));
        assert_eq!(first.len(), 1);
        let digest = format!("b3:{}", blake3::hash(b"\"xyz\"").to_hex());
        assert_eq!(
            first[0],
            json!({"path": ["ys", 0], "ordinal": 0, "op": "read_text", "args": [{"value": "data/a"}],
                   "digest": {"digest": digest, "bytes": 5}})
        );
        assert_eq!(effects_of(&iteration(&trace, 1))[0]["path"], json!(["ys", 1]));
        match &seen {
            Some(seen) => assert_eq!(&trace, seen, "jobs {jobs}"),
            None => seen = Some(trace),
        }
    }
}

#[test]
fn r_run_37_full_keeps_the_result_and_none_keeps_only_digests() {
    let (dir, program) = fixture("events_policies");
    let inputs = || vec![Value::list(vec![n(0)])];
    let full = run(
        &dir,
        &program,
        "Reads",
        inputs(),
        answering(stub("xyz"), "[effects.record]\nread = \"full\"\n"),
    );
    let event = effects_of(&iteration(&full.trace(FILE).to_json(), 0)).remove(0);
    assert_eq!(event["result"], "xyz");
    assert!(event.get("digest").is_none());
    let none = run(
        &dir,
        &program,
        "Reads",
        inputs(),
        answering(stub("xyz"), "[effects.record]\nread = \"none\"\n"),
    );
    let event = effects_of(&iteration(&none.trace(FILE).to_json(), 0)).remove(0);
    let args = format!("b3:{}", blake3::hash(b"[\"data/a\"]").to_hex());
    assert_eq!(event["args_digest"], json!(args));
    assert!(event.get("args").is_none() && event.get("result").is_none());
    assert_eq!(event["digest"]["bytes"], 5);
}

#[test]
fn r_run_37_a_failure_is_kept_in_full_under_every_policy_and_the_target_survives_none() {
    let (dir, program) = fixture("events_failure");
    let failure = Failure::from(Error::effect_failed(
        "read",
        "data/a",
        "it is gone",
        Some("Create it.".into()),
    ));
    for policy in ["full", "digest", "none"] {
        let handler = Canned {
            answer: Err(failure.clone()),
            retries: 0,
            proxied: false,
        };
        let toml = format!("[effects.record]\nread = \"{policy}\"\n");
        let done = run(
            &dir,
            &program,
            "Reads",
            vec![Value::list(vec![n(0)])],
            answering(handler, &toml),
        );
        let event = effects_of(&iteration(&done.trace(FILE).to_json(), 0)).remove(0);
        assert_eq!(
            event["failure"],
            json!({"code": "VL0608", "action": "read", "target": "data/a", "reason": "it is gone", "help": "Create it."}),
            "{policy}"
        );
        assert!(
            event.get("result").is_none() && event.get("digest").is_none(),
            "{policy}"
        );
    }
}

#[test]
fn r_run_37_a_fetch_event_has_retries_and_proxy_and_only_a_fetch_does() {
    let (dir, program) = fixture("events_fetch");
    for (retries, proxied) in [(0, false), (2, true)] {
        let handler = Canned {
            answer: Ok(Value::text("page")),
            retries,
            proxied,
        };
        let done = run(&dir, &program, "Get", vec![n(0)], answering(handler, ""));
        let event = effects_of(&done.trace(FILE).to_json()["goal"]).remove(0);
        assert_eq!(event["op"], "fetch_text");
        assert_eq!(event["retries"], retries);
        assert_eq!(event.get("proxy"), proxied.then_some(json!(true)).as_ref());
        assert!(!event.to_string().contains("example.test:") && event.get("status").is_none());
    }
    // A read has no `retries`, even when the handler reports some.
    let handler = Canned {
        answer: Ok(Value::text("page")),
        retries: 3,
        proxied: true,
    };
    let done = run(
        &dir,
        &program,
        "Reads",
        vec![Value::list(vec![n(0)])],
        answering(handler, ""),
    );
    let event = effects_of(&iteration(&done.trace(FILE).to_json(), 0)).remove(0);
    assert!(event.get("retries").is_none() && event.get("proxy").is_none());
    // A `VL0609` failure keeps its cap as data, and the retry count.
    let limit = Failure::from(Error::EffectLimitExceeded {
        cap_ms: 120_000,
        ceiling: "1 h".into(),
    });
    let handler = Canned {
        answer: Err(limit),
        retries: 1,
        proxied: false,
    };
    let done = run(&dir, &program, "Get", vec![n(0)], answering(handler, ""));
    let event = effects_of(&done.trace(FILE).to_json()["goal"]).remove(0);
    assert_eq!(event["failure"], json!({"code": "VL0609", "cap_ms": 120_000}));
    assert_eq!(event["retries"], 1);
}

#[test]
fn r_run_37_clock_and_random_leave_no_events_and_the_trace_holds_now_ms_and_the_seed() {
    let (dir, program) = fixture("events_clock");
    let both = run(
        &dir,
        &program,
        "Weather",
        vec![Value::text("x")],
        effects(&dir, "[effects]\nclock = true\nrandom = true\n"),
    );
    assert!(both.effects.is_empty() && both.record_events.is_empty());
    let trace = both.trace(FILE).to_json();
    assert_eq!(
        (trace["run_seed"].clone(), trace["now_ms"].clone()),
        (json!(7), json!(1234))
    );
    assert!(trace["goal"].get("effects").is_none());
    // Each only when the goal declares it, and a pure goal neither.
    let stamp = run(
        &dir,
        &program,
        "Stamp",
        vec![],
        effects(&dir, "[effects]\nclock = true\n"),
    );
    let trace = stamp.trace(FILE).to_json();
    assert_eq!(trace["now_ms"], json!(1234));
    assert!(trace.get("run_seed").is_none());
    let pure = run(&dir, &program, "Add", vec![n(1)], effects(&dir, ""));
    let trace = pure.trace(FILE).to_json();
    assert!(trace.get("now_ms").is_none() && trace.get("run_seed").is_none());
}

#[test]
fn r_run_37_a_run_stopped_answer_has_no_event() {
    let (dir, program) = fixture("events_stopped");
    let handler = Arc::new(StubEffectHandler::new(Ok(Value::text("x"))));
    let stopped = reads(&dir, &program, &handler, 300, 256, 8);
    assert_eq!(stopped.record_events.len(), 256, "the 257th was never performed");
    assert!(effects_of(&stopped.trace(FILE).to_json()["goal"]).is_empty());
    // A root that performs the effect itself has it in `effects`.
    let done = run(&dir, &program, "Read", vec![n(0)], answering(stub("x"), ""));
    assert_eq!(done.effects.len(), 1);
}

#[test]
fn r_run_37_the_human_trace_shows_one_line_per_event() {
    let (dir, program) = fixture("events_human");
    let done = run(&dir, &program, "Read", vec![n(0)], answering(stub("xyz"), ""));
    let text = done.trace_text();
    let line = text
        .lines()
        .find(|l| l.contains("effect read_text"))
        .expect("an effect line");
    assert!(
        line.contains("read_text(\"data/a\") → b3:") && line.ends_with("… (5 bytes)"),
        "{line}"
    );
    let handler = Canned {
        answer: Err(Failure::from(Error::effect_failed(
            "read",
            "data/a",
            "it is gone",
            None,
        ))),
        retries: 0,
        proxied: false,
    };
    let failed = run(&dir, &program, "Read", vec![n(0)], answering(handler, ""));
    assert!(
        failed
            .trace_text()
            .contains("read_text(\"data/a\") → ✗ VL0608 it is gone")
    );
}

#[test]
fn r_run_38_the_record_is_canonical_sorted_and_the_same_on_any_jobs() {
    let (dir, program) = fixture("record_sorted");
    let items = || vec![Value::list((0..11).map(n).collect())];
    let mut texts = Vec::new();
    for jobs in [1, 8] {
        let (_, document) = recorded(
            &dir,
            &program,
            "Reads",
            items(),
            answering(stub("x"), "").with_jobs(jobs),
            "",
        );
        let events = document["events"].as_array().expect("events");
        let order: Vec<Json> = events.iter().map(|e| e["path"][1].clone()).collect();
        assert_eq!(
            order,
            (0..11).map(|k| json!(k)).collect::<Vec<_>>(),
            "indices numerically, 2 before 10"
        );
        texts.push(document.to_string());
    }
    assert_eq!(texts[0], texts[1]);
}

#[test]
fn r_run_38_the_record_holds_the_members_policy_inputs_and_outcome() {
    let (dir, program) = fixture("record_members");
    let toml = "[effects]\nread = [\"data\"]\n[effects.record]\nread = \"full\"\n";
    let (done, document) = recorded(
        &dir,
        &program,
        "Reads",
        vec![Value::list(vec![n(0)])],
        answering(stub("xyz"), toml),
        toml,
    );
    assert_eq!(document["format"], "velme-run/1");
    assert_eq!(document["goal"], "Reads");
    assert!(
        document["execution_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("b3:"))
    );
    assert_eq!(
        document["versions"],
        json!({"velme": env!("CARGO_PKG_VERSION"), "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION})
    );
    assert_eq!(document["inputs"], json!({"xs": [0]}));
    assert_eq!(document["record_policy"], json!({"read": "full", "fetch": "digest"}));
    assert_eq!(document["effect_config"]["read"], json!(["data"]));
    assert!(
        document["effect_config"].get("record").is_none(),
        "approval leaves the policy out"
    );
    assert_eq!(document["events"][0]["result"], "xyz");
    let value = Value::list(vec![Value::text("xyz")]);
    let encoded = velme_ir::encode_canonical(&value, usize::MAX).expect("canonical").text;
    assert_eq!(
        document["outcome"],
        json!({"code": "ok", "result": {"digest": format!("b3:{}", blake3::hash(encoded.as_bytes()).to_hex()), "bytes": encoded.len()}})
    );
    // `run_seed` and `now_ms` only for a root that declares the capability.
    assert!(document.get("run_seed").is_none() && document.get("now_ms").is_none());
    assert_eq!(done.result().expect("ok"), value);
    let (_, clocked) = recorded(
        &dir,
        &program,
        "Weather",
        vec![Value::text("x")],
        effects(&dir, "[effects]\nclock = true\nrandom = true\n"),
        "[effects]\nclock = true\nrandom = true\n",
    );
    assert_eq!(
        (clocked["run_seed"].clone(), clocked["now_ms"].clone()),
        (json!(7), json!(1234))
    );
    assert_eq!(clocked["events"], json!([]));
    let (_, stamp) = recorded(
        &dir,
        &program,
        "Stamp",
        vec![],
        effects(&dir, "[effects]\nclock = true\n"),
        "[effects]\nclock = true\n",
    );
    assert!(stamp.get("run_seed").is_none());
    assert_eq!(stamp["now_ms"], json!(1234));
}

#[cfg(feature = "fetch")]
#[test]
fn r_run_38_checks_clear_byte_counts_alongside_digests() {
    use std::collections::BTreeMap;

    use velme_runtime::{FetchCredentials, check_record_credentials};

    let (dir, program) = fixture("record_credential_count");
    let toml = "[effects]\nread = [\"data\"]\n";
    let (done, document) = recorded(
        &dir,
        &program,
        "Reads",
        vec![Value::list(vec![n(0)])],
        answering(stub(&"x".repeat(6123)), toml),
        toml,
    );
    let config = config(toml);
    let meta = RecordMeta {
        goal: "Reads",
        execution_id: velme_ir::Fingerprint::of_bytes(b"record_credential_count"),
        config: &config,
        fetch_auth: &BTreeMap::new(),
        send: &Default::default(),
        policy: RecordPolicy::of(&config),
    };
    let event_bytes = &document["events"][0]["digest"]["bytes"];
    let outcome_bytes = &document["outcome"]["result"]["bytes"];
    assert_ne!(event_bytes, outcome_bytes);
    for bytes in [event_bytes, outcome_bytes] {
        assert!(bytes.is_u64(), "expected a clear byte count, got {bytes}");
        let credentials = FetchCredentials::new(BTreeMap::new(), BTreeMap::from([("key".into(), bytes.to_string())]));
        let error = check_record_credentials(&done, &meta, &credentials).expect_err("suppress the record");
        assert_eq!(error.to_string(), "the record would contain a fetch credential");
    }
}

#[test]
fn r_run_38_a_failed_run_records_its_failure_and_a_stopped_run_keeps_every_event() {
    let (dir, program) = fixture("record_failed");
    let (_, document) = recorded(&dir, &program, "Fail", vec![n(0)], answering(stub("x"), ""), "");
    assert_eq!(document["outcome"]["code"], "VL0602");
    assert_eq!(document["outcome"]["failure"]["code"], "VL0602");
    assert!(document["outcome"]["failure"]["message"].is_string());
    assert!(document["outcome"].get("commit").is_none());
    let handler = Arc::new(StubEffectHandler::new(Ok(Value::text("x"))));
    let mut options = kept(Options {
        effects: handler,
        ..Options::default()
    });
    options.effect_limits.read_max_ops = 3;
    let (stopped, document) = recorded(
        &dir,
        &program,
        "Reads",
        vec![Value::list((0..10).map(n).collect())],
        options,
        "",
    );
    assert_eq!(document["outcome"]["code"], "VL0611");
    assert_eq!(
        document["events"].as_array().map(Vec::len),
        Some(3),
        "the events below the root are in the record only"
    );
    assert!(stopped.calls.is_empty());
}

#[cfg(feature = "fetch")]
#[test]
fn r_run_38_checks_raw_failure_fields_even_when_arguments_are_digests() {
    use std::collections::BTreeMap;

    use velme_runtime::{FetchCredentials, check_record_credentials};

    let (dir, program) = fixture("record_failure_credential");
    let toml = "[effects]\nread = [\"data\"]\n[effects.record]\nread = \"none\"\n";
    let target = "data/key%2dfor%2drecord";
    let handler = Canned {
        answer: Err(Error::effect_failed("read", target, "connection failed", None).into()),
        retries: 0,
        proxied: false,
    };
    let (done, document) = recorded(
        &dir,
        &program,
        "Reads",
        vec![Value::list(vec![n(0)])],
        answering(handler, toml),
        toml,
    );
    assert!(document["events"][0]["args_digest"].is_string());
    assert_eq!(document["events"][0]["failure"]["target"], target);
    let config = config(toml);
    let meta = RecordMeta {
        goal: "Reads",
        execution_id: velme_ir::Fingerprint::of_bytes(b"record_failure_credential"),
        config: &config,
        fetch_auth: &BTreeMap::new(),
        send: &Default::default(),
        policy: RecordPolicy::of(&config),
    };
    let credentials = FetchCredentials::new(
        BTreeMap::new(),
        BTreeMap::from([("key".into(), "key-for-record".into())]),
    );
    let error = check_record_credentials(&done, &meta, &credentials).expect_err("suppress the record");
    assert_eq!(error.to_string(), "the record would contain a fetch credential");
    let diagnostics = done.trace("test.velme").redacting(Some(&credentials)).diagnostics();
    assert!(diagnostics[0].message.contains("`data/«key»`: connection failed."));
}

#[cfg(unix)]
#[test]
fn r_run_38_a_failed_commit_is_marked_and_a_failed_run_is_not() {
    use std::os::unix::fs::symlink;
    let (dir, program) = fixture("record_commit");
    let outside = tree("record_commit_outside", &[("target.txt", b"keep")]);
    std::fs::create_dir_all(dir.join("out")).expect("out");
    symlink(outside.join("target.txt"), dir.join("out/a.txt")).expect("link");
    let (done, document) = recorded(
        &dir,
        &program,
        "SaveTwo",
        vec![Value::text("new")],
        effects(&dir, WRITE),
        WRITE,
    );
    assert!(done.commit_failed);
    assert_eq!(document["outcome"]["code"], "VL0803");
    assert_eq!(document["outcome"]["commit"], json!(true));
    assert_eq!(document["outcome"]["failure"]["code"], "VL0803");
    assert_eq!(content(&outside, "target.txt").as_deref(), Some("keep"));
}

#[test]
fn r_run_37_effects_default_policy_is_digest_and_unknown_operations_have_no_event() {
    assert_eq!(RecordPolicy::default().read, Policy::Digest);
    assert_eq!(RecordPolicy::default().of_op("now_ms"), None);
    assert_eq!(RecordPolicy::default().of_op("fresh_seed"), None);
    assert_eq!(config("[effects.record]\nfetch = \"none\"\n").record["fetch"], "none");
    assert_eq!(
        RecordPolicy::of(&config("[effects.record]\nfetch = \"none\"\n")).fetch,
        Policy::None
    );
}

#[test]
fn r_run_38_the_record_schema_is_read_strictly() {
    let (dir, program) = fixture("record_strict");
    let (_, document) = recorded(
        &dir,
        &program,
        "Reads",
        vec![Value::list(vec![n(0)])],
        answering(stub("x"), ""),
        "",
    );
    let schema: Json = serde_json::from_str(
        &std::fs::read_to_string(velme_test_support::repo("docs/schemas/velme-run-1.schema.json")).expect("schema"),
    )
    .expect("JSON");
    for (path, member) in [
        ("", "extra"),
        ("/events/0", "extra"),
        ("/outcome", "extra"),
        ("/versions", "extra"),
    ] {
        let mut changed = document.clone();
        changed
            .pointer_mut(if path.is_empty() { "" } else { path })
            .expect("a place")
            .as_object_mut()
            .expect("an object")
            .insert(member.into(), json!(1));
        let found = velme_test_support::schema::violations(&schema, &changed);
        assert!(found.iter().any(|f| f.contains("is not a member")), "{path}: {found:?}");
    }
    let mut missing = document.clone();
    missing.as_object_mut().expect("object").remove("outcome");
    assert!(!velme_test_support::schema::violations(&schema, &missing).is_empty());
}

// ---- P4q1 fix round 1 ----

/// The streamed record of a run, and the same document through the canonical writer, which must be the same bytes.
fn streamed_and_canonical(
    dir: &Path,
    program: &Program,
    goal: &str,
    inputs: Vec<Value>,
    options: Options,
    toml: &str,
) -> (String, String) {
    let id = goal_id(program, goal);
    let lock = Lock::require(dir).expect("lock");
    let registry = Registry::load(program, id, FILE, &lock, &Store::new(dir)).expect("registry");
    let done = run_goal(program, id, SOURCE, &registry, inputs, options);
    let config = config(toml);
    let meta = RecordMeta {
        goal,
        execution_id: execution_id_of(program, &registry, id).expect("an id"),
        config: &config,
        fetch_auth: &Default::default(),
        send: &Default::default(),
        policy: RecordPolicy::of(&config),
    };
    let text = record_text(&done, &meta).expect("a record");
    let document: Json = serde_json::from_str(&text).expect("JSON");
    let canonical = velme_ir::to_canonical_string(&document).expect("canonical") + "\n";
    (text, canonical)
}

#[test]
fn f1_the_streamed_record_is_byte_identical_to_the_canonical_form() {
    let (dir, program) = fixture("record_streamed");
    for policy in ["full", "digest", "none"] {
        let toml =
            format!("[effects]\nread = [\"data\"]\n[effects.record]\nread = \"{policy}\"\nfetch = \"{policy}\"\n");
        let items = || vec![Value::list((0..12).map(n).collect())];
        let (streamed, canonical) = streamed_and_canonical(
            &dir,
            &program,
            "Reads",
            items(),
            answering(stub("é\"x\n"), &toml),
            &toml,
        );
        assert_eq!(streamed, canonical, "{policy}");
        let failing = Canned {
            answer: Err(Failure::from(Error::effect_failed(
                "read",
                "data/a",
                "gone",
                Some("Make it.".into()),
            ))),
            retries: 0,
            proxied: false,
        };
        let (streamed, canonical) =
            streamed_and_canonical(&dir, &program, "Reads", items(), answering(failing, &toml), &toml);
        assert_eq!(streamed, canonical, "{policy} failures");
        let fetched = Canned {
            answer: Ok(Value::text("page")),
            retries: 2,
            proxied: true,
        };
        let (streamed, canonical) =
            streamed_and_canonical(&dir, &program, "Get", vec![n(0)], answering(fetched, &toml), &toml);
        assert_eq!(streamed, canonical, "{policy} fetch");
    }
    let toml = "[effects]\nclock = true\nrandom = true\n";
    let (streamed, canonical) = streamed_and_canonical(
        &dir,
        &program,
        "Weather",
        vec![Value::text("x")],
        effects(&dir, toml),
        toml,
    );
    assert_eq!(streamed, canonical, "seed and clock");
}

/// Item 11 (P3): under `none` a fetch event has no `status`; under `digest` it keeps it.
#[test]
fn p3_none_keeps_no_status_on_a_fetch_event() {
    let (dir, program) = fixture("events_status");
    let response = Value::record(
        "HttpResponse",
        vec![
            ("status".into(), n(200)),
            ("headers".into(), Value::list(vec![])),
            ("body".into(), Value::text("b")),
        ],
    );
    for (policy, status) in [("digest", true), ("none", false), ("full", false)] {
        let toml = format!("[effects.record]\nfetch = \"{policy}\"\n");
        let handler = Canned {
            answer: Ok(response.clone()),
            retries: 0,
            proxied: false,
        };
        let mut options = answering(handler, &toml);
        options.record_policy = RecordPolicy::of(&config(&toml));
        let mut events = Vec::new();
        // `Get` runs `fetch_text`, so call the collecting path through a `fetch` goal's event directly.
        let done = run(&dir, &program, "Get", vec![n(0)], options);
        events.extend(effects_of(&done.trace(FILE).to_json()["goal"]));
        assert!(events[0].get("status").is_none(), "fetch_text has no status ({policy})");
        let answer = velme_builtins::effect::EffectOutcome {
            result: Ok(response.clone()),
            retries: 0,
            proxied: false,
        };
        let kept = RecordPolicy {
            read: Policy::Digest,
            fetch: match policy {
                "digest" => Policy::Digest,
                "none" => Policy::None,
                _ => Policy::Full,
            },
        };
        let event = velme_runtime::EffectEvent::from_answer(&[], 0, "fetch", &[Value::text("u")], &answer, kept)
            .expect("encodes")
            .expect("event")
            .to_json()
            .expect("json");
        assert_eq!(event.get("status").is_some(), status, "{policy}");
    }
}

/// Item 4: malformed records fail the published schema.
#[test]
fn schema_rejects_malformed_records() {
    let (dir, program) = fixture("record_malformed");
    let (_, document) = recorded(
        &dir,
        &program,
        "Reads",
        vec![Value::list(vec![n(0)])],
        answering(stub("x"), ""),
        "",
    );
    let schema: Json = serde_json::from_str(
        &std::fs::read_to_string(velme_test_support::repo("docs/schemas/velme-run-1.schema.json")).expect("schema"),
    )
    .expect("JSON");
    let broken = |edit: &dyn Fn(&mut Json)| {
        let mut changed = document.clone();
        edit(&mut changed);
        assert!(
            !velme_test_support::schema::violations(&schema, &changed).is_empty(),
            "{changed}"
        );
    };
    broken(&|d| {
        d["effect_config"]["limits"]["no_such_limit"] = json!(1);
    });
    broken(&|d| {
        d["effect_config"]["options"]["no_such_option"] = json!(true);
    });
    broken(&|d| {
        d["effect_config"]["limits"]["read_max_ops"] = json!("many");
    });
    broken(&|d| {
        d["events"][0]["result"] = json!("x");
    });
    broken(&|d| {
        d["events"][0].as_object_mut().expect("o").remove("digest");
    });
    broken(&|d| {
        d["events"][0]["args_digest"] = json!(format!("b3:{}", "0".repeat(64)));
    });
    broken(&|d| {
        d["events"][0]["args"][0] = json!({});
    });
    broken(&|d| {
        d["outcome"] = json!({"code": "VL0601"});
    });
    broken(&|d| {
        d["outcome"] = json!({"code": "ok"});
    });
}

/// Item 5: a failed outcome always has a `failure`, so the `oneOf` of the schema holds for every record.
#[test]
fn s3_a_failed_record_always_carries_its_failure() {
    let (dir, program) = fixture("record_failure_always");
    let (_, document) = recorded(&dir, &program, "Fail", vec![n(0)], answering(stub("x"), ""), "");
    assert!(document["outcome"]["failure"]["message"].is_string());
}

/// Item 3 (F2): a plain run (no trace, no record) keeps no events at all.
#[test]
fn f2_a_run_that_shows_no_trace_and_writes_no_record_keeps_no_events() {
    let (dir, program) = fixture("events_not_kept");
    let mut options = answering(stub("x"), "");
    options.keep_events = false;
    options.record_events = false;
    let done = run(&dir, &program, "Reads", vec![Value::list(vec![n(0), n(1)])], options);
    assert!(
        done.record_events.is_empty()
            && done
                .calls
                .iter()
                .all(|c| c.run.as_ref().is_some_and(|r| r.effects.is_empty()))
    );
    assert!(done.result().is_ok());
}

fn replay_untimed(value: Json) -> Json {
    match value {
        Json::Object(object) => Json::Object(
            object
                .into_iter()
                .filter(|(k, _)| !k.ends_with("_us"))
                .map(|(k, v)| (k, replay_untimed(v)))
                .collect(),
        ),
        Json::Array(items) => Json::Array(items.into_iter().map(replay_untimed).collect()),
        other => other,
    }
}

/// P4 gate R1: a library caller's default options keep no events (R-RUN-38): `velme test`, build verification and
/// any embedder run without them, and only `velme trace` and `--record` opt in.
#[test]
fn p4_gate_r1_a_run_with_default_options_keeps_no_events() {
    let (dir, program) = fixture("events_default");
    let plain = || Options {
        effects: Arc::new(stub("x")),
        ..Options::default()
    };
    let done = run(&dir, &program, "Read", vec![n(0)], plain());
    assert!(done.result().is_ok());
    assert!(done.effects.is_empty() && done.record_events.is_empty());
    let done = run(&dir, &program, "Reads", vec![Value::list(vec![n(0), n(1)])], plain());
    assert!(done.result().is_ok());
    assert!(done.record_events.is_empty());
    assert!(
        done.calls
            .iter()
            .all(|c| c.run.as_ref().is_some_and(|r| r.effects.is_empty()))
    );
}

/// Replay a checked record with staging checks, but no filesystem handler, commit or clock.
fn replayed(
    dir: &Path,
    program: &Program,
    document: &Json,
    goal: &str,
    inputs: Vec<Value>,
    backend: velme_runtime::Backend,
) -> (GoalRun, Result<Vec<String>, velme_diagnostics::Diagnostic>) {
    let record = Arc::new(velme_runtime::RunRecord::parse(&document.to_string()).expect("record"));
    record.payloads(false).expect("full payloads");
    let handler = Arc::new(record.handler(program, None));
    let options = handler
        .options(kept(Options {
            backend,
            ..Options::default()
        }))
        .expect("options");
    let mut done = run(dir, program, goal, inputs, options);
    let checked = handler.finish(&mut done);
    (done, checked)
}

#[test]
fn replay_round_trip_clock_seed_payloads_and_canonical_golden() {
    use velme_runtime::{Backend, Wasm};
    let (dir, program) = fixture("replay_roundtrip");
    let toml = "[effects]\nclock = true\nrandom = true\n";
    let (original, document) = recorded(
        &dir,
        &program,
        "Weather",
        vec![Value::text("x")],
        effects(&dir, toml),
        toml,
    );
    insta::assert_snapshot!("replay_clock_record", format!("{}\n", document));
    for backend in [
        Backend::Interp,
        Backend::Wasm(Arc::new(Wasm::new(None))),
        Backend::Interp,
    ] {
        let (done, checked) = replayed(&dir, &program, &document, "Weather", vec![Value::text("x")], backend);
        assert_eq!(checked.expect("matching replay"), Vec::<String>::new());
        assert_eq!(done.result().expect("result"), original.result().expect("original"));
        assert_eq!(
            replay_untimed(done.trace(FILE).to_json()),
            replay_untimed(original.trace(FILE).to_json())
        );
        let lock = Lock::require(&dir).expect("lock");
        let id = goal_id(&program, "Weather");
        let registry = Registry::load(&program, id, FILE, &lock, &Store::new(&dir)).expect("registry");
        let conf = config(toml);
        let meta = RecordMeta {
            goal: "Weather",
            execution_id: execution_id_of(&program, &registry, id).expect("identity"),
            config: &conf,
            fetch_auth: &Default::default(),
            send: &Default::default(),
            policy: RecordPolicy::of(&conf),
        };
        assert_eq!(record_text(&done, &meta).expect("record"), format!("{}\n", document));
        let bound = velme_runtime::ProjectConfig::parse(
            &format!("{toml}fetch = [\"rates.example\"]\n[effects.fetch_auth]\n\"rates.example\" = {{ secret = \"rates\", as = \"bearer\" }}\n"),
            "velme.toml",
        ).expect("bound config");
        let bound_meta = RecordMeta {
            config: &bound.effects,
            fetch_auth: &bound.fetch_auth,
            ..meta
        };
        let expected = document
            .to_string()
            .replace(
                r#""fetch":[],"#,
                r#""fetch":["rates.example"],"fetch_auth":{"rates.example":{"as":"bearer","secret":"rates"}},"#,
            )
            .replace("velme-run/1", "velme-run/2");
        let text = record_text(&done, &bound_meta).expect("bound record");
        assert_eq!(text, format!("{expected}\n"));
        let legacy = velme_runtime::RunRecord::parse(&text).expect("legacy format with a fetch binding");
        assert!(legacy.check_send_root(true, true).is_err());
    }
    let (original, document) = recorded(
        &dir,
        &program,
        "Read",
        vec![n(0)],
        answering(stub("kept"), "[effects.record]\nread = \"full\"\n"),
        "[effects.record]\nread = \"full\"\n",
    );
    let (done, checked) = replayed(&dir, &program, &document, "Read", vec![n(0)], Backend::Interp);
    checked.expect("full read");
    assert_eq!(done.result().expect("read"), original.result().expect("read"));
    assert_eq!(
        replay_untimed(done.trace(FILE).to_json()),
        replay_untimed(original.trace(FILE).to_json())
    );
}

#[test]
fn replay_timeout_stopped_commit_and_code_only_failures() {
    use velme_runtime::Backend;
    let (dir, program) = fixture("replay_stops");
    let (_, original) = recorded(
        &dir,
        &program,
        "Read",
        vec![n(0)],
        answering(stub("x"), "[effects.record]\nread = \"full\"\n"),
        "[effects.record]\nread = \"full\"\n",
    );
    for code in ["VL0603", "VL0611"] {
        let mut document = original.clone();
        document["outcome"] = json!({"code":code,"failure":{"code":code,"message":"recorded stop"}});
        document["events"] = json!([]);
        if code == "VL0611" {
            // Stopped runs can retain unused events as well as lack the next operation.
            document["events"] = original["events"].clone();
            document["events"][0]["ordinal"] = json!(99);
        }
        let (done, checked) = replayed(&dir, &program, &document, "Read", vec![n(0)], Backend::Interp);
        checked.expect("recorded stop");
        assert_eq!(done.result().expect_err("stopped")[0].code.as_str(), code);
        assert_eq!(done.reproducible(), code != "VL0603");
        document["events"] = original["events"].clone();
        let (done, checked) = replayed(&dir, &program, &document, "Read", vec![n(0)], Backend::Interp);
        if code == "VL0603" {
            assert!(done.result().is_ok());
            assert!(checked.expect("timeout note")[0].contains("VL0603"));
        } else {
            assert_eq!(checked.expect_err("completed stopped run").code, Code::InternalError);
        }
    }
    let mut document = original.clone();
    document["outcome"] = json!({"code":"VL0803","commit":true,"failure":{"code":"VL0803","message":"commit failed"}});
    let (done, checked) = replayed(&dir, &program, &document, "Read", vec![n(0)], Backend::Interp);
    assert!(done.result().is_ok());
    assert!(checked.expect("commit note")[0].contains("VL0803"));
    assert!(done.saved.is_empty());
    // A handler failure recorded with code alone is deliberately replayed as VL0607.
    let (_, document) = recorded(
        &dir,
        &program,
        "Read",
        vec![n(0)],
        answering(
            Canned {
                answer: Err(velme_builtins::Error::Internal.into()),
                retries: 0,
                proxied: false,
            },
            "",
        ),
        "",
    );
    let (done, checked) = replayed(&dir, &program, &document, "Read", vec![n(0)], Backend::Interp);
    checked.expect("recorded internal failure");
    assert_eq!(done.result().expect_err("internal")[0].code, Code::InternalError);
}

#[test]
fn replay_fetch_policies_keep_recorded_metadata_and_never_repeat_failures() {
    let (dir, program) = fixture("replay_fetch_metadata");
    for policy in ["full", "digest", "none"] {
        let toml = format!("[effects.record]\nfetch = \"{policy}\"\n");
        for answer in [
            Ok(Value::text("page")),
            Err(Error::effect_failed("fetch", "https://example.test/a", "gone", None).into()),
        ] {
            let (original, document) = recorded(
                &dir,
                &program,
                "Get",
                vec![n(0)],
                answering(
                    Canned {
                        answer,
                        retries: 2,
                        proxied: true,
                    },
                    &toml,
                ),
                &toml,
            );
            let record = Arc::new(velme_runtime::RunRecord::parse(&document.to_string()).expect("record"));
            let handler = Arc::new(record.handler(
                &program,
                Some(Arc::new(Canned {
                    answer: Ok(Value::text("page")),
                    retries: 0,
                    proxied: false,
                })),
            ));
            let options = handler.options(kept(Options::default())).expect("options");
            let mut done = run(&dir, &program, "Get", vec![n(0)], options);
            handler.finish(&mut done).expect("matches");
            assert_eq!(done.result(), original.result());
            assert_eq!(
                replay_untimed(done.trace(FILE).to_json()),
                replay_untimed(original.trace(FILE).to_json())
            );
        }
    }
}

#[derive(Debug)]
struct ReplayMismatch {
    started: std::sync::atomic::AtomicUsize,
}

impl EffectHandler for ReplayMismatch {
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        _: u64,
        _: &str,
        _: &[Value],
        _: &StopCheck<'_>,
    ) -> EffectOutcome {
        self.started.fetch_add(1, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while self.started.load(Ordering::SeqCst) < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "second replay operation did not start"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        // Let the higher path fail first, while the lower path is already in flight.
        if path.iter().any(|p| matches!(p, InvocationStep::Index(0))) {
            std::thread::sleep(Duration::from_millis(20));
        }
        EffectOutcome {
            result: Ok(Value::text("changed")),
            retries: 0,
            proxied: false,
        }
    }
}

#[test]
fn replay_live_mismatch_uses_lowest_path_and_stops_new_operations() {
    let (dir, program) = fixture("replay_mismatch_order");
    let inputs = || vec![Value::list(vec![n(0), n(1)])];
    let (_, mut document) = recorded(&dir, &program, "Reads", inputs(), answering(stub("original"), ""), "");
    let lowest = document["events"][0]["path"].to_string();
    document["events"].as_array_mut().expect("events").reverse();
    let record = Arc::new(velme_runtime::RunRecord::parse(&document.to_string()).expect("record"));
    let live = Arc::new(ReplayMismatch {
        started: std::sync::atomic::AtomicUsize::new(0),
    });
    let handler = Arc::new(record.handler(&program, Some(Arc::clone(&live) as Arc<dyn EffectHandler>)));
    let options = handler.options(kept(Options::default().with_jobs(2))).expect("options");
    let mut done = run(&dir, &program, "Reads", inputs(), options);
    let diagnostic = handler.finish(&mut done).expect_err("mismatch");
    assert_eq!(diagnostic.code, Code::ReplayUnavailable);
    assert!(diagnostic.message.contains(&lowest), "{}", diagnostic.message);
    let stopped = handler.perform(&[], 0, "now_ms", &[]);
    assert!(matches!(stopped.expect_err("stopped").error, Error::RunStopped));
    assert_eq!(live.started.load(Ordering::SeqCst), 2);
}

/// Replays `document` of `Reads` on `inputs` with `jobs` workers, giving the run and what `finish` said.
fn replayed_on(
    dir: &Path,
    program: &Program,
    document: &Json,
    inputs: Vec<Value>,
    jobs: usize,
) -> (GoalRun, Result<Vec<String>, velme_diagnostics::Diagnostic>) {
    let record = Arc::new(velme_runtime::RunRecord::parse(&document.to_string()).expect("record"));
    let handler = Arc::new(record.handler(program, None));
    let options = handler
        .options(kept(Options::default().with_jobs(jobs)))
        .expect("options");
    let mut done = run(dir, program, "Reads", inputs, options);
    let checked = handler.finish(&mut done);
    (done, checked)
}

/// P4 gate F3: two items diverge at once, item 0 by a missing event and item 1 by changed arguments. Plain replay
/// answers on after a divergence and reports the lowest (path, ordinal), so the diagnostic is the same on every run
/// with `--jobs 8`: the missing event at item 0.
#[test]
fn p4_gate_f3_the_reported_divergence_is_the_lowest_whatever_the_scheduling() {
    let (dir, program) = fixture("replay_divergence_order");
    let toml = "[effects.record]\nread = \"full\"\n";
    let inputs = || vec![Value::list(vec![n(0), n(1)])];
    let (_, mut document) = recorded(&dir, &program, "Reads", inputs(), answering(stub("x"), toml), toml);
    let events = document["events"].as_array_mut().expect("events");
    events[1]["args"][0]["value"] = json!("data/zzz");
    events.remove(0);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..50 {
        let (_, checked) = replayed_on(&dir, &program, &document, inputs(), 8);
        let diagnostic = checked.expect_err("diverged");
        seen.insert((diagnostic.code, diagnostic.message));
    }
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        [(
            Code::InternalError,
            "Replay diverged: missing recorded event.".to_owned()
        )]
    );
}

/// P4 gate F3: plain replay answering on after a missing event's stop still replays a recorded VL0611 to VL0611 and a
/// recorded VL0603 to VL0603, the later items reaching their own missing events.
#[test]
fn p4_gate_f3_a_recorded_stop_still_replays_to_its_code_when_replay_answers_on() {
    let (dir, program) = fixture("replay_stop_answers_on");
    let toml = "[effects.record]\nread = \"full\"\n";
    let inputs = || vec![Value::list(vec![n(0), n(1), n(2)])];
    let (_, original) = recorded(&dir, &program, "Reads", inputs(), answering(stub("x"), toml), toml);
    for code in ["VL0611", "VL0603"] {
        let mut document = original.clone();
        document["outcome"] = json!({"code": code, "failure": {"code": code, "message": "recorded stop"}});
        document["events"].as_array_mut().expect("events").truncate(1);
        for _ in 0..10 {
            let (done, checked) = replayed_on(&dir, &program, &document, inputs(), 8);
            checked.expect("recorded stop");
            assert_eq!(done.result().expect_err("stopped")[0].code.as_str(), code);
            assert_eq!(done.reproducible(), code != "VL0603");
        }
    }
}

#[test]
fn replay_finding_1_stages_scope_limits_and_dedup_without_committing() {
    let (dir, program) = fixture("replay_staging_checks");
    for (goal, inputs, toml, expected) in [
        (
            "SavePath",
            vec![Value::text("outside/a.txt")],
            WRITE.to_owned(),
            Some(Code::EffectOutOfScope),
        ),
        (
            "SaveTwo",
            vec![Value::text("abc")],
            format!("{WRITE}[effects.limits]\nwrite_max_files = 1\n"),
            Some(Code::RunLimitExceeded),
        ),
        (
            "SaveTwo",
            vec![Value::text("abc")],
            format!("{WRITE}[effects.limits]\nwrite_max_bytes = \"5 B\"\n"),
            Some(Code::RunLimitExceeded),
        ),
        (
            "Twice",
            vec![Value::text("a"), Value::text("b")],
            WRITE.to_owned(),
            Some(Code::WriteConflict),
        ),
        ("SaveTwo", vec![Value::text("abc")], WRITE.to_owned(), None),
    ] {
        let (original, document) = recorded(&dir, &program, goal, inputs.clone(), effects(&dir, &toml), &toml);
        assert_eq!(original.result().err().map(|ds| ds[0].code), expected);
        assert!(!original.commit_failed);
        if expected.is_none() {
            std::fs::remove_dir_all(dir.join("out")).expect("remove original commit");
        }
        let (done, checked) = replayed(&dir, &program, &document, goal, inputs, velme_runtime::Backend::Interp);
        checked.expect("same staged outcome");
        assert_eq!(done.result().err().map(|ds| ds[0].code), expected);
        assert!(done.saved.is_empty());
        assert!(!dir.join("out").exists());
        assert!(!dir.join("outside").exists());
    }
}

#[test]
fn replay_finding_2_large_event_index_is_bounded() {
    let (dir, program) = fixture("replay_large_index");
    let (_, mut document) = recorded(
        &dir,
        &program,
        "Read",
        vec![n(0)],
        answering(stub("kept"), "[effects.record]\nread = \"full\"\n"),
        "[effects.record]\nread = \"full\"\n",
    );
    // Minimal schema-valid events isolate event count from payload size and decoding work.
    let event = json!({"path":[], "ordinal":0, "op":"read_text", "args":[], "result":null});
    let events: Vec<Json> = (0..200_000)
        .map(|ordinal| {
            let mut event = event.clone();
            event["ordinal"] = json!(ordinal);
            event
        })
        .collect();
    document["events"] = json!(events);
    let bounded_parse = |text: String| {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(velme_runtime::RunRecord::parse(&text));
        });
        receive
            .recv_timeout(Duration::from_secs(10))
            .expect("event indexing watchdog")
    };
    bounded_parse(document.to_string()).expect("large valid index");
    document["events"].as_array_mut().expect("events").push(event);
    let refusal = bounded_parse(document.to_string()).expect_err("duplicate key");
    assert!(refusal.message.contains("key is repeated"));
}

#[test]
fn replay_finding_3_rejects_inconsistent_outcome_shapes() {
    let (dir, program) = fixture("replay_outcome_shapes");
    let (_, original) = recorded(
        &dir,
        &program,
        "Read",
        vec![n(0)],
        answering(stub("kept"), "[effects.record]\nread = \"full\"\n"),
        "[effects.record]\nread = \"full\"\n",
    );
    let failure = json!({"code":"VL0803", "message":"failed"});
    for outcome in [
        json!({"code":"ok", "result": original["outcome"]["result"], "failure":failure}),
        json!({"code":"ok", "result": original["outcome"]["result"], "commit":true}),
        json!({"code":"ok", "commit":true}),
        json!({"code":"VL0803", "result": original["outcome"]["result"], "failure":failure}),
    ] {
        let mut document = original.clone();
        document["outcome"] = outcome;
        let refusal = velme_runtime::RunRecord::parse(&document.to_string()).expect_err("inconsistent outcome");
        assert_eq!(refusal.code, Code::ReplayUnavailable);
    }
}

#[test]
fn ac_run_55_today_shares_the_clock_reading_and_replays_with_ordinal_step() {
    today_shares_the_clock_reading_live_and_in_replay("today_record");
}

/// The whole of AC-BLT-55 (`language/14`, R-BLT-38, D-237, D-240): the live, replay and range cases run here; the
/// capability and 0.3 catalog cases through the IR validator and the 0.3 prompt through the synth request, which this
/// crate reaches (the IR and synth tests alone each hold only a part).
#[test]
fn ac_blt_55_today_is_the_clock_reading_gated_by_clock_and_language() {
    use velme_ir::{Origin, Request, validate, wired_goal};
    use velme_synth::{PromptOptions, ReplyFormat, build_request, render_with};

    // Live, in replay, and a reading past 9999-12-31 is VL0608.
    today_shares_the_clock_reading_live_and_in_replay("today_record_blt_55");

    let document = |program: &Program, goal: &str, body: Json| {
        let wired = wired_goal(program, goal_id(program, goal), Vec::new()).expect("compiler envelope");
        let mut document = serde_json::to_value(wired).expect("JSON");
        document["body"] = body;
        document.to_string()
    };
    let check = |program: &Program, goal: &str, text: &str| {
        let calls = velme_test_support::calls(program, goal_id(program, goal)).expect("a checked goal");
        let request = Request {
            program,
            goal: goal_id(program, goal),
            calls: &calls,
            origin: Origin::Candidate,
        };
        validate(text, &request)
    };

    // Without `clock`, `today` is refused exactly as `now_ms` is.
    let no_clock = program(
        "language: velme/0.4\ngoal Day() -> Date:\n    plan: \"Return today.\"\ngoal Now() -> Number:\n    plan: \"Return the clock reading.\"\n",
    );
    for (goal, op) in [("Day", "today"), ("Now", "now_ms")] {
        let text = document(&no_clock, goal, json!({"kind":"effect", "op":op, "args":[]}));
        let found = check(&no_clock, goal, &text).expect_err("denied");
        assert_eq!(
            found.iter().map(|d| d.code).collect::<Vec<_>>(),
            [Code::CapabilityDenied],
            "{op}"
        );
    }

    // Under velme/0.3 `today` is not in the operation catalog, even with `clock` declared (VL0402 in IR).
    let legacy_source =
        "language: velme/0.3\n\ngoal Probe() -> Number:\n    effects clock\n    plan: \"Read the clock.\"\n";
    let legacy = program(legacy_source);
    let text = document(&legacy, "Probe", json!({"kind":"effect", "op":"today", "args":[]}));
    let found = check(&legacy, "Probe", &text).expect_err("not in the 0.3 catalog");
    assert!(found.iter().any(|d| d.code == Code::IRInvalid), "{found:#?}");

    // The prompt of a 0.3 goal declaring `clock` has no `today()` row; a 0.4 one does, in both reply formats.
    let modern_source = legacy_source.replace("velme/0.3", "velme/0.4");
    let modern = program(&modern_source);
    for reply_format in [ReplyFormat::IrJson, ReplyFormat::Notation] {
        let options = PromptOptions {
            reply_format,
            ..PromptOptions::default()
        };
        let prompt = |program: &Program, source: &str| {
            let request = build_request(program, goal_id(program, "Probe"), source).expect("request");
            render_with(&request, &options).expect("prompt").first_turn()
        };
        let old = prompt(&legacy, legacy_source);
        // The notation reference also names today as a reserved name. Only the operation is versioned.
        assert!(
            old.contains("now_ms()") && !old.contains("today()"),
            "{reply_format:?}: {old}"
        );
        assert!(
            prompt(&modern, &modern_source).contains("- today() -> Date"),
            "{reply_format:?}"
        );
    }
}

fn today_shares_the_clock_reading_live_and_in_replay(fixture_name: &str) {
    use velme_runtime::{Backend, Wasm};

    let (dir, _) = fixture(fixture_name);
    std::fs::create_dir_all(dir.join("data")).expect("data");
    std::fs::write(dir.join("data/clock.txt"), "read").expect("file");
    let p = program(
        r#"language: velme/0.4

type ClockRead:
    day: Date
    file: Text?
    ms: Number

goal Clock() -> ClockRead:
    effects clock, read
    plan: "Read the current date and a local file."
"#,
    );
    let clock_read = json!({"t":"Record","name":"ClockRead"});
    let ir = json!({
        "ir_version":IR_VERSION, "builtins_version":BUILTINS_VERSION, "goal":"Clock",
        "effects":["clock","read"], "domains":{}, "inputs":[], "output":clock_read,
        "types":{"ClockRead":{"fields":[["day",{"t":"Date"}],["file",{"t":"Optional","of":text_type()}],["ms",number()]]}},
        "body":{"kind":"let","bind":[
            ["day",effect("today",&[])],
            ["file",effect("read_text",&[text("data/clock.txt")])],
            ["ms",effect("now_ms",&[])]
        ],"body":{"kind":"record","type":"ClockRead","fields":{"day":local("day"),"file":local("file"),"ms":local("ms")}}}
    });
    install(&dir, FILE, &p, &ir.to_string());
    let toml = "[effects]\nclock = true\nread = [\"data\"]\n[effects.record]\nread = \"full\"\n";
    // gate_arch_f6_cross_backend_clock_replay, one millisecond before UTC midnight.
    let reading = 1_773_964_799_999;
    let expected = json!({"day":"2026-03-19","file":"read","ms":reading});
    let wasm = Backend::Wasm(Arc::new(Wasm::new(None)));
    for (record_on, replay_on) in [(Backend::Interp, wasm.clone()), (wasm, Backend::Interp)] {
        let options = Options {
            backend: record_on,
            ..Options::default()
        }
        .with_effects(Arc::new(Grants::new(config(toml), dir.clone())), 7, reading);
        let (original, record) = recorded(&dir, &p, "Clock", vec![], kept(options), toml);
        let result = original.result().expect("reads the date and file");
        assert_eq!(
            serde_json::from_str::<Json>(&velme_ir::encode_value(&result).expect("JSON")).expect("value"),
            expected
        );
        assert_eq!(record["now_ms"], reading);
        assert_eq!(original.record_events.len(), 1);
        assert_eq!(original.record_events[0].op, "read_text");
        assert_eq!(original.record_events[0].ordinal, 1);
        assert!(!record.to_string().contains("\"today\""));
        let (replay, checked) = replayed(&dir, &p, &record, "Clock", vec![], replay_on);
        checked.expect("record consumed");
        assert_eq!(replay.result().expect("replayed"), result);
    }

    // P6d3 L2: the same out-of-range clock reading fails before any read event, live and on replay.
    let reading = 253_402_300_800_000_u64;
    for backend in [Backend::Interp, Backend::Wasm(Arc::new(Wasm::new(None)))] {
        let options = Options {
            backend: backend.clone(),
            ..Options::default()
        }
        .with_effects(Arc::new(Grants::new(config(toml), dir.clone())), 7, reading);
        let (stopped, record) = recorded(&dir, &p, "Clock", vec![], kept(options), toml);
        let failure = stopped.result().expect_err("clock outside Date range");
        assert_eq!(failure.iter().map(|d| d.code).collect::<Vec<_>>(), [Code::EffectFailed]);
        assert_eq!(record["now_ms"], reading);
        assert!(stopped.record_events.is_empty());
        let (replay, checked) = replayed(&dir, &p, &record, "Clock", vec![], backend);
        checked.expect("failed run replayed");
        assert_eq!(replay.result().expect_err("replayed clock outside Date range"), failure);
    }
}
