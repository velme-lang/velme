//! The goals of a build result, for the paste build and the direct provider alike.

use velme_runtime_core::build::{GoalOutcome, Source, Status};
use velme_synth::FailedCheck;

#[derive(serde::Serialize)]
pub(super) struct GoalSummary {
    goal: String,
    status: &'static str,
    source: Option<&'static str>,
    /// The check a failed goal's last attempt of that kind broke (R-WEB-21).
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_check: Option<FailedCheck>,
}

pub(super) fn goal_summaries(goals: &[GoalOutcome]) -> Vec<GoalSummary> {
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
            GoalSummary {
                goal: g.goal.clone(),
                status,
                source,
                failed_check: g.failed_check.as_deref().cloned(),
            }
        })
        .collect()
}
