//! Expression evaluation (`runtime/30` R-RUN-01..05): strict, left to right, every step charged in Velme fuel.

use std::collections::BTreeMap;

use velme_builtins::effect::{EffectHandler, InvocationStep, effect_size};
use velme_builtins::execution::{HostBudget, PORTABLE_LIST_BYTES, PORTABLE_VALUE_BYTES, SCRATCH_FRAME_BYTES, Scratch};
use velme_builtins::limits::{MAX_LIST_SIZE, MAX_RECURSION_DEPTH, SCRATCH_STACK_BYTES};
use velme_builtins::memory::{HEADER_BYTES, OPTIONAL_BYTES, SLOT_BYTES, charged_bytes, value_bytes};
use velme_builtins::{
    Builtin, Function, MapKey, Number, Value, equals, map_key_weight, map_levels, sort_by_fuel, sort_order,
};
use velme_ir::{
    BinaryOperator, Domain, ItemShape, Lambda, LocalFn, MapLambda, Node, RecordType, ReduceLambda, Trusted, Type,
    UnaryOperator, Versions,
};

use crate::{Budget, Error, Failure, Interrupt, Limits, POLL_FUEL, Spent};

/// An outcome selected at a branch site (R-RUN-40).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchOutcome {
    /// The true arm of `if`.
    Then,
    /// The false arm of `if`.
    Else,
    /// The right operand of `and` or `or`.
    Rhs,
    /// The right operand was short-circuited.
    Skipped,
    /// The optional operand of `unwrap_or` held a value.
    Present,
    /// The default operand of `unwrap_or`.
    Default,
    /// A predicate returned true.
    True,
    /// A predicate returned false.
    False,
}

/// Sees what an evaluation computes, for reports that show the values behind a result (`language/13` R-CHK-10).
pub trait Probe {
    /// `node` evaluated to `value`.
    fn value(&mut self, node: &Node, value: &Value);

    /// The collection node `node` is about to visit `element`, at `index` of its list.
    fn element(&mut self, node: &Node, index: usize, element: &Value);

    /// `node` failed: first the node where the failure arose, then each enclosing node.
    fn failed(&mut self, node: &Node, failure: &Failure);

    /// `node` selected `outcome` (R-RUN-40).
    #[inline]
    fn branch(&mut self, _node: &Node, _outcome: BranchOutcome) {}
}

/// A [`Probe`] that looks at nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoProbe;

impl Probe for NoProbe {
    fn value(&mut self, _: &Node, _: &Value) {}

    fn element(&mut self, _: &Node, _: usize, _: &Value) {}

    fn failed(&mut self, _: &Node, _: &Failure) {}
}

/// The record types of an evaluator that has evaluated nothing yet.
static NO_TYPES: BTreeMap<String, RecordType> = BTreeMap::new();

/// The domain types of an evaluator that has evaluated nothing yet.
static NO_DOMAINS: BTreeMap<String, Domain> = BTreeMap::new();

