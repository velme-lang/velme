//! `for` bindings at run time (`runtime/30` R-RUN-30, `language/12` R-GOAL-29–30): one call per item in list order,
//! run together in one wave under D-9 with the lowest failing index reported, each call's trace event carrying its
//! `index`, and the list assembled on the parent's budget; the same on every backend (`runtime/31` R-SBX-18).
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value as Json, json};
use velme_builtins::{BUILTINS_VERSION, Number, Value};
use velme_check::calls;
use velme_diagnostics::Code;
use velme_ir::IR_VERSION;
use velme_runtime::{
    Backend, CallStatus, Clock, GoalRun, Lock, Options, Registry, Store, Wasm, explain, run_goal, test_goal,
};
use velme_sema::hir::Program;
use velme_test_support::ir_json::{binary, builtin, input, literal, local, number, numbers};
use velme_test_support::{goal_id, install, program};

const FILE: &str = "loops.velme";

/// `Doubles` doubles each item; `Jobs` runs `Work` on each job, which counts `spin * spin` then divides by `div`, and
/// totals them a wave later; `Top` calls `Tight`, whose `memory=1kb` holds a list of at most 63 numbers; `Branchy` has
/// a `for` line in each arm of a `when` block, then a `choose` block over its name; each arm of `Steps` has a `for`
/// line and a line using another, in two sub-waves. `Pair` and `Riap` run `Work` beside a `for` line whose list overflows
/// their `memory=1kb`, in either source order; `Later`'s `for` line uses `Work`'s output; `Thrifty`'s condition spends most of
/// its `cpu=1ms` before its `for` line.
const SOURCE: &str = "language: velme/0.3

type Job:
    spin: Number
    div: Number

goal Double(x: Number) -> Number:
    plan: \"Multiply x by 2.\"

goal Work(job: Job) -> Number:
    plan: \"Count up to the spin, then divide by div.\"

goal Total(xs: List<Number>) -> Number:
    plan: \"Add them up.\"

goal Doubles(xs: List<Number>) -> List<Number>:
    call:
        ys = for x in xs: Double(x)
    plan: \"Return ys.\"
    check:
        - ys.length == xs.length
        - result == ys
    examples:
        - Doubles([1, 2]) == [2, 4]
        - Doubles([]) == []

goal Jobs(jobs: List<Job>) -> Number:
    call:
        outs = for j in jobs: Work(j)
        after = Total(outs)
    plan: \"Return after.\"

goal Tight(xs: List<Number>) -> List<Number>:
    budget memory=1kb
    call:
        ys = for x in xs: Double(x)
    plan: \"Return ys.\"

goal Top(xs: List<Number>) -> List<Number>:
    call:
        r = Tight(xs)
    plan: \"Return r.\"

goal Nested(xss: List<List<Number>>) -> List<List<Number>>:
    call:
        ys = for xs in xss: Doubles(xs)
    plan: \"Return ys.\"

goal Limited(xs: List<Number>) -> List<Number>:
    budget calls=3
    call:
        ys = for x in xs: Double(x)
    plan: \"Return ys.\"

goal Repeated(xss: List<List<Number>>) -> List<List<Number>>:
    call:
        ys = for xs in xss: Limited(xs)
    plan: \"Return ys.\"

goal Branchy(n: Number, xs: List<Number>) -> Number:
    call:
        when n > 0:
            ys = for x in xs: Double(x)
        otherwise:
            ys = for x in xs: Double(n)
        choose:
            when n > 5:
                t = Total(ys)
            otherwise:
                t = Double(n)
    plan: \"Return t.\"

goal Steps(n: Number, xs: List<Number>) -> Number:
    call:
        when n > 0:
            ys = for x in xs: Double(x)
            s = Total(ys)
        otherwise:
            s = Double(n)
            ys = for x in xs: Double(s)
    plan: \"Return s.\"

