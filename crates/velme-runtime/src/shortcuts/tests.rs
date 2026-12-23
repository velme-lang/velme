//! The shortcut probe on locked projects, through the same artifact reader and scheduler as `velme test` (R-SYNTH-88).
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value as Json, json};
use velme_test_support::{goal_id, program};

use super::*;
use crate::mutation::tests::{
    FILE, FuelClock, NoLiveEffects, Project, binary, boolean, condition, effect_project, input, literal, local, tree,
};
use crate::{Backend, Clock, MUTATION_WALL_CLOCK, Registry, Wasm};

fn run(
    project: &Project,
    names: &[&str],
    options: &Options,
    limit: Duration,
) -> Result<Vec<ShortcutReport>, Vec<Code>> {
    let goals: Vec<_> = names.iter().map(|name| goal_id(&project.program, name)).collect();
    test_shortcuts(
        &project.program,
        &goals,
        &project.source,
        FILE,
        &project.lock,
        &project.store,
        options,
        limit,
        &mut Duration::default(),
    )
    .map_err(|failures| failures.into_iter().map(|failure| failure.diagnostic.code).collect())
}

fn report(project: &Project, name: &str) -> ShortcutReport {
    run(project, &[name], &Options::default(), MUTATION_WALL_CLOCK)
        .expect("shortcut report")
        .pop()
        .expect("one goal")
}

fn number(value: i64) -> Value {
    Value::Number(value.into())
}

fn param(name: &str) -> Shortcut {
    Shortcut::Input(name.to_owned())
}

/// The passing shortcut like `shortcut`, if it passed.
fn passed<'r>(report: &'r ShortcutReport, shortcut: &Shortcut) -> Option<&'r PassedShortcut> {
    report.passed.iter().find(|passed| passed.shortcut == *shortcut)
}

fn one_goal(source: &str, name: &str, body: Json) -> ShortcutReport {
    report(&Project::new(source, &[(name, body)]), name)
}

#[test]
fn ac_synth_125_a_table_answers_its_examples_and_one_constant() {
    let double = |checks: &str| {
        let source = format!(
            "goal Double(n: Number) -> Number:
    plan: \"Return twice n.\"
{checks}    examples:
        - Double(1) == 2
        - Double(2) == 4
        - Double(1) == 2
"
        );
        one_goal(&source, "Double", binary("mul", input("n"), literal(2)))
    };
    // Its examples are its only checks: the first expected answer does for everything else.
    let found = double("");
    assert_eq!((found.examples, found.generated_inputs), (3, 61));
    assert_eq!(
        found.tried,
        [Shortcut::ExampleTable, param("n"), Shortcut::Zero(number(0))]
    );
    assert_eq!(found.passed.len(), 1);
    let table = &found.passed[0];
    assert_eq!(
        (&table.shortcut, &table.fallback),
        (&Shortcut::ExampleTable, &Some(number(2)))
    );
    let differs = table.differs.as_ref().expect("a constant isn't twice n");
    let MutationCase::Generated { index: 0 } = differs.case else {
        panic!("examples agree, so the first difference is generated: {differs:?}");
    };
    let [(name, Value::Number(n))] = differs.inputs.as_slice() else {
        panic!("one input: {differs:?}");
    };
    assert_eq!(name, "n");
    assert_eq!(differs.accepted, Value::Number(n.checked_add(*n).expect("small")));
    assert_eq!(differs.shortcut, number(2));

    // The first constant is caught, so the second is the one reported.
    let found = double("    check:\n        - if n > 2 then result >= 4\n");
    let table = passed(&found, &Shortcut::ExampleTable).expect("4 is allowed");
    assert_eq!(table.fallback, Some(number(4)));

    // Every constant is caught.
    let found = double("    check:\n        - result == n * 2\n");
    assert_eq!(found.tried.len(), 3);
    assert_eq!(found.passed, []);

    // The zero value comes after the expected answers.
    let found = one_goal(
        "goal IsOne(n: Number) -> Number:
    plan: \"Return 1 for 1, else 0.\"
    check:
        - if n != 1 then result == 0
    examples:
        - IsOne(1) == 1
",
        "IsOne",
        condition(binary("eq", input("n"), literal(1)), literal(1), literal(0)),
    );
    let table = passed(&found, &Shortcut::ExampleTable).expect("zero is allowed");
    assert_eq!(table.fallback, Some(number(0)));
    assert_eq!(table.differs, None, "the table is the whole goal");

    // Without an example there is no table.
    let found = one_goal(
        "goal Same(n: Number) -> Number:\n    plan: \"Return n.\"\n",
        "Same",
        input("n"),
    );
    assert_eq!(found.tried, [param("n"), Shortcut::Zero(number(0))]);

    // Both of `Read`'s examples give the same argument, each with its own file contents.
    let found = report(&effect_project(), "Read");
    let table = passed(&found, &Shortcut::ExampleTable).expect("nothing constrains the generated cases");
    assert_eq!(found.examples, 2, "each example got its own answer");
    assert_eq!(table.fallback, Some(Value::text("one")));

    each_constant_is_tried_once_in_source_order();
}

