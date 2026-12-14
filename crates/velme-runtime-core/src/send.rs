//! Host port for ordered outbound effects (R-RUN-31, D-288).

use velme_builtins::{execution::Error, send::Method};

/// Decode the operands already accepted by the send ABI.
pub fn operands<'a>(
    operation: &str,
    args: &'a [velme_builtins::Value],
) -> Result<(&'a str, Method, &'a str, Option<&'a str>), Error> {
    use velme_builtins::{Value::Text, send};
    let internal = || Error::Builtin(velme_builtins::Error::Internal);
    match (operation, args) {
        (send::REQUEST, [Text(label), Text(method), Text(route), Text(body)]) => {
            let method = Method::parse(method).ok_or_else(internal)?;
            Ok((
                label,
                method,
                route,
                (method != Method::Delete).then_some(body.as_ref()),
            ))
        }
        (send::POST_JSON | send::NOTIFY, [Text(label), Text(route), Text(body)]) => {
            Ok((label, Method::Post, route, Some(body)))
        }
        (send::PUT_JSON, [Text(label), Text(route), Text(body)]) => Ok((label, Method::Put, route, Some(body))),
        (send::PATCH_JSON, [Text(label), Text(route), Text(body)]) => Ok((label, Method::Patch, route, Some(body))),
        (send::DELETE, [Text(label), Text(route)]) => Ok((label, Method::Delete, route, None)),
        _ => Err(internal()),
    }
}

/// One validated operation at the point where the live host can prepare it.
pub struct Invocation<'a> {
    /// Invocation path from the root.
    pub path: &'a [velme_builtins::effect::InvocationStep],
    /// Effect ordinal within this invocation.
    pub ordinal: u64,
    /// Operation as it appears in the builtin catalog.
    pub operation: &'a str,
    /// Validated operands in source order.
    pub args: &'a [velme_builtins::Value],
    /// A required failure already bars immediate dispatch.
    pub gate_closed: bool,
}

/// The run stop and its remaining watchdog budget at the point an attempt starts.
#[derive(Clone, Copy)]
pub struct Stop<'a> {
    /// Whether the run must stop now.
    pub check: &'a velme_builtins::effect::StopCheck<'a>,
    /// Time left on the watchdog, measured without pausing it.
    pub deadline: Option<std::time::Instant>,
}

/// Safe reason for refusing dispatch before an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendRefusal {
    /// No foreground consent terminal was available.
    Unavailable,
    /// The terminal answer was negative.
    Declined,
    /// Terminal I/O failed.
    Failed,
    /// The unattended allowance was exhausted.
    UnattendedCap,
    /// A required failure had already closed the gate.
    GateClosed,
    /// The watchdog stopped the run.
    Watchdog,
}

impl SendRefusal {
    /// Stable report and diagnostic spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Declined => "declined",
            Self::Failed => "failed",
            Self::UnattendedCap => "unattended_cap",
            Self::GateClosed => "gate_closed",
            Self::Watchdog => "watchdog",
        }
    }
}

/// Why the staged batch could not obtain consent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalUnavailable {
    /// No usable trusted terminal.
    Unavailable,
    /// Terminal input or output failed.
    Failed,
    /// The unattended allowance could not admit the whole batch.
    UnattendedCap,
    /// The watchdog stopped admission.
    Watchdog,
}

impl ApprovalUnavailable {
    /// Stable report spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Failed => "failed",
            Self::UnattendedCap => "unattended_cap",
            Self::Watchdog => "watchdog",
        }
    }
}

/// Consent at the staged batch gate (D-288).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Approval {
    /// Evaluation prevented the gate.
    #[default]
    NotReached,
    /// Evaluation succeeded without a staged batch.
    NotNeeded,
    /// The user declined.
    Declined,
    /// The batch could not obtain authority.
    Unavailable {
        /// Safe gate refusal reason.
        reason: ApprovalUnavailable,
    },
    /// The user confirmed this batch.
    Confirmed,
    /// Saved approval covered this batch.
    Unattended,
}

impl Approval {
    /// Stable report spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotReached => "not_reached",
            Self::NotNeeded => "not_needed",
            Self::Declined => "declined",
            Self::Unavailable { .. } => "unavailable",
            Self::Confirmed => "confirmed",
            Self::Unattended => "unattended",
        }
    }
}

