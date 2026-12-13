//! Cross-field validation and offline answers for outbound records.
use super::{Json, field, string, unavailable};
use crate::send::{
    self, Approval, ApprovalUnavailable, Authority, Binding, Delivery, Destination, Param, Placement, SendConfig,
    SendRefusal,
};
use crate::{FetchAuthBinding, GoalRun};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use velme_builtins::send::{self as abi, Method};
use velme_diagnostics::Diagnostic;

pub(super) fn config(value: &Json) -> Result<SendConfig, Diagnostic> {
    fn destination(label: &str, value: &Json) -> Option<Destination> {
        let origin = string(value, "origin");
        if !abi::valid_label(label) || !send::valid_origin(origin) {
            return None;
        }
        let params = field(value, "params")
            .as_object()?
            .iter()
            .map(|(name, value)| Some((name.clone(), Param::parse(value.as_str()?)?)))
            .collect::<Option<_>>()?;
        let methods: BTreeSet<_> = field(value, "methods")
            .as_array()?
            .iter()
            .map(|method| Method::parse(method.as_str()?))
            .collect::<Option<_>>()?;
        if methods.is_empty() {
            return None;
        }
        let binding = match value.get("binding") {
            None => None,
            Some(binding) => {
                let secret = string(binding, "secret");
                if !FetchAuthBinding::valid_name(secret) {
                    return None;
                }
                Some(Binding {
                    secret: secret.to_owned(),
                    placement: Placement::parse(string(binding, "as"))?,
                })
            }
        };
        let destination = Destination::new(
            origin.to_owned(),
            string(value, "path").to_owned(),
            params,
            methods,
            binding,
        )
        .ok()?;
        (serde_json::to_value(&destination).ok().as_ref() == Some(value)).then_some(destination)
    }

    let mut send = SendConfig::default();
    let mut routes = BTreeSet::new();
    for (label, value) in field(value, "send").as_object().into_iter().flatten() {
        let route = destination(label, value).ok_or_else(|| unavailable("a recorded send destination is invalid"))?;
        if !routes.insert((route.origin().to_owned(), route.path().to_owned())) {
            return Err(unavailable("a recorded send route is repeated"));
        }
        send.destinations.insert(label.clone(), route);
    }
    let limits = field(value, "limits");
    for &(key, _, ceiling, _) in send::LIMITS {
        let limit = limits.get(key).and_then(Json::as_u64);
        match (send.destinations.is_empty(), limit) {
            (true, None) => {}
            (false, Some(limit)) if limit <= ceiling && (limit != 0 || key == "send_unattended_max_ops") => {
                send.limits.insert(key.to_owned(), limit);
            }
            _ => return Err(unavailable("recorded send limits do not match the grant or its bounds")),
        }
    }
    Ok(send)
}

#[derive(Debug, serde::Deserialize)]
struct DeliveryFact {
    state: Delivery,
    authority: Option<Authority>,
    unattended_charge: bool,
    attempt_index: Option<usize>,
    staged_index: Option<usize>,
    status: Option<u64>,
    reason: Option<SendRefusal>,
}

fn index(value: &Json, key: &str) -> usize {
    field(value, key)
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(usize::MAX)
}

fn items<'a>(value: &'a Json, key: &str) -> &'a [Json] {
    field(value, key).as_array().map_or(&[], Vec::as_slice)
}

fn response_matches(event: &Json, config: &SendConfig) -> bool {
    let response = field(event, "result");
    let body = string(response, "body");
    let Some(status) = field(response, "status").as_i64() else {
        return false;
    };
    let headers = items(response, "headers");
    let pairs = headers
        .iter()
        .map(|header| Some((string(header, "name"), string(header, "value"))));
    body.len() as u64 <= limit(config, "send_max_response_bytes")
        && abi::validate_response(status, body, pairs).is_ok()
        && velme_ir::to_canonical_string(response).ok().is_some_and(|text| {
            json!(crate::record::ValueDigest::of_text(&text)) == field(event, "result_digest").clone()
        })
}