fn each_constant_is_tried_once_in_source_order() {
    let source = "language: velme/0.3

goal Pick(n: Number) -> Number:
    plan: \"Pick.\"
    examples:
        - Pick(1) == 3
        - Pick(2) == 0
        - Pick(3) == 3
        - Pick(4) == 1
";
    let program = program(source);
    let checks = GoalChecks::new(&program, goal_id(&program, "Pick"), source).expect("checks");
    let tried =
        |zero: Option<&Value>| -> Vec<Value> { constants(checks.examples(), zero).into_iter().cloned().collect() };
    assert_eq!(tried(Some(&number(0))), [number(3), number(0), number(1)]);
    assert_eq!(tried(Some(&number(9))), [number(3), number(0), number(1), number(9)]);
    assert_eq!(tried(None), [number(3), number(0), number(1)]);
}

/// Shaped like a goal that answers `[]` for every generated input: the constant that matches it everywhere must not hide
/// the later ones that also pass, with other answers (P12c review M1).
#[test]
fn ac_synth_125_a_table_reports_a_constant_with_other_answers_before_one_with_the_same() {
    let rare =
        |then: i64, otherwise: Json| condition(binary("eq", input("n"), literal(then)), literal(then), otherwise);
    let found = one_goal(
        "goal Rare(n: Number) -> Number:
    plan: \"Return 777123 and 777456 as they are, and 0 for anything else.\"
    examples:
        - Rare(777001) == 0
        - Rare(777123) == 777123
        - Rare(777456) == 777456
",
        "Rare",
        rare(777_123, rare(777_456, literal(0))),
    );
    let table = passed(&found, &Shortcut::ExampleTable).expect("nothing constrains the generated cases");
    assert_eq!(table.fallback, Some(number(777_123)), "the first that differs");
    let differs = table.differs.as_ref().expect("0 is accepted, and so is 777123");
    assert_eq!((&differs.accepted, &differs.shortcut), (&number(0), &number(777_123)));
}

/// On its examples alone a table passes by definition, so it isn't tried on them (P12c review M2). The others are.
#[test]
fn ac_synth_125_a_table_is_tried_only_when_a_generated_input_completed() {
    let examples: String = (0..64).map(|n| format!("        - Next({n}) == {}\n", n + 1)).collect();
    let many = one_goal(
        &format!("goal Next(n: Number) -> Number:\n    plan: \"Add one.\"\n    examples:\n{examples}"),
        "Next",
        binary("add", input("n"), literal(1)),
    );
    assert_eq!((many.examples, many.generated_inputs), (64, 0));
    assert_eq!(many.tried, [param("n"), Shortcut::Zero(number(0))]);
    assert_eq!(many.passed, []);

    let no_parameter = one_goal(
        "goal One() -> Number:\n    plan: \"Return one.\"\n    examples:\n        - One() == 1\n",
        "One",
        literal(1),
    );
    assert_eq!((no_parameter.examples, no_parameter.generated_inputs), (1, 0));
    assert_eq!(no_parameter.tried, [Shortcut::Zero(number(0))]);
    assert_eq!(no_parameter.passed, []);
}

