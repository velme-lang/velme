use std::collections::BTreeMap;

use velme_builtins::Number;
use velme_ir::{Origin, Request};
use velme_synth::{build_request, notation};
use velme_test_support::{goal_id, valid_ir};

use super::*;
use crate::locked::LockedGoal;

struct Locked {
    source: String,
    program: Program,
    registry: Registry,
    root: GoalId,
}

/// `source`, with each goal's body written in the notation; a goal without one is wired. The last goal is the main one.
fn locked(source: &str, bodies: &[(&str, &str)]) -> Locked {
    let source = format!("language: velme/0.4\n{source}");
    let program = velme_test_support::program(&source);
    let mut goals = BTreeMap::new();
    for (i, goal) in program.goals.iter().enumerate() {
        let id = GoalId(i);
        let mut ir = velme_check::wired_goal(&program, id).expect("a goal");
        if let Some((_, body)) = bodies.iter().find(|(name, _)| *name == goal.name) {
            let request = build_request(&program, id, &source).expect("request");
            let calls = velme_check::calls(&program, id).expect("calls");
            let scope = Request {
                program: &program,
                goal: id,
                calls: &calls,
                origin: Origin::Candidate,
            };
            ir.body = notation::lower(body, &request, &scope).expect("a body").body;
        }
        let ir = valid_ir(&program, &serde_json::to_string(&ir).expect("IR"));
        // The fixture's manifest is the type of the crate as a dependency, not as the one under test.
        let manifest = serde_json::to_value(velme_test_support::fixture_manifest(&program, &ir)).expect("manifest");
        goals.insert(
            id,
            LockedGoal {
                artifact: velme_ir::Fingerprint::of(&i).expect("address"),
                manifest: serde_json::from_value(manifest).expect("manifest"),
                ir,
            },
        );
    }
    Locked {
        root: GoalId(program.goals.len() - 1),
        registry: Registry::of(goals),
        source,
        program,
    }
}

impl Locked {
    fn search<'a>(&'a self, wanted: usize, asked: &'a [Vec<Value>]) -> Search<'a> {
        Search {
            program: &self.program,
            source: &self.source,
            root: self.root,
            registry: &self.registry,
            wanted,
            asked,
        }
    }

    fn ask(&self) -> Vec<Question> {
        find(self.search(MAX_QUESTIONS, &[])).expect("questions")
    }

    fn within(&self, change: impl FnOnce(&mut Bounds)) -> Vec<Question> {
        let mut bounds = BOUNDS;
        change(&mut bounds);
        find_within(self.search(MAX_QUESTIONS, &[]), bounds).expect("questions")
    }
}

fn inputs(questions: &[Question]) -> Vec<&str> {
    questions.iter().map(|question| question.inputs.as_str()).collect()
}

fn took(question: &Question) -> Vec<String> {
    let taken = question.took.iter();
    taken.map(|t| format!("{} {} {}", t.goal, t.path, t.outcome)).collect()
}

const THREE: &str = r#"
goal Rate(n: Number) -> Number:
    plan: "None below zero, else 2."
    examples:
        - Rate(1) == 2

goal Fee(n: Number) -> Number:
    call:
        r = Rate(n)
    plan: "The rate, or 100 when there is none."
    examples:
        - Fee(1) == 2

goal Main(n: Number) -> Number:
    call:
        a = Fee(n)
        b = Rate(n)
    plan: "Both, and 1000 more above 10."
    examples:
        - Main(1) == 4
"#;

const THREE_BODIES: &[(&str, &str)] = &[
    ("Rate", "if n < 0:\n    return 0\nreturn 2"),
    ("Fee", "if r == 0:\n    return 100\nreturn r"),
    ("Main", "if n > 10:\n    return a + b + 1000\nreturn a + b"),
];

