//! The CheckRunner (`runtime/30` §2, D-80): check items and examples evaluated on the reference interpreter, whichever
//! executor ran the goal, and the `VL0501`/`VL0502` reports of `language/13` §5.

use std::collections::HashMap;

use velme_builtins::Value;
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_interp::{Error, Evaluator, Failure, Interrupt, Limits, NoProbe, Probe, Spent};
use velme_ir::{CheckScope, Node, TrustedExpr, display_value};
use velme_sema::hir::{BinaryOp, Expr, ExprKind, Goal, GoalId, Program, Quantifier};

use crate::lower::{Lowered, lower_check, lower_example, result_local};
use crate::weak::{Strength, WeakCheck};

/// One goal invocation, as its checks observe it (R-CHK-02, R-CHK-05).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    /// One value per parameter.
    pub inputs: Vec<Value>,
    /// One value per name the `call` block makes, in [`Goal::names`] order (a conditional block's name is `nothing`
    /// when no arm ran); a wired goal's last one is its `result`.
    pub bindings: Vec<Value>,
    /// The goal's output.
    pub result: Value,
    /// The fuel the invocation has spent; its checks spend from what is left of its budget (R-CHK-08).
    pub fuel: u64,
    /// The bytes the invocation has allocated, which its checks spend from too (R-CHK-08).
    pub memory: u64,
}

/// What evaluating a goal's checks on one invocation found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// One report per check item, in source order (R-CHK-05).
    pub items: Vec<ItemReport>,
    /// The fuel the checks spent.
    pub fuel: u64,
    /// The bytes the checks allocated (`runtime/30` §7.1).
    pub memory: u64,
}

impl Checked {
    /// The `VL0501` of each failed item, in source order; the goal's failure cites the first (R-CHK-09).
    pub fn failures(&self) -> Vec<Diagnostic> {
        self.items.iter().filter_map(|item| item.failure.clone()).collect()
    }
}

/// Why the checks stopped before the last item (R-CHK-08), and the items that had finished by then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    /// The stopping failure.
    pub diagnostic: Diagnostic,
    /// The items evaluated before it, in source order.
    pub finished: Vec<ItemReport>,
}

/// How one check item went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemReport {
    /// The item, as written.
    pub span: Span,
    /// For a failed item, its paths and helper calls with their values, and the operands it never evaluated
    /// (R-CHK-10); empty for an item that holds.
    pub parts: Vec<Part>,
    /// Its `VL0501` if it failed.
    pub failure: Option<Diagnostic>,
}

/// A piece of a check item and what it evaluated to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// Where it is.
    pub span: Span,
    /// Its source text.
    pub text: String,
    /// Its whole value, or `None` if it was not evaluated (R-CHK-06).
    pub value: Option<Value>,
}

/// An example of a goal (`language/12` R-GOAL-21), ready to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExampleCase {
    /// The inputs, one per parameter.
    pub args: Vec<Value>,
    /// The output it expects.
    pub expected: Value,
    /// The example, as written.
    pub span: Span,
    /// The call as written: `Double(2)`.
    pub given: String,
    /// The answers visible throughout this example's invocation tree.
    pub stubs: Vec<velme_builtins::effect::EffectStub>,
}

/// A goal's checks and examples, lowered once (R-CHK-11), to evaluate on any number of its invocations.
#[derive(Debug)]
pub struct GoalChecks<'p> {
    source: &'p str,
    goal: &'p Goal,
    checks: Vec<Lowered>,
    examples: Vec<ExampleCase>,
    interrupt: Option<Interrupt>,
}

impl<'p> GoalChecks<'p> {
    /// The same checks, stopped from outside by `interrupt` — the run's wall-clock watchdog (`runtime/30` D-10) —
    /// wherever they are evaluated.
    pub fn watched(mut self, interrupt: Option<Interrupt>) -> Self {
        self.watch(interrupt);
        self
    }

    /// [`GoalChecks::watched`] in place, for a caller that starts a new run's watchdog for each of many invocations.
    pub fn watch(&mut self, interrupt: Option<Interrupt>) {
        self.interrupt = interrupt;
    }

