//! The Velme reference interpreter: what IR means (`runtime/30` §3, P-4). Pure: it reaches no I/O, clock, randomness
//! or global state (INV-4, R-RUN-05), and meters every step in Velme fuel and every value in bytes (R-RUN-04, §7.1).
#![forbid(unsafe_code)]

mod eval;

use velme_builtins::Value;
use velme_builtins::limits::FUEL_PER_MS;
use velme_ir::{ValidCalls, ValidIr};

pub use eval::{BranchOutcome, Evaluator, NoProbe, Probe};
// Shared with the WASM backend, so both report the same failures in the same words (D-114).
pub use velme_builtins::execution::{Error, Failure, Interrupt, Limits, Spent};

/// How many fuel units an evaluation spends between two looks at its [`Interrupt`]: what the fixed conversion of
/// `runtime/30` R-RUN-16 counts as a millisecond. The looks are at fixed points of the fuel meter, so an evaluation
/// that isn't interrupted is the same wherever and however fast it runs.
pub const POLL_FUEL: u64 = FUEL_PER_MS;

/// What an evaluation may spend, what it has already spent, and whether anything can stop it from outside.
#[derive(Debug, Clone)]
pub struct Budget {
    /// The invocation's limits.
    pub limits: Limits,
    /// What it has spent before this evaluation: on the arguments of its calls, or on its body.
    pub spent: Spent,
    /// The watchdog, if the run has one.
    pub interrupt: Option<Interrupt>,
}

impl Budget {
    /// A fresh budget within `limits`, with no watchdog.
    pub fn new(limits: Limits) -> Budget {
        Budget {
            limits,
            spent: Spent::default(),
            interrupt: None,
        }
    }

    /// The same budget having already spent `spent` (`runtime/30` R-RUN-17).
    pub fn after(mut self, spent: Spent) -> Budget {
        self.spent = spent;
        self
    }

    /// The same budget stopped from outside by `interrupt`.
    pub fn watched(mut self, interrupt: Option<Interrupt>) -> Budget {
        self.interrupt = interrupt;
        self
    }
}

/// A goal body's value and what it took (`runtime/30` §4 step 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The value.
    pub value: Value,
    /// The fuel spent.
    pub fuel: u64,
    /// The bytes allocated.
    pub memory: u64,
}

/// Evaluates the `body` of `ir` on `inputs`, one per declared input in order, and `bindings`, one per name its calls
/// bind in [`velme_ir::Goal::names`] order, within `limits` (`runtime/30` §4 step 6, R-RUN-16). The runtime has already decoded the inputs against the
/// signature and run the calls.
pub fn run(ir: &ValidIr, inputs: Vec<Value>, bindings: Vec<Value>, limits: Limits) -> Result<Output, Failure> {
    run_after(ir, inputs, bindings, Budget::new(limits))
}

/// [`run`] for an invocation that has already spent `budget.spent` of its limits, evaluating the arguments of its
/// calls (`runtime/30` R-RUN-17): the body spends from what is left, and [`Output`] counts all of it.
pub fn run_after(ir: &ValidIr, inputs: Vec<Value>, bindings: Vec<Value>, budget: Budget) -> Result<Output, Failure> {
    let (value, spent) = run_measured(ir, inputs, bindings, budget);
    Ok(Output {
        value: value?,
        fuel: spent.fuel,
        memory: spent.memory,
    })
}

/// [`run_after`], returning what the invocation had spent in all whether the body finished or failed, so a trace can
/// show the work of a failed goal (`runtime/30` §8).
pub fn run_measured(
    ir: &ValidIr,
    inputs: Vec<Value>,
    bindings: Vec<Value>,
    budget: Budget,
) -> (Result<Value, Failure>, Spent) {
    run_measured_with_effects(ir, inputs, bindings, budget, None, &[])
}

/// [`run_measured`] with the invocation's effect handler and path (R-RUN-05).
pub fn run_measured_with_effects(
    ir: &ValidIr,
    inputs: Vec<Value>,
    bindings: Vec<Value>,
    budget: Budget,
    handler: Option<&dyn velme_builtins::effect::EffectHandler>,
    path: &[velme_builtins::effect::InvocationStep],
) -> (Result<Value, Failure>, Spent) {
    run_measured_probed_with_effects(ir, inputs, bindings, budget, handler, path, &mut NoProbe)
}

