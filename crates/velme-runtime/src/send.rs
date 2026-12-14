//! Outbound route grants and host-side preparation (RFC 0007 §2).

pub(crate) use velme_runtime_core::send::FailurePhase;

use std::collections::BTreeMap;
use std::net::IpAddr;
use velme_runtime_core::fetch::public_unicast;

use velme_builtins::execution::Error;
use velme_builtins::send::{CAPABILITY, Method};
pub use velme_runtime_core::send::{Binding, Destination, LIMITS, Param, Placement, Route, SendConfig, Substitution};
pub(crate) use velme_runtime_core::send::{metadata_host, valid_origin};

pub use velme_runtime_core::send::operands;

/// Digest the same pre-attachment request in live preparation and offline replay.
pub fn request_event(
    operation: &str,
    operands: (&str, Method, &str, Option<&str>),
    substitutions: &BTreeMap<String, Substitution>,
    encounter_index: usize,
) -> Result<crate::SendEvent, Error> {
    let (label, method, route, body) = operands;
    let canonical = velme_ir::to_canonical_string(&(operation, method, label, substitutions, route, body))
        .map_err(|_| Error::Builtin(velme_builtins::Error::Internal))?;
    Ok(crate::SendEvent {
        mode: if operation == velme_builtins::send::REQUEST {
            "immediate"
        } else {
            "staged"
        },
        method,
        label: label.to_owned(),
        encounter_index,
        request_digest: velme_ir::Fingerprint::of_bytes(canonical.as_bytes()).to_string(),
        request_bytes: canonical.len(),
    })
}

/// Apply the name portion of the fixed outbound floor before DNS.
pub fn vet_host(host: &str) -> Result<(), Error> {
    if metadata_host(host) {
        return Err(Error::out_of_scope(
            CAPABILITY,
            host,
            "the host is refused by the fixed floor",
            None,
        ));
    }
    Ok(())
}

/// Sanitized policy refusal for an already prepared outbound request.
pub fn dns_policy_refusal(label: &str) -> Error {
    Error::out_of_scope(CAPABILITY, label, DNS_POLICY_REASON, None)
}

pub(crate) const DNS_POLICY_REASON: &str = "the destination failed the DNS address policy";

/// Check the entire injected DNS answer and pin its first address, without fallback.
pub fn vet_addresses(host: &str, addresses: &[IpAddr]) -> Result<IpAddr, Error> {
    let refuse = |reason| Error::out_of_scope(CAPABILITY, host, reason, None);
    vet_host(host)?;
    let [first, ..] = addresses else {
        return Err(refuse("DNS must return from 1 to 32 addresses"));
    };
    if addresses.len() > 32 {
        return Err(refuse("DNS must return from 1 to 32 addresses"));
    }
    if !addresses.iter().copied().all(public_unicast) {
        return Err(refuse("DNS returned an address outside public unicast"));
    }
    Ok(*first)
}

pub use velme_runtime_core::send::{
    Approval, ApprovalUnavailable, Authority, Delivery, DispatchFact, GateClosure, Invocation, LiveSend, SendAnswer,
    SendExecution, SendRefusal, Stop,
};

/// Paths in staged batch order, following source bindings and collection items.
pub fn invocation_order(run: &crate::GoalRun) -> Vec<Vec<velme_builtins::effect::InvocationStep>> {
    use velme_builtins::effect::InvocationStep;

    fn visit(run: &crate::GoalRun, path: &mut Vec<InvocationStep>, paths: &mut Vec<Vec<InvocationStep>>) {
        paths.push(path.clone());
        for call in &run.calls {
            if let Some(child) = &call.run {
                let length = path.len();
                path.push(InvocationStep::Binding(call.binding.to_string()));
                if let Some(index) = call.index {
                    path.push(InvocationStep::Index(index));
                }
                visit(child, path, paths);
                path.truncate(length);
            }
        }
    }
    let mut paths = Vec::new();
    visit(run, &mut Vec::new(), &mut paths);
    paths
}