    /// The checks and examples of `goal`, from the checked `program` whose source is `source`.
    pub fn new(program: &'p Program, goal: GoalId, source: &'p str) -> Result<Self, Diagnostic> {
        let goal = program.goals.get(goal.0).ok_or_else(Diagnostic::internal_error)?;
        let scope = CheckScope::new(program, goal)?;
        let checks = goal
            .checks
            .iter()
            .map(|check| lower_check(program, goal, &scope, check))
            .collect::<Result<Vec<_>, _>>()?;
        let mut examples = Vec::with_capacity(goal.examples.len());
        for example in &goal.examples {
            let (args, expected) = lower_example(program, goal, &scope, example)?;
            let text = text(source, example.span);
            // The call is what comes before the `==`.
            let given = text
                .get(..example.expected.span.start.saturating_sub(example.span.start))
                .unwrap_or(text)
                .trim_end()
                .trim_end_matches("==")
                .trim_end();
            examples.push(ExampleCase {
                args: args.iter().map(|arg| literal(&arg.node)).collect::<Result<_, _>>()?,
                expected: literal(&expected.node)?,
                span: example.span,
                given: given.to_owned(),
                stubs: example
                    .given
                    .iter()
                    .map(|stub| {
                        let lower = |expr: &velme_sema::hir::Expr| {
                            let lowered = crate::lower::lower_literal(
                                program,
                                goal,
                                crate::lower::LiteralScope::Shared(&scope),
                                expr,
                                &expr.ty,
                            )?;
                            literal(&lowered.node)
                        };
                        Ok(velme_builtins::effect::EffectStub {
                            op: stub.op.clone(),
                            args: stub.args.iter().map(lower).collect::<Result<_, Diagnostic>>()?,
                            result: lower(&stub.result)?,
                        })
                    })
                    .collect::<Result<_, Diagnostic>>()?,
            });
        }
        Ok(GoalChecks {
            source,
            goal,
            checks,
            examples,
            interrupt: None,
        })
    }

    /// The goal's examples, in source order; they run before generated inputs (`language/12` R-GOAL-22).
    pub fn examples(&self) -> &[ExampleCase] {
        &self.examples
    }

    /// Validates examples against the checks, using call values supplied in `Goal::names` order (R-CHK-17).
    /// Watched preflight also stops on a watchdog or an internal evaluator failure (R-SYNTH-86).
    pub fn example_contradictions(
        &self,
        mut call_values: impl FnMut(&ExampleCase) -> Vec<Option<Value>>,
    ) -> Vec<Diagnostic> {
        // A composite with no binding references is outside R-CHK-17.
        if !self.goal.bindings.is_empty() && !reads_binding(&self.goal.checks) {
            return Vec::new();
        }

        let mut diagnostics = Vec::new();
        let mut seen: HashMap<&[Value], Vec<&ExampleCase>> = HashMap::new();
        for example in &self.examples {
            let contradiction = || {
                Diagnostic::new(
                    Code::ExampleContradictsCheck,
                    example.span,
                    format!(
                        "This example contradicts a check or another example for `{}`.",
                        self.goal.name
                    ),
                )
            };
            let cases = seen.entry(&example.args).or_default();
            match cases.iter().find(|case| case.stubs == example.stubs) {
                Some(first) if first.expected != example.expected => diagnostics
                    .push(contradiction().with_label(first.span, "These inputs have a different answer here.")),
                Some(_) => (),
                None => cases.push(example),
            }
            let bindings = call_values(example);
            let mut evaluator = self.evaluator(&example.args, Some(&example.expected), Spent::default());
            self.bind_calls(&mut evaluator, bindings.iter().map(Option::as_ref));
            // Unavailable calls are left unbound. The evaluator only errors if the check actually reads one.
            for (check, lowered) in self.goal.checks.iter().zip(&self.checks) {
                let start = evaluator.spent();
                match check_outcome(evaluator.eval(lowered.node.trusted())) {
                    CheckOutcome::Failed(cause) => {
                        let label = cause.map_or_else(
                            || "This check is false for the example.".to_owned(),
                            |cause| {
                                format!(
                                    "This check failed for the example: {}",
                                    cause_text(&cause, &str::to_owned)
                                )
                            },
                        );
                        diagnostics.push(contradiction().with_label(check.span, label));
                    }
                    CheckOutcome::Error(failure) if failure.error == Error::UnboundLocal => {
                        evaluator = evaluator.with_spent(start);
                    }
                    CheckOutcome::Error(failure)
                        if self.interrupt.is_some()
                            && matches!(failure.code(), Code::InternalError | Code::Timeout) =>
                    {
                        return vec![failure.diagnostic(&self.goal.name, check.span)];
                    }
                    CheckOutcome::Error(failure) if matches!(failure.error, Error::OutOfFuel { .. }) => {
                        diagnostics.push(failure.diagnostic(&self.goal.name, check.span));
                        break;
                    }
                    CheckOutcome::Invalid if self.interrupt.is_some() => {
                        return vec![Diagnostic::internal_error()];
                    }
                    CheckOutcome::Passed | CheckOutcome::Error(_) | CheckOutcome::Invalid => (),
                }
            }
        }
        diagnostics
    }