#[test]
fn ac_synth_126_inputs_and_zero_are_tried_where_the_types_allow() {
    // The identity is the goal itself.
    let found = one_goal(
        "goal Same(n: Number) -> Number:\n    plan: \"Return n.\"\n    check:\n        - result == n\n",
        "Same",
        input("n"),
    );
    assert_eq!(
        found.passed,
        [PassedShortcut {
            shortcut: param("n"),
            fallback: None,
            differs: None,
        }]
    );

    // A check catches it.
    let found = one_goal(
        "goal Next(n: Number) -> Number:\n    plan: \"Add one.\"\n    check:\n        - result > n\n",
        "Next",
        binary("add", input("n"), literal(1)),
    );
    assert_eq!(found.tried, [param("n"), Shortcut::Zero(number(0))]);
    assert_eq!(found.passed, []);

    // Domains don't count when types are compared, and the output's own domain then refuses both shortcuts.
    let found = one_goal(
        "type Positive = Number where value > 0

goal Clamp(n: Number) -> Positive:
    plan: \"Return n, or 1 if it isn't positive.\"
",
        "Clamp",
        condition(binary("gt", input("n"), literal(0)), input("n"), literal(1)),
    );
    assert_eq!(found.tried, [param("n"), Shortcut::Zero(number(0))]);
    assert_eq!(found.passed, []);

    // Every parameter of the output's type, in order, and no other.
    let found = one_goal(
        "goal First(a: Number, label: Text, b: Number, c: Number?) -> Number:
    plan: \"Return a.\"
",
        "First",
        input("a"),
    );
    assert_eq!(found.tried, [param("a"), param("b"), Shortcut::Zero(number(0))]);
    let shortcuts: Vec<_> = found.passed.iter().map(|passed| &passed.shortcut).collect();
    assert_eq!(shortcuts, [&param("a"), &param("b"), &Shortcut::Zero(number(0))]);
    assert_eq!(found.passed[0].differs, None);
    let differs = found.passed[1].differs.as_ref().expect("b isn't a");
    let names: Vec<_> = differs.inputs.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["a", "label", "b", "c"]);
    assert_eq!(
        (&differs.accepted, &differs.shortcut),
        (&differs.inputs[0].1, &differs.inputs[2].1)
    );

    zero_values();
}

