//! The human and JSON reports from `velme test --shortcuts` (R-CLI-42).

use std::fmt::Write;
use std::time::Duration;

use serde::Serialize;
use velme_ir::display_value;
use velme_runtime::{
    MutationCase, OrderedValue, PassedShortcut, Shortcut, ShortcutDifference, ShortcutReport, test_shortcuts,
};
use velme_sema::hir::{Goal, GoalId, GoalKind, Program};

use crate::{Cli, GoalResult, Outcome, Project, counted, mutants};

pub(crate) fn test(
    cli: &Cli,
    program: &Program,
    ids: &[GoalId],
    text: &str,
    project: &Project,
    command_limit: Duration,
) -> Outcome {
    mutants::locked(
        cli,
        program,
        ids,
        text,
        project,
        command_limit,
        test_shortcuts,
        |outcome, report| {
            let goal = program.goals.get(report.goal.0)?;
            if !cli.json {
                append_report(&mut outcome.shown, goal, &report);
            }
            let mut result = GoalResult::new(&goal.name, Ok(None));
            result.trust = report.trust.clone();
            result.shortcut_report = Some(report);
            Some(result)
        },
    )
}

/// `results[].shortcuts`.
#[derive(Serialize)]
pub(crate) struct ShortcutsJson<'a> {
    examples: usize,
    generated_inputs: usize,
    tried: Vec<ShortcutJson<'a>>,
    passed: Vec<PassedJson<'a>>,
}

#[derive(Serialize)]
struct ShortcutJson<'a> {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    parameter: Option<&'a str>,
}

#[derive(Serialize)]
struct PassedJson<'a> {
    #[serde(flatten)]
    shortcut: ShortcutJson<'a>,
    /// Always there for a table, and never for another kind; a `nothing` is `null`.
    #[serde(skip_serializing_if = "Option::is_none")]
    fallback: Option<OrderedValue<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    differs: Option<DiffersJson<'a>>,
}

#[derive(Serialize)]
struct DiffersJson<'a> {
    case: MutationCase,
    /// As the `inputs` of a trace's goal event.
    inputs: Vec<InputJson<'a>>,
    accepted: OrderedValue<'a>,
    shortcut: OrderedValue<'a>,
}

#[derive(Serialize)]
struct InputJson<'a> {
    name: &'a str,
    value: OrderedValue<'a>,
}

impl<'a> From<&'a Shortcut> for ShortcutJson<'a> {
    fn from(shortcut: &'a Shortcut) -> Self {
        let (kind, parameter) = match shortcut {
            Shortcut::ExampleTable => ("example_table", None),
            Shortcut::Input(name) => ("input", Some(name.as_str())),
            Shortcut::Zero(_) => ("zero", None),
        };
        Self { kind, parameter }
    }
}

impl<'a> From<&'a ShortcutReport> for ShortcutsJson<'a> {
    fn from(report: &'a ShortcutReport) -> Self {
        Self {
            examples: report.examples,
            generated_inputs: report.generated_inputs,
            tried: report.tried.iter().map(ShortcutJson::from).collect(),
            passed: report
                .passed
                .iter()
                .map(|passed| PassedJson {
                    shortcut: ShortcutJson::from(&passed.shortcut),
                    fallback: passed.fallback.as_ref().map(OrderedValue),
                    differs: passed.differs.as_ref().map(|differs| DiffersJson {
                        case: differs.case,
                        inputs: differs
                            .inputs
                            .iter()
                            .map(|(name, value)| InputJson {
                                name,
                                value: OrderedValue(value),
                            })
                            .collect(),
                        accepted: OrderedValue(&differs.accepted),
                        shortcut: OrderedValue(&differs.shortcut),
                    }),
                })
                .collect(),
        }
    }
}

fn append_report(out: &mut String, goal: &Goal, report: &ShortcutReport) {
    let _ = writeln!(
        out,
        "{}  ✓ {}",
        goal.name,
        counted(report.examples, report.generated_inputs)
    );
    if report.tried.is_empty() {
        let why = if goal.kind == GoalKind::Wired {
            "the compiler writes this goal itself, so a shortcut can't take its place"
        } else if report.examples + report.generated_inputs == 0 {
            "no test case finished"
        } else if report.examples > 0 && report.generated_inputs == 0 {
            "no generated input ran, and a table of your examples always passes your examples"
        } else {
            "none fits this goal's inputs and output"
        };
        let _ = writeln!(out, "  No shortcuts tried: {why}.");
        return;
    }
    let _ = writeln!(out, "  Shortcuts tried: {}", report.tried.len());
    if report.passed.is_empty() {
        out.push_str(
            "  None passed. That isn't proof that your checks are strong: only a few simple shortcuts are tried.\n",
        );
    }
    for passed in &report.passed {
        let _ = writeln!(out, "  Passed: {}", described(passed, report.examples));
        match &passed.differs {
            Some(differs) => append_difference(out, &passed.shortcut, differs),
            None => out.push_str(
                "    Your checks and examples accept it, and it gives the same answers as the accepted implementation in every \
                 case.\n    Either this goal is that simple, or the test inputs are too narrow to show a difference.\n",
            ),
        }
    }
}