    /// `VL0502` if `invocation`, the goal run on `example`'s inputs, gave something other than it expects. Its checks
    /// are still to be run on the invocation (R-GOAL-22).
    pub fn judge_example(&self, example: &ExampleCase, invocation: &Invocation) -> Option<Diagnostic> {
        (invocation.result != example.expected).then(|| {
            Diagnostic::new(
                Code::ExampleFailed,
                example.span,
                format!(
                    "For {}, `{}` gave {} but the example expects {}.",
                    example.given,
                    self.goal.name,
                    display_value(&invocation.result),
                    display_value(&example.expected)
                ),
            )
        })
    }

    /// Evaluates every check item on `invocation`, in source order (R-CHK-05). An item that is false, or whose
    /// evaluation fails with `VL0602`, fails with `VL0501` (R-CHK-07). A budget failure — running out of fuel, or
    /// `VL0606` for a list past its limit — stops the checks with that failure instead (R-CHK-08); `VL0607` reports a
    /// bug.
    pub fn run(&self, invocation: &Invocation) -> Result<Checked, Diagnostic> {
        self.run_measured(invocation).0.map_err(|stopped| stopped.diagnostic)
    }

    /// [`GoalChecks::run`], and what the checks spent whether they finished or not: the invocation's budget covers
    /// them too (R-CHK-08), so a trace's figures include it. A run that stops keeps the items it finished first.
    pub fn run_measured(&self, invocation: &Invocation) -> (Result<Checked, Stopped>, Spent) {
        self.run_measured_with(invocation, &display_value, &str::to_owned)
    }

    /// Format diagnostic data at the point it is rendered, without changing any check inputs or outcomes.
    pub fn run_measured_with(
        &self,
        invocation: &Invocation,
        show: &dyn Fn(&Value) -> String,
        show_text: &dyn Fn(&str) -> String,
    ) -> (Result<Checked, Stopped>, Spent) {
        self.run_probed(invocation, show, show_text, &mut NoProbe)
    }

    /// What [`GoalChecks::run_watching`] tells which parts of these checks tested nothing with (R-CHK-18).
    pub fn strength(&self) -> Strength {
        Strength::new(&self.goal.checks, &self.checks)
    }

    /// [`GoalChecks::run_measured`], showing `strength` which parts the invocation tests. Its outcome and what it spends
    /// are the same.
    pub fn run_watching(&self, invocation: &Invocation, strength: &mut Strength) -> (Result<Checked, Stopped>, Spent) {
        self.run_probed(invocation, &display_value, &str::to_owned, strength)
    }

    /// What `strength` found weak after `cases` completed cases, every check holding on each (R-CHK-18, R-CLI-41); `None`
    /// if there are checks and no case completed.
    pub fn weak(&self, strength: &Strength, cases: u64) -> Option<Vec<WeakCheck>> {
        strength.weak(self.goal, cases)
    }