goal Pair(job: Job, xs: List<Number>) -> List<Number>:
    budget memory=1kb
    call:
        a = Work(job)
        ys = for x in xs: Double(x)
    plan: \"Return ys.\"

goal Riap(job: Job, xs: List<Number>) -> List<Number>:
    budget memory=1kb
    call:
        ys = for x in xs: Double(x)
        a = Work(job)
    plan: \"Return ys.\"

goal Later(job: Job, xs: List<Number>) -> List<Number>:
    call:
        a = Work(job)
        ys = for x in xs: Double(a)
    plan: \"Return ys.\"

goal Thrifty(pad: List<Number>, xs: List<Number>) -> List<Number>:
    budget cpu=1ms
    call:
        when every p in pad has p + p + p + p + p + p + p + p + p + p + p + p > 0:
            ys = for x in xs: Double(x)
        otherwise:
            ys = for x in xs: Double(x)
    plan: \"Return ys.\"
";

/// `n * n` for the number node `n`, counted up by one per element of `range(n)` inside each element of `range(n)`.
fn count(n: Json) -> Json {
    let range = builtin("range", &[n]);
    let inner = json!({"kind": "reduce", "list": range, "init": local("outer"),
                       "fn": {"acc": "sum", "param": "k", "body": binary("add", local("sum"), literal(1))}});
    json!({"kind": "reduce", "list": range, "init": literal(0),
           "fn": {"acc": "outer", "param": "i", "body": inner}})
}

fn field(of: Json, name: &str) -> Json {
    json!({"kind": "field", "of": of, "field": name})
}

/// The hand-written IR of goal `name` of [`SOURCE`], with the compiler's calls.
fn ir(program: &Program, name: &str) -> String {
    let job = json!({"t": "Record", "name": "Job"});
    let jobs = json!({"t": "List", "of": job});
    let xs = json!([["xs", numbers()]]);
    let (inputs, output, body) = match name {
        "Double" => (
            json!([["x", number()]]),
            number(),
            binary("mul", input("x"), literal(2)),
        ),
        "Work" => (
            json!([["job", job]]),
            number(),
            binary("div", count(field(input("job"), "spin")), field(input("job"), "div")),
        ),
        "Total" => (xs, number(), builtin("sum", &[input("xs")])),
        "Doubles" | "Tight" | "Limited" => (xs, numbers(), local("ys")),
        "Nested" | "Repeated" => {
            let lists = json!({"t": "List", "of": numbers()});
            (json!([["xss", lists]]), lists, local("ys"))
        }
        "Thrifty" => (json!([["pad", numbers()], ["xs", numbers()]]), numbers(), local("ys")),
        "Pair" | "Riap" | "Later" => (json!([["job", job], ["xs", numbers()]]), numbers(), local("ys")),
        "Jobs" => (json!([["jobs", jobs]]), number(), local("after")),
        "Top" => (xs, numbers(), local("r")),
        "Branchy" => (json!([["n", number()], ["xs", numbers()]]), number(), local("t")),
        "Steps" => (json!([["n", number()], ["xs", numbers()]]), number(), local("s")),
        _ => panic!("no goal {name}"),
    };
    let types = if matches!(name, "Work" | "Jobs" | "Pair" | "Riap" | "Later") {
        json!({"Job": {"fields": [["spin", number()], ["div", number()]]}})
    } else {
        json!({})
    };
    let calls = calls(program, goal_id(program, name)).expect("calls");
    json!({"effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": name, "types": types,
           "domains": {}, "inputs": inputs, "output": output, "calls": calls, "body": body})
    .to_string()
}

/// A project named `name` with every goal of [`SOURCE`] installed, and its checked program.
fn installed(name: &str) -> (PathBuf, Program) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("loops").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("project directory");
    let program = program(SOURCE);
    for goal in &program.goals {
        install(&dir, FILE, &program, &ir(&program, &goal.name));
    }
    (dir, program)
}

