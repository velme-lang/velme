//! The goals of a build result, for the paste build and the direct provider alike.

use velme_diagnostics::Span;
use velme_diagnostics::render::LineIndex;
use velme_runtime_core::build::{GoalOutcome, Source, Status};
use velme_runtime_core::report::WeakCheckJson;
use velme_sema::hir::{BinaryOp, Expr, ExprKind, Program};
use velme_synth::FailedCheck;

#[derive(serde::Serialize)]
pub(super) struct GoalSummary {
    goal: String,
    status: &'static str,
    source: Option<&'static str>,
    /// The check a failed goal's last attempt of that kind broke (R-WEB-21).
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_check: Option<FailedCheck>,
    /// The checks that tested nothing, absent when they weren't looked at (R-CLI-41).
    #[serde(skip_serializing_if = "Option::is_none")]
    weak_checks: Option<Vec<WeakSummary>>,
}

#[derive(serde::Serialize)]
struct WeakSummary {
    #[serde(flatten)]
    weak: WeakCheckJson,
    /// The place of the check in its goal and of the part in the check (R-CHK-18), both from 0; none for a whole goal.
    #[serde(flatten)]
    place: Option<Place>,
}

#[derive(serde::Serialize)]
struct Place {
    check: usize,
    part: usize,
}

/// Where the check part at `span` is among a goal's `checks`.
fn place(checks: &[Expr], span: Span) -> Option<Place> {
    checks.iter().enumerate().find_map(|(check, item)| {
        let part = parts(item).iter().position(|part| part.span == span)?;
        Some(Place { check, part })
    })
}

/// The parts of a check: its top-level `and` taken apart, in source order.
fn parts(check: &Expr) -> Vec<&Expr> {
    let (mut parts, mut left) = (Vec::new(), vec![check]);
    while let Some(expr) = left.pop() {
        match &expr.kind {
            ExprKind::Binary {
                op: BinaryOp::And,
                lhs,
                rhs,
            } => left.extend([&**rhs, &**lhs]),
            _ => parts.push(expr),
        }
    }
    parts
}

/// `goals` as built from `program`, whose text is `source`.
pub(super) fn goal_summaries(goals: &[GoalOutcome], program: &Program, source: &str) -> Vec<GoalSummary> {
    let lines = LineIndex::new(source);
    goals
        .iter()
        .map(|g| {
            let (status, source) = match g.status {
                Status::Built(src) => (
                    "built",
                    Some(match src {
                        Source::Lock => "lock",
                        Source::Reverified => "reverified",
                        Source::Store => "store",
                        Source::Synthesized => "synthesized",
                        Source::Compiler => "compiler",
                    }),
                ),
                Status::Failed => ("failed", None),
                Status::Pending => ("pending", None),
                Status::Blocked => ("blocked", None),
            };
            let checks = program
                .goals
                .iter()
                .find(|goal| goal.name == g.goal)
                .map_or(&[][..], |goal| &goal.checks);
            GoalSummary {
                goal: g.goal.clone(),
                status,
                source,
                failed_check: g.failed_check.as_deref().cloned(),
                weak_checks: g.weak_checks.as_ref().map(|found| {
                    let shown = found.iter().map(|weak| WeakSummary {
                        weak: WeakCheckJson {
                            kind: weak.kind.as_str(),
                            span: lines.locate(weak.span),
                        },
                        place: place(checks, weak.span),
                    });
                    shown.collect()
                }),
            }
        })
        .collect()
}