    fn run_probed<P: Probe>(
        &self,
        invocation: &Invocation,
        show: &dyn Fn(&Value) -> String,
        show_text: &dyn Fn(&str) -> String,
        probe: &mut P,
    ) -> (Result<Checked, Stopped>, Spent) {
        let mut evaluator = match self.scope(invocation) {
            Ok(evaluator) => evaluator,
            Err(diagnostic) => {
                let spent = Spent {
                    fuel: invocation.fuel,
                    memory: invocation.memory,
                };
                let stopped = Stopped {
                    diagnostic,
                    finished: Vec::new(),
                };
                return (Err(stopped), spent);
            }
        };
        let mut items = Vec::with_capacity(self.checks.len());
        let outcome = self.run_in(&mut evaluator, invocation, &mut items, show, show_text, probe);
        let spent = evaluator.spent();
        let checked = match outcome {
            Ok(()) => Ok(Checked {
                items,
                fuel: spent.fuel.saturating_sub(invocation.fuel),
                memory: spent.memory.saturating_sub(invocation.memory),
            }),
            Err(diagnostic) => Err(Stopped {
                diagnostic,
                finished: items,
            }),
        };
        (checked, spent)
    }

    fn run_in<'s, P: Probe>(
        &'s self,
        evaluator: &mut Evaluator<'s>,
        invocation: &Invocation,
        items: &mut Vec<ItemReport>,
        show: &dyn Fn(&Value) -> String,
        show_text: &dyn Fn(&str) -> String,
        probe: &mut P,
    ) -> Result<(), Diagnostic> {
        for (check, lowered) in self.goal.checks.iter().zip(&self.checks) {
            let start = evaluator.spent();
            let cause = match check_outcome(evaluator.eval_probed(lowered.node.trusted(), probe)) {
                CheckOutcome::Passed => {
                    items.push(ItemReport {
                        span: check.span,
                        parts: Vec::new(),
                        failure: None,
                    });
                    continue;
                }
                CheckOutcome::Failed(cause) => cause,
                CheckOutcome::Error(failure) => {
                    if matches!(
                        failure.error,
                        Error::Builtin(
                            velme_builtins::Error::Internal
                                | velme_builtins::Error::OutOfFuel
                                | velme_builtins::Error::OutOfMemory,
                        )
                    ) {
                        return Err(Diagnostic::internal_error());
                    }
                    return Err(failure.diagnostic(&self.goal.name, check.span));
                }
                CheckOutcome::Invalid => return Err(Diagnostic::internal_error()),
            };
            // Only a failed item is probed: again, from the same fuel and memory, so it goes exactly as before.
            let report = self.probe(lowered, invocation, start, check.span)?;
            items.push(ItemReport {
                span: check.span,
                parts: report.parts(check),
                failure: Some(report.failure(
                    self.goal,
                    check,
                    cause.as_ref(),
                    (&invocation.inputs, invocation.bindings.iter().map(Some)),
                    show,
                    show_text,
                )),
            });
        }
        Ok(())
    }

    /// Runs checks whose execution needs only the available result and call bindings.
    pub fn after_omission(
        &self,
        inputs: &[Value],
        bindings: &[Option<Value>],
        result: Option<&Value>,
        spent: Spent,
    ) -> (Option<Diagnostic>, Spent) {
        let mut evaluator = self.evaluator(inputs, result, spent);
        self.bind_calls(&mut evaluator, bindings.iter().map(Option::as_ref));
        for (check, lowered) in self.goal.checks.iter().zip(&self.checks) {
            let start = evaluator.spent();
            let mut recorder = Recorder::default();
            let outcome = check_outcome(evaluator.eval_probed(lowered.node.trusted(), &mut recorder));
            let diagnostic = match outcome {
                CheckOutcome::Passed => continue,
                CheckOutcome::Error(failure) if failure.error == Error::UnboundLocal => {
                    evaluator = evaluator.with_spent(start);
                    continue;
                }
                CheckOutcome::Error(failure) => failure.diagnostic(&self.goal.name, check.span),
                CheckOutcome::Invalid => Diagnostic::internal_error(),
                CheckOutcome::Failed(cause) => {
                    let report = Report::new(self.source, lowered, recorder);
                    report.failure(
                        self.goal,
                        check,
                        cause.as_ref(),
                        (inputs, bindings.iter().map(Option::as_ref)),
                        &display_value,
                        &str::to_owned,
                    )
                }
            };
            return (Some(diagnostic), evaluator.spent());
        }
        (None, evaluator.spent())
    }

    /// The parts of check item `index` evaluated on `invocation` (R-CHK-10), whether it holds or not: which values it
    /// saw, and which operands it never evaluated (R-CHK-06).
    pub fn explain(&self, index: usize, invocation: &Invocation) -> Result<Vec<Part>, Diagnostic> {
        let (check, lowered) = self
            .goal
            .checks
            .get(index)
            .zip(self.checks.get(index))
            .ok_or_else(Diagnostic::internal_error)?;
        let start = Spent {
            fuel: invocation.fuel,
            memory: invocation.memory,
        };
        Ok(self.probe(lowered, invocation, start, check.span)?.parts(check))
    }

    /// `lowered` evaluated again with a [`Recorder`], starting from `start` spent. The outcome is already known, so
    /// only a watchdog firing during the probe matters: what the report would hold then depends on timing, so the run
    /// fails with `VL0603` instead of counting as reproducible.
    fn probe(
        &self,
        lowered: &Lowered,
        invocation: &Invocation,
        start: Spent,
        span: Span,
    ) -> Result<Report<'p>, Diagnostic> {
        let mut recorder = Recorder::default();
        let mut evaluator = self.scope(invocation)?.with_spent(start);
        if let Err(failure) = evaluator.eval_probed(lowered.node.trusted(), &mut recorder)
            && matches!(failure.error, Error::Interrupted)
        {
            return Err(failure.diagnostic(&self.goal.name, span));
        }
        Ok(Report::new(self.source, lowered, recorder))
    }

    /// An evaluator with the check scope bound — inputs, bindings and `result` (R-CHK-02) — that has spent what the
    /// invocation spent of the goal's budget (R-CHK-08).
    fn scope(&self, invocation: &Invocation) -> Result<Evaluator<'_>, Diagnostic> {
        let goal = self.goal;
        if invocation.inputs.len() != goal.params.len() || invocation.bindings.len() != goal.names().count() {
            return Err(Diagnostic::internal_error());
        }
        let spent = Spent {
            fuel: invocation.fuel,
            memory: invocation.memory,
        };
        let mut evaluator = self.evaluator(&invocation.inputs, Some(&invocation.result), spent);
        self.bind_calls(&mut evaluator, invocation.bindings.iter().map(Some));
        Ok(evaluator)
    }

    fn evaluator(&self, inputs: &[Value], result: Option<&Value>, spent: Spent) -> Evaluator<'_> {
        let mut evaluator = Evaluator::new(Limits {
            fuel: self.goal.budget.max_fuel,
            memory: self.goal.budget.max_memory,
        })
        .with_spent(spent)
        .with_interrupt(self.interrupt.clone());
        for (param, value) in self.goal.params.iter().zip(inputs) {
            evaluator.bind_input(&param.name, value.clone());
        }
        if let Some(result) = result {
            evaluator.bind_local(result_local(), result.clone());
        }
        evaluator
    }

    fn bind_calls<'s, 'v>(&'s self, evaluator: &mut Evaluator<'s>, bindings: impl Iterator<Item = Option<&'v Value>>) {
        // A wired goal's `result` binding is the output itself.
        for ((_, binding), value) in self.goal.names().zip(bindings) {
            if let Some(value) = value.filter(|_| binding.name != result_local()) {
                evaluator.bind_local(&binding.name, value.clone());
            }
        }
    }
}