/// What a passing shortcut does, in words.
fn described(passed: &PassedShortcut, examples: usize) -> String {
    match &passed.shortcut {
        Shortcut::ExampleTable => {
            let table = format!(
                "a table of your {examples} example{}",
                if examples == 1 { "" } else { "s" }
            );
            match &passed.fallback {
                Some(constant) => format!("{table} that answers `{}` for everything else", display_value(constant)),
                None => table,
            }
        }
        Shortcut::Input(name) => format!("always answering with the input `{name}`, unchanged"),
        Shortcut::Zero(value) => format!("always answering `{}`", display_value(value)),
    }
}

fn append_difference(out: &mut String, shortcut: &Shortcut, differs: &ShortcutDifference) {
    out.push_str("    Your checks and examples accept it, so your checks don't pin this goal down.\n");
    let case = match differs.case {
        MutationCase::Example { index } => format!("example {}", index + 1),
        MutationCase::Generated { index } => format!("generated input {}", index + 1),
    };
    let inputs: Vec<_> = differs
        .inputs
        .iter()
        .map(|(name, value)| format!("{name} = {}", display_value(value)))
        .collect();
    let given = if inputs.is_empty() {
        String::new()
    } else {
        format!(" (`{}`)", inputs.join(", "))
    };
    let _ = writeln!(
        out,
        "    On {case}{given}, the accepted implementation answers `{}`, but the shortcut answers `{}`.",
        display_value(&differs.accepted),
        display_value(&differs.shortcut)
    );
    out.push_str(match shortcut {
        // The table holds every example, so it learns a new one's answer (R-SYNTH-88).
        Shortcut::ExampleTable => {
            "    Add a check that rejects this answer. Another example won't help: the table would include it.\n"
        }
        Shortcut::Input(_) | Shortcut::Zero(_) => "    Add an example or a check that tells them apart.\n",
    });
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use velme_test_support::{install, program, wired_goal};

    use super::*;

    /// The command's own watchdog stops the probe with `VL0603` alone: no result, and no warning about the source (R-CLI-42).
    #[test]
    fn a_probe_out_of_time_reports_only_the_timeout() {
        let dir = std::env::temp_dir().join(format!("velme-shortcuts-watchdog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("project directory");
        let file = dir.join("same.velme");
        let text =
            "language: velme/0.3\n\ngoal Same(n: Number) -> Number:\n    plan: \"Return n.\"\n# \u{202e} warning\n";
        std::fs::write(&file, text).expect("source");
        let program = program(text);
        let mut ir = serde_json::to_value(wired_goal(&program, GoalId(0)).expect("shell")).expect("JSON");
        ir["body"] = json!({"kind": "input", "name": "n"});
        install(&dir, "same.velme", &program, &ir.to_string());

        let args = ["test", file.to_str().expect("path"), "--shortcuts", "--json"].map(str::to_owned);
        let crate::Parsed::Run(cli) = crate::args::parse(&args).expect("valid arguments") else {
            panic!("test command");
        };
        let analyzed = crate::analyze(&cli);
        assert!(analyzed.diagnostics.iter().any(|d| d.code.as_str() == "VL0107"));
        let run = |limit| {
            let outcome = test(
                &cli,
                analyzed.program.as_ref().expect("program"),
                &[GoalId(0)],
                analyzed.text.as_deref().expect("text"),
                analyzed.project.as_ref().expect("project"),
                limit,
            );
            let file = crate::file_diagnostics(&analyzed, &outcome, &cli);
            let exit = crate::exit_code(&crate::outcome_diagnostics(&file, &outcome));
            let json = crate::json_outcome(&analyzed, &outcome, file, Vec::new(), exit).expect("JSON envelope");
            (exit, serde_json::from_str::<Value>(&json).expect("JSON"))
        };
        let (exit, envelope) = run(velme_runtime::MUTATION_WALL_CLOCK);
        assert_eq!(exit, 0);
        assert!(envelope["results"][0]["shortcuts"].is_object());
        let (exit, envelope) = run(Duration::ZERO);
        assert_eq!(exit, 3);
        assert_eq!(envelope["results"], json!([]));
        let codes: Vec<_> = envelope["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .map(|d| &d["code"])
            .collect();
        assert_eq!(codes, ["VL0603"]);
        std::fs::remove_dir_all(dir).expect("remove the project");
    }
}