/// Runs `goal` of the program on `inputs` with `options`.
fn run(project: &Path, program: &Program, goal: &str, inputs: Vec<Value>, options: Options) -> GoalRun {
    let id = goal_id(program, goal);
    let lock = Lock::read(project).expect("lock").expect("a lock");
    let registry = Registry::load(program, id, FILE, &lock, &Store::new(project)).expect("registry");
    run_goal(program, id, SOURCE, &registry, inputs, options)
}

fn num(n: i64) -> Value {
    Value::from(Number::from(n))
}

fn nums(ns: &[i64]) -> Value {
    Value::list(ns.iter().map(|n| num(*n)).collect())
}

/// The `Job` `(spin, div)`.
fn job(spin: i64, div: i64) -> Value {
    Value::record(
        "Job",
        vec![("spin".to_owned(), num(spin)), ("div".to_owned(), num(div))],
    )
}

/// The list of `Job`s `(spin, div)`.
fn jobs(jobs: &[(i64, i64)]) -> Value {
    Value::list(jobs.iter().map(|(spin, div)| job(*spin, *div)).collect())
}

/// Every call of `run`, as `binding[index]:status`.
fn statuses(run: &GoalRun) -> Vec<String> {
    run.calls
        .iter()
        .map(|c| {
            let status = match c.status() {
                CallStatus::Ok => "ok",
                CallStatus::Failed => "failed",
                CallStatus::Skipped => "skipped",
            };
            let index = c.index.map(|k| format!("[{k}]")).unwrap_or_default();
            format!("{}{index}:{status}", c.binding)
        })
        .collect()
}

/// A number from a seeded sequence, so a test's "random" delays are the same on every run.
fn next(seed: &mut u64) -> i64 {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    i64::try_from(*seed >> 33).expect("fits") % 250
}

/// `for` over a 3-item list calls the child 3 times and binds the outputs in list order, each `call` event carrying its
/// `index`; over `[]` it calls nothing and binds `[]`; `velme explain` renders "For each … in …:" (AC-RUN-22, R-RUN-30).
#[test]
fn ac_run_22_one_call_per_item_in_list_order() {
    let (project, program) = installed("ac_run_22");
    let done = run(
        &project,
        &program,
        "Doubles",
        vec![nums(&[3, 1, 2])],
        Options::default(),
    );
    assert_eq!(done.result(), Ok(nums(&[6, 2, 4])));
    assert_eq!(statuses(&done), ["ys[0]:ok", "ys[1]:ok", "ys[2]:ok"]);
    let args: Vec<&[Value]> = done.calls.iter().map(|c| c.args.as_slice()).collect();
    assert_eq!(args, [[num(3)], [num(1)], [num(2)]]);
    let trace = done.trace(FILE).to_json();
    let events = trace["goal"]["calls"].as_array().cloned().expect("the goal's calls");
    let indexes: Vec<&Json> = events.iter().map(|e| &e["index"]).collect();
    assert_eq!(indexes, [&json!(0), &json!(1), &json!(2)]);
    assert!(events.iter().all(|e| e["wave"] == 1), "{events:#?}");
    let empty = run(&project, &program, "Doubles", vec![nums(&[])], Options::default());
    assert_eq!(empty.result(), Ok(nums(&[])));
    assert!(empty.calls.is_empty(), "{:#?}", empty.calls);
    // P4d1 review F2: over `[]` no `call` event either (R-RUN-29, R-RUN-30, D-194).
    let trace = empty.trace(FILE).to_json();
    assert!(trace["goal"]["calls"].as_array().is_none_or(Vec::is_empty), "{trace:#}");
    let text = explain(&program, goal_id(&program, "Doubles"), SOURCE).expect("explained");
    assert!(
        text.contains("First: For each x in xs: Double — Multiply x by 2.\n"),
        "{text}"
    );
}