fn reads_binding(checks: &[Expr]) -> bool {
    let mut pending: Vec<_> = checks.iter().collect();
    while let Some(expr) = pending.pop() {
        if matches!(expr.kind, ExprKind::Binding { .. }) {
            return true;
        }
        pending.extend(expr.children());
    }
    false
}

enum CheckOutcome {
    Passed,
    Failed(Option<Failure>),
    Error(Failure),
    Invalid,
}

fn check_outcome(result: Result<Value, Failure>) -> CheckOutcome {
    match result {
        Ok(Value::Boolean(true)) => CheckOutcome::Passed,
        Ok(Value::Boolean(false)) => CheckOutcome::Failed(None),
        Err(failure) if matches!(failure.error, Error::Builtin(velme_builtins::Error::Arithmetic { .. })) => {
            CheckOutcome::Failed(Some(failure))
        }
        Err(failure) => CheckOutcome::Error(failure),
        Ok(_) => CheckOutcome::Invalid,
    }
}

/// The value of an example's literal (R-GOAL-21), which costs next to no fuel.
fn literal(expr: &TrustedExpr) -> Result<Value, Diagnostic> {
    Evaluator::new(Limits::SYSTEM)
        .eval(expr.trusted())
        .map_err(|_| Diagnostic::internal_error())
}

