use std::sync::Mutex;

use velme_builtins::effect::{InvocationStep, StopCheck};
use velme_builtins::execution::{Error, Failure};
use velme_builtins::{Value, send::REQUEST};
use velme_runtime::GoalRun;
use velme_runtime::send::{
    Approval, Authority, Delivery, DispatchFact, Invocation, LiveSend, SendAnswer, SendConfig, SendRefusal, Stop,
    operands, request_event,
};

/// Deterministic outbound answers for the CLI replay acceptance cases.
#[derive(Debug)]
pub struct RecordHost {
    config: SendConfig,
    dispatch_error: Option<Error>,
    refuse_at: Option<usize>,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    approval: Approval,
    facts: Vec<DispatchFact>,
    staged: Vec<(Vec<InvocationStep>, u64, usize)>,
}

impl RecordHost {
    pub fn new(config: SendConfig, dispatch_error: Option<Error>, refuse_at: Option<usize>) -> Self {
        Self {
            config,
            dispatch_error,
            refuse_at,
            state: Mutex::default(),
        }
    }
}

impl LiveSend for RecordHost {
    fn operation_limit(&self) -> u64 {
        self.config.limits["send_max_ops"]
    }

    fn body_limit(&self) -> u64 {
        self.config.limits["send_max_bytes"]
    }

    fn perform(&self, call: Invocation<'_>, _: Stop<'_>) -> SendAnswer {
        let State { facts, staged, .. } = &mut *self.state.lock().expect("dispatch facts");
        let encounter_index = facts.len();
        let operands = operands(call.operation, call.args).expect("operands");
        let substitutions = self.config.destinations[operands.0]
            .substitutions(operands.2)
            .expect("substitutions");
        let prepared = request_event(call.operation, operands, &substitutions, encounter_index).expect("event");
        let immediate = call.operation == REQUEST;
        if !immediate {
            staged.push((call.path.to_vec(), call.ordinal, encounter_index));
        }
        let refusal = if call.gate_closed {
            Some(SendRefusal::GateClosed)
        } else {
            (Some(encounter_index) == self.refuse_at).then_some(SendRefusal::Declined)
        };
        let attempted = immediate && refusal.is_none();
        let attempt_index = attempted.then(|| facts.iter().filter(|fact| fact.attempt_index.is_some()).count());
        facts.push(DispatchFact {
            encounter_index,
            attempt_index,
            unattended_charge: false,
            state: if attempted {
                Delivery::Acknowledged
            } else {
                Delivery::NotSent
            },
            status: attempted.then_some(200),
            authority: attempted.then_some(Authority::Confirmed),
            reason: refusal,
            staged_index: None,
        });
        let result = if let Some(reason) = refusal {
            Err(Error::SendRefused {
                reason: reason.as_str(),
            }
            .into())
        } else if immediate {
            Ok(Value::record(
                "HttpResponse",
                vec![
                    ("status".into(), Value::Number(200u64.into())),
                    ("headers".into(), Value::list(vec![])),
                    ("body".into(), Value::text("screened response")),
                ],
            ))
        } else {
            Ok(Value::Boolean(true))
        };
        SendAnswer {
            result,
            prepared: Some(prepared),
            refusal,
        }
    }

    fn admit(&self, run: &GoalRun, _: &StopCheck<'_>) -> Result<bool, Failure> {
        let State {
            approval,
            facts,
            staged,
        } = &mut *self.state.lock().expect("dispatch facts");
        let order = velme_runtime::send::invocation_order(run);
        staged.sort_by_key(|(path, ordinal, _)| {
            (
                order.iter().position(|step| step == path).expect("invocation"),
                *ordinal,
            )
        });
        for (index, (_, _, encounter)) in staged.iter().enumerate() {
            let fact = &mut facts[*encounter];
            fact.authority = Some(Authority::Confirmed);
            fact.staged_index = Some(index);
        }
        *approval = if staged.is_empty() {
            Approval::NotNeeded
        } else {
            Approval::Confirmed
        };
        Ok(!staged.is_empty())
    }

    fn dispatch(&self, _: Stop<'_>) -> Result<(), Failure> {
        let State { facts, staged, .. } = &mut *self.state.lock().expect("dispatch facts");
        for (_, _, encounter) in staged {
            let fact = &mut facts[*encounter];
            fact.attempt_index = fact.staged_index;
            if let Some(error) = &self.dispatch_error {
                fact.state = Delivery::Unknown;
                return Err(error.clone().into());
            }
            fact.state = Delivery::Acknowledged;
            fact.status = Some(204);
        }
        Ok(())
    }

    fn dispatch_facts(&self) -> (Approval, Vec<DispatchFact>) {
        let state = self.state.lock().expect("dispatch facts");
        (state.approval, state.facts.clone())
    }
}