fn zero_values() {
    let source = "language: velme/0.4

type Mood = Text one of \"calm\", \"busy\"
type Positive = Number where value > 0
type Leaf:
    name: Text
    note: Text?
    scores: List<Number>

type Tree:
    left: Leaf
    right: Leaf
    open: Boolean

type Dated:
    on: Date

type Moody:
    mood: Mood

goal A() -> Number:
    plan: \"x\"
goal B() -> Text:
    plan: \"x\"
goal C() -> Boolean:
    plan: \"x\"
goal D() -> List<Date>:
    plan: \"x\"
goal E() -> Date?:
    plan: \"x\"
goal F() -> Tree:
    plan: \"x\"
goal G() -> Positive:
    plan: \"x\"
goal H() -> Date:
    plan: \"x\"
goal I() -> Mood:
    plan: \"x\"
goal J() -> Dated:
    plan: \"x\"
goal K() -> Moody:
    plan: \"x\"
";
    let program = program(source);
    let zero = |name| {
        let output = &program.goals[goal_id(&program, name).0].output;
        Zeros::new(&program)
            .of(output)
            .map(|value| velme_ir::display_value(&value))
    };
    let leaf = r#"{"name":"","note":null,"scores":[]}"#;
    let tree = format!(r#"{{"left":{leaf},"right":{leaf},"open":false}}"#);
    for (name, expected) in [
        ("A", "0"),
        ("B", "\"\""),
        ("C", "false"),
        ("D", "[]"),
        ("E", "null"),
        ("F", tree.as_str()),
        ("G", "0"),
    ] {
        assert_eq!(zero(name).as_deref(), Some(expected), "{name}");
    }
    for name in ["H", "I", "J", "K"] {
        assert_eq!(zero(name), None, "{name}");
    }
}

/// Records that each hold the last one twice would make a zero value of 2^40 parts if each were made afresh.
#[test]
fn a_zero_value_shares_its_repeated_records() {
    let mut source = "language: velme/0.3\n\ntype R0:\n    a: Number\n    b: Number\n".to_owned();
    for i in 1..40 {
        source.push_str(&format!("\ntype R{i}:\n    a: R{0}\n    b: R{0}\n", i - 1));
    }
    source.push_str("\ngoal Deep() -> R39:\n    plan: \"x\"\n");
    let program = program(&source);
    let made = Zeros::new(&program).of(&program.goals[0].output);
    assert!(matches!(made, Some(Value::Record(_))));
}

#[test]
fn ac_synth_127_a_shortcut_is_judged_as_a_candidate_on_the_accepted_cases() {
    // The checks see what each case's real calls returned.
    let source = |check: &str| {
        format!(
            "goal Child(n: Number) -> Number:
    plan: \"Return n plus one.\"

goal Root(n: Number) -> Number:
    call:
        a = Child(n)
    plan: \"Add one.\"
    check:
        - {check}
"
        )
    };
    let root = |check: &str| {
        let bodies = [
            ("Child", binary("add", input("n"), literal(1))),
            ("Root", binary("add", local("a"), literal(1))),
        ];
        report(&Project::new(&source(check), &bodies), "Root")
    };
    let found = root("result == a - 1 or result == a + 1");
    let passing = passed(&found, &param("n")).expect("n is the child's answer less one");
    let differs = passing.differs.as_ref().expect("the goal adds two");
    assert_eq!(differs.case, MutationCase::Generated { index: 0 });
    assert_eq!(found.passed.len(), 1, "zero isn't near every child's answer");
    assert_eq!(root("result > a").passed, []);

    // An error in a check and a stop both refuse the shortcut, and the analysis goes on.
    let found = one_goal(
        "goal One() -> Number:\n    plan: \"Return one.\"\n    check:\n        - 1 / result > 0\n",
        "One",
        literal(1),
    );
    assert_eq!((found.tried.len(), found.passed.len()), (1, 0));
    let cost = ["sum(range(10000))"; 6].join(" + ");
    let costly = |limit: &str| {
        let source = format!(
            "goal One() -> Number:\n{limit}    plan: \"Return one.\"\n    check:\n        - result == 1 or {cost} > 0\n"
        );
        one_goal(&source, "One", literal(1)).passed.len()
    };
    assert_eq!(costly(""), 1);
    assert_eq!(costly("    budget cpu=1ms\n"), 0);
    a_shortcuts_checks_count_toward_the_whole_run();

    // The compiler writes a wired goal.
    let wired = Project::new(
        "goal Child(n: Number) -> Number:
    plan: \"Return n.\"

goal Wire(n: Number) -> Number:
    call:
        result = Child(n)
    examples:
        - Wire(3) == 3
",
        &[("Child", input("n")), ("Wire", local("result"))],
    );
    let found = report(&wired, "Wire");
    assert_eq!((found.examples, found.generated_inputs), (1, 63));
    assert_eq!((found.tried.len(), found.passed.len()), (0, 0));

    omitted_cases_do_not_count();
}

/// A shortcut's answer is walked in place of the accepted one, not after it: at the least budget the goal itself passes
/// with, an answer whose walk costs the same passes too (P12c review).
#[test]
fn ac_synth_127_a_shortcut_does_not_pay_for_the_accepted_answers_walk() {
    // The three sums cost more than half of what the goal may spend.
    let cost = ["sum(range(9000))"; 3].join(" + ");
    let found = one_goal(
        &format!(
            "type Slow = Number where value > -999999999999 and {cost} >= 0

goal Next(n: Number) -> Slow:
    budget cpu=1ms
    plan: \"Add one.\"
"
        ),
        "Next",
        binary("add", input("n"), literal(1)),
    );
    let shortcuts: Vec<_> = found.passed.iter().map(|passed| &passed.shortcut).collect();
    assert_eq!(shortcuts, [&param("n"), &Shortcut::Zero(number(0))]);

    // The same edge for memory, which the list the condition makes spends.
    let within = |kb: u32| {
        let source = format!(
            "type Listed = Number where sum(range(9000)) >= value - value

goal One() -> Listed:
    budget memory={kb}kb
    plan: \"Return one.\"
"
        );
        let project = Project::new(&source, &[("One", literal(1))]);
        run(&project, &["One"], &Options::default(), MUTATION_WALL_CLOCK).map(|reports| reports[0].passed.len())
    };
    let kilobytes: Vec<u32> = (1..4096).collect();
    let least = kilobytes[kilobytes.partition_point(|kb| within(*kb).is_err())];
    assert!(least > 8, "the walk is what spends it: {least}kb");
    assert_eq!(within(least), Ok(1));

    // And for the whole run.
    let project = Project::new(
        "type Listed = Number where sum(range(64)) >= value - value

goal One() -> Listed:
    plan: \"Return one.\"
",
        &[("One", literal(1))],
    );
    let at = |fuel| {
        let options = Options {
            test_limits: (fuel, u64::MAX),
            ..Options::default()
        };
        run(&project, &["One"], &options, MUTATION_WALL_CLOCK).map(|reports| reports[0].passed.len())
    };
    let limits: Vec<u64> = (1..1000).collect();
    let least = limits[limits.partition_point(|fuel| at(*fuel).is_err())];
    assert_eq!(at(least - 1), Err(vec![Code::RunLimitExceeded]));
    assert_eq!(at(least), Ok(1));
}

fn a_shortcuts_checks_count_toward_the_whole_run() {
    let project = Project::new(
        "goal One() -> Number:
    plan: \"Return one.\"
    check:
        - result == 1 or sum(range(64)) > 0
",
        &[("One", literal(1))],
    );
    let at = |fuel| {
        let options = Options {
            test_limits: (fuel, u64::MAX),
            ..Options::default()
        };
        run(&project, &["One"], &options, MUTATION_WALL_CLOCK).map(|reports| reports[0].passed.len())
    };
    let least = (1..200).find(|fuel| at(*fuel).is_ok()).expect("the baseline is cheap");
    assert_eq!(at(least - 1), Err(vec![Code::RunLimitExceeded]));
    assert_eq!(at(least), Ok(0), "the dearer side of the check passes the cap");
    assert_eq!(at(u64::MAX), Ok(1));
}

fn omitted_cases_do_not_count() {
    let args = ["alerts", "{}", "fixture"].map(|text| json!({"kind":"literal","type":{"t":"Text"},"value":text}));
    let send = json!({"kind":"effect","op":"notify","args":args});
    let project = Project::with_header(
        "language: velme/0.5\n\n",
        r#"goal Alert(flag: Boolean) -> Boolean:
    effects send
    plan: "Notify the recipient."
    examples:
        - Alert(true) == true given:
            notify("alerts", "{}", "fixture") == true

goal Quiet(flag: Boolean) -> Boolean:
    effects send
    plan: "Notify the recipient."
"#,
        &[("Alert", send.clone()), ("Quiet", send)],
    );
    let found = report(&project, "Alert");
    assert_eq!((found.examples, found.generated_inputs), (1, 0));
    assert_eq!(found.tried, [param("flag"), Shortcut::Zero(Value::Boolean(false))]);
    assert_eq!(
        found.passed,
        [PassedShortcut {
            shortcut: param("flag"),
            fallback: None,
            differs: None,
        }]
    );
    let found = report(&project, "Quiet");
    assert_eq!((found.examples, found.generated_inputs), (0, 0));
    assert_eq!((found.tried.len(), found.passed.len()), (0, 0));
}

const PAIR: &str = "goal First(n: Number) -> Number:
    plan: \"Return n.\"

goal Later(n: Number) -> Number:
    plan: \"Return two.\"
    examples:
        - Later(1) == 2
";

#[test]
fn ac_synth_128_the_probe_keeps_the_preconditions_and_limits_of_a_mutation_replay() {
    // A stale lock or a failing baseline of any selected goal leaves no report.
    let mut project = Project::new(PAIR, &[("First", input("n")), ("Later", literal(2))]);
    let options = Options::default();
    let both = |project: &Project| run(project, &["Later", "First", "First"], &options, MUTATION_WALL_CLOCK);
    let found = both(&project).expect("current locks");
    let goals: Vec<_> = found.iter().map(|report| report.goal).collect();
    assert_eq!(goals, [GoalId(0), GoalId(1)], "source order, each once");
    project.source = project.source.replace("Return two.", "Return a fixed two.");
    project.program = program(&project.source);
    assert_eq!(both(&project), Err(vec![Code::LockStale]));
    let project = Project::new(PAIR, &[("First", input("n")), ("Later", literal(3))]);
    assert_eq!(both(&project), Err(vec![Code::ExampleFailed]));

    // Nothing is performed or written, whatever the jobs and the backend asked for.
    let project = effect_project();
    let before = tree(project.dir.path());
    let backend = Arc::new(Wasm::new(None));
    let with_jobs = |jobs| {
        let options = Options {
            jobs,
            backend: Backend::Wasm(Arc::clone(&backend)),
            effects: Arc::new(NoLiveEffects),
            keep_events: true,
            record_events: true,
            ..Options::default()
        };
        run(&project, &["Read"], &options, MUTATION_WALL_CLOCK).expect("stubbed replay")
    };
    assert_eq!(with_jobs(1), with_jobs(4));
    assert_eq!(backend.cache_counts(), (0, 0));
    assert_eq!(tree(project.dir.path()), before);

    the_accepted_body_runs_once_per_case();
    either_watchdog_leaves_no_report();
    a_bug_while_judging_aborts();
}

/// The scheduler's fuel is what the baseline alone spends, however many shortcuts are judged after it.
fn the_accepted_body_runs_once_per_case() {
    let project = Project::new(PAIR, &[("First", input("n")), ("Later", literal(2))]);
    let fuel = Arc::new(AtomicU64::new(0));
    let options = Options {
        clock: Arc::new(FuelClock(Arc::clone(&fuel))),
        test_fuel_clock: Some(Arc::clone(&fuel)),
        ..Options::default()
    };
    with_replay(&project, "First", &options, MUTATION_WALL_CLOCK, |replay| {
        assert_eq!(record(replay).expect("baseline").cases.len(), 64);
    });
    let baseline = fuel.swap(0, Ordering::Relaxed);
    let found = run(&project, &["First"], &options, MUTATION_WALL_CLOCK).expect("report");
    assert_eq!(found[0].passed.len(), 2);
    assert!(baseline > 0);
    assert_eq!(fuel.load(Ordering::Relaxed), baseline);
}

fn with_replay<T>(
    project: &Project,
    name: &str,
    options: &Options,
    limit: Duration,
    work: impl FnOnce(&Replay<'_>) -> T,
) -> T {
    let goal = goal_id(&project.program, name);
    let registry = Registry::load(&project.program, goal, FILE, &project.lock, &project.store).expect("registry");
    let command = Arc::new(Watchdog::with_limit(options, limit));
    work(&Replay {
        program: Arc::new(project.program.clone()),
        goal,
        target: &project.program.goals[goal.0],
        source: &project.source,
        registry: &registry,
        options: options.clone(),
        command: &command,
    })
}

/// Each reading is one tick later than the last.
#[derive(Debug)]
struct Ticks(Arc<AtomicU64>);

impl Clock for Ticks {
    fn now(&self) -> Duration {
        Duration::from_millis(self.0.fetch_add(1, Ordering::Relaxed))
    }
}

fn either_watchdog_leaves_no_report() {
    let project = Project::new(PAIR, &[("First", input("n")), ("Later", literal(2))]);
    let ticks = Arc::new(AtomicU64::new(0));
    let ticking = Options {
        clock: Arc::new(Ticks(Arc::clone(&ticks))),
        jobs: 1,
        ..Options::default()
    };
    // The deadline passes while the shortcuts are judged: the baseline before them had passed.
    let judged = |limit| {
        ticks.store(0, Ordering::Relaxed);
        with_replay(&project, "First", &ticking, limit, |replay| {
            let recorded = record(replay).expect("the baseline is in time");
            let baseline = ticks.load(Ordering::Relaxed);
            let probed = probe(replay, recorded).map_err(|found| found[0].code);
            (probed, baseline)
        })
    };
    let (probed, baseline) = judged(MUTATION_WALL_CLOCK);
    assert_eq!(probed.expect("in time").passed.len(), 2);
    assert!(ticks.load(Ordering::Relaxed) > baseline + 2);
    let (probed, _) = judged(Duration::from_millis(baseline + 1));
    assert_eq!(probed, Err(Code::Timeout));

    let command = run(&project, &["First"], &ticking, Duration::from_millis(10));
    assert_eq!(command, Err(vec![Code::Timeout]));
    let per_case = Options {
        max_wall_clock: Duration::from_millis(1),
        ..ticking
    };
    let case = run(&project, &["First"], &per_case, MUTATION_WALL_CLOCK);
    assert_eq!(case, Err(vec![Code::Timeout]));
}

fn a_bug_while_judging_aborts() {
    let project = Project::new(
        "goal Same(n: Number) -> Number:\n    plan: \"Return n.\"\n    check:\n        - result == n\n",
        &[("Same", condition(boolean(true), input("n"), literal(0)))],
    );
    let found = with_replay(&project, "Same", &Options::default(), MUTATION_WALL_CLOCK, |replay| {
        let mut recorded = record(replay).expect("baseline");
        // A case with no inputs can't be judged: an error of ours, never a shortcut that didn't pass.
        recorded.cases[0].invocation.inputs.clear();
        probe(replay, recorded)
    });
    let codes: Vec<_> = found.expect_err("internal error").iter().map(|d| d.code).collect();
    assert_eq!(codes, [Code::InternalError]);
}