/// Calls failing at indexes 1 and 3 fail the goal reporting index 1 whichever finished first, index 3 as a note; the
/// line using the list is `skipped` (AC-GOAL-33, R-GOAL-30).
#[test]
fn ac_goal_33_the_lowest_failing_index_is_reported() {
    let (project, program) = installed("ac_goal_33");
    // Index 1 counts far longer than index 3 before dividing by zero.
    let done = run(
        &project,
        &program,
        "Jobs",
        vec![jobs(&[(1, 1), (300, 0), (2, 1), (3, 0)])],
        Options::default(),
    );
    assert_eq!(
        statuses(&done),
        [
            "outs[0]:ok",
            "outs[1]:failed",
            "outs[2]:ok",
            "outs[3]:failed",
            "after:skipped"
        ]
    );
    let reported = done.outcome.as_ref().expect_err("Jobs fails").diagnostics();
    assert_eq!(reported.len(), 1);
    assert_eq!(
        reported[0].message,
        "`Jobs` failed because `Work` failed: `Work` tried to divide 90000 by 0, which has no answer."
    );
    assert_eq!(
        reported[0].notes,
        ["`Jobs` also failed because `Work` failed: `Work` tried to divide 9 by 0, which has no answer. [VL0602]"]
    );
}

/// Iterations 1 and 2 both fail: index 1's failure is reported across 100 runs with random delays, `--jobs` 1 and 8,
/// and every iteration's real outcome is in the trace (AC-RUN-23, R-RUN-30, D-9).
#[test]
fn ac_run_23_the_reported_index_is_the_same_whatever_finishes_first() {
    let (project, program) = installed("ac_run_23");
    let mut seed = 11;
    for round in 0..100 {
        let spins: Vec<i64> = (0..4).map(|_| next(&mut seed)).collect();
        let list = jobs(&[(spins[0], 1), (spins[1], 0), (spins[2], 0), (spins[3], 1)]);
        let jobs_n = if round % 2 == 0 { 1 } else { 8 };
        let done = run(
            &project,
            &program,
            "Jobs",
            vec![list],
            Options::default().with_jobs(jobs_n),
        );
        assert_eq!(
            statuses(&done),
            [
                "outs[0]:ok",
                "outs[1]:failed",
                "outs[2]:failed",
                "outs[3]:ok",
                "after:skipped"
            ],
            "{round}"
        );
        let reported = done.outcome.as_ref().expect_err("Jobs fails").diagnostics();
        assert_eq!(
            reported[0].message,
            format!(
                "`Jobs` failed because `Work` failed: `Work` tried to divide {} by 0, which has no answer.",
                spins[1] * spins[1]
            ),
            "{round}"
        );
        assert_eq!(
            reported[0].notes,
            [format!(
                "`Jobs` also failed because `Work` failed: `Work` tried to divide {} by 0, which has no answer. [VL0602]",
                spins[2] * spins[2]
            )],
            "{round}"
        );
        // The successes' values are real ones too.
        let value = |k: usize| {
            done.calls[k]
                .run
                .as_ref()
                .and_then(|r| r.outcome.as_ref().ok())
                .cloned()
        };
        assert_eq!(
            (value(0), value(3)),
            (Some(num(spins[0] * spins[0])), Some(num(spins[3] * spins[3])))
        );
    }
}

