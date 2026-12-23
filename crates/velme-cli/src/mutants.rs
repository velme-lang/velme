//! The human and JSON reports from `velme test --mutants` (R-CLI-36), and the locked run it shares with `--shortcuts`.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::time::{Duration, Instant};

use serde::Serialize;
use velme_diagnostics::{Code, Diagnostic};
use velme_runtime::{
    Lock, MutationCase, MutationFailure, MutationReport, MutationVerdict, Options, Store, test_mutants_with_details,
};
use velme_sema::hir::{GoalId, Program};

use crate::{Cli, GoalResult, Outcome, Project, counted, read_lock, record_timing, run_options, timed};

pub(crate) fn test(
    cli: &Cli,
    program: &Program,
    ids: &[GoalId],
    text: &str,
    project: &Project,
    command_limit: Duration,
) -> Outcome {
    locked(
        cli,
        program,
        ids,
        text,
        project,
        command_limit,
        test_mutants_with_details,
        |outcome, report| {
            let goal = program.goals.get(report.goal.0)?;
            if !cli.json {
                append_report(&mut outcome.shown, &goal.name, &report);
            }
            let mut result = GoalResult::new(&goal.name, Ok(None));
            result.trust = report.trust.clone();
            result.mutation_report = Some(report);
            Some(result)
        },
    )
}

/// An analysis of the current locks (R-SYNTH-86, R-SYNTH-88): the reports of the selected goals, in source order, or
/// every failure that prevented them.
type Analysis<R> = fn(
    &Program,
    &[GoalId],
    &str,
    &str,
    &Lock,
    &Store,
    &Options,
    Duration,
    &mut Duration,
) -> Result<Vec<R>, Vec<MutationFailure>>;

/// Runs `analyze` on the project's current locks and has `report` turn each goal's findings into its result, or `None` for
/// a goal that isn't there, which is a bug.
#[allow(clippy::too_many_arguments)]
pub(crate) fn locked<R>(
    cli: &Cli,
    program: &Program,
    ids: &[GoalId],
    text: &str,
    project: &Project,
    command_limit: Duration,
    analyze: Analysis<R>,
    report: impl Fn(&mut Outcome, R) -> Option<GoalResult>,
) -> Outcome {
    let lock = match timed("load", || read_lock(project, program)) {
        Ok(lock) => lock,
        Err(diagnostics) => return Outcome::with(diagnostics),
    };
    let store = Store::new(&project.root);
    let options = run_options(cli, &project.root);
    let mut load_time = Duration::ZERO;
    let start = Instant::now();
    let reports = analyze(
        program,
        ids,
        text,
        &project.file,
        &lock,
        &store,
        &options,
        command_limit,
        &mut load_time,
    );
    let elapsed = start.elapsed();
    record_timing("load", load_time);
    record_timing("test", elapsed.saturating_sub(load_time));
    let reports = match reports {
        Ok(reports) => reports,
        Err(mut failures) => {
            for code in [Code::InternalError, Code::Timeout] {
                if let Some(index) = failures.iter().position(|failure| failure.diagnostic.code == code) {
                    return Outcome::with(vec![failures.swap_remove(index).diagnostic]);
                }
            }
            let mut outcome = Outcome::default();
            for failure in failures {
                if let Some(goal) = failure.goal {
                    let Some(goal) = program.goals.get(goal.0) else {
                        return Outcome::with(vec![Diagnostic::internal_error()]);
                    };
                    let name = &goal.name;
                    if let Some(result) = outcome.results.iter_mut().find(|r| r.goal == *name) {
                        result.diagnostics.push(failure.diagnostic);
                    } else {
                        let mut result = GoalResult::new(name, Err(vec![failure.diagnostic]));
                        result.trust = failure.trust;
                        outcome.results.push(result);
                    }
                } else {
                    outcome.diagnostics.push(failure.diagnostic);
                }
            }
            return outcome;
        }
    };
    let mut outcome = Outcome::default();
    for found in reports {
        let Some(result) = report(&mut outcome, found) else {
            return Outcome::with(vec![Diagnostic::internal_error()]);
        };
        outcome.results.push(result);
    }
    outcome
}

#[derive(Serialize)]
pub(crate) struct MutationJson<'a> {
    artifact_hash: String,
    language_version: &'a str,
    examples: usize,
    generated_inputs: usize,
    attempted: usize,
    invalid: usize,
    duplicates: usize,
    omitted: usize,
    survivors: Vec<Site<'a>>,
    untested: Vec<Site<'a>>,
    caught_by_contract: Vec<Rejection<'a>>,
    stopped_by_runtime: Vec<Rejection<'a>>,
}

#[derive(Serialize)]
struct Site<'a> {
    path: &'a str,
    operator: &'static str,
}

#[derive(Serialize)]
struct Rejection<'a> {
    #[serde(flatten)]
    site: Site<'a>,
    code: Code,
    case: MutationCase,
}