pub(super) fn response_type_error(event: &Json) -> Diagnostic {
    unavailable(format!(
        "invocation {} at ordinal {} must record an HttpResponse with matching checked status",
        field(event, "path"),
        field(event, "ordinal")
    ))
}

pub(super) fn limit(config: &SendConfig, key: &str) -> u64 {
    config.limits.get(key).copied().unwrap_or_else(|| {
        send::LIMITS
            .iter()
            .find(|entry| entry.0 == key)
            .map_or(0, |entry| entry.1)
    })
}

pub(super) fn validate(document: &Json, config: &SendConfig) -> Result<(), Diagnostic> {
    let events = items(document, "events");
    let receipts = items(document, "send_outcomes");
    let history = document.get("historical_send");
    let outcome = field(document, "outcome");
    let code = string(outcome, "code");
    let phase = string(outcome, "failure_phase");
    let precommit = document.get("precommit_result");
    let success = code == "ok";
    let commit_error = matches!(code, "VL0603" | "VL0608" | "VL0612" | "VL0803");
    if (success && (!phase.is_empty() || precommit != outcome.get("result")))
        || (!success
            && (code != string(field(outcome, "failure"), "code")
                || !velme_diagnostics::Code::ALL.iter().any(|known| known.as_str() == code)
                || precommit.is_some() != matches!(phase, "consent" | "local_commit" | "dispatch")))
    {
        return Err(unavailable(
            "the send failure phase or precommit result is inconsistent",
        ));
    }

    let send_events = || events.iter().filter(|event| abi::is_operation(string(event, "op")));
    let max_ops = limit(config, "send_max_ops") as usize;
    if send_events().take(max_ops + 1).count() > max_ops || receipts.len() > max_ops {
        return Err(unavailable(
            "the record exceeds send_max_ops, including preparation refusals",
        ));
    }
    let mut prepared = vec![None; receipts.len()];
    let mut send_seen = false;
    let mut sent_failure = false;
    let mut gate_required = false;
    for event in send_events() {
        send_seen = true;
        let failure = field(event, "failure");
        let failure_code = string(failure, "code");
        gate_required |= event.get("failure").is_some() || event.get("stopped").is_some();
        if event.get("encounter_index").is_none() {
            if !matches!(failure_code, "VL0803" | "VL0607")
                || failure.as_object().is_none_or(|f| f.len() != 1)
                || [
                    "mode",
                    "label",
                    "method",
                    "request_bytes",
                    "request_digest",
                    "result_digest",
                    "args",
                    "args_digest",
                ]
                .iter()
                .any(|key| event.get(*key).is_some())
            {
                return Err(unavailable(
                    "a preparation refusal contains an invalid outcome or operands",
                ));
            }
            continue;
        }
        let Some(slot) = prepared.get_mut(index(event, "encounter_index")) else {
            return Err(unavailable("a prepared request has no matching send outcome"));
        };
        if slot.replace(event).is_some() {
            return Err(unavailable("a send encounter index is repeated"));
        }
        let op = string(event, "op");
        let method = Method::parse(string(event, "method"));
        let expected_method = match op {
            abi::POST_JSON | abi::NOTIFY => Some(Method::Post),
            abi::PUT_JSON => Some(Method::Put),
            abi::PATCH_JSON => Some(Method::Patch),
            abi::DELETE => Some(Method::Delete),
            _ => method,
        };
        let immediate = op == abi::REQUEST;
        let has_response = event.get("result").is_some();
        let dns_policy = failure_code == "VL0803"
            && string(failure, "target") == string(event, "label")
            && string(failure, "reason") == send::DNS_POLICY_REASON;
        let limit_matches =
            failure_code != "VL0609" || field(failure, "cap_ms").as_u64() == Some(limit(config, "send_max_wait"));
        if string(event, "mode") != if immediate { "immediate" } else { "staged" }
            || event.get("request_bytes").is_none()
            || event.get("request_digest").is_none()
            || event.get("args").is_some()
            || event.get("args_digest").is_some()
            || !method.is_some_and(|method| {
                method == expected_method.unwrap_or(method)
                    && config
                        .destinations
                        .get(string(event, "label"))
                        .is_some_and(|d| d.methods().contains(&method))
            })
            || (!immediate && field(event, "result") != true)
            || (immediate && has_response && !response_matches(event, config))
            || (event.get("result_digest").is_some() != (immediate && has_response))
            || (immediate
                && !has_response
                && event.get("stopped").is_none()
                && !(dns_policy || matches!(failure_code, "VL0805" | "VL0608" | "VL0609")))
            || !limit_matches
        {
            return Err(unavailable(
                "a prepared send event violates its grant, operation or response bounds",
            ));
        }
        sent_failure |= immediate
            && ((event.get("stopped").is_some() && code == "VL0603")
                || ((dns_policy || matches!(failure_code, "VL0608" | "VL0609")) && code == failure_code));
    }

    let Some(history) = history else {
        if send_seen
            || !receipts.is_empty()
            || config.destinations.is_empty()
            || !(success || phase == "evaluation" || (phase == "local_commit" && commit_error && code != "VL0603"))
        {
            return Err(unavailable("send history does not match the grant or events"));
        }
        return Ok(());
    };
    let approval: Approval = serde_json::from_value(field(history, "approval").clone()).map_err(unavailable)?;
    let publication = string(history, "local_publication");
    let closure = history.get("gate_closure");
    let boundary = closure.map_or(usize::MAX, |gate| index(gate, "next_encounter_index"));
    if (gate_required && closure.is_none())
        || (closure.is_some() && (boundary > receipts.len() || success || precommit.is_some()))
    {
        return Err(unavailable("the send gate closure is outside evaluation"));
    }
    let admitted = matches!(approval, Approval::Confirmed | Approval::Unattended);
    let early_watchdog = approval
        == (Approval::Unavailable {
            reason: ApprovalUnavailable::Watchdog,
        });
    let phase_ok = match phase {
        "" => publication == "committed" && (admitted || approval == Approval::NotNeeded),
        "evaluation" => publication == "not_started" && approval == Approval::NotReached,
        "immediate_dispatch" => sent_failure && publication == "not_started" && approval == Approval::NotReached,
        "consent" => {
            publication == "not_started"
                && match approval {
                    Approval::Declined
                    | Approval::Unavailable {
                        reason:
                            ApprovalUnavailable::Unavailable
                            | ApprovalUnavailable::Failed
                            | ApprovalUnavailable::UnattendedCap,
                    } => code == "VL0805",
                    Approval::Unavailable {
                        reason: ApprovalUnavailable::Watchdog,
                    } => code == "VL0603",
                    _ => false,
                }
        }
        "local_commit" => {
            (admitted || approval == Approval::NotNeeded)
                && match publication {
                    "not_started" => matches!(code, "VL0603" | "VL0612"),
                    "committed" => code == "VL0608",
                    "rolled_back" | "incomplete" => commit_error,
                    _ => false,
                }
        }
        "dispatch" => {
            admitted && publication == "committed" && matches!(code, "VL0603" | "VL0608" | "VL0609" | "VL0803")
        }
        _ => false,
    };
    if !phase_ok {
        return Err(unavailable("the send phase, consent and publication disagree"));
    }

    let mut staged = Vec::new();
    let mut opt_ins = BTreeMap::new();
    let mut charges = 0;
    let mut attempts = 0;
    let cap = limit(config, "send_unattended_max_ops");
    for (encounter, (receipt, event)) in receipts.iter().zip(prepared).enumerate() {
        let Some(event) = event else {
            return Err(unavailable("a send outcome has no matching prepared event"));
        };
        if index(receipt, "encounter_index") != encounter
            || ["ordinal", "mode", "label", "method", "request_digest"]
                .iter()
                .any(|key| event.get(*key) != receipt.get(*key))
            || receipt.get("invocation") != event.get("path")
            || receipt.get("operation") != event.get("op")
        {
            return Err(unavailable("a send outcome has a different identity from its event"));
        }
        let fact: DeliveryFact =
            serde_json::from_value(field(receipt, "historical_delivery").clone()).map_err(unavailable)?;
        if let Some(response) = event.get("result")
            && string(event, "mode") == "immediate"
            && (fact.status.is_none() || fact.status != field(response, "status").as_u64())
        {
            return Err(response_type_error(event));
        }
        let checked = match fact.state {
            Delivery::Acknowledged => fact.status.is_some_and(|n| (200..300).contains(&n)),
            Delivery::Rejected => fact.status.is_some_and(|n| (300..600).contains(&n)),
            Delivery::Unknown => fact.status.is_none() && fact.attempt_index.is_some(),
            Delivery::NotSent => fact.status.is_none(),
        };
        if !checked
            || (fact.status.is_some() && fact.attempt_index.is_none())
            || (fact.attempt_index.is_some() && fact.authority.is_none())
            || fact.unattended_charge != (fact.authority == Some(Authority::Unattended))
            || (fact.reason.is_some() && fact.authority.is_some())
        {
            return Err(unavailable(
                "a send outcome has inconsistent delivery, status, authority or charge",
            ));
        }
        if string(event, "mode") == "staged" {
            staged.push((event, fact));
            continue;
        }
        let refusal = string(field(event, "failure"), "reason");
        let failure_code = string(field(event, "failure"), "code");
        let refused = failure_code == "VL0805";
        let stopped = event.get("stopped").is_some();
        let gate_closed = encounter >= boundary;
        if fact.staged_index.is_some()
            || fact.status != field(field(event, "result"), "status").as_u64()
            || (failure_code == "VL0803" && fact.state != Delivery::NotSent)
            || (refused && (fact.reason.map(SendRefusal::as_str) != Some(refusal) || fact.authority.is_some()))
            || (!refused && fact.reason.is_some())
            || (!refused && !stopped && fact.authority.is_none())
            || (stopped && (code != "VL0603" || boundary > encounter + 1))
            || (gate_closed != (fact.reason == Some(SendRefusal::GateClosed)))
            || (gate_closed && (fact.attempt_index.is_some() || fact.unattended_charge))
        {
            return Err(unavailable(
                "an immediate send outcome disagrees with its event or gate closure",
            ));
        }
        if fact.reason == Some(SendRefusal::UnattendedCap) && charges != cap {
            return Err(unavailable(
                "an immediate unattended refusal precedes exhaustion of the cap",
            ));
        }
        let opted_in = match (fact.authority, fact.reason) {
            (Some(authority), _) => Some(authority == Authority::Unattended),
            (_, Some(SendRefusal::UnattendedCap)) => Some(true),
            (_, Some(SendRefusal::Declined | SendRefusal::Unavailable | SendRefusal::Failed)) => Some(false),
            (_, Some(SendRefusal::GateClosed | SendRefusal::Watchdog) | None) => None,
        };
        if let Some(opted_in) = opted_in {
            check_opt_in(&mut opt_ins, event, opted_in)?;
        }
        count(&fact, &mut attempts, &mut charges, cap)?;
    }

    let ordered = staged.iter().filter(|(_, fact)| fact.staged_index.is_some()).count();
    if (approval == Approval::NotNeeded && !staged.is_empty())
        || ((admitted || (phase == "consent" && !early_watchdog)) && ordered == 0)
        || (ordered != staged.len() && ordered != 0)
        || (ordered == 0 && !staged.is_empty() && !early_watchdog && approval != Approval::NotReached)
        || (ordered != 0 && matches!(approval, Approval::NotReached | Approval::NotNeeded))
    {
        return Err(unavailable("the staged batch does not match its consent state"));
    }
    let expected_authority = match approval {
        Approval::Confirmed => Some(Authority::Confirmed),
        Approval::Unattended => Some(Authority::Unattended),
        _ => None,
    };
    let expected_reason = match approval {
        Approval::Declined => Some(SendRefusal::Declined),
        Approval::Unavailable { reason } => Some(match reason {
            ApprovalUnavailable::Unavailable => SendRefusal::Unavailable,
            ApprovalUnavailable::Failed => SendRefusal::Failed,
            ApprovalUnavailable::UnattendedCap => SendRefusal::UnattendedCap,
            ApprovalUnavailable::Watchdog => SendRefusal::Watchdog,
        }),
        _ => None,
    };
    if expected_reason == Some(SendRefusal::UnattendedCap) && (staged.len() as u64) <= cap - charges {
        return Err(unavailable(
            "the staged batch refusal fits the remaining unattended cap",
        ));
    }
    // A failed or unavailable terminal can block even the unprompted display of an unattended batch.
    if matches!(approval, Approval::Confirmed | Approval::Declined)
        && staged.iter().all(|(event, _)| opt_ins.get(&pair(event)) == Some(&true))
    {
        return Err(unavailable(
            "the staged consent requires a request without unattended opt-in",
        ));
    }
    staged.sort_by_key(|(_, fact)| fact.staged_index);
    let mut prefix_ended = false;
    for (i, (event, fact)) in staged.iter().enumerate() {
        if approval == Approval::Unattended || expected_reason == Some(SendRefusal::UnattendedCap) {
            check_opt_in(&mut opt_ins, event, true)?;
        }
        let code_matches = match fact.state {
            Delivery::Rejected => code == "VL0608",
            Delivery::Unknown => matches!(code, "VL0603" | "VL0608" | "VL0609"),
            Delivery::NotSent | Delivery::Acknowledged => true,
        };
        if phase == "dispatch" && !prefix_ended && !code_matches {
            return Err(unavailable(
                "the staged dispatch code disagrees with the first incomplete delivery",
            ));
        }
        if fact.staged_index.is_some_and(|order| order != i)
            || fact.authority != expected_authority
            || fact.reason != fact.staged_index.and(expected_reason)
            || (fact.attempt_index.is_some() && (prefix_ended || !(success || phase == "dispatch")))
            || (success && fact.state != Delivery::Acknowledged)
        {
            return Err(unavailable("staged dispatch is outside its approved attempt prefix"));
        }
        prefix_ended |= fact.state != Delivery::Acknowledged;
        count(fact, &mut attempts, &mut charges, cap)?;
    }
    if phase == "dispatch" && !prefix_ended {
        return Err(unavailable("a staged dispatch failure has no incomplete delivery"));
    }
    Ok(())
}