/// What one item's evaluation computed, by node, as of the element each enclosing collection node visited last: each
/// node's value, each collection node's element, and the nodes that failed, innermost first.
#[derive(Default)]
struct Recorder {
    values: HashMap<*const Node, Value>,
    elements: HashMap<*const Node, (usize, Value)>,
    failed: Vec<*const Node>,
}

impl Probe for Recorder {
    fn value(&mut self, node: &Node, value: &Value) {
        self.values.insert(node, value.clone());
    }

    fn element(&mut self, node: &Node, index: usize, element: &Value) {
        // What an earlier element left under the lambda would pass for this element's.
        if let Some(body) = node.lambda_body() {
            for inner in body.preorder() {
                let inner = std::ptr::from_ref(inner);
                self.values.remove(&inner);
                self.elements.remove(&inner);
                self.failed.retain(|n| *n != inner);
            }
        }
        self.elements.insert(node, (index, element.clone()));
    }

    fn failed(&mut self, node: &Node, _: &Failure) {
        self.failed.push(node);
    }
}

/// What happened to one source expression.
enum Seen<'r> {
    Value(&'r Value),
    Failed,
    NotEvaluated,
}

/// The report of one probed check item.
struct Report<'r> {
    source: &'r str,
    recorder: Recorder,
    /// The node each span lowered to: the first in pre-order, which is the one a source expression lowers to when the
    /// lowering added nodes around it.
    nodes: HashMap<Span, *const Node>,
    /// The span of each node.
    spans: HashMap<*const Node, Span>,
}

impl<'r> Report<'r> {
    fn new(source: &'r str, lowered: &Lowered, recorder: Recorder) -> Self {
        let mut nodes = HashMap::new();
        let mut spans = HashMap::new();
        for (node, span) in lowered.node.node().preorder().into_iter().zip(&lowered.spans) {
            let node = std::ptr::from_ref(node);
            nodes.entry(*span).or_insert(node);
            spans.insert(node, *span);
        }
        Report {
            source,
            recorder,
            nodes,
            spans,
        }
    }

    fn node(&self, e: &Expr) -> Option<*const Node> {
        self.nodes.get(&e.span).copied()
    }

