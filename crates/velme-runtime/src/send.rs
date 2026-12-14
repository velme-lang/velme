//! Outbound route grants and host-side preparation (RFC 0007 §2).

pub(crate) use velme_runtime_core::send::FailurePhase;

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv6Addr};

use velme_builtins::execution::Error;
use velme_builtins::send::{CAPABILITY, Method};
pub use velme_runtime_core::send::{Binding, Destination, LIMITS, Param, Placement, Route, SendConfig, Substitution};
pub(crate) use velme_runtime_core::send::{metadata_host, valid_origin};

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

fn public_unicast(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => public_ipv6(ip),
    }
}

fn public_ipv6(ip: Ipv6Addr) -> bool {
    // Global unicast allocations, excluding IETF protocol assignments, documentation and transition mechanisms.
    let [a, b, _, _, e, f, _, _] = ip.segments();
    matches!(a, 0x2000..=0x3fff)
        && !matches!(
            (a, b),
            (0x2001, 0..=0x01ff | 0x0db8) | (0x2002, _) | (0x3ffe, _) | (0x3fff, 0..=0x0fff)
        )
        && !matches!((e, f), (0 | 0x0200, 0x5efe))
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
                path.push(InvocationStep::Binding(call.binding.clone()));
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