impl<'a> From<&'a MutationReport> for MutationJson<'a> {
    fn from(report: &'a MutationReport) -> Self {
        let mut json = Self {
            artifact_hash: report.artifact_hash.to_string(),
            language_version: &report.language_version,
            examples: report.examples,
            generated_inputs: report.generated_inputs,
            attempted: report.counts.attempted,
            invalid: report.counts.invalid,
            duplicates: report.counts.duplicates,
            omitted: report.counts.omitted,
            survivors: Vec::new(),
            untested: Vec::new(),
            caught_by_contract: Vec::new(),
            stopped_by_runtime: Vec::new(),
        };
        for candidate in &report.candidates {
            let site = Site {
                path: &candidate.path,
                operator: candidate.operator,
            };
            match candidate.verdict {
                MutationVerdict::Survived => json.survivors.push(site),
                MutationVerdict::Untested => json.untested.push(site),
                MutationVerdict::Caught { code, case } => json.caught_by_contract.push(Rejection { site, code, case }),
                MutationVerdict::Stopped { code, case } => json.stopped_by_runtime.push(Rejection { site, code, case }),
            }
        }
        json
    }
}

fn append_report(out: &mut String, goal: &str, report: &MutationReport) {
    let mutation = MutationJson::from(report);
    let _ = writeln!(out, "{goal}  ✓ {}", counted(report.examples, report.generated_inputs));
    let _ = writeln!(out, "  Mutations that passed every test: {}", mutation.survivors.len());
    for site in mutation.survivors {
        let _ = writeln!(out, "    {} ({})", site.path, site.operator);
    }
    append_rejections(out, "Caught by the contract", &mutation.caught_by_contract);
    append_rejections(out, "Stopped during execution", &mutation.stopped_by_runtime);
    if !mutation.untested.is_empty() {
        let _ = writeln!(out, "  Mutations with no tests: {}", mutation.untested.len());
        for site in mutation.untested {
            let _ = writeln!(out, "    {} ({})", site.path, site.operator);
        }
    }
    if report.counts.omitted > 0 {
        let _ = writeln!(out, "  Mutations omitted: {}", report.counts.omitted);
    }
    let coverage = &report.branch_coverage;
    if coverage.total == 0 {
        let _ = writeln!(out, "  Branch coverage: no IR body branches");
        return;
    }
    let _ = writeln!(
        out,
        "  Branch coverage: {}/{} outcomes",
        coverage.covered, coverage.total
    );
    for site in &coverage.sites {
        let missing: Vec<_> = site
            .kind
            .outcome_names()
            .into_iter()
            .filter(|outcome| !site.covered.contains(outcome))
            .collect();
        if !missing.is_empty() {
            let _ = writeln!(out, "    {} (missing {})", site.path, missing.join(", "));
        }
    }
}