/// [`run_measured_with_effects`] with an observer of the validated body.
pub fn run_measured_probed_with_effects<P: Probe>(
    ir: &ValidIr,
    inputs: Vec<Value>,
    bindings: Vec<Value>,
    budget: Budget,
    handler: Option<&dyn velme_builtins::effect::EffectHandler>,
    path: &[velme_builtins::effect::InvocationStep],
    probe: &mut P,
) -> (Result<Value, Failure>, Spent) {
    run_body_in_scope(
        ir,
        inputs,
        bindings.into_iter().map(Some),
        budget,
        (handler, path),
        probe,
    )
}

/// Evaluates a body during verification with the bindings that survived an omitted call.
pub fn run_with_partial_bindings(
    ir: &ValidIr,
    inputs: Vec<Value>,
    bindings: impl ExactSizeIterator<Item = Option<Value>>,
    budget: Budget,
    handler: &dyn velme_builtins::effect::EffectHandler,
    path: &[velme_builtins::effect::InvocationStep],
) -> (Result<Value, Failure>, Spent) {
    run_body_in_scope(ir, inputs, bindings, budget, (Some(handler), path), &mut NoProbe)
}

fn run_body_in_scope<P: Probe>(
    ir: &ValidIr,
    inputs: Vec<Value>,
    bindings: impl ExactSizeIterator<Item = Option<Value>>,
    budget: Budget,
    effects: (
        Option<&dyn velme_builtins::effect::EffectHandler>,
        &[velme_builtins::effect::InvocationStep],
    ),
    probe: &mut P,
) -> (Result<Value, Failure>, Spent) {
    let (handler, path) = effects;
    let spent = budget.spent;
    let goal = ir.goal();
    if inputs.len() != goal.inputs.len() || bindings.len() != goal.names().count() {
        return (Err(Error::Builtin(velme_builtins::Error::Internal).into()), spent);
    }
    let mut evaluator = Evaluator::from_budget(budget);
    if let Some(handler) = handler {
        evaluator = evaluator.with_effect_handler(handler, path);
    }
    for ((name, _), value) in goal.inputs.iter().zip(inputs) {
        evaluator.bind_input(name, value);
    }
    for (name, value) in goal.names().zip(bindings) {
        if let Some(value) = value {
            evaluator.bind_local(name, value);
        }
    }
    let value = evaluator.eval_probed(ir.body(), probe);
    (value, evaluator.spent())
}

/// The arguments of the `index`th call of `ir` in [`velme_ir::Goal::flat_calls`] order, evaluated on `inputs` and on
/// the `bindings` known so far: one slot per name in [`velme_ir::Goal::names`] order, `None` for a name not made yet;
/// in a gate's arm, a name the arm made earlier holds that line's value. An argument names only inputs and earlier
/// bindings (R-IR-09), so the slots it reads are filled when the scheduler asks (`runtime/30` R-RUN-06). The
/// arguments are expressions of the goal's body, so they spend from the invocation's limits after what it has already
/// spent (R-RUN-17): the arguments and what has been spent in all. What was spent is returned whether the arguments
/// evaluated or not, like [`run_measured`].
pub fn call_args(
    ir: &impl AsRef<ValidCalls>,
    index: usize,
    inputs: &[Value],
    bindings: &[Option<Value>],
    budget: Budget,
) -> (Result<Vec<Value>, Failure>, Spent) {
    let ir = ir.as_ref();
    if index >= ir.call_count() {
        return (
            Err(Error::Builtin(velme_builtins::Error::Internal).into()),
            budget.spent,
        );
    }
    in_scope(ir, inputs, bindings, budget, |evaluator| {
        let args = ir.call_args(index);
        evaluator.reserve_host((args.len() as u64).saturating_mul(evaluator.host_value_bytes()))?;
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(evaluator.eval(arg)?);
        }
        evaluator.retain_arguments();
        Ok(values)
    })
}