    fn seen(&self, e: &Expr) -> Seen<'_> {
        let Some(node) = self.node(e) else {
            return Seen::NotEvaluated;
        };
        if let Some(value) = self.recorder.values.get(&node) {
            Seen::Value(value)
        } else if self.recorder.failed.contains(&node) {
            Seen::Failed
        } else {
            Seen::NotEvaluated
        }
    }

    /// The paths and helper calls of `check` with their values, and the operands never evaluated (R-CHK-10), each
    /// once.
    fn parts(&self, check: &Expr) -> Vec<Part> {
        let mut parts = Vec::new();
        self.collect(check, &mut parts);
        let mut unique: Vec<Part> = Vec::with_capacity(parts.len());
        for part in parts {
            if !unique.iter().any(|p| p.text == part.text && p.value == part.value) {
                unique.push(part);
            }
        }
        unique
    }

    fn collect(&self, e: &Expr, parts: &mut Vec<Part>) {
        let part = |value: Option<Value>| Part {
            span: e.span,
            text: text(self.source, e.span).to_owned(),
            value,
        };
        let value = match self.seen(e) {
            Seen::Value(value) => value,
            Seen::Failed => {
                self.children(e, parts);
                return;
            }
            // A literal holds no surprise, evaluated or not.
            Seen::NotEvaluated if is_literal(e) => return,
            Seen::NotEvaluated => {
                parts.push(part(None));
                return;
            }
        };
        match &e.kind {
            ExprKind::Input { .. }
            | ExprKind::Binding { .. }
            | ExprKind::Result
            | ExprKind::Var { .. }
            | ExprKind::Field { .. }
            | ExprKind::Project { .. } => parts.push(part(Some(value.clone()))),
            ExprKind::Builtin { args, .. } => {
                parts.push(part(Some(value.clone())));
                for arg in args {
                    self.collect(arg, parts);
                }
            }
            ExprKind::Decode { text, .. } => {
                parts.push(part(Some(value.clone())));
                self.collect(text, parts);
            }
            // A body's values are those of the element that decided the answer; without one they'd be arbitrary.
            ExprKind::Quantified { collection, body, .. } => {
                self.collect(collection, parts);
                if self.decider(e).is_some() {
                    self.collect(body, parts);
                }
            }
            _ => self.children(e, parts),
        }
    }

    fn children(&self, e: &Expr, parts: &mut Vec<Part>) {
        for child in e.children() {
            self.collect(child, parts);
        }
    }

    /// The element that decided the quantifier `e`: the first counterexample of a false `every`, the first witness of a
    /// true `some` (R-CHK-06).
    fn decider(&self, e: &Expr) -> Option<&(usize, Value)> {
        let ExprKind::Quantified { quantifier, .. } = &e.kind else {
            return None;
        };
        let node = self.node(e)?;
        let decides = match quantifier {
            Quantifier::Every => Value::Boolean(false),
            Quantifier::Some => Value::Boolean(true),
        };
        (self.recorder.values.get(&node) == Some(&decides))
            .then(|| self.recorder.elements.get(&node))
            .flatten()
    }

    /// The quantifiers of `e` that decided their answer, outermost first; one inside a quantifier's body only if that
    /// one decided too, since otherwise its element is not the one that mattered.
    fn deciders<'e>(&self, e: &'e Expr, out: &mut Vec<&'e Expr>) {
        if let ExprKind::Quantified { collection, body, .. } = &e.kind {
            self.deciders(collection, out);
            if self.decider(e).is_some() {
                out.push(e);
                self.deciders(body, out);
            }
            return;
        }
        for child in e.children() {
            self.deciders(child, out);
        }
    }

    /// The quantifiers `e`'s failure happened inside, outermost first, each with the element it was visiting
    /// (R-BLT-07).
    fn failed_in<'s, 'e>(&'s self, e: &'e Expr, out: &mut Vec<(&'e Expr, &'s (usize, Value))>) {
        if !matches!(self.seen(e), Seen::Failed) {
            return;
        }
        if let ExprKind::Quantified { .. } = &e.kind
            && let Some(element) = self.node(e).and_then(|n| self.recorder.elements.get(&n))
        {
            out.push((e, element));
        }
        for child in e.children() {
            self.failed_in(child, out);
        }
    }

    /// The `VL0501` of `check`, which was false or failed with `cause`.
    fn failure<'v>(
        &self,
        goal: &Goal,
        check: &Expr,
        cause: Option<&Failure>,
        (inputs, bindings): (&[Value], impl Iterator<Item = Option<&'v Value>>),
        show: &dyn Fn(&Value) -> String,
        show_text: &dyn Fn(&str) -> String,
    ) -> Diagnostic {
        let prefix = format!("`{}` didn't pass its check: `", goal.name);
        let expression = text(self.source, check.span);
        let field = prefix.len()..prefix.len() + expression.len();
        let mut diag = Diagnostic::new(Code::CheckFailed, check.span, format!("{prefix}{expression}`."))
            .with_message_fields([field]);
        if let Some((op, received, expected)) = self.comparison(self.deciding(check), show) {
            diag = diag
                .with_note(format!("Expected: {op}{expected}"))
                .with_note(format!("Received: {received}"));
        }
        let mut deciders = Vec::new();
        self.deciders(check, &mut deciders);
        for q in deciders {
            let (
                Some((index, element)),
                ExprKind::Quantified {
                    quantifier,
                    collection,
                    body,
                    ..
                },
            ) = (self.decider(q), &q.kind)
            else {
                continue;
            };
            let verdict = match quantifier {
                Quantifier::Every => "fails",
                Quantifier::Some => "satisfies",
            };
            diag = diag.with_note(format!(
                "`{}[{index}]` = {} {verdict} `{}`",
                show_text(text(self.source, collection.span)),
                show(element),
                show_text(text(self.source, body.span))
            ));
        }
        let parts = self.parts(check);
        for part in &parts {
            diag = diag.with_note(match &part.value {
                Some(value) => format!("`{}` = {}", show_text(&part.text), show(value)),
                None => format!("`{}` was not evaluated", show_text(&part.text)),
            });
        }
        if let Some(cause) = cause {
            let at = self
                .recorder
                .failed
                .first()
                .and_then(|node| self.spans.get(node))
                .copied()
                .unwrap_or(check.span);
            diag = diag.with_note(format!(
                "could not evaluate `{}`: {} [{}]",
                show_text(text(self.source, at)),
                cause_text(cause, show_text),
                cause.code().as_str()
            ));
            let mut within = Vec::new();
            self.failed_in(check, &mut within);
            for (q, (index, element)) in within {
                if let ExprKind::Quantified { collection, .. } = &q.kind {
                    diag = diag.with_note(format!(
                        "this happened at `{}[{index}]` = {}",
                        show_text(text(self.source, collection.span)),
                        show(element)
                    ));
                }
            }
        }
        // What the item names is listed above with its value; only the rest of the invocation is added.
        let named = |name: &str| parts.iter().any(|part| part.text == name && part.value.is_some());
        for (param, value) in goal.params.iter().zip(inputs) {
            if !named(&param.name) {
                diag = diag.with_note(format!("input `{}` = {}", show_text(&param.name), show(value)));
            }
        }
        for ((_, binding), value) in goal.names().zip(bindings) {
            if let Some(value) = value.filter(|_| !named(&binding.name)) {
                diag = diag.with_note(format!("call `{}` = {}", show_text(&binding.name), show(value)));
            }
        }
        diag
    }

    /// The part of a false `check` that made it false: through `and`, the operand that was false.
    fn deciding<'e>(&self, check: &'e Expr) -> &'e Expr {
        if let ExprKind::Binary {
            op: BinaryOp::And,
            lhs,
            rhs,
        } = &check.kind
        {
            let side = match self.seen(lhs) {
                Seen::Value(Value::Boolean(false)) => lhs,
                _ => rhs,
            };
            return self.deciding(side);
        }
        check
    }

    /// For a comparison with both sides evaluated: how the expected side is written, the received (left) value and the
    /// expected (right) value.
    fn comparison(&self, e: &Expr, show: &dyn Fn(&Value) -> String) -> Option<(&'static str, String, String)> {
        let ExprKind::Binary { op, lhs, rhs } = &e.kind else {
            return None;
        };
        let op = match op {
            BinaryOp::Eq => "",
            BinaryOp::NotEq => "not ",
            BinaryOp::Lt => "< ",
            BinaryOp::LtEq => "<= ",
            BinaryOp::Gt => "> ",
            BinaryOp::GtEq => ">= ",
            _ => return None,
        };
        let (Seen::Value(received), Seen::Value(expected)) = (self.seen(lhs), self.seen(rhs)) else {
            return None;
        };
        Some((op, show(received), show(expected)))
    }
}