/// Assembling the list charges the parent 16 bytes plus the items' memory and 1 fuel per item: within `Tight`'s
/// `memory=1kb` 63 numbers fit (16 + 63 · 16 = 1024 bytes) and 64 fail with `VL0604` at that step, with the same
/// figures every run (AC-RUN-24, R-RUN-30, D-89).
#[test]
fn ac_run_24_assembling_the_list_is_charged_to_the_parent() {
    let (project, program) = installed("ac_run_24");
    let ones = |n: usize| nums(&vec![1; n]);
    let tight = |done: &GoalRun| done.calls[0].run.clone().expect("Tight ran");
    let fits = run(&project, &program, "Top", vec![ones(63)], Options::default());
    assert_eq!(fits.result(), Ok(nums(&[2; 63])));
    let inner = tight(&fits);
    assert_eq!(inner.memory, 1024);
    // 2 fuel per item, 1 for its argument (a `local` read) and 1 for assembling, beside the reads of the list and of
    // the body's `local`.
    assert_eq!(inner.fuel, 2 + 2 * 63);
    let smaller = tight(&run(&project, &program, "Top", vec![ones(61)], Options::default()));
    assert_eq!((smaller.fuel, smaller.memory), (2 + 2 * 61, 16 + 16 * 61));
    let over = run(&project, &program, "Top", vec![ones(64)], Options::default());
    let again = run(
        &project,
        &program,
        "Top",
        vec![ones(64)],
        Options::default().with_jobs(1),
    );
    assert_eq!(over, again);
    let inner = tight(&over);
    assert_eq!(statuses(&inner).len(), 64);
    assert!(statuses(&inner).iter().all(|s| s.ends_with(":ok")), "every call ran");
    let failed = inner.outcome.as_ref().expect_err("Tight fails");
    assert_eq!(failed.code(), Some(Code::MemoryLimitExceeded));
    assert_eq!(inner.memory, 1024, "the limit it reached");
    let reported = over.outcome.as_ref().expect_err("Top fails").diagnostics();
    assert_eq!(reported[0].code, Code::MemoryLimitExceeded);
}

/// AC-RUN-24, fuel half: `Thrifty`'s `cpu=1ms` is 100 000 fuel. Its condition over 3 844 numbers spends 26 a number,
/// so reading the list and 40 items (99 987 in all) fits but assembling them (1 fuel per item) doesn't: every call is
/// `ok` and `Thrifty` fails with `VL0601` at that step, the same under `--jobs 1`; 20 items fit with assembly (99 988).
#[test]
fn ac_run_24_assembling_the_list_is_charged_to_the_parents_fuel() {
    let (project, program) = installed("ac_run_24_fuel");
    let inputs = |n: usize| vec![nums(&vec![1; 3844]), nums(&vec![1; n])];
    let fits = run(&project, &program, "Thrifty", inputs(20), Options::default());
    assert_eq!(fits.result(), Ok(nums(&[2; 20])));
    assert_eq!(fits.fuel, 99_988);
    let over = run(&project, &program, "Thrifty", inputs(40), Options::default());
    let again = run(
        &project,
        &program,
        "Thrifty",
        inputs(40),
        Options::default().with_jobs(1),
    );
    assert_eq!(over, again);
    assert_eq!(statuses(&over).len(), 40);
    assert!(statuses(&over).iter().all(|s| s.ends_with(":ok")), "every call ran");
    let failed = over.outcome.as_ref().expect_err("Thrifty fails");
    assert_eq!(failed.code(), Some(Code::BudgetExceeded));
    assert_eq!(failed.path(), ["Thrifty"]);
}