/// The arguments of each call the `index`th call of `ir` makes, a `for` call (`compiler/21` R-IR-30), evaluated as
/// [`call_args`] evaluates a call's: its list first, then for each item in list order the arguments with the item
/// bound to its name (`runtime/30` R-RUN-30). One argument list per item, none for `[]`.
pub fn for_args(
    ir: &impl AsRef<ValidCalls>,
    index: usize,
    inputs: &[Value],
    bindings: &[Option<Value>],
    budget: Budget,
) -> (Result<Vec<Vec<Value>>, Failure>, Spent) {
    let ir = ir.as_ref();
    let Some((item, list)) = ir.call_each(index) else {
        return (
            Err(Error::Builtin(velme_builtins::Error::Internal).into()),
            budget.spent,
        );
    };
    in_scope(ir, inputs, bindings, budget, |evaluator| {
        let Value::List(items) = evaluator.eval(list)? else {
            return Err(Error::Builtin(velme_builtins::Error::Internal).into());
        };
        let args = ir.call_args(index);
        let bytes_per_item = (args.len() as u64)
            .saturating_mul(evaluator.host_value_bytes())
            .saturating_add(evaluator.host_list_bytes());
        evaluator.reserve_host((items.len() as u64).saturating_mul(bytes_per_item))?;
        let mut calls = Vec::with_capacity(items.len());
        for value in items.iter() {
            let mut values = Vec::with_capacity(args.len());
            for &arg in &args {
                values.push(evaluator.eval_bound(item, value.clone(), arg)?);
            }
            calls.push(values);
        }
        evaluator.retain_arguments();
        Ok(calls)
    })
}

/// The value of a `for` binding: `items`, its calls' outputs in list order, as a list whose item type is optional if
/// `optional`. Assembling it is charged to the parent invocation within `budget`: 1 fuel per item, then the list's 16
/// bytes plus the items' memory (`runtime/30` R-RUN-30, §7.1, D-89). What was spent is returned either way.
pub fn assemble(items: Vec<Value>, optional: bool, budget: Budget) -> (Result<Value, Failure>, Spent) {
    let mut evaluator = Evaluator::from_budget(budget);
    let value = evaluator.assemble(items, optional);
    (value, evaluator.spent())
}

/// The condition of `when` arm `arm` of the `gate`th gate block of `ir`, evaluated as [`call_args`] evaluates
/// arguments: on `inputs` and the names made before the block, spending from the invocation's limits (`runtime/30`
/// R-RUN-29). `velme-check` calls it, since a condition is a lowered check (`language/13` R-CHK-16).
pub fn condition(
    ir: &impl AsRef<ValidCalls>,
    gate: usize,
    arm: usize,
    inputs: &[Value],
    bindings: &[Option<Value>],
    budget: Budget,
) -> (Result<Value, Failure>, Spent) {
    let ir = ir.as_ref();
    let Some(node) = ir.condition(gate, arm) else {
        return (
            Err(Error::Builtin(velme_builtins::Error::Internal).into()),
            budget.spent,
        );
    };
    in_scope(ir, inputs, bindings, budget, |evaluator| evaluator.eval(node))
}

/// `f` on an evaluator with `inputs` and the known `bindings` of `ir` bound, one slot per name.
fn in_scope<'ir, T>(
    ir: &'ir ValidCalls,
    inputs: &[Value],
    bindings: &[Option<Value>],
    budget: Budget,
    f: impl FnOnce(&mut Evaluator<'ir>) -> Result<T, Failure>,
) -> (Result<T, Failure>, Spent) {
    if inputs.len() != ir.inputs().len() || bindings.len() != ir.names().count() {
        return (
            Err(Error::Builtin(velme_builtins::Error::Internal).into()),
            budget.spent,
        );
    }
    let mut evaluator = Evaluator::from_budget(budget);
    for (name, value) in ir.inputs().zip(inputs) {
        evaluator.bind_input(name, value.clone());
    }
    for (name, value) in ir.names().zip(bindings) {
        if let Some(value) = value {
            evaluator.bind_local(name, value.clone());
        }
    }
    let out = f(&mut evaluator);
    (out, evaluator.spent())
}