#[test]
fn ac_run_68_the_main_goals_own_branches_come_before_those_below_it() {
    let project = locked(THREE, THREE_BODIES);
    let questions = project.ask();
    assert_eq!(inputs(&questions), [r#"{"n":11}"#, r#"{"n":-1}"#]);
    assert_eq!(questions[0].answer, "1004");
    assert_eq!(took(&questions[0]), ["Main /body then"]);
    assert_eq!(questions[1].answer, "100");
    assert_eq!(took(&questions[1]), ["Fee /body then", "Rate /body then"]);
    // `-1` is looked at first, and still comes second.
    assert_eq!(inputs(&find(project.search(1, &[])).expect("one")), [r#"{"n":11}"#]);
}

#[test]
fn ac_run_68_steps_are_the_calls_in_order_nested_and_once() {
    let questions = locked(THREE, THREE_BODIES).ask();
    let step = |goal: &str, inputs: &str, answer: &str| StepRun {
        goal: goal.to_owned(),
        inputs: inputs.to_owned(),
        answer: answer.to_owned(),
    };
    // `Main` calls `Rate(-1)` too, which `Fee` had called already.
    assert_eq!(
        questions[1].steps,
        [step("Fee", r#"{"n":-1}"#, "100"), step("Rate", r#"{"n":-1}"#, "0")]
    );
    assert_eq!(questions[1].steps_left_out, 0);
}

#[test]
fn ac_run_68_the_same_program_gives_the_same_bytes() {
    let project = locked(THREE, THREE_BODIES);
    let bytes = || serde_json::to_string(&project.ask()).expect("JSON");
    let first = bytes();
    assert_eq!(first, bytes());
    assert_eq!(
        first,
        serde_json::to_string(&locked(THREE, THREE_BODIES).ask()).expect("JSON")
    );
    assert!(first.starts_with(
        r#"[{"inputs":"{\"n\":11}","answer":"1004","took":[{"goal":"Main","path":"/body","kind":"if","outcome":"then"}],"steps":[{"goal":"Fee","#
    ));
}

#[test]
fn ac_run_68_inputs_asked_before_are_not_asked_again() {
    let project = locked(THREE, THREE_BODIES);
    let all = project.ask();
    let mut asked = Vec::new();
    for question in &all {
        let next = find(project.search(1, &asked)).expect("questions");
        assert_eq!(next, std::slice::from_ref(question));
        let read = crate::input::decode_inputs(&project.program, project.root, Some(&question.inputs), &[]);
        asked.push(read.expect("inputs"));
    }
    assert_eq!(find(project.search(1, &asked)).expect("questions"), []);
}

#[test]
fn ac_run_68_a_branch_no_main_input_reaches_is_never_asked_about() {
    let source = r#"
goal Square(n: Number) -> Number:
    plan: "n times n."
    examples:
        - Square(2) == 4

goal Sign(n: Number) -> Number:
    plan: "1, or 0 below zero."
    examples:
        - Sign(1) == 1

goal Main(n: Number) -> Number:
    call:
        q = Square(n)
        s = Sign(q)
    plan: "The sign."
    examples:
        - Main(1) == 1
"#;
    let bodies = [
        ("Square", "return n * n"),
        ("Sign", "if n < 0:\n    return 0\nreturn 1"),
        ("Main", "return s"),
    ];
    assert_eq!(locked(source, &bodies).ask(), []);
    // The same goal by itself has the question.
    let alone = source.split("goal Main").next().expect("Sign");
    assert_eq!(inputs(&locked(alone, &bodies).ask()), [r#"{"n":-1}"#]);
}

#[test]
fn ac_run_68_a_run_that_fails_is_no_question() {
    let source = r#"
goal Half(n: Number) -> Number:
    plan: "Half of n."
    check:
        - result < 50
    examples:
        - Half(2) == 1

goal Main(n: Number) -> Number:
    call:
        h = Half(n)
    plan: "Half, or 0 for a big n, or 10 / n below 0."
    examples:
        - Main(2) == 1
"#;
    // The first branch only comes with a false check of `Half`, the second only with a division by zero.
    let main = "if n > 99:\n    return 0\nif n < -7:\n    return h / (n - n)\nreturn h";
    let bodies = [("Half", "return n / 2"), ("Main", main)];
    assert_eq!(locked(source, &bodies).ask(), []);
    let passing = source.replace("result < 50", "result < 5000");
    assert_eq!(inputs(&locked(&passing, &bodies).ask()), [r#"{"n":100}"#]);
}

#[test]
fn ac_run_68_a_closure_with_an_effect_has_no_questions() {
    let source = |effects: &str| {
        format!(
            "\ngoal Below(n: Number) -> Number:\n{effects}    plan: \"n.\"\n    examples:\n        - Below(1) == 1\n\ngoal Main(n: Number) -> Number:\n{effects}    call:\n        b = Below(n)\n    plan: \"n, or 0 above 10.\"\n    examples:\n        - Main(1) == 1\n"
        )
    };
    let bodies = [("Below", "return n"), ("Main", "if n > 10:\n    return 0\nreturn b")];
    assert_eq!(locked(&source(""), &bodies).ask().len(), 1);
    assert_eq!(locked(&source("    effects clock\n"), &bodies).ask(), []);
}

fn wired() -> Locked {
    let all =
        "goal All(n: Number) -> Number:\n    call:\n        result = Main(n)\n    examples:\n        - All(1) == 4\n";
    locked(&format!("{THREE}\n{all}"), THREE_BODIES)
}

#[test]
fn ac_run_68_a_main_goal_without_a_body_asks_about_the_goals_below() {
    let project = wired();
    // In candidate order: none is the main goal's own.
    assert_eq!(inputs(&project.ask()), [r#"{"n":11}"#, r#"{"n":-1}"#]);
    // What was found before a bound is kept.
    assert_eq!(inputs(&project.within(|bounds| bounds.runs = 3)), [r#"{"n":11}"#]);
}

#[test]
fn ac_run_68_numbers_keep_every_digit() {
    let source = r#"
goal Main(n: Number) -> Number:
    plan: "n, and one more at a certain n."
    examples:
        - Main(1) == 1
"#;
    let body = "if n == 12345678901234567890.12345678:\n    return n + 1\nreturn n";
    let questions = locked(source, &[("Main", body)]).ask();
    assert_eq!(inputs(&questions), [r#"{"n":12345678901234567890.12345678}"#]);
    assert_eq!(questions[0].answer, "12345678901234567891.12345678");
}

const SALES: &str = r#"
goal RowTotal(row: Text) -> Number:
    plan: "The amount of a row, or 0 for a refunded one."
    examples:
        - RowTotal("1,ann,paid,5") == 5

goal Rows(file: Text) -> List<Text>:
    plan: "The rows after the header."
    examples:
        - Rows("id\n1") == ["1"]

goal Total(file: Text) -> Number:
    call:
        rows = Rows(file)
        amounts = for row in rows: RowTotal(row)
    plan: "The sum of the amounts."
    examples:
        - Total("FILE") == SUM
"#;

const SALES_BODIES: &[(&str, &str)] = &[
    (
        "RowTotal",
        "cells = split(row, \",\")\nif cells[2] == \"refunded\":\n    return 0\nreturn unwrap_or(parse_number(cells[3]), 0)",
    ),
    ("Rows", "return [r for r in split(file, \"\\n\")[1:] if r != \"\"]"),
    ("Total", "return sum(amounts)"),
];

fn sales(rows: usize) -> Locked {
    let mut file = "id,customer,status,amount\\n".to_owned();
    for i in 1..=rows {
        file.push_str(&format!("{i},customer number {i},paid,{i}.50\\n"));
    }
    let sum = format!(
        "{}.{}",
        rows * (rows + 1) / 2 + rows / 2,
        if rows.is_multiple_of(2) { "0" } else { "5" }
    );
    let sum = sum.strip_suffix(".0").map_or(sum.clone(), str::to_owned);
    locked(&SALES.replace("FILE", &file).replace("SUM", &sum), SALES_BODIES)
}

#[test]
fn ac_run_68_a_changed_cell_of_a_small_file_reaches_a_branch() {
    let questions = sales(20).ask();
    let Some(question) = questions.iter().find(|question| question.inputs.contains("refunded")) else {
        panic!("{questions:#?}")
    };
    assert!(took(question)[0].starts_with("RowTotal"), "{question:#?}");
    // One status is another, and the rest of the file is the example's.
    assert!(
        question
            .inputs
            .contains(r"\n1,customer number 1,refunded,1.50\n2,customer number 2,paid,2.50\n")
    );
    assert_eq!(question.answer, "218.5");
    assert_eq!(question.steps.len(), 21);
    assert_eq!(question.steps[0].goal, "Rows");
    assert_eq!(question.steps[1].answer, "0");
}

#[test]
fn ac_run_68_a_bound_ends_the_search_without_an_error() {
    let project = locked(THREE, THREE_BODIES);
    assert_eq!(project.within(|bounds| bounds.runs = 0), []);
    assert_eq!(project.within(|bounds| bounds.made = 0), []);
    // With too little fuel for the examples nothing is known to be untried.
    assert_eq!(project.within(|bounds| bounds.fuel = MAX_FUEL), []);
    // What was found before the bound is kept.
    for bound in [
        |bounds: &mut Bounds| bounds.runs = 3,
        |bounds: &mut Bounds| bounds.fuel = MAX_FUEL + 80_000,
    ] {
        assert_eq!(inputs(&project.within(bound)), [r#"{"n":11}"#]);
    }
    // Asking for more than three is asking for three.
    assert_eq!(find(project.search(9, &[])).expect("questions").len(), 2);
    assert_eq!(find(project.search(0, &[])).expect("questions"), []);
}

#[test]
fn ac_run_68_what_nobody_can_judge_is_left_out() {
    let source = r#"
goal Main(t: Text, times: Number) -> Text:
    plan: "t so many times, or once."
    examples:
        - Main("ab", 1) == "ab"
"#;
    // The only untried branch gives an answer past the cap.
    let long = "if times > 8:\n    return join([t + \"0123456789\" for _ in range(5000)], \"\")\nreturn t";
    assert_eq!(locked(source, &[("Main", long)]).ask(), []);
    let short = long.replace("5000", "50");
    assert_eq!(locked(source, &[("Main", &short)]).ask().len(), 1);
}

#[test]
fn ac_run_68_steps_are_capped_and_the_rest_counted() {
    let source = r#"
goal Add(n: Number) -> Number:
    plan: "One more."
    examples:
        - Add(1) == 2

goal Main(ns: List<Number>, big: Boolean) -> Number:
    call:
        more = for n in ns: Add(n)
    plan: "The sum, or 0."
    examples:
        - Main([ITEMS], false) == SUM
"#;
    let items: Vec<String> = (1..=50).map(|n| n.to_string()).collect();
    let source = source
        .replace("ITEMS", &items.join(", "))
        .replace("SUM", &(50 * 51 / 2 + 50).to_string());
    let bodies = [
        ("Add", "return n + 1"),
        ("Main", "if big:\n    return 0\nreturn sum(more)"),
    ];
    let questions = locked(&source, &bodies).ask();
    assert_eq!(questions[0].steps.len(), MAX_STEPS);
    assert_eq!(questions[0].steps_left_out, 50 - MAX_STEPS);
    assert_eq!(questions[0].steps[39].inputs, r#"{"n":40}"#);
}

/// The variants of the first example of `goal`, as the JSON of its inputs.
fn changed(source: &str, body: &str) -> Vec<String> {
    let project = locked(source, &[("Main", body)]);
    let target = &project.program.goals[project.root.0];
    let types: Vec<&Type> = target.params.iter().map(|param| &param.ty).collect();
    let finder = Finder::new(project.search(1, &[]), BOUNDS).expect("finder");
    let example = finder.examples(project.root).expect("examples").remove(0);
    let locked = project.registry.get(goal_id(&project.program, "Main")).expect("locked");
    let constants = Constants::of([&locked.ir]);
    let mut all = Vec::new();
    for inputs in variants(&project.program, &types, &example, &constants) {
        let json = finder.inputs_json(target, &inputs, usize::MAX).expect("JSON");
        let inside = json
            .strip_prefix(r#"{"x":"#)
            .and_then(|json| json.strip_suffix('}'))
            .expect("x");
        all.push(inside.to_owned());
    }
    all
}

/// What the run below is charged at its highest.
const CHARGED: u64 = 30_832;

fn main_goal(types: &str, ty: &str, example: &str) -> String {
    format!(
        "{types}\ngoal Main(x: {ty}) -> Boolean:\n    plan: \"Something.\"\n    examples:\n        - Main({example}) == true\n"
    )
}

#[test]
fn ac_run_68_each_kind_of_change() {
    let of = |ty: &str, example: &str, body: &str| changed(&main_goal("", ty, example), body);
    assert_eq!(of("Boolean", "true", "return x"), ["false"]);
    // Constants and one beside each take turns with the value's own neighbours, 0 and the other sign.
    assert_eq!(of("Number", "7", "return x > 3"), ["3", "8", "4", "6", "2", "0", "-7"]);
    assert_eq!(
        of("Date", "\"2025-03-01\"", "return x > date(2025, 1, 1)"),
        [
            r#""2025-01-01""#,
            r#""2025-03-02""#,
            r#""2024-12-31""#,
            r#""2025-02-28""#,
            r#""2025-01-02""#
        ]
    );
    assert_eq!(
        of("Date", "\"2025-03-01\"", "return x == parse_date(\"2024-02-29\")")[0],
        r#""2024-02-29""#
    );
    assert_eq!(of("Boolean?", "true", "return x is not None"), ["false", "null"]);
    assert_eq!(of("Boolean?", "nothing", "return x is not None"), Vec::<String>::new());
    assert_eq!(
        of("List<Boolean>", "[true, false]", "return len(x) == len(x)"),
        [
            "[false,false]",
            "[false]",
            "[true,true,false]",
            "[]",
            "[true,true]",
            "[true]",
            "[true,false,false]"
        ]
    );
    assert_eq!(of("Text", "\"one\"", "return x != \"two\""), [r#""two""#, r#""""#]);
}

#[test]
fn ac_run_68_a_change_reaches_every_part_of_a_record() {
    let types = "\ntype Line:\n    name: Text\n    count: Number?\n";
    let source = main_goal(types, "List<Line>", "[Line(name: \"a\", count: 5)]");
    let variants = changed(&source, "return len(x) == len(x)");
    for one in [
        r#"[{"count":6,"name":"a"}]"#,
        r#"[{"count":null,"name":"a"}]"#,
        r#"[{"count":5,"name":""}]"#,
        r#"[{"count":5,"name":"a"},{"count":5,"name":"a"}]"#,
        "[]",
    ] {
        assert!(variants.iter().any(|variant| variant == one), "{one} in {variants:?}");
    }
}

#[test]
fn ac_run_68_the_changes_of_a_small_file() {
    let changes = changed(
        &main_goal("", "Text", "\"k,v\\na,5\""),
        "return x != \"z\" and len(x) > 9",
    );
    let expected = [
        // One round: a constant, a line left out, a line twice, a cell emptied, as a number, a number's other sign.
        r#""z""#,
        r#""a,5""#,
        r#""k,v\nk,v\na,5""#,
        r#"",v\na,5""#,
        r#""9,v\na,5""#,
        r#""k,v\na,-5""#,
        // The next: empty, the last line, a cell as each constant, 1 past a number, 0.
        r#""""#,
        r#""k,v""#,
        r#""k,v\na,5\na,5""#,
        r#""z,v\na,5""#,
        r#""10,v\na,5""#,
        r#""k,v\na,0""#,
        // Texts and numbers go on in turn, and the numbers, three for each constant, last longer.
        r#""k,\na,5""#,
        r#""8,v\na,5""#,
        r#""k,z\na,5""#,
        r#""k,9\na,5""#,
        r#""k,v\n,5""#,
        r#""k,10\na,5""#,
        r#""k,v\nz,5""#,
        r#""k,8\na,5""#,
        r#""k,v\na,""#,
        r#""k,v\n9,5""#,
        r#""k,v\na,z""#,
        r#""k,v\n10,5""#,
        r#""k,v\n8,5""#,
        r#""k,v\na,9""#,
        r#""k,v\na,10""#,
        r#""k,v\na,8""#,
    ];
    assert_eq!(changes, expected);
    // Windows line ends stay, and a line that ends the file keeps its end.
    let ends = changed(&main_goal("", "Text", "\"a\\u{d}\\nb\""), "return x == x");
    assert!(
        ends.contains(&r#""a""#.to_owned()) && ends.contains(&r#""a\r\nb\r\nb""#.to_owned()),
        "{ends:?}"
    );
}

#[test]
fn ac_run_68_a_value_outside_its_domain_is_skipped() {
    let types = "\ntype Size = Text one of \"s\", \"m\"\n";
    let source = main_goal(types, "Size", "\"s\"")
        .replace("-> Boolean", "-> Number")
        .replace("== true", "== 1");
    let body = "if x == \"m\":\n    return 2\nreturn 1";
    let project = locked(&source, &[("Main", body)]);
    assert_eq!(inputs(&project.ask()), [r#"{"x":"m"}"#]);
    // Only the member is run: `""` is one more candidate, not one more run.
    assert_eq!(project.within(|bounds| bounds.runs = 1).len(), 1);
}

#[test]
fn ac_run_68_generated_inputs_follow_the_variants() {
    let source = main_goal("", "Number", "1")
        .replace("-> Boolean", "-> Number")
        .replace("== true", "== 1");
    // No constant of the body is near the only input that takes the branch.
    let project = locked(&source, &[("Main", "if x > 50 + 40:\n    return 2\nreturn 1")]);
    let key = contract_key(&project.program, project.root).expect("key");
    let suite = goal_inputs(&project.program, project.root, &project.source, key).expect("suite");
    let first = suite.inputs.iter().skip(suite.examples);
    let first = first.map(|input| input.json.as_str()).find(|json| {
        let n: f64 = json[5..json.len() - 1].parse().expect("a number");
        n > 90.0
    });
    assert_eq!(inputs(&project.ask()), [first.expect("a generated input")]);
}

#[test]
fn ac_run_68_observing_every_body_changes_nothing_a_run_shows() {
    let project = locked(THREE, THREE_BODIES);
    let finder = Finder::new(project.search(1, &[]), BOUNDS).expect("finder");
    for n in [-1_i64, 1, 11] {
        let inputs = vec![Value::Number(n.into())];
        let (ran, _) = finder.execute(project.root, inputs.clone(), CANDIDATE, BOUNDS.fuel);
        let clock = Arc::new(Still);
        let plain = crate::sched::run_goal(
            &Arc::new(crate::wave::SerialWaveExecutor),
            &project.program,
            project.root,
            &project.source,
            &project.registry,
            inputs,
            Options::new(clock.clone(), clock.clone(), clock),
        );
        let ran = ran.expect("a run");
        assert_eq!(ran.run, plain);
        // One outcome in each of the three bodies, by goal, and none left over for the next run.
        let goals: Vec<usize> = ran.hits.iter().map(|(goal, ..)| *goal).collect();
        assert_eq!(goals, [0, 1, 2], "{n}");
    }
}

/// Finding 1: a run of an example has the goal's own budget, so what it takes is tried however heavy it is.
#[test]
fn ac_run_68_a_heavy_example_counts_what_it_takes() {
    // 300 rows, and for each a list over all of them: more memory than a candidate's body may take.
    let rows = (1..=300).map(|n| format!("row {n}")).collect::<Vec<_>>().join("\\n");
    let quadratic = format!(
        r#"
goal Main(t: Text, k: Number) -> Number:
    plan: "How many pairs of rows, or none above 10."
    examples:
        - Main("ab", 1) == 1
        - Main("{rows}", 11) == 0
"#
    );
    let body = "rows = split(t, \"\\n\")\npairs = sum([len([a + b + a + b + a for b in rows]) for a in rows])\nif k > 10:\n    return 0\nreturn pairs";
    let project = locked(&quadratic, &[("Main", body)]);
    let example = |i: usize| {
        let finder = Finder::new(project.search(1, &[]), BOUNDS).expect("finder");
        let args = finder.examples(project.root).expect("examples").remove(i);
        let ran = |caps| finder.execute(project.root, args.clone(), caps, BOUNDS.fuel).0.is_ok();
        (ran(TRIED), ran(CANDIDATE))
    };
    assert_eq!((example(0), example(1)), ((true, true), (true, false)));
    assert_eq!(project.ask(), []);
    // The same input, asked about before instead of written as an example.
    let light = quadratic.replacen(&format!("        - Main(\"{rows}\", 11) == 0\n"), "", 1);
    let project = locked(&light, &[("Main", body)]);
    assert_eq!(inputs(&project.ask()), [r#"{"k":11,"t":"ab"}"#]);
    let asked = [vec![
        Value::text(&rows.replace("\\n", "\n")),
        Value::from(Number::from(11_i64)),
    ]];
    assert_eq!(find(project.search(3, &asked)).expect("questions"), []);
}

/// Finding 1: an example of more calls than a candidate may make.
#[test]
fn ac_run_68_an_example_of_many_calls_counts_what_it_takes() {
    let items = vec!["1"; 1100].join(", ");
    let source = format!(
        r#"
goal Add(n: Number) -> Number:
    plan: "One more."
    examples:
        - Add(1) == 2

goal Main(ns: List<Number>) -> Number:
    call:
        more = for n in ns: Add(n)
    plan: "The sum, or 0 for more than one."
    examples:
        - Main([1]) == 2
        - Main([{items}]) == 0
"#
    );
    let bodies = [
        ("Add", "return n + 1"),
        ("Main", "if len(ns) > 1:\n    return 0\nreturn sum(more)"),
    ];
    assert_eq!(locked(&source, &bodies).ask(), []);
    let light = source.replacen(&format!("        - Main([{items}]) == 0\n"), "", 1);
    assert_eq!(inputs(&locked(&light, &bodies).ask()), [r#"{"ns":[1,1]}"#]);
}

/// Finding 1: an example that fails even so keeps what it took until then.
#[test]
fn ac_run_68_an_example_that_fails_keeps_what_it_took() {
    let source = main_goal("", "Number", "1");
    let project = locked(
        &source,
        &[("Main", "if x > 0:\n    return 1 / (x - x) > 0\nreturn True")],
    );
    assert_eq!(inputs(&project.ask()), [r#"{"x":0}"#]);
    let mut finder = Finder::new(project.search(1, &[]), BOUNDS).expect("finder");
    assert!(finder.try_examples().expect("examples").is_some());
    assert_eq!(finder.tried.len(), 1);
}

/// Finding 2: the memory a run is charged doesn't depend on the size of anything in this build, so a candidate at the
/// limit is refused on every platform or on none. The numbers are written out: another platform must find them too.
#[test]
fn ac_run_68_a_run_is_charged_the_same_memory_everywhere() {
    let project = locked(THREE, THREE_BODIES);
    let finder = Finder::new(project.search(1, &[]), BOUNDS).expect("finder");
    let runs = |memory| {
        let caps = Caps { memory, ..CANDIDATE };
        let inputs = vec![Value::from(Number::from(11_i64))];
        finder.execute(project.root, inputs, caps, BOUNDS.fuel).0.is_ok()
    };
    assert_eq!((runs(CHARGED), runs(CHARGED - 1)), (true, false));
}

/// Finding 4: the first step past 64 KiB ends the list, and a small one after it is counted, not shown.
#[test]
fn ac_run_68_steps_are_capped_by_bytes_without_gaps() {
    let source = r#"
goal Copy(n: Number) -> Text:
    plan: "A long text for a big n."
    examples:
        - Copy(1) == "aaaaaaaaaa"

goal Main(ns: List<Number>, big: Boolean) -> Number:
    call:
        texts = for n in ns: Copy(n)
    plan: "How many, or 0."
    examples:
        - Main([11, 12, 13, 14, 15, 16, 17, 1], false) == 8
"#;
    let bodies = [
        (
            "Copy",
            "return join([\"aaaaaaaaaa\" for _ in range(n * 100 if n > 10 else 1)], \"\")",
        ),
        ("Main", "if big:\n    return 0\nreturn len(texts)"),
    ];
    let questions = locked(source, &bodies).ask();
    let question = questions
        .iter()
        .find(|q| q.inputs.contains("true"))
        .expect("a question");
    // 65 KB fit in 64 KiB and 16 more don't, so the last, of 10 bytes, isn't shown either.
    let shown: Vec<&str> = question.steps.iter().map(|step| step.inputs.as_str()).collect();
    assert_eq!(
        shown,
        [
            r#"{"n":11}"#,
            r#"{"n":12}"#,
            r#"{"n":13}"#,
            r#"{"n":14}"#,
            r#"{"n":15}"#
        ]
    );
    assert_eq!(question.steps_left_out, 3);
}

/// Finding 4: an input past 16 KiB is no candidate, whatever branch it takes.
#[test]
fn ac_run_68_an_input_past_its_cap_is_skipped() {
    let source = |bytes: usize| {
        format!(
            r#"
goal Main(t: Text, big: Boolean) -> Number:
    plan: "0, or 1."
    examples:
        - Main("{}", false) == 1
"#,
            "a".repeat(bytes)
        )
    };
    let bodies = [("Main", "if big:\n    return 0\nreturn 1")];
    // `{"t":"…","big":true}` has 19 bytes besides the text.
    let fits = locked(&source(MAX_QUESTION_BYTES - 19), &bodies).ask();
    assert_eq!(fits[0].inputs.len(), MAX_QUESTION_BYTES);
    assert!(fits[0].inputs.contains("aaaa"));
    let past = locked(&source(MAX_QUESTION_BYTES - 18), &bodies).ask();
    assert!(past.iter().all(|q| !q.inputs.contains("aaaa")), "{past:?}");
}

/// Finding 5: the numbers a cell is tried as leave a file of 200 rows its turns for the texts.
#[test]
fn ac_run_68_a_long_file_leaves_room_for_every_kind() {
    let questions = sales(200).ask();
    assert!(
        questions.iter().any(|q| q.inputs.contains("refunded")),
        "{questions:#?}"
    );
}

/// Finding 5: a cell just past a limit in a small file.
#[test]
fn ac_run_68_a_cell_past_a_limit_is_tried() {
    let source = r#"
goal Main(file: Text) -> Number:
    plan: "How many rows have an amount above 100."
    examples:
        - Main("id,amount\n1,5\n2,7") == 0
"#;
    let body = "amounts = [unwrap_or(parse_number(split(row, \",\")[1]), 0) for row in split(file, \"\\n\")[1:]]\nif any([amount > 100 for amount in amounts]):\n    return 1\nreturn 0";
    let questions = locked(source, &[("Main", body)]).ask();
    assert!(
        questions
            .iter()
            .any(|q| q.inputs == r#"{"file":"id,amount\n1,101\n2,7"}"#),
        "{questions:#?}"
    );
}

/// P14h review, finding 4: the inside of `%` and `//` is a function lowering adds, so none of its branches is asked about.
#[test]
fn p14h_f4_a_branch_inside_an_added_function_is_never_asked_about() {
    for (body, two, three) in [("return n % 2 == 0", true, false), ("return n // 2 == 1", true, true)] {
        let source = format!(
            "goal IsEven(n: Number) -> Boolean:\n    plan: \"p\"\n    examples:\n        - IsEven(2) == {two}\n        - IsEven(3) == {three}\n"
        );
        let asked = locked(&source, &[("IsEven", body)]).ask();
        assert!(asked.is_empty(), "{body}: {asked:?}");
    }
    // The author's own branches are still asked about: around it, in its argument, and in a function of the author's.
    for (body, added) in [
        ("return n % 2 == 0 if n < 50 else False", "/body/fns/0/"),
        ("return (n if n < 50 else 1) % 2 == 0", "/body/fns/0/"),
        (
            "def f(k: Number) -> Boolean:\n    if k > 50: return True\n    return k % 2 == 0\nreturn f(n)",
            "/body/fns/1/",
        ),
    ] {
        let source = "goal IsEven(n: Number) -> Boolean:\n    plan: \"p\"\n    examples:\n        - IsEven(2) == true\n        - IsEven(3) == false\n";
        let program = locked(source, &[("IsEven", body)]);
        let asked = program.ask();
        assert_eq!(asked.len(), 1, "{body}: {asked:?}");
        let took = &asked[0].took;
        assert!(
            !took.is_empty() && took.iter().all(|taken| !taken.path.starts_with(added)),
            "{asked:?}"
        );
    }
}

#[test]
fn narrowed_reads_leave_no_question_after_both_outcomes() {
    let project = locked(
        r#"
goal Read(x: Number?) -> Number:
    plan: "Add one if present."
    examples:
        - Read(nothing) == 0
        - Read(2) == 3
"#,
        &[("Read", "return 0 if x is None else x + 1")],
    );
    let mut finder = Finder::new(project.search(1, &[]), BOUNDS).expect("finder");
    finder.try_examples().expect("examples").expect("within budget");
    assert_eq!(finder.tried.len(), 2);
    let left = finder.left;
    let mut found = Vec::new();
    finder.ask(1, &mut found).expect("questions");
    assert!(found.is_empty());
    assert_eq!(finder.left.runs, left.runs);
    assert_eq!(finder.left.fuel, left.fuel);
}