/// P4d1 review F5: a `for` list whose assembly fails ranks at its binding's source position among the wave's failures
/// (R-RUN-09, R-RUN-30, D-194): `Pair` (`a` first) reports `Work`'s failure with the memory one as a note, `Riap` (`ys`
/// first) the reverse, its note reported too (a goal's own failure used to drop its wave's notes).
#[test]
fn p4d1_f5_a_failed_assembly_ranks_at_its_binding_in_source_order() {
    let (project, program) = installed("f5_assembly");
    let inputs = || vec![job(1, 0), nums(&[1; 64])];
    let work = "`Work` failed: `Work` tried to divide 1 by 0, which has no answer.";
    let pair = run(&project, &program, "Pair", inputs(), Options::default());
    let failed = pair.outcome.as_ref().expect_err("Pair fails");
    assert_eq!(failed.path(), ["Pair", "Work"]);
    let reported = failed.diagnostics();
    assert_eq!(reported[0].message, format!("`Pair` failed because {work}"));
    assert_eq!(reported[0].notes.len(), 1, "{:#?}", reported[0].notes);
    assert!(
        reported[0].notes[0].starts_with("`Pair` also failed: ") && reported[0].notes[0].ends_with("[VL0604]"),
        "{:#?}",
        reported[0].notes
    );
    let riap = run(&project, &program, "Riap", inputs(), Options::default());
    let failed = riap.outcome.as_ref().expect_err("Riap fails");
    assert_eq!(failed.path(), ["Riap"]);
    assert_eq!(failed.code(), Some(Code::MemoryLimitExceeded));
    // After the memory failure's own note on what it may allocate.
    assert_eq!(
        failed.diagnostics()[0].notes.last(),
        Some(&format!("`Riap` also failed because {work} [VL0602]"))
    );
    assert_eq!(failed.diagnostics()[0].notes.len(), 2, "{:#?}", failed.diagnostics());
    // The same whatever finishes first.
    let again = run(&project, &program, "Pair", inputs(), Options::default().with_jobs(1));
    assert_eq!(pair, again);
}

/// P4d1 review F1: a `for` line whose wave never starts has one `skipped` `call` event, without `index` (R-RUN-29,
/// R-RUN-30, D-194).
#[test]
fn p4d1_f1_a_skipped_for_line_has_one_event_without_an_index() {
    let (project, program) = installed("f1_skipped");
    let done = run(
        &project,
        &program,
        "Later",
        vec![job(1, 0), nums(&[1, 2, 3])],
        Options::default(),
    );
    assert_eq!(statuses(&done), ["a:failed", "ys:skipped"]);
    let trace = done.trace(FILE).to_json();
    let events = trace["goal"]["calls"].as_array().cloned().expect("the goal's calls");
    assert_eq!(events.len(), 2, "{events:#?}");
    assert_eq!(events[1]["binding"], "ys");
    assert_eq!(events[1]["outcome"], "skipped");
    assert!(events[1].get("index").is_none(), "{:#}", events[1]);
}

/// A WASM backend with no disk cache (R-SBX-20).
fn wasm() -> Arc<Wasm> {
    Arc::new(Wasm::new(None))
}

/// The trace as JSON without its timing fields, which differ from run to run (`runtime/30` §8): they end in `_us`.
fn without_durations(json: &Json) -> Json {
    match json {
        Json::Object(map) => Json::Object(
            map.iter()
                .filter(|(key, _)| !key.ends_with("_us"))
                .map(|(key, value)| (key.clone(), without_durations(value)))
                .collect(),
        ),
        Json::Array(items) => Json::Array(items.iter().map(without_durations).collect()),
        other => other.clone(),
    }
}

/// `for`, `when`/`otherwise` and `choose` programs give the same result and trace under `interp`, `wasm` and `auto`:
/// they are orchestration, not WASM nodes (AC-SBX-21, R-SBX-02, R-SBX-18).
#[test]
fn ac_sbx_21_call_forms_are_the_same_on_every_backend() {
    let (project, program) = installed("ac_sbx_21");
    let wasm = wasm();
    let backends = [Backend::Interp, Backend::Wasm(Arc::clone(&wasm)), Backend::Auto(wasm)];
    let cases: [(&str, Vec<Value>); 7] = [
        ("Branchy", vec![num(7), nums(&[1, 2, 3])]),
        ("Branchy", vec![num(-1), nums(&[1, 2])]),
        ("Branchy", vec![num(2), nums(&[])]),
        ("Jobs", vec![jobs(&[(3, 1), (4, 0), (5, 0)])]),
        ("Top", vec![nums(&[1; 64])]),
        ("Steps", vec![num(1), nums(&[1, 2])]),
        ("Steps", vec![num(-3), nums(&[1, 2])]),
    ];
    for (goal, inputs) in cases {
        let seen: Vec<(String, String)> = backends
            .iter()
            .map(|backend| {
                let options = Options {
                    backend: backend.clone(),
                    ..Options::default()
                };
                let done = run(&project, &program, goal, inputs.clone(), options);
                (
                    format!("{:?}", done.result()),
                    without_durations(&done.trace(FILE).to_json()).to_string(),
                )
            })
            .collect();
        assert_eq!(seen[0], seen[1], "{goal}: interp and wasm");
        assert_eq!(seen[0], seen[2], "{goal}: interp and auto");
    }
    // The first case took the `when` arm and the first `choose` arm, the second both `otherwise` arms.
    let options = Options::default();
    let taken = run(
        &project,
        &program,
        "Branchy",
        vec![num(7), nums(&[1, 2, 3])],
        options.clone(),
    );
    assert_eq!(taken.result(), Ok(num(12)));
    let other = run(&project, &program, "Branchy", vec![num(-1), nums(&[1, 2])], options);
    assert_eq!(other.result(), Ok(num(-2)));
    assert_eq!(statuses(&other), ["ys[0]:ok", "ys[1]:ok", "t:ok"]);
}