/// Checked delivery state of a prepared request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// The service returned 2xx.
    Acknowledged,
    /// The service returned a checked non-2xx status.
    Rejected,
    /// Transmission may have begun without a checked response.
    Unknown,
    /// Transmission did not begin.
    NotSent,
}

/// Authority at the immediate or staged gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Authority {
    /// Saved unattended approval.
    Unattended,
    /// Trusted terminal consent.
    Confirmed,
}

/// The phase in which a failing send run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailurePhase {
    /// Failure while evaluating goal bodies.
    Evaluation,
    /// Failure while obtaining consent.
    Consent,
    /// Failure while dispatching an immediate send.
    ImmediateDispatch,
    /// Failure while publishing local writes.
    LocalCommit,
    /// Failure while dispatching after local commit.
    Dispatch,
}

/// Attempt and unattended charge associated with a prepared request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchFact {
    /// Zero-based preparation order, keyed to its send event.
    pub encounter_index: usize,
    /// Zero-based wire attempt order, when DNS started.
    pub attempt_index: Option<usize>,
    /// An unattended allowance was consumed for this request.
    pub unattended_charge: bool,
    /// Delivery at the end of the original run.
    pub state: Delivery,
    /// Checked final status, if any.
    pub status: Option<u16>,
    /// Authority granted to the request, if admitted.
    pub authority: Option<Authority>,
    /// Consent refusal, if any.
    pub reason: Option<SendRefusal>,
    /// Order of the staged batch, assigned when the staged gate is reached.
    pub staged_index: Option<usize>,
}

/// The first required failure that prevented later immediate dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateClosure {
    /// Invocation path of the failure.
    pub path: Vec<velme_builtins::effect::InvocationStep>,
    /// Encounter index of the next prepared request at the time of the failure.
    pub next_encounter_index: usize,
    // Replay supplied a stop for a missing event, so the original failure path may be unavailable.
    /// Whether the closure was produced by a synthetic replay stop.
    pub synthetic_stop: bool,
}

/// Run facts retained at the dispatch boundary, independently of report rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendExecution {
    /// Staged batch consent.
    pub approval: Approval,
    /// Requests that started an attempt or consumed an unattended charge.
    pub dispatch: Vec<DispatchFact>,
    /// The first required failure, when one closed the gate.
    pub gate_closure: Option<GateClosure>,
    /// The phase that prevented the root from completing.
    pub failure_phase: Option<FailurePhase>,
    /// Whether sensitive material prevents saving a run record.
    pub suppress_record: bool,
}

/// Result and safe metadata of an invocation that passed the ABI check.
pub struct SendAnswer {
    /// The handler's answer before runtime result accounting.
    pub result: Result<velme_builtins::Value, velme_builtins::execution::Failure>,
    /// Absent if preparation was refused before computing a digest.
    pub prepared: Option<crate::events::SendEvent>,
    /// Typed reason for a prepared VL0805 refusal.
    pub refusal: Option<SendRefusal>,
}

/// Live outbound policy supplied by the CLI. Publication and invocation order stay with the scheduler.
pub trait LiveSend: std::fmt::Debug + Send + Sync {
    /// The run-wide number of outbound operations admitted to preparation.
    fn operation_limit(&self) -> u64;
    /// The byte limit of an outbound body.
    fn body_limit(&self) -> u64;
    /// Prepare the validated operands and attempt an admitted immediate request.
    fn perform(&self, call: Invocation<'_>, stop: Stop<'_>) -> SendAnswer;
    /// Reach the staged consent gate before publication, returning whether the batch needs dispatch.
    fn admit(
        &self,
        run: &crate::sched::GoalRun,
        stopped: &velme_builtins::effect::StopCheck<'_>,
    ) -> Result<bool, velme_builtins::execution::Failure>;
    /// Dispatch the admitted batch after publication.
    fn dispatch(&self, stop: Stop<'_>) -> Result<(), velme_builtins::execution::Failure>;
    /// Whether preparation found sensitive content and recording must be suppressed.
    fn suppress_record(&self) -> bool {
        false
    }
    /// Whether replay has supplied a stop for a missing event.
    fn replay_missing_stop(&self) -> bool {
        false
    }
    /// Snapshot staged consent and the dispatch facts without consuming them.
    fn dispatch_facts(&self) -> (Approval, Vec<DispatchFact>);
}

mod config;
pub use config::LIMITS;
pub(crate) use config::METADATA_HOSTS;
pub use config::{
    Binding, Destination, Param, Placement, Route, SendConfig, Substitution, metadata_host, valid_origin,
};