fn append_rejections(out: &mut String, label: &str, rejections: &[Rejection<'_>]) {
    let _ = write!(out, "  {label}: {}", rejections.len());
    let codes: BTreeSet<_> = rejections.iter().map(|rejection| rejection.code.as_str()).collect();
    for code in codes {
        let _ = write!(out, " [{code}]");
    }
    out.push('\n');
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use velme_ir::Fingerprint;
    use velme_runtime::BranchKind;
    use velme_runtime::{BranchCoverage, BranchSite, MutationCounts, MutationResult};
    use velme_test_support::{install, program, read, repo};

    use super::*;

    // A source warning must not accompany the watchdog diagnostic in the final CLI envelope.
    #[test]
    fn ac_cli_47_exit_codes_and_report_determinism() {
        let root = std::env::temp_dir().join(format!("velme-mutants-watchdog-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("project directory");
        let file = root.join("add.velme");
        let text = format!("{}\n# \u{202e} warning\n", read(&repo("examples/beginner/add.velme")));
        std::fs::write(&file, &text).expect("source");
        let number = json!({"t": "Number"});
        let input = |name: &str| json!({"kind": "input", "name": name});
        let sum = json!({"kind": "binary", "op": "add", "left": input("a"), "right": input("b")});
        let ir = json!({
            "effects": [], "ir_version": "0.4", "builtins_version": "0.4", "goal": "Add", "types": {},
            "domains": {}, "inputs": [["a", number], ["b", number]], "output": number,
            "body": {"kind": "if",
                "cond": {"kind": "binary", "op": "eq", "left": input("a"),
                         "right": {"kind": "literal", "type": number, "value": 999_999_999}},
                "then": {"kind": "literal", "type": number, "value": 0},
                "else": sum}
        });
        install(&root, "add.velme", &program(&text), &ir.to_string());

        let run = |jobs, limit| {
            let args = [
                "test",
                file.to_str().expect("path"),
                "--mutants",
                "--json",
                "--jobs",
                jobs,
            ]
            .map(str::to_owned);
            let crate::Parsed::Run(cli) = crate::args::parse(&args).expect("valid arguments") else {
                panic!("test command");
            };
            let analyzed = crate::analyze(&cli);
            assert!(analyzed.diagnostics.iter().any(|d| d.code.as_str() == "VL0107"));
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
            let bytes = crate::json_outcome(&analyzed, &outcome, file, Vec::new(), exit).expect("JSON envelope");
            (exit, bytes)
        };
        let (exit, aborted) = run("1", Duration::ZERO);
        assert_eq!(exit, 3);
        let envelope: Value = serde_json::from_str(&aborted).expect("JSON");
        assert_eq!(envelope["status"], "failed");
        assert_eq!(envelope["results"], json!([]));
        let diagnostics = envelope["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["code"], "VL0603");

        let completed = run("1", velme_runtime::MUTATION_WALL_CLOCK);
        assert_eq!(completed.0, 0);
        assert_eq!(completed, run("4", velme_runtime::MUTATION_WALL_CLOCK));
        let envelope: Value = serde_json::from_str(&completed.1).expect("JSON");
        let survivors = envelope["results"][0]["mutation"]["survivors"]
            .as_array()
            .expect("survivors");
        assert!(!survivors.is_empty());
        std::fs::remove_dir_all(root).expect("remove fixture");
    }

    #[test]
    fn mutants_render_all_verdicts_and_keep_candidate_and_outcome_order() {
        let candidate = |path, operator, verdict| MutationResult {
            path,
            operator,
            verdict,
        };
        let report = MutationReport {
            trust: Default::default(),
            goal: GoalId(0),
            artifact_hash: Fingerprint::of_bytes(b"locked artifact"),
            language_version: "0.3".to_owned(),
            examples: 1,
            generated_inputs: 63,
            candidates: vec![
                candidate("/body".into(), "if.swap_arms", MutationVerdict::Survived),
                candidate("/body/cond".into(), "literal.bool_flip", MutationVerdict::Untested),
                candidate(
                    "/body/else".into(),
                    "binary.add_to_sub",
                    MutationVerdict::Caught {
                        code: Code::CheckFailed,
                        case: MutationCase::Example { index: 0 },
                    },
                ),
                candidate(
                    "/body/then".into(),
                    "binary.mul_to_div",
                    MutationVerdict::Stopped {
                        code: Code::RunLimitExceeded,
                        case: MutationCase::Generated { index: 2 },
                    },
                ),
                candidate(
                    "/body/then/rhs".into(),
                    "literal.nonzero_to_zero",
                    MutationVerdict::Survived,
                ),
            ],
            counts: MutationCounts {
                attempted: 7,
                invalid: 1,
                duplicates: 1,
                omitted: 2,
                survived: 2,
                untested: 1,
                caught: 1,
                stopped: 1,
            },
            branch_coverage: BranchCoverage {
                covered: 1,
                total: 4,
                sites: vec![
                    BranchSite {
                        path: "/body".into(),
                        kind: BranchKind::If,
                        covered: vec!["then"],
                    },
                    BranchSite {
                        path: "/body/else".into(),
                        kind: BranchKind::Or,
                        covered: vec![],
                    },
                ],
            },
        };
        let mutation = serde_json::to_value(MutationJson::from(&report)).expect("mutation JSON");
        assert_eq!(
            mutation,
            json!({
                "artifact_hash": report.artifact_hash, "language_version": "0.3",
                "examples": 1, "generated_inputs": 63, "attempted": 7, "invalid": 1, "duplicates": 1, "omitted": 2,
                "survivors": [
                    {"path":"/body", "operator":"if.swap_arms"},
                    {"path":"/body/then/rhs", "operator":"literal.nonzero_to_zero"}
                ],
                "untested": [{"path":"/body/cond", "operator":"literal.bool_flip"}],
                "caught_by_contract": [{"path":"/body/else", "operator":"binary.add_to_sub", "code":"VL0501",
                    "case":{"kind":"example", "index":0}}],
                "stopped_by_runtime": [{"path":"/body/then", "operator":"binary.mul_to_div", "code":"VL0611",
                    "case":{"kind":"generated", "index":2}}]
            })
        );
        // Exact objects keep inputs, payloads and timings out while the schema remains additive.
        assert_eq!(
            serde_json::to_value(&report.branch_coverage).expect("coverage JSON"),
            json!({
                "covered": 1, "total": 4,
                "sites": [
                    {"path": "/body", "kind": "if", "covered": ["then"]},
                    {"path": "/body/else", "kind": "or", "covered": []}
                ]
            })
        );
        let mut human = String::new();
        append_report(&mut human, "Add", &report);
        assert_eq!(
            human,
            concat!(
                "Add  ✓ 1 example, 63 generated inputs\n",
                "  Mutations that passed every test: 2\n",
                "    /body (if.swap_arms)\n",
                "    /body/then/rhs (literal.nonzero_to_zero)\n",
                "  Caught by the contract: 1 [VL0501]\n",
                "  Stopped during execution: 1 [VL0611]\n",
                "  Mutations with no tests: 1\n",
                "    /body/cond (literal.bool_flip)\n",
                "  Mutations omitted: 2\n",
                "  Branch coverage: 1/4 outcomes\n",
                "    /body (missing else)\n",
                "    /body/else (missing rhs, skipped)\n",
            )
        );
    }
}