/// A `for` line's list is made before the next sub-wave of its arm starts, which reads it; and in the other arm a `for`
/// line runs after the line it reads (R-RUN-29, R-RUN-30).
#[test]
fn a_for_line_in_an_arm_feeds_the_next_sub_wave() {
    let (project, program) = installed("sub_waves");
    let done = run(
        &project,
        &program,
        "Steps",
        vec![num(1), nums(&[1, 2])],
        Options::default(),
    );
    assert_eq!(done.result(), Ok(num(6)));
    assert_eq!(statuses(&done), ["ys[0]:ok", "ys[1]:ok", "s:ok"]);
    let other = run(
        &project,
        &program,
        "Steps",
        vec![num(-3), nums(&[1, 2])],
        Options::default(),
    );
    assert_eq!(other.result(), Ok(num(-6)));
    assert_eq!(statuses(&other), ["s:ok", "ys[0]:ok", "ys[1]:ok"]);
    let args: Vec<&[Value]> = other.calls.iter().map(|c| c.args.as_slice()).collect();
    assert_eq!(args, [[num(-3)], [num(-6)], [num(-6)]]);
}

/// Verification gives the checks a `for` binding's value, the list of its calls' outputs (R-RUN-30, `compiler/22`
/// §6), on the examples and on generated inputs, `[]` included.
#[test]
fn checks_see_a_for_binding_as_its_list() {
    let (project, program) = installed("checks");
    let id = goal_id(&program, "Doubles");
    let lock = Lock::read(&project).expect("lock").expect("a lock");
    let registry = Registry::load(&program, id, FILE, &lock, &Store::new(&project)).expect("registry");
    let tested = test_goal(&program, id, SOURCE, &registry, &Options::default()).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(tested.examples, 2);
}

/// AC-RUN-25 counts the root and rejects the next invocation, without lifting max_list_size.
#[test]
fn ac_run_25_flat_and_nested_invocation_boundaries() {
    let (project, program) = installed("ac_run_25_boundaries");
    let wasm = wasm();
    for backend in [Backend::Interp, Backend::Wasm(Arc::clone(&wasm)), Backend::Auto(wasm)] {
        let options = Options {
            backend: backend.clone(),
            ..Options::default()
        };
        let below = run(
            &project,
            &program,
            "Doubles",
            vec![nums(&vec![1; 9_999])],
            options.clone(),
        );
        assert!(below.outcome.is_ok(), "{:?}", below.result());
        let above = run(
            &project,
            &program,
            "Doubles",
            vec![nums(&vec![1; 10_000])],
            options.clone(),
        );
        let diagnostics = above.result().expect_err("whole-run limit");
        assert_eq!(diagnostics[0].code, Code::RunLimitExceeded);
        let human = velme_diagnostics::render::render_human(&diagnostics, FILE, Some(SOURCE), false);
        let lines = velme_diagnostics::render::LineIndex::new(SOURCE);
        let json: Vec<_> = diagnostics
            .iter()
            .map(|d| velme_diagnostics::render::JsonDiagnostic::new(d, FILE, &lines))
            .collect();
        insta::assert_snapshot!("vl0611_human", human);
        insta::assert_snapshot!(
            "vl0611_json",
            serde_json::to_string_pretty(&json).expect("diagnostics serialize")
        );
        assert_eq!(above.stopped_by.as_ref().map(|s| s.0.as_str()), Some("max_goal_calls"));
        let nested = Value::list((0..3).map(|_| nums(&vec![1; 3_334])).collect());
        let above = run(&project, &program, "Nested", vec![nested], options);
        assert_eq!(above.outcome.unwrap_err().code(), Some(Code::RunLimitExceeded));
    }
}

