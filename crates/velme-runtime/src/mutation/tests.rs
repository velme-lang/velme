//! Locked mutation replays, using the same artifact reader and scheduler as ordinary verification.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use velme_builtins::Value as Input;
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_diagnostics::{Code, Diagnostic};
use velme_interp::Spent;
use velme_ir::mutate::enumerate;
use velme_ir::{Fingerprint, contract_key};
use velme_sema::hir::Program;
use velme_test_support::{goal_id, install, program, wired_goal};

use super::*;
use crate::{Clock, EffectConfig, GoalRun, Grants, Wasm, test_goal};

pub(crate) const FILE: &str = "mutation.velme";
const HEADER: &str = "language: velme/0.3\n\n";

pub(crate) struct Project {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) source: String,
    pub(crate) program: Program,
    pub(crate) lock: Lock,
    pub(crate) store: Store,
    artifacts: BTreeMap<String, Fingerprint>,
}

impl Project {
    pub(crate) fn new(source: &str, bodies: &[(&str, Value)]) -> Self {
        Self::with_header(HEADER, source, bodies)
    }

    pub(crate) fn with_header(header: &str, source: &str, bodies: &[(&str, Value)]) -> Self {
        let dir = tempfile::tempdir().expect("project");
        let source = format!("{header}{source}");
        fs::write(dir.path().join(FILE), &source).expect("source");
        let program = program(&source);
        let artifacts = bodies
            .iter()
            .map(|(name, body)| {
                let shell = wired_goal(&program, goal_id(&program, name)).expect("shell");
                let mut ir = serde_json::to_value(shell).expect("json");
                ir["body"] = body.clone();
                ((*name).to_owned(), install(dir.path(), FILE, &program, &ir.to_string()))
            })
            .collect();
        let lock = Lock::read(dir.path()).expect("read lock").expect("lock");
        let store = Store::new(dir.path());
        Self {
            dir,
            source,
            program,
            lock,
            store,
            artifacts,
        }
    }

    fn verify(&self, name: &str, options: &Options, duration: Duration) -> Result<MutationReport, Vec<Diagnostic>> {
        self.verify_goals(&[name], options, duration)
            .map(|mut reports| reports.pop().expect("one goal"))
    }

    fn verify_goals(
        &self,
        names: &[&str],
        options: &Options,
        duration: Duration,
    ) -> Result<Vec<MutationReport>, Vec<Diagnostic>> {
        let goals: Vec<_> = names.iter().map(|name| goal_id(&self.program, name)).collect();
        test_mutants(
            &self.program,
            &goals,
            &self.source,
            FILE,
            &self.lock,
            &self.store,
            options,
            duration,
        )
    }

    fn report(&self, name: &str) -> MutationReport {
        self.verify(name, &Options::default(), MUTATION_WALL_CLOCK)
            .expect("mutation report")
    }
}

pub(crate) fn literal(value: i64) -> Value {
    json!({"kind":"literal","type":{"t":"Number"},"value":value})
}

pub(crate) fn input(name: &str) -> Value {
    json!({"kind":"input","name":name})
}

pub(crate) fn local(name: &str) -> Value {
    json!({"kind":"local","name":name})
}

pub(crate) fn binary(op: &str, left: Value, right: Value) -> Value {
    json!({"kind":"binary","op":op,"left":left,"right":right})
}

pub(crate) fn condition(cond: Value, then: Value, otherwise: Value) -> Value {
    json!({"kind":"if","cond":cond,"then":then,"else":otherwise})
}

pub(crate) fn boolean(value: bool) -> Value {
    json!({"kind":"literal","type":{"t":"Boolean"},"value":value})
}

fn verdict(report: &MutationReport, path: &str, operator: &str) -> MutationVerdict {
    report
        .candidates
        .iter()
        .find(|entry| entry.path == path && entry.operator == operator)
        .unwrap_or_else(|| panic!("missing {operator} at {path}: {report:?}"))
        .verdict
}

pub(crate) fn codes(found: Vec<Diagnostic>) -> Vec<Code> {
    found.into_iter().map(|d| d.code).collect()
}

pub(crate) fn composite() -> Project {
    Project::new(
        "type Positive = Number where value > 0

goal Left(n: Number) -> Number:
    plan: \"Return four.\"
    check:
        - result == 4

goal Right(n: Number) -> Number:
    plan: \"Return two.\"
    check:
        - result == 2

goal Root(n: Positive) -> Number:
    budget calls=3
    call:
        a = Left(n)
        b = Right(n)
    plan: \"Add the two answers.\"
    examples:
        - Root(3) == 6
",
        &[
            ("Left", literal(4)),
            ("Right", literal(2)),
            ("Root", binary("add", local("a"), local("b"))),
        ],
    )
}

fn first_candidate(program: &Program, goal: GoalId, registry: &Registry) -> Arc<ValidIr> {
    let ir = registry.get(goal).expect("locked root").ir.goal();
    enumerate(
        ir,
        &Request {
            program,
            goal,
            calls: &ir.calls,
            origin: Origin::Complete,
        },
    )
    .expect("catalogue")
    .entries
    .into_iter()
    .find_map(|entry| match entry.outcome {
        Outcome::Candidate(candidate) => Some(Arc::from(candidate)),
        _ => None,
    })
    .expect("candidate")
}

#[test]
fn ac_cmp_11_the_scheduler_uses_an_ephemeral_root_with_locked_children() {
    let project = composite();
    let goal = goal_id(&project.program, "Root");
    let registry = Registry::load(&project.program, goal, FILE, &project.lock, &project.store).expect("registry");
    let candidate = first_candidate(&project.program, goal, &registry);
    let options = Options::default();
    let watchdog = Arc::new(Watchdog::start(&options));
    let before = tree(project.dir.path());
    let (run, _) = run_verification_case(
        &project.program,
        goal,
        &project.source,
        &registry,
        vec![velme_builtins::Value::Number(3_i64.into())],
        options,
        VerificationCase {
            candidate: Some(candidate),
            observer: None,
            watchdog,
        },
    );
    assert_eq!(run.result(), Ok(velme_builtins::Value::Number(2_i64.into())));
    assert_eq!(run.artifact, None);
    assert!(run.checks.is_empty());
    let children: Vec<_> = run
        .calls
        .iter()
        .map(|call| {
            let child = call.run.as_ref().expect("run child");
            assert_eq!(child.checks.len(), 1);
            child.artifact.expect("locked child")
        })
        .collect();
    assert_eq!(children, [project.artifacts["Left"], project.artifacts["Right"]]);
    assert_eq!(tree(project.dir.path()), before);
}

#[test]
fn ac_synth_120_the_original_suite_and_locks_are_required() {
    let project = composite();
    let report = project.report("Root");
    assert_eq!(report.candidates.len(), 1, "only the root is enumerated");
    assert_eq!(report.artifact_hash, project.artifacts["Root"]);
    assert_eq!(
        verdict(&report, "/body", "binary.add_to_sub"),
        MutationVerdict::Caught {
            code: Code::ExampleFailed,
            case: MutationCase::Example { index: 0 }
        }
    );

    let changed = project.source.replace("Return four.", "Return a fixed four.");
    let updated = program(&changed);
    let result = test_mutants(
        &updated,
        &[goal_id(&updated, "Root")],
        &changed,
        FILE,
        &project.lock,
        &project.store,
        &Options::default(),
        MUTATION_WALL_CLOCK,
    );
    assert_eq!(codes(result.expect_err("stale child")), [Code::LockStale]);

    assert_baseline_failures();
    assert_large_suite();
    assert_original_fixtures();
    replacement_generated_effects_keep_the_original_key_index_and_fresh_state();
}

#[test]
fn all_selected_preconditions_complete_before_candidates_share_one_watchdog() {
    let mut project = Project::new(
        "goal First() -> Number:
    plan: \"Return one.\"

goal Later() -> Number:
    plan: \"Return two.\"
",
        &[
            ("First", condition(boolean(true), literal(1), literal(1))),
            ("Later", literal(2)),
        ],
    );
    let fuel = Arc::new(AtomicU64::new(0));
    let options = Options {
        clock: Arc::new(FuelClock(Arc::clone(&fuel))),
        test_fuel_clock: Some(Arc::clone(&fuel)),
        ..Options::default()
    };
    let first = project.verify("First", &options, MUTATION_WALL_CLOCK).expect("first");
    let limit = Duration::from_nanos(fuel.swap(0, Ordering::Relaxed));
    let later = project.verify("Later", &options, limit).expect("later fits by itself");
    fuel.store(0, Ordering::Relaxed);
    let both = project
        .verify_goals(&["Later", "First", "First"], &options, MUTATION_WALL_CLOCK)
        .expect("goals in source order");
    assert_eq!(both, [first, later]);
    fuel.store(0, Ordering::Relaxed);
    let diagnostics = project
        .verify_goals(&["First", "Later"], &options, limit)
        .expect_err("the combined command exceeds either single-goal replay's allowance");
    assert_eq!(codes(diagnostics), [Code::Timeout]);

    project.source = project.source.replace("Return two.", "Return a fixed two.");
    project.program = program(&project.source);
    fuel.store(0, Ordering::Relaxed);
    // Give the command just enough time for First's baseline and part of its candidate replay.
    let limit = limit.checked_sub(Duration::from_nanos(1)).expect("replay used fuel");
    let diagnostics = project.verify("First", &options, limit).expect_err("candidate timeout");
    assert_eq!(codes(diagnostics), [Code::Timeout]);
    fuel.store(0, Ordering::Relaxed);
    let diagnostics = project
        .verify_goals(&["Later", "First"], &options, limit)
        .expect_err("the stale lock is known before any candidate can time out");
    assert_eq!(codes(diagnostics), [Code::LockStale]);
    assert!(options.clock.now() < limit);

    let options = Options {
        test_limits: (0, u64::MAX),
        ..Options::default()
    };
    let diagnostics = project
        .verify_goals(&["Later", "First"], &options, MUTATION_WALL_CLOCK)
        .expect_err("each selected goal contributes its ordinary failure");
    assert_eq!(codes(diagnostics), [Code::RunLimitExceeded, Code::LockStale]);
}