/// Evaluates IR expressions over named inputs and locals, charging one fuel and one memory budget across every
/// evaluation it runs (`runtime/30` R-RUN-04, §7.1, R-RUN-17). It evaluates only [`Trusted`] IR: a validated goal's body, or a lowered check or
/// example that passed the validator (INV-1).
#[derive(Debug)]
pub struct Evaluator<'ir> {
    /// Installed with the tables at the start of each evaluation (R-IR-40).
    versions: Option<Versions>,
    /// The record types of the expression being evaluated, by name (`compiler/21` R-IR-01).
    types: &'ir BTreeMap<String, RecordType>,
    /// The domain types of the expression being evaluated, by name: a `decode` reads one as its base.
    domains: &'ir BTreeMap<String, Domain>,
    inputs: Vec<(&'ir str, Value)>,
    /// Call bindings, then `let` names and lambda parameters as they come into scope; names never repeat (R-IR-12).
    locals: Vec<(&'ir str, Value)>,
    fuel: u64,
    max_fuel: u64,
    /// Cumulative bytes allocated (D-53).
    memory: u64,
    max_memory: u64,
    interrupt: Option<Interrupt>,
    /// The fuel at which the interrupt is looked at next.
    next_poll: u64,
    /// The functions of the body's `letfn` group, once its root has been evaluated (`compiler/21` R-IR-31).
    group: &'ir [LocalFn],
    /// Frames of local recursion open now (`runtime/30` R-RUN-35); never charged memory (R-RUN-36).
    depth: u64,
    host_frames: usize,
    host_allocated: u64,
    host_scratch: u64,
    /// The frames collection nodes have open now (R-RUN-39).
    scratch: Scratch,
    handler: Option<&'ir dyn EffectHandler>,
    effect_path: &'ir [InvocationStep],
    effect_ordinal: u64,
}

mod decode;

#[cfg(test)]
mod effect_tests {
    use super::*;

    #[test]
    fn ac_ir_24_effect_bytes_and_list_and_header_items() {
        let header = |name: &str, value: &str| {
            Value::record(
                "HttpHeader",
                vec![("name".into(), Value::text(name)), ("value".into(), Value::text(value))],
            )
        };
        let response = Value::record(
            "HttpResponse",
            vec![
                ("status".into(), Value::Number(200_i64.into())),
                (
                    "headers".into(),
                    Value::list(vec![header("a", "bc"), header("de", "f")]),
                ),
                ("body".into(), Value::text(&"x".repeat(60))),
            ],
        );
        assert_eq!(effect_size(&response), (66, 2));
        assert_eq!(
            effect_size(&Value::list(vec![Value::text("abc"), Value::text("de")])),
            (5, 2)
        );
    }

    #[test]
    fn ac_ir_29_version_schema_and_golden_compatibility_unit() {
        let source = include_str!("../../../tests/golden/ir/goals.velme");
        let document = include_str!("../../../tests/golden/ir/accept/effect.json");
        let program = velme_test_support::program(source);
        let ir = velme_test_support::valid_ir(&program, document);
        let committed: serde_json::Value =
            serde_json::from_str(include_str!("../../velme-ir/schema/ir-0.4.json")).expect("schema");
        assert_eq!(committed, velme_ir::schema());
        assert_eq!(velme_ir::IR_VERSION, "0.4");
        assert_eq!(velme_builtins::BUILTINS_VERSION, "0.4");
        let mut older = serde_json::to_value(ir.goal()).expect("document");
        older["ir_version"] = serde_json::json!("0.3");
        let errors = velme_ir::validate(
            &older.to_string(),
            &velme_ir::Request {
                program: &program,
                goal: velme_test_support::goal_id(&program, &ir.goal().goal),
                calls: &[],
                origin: velme_ir::Origin::Complete,
            },
        )
        .expect_err("IR 0.3 is not silently upgraded");
        assert!(
            errors
                .iter()
                .any(|d| d.message.contains("0.3") && d.message.contains("0.4"))
        );
        for (golden, input, expected) in [
            (
                include_str!("../../../tests/golden/ir/accept/parse_scores.json"),
                Value::text("not json"),
                Value::Nothing,
            ),
            (
                include_str!("../../../tests/golden/ir/accept/count_ways.json"),
                Value::Number(4_i64.into()),
                Value::Number(5_i64.into()),
            ),
        ] {
            let valid = velme_test_support::valid_ir(&program, golden);
            assert_eq!(
                crate::run(&valid, vec![input], vec![], Limits::SYSTEM)
                    .expect("golden node runs")
                    .value,
                expected
            );
        }
        let mut evaluator = Evaluator::new(Limits {
            fuel: 100,
            memory: 1000,
        });
        #[derive(Debug)]
        struct Clock;
        impl EffectHandler for Clock {
            fn perform_with_stop(
                &self,
                _: &[InvocationStep],
                _: u64,
                op: &str,
                args: &[Value],
                _: &velme_builtins::effect::StopCheck<'_>,
            ) -> velme_builtins::effect::EffectOutcome {
                assert_eq!(op, "now_ms");
                assert!(args.is_empty());
                velme_builtins::effect::EffectOutcome {
                    result: Ok(Value::Number(123_i64.into())),
                    retries: 0,
                    proxied: false,
                }
            }
        }
        evaluator = evaluator.with_effect_handler(&Clock, &[]);
        assert_eq!(
            evaluator.eval(ir.body()).expect("effect"),
            Value::Number(123_i64.into())
        );
    }
}

type Eval = Result<Value, Failure>;

// Only result text and list/header counts enter the effect's extra fuel (R-IR-28).
impl<'ir> Evaluator<'ir> {
    /// An evaluator with no names in scope that may spend `limits`.
    pub fn new(limits: Limits) -> Self {
        Evaluator::from_budget(Budget::new(limits))
    }

    /// An evaluator with no names in scope within `budget`.
    pub fn from_budget(budget: Budget) -> Self {
        Evaluator {
            versions: None,
            types: &NO_TYPES,
            domains: &NO_DOMAINS,
            inputs: Vec::new(),
            locals: Vec::new(),
            fuel: budget.spent.fuel,
            max_fuel: budget.limits.fuel,
            memory: budget.spent.memory,
            max_memory: budget.limits.memory,
            interrupt: budget.interrupt,
            next_poll: next_poll(budget.spent.fuel),
            group: &[],
            depth: 0,
            host_frames: 0,
            host_allocated: 0,
            host_scratch: 0,
            scratch: Scratch::new(SCRATCH_STACK_BYTES),
            handler: None,
            effect_path: &[],
            effect_ordinal: 0,
        }
    }

    /// Installs the invocation's effect handler and path (R-RUN-05).
    pub fn with_effect_handler(mut self, handler: &'ir dyn EffectHandler, path: &'ir [InvocationStep]) -> Self {
        self.handler = Some(handler);
        self.effect_path = path;
        self
    }

    /// The same evaluator having already spent `spent` of its limits: the rest of an invocation's budget, for its
    /// checks (`language/13` R-CHK-08).
    pub fn with_spent(mut self, spent: Spent) -> Self {
        self.fuel = spent.fuel;
        self.memory = spent.memory;
        self.next_poll = next_poll(spent.fuel);
        self
    }

    /// The same evaluator stopped from outside by `interrupt`.
    pub fn with_interrupt(mut self, interrupt: Option<Interrupt>) -> Self {
        self.release_host_reservations();
        self.interrupt = interrupt;
        self.host_scratch = self.reserve_on_host(self.scratch.open()).unwrap_or(0);
        self
    }

    /// Binds the input `name`.
    pub fn bind_input(&mut self, name: &'ir str, value: Value) {
        self.inputs.push((name, value));
    }

    /// Binds the local `name`: a call binding, or `result` (`language/13` R-CHK-02).
    pub fn bind_local(&mut self, name: &'ir str, value: Value) {
        self.locals.push((name, value));
    }

    /// The fuel spent so far.
    pub fn fuel(&self) -> u64 {
        self.fuel
    }

    /// The fuel and bytes spent so far, never more than the limits: the charge that ran over a limit stopped the
    /// evaluation, so what was spent is the limit itself.
    pub fn spent(&self) -> Spent {
        Spent {
            fuel: self.fuel.min(self.max_fuel),
            memory: self.memory.min(self.max_memory),
        }
    }

    /// Pushes `bytes` on the scratch stack (`runtime/30` R-RUN-39): `VL0610` if the open frames would pass
    /// `SCRATCH_STACK_BYTES`, and nothing is pushed. A `decode` pushes its lists through here as they open and grow.
    pub fn push_scratch(&mut self, bytes: u64) -> Result<(), Failure> {
        self.scratch.push(bytes).map_err(Failure::from)?;
        match self.reserve_on_host(bytes) {
            Ok(reserved) => {
                self.host_scratch += reserved;
                Ok(())
            }
            Err(failure) => {
                self.scratch.pop(bytes);
                Err(failure)
            }
        }
    }

    /// Pops `bytes` pushed by [`Evaluator::push_scratch`].
    pub fn pop_scratch(&mut self, bytes: u64) {
        self.scratch.pop(bytes);
        let reserved = self.host_scratch.min(bytes.saturating_mul(2));
        if let Some(host) = self.host_budget() {
            host.release(reserved);
        }
        self.host_scratch -= reserved;
    }

    /// Charges `fuel` for work outside any expression — a membership walk's visits and closed-set scans (`runtime/30`
    /// R-RUN-27) — as a step is charged: `VL0601` past the limit, and the watchdog looked at on the same meter.
    pub fn debit(&mut self, fuel: u64) -> Result<(), Failure> {
        self.charge(fuel)
    }

    /// The value of `expr`.
    pub fn eval(&mut self, expr: Trusted<'ir>) -> Eval {
        self.eval_probed(expr, &mut NoProbe)
    }

    /// `items` made a list, of an optional item type if `optional`: 1 fuel per item, then the list's size, as a
    /// `for` binding's value is charged to its parent (`runtime/30` R-RUN-30).
    pub fn assemble(&mut self, items: Vec<Value>, optional: bool) -> Eval {
        self.charge(u64::try_from(items.len()).unwrap_or(u64::MAX))?;
        let list = Value::list_of(items, optional);
        self.allocate_value(&list)?;
        Ok(list)
    }

    /// The value of `expr` with the local `name` bound to `value` for it alone: a domain condition's `value`, evaluated
    /// once per member tested (`language/13` R-CHK-15). `value` exists already, so binding it allocates nothing.
    pub fn eval_bound(&mut self, name: &'ir str, value: Value, expr: Trusted<'ir>) -> Eval {
        let scope = self.locals.len();
        self.locals.push((name, value));
        let result = self.eval(expr);
        self.locals.truncate(scope);
        result
    }

    /// The value of `expr`, showing `probe` every value computed on the way and every element visited.
    pub fn eval_probed<P: Probe>(&mut self, expr: Trusted<'ir>, probe: &mut P) -> Eval {
        self.versions = Some(expr.versions());
        self.types = expr.types();
        self.domains = expr.domains();
        self.probed(expr.node(), probe)
    }

    /// The value of `node`, a part of the expression being evaluated.
    fn probed<P: Probe>(&mut self, node: &'ir Node, probe: &mut P) -> Eval {
        // Whatever a node brings into scope leaves with it, on failure too, so the evaluator stays usable.
        if let Err(failure) = self.charge_node() {
            return shown(node, Err(failure), probe);
        }
        self.host_frames += 1;
        let scope = self.locals.len();
        let value = self.node(node, probe);
        self.locals.truncate(scope);
        self.host_frames -= 1;
        shown(node, value, probe)
    }

    // Keep the browser budget check out of the native evaluator's recursive stack frame.
    #[inline(never)]
    fn charge_node(&mut self) -> Result<(), Failure> {
        self.charge(1)?;
        if self.host_budget().is_some_and(|host| !host.enter(self.host_frames + 1)) {
            return interrupted();
        }
        Ok(())
    }

    fn charge(&mut self, fuel: u64) -> Result<(), Failure> {
        self.fuel = self.fuel.saturating_add(fuel);
        if self.fuel > self.max_fuel {
            return Err(Error::OutOfFuel {
                max_fuel: self.max_fuel,
            }
            .into());
        }
        if let Some(interrupt) = &self.interrupt
            && !interrupt.charge_fuel(fuel)
        {
            return interrupted();
        }
        // The watchdog is looked at every `POLL_FUEL` of fuel, by the meter, not by a clock (D-10).
        if self.fuel >= self.next_poll {
            self.next_poll = next_poll(self.fuel);
            if self.interrupt.as_ref().is_some_and(Interrupt::stopped) {
                return interrupted();
            }
        }
        Ok(())
    }

    /// Charges the `bytes` of a value just created (§7.1).
    fn allocate(&mut self, bytes: u64) -> Result<(), Failure> {
        // A total past `u64::MAX` is past every limit, `u64::MAX` too: the WASM meter counts down from the limit and
        // fails there as well (`runtime/31` R-SBX-05).
        let total = self.memory.checked_add(bytes);
        self.memory = total.unwrap_or(u64::MAX);
        if total.is_none_or(|total| total > self.max_memory) {
            return Err(self.out_of_memory());
        }
        self.reserve_host(bytes)
    }

    fn host_budget(&self) -> Option<&HostBudget> {
        self.interrupt.as_ref().and_then(Interrupt::host_budget)
    }

    /// What the host budget is charged for a value, apart from what it owns.
    pub(crate) fn host_value_bytes(&self) -> u64 {
        self.host_size(size_of::<Value>(), PORTABLE_VALUE_BYTES)
    }

    /// What it is charged for a list of values, apart from the values.
    pub(crate) fn host_list_bytes(&self) -> u64 {
        self.host_size(size_of::<Vec<Value>>(), PORTABLE_LIST_BYTES)
    }

    fn host_size(&self, actual: usize, bound: usize) -> u64 {
        self.host_budget().map_or(actual, |host| host.size(actual, bound)) as u64
    }

    fn reserve_on_host(&self, bytes: u64) -> Result<u64, Failure> {
        let Some(host) = self.host_budget() else {
            return Ok(0);
        };
        let reserved = bytes.saturating_mul(2);
        if !host.reserve(reserved) {
            return interrupted();
        }
        Ok(reserved)
    }

    pub(crate) fn reserve_host(&mut self, bytes: u64) -> Result<(), Failure> {
        self.host_allocated += self.reserve_on_host(bytes)?;
        Ok(())
    }

    /// Successful arguments escape the evaluator. Their backing values stay in the run's
    /// call records through reporting, so leave their charge with the run-wide host budget.
    pub(crate) fn retain_arguments(&mut self) {
        self.host_allocated = 0;
    }

    fn release_host_reservations(&mut self) {
        if let Some(host) = self.host_budget() {
            host.release(self.host_allocated + self.host_scratch);
        }
        self.host_allocated = 0;
        self.host_scratch = 0;
    }

    /// Charges the size of `value`, just created (§7.1).
    fn allocate_value(&mut self, value: &Value) -> Result<(), Failure> {
        let bytes = charged_bytes(value);
        self.allocate(bytes)
    }

    fn out_of_memory(&self) -> Failure {
        Error::OutOfMemory {
            max_memory: self.max_memory,
        }
        .into()
    }

    /// The fuel left to spend.
    fn left(&self) -> u64 {
        self.max_fuel.saturating_sub(self.fuel)
    }

    /// The bytes left to allocate.
    fn memory_left(&self) -> u64 {
        self.max_memory.saturating_sub(self.memory)
    }

    /// Charges what a metered call cost beyond the `charged` fuel already charged for it: first the bytes of its
    /// result, since allocating it is part of computing it, then the rest of its fuel (`runtime/30` R-RUN-04, D-88). A
    /// call that stopped at a budget it was given is out of it.
    fn settle(&mut self, output: Result<velme_builtins::Output, velme_builtins::Error>, charged: u64) -> Eval {
        match output {
            Ok(output) => {
                self.allocate(output.bytes)?;
                self.charge(output.fuel.saturating_sub(charged))?;
                Ok(output.value)
            }
            Err(velme_builtins::Error::OutOfFuel) => {
                self.fuel = self.max_fuel.saturating_add(1);
                Err(Error::OutOfFuel {
                    max_fuel: self.max_fuel,
                }
                .into())
            }
            Err(velme_builtins::Error::OutOfMemory) => {
                self.memory = self.max_memory.saturating_add(1);
                Err(self.out_of_memory())
            }
            Err(error) => Err(error.into()),
        }
    }

    #[cold]
    #[inline(never)]
    fn rebuild_builtin_fuel(&self, charged: u64) -> Option<u64> {
        let shared = self.interrupt.as_ref()?.fuel_left()?;
        Some(self.left().min(shared).saturating_add(charged))
    }

    #[cold]
    #[inline(never)]
    fn settle_rebuild_builtin(
        &mut self,
        output: Result<velme_builtins::Output, (velme_builtins::Error, u64)>,
        fuel: u64,
        charged: u64,
    ) -> Eval {
        match output {
            Ok(output) if output.fuel <= fuel => {
                let extra = output.fuel.saturating_sub(charged);
                if let Err(failure) = self.allocate(output.bytes) {
                    self.debit_rebuild_builtin(extra);
                    return Err(failure);
                }
                self.charge(extra)?;
                Ok(output.value)
            }
            Ok(_) | Err((velme_builtins::Error::OutOfFuel, _)) => self.exhaust_rebuild_builtin(fuel, charged),
            Err((error, spent)) => {
                self.debit_rebuild_builtin(spent.min(fuel).saturating_sub(charged));
                self.settle(Err(error), charged)
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn call_rebuild_builtin(&mut self, function: Function, args: &[Value], fuel: u64) -> Eval {
        self.settle_rebuild_builtin(function.call_measured(args, fuel, self.memory_left()), fuel, 1)
    }

    #[cold]
    #[inline(never)]
    fn rebuild_equal(&mut self, left: &Value, right: &Value, fuel: u64) -> Eval {
        // Equality's only failure is exhaustion, which is settled at its cap.
        self.settle_rebuild_builtin(equals(left, right, fuel).map_err(|error| (error, 0)), fuel, 0)
    }

    #[cold]
    #[inline(never)]
    fn exhaust_rebuild_builtin(&mut self, fuel: u64, charged: u64) -> Eval {
        // The builtin could spend up to this cap before returning its out-of-fuel result.
        let extra = fuel.saturating_sub(charged);
        self.debit_rebuild_builtin(extra);
        if extra < self.left() {
            interrupted::<()>()?;
        }
        self.settle(Err(velme_builtins::Error::OutOfFuel), charged)
    }

    fn debit_rebuild_builtin(&self, fuel: u64) {
        if let Some(interrupt) = &self.interrupt {
            interrupt.charge_fuel(fuel);
        }
    }

    /// Each node costs one fuel unit before anything else (R-RUN-04). Every kind's work is a method of its own, so
    /// the frame each level of nesting adds to the Rust stack is that kind's alone, not the sum of all of them: an
    /// unoptimized build keeps every arm's temporaries apart (R-RUN-25).
    fn node<P: Probe>(&mut self, node: &'ir Node, probe: &mut P) -> Eval {
        match node {
            // Decoded once, by the validator (D-83); evaluating it allocates nothing (§7.1).
            Node::Literal { value, .. } => value.decoded().cloned().ok_or_else(internal),
            Node::Input { name } => lookup(&self.inputs, name, internal),
            Node::Local { name } => lookup(&self.locals, name, unbound_local),
            Node::Record { ty, fields } => self.record(ty, fields, probe),
            Node::List { items, of } => self.list_node(items, of, probe),
            Node::FieldGet { of, field } => self.field(of, field, probe),
            Node::BinaryOp { op, left, right } => self.binary(node, *op, left, right, probe),
            Node::UnaryOp { op, arg } => self.unary(*op, arg, probe),
            Node::Let { bind, body } => self.let_in(bind, body, probe),
            Node::Condition { cond, then, otherwise } => self.condition(node, cond, then, otherwise, probe),
            Node::Narrow { of, default } => self.narrow(node, of, default, probe),
            Node::Map { list, func, items } => self.map(node, list, func, items, probe),
            Node::Filter { list, func } => self.filter(node, list, func, probe),
            Node::Find { list, func } => self.find(node, list, func, probe),
            Node::All { list, func } => self.all_any(node, list, func, false, probe),
            Node::Any { list, func } => self.all_any(node, list, func, true, probe),
            Node::Reduce { list, init, func } => self.reduce(node, list, init, func, probe),
            Node::Sort { list, key, descending } => self.sort(node, list, key, *descending, probe),
            Node::Builtin { name, args } => self.builtin(name, args, probe),
            Node::Effect { op, args } => self.effect(op, args, probe),
            Node::LetFn { fns, body } => self.letfn(fns, body, probe),
            Node::Apply { func, args } => self.apply(func, args, probe),
            Node::Decode { text, ty } => self.decode_node(text, ty, probe),
            Node::GroupBy { list, func } => self.group_by(node, list, func, probe),
            Node::ToMap { list, func, values } => self.build_map(node, list, func, values, probe),
            Node::MapLit { entries, values, .. } => self.map_lit(entries, values, probe),
            Node::Call(_) => Err(internal()),
        }
    }

    fn decode_node<P: Probe>(&mut self, text: &'ir Node, ty: &'ir Type, probe: &mut P) -> Eval {
        let text = self.probed(text, probe)?;
        self.decode(text, ty)
    }

    fn effect<P: Probe>(&mut self, op: &str, args: &'ir [Node], probe: &mut P) -> Eval {
        let values = args
            .iter()
            .map(|arg| self.probed(arg, probe))
            .collect::<Result<Vec<_>, _>>()?;
        let ordinal = self.effect_ordinal;
        self.effect_ordinal = self.effect_ordinal.saturating_add(1);
        let handler = self.handler.ok_or_else(internal)?;
        let result = if velme_builtins::send::is_operation(op) {
            self.send_effect(handler, ordinal, op, &values)?
        } else {
            handler.perform(self.effect_path, ordinal, op, &values)?
        };
        let (bytes, items) = effect_size(&result);
        self.charge(bytes.div_ceil(64).saturating_add(items))?;
        self.allocate_value(&result)?;
        Ok(result)
    }

    #[inline(never)]
    fn send_effect(&mut self, handler: &dyn EffectHandler, ordinal: u64, op: &str, values: &[Value]) -> Eval {
        use velme_builtins::send::{Call, Operand, operand_ceiling};
        let operands = values
            .iter()
            .enumerate()
            .map(|(index, value)| match value {
                Value::Text(text) => Ok(Operand::new(text, operand_ceiling(op, index))),
                _ => Err(internal()),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let call = Call {
            path: self.effect_path,
            ordinal,
            operation: op,
            operands: &operands,
        };
        let result = handler.perform_send(call, &|| false, &mut |fuel| self.charge(fuel))?;
        if op != "request" && result != Value::Boolean(true) {
            return Err(internal());
        }
        Ok(result)
    }

    fn list_node<P: Probe>(&mut self, items: &'ir [Node], of: &Type, probe: &mut P) -> Eval {
        let items = self.each(items, probe)?;
        let list = Value::list_of(items, matches!(of, Type::Optional { .. }));
        self.allocate_value(&list)?;
        Ok(list)
    }

    fn field<P: Probe>(&mut self, of: &'ir Node, field: &str, probe: &mut P) -> Eval {
        match self.probed(of, probe)? {
            Value::Record(record) => record.get(field).cloned().ok_or_else(internal),
            Value::Date(date) => {
                let (year, month, day) = date.parts();
                let part = match field {
                    "year" => year,
                    "month" => month,
                    "day" => day,
                    _ => return Err(internal()),
                };
                Ok(Value::Number(i64::from(part).into()))
            }
            Value::Entry(entry) => match field {
                "key" => Ok(entry.key.clone()),
                "value" => Ok(entry.value.clone()),
                _ => Err(internal()),
            },
            _ => Err(internal()),
        }
    }

    fn unary<P: Probe>(&mut self, op: UnaryOperator, arg: &'ir Node, probe: &mut P) -> Eval {
        let arg = self.probed(arg, probe)?;
        match (op, arg) {
            (UnaryOperator::Neg, Value::Number(x)) => Ok(Value::Number(-x)),
            (UnaryOperator::Not, Value::Boolean(b)) => Ok(Value::Boolean(!b)),
            // The built-in's own unit is this node's (D-60).
            (UnaryOperator::IsEmpty, arg) => self.call(Function::IsEmpty, &[arg]),
            _ => Err(internal()),
        }
    }

    fn let_in<P: Probe>(&mut self, bind: &'ir [(String, Node)], body: &'ir Node, probe: &mut P) -> Eval {
        for (name, value) in bind {
            let value = self.probed(value, probe)?;
            self.locals.push((name, value));
        }
        self.probed(body, probe)
    }

    fn condition<P: Probe>(
        &mut self,
        node: &Node,
        cond: &'ir Node,
        then: &'ir Node,
        otherwise: &'ir Node,
        probe: &mut P,
    ) -> Eval {
        if truth(self.probed(cond, probe)?)? {
            probe.branch(node, BranchOutcome::Then);
            self.probed(then, probe)
        } else {
            probe.branch(node, BranchOutcome::Else);
            self.probed(otherwise, probe)
        }
    }

    /// `default` only when it is needed, so a narrowed path never evaluates it (R-IR-05).
    fn narrow<P: Probe>(&mut self, node: &Node, of: &'ir Node, default: &'ir Node, probe: &mut P) -> Eval {
        match self.probed(of, probe)? {
            Value::Nothing => {
                probe.branch(node, BranchOutcome::Default);
                self.probed(default, probe)
            }
            present => {
                probe.branch(node, BranchOutcome::Present);
                Ok(present)
            }
        }
    }

    fn map<P: Probe>(
        &mut self,
        node: &'ir Node,
        list: &'ir Node,
        func: &'ir Lambda,
        items: &ItemShape,
        probe: &mut P,
    ) -> Eval {
        let list = self.list(list, probe)?;
        self.framed(list.len(), |this| {
            let optional = items.optional().ok_or_else(internal)?;
            let mut out = Vec::with_capacity(list.len());
            for (i, element) in list.iter().enumerate() {
                out.push(this.visit(node, func, i, element, probe)?);
            }
            let list = Value::list_of(out, optional);
            this.allocate_value(&list)?;
            Ok(list)
        })
    }

    fn map_frame<T>(
        &mut self,
        count: usize,
        width: u64,
        f: impl FnOnce(&mut Self) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let count = u64::try_from(count).unwrap_or(u64::MAX);
        let frame = SCRATCH_FRAME_BYTES.saturating_add(width.saturating_mul(count));
        self.push_scratch(frame)?;
        let result = f(self);
        self.pop_scratch(frame);
        result
    }

    fn group_by<P: Probe>(&mut self, node: &Node, input: &'ir Node, func: &'ir Lambda, probe: &mut P) -> Eval {
        let list = self.list(input, probe)?;
        self.map_frame(list.len(), 32, |this| {
            let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
            let mut index = BTreeMap::new();
            let mut weights = 0u64;
            for (i, item) in list.iter().enumerate() {
                let key = this.visit(node, func, i, item, probe)?;
                weights = weights.saturating_add(map_key_weight(&key)?);
                let canonical = MapKey::from_value(&key)?;
                let position = *index.entry(canonical).or_insert_with(|| {
                    groups.push((key, Vec::new()));
                    groups.len() - 1
                });
                groups.get_mut(position).ok_or_else(internal)?.1.push(item.clone());
            }
            let pairs = groups
                .into_iter()
                .map(|(key, items)| (key, Value::list_of(items, list.optional_items())))
                .collect();
            this.finish_map(pairs, false, list.len(), weights)
        })
    }

    fn build_map<P: Probe>(
        &mut self,
        node: &Node,
        input: &'ir Node,
        func: &'ir MapLambda,
        values: &ItemShape,
        probe: &mut P,
    ) -> Eval {
        let list = self.list(input, probe)?;
        self.map_frame(list.len(), 48, |this| {
            let mut pairs = Vec::with_capacity(list.len());
            let mut weights = 0u64;
            for (i, item) in list.iter().enumerate() {
                this.charge(1)?;
                probe.element(node, i, item);
                let scope = this.locals.len();
                this.locals.push((&func.param, item.clone()));
                let pair = (|| {
                    let key = this.probed(&func.key, probe)?;
                    let value = this.probed(&func.value, probe)?;
                    Ok::<_, Failure>((key, value))
                })();
                this.locals.truncate(scope);
                let (key, value) = pair.map_err(|mut failure| {
                    failure.elements.push(i);
                    failure
                })?;
                weights = weights.saturating_add(map_key_weight(&key)?);
                pairs.push((key, value));
            }
            this.finish_map(pairs, values.optional().ok_or_else(internal)?, list.len(), weights)
        })
    }

    fn map_lit<P: Probe>(&mut self, entries: &'ir [(Node, Node)], values: &ItemShape, probe: &mut P) -> Eval {
        self.map_frame(entries.len(), 48, |this| {
            let mut pairs = Vec::with_capacity(entries.len());
            let mut weights = 0u64;
            for (key, value) in entries {
                let key = this.probed(key, probe)?;
                let value = this.probed(value, probe)?;
                weights = weights.saturating_add(map_key_weight(&key)?);
                pairs.push((key, value));
            }
            this.finish_map(pairs, values.optional().ok_or_else(internal)?, entries.len(), weights)
        })
    }

    fn finish_map(&mut self, pairs: Vec<(Value, Value)>, optional: bool, count: usize, weights: u64) -> Eval {
        let mut entries: Vec<(Value, Value)> = Vec::new();
        let mut index = BTreeMap::new();
        for (key, value) in pairs {
            let canonical = MapKey::from_value(&key)?;
            if let Some(position) = index.get(&canonical) {
                let entry: &mut (Value, Value) = entries.get_mut(*position).ok_or_else(internal)?;
                entry.1 = value;
            } else {
                index.insert(canonical, entries.len());
                entries.push((key, value));
            }
        }
        let len = u64::try_from(entries.len()).unwrap_or(u64::MAX);
        if len > MAX_LIST_SIZE {
            return Err(velme_builtins::Error::ListTooLong {
                length: Number::from(len),
            }
            .into());
        }
        let bytes = entries.iter().fold(HEADER_BYTES, |bytes, (key, value)| {
            bytes
                .saturating_add(SLOT_BYTES)
                .saturating_add(value_bytes(key))
                .saturating_add(value_bytes(value))
                .saturating_add(if optional { OPTIONAL_BYTES } else { 0 })
        });
        self.allocate(bytes)?;
        self.charge(map_levels(count).saturating_add(1).saturating_mul(weights))?;
        Value::map_of(entries, optional).map_err(Failure::from)
    }

    fn filter<P: Probe>(&mut self, node: &'ir Node, list: &'ir Node, func: &'ir Lambda, probe: &mut P) -> Eval {
        let list = self.list(list, probe)?;
        self.framed(list.len(), |this| {
            // Its items are the list's own, of the same type.
            let optional = list.optional_items();
            let mut out = Vec::new();
            for (i, element) in list.iter().enumerate() {
                if this.predicate(node, func, i, element, probe)? {
                    out.push(element.clone());
                }
            }
            let list = Value::list_of(out, optional);
            this.allocate_value(&list)?;
            Ok(list)
        })
    }

    fn find<P: Probe>(&mut self, node: &'ir Node, list: &'ir Node, func: &'ir Lambda, probe: &mut P) -> Eval {
        let list = self.list(list, probe)?;
        self.framed(list.len(), |this| {
            for (i, element) in list.iter().enumerate() {
                if this.predicate(node, func, i, element, probe)? {
                    return Ok(element.clone());
                }
            }
            Ok(Value::Nothing)
        })
    }

    /// `all` (`decides` false) or `any` (true): short-circuits at the first element that decides the answer (D-58).
    fn all_any<P: Probe>(
        &mut self,
        node: &'ir Node,
        list: &'ir Node,
        func: &'ir Lambda,
        decides: bool,
        probe: &mut P,
    ) -> Eval {
        let list = self.list(list, probe)?;
        self.framed(list.len(), |this| {
            for (i, element) in list.iter().enumerate() {
                if this.predicate(node, func, i, element, probe)? == decides {
                    return Ok(Value::Boolean(decides));
                }
            }
            Ok(Value::Boolean(!decides))
        })
    }

    fn builtin<P: Probe>(&mut self, name: &str, args: &'ir [Node], probe: &mut P) -> Eval {
        let function = Builtin::lookup(name, self.versions.ok_or_else(internal)?.api_json())
            .and_then(|b| b.function)
            .ok_or_else(internal)?;
        let args = self.each(args, probe)?;
        match (function, args.as_slice()) {
            (Function::EncodeJson, [value]) => self.encode_json(value, false),
            (Function::EncodeJson, [value, Value::Text(_)]) => self.encode_json(value, true),
            (Function::JsonItems, [Value::Text(text)]) => self.pieces(text, None, MAX_LIST_SIZE),
            (Function::JsonField, [Value::Text(text), Value::Text(key)]) => self.pieces(text, Some(key), MAX_LIST_SIZE),
            _ => self.call(function, &args),
        }
    }

    /// `function` on `args`: the catalog cost already counts the node's unit (D-52).
    fn call(&mut self, function: Function, args: &[Value]) -> Eval {
        if let Some(entry) = function.text_entry_fuel(args) {
            self.charge(entry.saturating_sub(1))?;
            let replay_fuel = self.rebuild_builtin_fuel(entry);
            let fuel = replay_fuel.unwrap_or_else(|| self.left().saturating_add(entry));
            let memory = self.memory_left();
            let mut rejected = None;
            let output =
                function.call_text_order_before_write(args, fuel, memory, &mut |output_fuel, bytes| match self
                    .charge(output_fuel)
                    .and_then(|()| self.allocate(bytes))
                {
                    Ok(()) => true,
                    Err(error) => {
                        rejected = Some(error);
                        false
                    }
                });
            if let Some(error) = rejected {
                return Err(error);
            }
            return match output {
                Some(Ok(output)) => Ok(output.value),
                Some(Err((error, spent))) => {
                    if error == velme_builtins::Error::OutOfFuel
                        && let Some(fuel) = replay_fuel
                    {
                        return self.exhaust_rebuild_builtin(fuel, entry);
                    }
                    self.charge(spent.saturating_sub(entry))?;
                    if error == velme_builtins::Error::OutOfMemory {
                        self.memory = self.max_memory.saturating_add(1);
                        Err(self.out_of_memory())
                    } else {
                        Err(error.into())
                    }
                }
                None => Err(velme_builtins::Error::Internal.into()),
            };
        }
        if let Some(fuel) = self.rebuild_builtin_fuel(1) {
            return self.call_rebuild_builtin(function, args, fuel);
        }
        self.settle(
            function.call(args, self.left().saturating_add(1), self.memory_left()),
            1,
        )
    }

    /// The value of each of `nodes`, in order, stopping at the first failure (R-RUN-02). A plain loop, so evaluating
    /// one adds no iterator adapters' frames to the Rust stack (R-RUN-25).
    fn each<P: Probe>(&mut self, nodes: &'ir [Node], probe: &mut P) -> Result<Vec<Value>, Failure> {
        let mut values = Vec::with_capacity(nodes.len());
        for node in nodes {
            values.push(self.probed(node, probe)?);
        }
        Ok(values)
    }

    /// The body with the group's functions callable (`compiler/21` R-IR-31).
    fn letfn<P: Probe>(&mut self, fns: &'ir [LocalFn], body: &'ir Node, probe: &mut P) -> Eval {
        let outer = std::mem::replace(&mut self.group, fns);
        let value = self.probed(body, probe);
        self.group = outer;
        value
    }

    /// `f` within a scratch-stack frame for a list of `items`, pushed once the node's entry fuel and all its operands
    /// (`list`, and `reduce`'s `init`) are paid for and before any element is visited, and popped when it ends,
    /// failing or not (`runtime/30` R-RUN-39, D-88 as amended by D-182 and D-195).
    fn framed<T>(&mut self, items: usize, f: impl FnOnce(&mut Self) -> Result<T, Failure>) -> Result<T, Failure> {
        let frame = Scratch::frame(items);
        self.push_scratch(frame)?;
        let out = f(self);
        self.pop_scratch(frame);
        out
    }

    /// `apply`: its unit is charged on entry like any node's, then the arguments left to right, then the depth
    /// (`runtime/30` R-RUN-35).
    fn apply<P: Probe>(&mut self, name: &str, args: &'ir [Node], probe: &mut P) -> Eval {
        let group = self.group;
        let function = group.iter().find(|f| f.name == name).ok_or_else(internal)?;
        let args = self.each(args, probe)?;
        self.enter(function, args, probe)
    }

    /// The body of `function` on `args`, one frame deeper: one past `max_recursion_depth` is `VL0610` and the body
    /// never runs (R-RUN-35). The frame is charged no memory (R-RUN-36). The body sees the call bindings and its
    /// parameters: names never repeat in scope (R-IR-12), so whatever the caller bound is never what the body reads.
    fn enter<P: Probe>(&mut self, function: &'ir LocalFn, args: Vec<Value>, probe: &mut P) -> Eval {
        if self.depth >= MAX_RECURSION_DEPTH {
            return Err(Error::TooDeep {
                max_depth: MAX_RECURSION_DEPTH,
            }
            .into());
        }
        if function.params.len() != args.len() {
            return Err(internal());
        }
        self.depth += 1;
        let scope = self.locals.len();
        for ((param, _), value) in function.params.iter().zip(args) {
            self.locals.push((param, value));
        }
        let value = self.probed(&function.body, probe);
        self.locals.truncate(scope);
        self.depth -= 1;
        value
    }

    /// Fields in declaration order, not the order the node lists them in (R-RUN-02); the record is charged once
    /// they are all evaluated (§7.1).
    fn record<P: Probe>(&mut self, ty: &str, fields: &'ir BTreeMap<String, Node>, probe: &mut P) -> Eval {
        let types = self.types;
        let declared = types.get(ty).ok_or_else(internal)?;
        let mut values = Vec::with_capacity(declared.fields.len());
        let mut optional = Vec::with_capacity(declared.fields.len());
        for field_def in &declared.fields {
            let field = fields.get(&field_def.name).ok_or_else(internal)?;
            values.push((field_def.name.clone(), self.probed(field, probe)?));
            optional.push(matches!(field_def.ty, Type::Optional { .. }));
        }
        let record = Value::record_of_keyed(ty, values, &optional, declared.json_keys());
        self.allocate_value(&record)?;
        Ok(record)
    }

    /// Its operands evaluated here and combined by [`Evaluator::combine`], which holds what only the combining
    /// needs, so the frame each operand's evaluation stands on stays small (R-RUN-25).
    fn binary<P: Probe>(
        &mut self,
        node: &Node,
        op: BinaryOperator,
        left: &'ir Node,
        right: &'ir Node,
        probe: &mut P,
    ) -> Eval {
        let left = self.probed(left, probe)?;
        if let BinaryOperator::And | BinaryOperator::Or = op {
            // `and` stops at `false`, `or` at `true`.
            if truth(left)? == (op == BinaryOperator::Or) {
                probe.branch(node, BranchOutcome::Skipped);
                return Ok(Value::Boolean(op == BinaryOperator::Or));
            }
            probe.branch(node, BranchOutcome::Rhs);
            return self.probed(right, probe);
        }
        let right = self.probed(right, probe)?;
        self.combine(op, left, right)
    }

    /// `left op right`, both evaluated, for every operator but `and` and `or`.
    fn combine(&mut self, op: BinaryOperator, left: Value, right: Value) -> Eval {
        if let BinaryOperator::Eq | BinaryOperator::Ne = op {
            // Metered as it compares, so it stops where the fuel runs out (D-83).
            let output = match self.rebuild_builtin_fuel(0) {
                Some(fuel) => self.rebuild_equal(&left, &right, fuel),
                None => self.settle(equals(&left, &right, self.left()), 0),
            };
            let equal = truth(output?)?;
            return Ok(Value::Boolean(equal == (op == BinaryOperator::Eq)));
        }
        if op == BinaryOperator::Add && matches!((&left, &right), (Value::Text(_), Value::Text(_))) {
            return self.call(Function::Concat, &[left, right]);
        }
        if let (Value::Date(a), Value::Date(b)) = (&left, &right) {
            return Ok(Value::Boolean(match op {
                BinaryOperator::Lt => a < b,
                BinaryOperator::Le => a <= b,
                BinaryOperator::Gt => a > b,
                BinaryOperator::Ge => a >= b,
                _ => return Err(internal()),
            }));
        }
        let (Value::Number(a), Value::Number(b)) = (left, right) else {
            return Err(internal());
        };
        Ok(match op {
            BinaryOperator::Add => Value::Number(a.checked_add(b)?),
            BinaryOperator::Sub => Value::Number(a.checked_sub(b)?),
            BinaryOperator::Mul => Value::Number(a.checked_mul(b)?),
            BinaryOperator::Div => Value::Number(a.checked_div(b)?),
            BinaryOperator::Lt => Value::Boolean(a < b),
            BinaryOperator::Le => Value::Boolean(a <= b),
            BinaryOperator::Gt => Value::Boolean(a > b),
            BinaryOperator::Ge => Value::Boolean(a >= b),
            BinaryOperator::Eq | BinaryOperator::Ne | BinaryOperator::And | BinaryOperator::Or => {
                return Err(internal());
            }
        })
    }

    /// The items of the list `node` evaluates to.
    fn list<P: Probe>(&mut self, node: &'ir Node, probe: &mut P) -> Result<velme_builtins::List, Failure> {
        match self.probed(node, probe)? {
            Value::List(items) => Ok(items),
            _ => Err(internal()),
        }
    }

    /// `func` applied to the element at `index` of the list of `node`: one more fuel unit per element visited
    /// (R-RUN-04), and a failure names the element (R-BLT-07).
    fn visit<P: Probe>(
        &mut self,
        node: &Node,
        func: &'ir Lambda,
        index: usize,
        element: &Value,
        probe: &mut P,
    ) -> Eval {
        self.charge(1)?;
        probe.element(node, index, element);
        let scope = self.locals.len();
        self.locals.push((&func.param, element.clone()));
        let value = self.probed(&func.body, probe);
        self.locals.truncate(scope);
        value.map_err(|mut failure| {
            failure.elements.push(index);
            failure
        })
    }

    fn predicate<P: Probe>(
        &mut self,
        node: &Node,
        func: &'ir Lambda,
        index: usize,
        element: &Value,
        probe: &mut P,
    ) -> Result<bool, Failure> {
        let selected = truth(self.visit(node, func, index, element, probe)?)?;
        probe.branch(
            node,
            if selected {
                BranchOutcome::True
            } else {
                BranchOutcome::False
            },
        );
        Ok(selected)
    }

    fn reduce<P: Probe>(
        &mut self,
        node: &Node,
        list: &'ir Node,
        init: &'ir Node,
        func: &'ir ReduceLambda,
        probe: &mut P,
    ) -> Eval {
        // The list first, then `init`, then its frame: the push comes after all its operands (R-RUN-02, R-RUN-39,
        // D-195).
        let list = self.list(list, probe)?;
        let init = self.probed(init, probe)?;
        self.framed(list.len(), |this| {
            let mut acc = init;
            for (i, element) in list.iter().enumerate() {
                this.charge(1)?;
                probe.element(node, i, element);
                let scope = this.locals.len();
                this.locals.push((&func.acc, acc));
                this.locals.push((&func.param, element.clone()));
                let next = this.probed(&func.body, probe);
                this.locals.truncate(scope);
                acc = next.map_err(|mut failure| {
                    failure.elements.push(i);
                    failure
                })?;
            }
            Ok(acc)
        })
    }

    /// Every key first, in list order, then a stable sort (R-BLT-11).
    fn sort<P: Probe>(
        &mut self,
        node: &Node,
        list: &'ir Node,
        key: &'ir Lambda,
        descending: bool,
        probe: &mut P,
    ) -> Eval {
        let list = self.list(list, probe)?;
        self.framed(list.len(), |this| {
            let mut keys = Vec::with_capacity(list.len());
            for (i, element) in list.iter().enumerate() {
                // `visit` charges the key evaluation's unit.
                match this.visit(node, key, i, element, probe)? {
                    Value::Number(k) => keys.push(k),
                    Value::Date(k) => keys.push(i64::from(k.day_number()).into()),
                    _ => return Err(internal()),
                }
            }
            let n = u64::try_from(list.len()).unwrap_or(u64::MAX);
            // The sorted list is allocated before the rest of the fuel is charged (D-88), and both before the work.
            let bytes = list.bytes();
            this.allocate(bytes)?;
            // The formula's own unit and one per key are already charged (D-52).
            this.charge(sort_by_fuel(n).saturating_sub(1 + n))?;
            let sorted = sort_order(&keys, descending)
                .into_iter()
                .map(|i| list.get(i).cloned().ok_or_else(internal))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::list_of(sorted, list.optional_items()))
        })
    }
}

/// The fuel at which the interrupt is looked at next after `fuel` has been spent.
impl Drop for Evaluator<'_> {
    fn drop(&mut self) {
        self.release_host_reservations();
    }
}

fn next_poll(fuel: u64) -> u64 {
    (fuel / POLL_FUEL).saturating_add(1).saturating_mul(POLL_FUEL)
}

/// The `VL0607` failure of IR the validator should have rejected.
fn internal() -> Failure {
    velme_builtins::Error::Internal.into()
}

#[cold]
#[inline(never)]
fn unbound_local() -> Failure {
    Error::UnboundLocal.into()
}

#[cold]
#[inline(never)]
fn interrupted<T>() -> Result<T, Failure> {
    Err(Error::Interrupted.into())
}

fn lookup(scope: &[(&str, Value)], name: &str, missing: fn() -> Failure) -> Eval {
    scope
        .iter()
        .rev()
        .find(|(n, _)| *n == name)
        .map(|(_, v)| v.clone())
        .ok_or_else(missing)
}

/// `value`, the outcome of `node`, shown to `probe`.
fn shown<P: Probe>(node: &Node, value: Eval, probe: &mut P) -> Eval {
    match value {
        Ok(value) => {
            probe.value(node, &value);
            Ok(value)
        }
        Err(failure) => {
            probe.failed(node, &failure);
            Err(failure)
        }
    }
}

fn truth(value: Value) -> Result<bool, Failure> {
    match value {
        Value::Boolean(b) => Ok(b),
        _ => Err(internal()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use velme_builtins::execution::{HostBudget, Interrupt};
    use velme_builtins::{BUILTINS_VERSION, Value};
    use velme_ir::IR_VERSION;
    use velme_test_support::{program, valid_ir};

    use super::{Error, Evaluator, Limits};

    #[test]
    fn ac_sbx_41_json_items_stops_at_the_comma() {
        for (limit, text) in [(1, "[0,1,2]"), (1, "[0,]"), (2, "[0,1,2]")] {
            let mut eval = Evaluator::new(Limits::SYSTEM);
            let error = eval.pieces(text, None, limit).expect_err("over limit");
            assert_eq!(
                error.error,
                Error::Builtin(velme_builtins::Error::ListCountCapped { max: limit })
            );
            // The prepaid bytes, the array and its `limit` items; the entry and operand belong to the caller.
            assert_eq!(eval.spent().fuel, 2 + limit);
        }
    }

    #[test]
    fn host_meter_preserves_the_language_memory_error_and_unwinds_refused_scratch() {
        let host = Arc::new(HostBudget::new(0, 128));
        let mut eval = Evaluator::new(Limits {
            memory: 1,
            ..Limits::SYSTEM
        })
        .with_interrupt(Some(Interrupt::new(|| false).with_host_budget(Arc::clone(&host))));
        assert!(matches!(
            eval.allocate(2).expect_err("language limit").error,
            Error::OutOfMemory { .. }
        ));
        assert!(!host.exhausted());
        assert!(matches!(
            eval.push_scratch(64).expect_err("host limit").error,
            Error::Interrupted
        ));
        assert!(host.exhausted());
        assert_eq!(eval.scratch.open(), 0);
    }

    #[test]
    fn browser_frame_refusal_checks_invocation_and_run_fuel_first() {
        let host = Arc::new(HostBudget::new(1024, 1));
        let mut evaluator = Evaluator::new(Limits {
            fuel: 1,
            ..Limits::SYSTEM
        })
        .with_interrupt(Some(Interrupt::new(|| false).with_host_budget(Arc::clone(&host))));
        evaluator.charge_node().expect("first frame fits");
        evaluator.host_frames = 1;
        assert!(matches!(
            evaluator.charge_node().expect_err("invocation fuel").error,
            Error::OutOfFuel { .. }
        ));
        assert!(!host.exhausted(), "invocation fuel must precede host depth");

        let charges = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let interrupt = Interrupt::new(|| false)
            .with_fuel_meter(
                || 1,
                move |_| charges.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0,
            )
            .with_host_budget(Arc::clone(&host));
        let mut evaluator = Evaluator::new(Limits::SYSTEM).with_interrupt(Some(interrupt));
        evaluator.charge_node().expect("first frame fits");
        evaluator.host_frames = 1;
        assert!(matches!(
            evaluator.charge_node().expect_err("whole-run fuel").error,
            Error::Interrupted
        ));
        assert!(!host.exhausted(), "whole-run fuel must precede host depth");

        let mut evaluator = Evaluator::new(Limits::SYSTEM)
            .with_interrupt(Some(Interrupt::new(|| false).with_host_budget(Arc::clone(&host))));
        evaluator.host_frames = 1;
        assert!(matches!(
            evaluator.charge_node().expect_err("physical depth").error,
            Error::Interrupted
        ));
        assert!(host.exhausted());
    }

    #[test]
    fn browser_budget_releases_popped_scratch_and_finished_evaluations() {
        let host = Arc::new(HostBudget::new(12 * 1024 * 1024, 128));
        let interrupt = Interrupt::new(|| false).with_host_budget(Arc::clone(&host));
        let bytes = 4 * 1024 * 1024;
        let scratch = 64;
        for _ in 0..16 {
            let mut eval = Evaluator::new(Limits::SYSTEM).with_interrupt(Some(interrupt.clone()));
            eval.allocate(bytes).expect("one leaf fits");
            for _ in 0..16 {
                eval.push_scratch(scratch).expect("one scratch frame fits");
                eval.pop_scratch(scratch);
                assert_eq!(host.remaining(), 4 * 1024 * 1024, "popped scratch is dead");
            }
            drop(eval);
            assert_eq!(host.remaining(), 12 * 1024 * 1024, "finished leaf is dead");
        }
        let mut eval = Evaluator::new(Limits::SYSTEM).with_interrupt(Some(interrupt));
        eval.allocate(bytes).expect("one leaf fits");
        assert!(matches!(
            eval.allocate(bytes).expect_err("both allocations are live").error,
            Error::Interrupted
        ));
        drop(eval);
        assert_eq!(host.remaining(), 12 * 1024 * 1024);
        assert!(host.exhausted());
    }

    #[test]
    fn evaluator_installs_each_trusted_expressions_versions() {
        let check = |header: &str| {
            let p = program(&format!(
                "language: velme/{header}\ngoal Check() -> Boolean:\n    plan: \"Return true.\"\n"
            ));
            let goal = &p.goals[0];
            let scope = velme_ir::CheckScope::new(&p, goal).expect("scope");
            let node = velme_ir::from_json_str(
                r#"{"kind":"literal","type":{"t":"Boolean"},"value":true}"#,
                velme_ir::ReservedKeys::for_language(p.version()),
            )
            .expect("node");
            scope.validate(node, &goal.output).expect("check")
        };
        let old = check("0.5");
        let api = check("0.6");
        assert_ne!(old.versions(), api.versions());
        let mut evaluator = Evaluator::new(Limits::SYSTEM);
        assert_eq!(evaluator.versions, None);
        for expr in [&api, &old, &api] {
            assert_eq!(evaluator.eval(expr.trusted()).expect("value"), Value::Boolean(true));
            assert_eq!(evaluator.versions, Some(expr.versions()));
        }
    }

    /// Whatever a failed evaluation brought into scope leaves with it, and what was bound before stays: the `let`
    /// fails with `a` bound, the `map` inside its lambda with `x` bound and its scratch frame pushed, and the local
    /// function three frames deep (P4e architect review (b)).
    #[test]
    fn an_evaluator_is_reusable_after_a_failure() {
        let program =
            program("language: velme/0.3\n\ngoal Compute(n: Number) -> Number:\n    plan: \"Something of n.\"\n");
        let number = |n: &str| format!(r#"{{"kind": "literal", "type": {{"t": "Number"}}, "value": {n}}}"#);
        let div = |left: &str| {
            format!(
                r#"{{"kind": "binary", "op": "div", "left": {left}, "right": {}}}"#,
                number("0")
            )
        };
        let failing_let = format!(
            r#"{{"kind": "let", "bind": [["a", {}], ["b", {}]], "body": {{"kind": "local", "name": "a"}}}}"#,
            number("1"),
            div(&number("1"))
        );
        let failing_map = format!(
            r#"{{"kind": "builtin", "name": "sum", "args": [{{"kind": "map",
                "list": {{"kind": "builtin", "name": "range", "args": [{}]}},
                "fn": {{"param": "x", "body": {}}}}}]}}"#,
            number("2"),
            div(r#"{"kind": "local", "name": "x"}"#)
        );
        // `f(k) = f(k - 1)` until it divides by zero at `k = 0`, three frames down and inside a `map`.
        let failing_apply = format!(
            r#"{{"kind": "letfn", "fns": [{{"name": "f", "params": [["k", {{"t": "Number"}}]], "output": {{"t": "Number"}},
                "body": {{"kind": "if", "cond": {{"kind": "binary", "op": "eq", "left": {{"kind": "local", "name": "k"}}, "right": {zero}}},
                          "then": {}, "else": {{"kind": "builtin", "name": "sum", "args": [{{"kind": "map",
                              "list": {{"kind": "builtin", "name": "range", "args": [{one}]}},
                              "fn": {{"param": "x", "body": {{"kind": "apply", "fn": "f", "args": [{{"kind": "binary",
                                  "op": "sub", "left": {{"kind": "local", "name": "k"}}, "right": {one}}}]}}}}}}]}}}}}}],
                "body": {{"kind": "apply", "fn": "f", "args": [{three}]}}}}"#,
            div(&number("1")),
            zero = number("0"),
            one = number("1"),
            three = number("3"),
        );
        let irs: Vec<_> = [failing_let, failing_map, failing_apply]
            .iter()
            .map(|body| {
                let doc = format!(
                    r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "Compute",
                        "types": {{}}, "domains": {{}}, "inputs": [["n", {{"t": "Number"}}]], "output": {{"t": "Number"}}, "body": {body}}}"#
                );
                valid_ir(&program, &doc)
            })
            .collect();
        let mut evaluator = Evaluator::new(Limits::SYSTEM);
        evaluator.bind_local("before", Value::Boolean(true));
        for ir in &irs {
            assert!(evaluator.eval(ir.body()).is_err());
            assert_eq!(evaluator.locals, [("before", Value::Boolean(true))]);
            // The failed `map` popped its scratch frame (R-RUN-39), and no frame of recursion is left open.
            assert_eq!(evaluator.scratch.open(), 0);
            assert_eq!(evaluator.depth, 0);
        }
    }
}