/// A calls= cap applies separately to each invocation, including itself (AC-RUN-25).
#[test]
fn ac_run_25_calls_budget_is_per_invocation_across_backends() {
    let (project, program) = installed("ac_run_25_calls");
    let wasm = wasm();
    for backend in [Backend::Interp, Backend::Wasm(Arc::clone(&wasm)), Backend::Auto(wasm)] {
        let inputs = Value::list(vec![nums(&[1, 2]), nums(&[3, 4])]);
        let options = Options {
            backend: backend.clone(),
            ..Options::default()
        };
        let done = run(&project, &program, "Repeated", vec![inputs], options);
        assert!(done.outcome.is_ok(), "{:?}", done.result());
        let inputs = Value::list(vec![nums(&[1, 2]), nums(&[3, 4, 5])]);
        let options = Options {
            backend,
            ..Options::default()
        };
        let done = run(&project, &program, "Repeated", vec![inputs], options);
        assert_eq!(done.result().unwrap_err()[0].code, Code::RunLimitExceeded);
        assert_eq!(done.stopped_by.as_ref().map(|s| s.0.as_str()), Some("calls:Limited"));
    }
}

/// A clock at 0 for its first `after` readings and 301 s, past `max_wall_clock`, from then on.
#[derive(Debug)]
struct PassesAt {
    after: usize,
    reads: AtomicUsize,
}

impl Clock for PassesAt {
    fn now(&self) -> Duration {
        let i = self.reads.fetch_add(1, Ordering::SeqCst);
        Duration::from_millis(if i < self.after { 0 } else { 301_000 })
    }
}

/// P4 gate R2: `Limited` (`budget calls=3`) over three items crosses its cap at the third item's start. Once the
/// watchdog has fired no counter counts (D-207), so a clock that passes the limit while items are still to start makes
/// the run `VL0603`, never `VL0611`; a cap crossed before the clock passes still is `VL0611`. With one job the clock is
/// read at the watchdog's start, `Limited`'s start, its wave, then each item's start and its check before the body:
/// reading 5 is the second item's start, reading 7 the third's.
#[test]
fn p4_gate_r2_a_timeout_while_items_wait_to_start_is_never_a_calls_stop() {
    let (project, program) = installed("p4_gate_r2");
    let limited = |after| {
        let options = Options {
            clock: Arc::new(PassesAt {
                after,
                reads: AtomicUsize::new(0),
            }),
            ..Options::default().with_jobs(1)
        };
        run(&project, &program, "Limited", vec![nums(&[1, 2, 3])], options)
    };
    for after in [4, 5, 7] {
        let done = limited(after);
        assert_eq!(
            done.result().unwrap_err()[0].code,
            Code::Timeout,
            "passes at reading {after}"
        );
        assert_eq!(done.stopped_by, None, "passes at reading {after}");
        assert!(!done.reproducible());
    }
    let done = limited(100);
    assert_eq!(done.result().unwrap_err()[0].code, Code::RunLimitExceeded);
    assert_eq!(done.stopped_by.as_ref().map(|s| s.0.as_str()), Some("calls:Limited"));
}