#[test]
fn command_watchdog_supersedes_an_earlier_example_contradiction() {
    let project = Project::new(
        "goal Contradiction() -> Number:
    plan: \"Return one.\"
    check:
        - result == 0
    examples:
        - Contradiction() == 1

goal Selected() -> Number:
    plan: \"Return two.\"
    examples:
        - Selected() == 2
",
        &[("Contradiction", literal(1)), ("Selected", literal(2))],
    );
    let diagnostics = project
        .verify("Selected", &Options::default(), MUTATION_WALL_CLOCK)
        .expect_err("ordinary source preflight failure");
    assert_eq!(codes(diagnostics), [Code::ExampleContradictsCheck]);

    let options = Options {
        clock: Arc::new(Ticking(AtomicU64::new(0))),
        ..Options::default()
    };
    let diagnostics = project
        .verify("Selected", &options, Duration::from_millis(1))
        .expect_err("deadline passes between the two example goals");
    assert_eq!(codes(diagnostics), [Code::Timeout]);
}

#[test]
fn command_watchdog_during_baseline_supersedes_a_stale_lock() {
    let mut project = Project::new(
        "goal Stale() -> Number:
    plan: \"Return one.\"

goal Replay() -> Number:
    plan: \"Return two.\"
",
        &[("Stale", literal(1)), ("Replay", literal(2))],
    );
    project.source = project.source.replace("Return one.", "Return a fixed one.");
    project.program = program(&project.source);
    let fuel = Arc::new(AtomicU64::new(0));
    let options = Options {
        clock: Arc::new(FuelClock(Arc::clone(&fuel))),
        test_fuel_clock: Some(Arc::clone(&fuel)),
        ..Options::default()
    };
    let diagnostics = project
        .verify_goals(&["Stale", "Replay"], &options, Duration::ZERO)
        .expect_err("the current goal's baseline crosses the command deadline");
    assert!(fuel.load(Ordering::Relaxed) > 0);
    assert_eq!(codes(diagnostics), [Code::Timeout]);
}

#[test]
fn a_later_current_goal_with_a_failing_baseline_prevents_candidate_replay() {
    let project = Project::new(
        "goal First() -> Number:
    plan: \"Return one.\"

goal Later() -> Number:
    plan: \"Return two.\"
    examples:
        - Later() == 2
",
        &[
            ("First", condition(boolean(true), literal(1), literal(1))),
            ("Later", literal(0)),
        ],
    );
    let fuel = Arc::new(AtomicU64::new(0));
    let options = Options {
        clock: Arc::new(FuelClock(Arc::clone(&fuel))),
        test_fuel_clock: Some(Arc::clone(&fuel)),
        ..Options::default()
    };
    assert!(
        !project
            .verify("First", &options, MUTATION_WALL_CLOCK)
            .expect("first")
            .candidates
            .is_empty()
    );
    let limit = Duration::from_nanos(fuel.swap(0, Ordering::Relaxed) - 1);
    let diagnostics = project
        .verify("First", &options, limit)
        .expect_err("first's candidates exceed the limit");
    assert_eq!(codes(diagnostics), [Code::Timeout]);

    fuel.store(0, Ordering::Relaxed);
    let diagnostics = project
        .verify_goals(&["First", "Later"], &options, limit)
        .expect_err("both locks are current, but Later's example fails in its baseline");
    assert_eq!(codes(diagnostics), [Code::ExampleFailed]);
}

fn assert_baseline_failures() {
    let cases = [
        (
            "    check:\n        - result == 0\n",
            literal(1),
            Code::ExampleContradictsCheck,
        ),
        ("", literal(0), Code::ExampleFailed),
    ];
    for (check, body, expected) in cases {
        let source = format!(
            "goal Read(n: Number) -> Number:\n    plan: \"Read.\"\n{check}    examples:\n        - Read(1) == 1\n"
        );
        let project = Project::new(&source, &[("Read", body)]);
        let result = project.verify("Read", &Options::default(), MUTATION_WALL_CLOCK);
        assert_eq!(codes(result.expect_err("baseline rejects")), [expected]);
    }
    let sum = ["sum(range(10000))"; 6].join(" + ");
    let source = format!(
        "goal Heavy(n: Number) -> Number:\n    budget cpu=1ms\n    plan: \"Return n.\"\n    check:\n        - {sum} > 0\n    examples:\n        - Heavy(1) == 1\n"
    );
    let project = Project::new(&source, &[("Heavy", input("n"))]);
    let result = project.verify("Heavy", &Options::default(), MUTATION_WALL_CLOCK);
    assert_eq!(codes(result.expect_err("fuel in source check")), [Code::BudgetExceeded]);

    let generated = Project::new(
        "goal Good() -> Number:
    plan: \"Return one.\"

goal Bad(n: Number) -> Number:
    plan: \"Return a positive number.\"
    check:
        - result > 0
",
        &[
            ("Good", condition(boolean(true), literal(1), literal(2))),
            ("Bad", condition(boolean(true), literal(0), literal(1))),
        ],
    );
    let options = Options::default();
    let id = goal_id(&generated.program, "Bad");
    let registry = Registry::load(&generated.program, id, FILE, &generated.lock, &generated.store).expect("registry");
    let ordinary =
        test_goal(&generated.program, id, &generated.source, &registry, &options).expect_err("ordinary failure");
    assert_eq!(generated.report("Good").branch_coverage.covered, 1);
    let mutation = generated
        .verify_goals(&["Good", "Bad"], &options, MUTATION_WALL_CLOCK)
        .expect_err("failed baseline suppresses every report, including Good's observed hit");
    assert_eq!(mutation, ordinary);
}

#[test]
fn composite_preflight_uses_locked_children_and_given_fixtures() {
    let project = Project::new(
        "goal Child() -> Number:
    effects clock
    plan: \"Read the clock.\"

goal Root() -> Number:
    effects clock
    call:
        x = Child()
    plan: \"Return x.\"
    check:
        - result == x
    examples:
        - Root() == 3 given:
            now_ms() == 2
",
        &[
            ("Child", json!({"kind":"effect","op":"now_ms","args":[]})),
            ("Root", local("x")),
        ],
    );
    let errors = project
        .verify("Root", &Options::default(), MUTATION_WALL_CLOCK)
        .expect_err("source contradiction");
    assert_eq!(codes(errors), [Code::ExampleContradictsCheck]);
}

#[test]
fn source_check_fuel_failure_takes_precedence_over_a_missing_lock() {
    let sum = ["sum(range(10000))"; 6].join(" + ");
    let source = format!(
        "goal Heavy(n: Number) -> Number:\n    budget cpu=1ms\n    plan: \"Return n.\"\n    check:\n        - {sum} > 0\n    examples:\n        - Heavy(1) == 1\n"
    );
    let mut project = Project::new(&source, &[("Heavy", input("n"))]);
    project.lock = Lock::new(project.program.language_version.clone());
    let errors = project
        .verify("Heavy", &Options::default(), MUTATION_WALL_CLOCK)
        .expect_err("source check takes precedence");
    assert_eq!(codes(errors), [Code::BudgetExceeded]);
}

#[test]
fn composite_preflight_keeps_bindings_resolved_before_a_later_call_cap() {
    let project = Project::new(
        "goal Child(n: Number) -> Number:
    plan: \"Return n.\"

goal Root(ns: List<Number>) -> Number:
    budget calls=2
    call:
        known = Child(1)
        later = for n in ns: Child(known)
    plan: \"Return two.\"
    check:
        - result == known
    examples:
        - Root([0]) == 2
",
        &[("Child", input("n")), ("Root", literal(2))],
    );
    let id = goal_id(&project.program, "Root");
    let registry = Registry::load(&project.program, id, FILE, &project.lock, &project.store).expect("registry");
    let options = Options::default();
    let ordinary =
        test_goal(&project.program, id, &project.source, &registry, &options).expect_err("ordinary call cap");
    assert_eq!(codes(ordinary), [Code::RunLimitExceeded]);

    let diagnostics = project
        .verify("Root", &options, MUTATION_WALL_CLOCK)
        .expect_err("source contradiction before baseline replay");
    assert_eq!(codes(diagnostics), [Code::ExampleContradictsCheck]);
}