fn pair(event: &Json) -> (&str, &str) {
    (string(event, "label"), string(event, "method"))
}

fn check_opt_in<'a>(
    opt_ins: &mut BTreeMap<(&'a str, &'a str), bool>,
    event: &'a Json,
    opted_in: bool,
) -> Result<(), Diagnostic> {
    if opt_ins
        .insert(pair(event), opted_in)
        .is_some_and(|prior| prior != opted_in)
    {
        return Err(unavailable(
            "the recorded send authority changes for the same label and method",
        ));
    }
    Ok(())
}

fn count(fact: &DeliveryFact, attempts: &mut usize, charges: &mut u64, cap: u64) -> Result<(), Diagnostic> {
    if let Some(attempt) = fact.attempt_index {
        if attempt != *attempts {
            return Err(unavailable("attempt indices are not contiguous in dispatch order"));
        }
        *attempts += 1;
    }
    *charges += u64::from(fact.unattended_charge);
    if *charges > cap {
        return Err(unavailable("unattended charges exceed the cumulative cap"));
    }
    Ok(())
}

/// The batch follows source binding and item order, then its effect ordinal.
pub(super) fn batch_matches(run: &GoalRun, receipts: &[Json]) -> bool {
    let paths = send::invocation_order(run);
    let mut staged = Vec::new();
    for entry in receipts {
        let delivery = field(entry, "historical_delivery");
        if delivery.get("staged_index").is_none() {
            continue;
        }
        let invocation = field(entry, "invocation");
        let Some(rank) = paths
            .iter()
            .position(|path| &crate::events::path_json(path) == invocation)
        else {
            return false;
        };
        staged.push((rank, index(entry, "ordinal"), index(delivery, "staged_index")));
    }
    staged.sort_by_key(|&(rank, ordinal, _)| (rank, ordinal));
    staged
        .into_iter()
        .enumerate()
        .all(|(i, (_, _, staged_index))| i == staged_index)
}

pub(super) fn receipts(document: &Json) -> &[Json] {
    items(document, "send_outcomes")
}