fn is_literal(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Number { .. }
            | ExprKind::Text { .. }
            | ExprKind::Date { .. }
            | ExprKind::Bool { .. }
            | ExprKind::Nothing
    )
}

/// The source text at `span`.
fn text(source: &str, span: Span) -> &str {
    source.get(span.start..span.end).unwrap_or("?")
}

/// Why an item could not be evaluated, in `reference/90`'s words (only `VL0602` fails an item, R-CHK-07).
fn cause_text(cause: &Failure, show: &dyn Fn(&str) -> String) -> String {
    match &cause.error {
        Error::Builtin(velme_builtins::Error::Arithmetic { op }) => {
            let operation = velme_diagnostics::render_fields(op.as_str(), op.operands(), show);
            format!("it tried to {operation}, which has no answer")
        }
        Error::Builtin(_)
        | Error::Internal(_)
        | Error::UnboundLocal
        | Error::EffectUnavailable { .. }
        | Error::PreviewImmediate
        | Error::SendOmission
        | Error::EffectNotGiven { .. }
        | Error::EffectFailed(_)
        | Error::EffectLimitExceeded { .. }
        | Error::EffectOutOfScope(_)
        | Error::RunStopped
        | Error::OutOfFuel { .. }
        | Error::OutOfMemory { .. }
        | Error::Interrupted
        | Error::TooDeep { .. }
        | Error::SendRefused { .. }
        | Error::SendWaitExceeded { .. }
        | Error::ScratchFull { .. } => "something went wrong inside Velme".to_owned(),
    }
}