#[test]
fn unselected_example_preflight_aborts_on_worker_panic() {
    #[derive(Debug)]
    struct OwnerClock(std::thread::ThreadId);

    impl Clock for OwnerClock {
        fn now(&self) -> Duration {
            assert_eq!(std::thread::current().id(), self.0, "injected worker panic");
            Duration::ZERO
        }
    }

    let project = composite_with_binding_check();
    let options = Options {
        clock: Arc::new(OwnerClock(std::thread::current().id())),
        ..Options::default()
    };
    let command = Arc::new(Watchdog::start(&options));
    let failures = test_locked(
        &project.program,
        &[goal_id(&project.program, "Selected")],
        &project.source,
        FILE,
        &project.lock,
        &project.store,
        &options,
        &command,
        &mut Duration::default(),
    )
    .expect_err("unselected goal's preflight worker panicked");
    let attributed: Vec<_> = failures
        .into_iter()
        .map(|failure| (failure.goal, failure.diagnostic.code))
        .collect();
    assert_eq!(attributed, [(None, Code::InternalError)]);
    assert!(
        crate::verification::example_contradictions(
            &Arc::new(project.program.clone()),
            &project.source,
            FILE,
            Some(project.lock.pins()),
            &project.store,
            &options,
            None,
        )
        .is_empty()
    );
}

#[test]
fn example_preflight_propagates_internal_lock_load_failure() {
    use velme_sema::hir::{Type, TypeId};

    let mut project = composite_with_binding_check();
    // Put a bad record reference behind a lock read, without altering Root's example checks or call wiring.
    let broken = goal_id(&project.program, "Selected");
    project.program.goals[broken.0].output = Type::Record(TypeId(usize::MAX));
    assert!(matches!(
        crate::load(&project.program, broken, FILE, &project.lock, &project.store),
        Err(crate::EntryError::Internal)
    ));
    let options = Options::default();
    assert!(
        crate::verification::example_contradictions(
            &Arc::new(project.program.clone()),
            &project.source,
            FILE,
            Some(project.lock.pins()),
            &project.store,
            &options,
            None,
        )
        .is_empty()
    );
    let diagnostics = project
        .verify("Child", &options, MUTATION_WALL_CLOCK)
        .expect_err("internal error loading an unselected goal's lock for preflight");
    assert_eq!(codes(diagnostics), [Code::InternalError]);
}

#[test]
fn example_preflight_propagates_internal_scheduler_outcome() {
    let project = composite_with_binding_check();
    let goal = goal_id(&project.program, "Root");
    let registry = Registry::load(&project.program, goal, FILE, &project.lock, &project.store).expect("registry");
    let ir = velme_check::calls(&project.program, goal)
        .and_then(|calls| velme_ir::validate_calls(&project.program, goal, calls))
        .expect("wiring");
    let options = Options {
        effects: Arc::new(NoLiveEffects),
        ..Options::default()
    };
    let watchdog = Arc::new(Watchdog::start(&options));
    let bindings = |watchdog| {
        crate::sched::run_example_bindings(
            &project.program,
            goal,
            &project.source,
            &registry,
            Vec::new(),
            options.clone(),
            ir.clone(),
            watchdog,
        )
    };
    assert_eq!(bindings(None).expect("ordinary unbound child"), [None]);
    let diagnostic = bindings(Some(watchdog)).expect_err("child evaluator panicked");
    assert_eq!(diagnostic.code, Code::InternalError);
}

fn composite_with_binding_check() -> Project {
    Project::new(
        "goal Child() -> Number:
    effects clock
    plan: \"Read the clock.\"

goal Root() -> Number:
    effects clock
    call:
        x = Child()
    plan: \"Return x.\"
    check:
        - result == x
    examples:
        - Root() == 1 given:
            now_ms() == 1

goal Selected() -> Number:
    plan: \"Return one.\"
",
        &[
            ("Child", json!({"kind":"effect","op":"now_ms","args":[]})),
            ("Root", local("x")),
            ("Selected", literal(1)),
        ],
    )
}

#[test]
fn stopped_wave_distinguishes_a_call_cap_from_a_completed_child_abort() {
    let project = Project::new(
        "goal Child(n: Number) -> Number:
    plan: \"Return n.\"

goal Root(ns: List<Number>) -> Number:
    budget calls=2
    call:
        children = for n in ns: Child(n)
    plan: \"Return one.\"
    examples:
        - Root([3, 4]) == 1
",
        &[("Child", input("n")), ("Root", literal(1))],
    );
    let id = goal_id(&project.program, "Root");
    let registry = Registry::load(&project.program, id, FILE, &project.lock, &project.store).expect("registry");
    let options = Options::default();
    let ordinary =
        test_goal(&project.program, id, &project.source, &registry, &options).expect_err("ordinary call cap");
    let watched = project
        .verify("Root", &options, MUTATION_WALL_CLOCK)
        .expect_err("baseline call cap");
    assert_eq!(watched, ordinary);
    assert_eq!(codes(watched), [Code::RunLimitExceeded]);

    // Whichever child starts, its missing artifact is a real failure in the capped wave.
    let broken = Registry::of(BTreeMap::from([(id, registry.get(id).expect("root").clone())]));
    let (run, _) = run_verification_case(
        &project.program,
        id,
        &project.source,
        &broken,
        vec![velme_builtins::Value::list(vec![
            velme_builtins::Value::Number(
                3_i64.into()
            );
            2
        ])],
        options.clone(),
        VerificationCase {
            candidate: None,
            observer: None,
            watchdog: Arc::new(Watchdog::start(&options)),
        },
    );
    assert_eq!(
        codes(run.result().expect_err("completed child aborted")),
        [Code::InternalError]
    );
}

fn assert_large_suite() {
    let mut source =
        String::from("goal Last(n: Number) -> Number:\n    plan: \"One at 64, zero elsewhere.\"\n    examples:\n");
    use std::fmt::Write;
    for index in 0..=64 {
        writeln!(&mut source, "        - Last({index}) == {}", i32::from(index == 64)).expect("format");
    }
    let project = Project::new(
        &source,
        &[(
            "Last",
            condition(binary("eq", input("n"), literal(64)), literal(1), literal(0)),
        )],
    );
    let id = goal_id(&project.program, "Last");
    let key = contract_key(&project.program, id).expect("contract");
    let suite = velme_synth::goal_inputs(&project.program, id, &project.source, key).expect("suite");
    assert_eq!((suite.examples, suite.inputs.len()), (65, 65));
    let report = project.report("Last");
    assert_eq!(report.generated_inputs, 0);
    assert_eq!(
        report.branch_coverage.sites,
        [branch_site("/body", BranchKind::If, &["then", "else"])]
    );
    assert_eq!(
        verdict(&report, "/body/then", "literal.nonzero_to_zero"),
        MutationVerdict::Caught {
            code: Code::ExampleFailed,
            case: MutationCase::Example { index: 64 }
        }
    );
}

pub(crate) fn effect_project() -> Project {
    let read =
        |name| json!({"kind":"effect","op":"read_text","args":[{"kind":"literal","type":{"t":"Text"},"value":name}]});
    Project::new(
        r#"goal Read(n: Number) -> Text?:
    effects read
    plan: "Read a."
    examples:
        - Read(1) == "one" given:
            read_text("a") == "one"
        - Read(1) == "two" given:
            read_text("a") == "two"
            read_text("b") == "different"
"#,
        &[("Read", condition(boolean(true), read("a"), read("b")))],
    )
}

fn assert_original_fixtures() {
    let project = effect_project();
    let report = project.report("Read");
    assert_eq!(
        verdict(&report, "/body/cond", "literal.bool_flip"),
        MutationVerdict::Stopped {
            code: Code::EffectNotGiven,
            case: MutationCase::Example { index: 0 }
        }
    );
    assert_eq!(
        report.counts.caught, 0,
        "the missing first fixture wins over the later differing answer"
    );
}

fn replacement_generated_effects_keep_the_original_key_index_and_fresh_state() {
    let project = Project::new(
        "goal Read(n: Number) -> Number:
    effects clock
    plan: \"Read the clock and return one.\"
    check:
        - result == 1
    examples:
        - Read(7) == 1 given:
            now_ms() == 2
",
        &[(
            "Read",
            json!({
                "kind": "let",
                "bind": [["reading", {"kind": "effect", "op": "now_ms", "args": []}]],
                "body": condition(
                    boolean(true), literal(1),
                    condition(binary("eq", input("n"), literal(1)), literal(0), literal(1)),
                )
            }),
        )],
    );
    let goal = goal_id(&project.program, "Read");
    let registry = Registry::load(&project.program, goal, FILE, &project.lock, &project.store).expect("registry");
    let options = Options::default();
    let command = Arc::new(Watchdog::start(&options));
    let replay = Replay {
        program: Arc::new(project.program.clone()),
        goal,
        target: &project.program.goals[goal.0],
        source: &project.source,
        registry: &registry,
        options,
        command: &command,
    };
    let (suite, _) = replay.baseline().expect("baseline with generated effects");
    let candidate = first_candidate(&project.program, goal, &registry);
    let (verdict, case) = replay.verify(&suite, 0, Some(&candidate), None);
    let Verdict::Rejected(rejection) = verdict else {
        panic!("replacement should fail the check at n = 1")
    };
    assert_eq!((rejection.cause.code, case, suite.examples), (Code::CheckFailed, 2, 1));
    assert_eq!(suite.inputs[case].json, r#"{"n":1}"#);
    assert_eq!(
        replay.classify(&suite, &candidate).expect("classified"),
        MutationVerdict::Caught {
            code: Code::CheckFailed,
            case: MutationCase::Generated { index: 1 },
        }
    );

    let original = VerificationEffects::Generated {
        contract_key: contract_key(&project.program, goal).expect("original key"),
        case: 1,
        results: Arc::default(),
    };
    let handler = crate::verification::options(&replay.program, &replay.options, &original).effects;
    let answer = handler
        .perform_with_stop(&[], 0, "now_ms", &[], &|| false)
        .result
        .expect("generated clock");
    let expected = format!("now_ms() == {}", velme_ir::display_value(&answer));
    assert!(rejection.verbose.contains(&expected), "{}", rejection.verbose);
    assert_eq!(
        rejection.verbose.matches("now_ms() ==").count(),
        1,
        "{}",
        rejection.verbose
    );
}

#[test]
fn catalogue_screening_counts_and_order_are_preserved() {
    let project = Project::new(
        "type Never = Number where value >= 1 and value <= 6 and value is whole and (value > 100 or value < 0)\n\n\
         goal Probe(n: Never, flag: Boolean, text: Text) -> List<Number>:\n    plan: \"Return numbers.\"\n",
        &[(
            "Probe",
            json!({
                "kind":"let", "bind":[
                    ["concat", binary("add", input("text"), input("text"))],
                    ["same", condition(input("flag"), input("n"), input("n"))]
                ],
                "body":{"kind":"list", "of":{"t":"Number"}, "items":vec![literal(0); 64]}
            }),
        )],
    );
    let report = project.report("Probe");
    assert_eq!(
        report.counts,
        MutationCounts {
            untested: 62,
            attempted: 64,
            invalid: 1,
            duplicates: 1,
            omitted: 2,
            ..MutationCounts::default()
        }
    );
    for (index, candidate) in report.candidates.iter().enumerate() {
        assert_eq!(candidate.path, format!("/body/body/items/{index}"));
        assert_eq!(candidate.verdict, MutationVerdict::Untested);
    }
    assert_eq!(
        report.counts.attempted,
        report.candidates.len() + report.counts.invalid + report.counts.duplicates
    );
}

#[test]
fn report_preserves_suite_and_artifact_identity_without_candidates() {
    let project = Project::new(
        "goal Echo(n: Number) -> Number:
    plan: \"Return n.\"
    examples:
        - Echo(7) == 7
",
        &[("Echo", input("n"))],
    );
    let report = project.report("Echo");
    assert_eq!(report.artifact_hash, project.artifacts["Echo"]);
    assert_eq!(report.language_version, project.program.language_version);
    assert_eq!(report.examples, 1);
    assert_eq!(report.generated_inputs, 63);
    assert!(report.candidates.is_empty());
    assert_eq!(report.counts, MutationCounts::default());
}

#[test]
fn mutation_report_json_shape() {
    let artifact_hash = "b3:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        .parse()
        .expect("fingerprint");
    let report = |goal, examples, generated_inputs, candidates, counts, branch_coverage| MutationReport {
        trust: Default::default(),
        goal: GoalId(goal),
        artifact_hash,
        language_version: "0.3".to_owned(),
        examples,
        generated_inputs,
        candidates,
        counts,
        branch_coverage,
    };
    let candidate = |path: &str, operator, verdict| MutationResult {
        path: path.to_owned(),
        operator,
        verdict,
    };
    let reports = [
        report(
            0,
            1,
            63,
            vec![
                candidate(
                    "/body",
                    "binary.add_to_sub",
                    MutationVerdict::Caught {
                        code: Code::CheckFailed,
                        case: MutationCase::Example { index: 0 },
                    },
                ),
                candidate(
                    "/body/lhs",
                    "literal.nonzero_to_zero",
                    MutationVerdict::Stopped {
                        code: Code::RunLimitExceeded,
                        case: MutationCase::Generated { index: 2 },
                    },
                ),
                candidate("/body/rhs", "literal.zero_to_one", MutationVerdict::Survived),
            ],
            MutationCounts {
                caught: 1,
                stopped: 1,
                survived: 1,
                untested: 0,
                attempted: 64,
                invalid: 60,
                duplicates: 1,
                omitted: 2,
            },
            BranchCoverage {
                covered: 3,
                total: 6,
                sites: vec![
                    branch_site("/body", BranchKind::If, &["then", "else"]),
                    branch_site("/body/else", BranchKind::Any, &[]),
                    branch_site("/body/then", BranchKind::UnwrapOr, &["present"]),
                ],
            },
        ),
        report(
            1,
            0,
            0,
            vec![candidate("/body", "literal.bool_flip", MutationVerdict::Untested)],
            MutationCounts {
                untested: 1,
                attempted: 1,
                ..MutationCounts::default()
            },
            BranchCoverage::default(),
        ),
        report(2, 1, 63, vec![], MutationCounts::default(), BranchCoverage::default()),
    ];
    assert_eq!(
        serde_json::to_string(&reports).expect("JSON report"),
        concat!(
            r#"[{"goal":0,"artifact_hash":"b3:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","#,
            r#""language_version":"0.3","examples":1,"generated_inputs":63,"candidates":["#,
            r#"{"path":"/body","operator":"binary.add_to_sub","verdict":{"status":"caught","code":"VL0501","#,
            r#""case":{"kind":"example","index":0}}},"#,
            r#"{"path":"/body/lhs","operator":"literal.nonzero_to_zero","verdict":{"status":"stopped","code":"VL0611","#,
            r#""case":{"kind":"generated","index":2}}},"#,
            r#"{"path":"/body/rhs","operator":"literal.zero_to_one","verdict":{"status":"survived"}}],"#,
            r#""counts":{"caught":1,"stopped":1,"survived":1,"untested":0,"attempted":64,"invalid":60,"duplicates":1,"omitted":2},"#,
            r#""branch_coverage":{"covered":3,"total":6,"sites":[{"path":"/body","kind":"if","covered":["then","else"]},"#,
            r#"{"path":"/body/else","kind":"any","covered":[]},{"path":"/body/then","kind":"unwrap_or","covered":["present"]}]}},"#,
            r#"{"goal":1,"artifact_hash":"b3:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","#,
            r#""language_version":"0.3","examples":0,"generated_inputs":0,"candidates":["#,
            r#"{"path":"/body","operator":"literal.bool_flip","verdict":{"status":"untested"}}],"#,
            r#""counts":{"caught":0,"stopped":0,"survived":0,"untested":1,"attempted":1,"invalid":0,"duplicates":0,"omitted":0},"#,
            r#""branch_coverage":{"covered":0,"total":0,"sites":[]}},"#,
            r#"{"goal":2,"artifact_hash":"b3:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","#,
            r#""language_version":"0.3","examples":1,"generated_inputs":63,"candidates":[],"#,
            r#""counts":{"caught":0,"stopped":0,"survived":0,"untested":0,"attempted":0,"invalid":0,"duplicates":0,"omitted":0},"#,
            r#""branch_coverage":{"covered":0,"total":0,"sites":[]}}]"#,
        )
    );
}

#[test]
fn ac_synth_121_contract_catches_stops_survivors_and_empty_suites() {
    let project = Project::new(
        "type Positive = Number where value > 0

goal Checked(n: Number) -> Number:
    plan: \"Return n plus one.\"
    check:
        - result == n + 1

goal Domain(n: Number) -> Positive:
    plan: \"Return one.\"

goal Equal() -> Number:
    plan: \"Always return one.\"
",
        &[
            ("Checked", binary("add", input("n"), literal(1))),
            (
                "Domain",
                binary("add", binary("mul", input("n"), literal(0)), literal(1)),
            ),
            ("Equal", condition(boolean(true), literal(1), literal(1))),
        ],
    );
    assert_eq!(
        verdict(&project.report("Checked"), "/body", "binary.add_to_sub"),
        MutationVerdict::Caught {
            code: Code::CheckFailed,
            case: MutationCase::Generated { index: 0 }
        }
    );
    assert_eq!(
        verdict(&project.report("Domain"), "/body", "binary.add_to_sub"),
        MutationVerdict::Caught {
            code: Code::OutputOutsideDomain,
            case: MutationCase::Generated { index: 0 }
        }
    );
    assert_eq!(
        verdict(&project.report("Equal"), "/body/cond", "literal.bool_flip"),
        MutationVerdict::Survived
    );
    assert_eq!(composite().report("Root").counts.caught, 1);
    assert_original_fixtures();

    let cost = ["sum(range(10000))"; 6].join(" + ");
    let source = format!(
        "goal Heavy() -> Number:\n    budget cpu=1ms\n    plan: \"Return one.\"\n    check:\n        - result == 1 or {cost} > 0\n"
    );
    let project = Project::new(&source, &[("Heavy", condition(boolean(true), literal(1), literal(2)))]);
    let report = project.report("Heavy");
    assert_eq!(
        verdict(&report, "/body/cond", "literal.bool_flip"),
        MutationVerdict::Stopped {
            code: Code::BudgetExceeded,
            case: MutationCase::Generated { index: 0 }
        }
    );
    assert_eq!(report.counts.caught, 0);

    assert_same_case_verdict_precedence();
    replacement_run_limit_is_stopped_and_serializes_only_its_diagnostic_code();

    let project = Project::new(
        "type Never = Number where value >= 1 and value <= 6 and value is whole and (value > 100 or value < 0)

goal Empty(n: Never) -> Number:
    plan: \"Return a constant.\"
",
        &[("Empty", literal(1))],
    );
    let report = project.report("Empty");
    assert_eq!(report.counts.untested, 1);
    assert_eq!(report.candidates[0].verdict, MutationVerdict::Untested);
    assert_eq!(report.branch_coverage, BranchCoverage::default());
}

fn assert_same_case_verdict_precedence() {
    let cost = ["sum(range(10000))"; 6].join(" + ");
    let source = format!(
        "goal Heavy() -> Number:
    budget cpu=1ms
    plan: \"Return one.\"
    check:
        - result == 1 or {cost} > 0
    examples:
        - Heavy() == 1

goal Checked() -> Number:
    plan: \"Return one.\"
    check:
        - result == 1
    examples:
        - Checked() == 1
"
    );
    let body = condition(boolean(true), literal(1), literal(2));
    let project = Project::new(&source, &[("Heavy", body.clone()), ("Checked", body)]);
    let case = MutationCase::Example { index: 0 };
    assert_eq!(
        ["Heavy", "Checked"].map(|goal| verdict(&project.report(goal), "/body/cond", "literal.bool_flip")),
        [
            MutationVerdict::Stopped {
                code: Code::BudgetExceeded,
                case,
            },
            MutationVerdict::Caught {
                code: Code::CheckFailed,
                case,
            },
        ]
    );
}

fn replacement_run_limit_is_stopped_and_serializes_only_its_diagnostic_code() {
    let project = Project::new(
        "goal Sized() -> Number:\n    plan: \"Return one.\"\n",
        &[("Sized", condition(boolean(true), literal(1), literal(100_000)))],
    );
    let options = Options {
        test_limits: (u64::MAX, 3),
        ..Options::default()
    };
    let report = project
        .verify("Sized", &options, MUTATION_WALL_CLOCK)
        .expect("run limit is a verdict");
    let verdict = verdict(&report, "/body/cond", "literal.bool_flip");
    assert_eq!(
        verdict,
        MutationVerdict::Stopped {
            code: Code::RunLimitExceeded,
            case: MutationCase::Generated { index: 0 }
        }
    );
    assert_eq!(
        serde_json::to_value(verdict).expect("serialized verdict"),
        json!({"status":"stopped", "code":Code::RunLimitExceeded, "case":{"kind":"generated", "index":0}})
    );
    assert_eq!(report.counts.stopped, 2);
    assert_eq!(report.counts.caught, 0);
}

#[test]
fn ac_synth_121_oversized_mutant_output_stops_before_root_checks() {
    use velme_builtins::limits::MAX_OUTPUT_BYTES;

    let cost = ["sum(range(10000))"; 6].join(" + ");
    let source = format!(
        "goal Sized() -> Text:
    budget cpu=1ms
    plan: \"Return empty text.\"
    check:
        - result == \"\" or {cost} > 0
"
    );
    let bytes = usize::try_from(MAX_OUTPUT_BYTES).expect("output cap fits usize");
    let text = |value: &str| json!({"kind":"literal","type":{"t":"Text"},"value":value});
    let mut bindings = vec![json!(["chunk", text(&"x".repeat(bytes / 16))])];
    for (part, doubled) in [
        ("chunk", "twice"),
        ("twice", "four"),
        ("four", "eight"),
        ("eight", "full"),
    ] {
        bindings.push(json!([doubled, binary("add", local(part), local(part))]));
    }
    let too_large = json!({"kind":"let", "bind":bindings, "body":local("full")});
    let body = condition(boolean(true), text(""), too_large);
    let project = Project::new(&source, &[("Sized", body)]);
    let goal = goal_id(&project.program, "Sized");
    let checks = GoalChecks::new(&project.program, goal, &project.source).expect("root checks");
    let invocation = Invocation {
        inputs: Vec::new(),
        bindings: Vec::new(),
        result: Input::Text("x".repeat(bytes).into()),
        fuel: 0,
        memory: 0,
    };
    let error = checks.run(&invocation).expect_err("root check would exhaust fuel");
    assert_eq!(error.code, Code::BudgetExceeded);
    assert_eq!(
        verdict(&project.report("Sized"), "/body/cond", "literal.bool_flip"),
        MutationVerdict::Stopped {
            code: Code::SizeLimitExceeded,
            case: MutationCase::Generated { index: 0 },
        }
    );
}

#[test]
fn root_checks_can_push_the_combined_child_and_body_fuel_over_the_run_cap() {
    let project = Project::new(
        "goal Child() -> Number:
    plan: \"Return one.\"

goal Root() -> Number:
    call:
        child = Child()
    plan: \"Return the child's answer.\"
    check:
        - result == 1 or sum(range(64)) > 0
    examples:
        - Root() == 1
",
        &[
            ("Child", literal(1)),
            ("Root", condition(boolean(true), local("child"), literal(2))),
        ],
    );
    let goal = goal_id(&project.program, "Root");
    let registry = Registry::load(&project.program, goal, FILE, &project.lock, &project.store).expect("registry");
    let candidate = first_candidate(&project.program, goal, &registry);
    let measure = |candidate| {
        let options = Options::default();
        let watchdog = Arc::new(Watchdog::start(&options));
        let (run, _) = run_verification_case(
            &project.program,
            goal,
            &project.source,
            &registry,
            Vec::new(),
            options,
            VerificationCase {
                candidate,
                observer: None,
                watchdog,
            },
        );
        let child = run.calls[0].run.as_ref().expect("child ran").fuel;
        let invocation = Invocation {
            inputs: Vec::new(),
            bindings: run.bindings.clone(),
            result: run.result().expect("body ran"),
            fuel: run.fuel,
            memory: run.memory,
        };
        let checks = GoalChecks::new(&project.program, goal, &project.source).expect("root checks");
        let (checked, spent) = checks.run_measured(&invocation);
        assert!(checked.expect("within invocation fuel").failures().is_empty());
        (child, run.fuel, spent.fuel - run.fuel)
    };
    let (child, body, check) = measure(Some(candidate));
    let (base_child, base_body, base_check) = measure(None);
    let combined = child + body + check;
    let max_fuel = combined - 1;
    assert!(child > 0 && body > 0 && check > 0);
    assert!(child + body <= max_fuel && body + check <= max_fuel && child + check <= max_fuel);
    assert!(base_child + base_body + base_check <= max_fuel);
    let replay = |max_fuel| {
        let options = Options {
            test_limits: (max_fuel, u64::MAX),
            ..Options::default()
        };
        project.verify("Root", &options, MUTATION_WALL_CLOCK)
    };
    let verdict_at = |limit| {
        let report = replay(limit).expect("passing baseline");
        verdict(&report, "/body/cond", "literal.bool_flip")
    };
    assert_eq!(
        verdict_at(combined),
        MutationVerdict::Caught {
            code: Code::ExampleFailed,
            case: MutationCase::Example { index: 0 }
        }
    );
    assert_eq!(
        verdict_at(max_fuel),
        MutationVerdict::Stopped {
            code: Code::RunLimitExceeded,
            case: MutationCase::Example { index: 0 }
        }
    );
    assert!(base_check > 0);
    let errors = replay(base_child + base_body).expect_err("baseline root check also exceeds the run cap");
    assert_eq!(codes(errors), [Code::RunLimitExceeded]);
}

#[derive(Debug)]
struct Ticking(AtomicU64);

impl Clock for Ticking {
    fn now(&self) -> Duration {
        Duration::from_millis(self.0.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Debug)]
pub(crate) struct FuelClock(pub(crate) Arc<AtomicU64>);

impl Clock for FuelClock {
    fn now(&self) -> Duration {
        Duration::from_nanos(self.0.load(Ordering::Relaxed))
    }
}

#[derive(Debug)]
pub(crate) struct NoLiveEffects;

impl EffectHandler for NoLiveEffects {
    fn perform_with_stop(
        &self,
        _: &[InvocationStep],
        _: u64,
        op: &str,
        _: &[velme_builtins::Value],
        _: &StopCheck<'_>,
    ) -> EffectOutcome {
        panic!("live effect: {op}");
    }
}

#[derive(Debug)]
struct ProxiedEffect;

impl EffectHandler for ProxiedEffect {
    fn perform_with_stop(
        &self,
        _: &[InvocationStep],
        _: u64,
        _: &str,
        _: &[velme_builtins::Value],
        _: &StopCheck<'_>,
    ) -> EffectOutcome {
        EffectOutcome {
            result: Ok(velme_builtins::Value::text("test")),
            retries: 0,
            proxied: true,
        }
    }
}

pub(crate) fn tree(path: &Path) -> BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)> {
    let mut result = BTreeMap::new();
    for entry in fs::read_dir(path).expect("directory") {
        let entry = entry.expect("directory entry");
        let path = entry.path();
        // fs::metadata, not DirEntry::metadata: on Windows the latter reads the parent listing's cached directory
        // times, which lag (a `.velme\tmp` mtime changed between two snapshots in CI).
        let meta = fs::metadata(&path).expect("metadata");
        let data = (!meta.is_dir()).then(|| fs::read(&path).expect("file"));
        result.insert(path.clone(), (meta.modified().expect("mtime"), data));
        if meta.is_dir() {
            result.extend(tree(&path));
        }
    }
    result
}

#[test]
fn ac_synth_122_jobs_backend_effect_isolation_and_watchdogs() {
    let project = composite();
    let before = tree(project.dir.path());
    let backend = Arc::new(Wasm::new(None));
    let mut options = Options {
        jobs: 1,
        backend: Backend::Wasm(Arc::clone(&backend)),
        ..Options::default()
    };
    let single = project
        .verify("Root", &options, MUTATION_WALL_CLOCK)
        .expect("first replay");
    options.jobs = 4;
    let parallel = project
        .verify("Root", &options, MUTATION_WALL_CLOCK)
        .expect("duplicate request");
    assert_eq!(
        serde_json::to_vec(&single).expect("json"),
        serde_json::to_vec(&parallel).expect("json")
    );
    assert_eq!(backend.cache_counts(), (0, 0));
    assert_eq!(tree(project.dir.path()), before);

    let effects = effect_project();
    options.effects = Arc::new(NoLiveEffects);
    options.keep_events = true;
    options.record_events = true;
    let before = tree(effects.dir.path());
    let isolated = effects
        .verify("Read", &options, MUTATION_WALL_CLOCK)
        .expect("stub replay");
    assert!(isolated.counts.stopped > 0);
    assert_eq!(tree(effects.dir.path()), before);

    let save = Project::new(
        "goal Save() -> OutputFile:\n    effects write\n    plan: \"Return a file.\"\n",
        &[(
            "Save",
            json!({"kind":"record", "type":"OutputFile", "fields":{
                "path":{"kind":"literal","type":{"t":"Text"},"value":"out/value.txt"},
                "text":condition(boolean(true),
                    json!({"kind":"literal","type":{"t":"Text"},"value":"one"}),
                    json!({"kind":"literal","type":{"t":"Text"},"value":"two"}))
            }}),
        )],
    );
    fs::create_dir(save.dir.path().join("out")).expect("write grant directory");
    let config = EffectConfig {
        write: vec!["out".into()],
        ..EffectConfig::default()
    };
    options.writes = Some(Arc::new(Grants::new(config, save.dir.path().into())));
    options.commit_writes = true;
    let before = tree(save.dir.path());
    assert!(
        save.verify("Save", &options, MUTATION_WALL_CLOCK)
            .expect("write-free replay")
            .counts
            .survived
            > 0
    );
    assert_eq!(tree(save.dir.path()), before);

    options.clock = Arc::new(Ticking(AtomicU64::new(0)));
    let command = project.verify("Root", &options, Duration::from_millis(10));
    assert_eq!(codes(command.expect_err("command watchdog")), [Code::Timeout]);
    options.max_wall_clock = Duration::from_millis(1);
    let case = project.verify("Root", &options, MUTATION_WALL_CLOCK);
    assert_eq!(codes(case.expect_err("case watchdog")), [Code::Timeout]);

    assert_candidate_internal_error_aborts(&project);
    assert_proxy_evidence_aborts(&effects);
    watchdog_after_first_candidate_discards_accumulated_verdicts();
}

fn watchdog_after_first_candidate_discards_accumulated_verdicts() {
    let project = Project::new(
        "goal Equal() -> Number:\n    plan: \"Return one.\"\n",
        &[("Equal", condition(boolean(true), literal(1), literal(1)))],
    );
    let goal = goal_id(&project.program, "Equal");
    let registry = Registry::load(&project.program, goal, FILE, &project.lock, &project.store).expect("registry");
    let fuel = Arc::new(AtomicU64::new(0));
    let options = Options {
        clock: Arc::new(FuelClock(Arc::clone(&fuel))),
        test_fuel_clock: Some(Arc::clone(&fuel)),
        ..Options::default()
    };
    let command = Arc::new(Watchdog::start(&options));
    let replay = Replay {
        program: Arc::new(project.program.clone()),
        goal,
        target: &project.program.goals[goal.0],
        source: &project.source,
        registry: &registry,
        options: options.clone(),
        command: &command,
    };
    let (suite, coverage) = replay.baseline().expect("baseline");
    assert_eq!(coverage.sites, [branch_site("/body", BranchKind::If, &["then"])]);
    let first = first_candidate(&project.program, goal, &registry);
    assert_eq!(
        replay.classify(&suite, &first).expect("first verdict"),
        MutationVerdict::Survived
    );
    // Calibrate by completed replay fuel. Clock reads and catalogue polls themselves cost nothing.
    let limit = Duration::from_nanos(fuel.swap(0, Ordering::Relaxed));
    let errors = project
        .verify("Equal", &options, limit)
        .expect_err("a later timeout suppresses the completed baseline's coverage report");
    assert_eq!(codes(errors), [Code::Timeout]);
    assert!(options.clock.now() > limit);
}

fn assert_proxy_evidence_aborts(project: &Project) {
    let goal = goal_id(&project.program, "Read");
    let registry = Registry::load(&project.program, goal, FILE, &project.lock, &project.store).expect("registry");
    let options = Options {
        effects: Arc::new(ProxiedEffect),
        ..Options::default()
    };
    let watchdog = Arc::new(Watchdog::start(&options));
    let (run, _) = run_verification_case(
        &project.program,
        goal,
        &project.source,
        &registry,
        vec![velme_builtins::Value::Number(1_i64.into())],
        options,
        VerificationCase {
            candidate: Some(first_candidate(&project.program, goal, &registry)),
            observer: None,
            watchdog,
        },
    );
    assert_eq!(
        codes(run.result().expect_err("proxied result must abort")),
        [Code::InternalError]
    );
}

fn assert_candidate_internal_error_aborts(project: &Project) {
    let goal = goal_id(&project.program, "Root");
    let registry = Registry::load(&project.program, goal, FILE, &project.lock, &project.store).expect("registry");
    let options = Options::default();
    let command = Arc::new(Watchdog::with_limit(&options, MUTATION_WALL_CLOCK));
    let replay = Replay {
        program: Arc::new(project.program.clone()),
        goal,
        target: &project.program.goals[goal.0],
        source: &project.source,
        registry: &registry,
        options,
        command: &command,
    };
    let (mut suite, _) = replay.baseline().expect("baseline");
    let candidate = first_candidate(&project.program, goal, &registry);
    // Simulate a broken generator. The scheduler refuses the replay with VL0607 before any mutant verdict exists.
    suite.inputs[0].args[0] = velme_builtins::Value::Number(0_i64.into());
    let result = replay.classify(&suite, &candidate);
    assert_eq!(
        codes(result.expect_err("internal scheduler failure")),
        [Code::InternalError]
    );
}

fn branch_site(path: &str, kind: BranchKind, covered: &[&'static str]) -> BranchSite {
    BranchSite {
        path: path.to_owned(),
        kind,
        covered: covered.to_vec(),
    }
}

fn coverage_project(header: &str) -> Project {
    let numbers = |items: &[i64]| json!({"kind":"list","of":{"t":"Number"},"items":items.iter().copied().map(literal).collect::<Vec<_>>()});
    let predicate = |kind, items: &[i64]| {
        json!({"kind":kind,"list":numbers(items),"fn":{"param":"x","body":
            condition(binary("gt", local("x"), literal(0)), boolean(true), boolean(false))}})
    };
    let narrow = |of, default| json!({"kind":"unwrap_or","of":of,"default":default});
    let divide = || binary("div", literal(1), literal(0));
    let args = [
        binary(
            "and",
            input("flag"),
            condition(boolean(true), boolean(true), boolean(false)),
        ),
        binary(
            "or",
            input("flag"),
            condition(boolean(false), boolean(true), boolean(false)),
        ),
    ];
    let logic = json!({
        "kind":"letfn",
        "fns":[{"name":"choose","params":[["a",{"t":"Boolean"}],["b",{"t":"Boolean"}]],
            "output":{"t":"Boolean"},"body":condition(local("a"), local("b"), boolean(false))}],
        "body":condition(
            json!({"kind":"apply","fn":"choose","args":args}),
            narrow(input("opt"), condition(boolean(true), literal(10), literal(11))),
            narrow(predicate("find", &[4, 0]), condition(boolean(false), literal(0), divide())),
        )
    });
    let collections = json!({"kind":"let","bind":[
        ["kept", predicate("filter", &[0, 1, 0, 1])],
        ["first", predicate("find", &[1, 0])],
        ["every", predicate("all", &[0, 1])],
        ["some", predicate("any", &[1, 0])],
        ["empty", predicate("filter", &[])],
        ["later_first", predicate("find", &[0, 1])],
        ["later_every", predicate("all", &[1, 0])],
        ["later_some", predicate("any", &[0, 1])],
    ],"body":local("some")});
    Project::with_header(
        header,
        "goal Logic(flag: Boolean, opt: Number?) -> Number:
    plan: \"Choose a number.\"
    examples:
        - Logic(true, 7) == 7
        - Logic(true, nothing) == 10

goal Collections() -> Boolean:
    plan: \"Visit predicates.\"

goal Mid(n: Number) -> Number:
    plan: \"Return the input.\"

goal Root(n: Number) -> Number:
    call:
        a = Mid(n)
        b = Mid(0)
        when n > 0 or n == 0:
            v = Logic(true, n)
        otherwise:
            v = Logic(false, nothing)
    plan: \"Return the value.\"
    check:
        - result > 0 or result == 0
    examples:
        - Root(2) == 2

goal Fail(flag: Boolean) -> Number:
    plan: \"Fail when the flag is true.\"
",
        &[
            ("Logic", logic),
            ("Collections", collections),
            ("Mid", input("n")),
            (
                "Root",
                condition(binary("gt", local("a"), local("b")), local("v"), literal(4)),
            ),
            ("Fail", condition(input("flag"), divide(), literal(3))),
        ],
    )
}

#[test]
fn ac_run_56_locked_branch_sites_and_hits_follow_the_baseline() {
    let project = coverage_project(HEADER);
    assert_branch_coverage_golden(&project, "0.3");
    assert_branch_coverage_golden(&coverage_project("language: velme/0.4\n\n"), "0.4");
    assert_root_coverage_across_jobs(&project);
    assert_branch_decision_timing();
    assert_recursive_branch_identity();
    assert_coverage_has_no_mutant_cap();
    assert_eq!(
        serde_json::to_value(project.report("Mid").branch_coverage).expect("coverage JSON"),
        json!({"covered": 0, "total": 0, "sites": []})
    );
}

fn assert_branch_coverage_golden(project: &Project, language_version: &str) {
    use BranchKind::*;
    let report = project.report("Logic");
    assert_eq!((report.examples, report.generated_inputs), (2, 62));
    assert_eq!(report.artifact_hash, project.artifacts["Logic"]);
    assert_eq!(report.language_version, language_version);
    assert_resolvable_branch_paths(project, &report);
    assert_eq!(
        report.branch_coverage,
        BranchCoverage {
            covered: 16,
            total: 24,
            sites: vec![
                branch_site("/body/body", If, &["then", "else"]),
                branch_site("/body/body/cond/args/0", And, &["rhs", "skipped"]),
                branch_site("/body/body/cond/args/0/right", If, &["then"]),
                branch_site("/body/body/cond/args/1", Or, &["rhs", "skipped"]),
                branch_site("/body/body/cond/args/1/right", If, &["else"]),
                branch_site("/body/body/else", UnwrapOr, &["present"]),
                branch_site("/body/body/else/default", If, &[]),
                branch_site("/body/body/else/of", Find, &["true"]),
                branch_site("/body/body/else/of/fn/body", If, &["then"]),
                branch_site("/body/body/then", UnwrapOr, &["present", "default"]),
                branch_site("/body/body/then/default", If, &["then"]),
                branch_site("/body/fns/0/body", If, &["then", "else"]),
            ],
        }
    );
    let report = project.report("Collections");
    assert_eq!(report.artifact_hash, project.artifacts["Collections"]);
    assert_eq!(report.language_version, language_version);
    assert_resolvable_branch_paths(project, &report);
    assert_eq!(
        report.branch_coverage,
        BranchCoverage {
            covered: 22,
            total: 32,
            sites: vec![
                branch_site("/body/bind/0/1", Filter, &["true", "false"]),
                branch_site("/body/bind/0/1/fn/body", If, &["then", "else"]),
                branch_site("/body/bind/1/1", Find, &["true"]),
                branch_site("/body/bind/1/1/fn/body", If, &["then"]),
                branch_site("/body/bind/2/1", All, &["false"]),
                branch_site("/body/bind/2/1/fn/body", If, &["else"]),
                branch_site("/body/bind/3/1", Any, &["true"]),
                branch_site("/body/bind/3/1/fn/body", If, &["then"]),
                branch_site("/body/bind/4/1", Filter, &[]),
                branch_site("/body/bind/4/1/fn/body", If, &[]),
                branch_site("/body/bind/5/1", Find, &["true", "false"]),
                branch_site("/body/bind/5/1/fn/body", If, &["then", "else"]),
                branch_site("/body/bind/6/1", All, &["true", "false"]),
                branch_site("/body/bind/6/1/fn/body", If, &["then", "else"]),
                branch_site("/body/bind/7/1", Any, &["true", "false"]),
                branch_site("/body/bind/7/1/fn/body", If, &["then", "else"]),
            ],
        }
    );
}

fn assert_resolvable_branch_paths(project: &Project, report: &MutationReport) {
    let artifact = project.store.get(report.artifact_hash).expect("original artifact");
    let encoded = serde_json::to_value(&artifact.ir).expect("original IR JSON");
    for site in &report.branch_coverage.sites {
        assert!(encoded.pointer(&site.path).is_some(), "{}", site.path);
    }
}

fn assert_root_coverage_across_jobs(project: &Project) {
    let goal = goal_id(&project.program, "Root");
    let registry = Registry::load(&project.program, goal, FILE, &project.lock, &project.store).expect("registry");
    let root = |jobs, test_delay_mid| {
        let options = Options {
            jobs,
            test_delay_mid,
            ..Options::default()
        };
        let run = crate::run_goal(
            &project.program,
            goal,
            &project.source,
            &registry,
            vec![velme_builtins::Value::Number(2_i64.into())],
            options.clone(),
        );
        assert!(run.result().is_ok());
        let (a, b) = (&run.calls[0], &run.calls[1]);
        assert_eq!((a.binding.as_ref(), b.binding.as_ref()), ("a", "b"));
        assert_eq!(a.wave, b.wave);
        let a_end = a.run.as_ref().expect("first child ran").timing.end;
        let b_end = b.run.as_ref().expect("second child ran").timing.end;
        if test_delay_mid == 0 {
            assert!(a_end < b_end, "first child should finish first");
        } else {
            assert!(b_end < a_end, "delayed first child should finish last");
        }
        project
            .verify("Root", &options, MUTATION_WALL_CLOCK)
            .expect("composite report")
    };
    let single = root(1, 0);
    assert_resolvable_branch_paths(project, &single);
    assert_eq!(
        single.branch_coverage,
        BranchCoverage {
            covered: 2,
            total: 2,
            sites: vec![branch_site("/body", BranchKind::If, &["then", "else"])],
        }
    );
    assert_eq!(
        serde_json::to_vec(&single).unwrap(),
        serde_json::to_vec(&root(4, 50)).unwrap()
    );
}

fn coverage_failure_project() -> Project {
    let divide_by_zero = || binary("div", literal(1), literal(0));
    let compare_quotient = |op| binary(op, binary("div", literal(1), input("n")), literal(0));
    let failing_boolean = || binary("gt", divide_by_zero(), literal(0));
    let numbers = json!({"kind":"list","of":{"t":"Number"},"items":[literal(1)]});
    let expensive = (0..6).fold(literal(0), |sum, _| {
        let range = json!({"kind":"builtin","name":"range","args":[literal(10000)]});
        binary("add", sum, json!({"kind":"builtin","name":"sum","args":[range]}))
    });
    Project::new(
        "goal IfFails(n: Number) -> Number:
    plan: \"Evaluate a fallible condition and arm.\"

goal AndFails(n: Number) -> Boolean:
    plan: \"Evaluate a fallible conjunction.\"

goal OrFails(n: Number) -> Boolean:
    plan: \"Evaluate a fallible disjunction.\"

goal NarrowFails(n: Number) -> Number:
    plan: \"Evaluate a fallible optional and default.\"

goal PredicateFails(xs: List<Number>) -> List<Number>:
    plan: \"Keep numbers with a positive reciprocal.\"

goal FuelFails() -> Number:
    budget cpu=1ms
    plan: \"Sum large ranges.\"
",
        &[
            (
                "IfFails",
                condition(compare_quotient("gt"), divide_by_zero(), literal(0)),
            ),
            ("AndFails", binary("and", compare_quotient("gt"), failing_boolean())),
            ("OrFails", binary("or", compare_quotient("lt"), failing_boolean())),
            (
                "NarrowFails",
                json!({"kind":"unwrap_or", "default": divide_by_zero(), "of": {
                    "kind":"find", "list": numbers, "fn":{"param":"x","body":compare_quotient("lt")}
                }}),
            ),
            (
                "PredicateFails",
                json!({"kind":"filter", "list":input("xs"), "fn":{"param":"x","body":
                    binary("gt", binary("div", literal(1), local("x")), literal(0))}}),
            ),
            ("FuelFails", condition(boolean(true), expensive, divide_by_zero())),
        ],
    )
}

fn run_coverage_case(
    project: &Project,
    name: &str,
    inputs: &[Input],
    backend: Backend,
    observe: bool,
) -> (GoalRun, Option<BranchCoverage>) {
    let goal = goal_id(&project.program, name);
    let registry = Registry::load(&project.program, goal, FILE, &project.lock, &project.store).expect("registry");
    let observer = observe.then(|| {
        let locked = registry.get(goal).expect("locked goal");
        Arc::new(BranchObserver::new(&locked.ir, || Ok(())).expect("observer"))
    });
    let options = Options {
        backend,
        ..Options::default()
    };
    let watchdog = Arc::new(Watchdog::start(&options));
    let (run, _) = run_verification_case(
        &project.program,
        goal,
        &project.source,
        &registry,
        inputs.to_vec(),
        options,
        VerificationCase {
            candidate: None,
            observer: observer.clone(),
            watchdog,
        },
    );
    (run, observer.as_deref().map(BranchObserver::report))
}

fn numbers_input(numbers: &[i64]) -> Input {
    Input::list(numbers.iter().map(|&n| Input::Number(n.into())).collect())
}

fn assert_branch_decision_timing() {
    use BranchKind::*;
    let project = coverage_failure_project();
    for (name, kind, hit) in [
        ("IfFails", If, "then"),
        ("AndFails", And, "rhs"),
        ("OrFails", Or, "rhs"),
        ("NarrowFails", UnwrapOr, "default"),
    ] {
        for (operand, outcomes) in [(0_i64, &[][..]), (1, &[hit][..])] {
            let inputs = [Input::Number(operand.into())];
            let (run, coverage) = run_coverage_case(&project, name, &inputs, Backend::Interp, true);
            assert_eq!(codes(run.result().expect_err(name)), [Code::ArithmeticError]);
            assert_eq!(
                coverage.expect("coverage").sites[0],
                branch_site("/body", kind, outcomes),
                "{name}"
            );
        }
    }
    for (items, outcomes) in [
        (&[0, 1][..], &[][..]),
        (&[1, 0, -1][..], &["true"][..]),
        (&[-1, 0, 1][..], &["false"][..]),
    ] {
        let inputs = [numbers_input(items)];
        let (run, coverage) = run_coverage_case(&project, "PredicateFails", &inputs, Backend::Interp, true);
        assert_eq!(codes(run.result().expect_err("failing visit")), [Code::ArithmeticError]);
        assert_eq!(
            coverage.expect("coverage").sites,
            [branch_site("/body", Filter, outcomes)]
        );
    }
}

fn assert_recursive_branch_identity() {
    let apply = |arg| json!({"kind":"apply","fn":"visit","args":[arg]});
    let recurse = apply(binary("sub", local("n"), literal(1)));
    let project = Project::new(
        "goal Twice() -> Number:
    plan: \"Call the same function from two places.\"
",
        &[(
            "Twice",
            json!({"kind":"letfn", "fns":[{
                "name":"visit", "params":[["n",{"t":"Number"}]], "output":{"t":"Number"},
                "body":condition(binary("gt", local("n"), literal(0)), recurse, literal(1))
            }], "body":binary("add", apply(literal(0)), apply(literal(1)))}),
        )],
    );
    assert_eq!(
        project.report("Twice").branch_coverage.sites,
        [branch_site("/body/fns/0/body", BranchKind::If, &["then", "else"])]
    );
}

fn assert_coverage_has_no_mutant_cap() {
    let items: Vec<_> = (0..65)
        .map(|_| condition(input("flag"), literal(1), literal(0)))
        .collect();
    let project = Project::new(
        "type Never = Number where value >= 1 and value <= 6 and value is whole and (value > 100 or value < 0)

goal Wide(n: Never, flag: Boolean) -> List<Number>:
    plan: \"Return one number per condition.\"
",
        &[("Wide", json!({"kind":"list","of":{"t":"Number"},"items":items}))],
    );
    let report = project.report("Wide");
    assert_eq!((report.examples, report.generated_inputs), (0, 0));
    assert_eq!(report.counts.attempted, 64);
    assert!(report.counts.omitted > 0);
    assert_eq!(
        report.branch_coverage,
        BranchCoverage {
            covered: 0,
            total: 130,
            sites: (0..65)
                .map(|i| branch_site(&format!("/body/items/{i}"), BranchKind::If, &[]))
                .collect(),
        }
    );
}

#[test]
fn ac_run_57_branch_observation_preserves_execution() {
    let project = coverage_project(HEADER);
    let failures = coverage_failure_project();
    let wasm = Backend::Wasm(Arc::new(Wasm::new(None)));
    for (project, name, inputs, failure) in [
        (
            &project,
            "Logic",
            vec![Input::Boolean(true), Input::Number(7_i64.into())],
            None,
        ),
        (&project, "Logic", vec![Input::Boolean(true), Input::Nothing], None),
        (&project, "Logic", vec![Input::Boolean(false), Input::Nothing], None),
        (&project, "Collections", vec![], None),
        (&project, "Root", vec![Input::Number(5_i64.into())], None),
        (&project, "Root", vec![Input::Number((-1_i64).into())], None),
        (
            &project,
            "Fail",
            vec![Input::Boolean(true)],
            Some(Code::ArithmeticError),
        ),
        (&project, "Fail", vec![Input::Boolean(false)], None),
        (
            &failures,
            "PredicateFails",
            vec![numbers_input(&[1, 0, -1])],
            Some(Code::ArithmeticError),
        ),
        (&failures, "FuelFails", vec![], Some(Code::BudgetExceeded)),
    ] {
        let run = |backend, observe| run_coverage_case(project, name, &inputs, backend, observe);
        let (plain, _) = run(Backend::Interp, false);
        let (observed, coverage) = run(Backend::Interp, true);
        assert!(coverage.expect("coverage").covered > 0, "{name}");
        assert_eq!(plain.outcome, observed.outcome, "{name}");
        assert_eq!(plain.result(), observed.result(), "{name}");
        assert_eq!(
            Spent {
                fuel: plain.fuel,
                memory: plain.memory
            },
            Spent {
                fuel: observed.fuel,
                memory: observed.memory
            },
            "{name}"
        );
        fn without_timings(run: &GoalRun) -> Value {
            fn strip(event: &mut Value) {
                if let Some(event) = event.as_object_mut() {
                    for key in ["start_us", "end_us", "duration_us"] {
                        event.remove(key);
                    }
                    if let Some(calls) = event.get_mut("calls").and_then(Value::as_array_mut) {
                        for call in calls {
                            if let Some(run) = call.get_mut("run") {
                                strip(run);
                            }
                        }
                    }
                }
            }
            let mut trace = run.trace(FILE).to_json();
            assert!(trace["goal"].is_object(), "goal event");
            strip(&mut trace["goal"]);
            trace
        }
        assert_eq!(without_timings(&plain), without_timings(&observed), "{name}");
        assert_eq!(plain.trace_text(), observed.trace_text(), "{name}");
        if let Some(code) = failure {
            let diagnostics = plain.result().expect_err(name);
            assert_eq!(diagnostics.first().map(|d| d.code), Some(code), "{name}");
            continue;
        }
        let value = plain.result().expect("successful corpus case");
        let goal = goal_id(&project.program, name);
        if project.program.goals[goal.0].kind == GoalKind::Leaf {
            assert_eq!(run(wasm.clone(), false).0.result(), Ok(value), "{name} on WASM");
        }
    }
}
