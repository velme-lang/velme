//! Phase 4, type-check (`compiler/20` §3): each goal's `call` block, `check` items and `examples` against the
//! signatures (`language/11` §8–9, `language/13` §2–3, `language/12` §3 and R-GOAL-21), and its kind (phase 6).

use std::collections::{BTreeMap, BTreeSet};

use velme_builtins::{Builtin, Date};
use velme_diagnostics::{Code, Diagnostic, Span, closest, did_you_mean};
use velme_syntax::ast::{self, BinaryOp, CallArg, ExprKind as Ast, LiteralKind, UnaryOp};
use velme_syntax::{BuiltinType, Keyword, LanguageVersion};

use crate::budget::budget;
use crate::domain::{self, not_a_member};
use crate::hir::{
    ArmLine, Binding, Constraints, DATE_FIELDS, DomainRule, DomainType, Example, Expr, ExprKind, ForEach, Gate,
    GateForm, Goal, GoalId, GoalKind, RecordType, Type, TypeId, Vars, assignable, compat, domain_mismatch, join,
    signature_output, signature_parameter,
};
use crate::resolve::{Declared, DomainSource, Rule, Scope};

fn literal_text(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Text { value } => Some(value),
        _ => None,
    }
}

fn text_args(args: &[Expr]) -> Vec<&str> {
    args.iter().filter_map(literal_text).collect()
}

fn validate_send_response(expr: &Expr) -> Result<(), &'static str> {
    use velme_builtins::send::{RESPONSE_FIXTURE_LIMITS, validate_response};

    let ExprKind::Record { fields, .. } = &expr.kind else {
        return Err(RESPONSE_FIXTURE_LIMITS);
    };
    let [
        Expr {
            kind: ExprKind::Number { text },
            ..
        },
        Expr {
            kind: ExprKind::List { items },
            ..
        },
        body,
    ] = fields.as_slice()
    else {
        return Err(RESPONSE_FIXTURE_LIMITS);
    };
    let status = velme_builtins::Number::parse(text)
        .and_then(velme_builtins::Number::to_i64)
        .ok_or(RESPONSE_FIXTURE_LIMITS)?;
    let headers = items.iter().map(|item| {
        let ExprKind::Record { fields, .. } = &item.kind else {
            return None;
        };
        let [name, value] = fields.as_slice() else {
            return None;
        };
        Some((literal_text(name)?, literal_text(value)?))
    });
    validate_response(status, literal_text(body).ok_or(RESPONSE_FIXTURE_LIMITS)?, headers)
}

/// Checks every domain declaration (`language/11` §7.1): its closed set, or its condition in R-CHK-13's scope with
/// the simple constraints split off (R-CHK-14). Every error is `VL0209` (R-TYP-29).
pub(crate) fn check_domains(
    types: &[RecordType],
    scope: &Scope<'_>,
    text: &str,
    diags: &mut Vec<Diagnostic>,
) -> Vec<DomainType> {
    // Closed sets first, so a condition comparing with one sees its members (R-TYP-32).
    let mut domains: Vec<DomainType> = scope
        .domains
        .iter()
        .map(|d| DomainType {
            name: d.name.name.clone(),
            base: d.base.clone(),
            rule: match d.rule {
                Rule::OneOf(literals) => DomainRule::OneOf {
                    members: domain::members(&d.name.name, &d.base, literals, d.span, diags),
                },
                Rule::Where(condition) => DomainRule::Where {
                    condition: poisoned(condition.span),
                },
            },
            constraints: Constraints::default(),
            span: d.span,
        })
        .collect();
    // First the simple constraints of every condition (R-CHK-14), so the second pass, which reports, sees all of them
    // when it checks a literal inside a condition (R-TYP-31), whichever domain is declared first.
    let mut extracted = Vec::new();
    {
        let file = File {
            types,
            domains: &domains,
            goals: &[],
            scope,
            text,
        };
        for (index, source) in scope.domains.iter().enumerate() {
            let Rule::Where(condition) = source.rule else { continue };
            if source.base == Type::Error {
                continue;
            }
            let (e, found) = typed_condition(&file, source, condition);
            if !found.iter().any(Diagnostic::is_error) {
                extracted.push((index, domain::extract(&source.name.name, &source.base, &e, diags)));
            }
        }
    }
    for (index, constraints) in extracted {
        if let Some(d) = domains.get_mut(index) {
            d.constraints = constraints;
        }
    }
    let mut checked = Vec::new();
    {
        let file = File {
            types,
            domains: &domains,
            goals: &[],
            scope,
            text,
        };
        for (index, source) in scope.domains.iter().enumerate() {
            let Rule::Where(condition) = source.rule else { continue };
            if source.base == Type::Error {
                continue;
            }
            let (e, found) = typed_condition(&file, source, condition);
            diags.extend(found);
            checked.push((index, e));
        }
        // Domains whose name is taken are checked too, then dropped (CC-ERR-04).
        for source in &scope.unnamed_domains {
            match source.rule {
                Rule::OneOf(literals) => {
                    drop(domain::members(
                        &source.name.name,
                        &source.base,
                        literals,
                        source.span,
                        diags,
                    ));
                }
                Rule::Where(condition) => diags.extend(typed_condition(&file, source, condition).1),
            }
        }
    }
    for (index, condition) in checked {
        if let Some(d) = domains.get_mut(index) {
            d.rule = DomainRule::Where { condition };
        }
    }
    domains
}

/// Domain `source`'s `condition` checked in R-CHK-13's scope, with every error reissued as `VL0209` (R-TYP-29). An
/// invalid base leaves `value` untyped.
fn typed_condition<'a>(
    file: &File<'_>,
    source: &DomainSource<'a>,
    condition: &'a ast::Expr,
) -> (Expr, Vec<Diagnostic>) {
    let goal = Goal::condition_holder(&source.name.name, Type::Error, source.span);
    let mut found = Vec::new();
    let e = {
        let mut body = Body::new(file, &goal, &mut found);
        body.value = Some(source.base.clone());
        body.check_item(condition)
    };
    let name = &source.name.name;
    let found = found
        .into_iter()
        .map(|d| if d.is_error() { reissued(name, d) } else { d })
        .collect();
    (e, found)
}

/// An error in domain `name`'s condition as `VL0209`, keeping its place, help and code (R-TYP-29, R-ERR-04).
pub fn reissued(name: &str, d: Diagnostic) -> Diagnostic {
    let reason = d.message.trim_end_matches('.');
    let mut chars = reason.chars();
    // A sentence's capital, not a standalone "I" ("I don't know …").
    let reason: String = match (chars.next(), chars.clone().next()) {
        (Some(first), Some(second)) if second.is_lowercase() => first.to_lowercase().chain(chars).collect(),
        _ => reason.to_owned(),
    };
    let mut out = Diagnostic::new(
        Code::InvalidDomain,
        d.span,
        format!("Domain `{name}` is invalid: its condition has a problem: {reason}."),
    )
    .with_note(format!("underlying error: {} {}", d.code.as_str(), d.code.name()));
    out.labels = d.labels;
    out.help = d.help;
    out
}

/// Checks every goal's body and budget and fills them in. Goals whose name is taken are checked too (CC-ERR-04).
pub(crate) fn check_bodies(
    types: &[RecordType],
    domains: &[DomainType],
    goals: &mut [Goal],
    scope: &Scope<'_>,
    text: &str,
    defaults: crate::hir::Budget,
    diags: &mut Vec<Diagnostic>,
) {
    let file = File {
        types,
        domains,
        goals,
        scope,
        text,
    };
    for (decl, goal) in &scope.unnamed_goals {
        drop(file.body(decl, goal, diags));
        budget(decl.budget.as_ref(), defaults, diags);
    }
    let bodies: Vec<_> = scope
        .goals
        .iter()
        .zip(goals.iter())
        .map(|(decl, goal)| {
            (
                file.body(decl, goal, diags),
                budget(decl.budget.as_ref(), defaults, diags),
            )
        })
        .collect();
    for (goal, (body, budget)) in goals.iter_mut().zip(bodies) {
        goal.kind = body.kind;
        goal.bindings = body.bindings;
        goal.gates = body.gates;
        goal.checks = body.checks;
        goal.examples = body.examples;
        goal.budget = budget;
    }
}

/// What checking a goal's body gives.
struct Checked {
    kind: GoalKind,
    bindings: Vec<Binding>,
    gates: Vec<Gate>,
    checks: Vec<Expr>,
    examples: Vec<Example>,
}

/// What every body sees.
struct File<'f> {
    types: &'f [RecordType],
    domains: &'f [DomainType],
    goals: &'f [Goal],
    scope: &'f Scope<'f>,
    text: &'f str,
}

impl File<'_> {
    fn body(&self, decl: &ast::GoalDecl, goal: &Goal, diags: &mut Vec<Diagnostic>) -> Checked {
        let mut body = Body::new(self, goal, diags);
        let items = decl.call.as_ref().map_or(&[][..], |c| &c.items);
        let (bindings, gates) = body.call_block(items);
        let is_result = |b: &ast::Binding| b.name.name == Keyword::Result.as_str();
        // `result` is the last binding, or is bound in the arms of a final block (R-GOAL-23).
        let kind = match items.last() {
            None => GoalKind::Leaf,
            Some(ast::CallItem::Binding(last)) if is_result(last) => GoalKind::Wired,
            Some(ast::CallItem::Gate(last)) if last.arms().flat_map(|a| &a.bindings).any(is_result) => GoalKind::Wired,
            Some(_) => GoalKind::Composite,
        };
        // R-GOAL-01: a wired goal's plan is only documentation.
        if kind != GoalKind::Wired && goal.plan.as_deref().is_none_or(|p| p.trim().is_empty()) {
            body.diags.push(
                Diagnostic::new(
                    Code::GoalHasNoBody,
                    decl.name.span,
                    format!("`{}` needs a `plan:` that says what it should do.", goal.name),
                )
                .with_help("tell Velme what this goal should do in `plan:`"),
            );
        }
        let checks = decl
            .check
            .iter()
            .flat_map(|c| &c.items)
            .map(|item| body.check_item(item))
            .collect();
        let examples = decl
            .examples
            .iter()
            .flat_map(|e| &e.items)
            .filter_map(|e| body.example(e))
            .collect();
        Checked {
            kind,
            bindings,
            gates,
            checks,
            examples,
        }
    }
}

/// Where a path starts (R-TYP-22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Root {
    Input(usize),
    Binding(usize),
    /// A `for` binding's item, in its arguments (R-GOAL-29).
    Item,
    Result,
    Var(usize),
    /// `value` in a domain condition (R-CHK-13).
    Value,
}

impl Root {
    fn kind(self) -> ExprKind {
        match self {
            Root::Input(index) => ExprKind::Input { index },
            Root::Binding(index) => ExprKind::Binding { index },
            Root::Item => ExprKind::Item,
            Root::Result => ExprKind::Result,
            Root::Var(depth) => ExprKind::Var { depth },
            Root::Value => ExprKind::Value,
        }
    }
}

/// A name followed by field accesses, the only thing narrowing applies to (R-TYP-22).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Path<'a> {
    root: Root,
    fields: Vec<&'a str>,
}

/// One goal's body being checked.
struct Body<'f, 'a> {
    file: &'f File<'f>,
    goal: &'f Goal,
    /// `call` names visible here, in block order: the earlier ones in the `call` block (in a conditional block's arm,
    /// the names before the block and the arm's earlier lines), all but `result` in checks (R-GOAL-09, R-CHK-02).
    bindings: Vec<Visible<'a>>,
    /// Quantifier variables in scope, outermost first.
    vars: Vec<(&'a str, Type)>,
    /// The item of the `for` binding whose arguments are being checked, with its type (R-GOAL-29).
    item: Option<(&'a str, Type)>,
    /// Paths known to be present here (`language/11` §9).
    narrowed: Vec<Path<'a>>,
    /// In a domain condition, the type of `value`; nothing of a goal is then in scope (R-CHK-13).
    value: Option<Type>,
    /// Whether a `when` condition is being checked, so a help names it rather than checks (R-GOAL-27).
    in_condition: bool,
    diags: &'f mut Vec<Diagnostic>,
}

/// A `call` name in scope.
#[derive(Clone)]
struct Visible<'a> {
    name: &'a str,
    /// Its type there (R-GOAL-12, R-GOAL-28).
    ty: Type,
    /// The [`ExprKind::Binding`] index it is read through.
    index: usize,
    /// The goal its line calls, for help naming it (R-TYP-31); `None` for a conditional block's name.
    callee: Option<GoalId>,
    /// Whether it is a name of a conditional block with no `otherwise` arm, empty when no arm runs (R-GOAL-28).
    open: bool,
}

/// The lines of a `call` block as they are checked.
struct Lines<'n, 'a> {
    /// Every line's name, in source order.
    names: &'n [&'a str],
    /// How many lines have been checked.
    at: usize,
    /// The bindings so far.
    out: Vec<Binding>,
}

/// Fills in the waves of a `call` block (`language/12` R-GOAL-14): a binding's wave is 1 + the latest wave among the
/// bindings it uses, inputs being wave 0; a conditional block's is 1 + the latest among everything it uses, its
/// conditions and every arm's arguments, and its lines get it, each with its sub-wave in its arm by the same rule.
fn waves(bindings: &mut [Binding], gates: &mut [Gate]) {
    let mut i = 0;
    while let Some(binding) = bindings.get(i) {
        let Some(arm) = binding.arm else {
            let wave = 1 + used(binding.exprs())
                .map(|j| wave_of(bindings, gates, j))
                .max()
                .unwrap_or(0);
            if let Some(b) = bindings.get_mut(i) {
                b.wave = wave;
            }
            i += 1;
            continue;
        };
        // The block's lines are contiguous, from `i`.
        let end = bindings
            .iter()
            .skip(i)
            .position(|b| b.arm.is_none_or(|a| a.gate != arm.gate))
            .map_or(bindings.len(), |n| i + n);
        let Some(gate) = gates.get(arm.gate) else { break };
        let lines = bindings.get(i..end).unwrap_or_default();
        let outside = gate
            .conds
            .iter()
            .flat_map(|c| used([c]))
            .chain(lines.iter().flat_map(|b| used(b.exprs())))
            .filter(|&j| bindings.get(j).is_none_or(|b| b.arm.is_none_or(|a| a.gate != arm.gate)));
        let wave = 1 + outside.map(|j| wave_of(bindings, gates, j)).max().unwrap_or(0);
        let mut steps: Vec<usize> = Vec::new();
        for (k, line) in lines.iter().enumerate() {
            let step = 1 + used(line.exprs())
                .filter_map(|j| j.checked_sub(i).filter(|&l| l < k))
                .map(|l| steps.get(l).copied().unwrap_or(0))
                .max()
                .unwrap_or(0);
            steps.push(step);
        }
        if let Some(g) = gates.get_mut(arm.gate) {
            g.wave = wave;
        }
        for (b, step) in bindings.get_mut(i..end).unwrap_or_default().iter_mut().zip(steps) {
            b.wave = wave;
            if let Some(a) = &mut b.arm {
                a.step = step;
            }
        }
        i = end;
    }
}

/// The wave of the name binding `index` makes, seen from after it: a conditional block's lines have the block's.
fn wave_of(bindings: &[Binding], gates: &[Gate], index: usize) -> usize {
    match bindings.get(index) {
        Some(Binding { arm: Some(arm), .. }) => gates.get(arm.gate).map_or(0, |g| g.wave),
        Some(b) => b.wave,
        None => 0,
    }
}

/// The [`ExprKind::Binding`] indices `exprs` read.
fn used<'e>(exprs: impl IntoIterator<Item = &'e Expr>) -> impl Iterator<Item = usize> + 'e {
    let mut stack: Vec<&Expr> = exprs.into_iter().collect();
    std::iter::from_fn(move || {
        while let Some(e) = stack.pop() {
            stack.extend(e.children());
            if let ExprKind::Binding { index } = e.kind {
                return Some(index);
            }
        }
        None
    })
}

/// A check expression or example literal, both of which can be list and record items.
trait Value {
    fn check<'a>(&'a self, body: &mut Body<'_, 'a>, expected: Option<&Type>) -> Expr;
}

impl Value for ast::Expr {
    fn check<'a>(&'a self, body: &mut Body<'_, 'a>, expected: Option<&Type>) -> Expr {
        body.expr(self, expected)
    }
}

impl Value for ast::Literal {
    fn check<'a>(&'a self, body: &mut Body<'_, 'a>, expected: Option<&Type>) -> Expr {
        body.literal(self, expected)
    }
}

/// A value whose error was already reported.
fn poisoned(span: Span) -> Expr {
    Expr {
        kind: ExprKind::Nothing,
        ty: Type::Error,
        span,
    }
}

impl<'f, 'a> Body<'f, 'a> {
    fn new(file: &'f File<'f>, goal: &'f Goal, diags: &'f mut Vec<Diagnostic>) -> Self {
        Body {
            file,
            goal,
            bindings: Vec::new(),
            vars: Vec::new(),
            item: None,
            narrowed: Vec::new(),
            value: None,
            in_condition: false,
            diags,
        }
    }

    /// The `call` block (`language/12` §3, §4.1): its bindings, a conditional block's lines included, and its
    /// conditional blocks. Each name becomes visible to the lines after it and to the checks (R-GOAL-12); a line whose
    /// callee isn't a goal is left out of the result, but its name stays visible so its uses aren't reported again.
    fn call_block(&mut self, items: &'a [ast::CallItem]) -> (Vec<Binding>, Vec<Gate>) {
        // Every line's name in source order: the ones from a line on can't be used on it yet (R-GOAL-09).
        let names: Vec<&'a str> = items
            .iter()
            .flat_map(|item| match item {
                ast::CallItem::Binding(b) => vec![b],
                ast::CallItem::Gate(g) => g.arms().flat_map(|a| &a.bindings).collect(),
            })
            .map(|b| b.name.name.as_str())
            .collect();
        let mut lines = Lines {
            names: &names,
            at: 0,
            out: Vec::new(),
        };
        let mut gates = Vec::new();
        for item in items {
            match item {
                ast::CallItem::Binding(line) => {
                    let (binding, visible) = self.line(line, &mut lines, None);
                    self.bindings.extend(visible);
                    lines.out.extend(binding);
                }
                ast::CallItem::Gate(block) => {
                    let gate = self.gate(block, gates.len(), &mut lines);
                    gates.push(gate);
                }
            }
        }
        let mut bindings = lines.out;
        waves(&mut bindings, &mut gates);
        (bindings, gates)
    }

    /// One binding line: its callee, its arguments and its type. Returns the binding, `None` if its callee isn't a
    /// goal, and the name it makes visible, `None` for `result`.
    fn line(
        &mut self,
        line: &'a ast::Binding,
        lines: &mut Lines<'_, 'a>,
        arm: Option<ArmLine>,
    ) -> (Option<Binding>, Option<Visible<'a>>) {
        let later = lines.names.get(lines.at..).unwrap_or_default();
        lines.at += 1;
        let name = line.name.name.as_str();
        if self.goal.params.iter().any(|p| p.name == name) || self.bindings.iter().any(|v| v.name == name) {
            self.diags.push(
                Diagnostic::new(
                    Code::DuplicateBinding,
                    line.name.span,
                    format!("`{name}` is already used in this goal."),
                )
                .with_help("give this call its own name"),
            );
        }
        let each = line.each.as_ref().map(|each| self.for_clause(each, lines.names, later));
        let callee = self.callee(&line.callee);
        let params = match callee.map(|(_, g)| g) {
            Some(g) if g.params.len() != line.args.len() => {
                self.diags
                    .push(arity(&g.name, g.params.len(), line.args.len(), line.span));
                None
            }
            Some(g) => Some(&g.params),
            None => None,
        };
        self.item = each.as_ref().map(|(item, _)| item.clone());
        let args = line
            .args
            .iter()
            .enumerate()
            .map(|(j, arg)| {
                let ty = params.and_then(|p| p.get(j)).map_or(Type::Error, |p| p.ty.clone());
                self.call_arg(arg, &ty, later)
            })
            .collect();
        self.item = None;
        let output = callee.map_or(Type::Error, |(_, g)| g.output.clone());
        // A `for` binding is the list of its calls' outputs, in list order (R-GOAL-30).
        let ty = match (&each, output) {
            (Some(_), Type::Error) => Type::Error,
            (Some(_), output) => Type::List(Box::new(output)),
            (None, output) => output,
        };
        let index = lines.out.len();
        let visible = if name == Keyword::Result.as_str() {
            if !assignable(&ty, &self.goal.output) {
                let callee = &line.callee.name;
                self.diags.push(
                    Diagnostic::new(
                        Code::TypeMismatch,
                        line.span,
                        format!(
                            "Expected {}, but got {}.",
                            self.type_name(&self.goal.output),
                            self.type_name(&ty)
                        ),
                    )
                    .with_help(format!(
                        "`result` is what `{}` gives back, so `{callee}` must give back {} too",
                        self.goal.name,
                        self.type_name(&self.goal.output)
                    )),
                );
            }
            None
        } else {
            Some(Visible {
                name,
                ty: ty.clone(),
                index,
                callee: callee.map(|(id, _)| id),
                open: false,
            })
        };
        let binding = callee.map(|(id, _)| Binding {
            name: name.to_owned(),
            callee: id,
            each: each.map(|((item, _), list)| ForEach {
                item: item.to_owned(),
                list,
            }),
            args,
            ty,
            wave: 0,
            arm,
            span: line.span,
        });
        (binding, visible)
    }

    /// `for item in list:` of a binding (`language/12` R-GOAL-29): the item, with its type, and the list, a path of
    /// type `List<T>` read as an argument is. `VL0306` for an item named like an input or any `call` name, and
    /// `VL0204` for a list that isn't one, whose help suggests `otherwise:` when the list is an open block's name.
    fn for_clause(&mut self, each: &'a ast::ForClause, names: &[&str], later: &[&str]) -> ((&'a str, Type), Expr) {
        let item = each.item.name.as_str();
        let taken = names.contains(&item)
            || self.goal.params.iter().any(|p| p.name == item)
            || self.bindings.iter().any(|v| v.name == item);
        if taken {
            self.diags.push(
                Diagnostic::new(
                    Code::DuplicateBinding,
                    each.item.span,
                    format!("`{item}` is already used in this goal."),
                )
                .with_help("give the item of this `for` line its own name"),
            );
        }
        let list = self.arg_path(&each.list, later);
        let element = match &list.ty {
            Type::List(element) => (**element).clone(),
            Type::Error => Type::Error,
            _ => {
                let mut diag = self.mismatch(&list, &["a list".to_owned()]);
                if let Some(open) = self.open_root(&list) {
                    diag = Diagnostic::new(Code::TypeMismatch, list.span, diag.message.clone()).with_help(format!(
                        "`{open}` is empty when no arm of its block runs — add `otherwise:` to that block so it \
                         always has a value"
                    ));
                } else if matches!(list.ty, Type::Optional(_)) {
                    let source = self.source(list.span);
                    diag = Diagnostic::new(Code::TypeMismatch, list.span, diag.message.clone()).with_help(format!(
                        "it might be empty — put this line in a `when {source} is not empty:` block"
                    ));
                }
                self.diags.push(diag);
                Type::Error
            }
        };
        ((item, element), list)
    }

    /// A `when` or `choose` block (`language/12` R-GOAL-27–28): its conditions in the scope before it, each arm's
    /// lines in that scope plus the arm's earlier lines, a `when` arm's arguments narrowed by its condition, and the
    /// names every arm binds (`VL0311`), visible after it with the join of their types.
    fn gate(&mut self, block: &'a ast::GateBlock, index: usize, lines: &mut Lines<'_, 'a>) -> Gate {
        let conds: Vec<Expr> = block
            .when
            .iter()
            .map(|arm| {
                self.in_condition = true;
                let e = self.expr(&arm.condition, None);
                self.in_condition = false;
                self.expect_boolean(&e, "a condition must be true or false, like `total > 100`");
                e
            })
            .collect();
        let before = self.bindings.len();
        // Each arm, with the names its lines make visible.
        let mut arms: Vec<(&'a ast::GateArm, Vec<Visible<'a>>)> = Vec::new();
        let conditions = block.when.iter().map(|w| Some(&w.condition)).chain([None]);
        for (arm_index, (arm, condition)) in block.arms().zip(conditions).enumerate() {
            let place = ArmLine {
                gate: index,
                arm: arm_index,
                step: 0,
            };
            let mut made = Vec::new();
            let mut run = |body: &mut Self| {
                for line in &arm.bindings {
                    let (binding, visible) = body.line(line, lines, Some(place));
                    lines.out.extend(binding);
                    if let Some(visible) = visible {
                        made.push(visible.clone());
                        body.bindings.push(visible);
                    }
                }
            };
            // A `when` arm's arguments are narrowed by its own condition only (R-GOAL-27).
            match condition {
                Some(condition) => self.narrowed(condition, true, run),
                None => run(self),
            }
            self.bindings.truncate(before);
            arms.push((arm, made));
        }
        let names = self.arm_names(block, &arms);
        let otherwise = block.otherwise.is_some();
        for (name, ty) in &names {
            let Some(first) = arms.first().and_then(|(_, made)| made.iter().find(|v| v.name == name)) else {
                continue;
            };
            self.bindings.push(Visible {
                name: first.name,
                ty: ty.clone(),
                index: first.index,
                callee: None,
                open: !otherwise,
            });
        }
        Gate {
            form: match block.form {
                ast::GateForm::When => GateForm::When,
                ast::GateForm::Choose => GateForm::Choose,
            },
            conds,
            otherwise,
            names,
            wave: 0,
            span: block.span,
        }
    }

    /// The names every arm of `block` binds, with the join of their arms' types, optional without an `otherwise` arm
    /// (R-GOAL-28): `VL0311` for a name an arm lacks, `VL0204` for types with no join. `result` is checked as a line.
    fn arm_names(
        &mut self,
        block: &'a ast::GateBlock,
        arms: &[(&'a ast::GateArm, Vec<Visible<'a>>)],
    ) -> Vec<(String, Type)> {
        let all: Vec<&'a str> = arms
            .iter()
            .flat_map(|(arm, _)| arm.bindings.iter().map(|b| b.name.name.as_str()))
            .fold(Vec::new(), |mut all, name| {
                if !all.contains(&name) {
                    all.push(name);
                }
                all
            });
        let mut names = Vec::new();
        for name in all {
            let mut joined: Option<Type> = None;
            // The arm the name's type was first seen in, for a type disagreement's help.
            let mut first = String::new();
            let mut complete = true;
            for (i, (arm, made)) in arms.iter().enumerate() {
                let which = match block.when.get(i) {
                    Some(w) => format!("when {}", self.source(w.condition.span)),
                    None => "otherwise".to_owned(),
                };
                if !arm.bindings.iter().any(|b| b.name.name == name) {
                    complete = false;
                    self.diags.push(
                        Diagnostic::new(
                            Code::BranchMismatch,
                            arm.span,
                            format!(
                                "Every choice in this block must make the same values — `{name}` is missing from the \
                                 `{which}` choice."
                            ),
                        )
                        .with_help(format!("bind `{name}` in this arm too, or in none of the block's arms")),
                    );
                    continue;
                }
                let Some(v) = made.iter().find(|v| v.name == name) else {
                    continue;
                };
                joined = match joined {
                    None => {
                        first.clone_from(&which);
                        Some(v.ty.clone())
                    }
                    Some(so_far) => match join(&so_far, &v.ty) {
                        Some(j) => Some(j),
                        None => {
                            let line = arm
                                .bindings
                                .iter()
                                .find(|b| b.name.name == name)
                                .map_or(arm.span, |b| b.span);
                            self.diags.push(
                                Diagnostic::new(
                                    Code::TypeMismatch,
                                    line,
                                    format!(
                                        "Expected {}, but got {}.",
                                        self.type_name(&so_far),
                                        self.type_name(&v.ty)
                                    ),
                                )
                                .with_help(format!(
                                    "`{name}` is {} in `{first}` and {} in `{which}`; every arm's `{name}` must be the \
                                     same kind of value",
                                    self.type_name(&so_far),
                                    self.type_name(&v.ty)
                                )),
                            );
                            Some(Type::Error)
                        }
                    },
                };
            }
            if !complete || name == Keyword::Result.as_str() {
                continue;
            }
            let Some(ty) = joined else { continue };
            let ty = match ty {
                ty @ (Type::Optional(_) | Type::Error) => ty,
                ty if block.otherwise.is_none() => Type::Optional(Box::new(ty)),
                ty => ty,
            };
            names.push((name.to_owned(), ty));
        }
        names
    }

    /// The goal a binding calls: `VL0301` for an unknown name, `VL0303` for a type or built-in (R-GOAL-05, R-GOAL-08).
    fn callee(&mut self, callee: &ast::Ident) -> Option<(GoalId, &'f Goal)> {
        let name = callee.name.as_str();
        let invalid = |message: String| Diagnostic::new(Code::InvalidCall, callee.span, message);
        let diag = match self.file.scope.names.get(name) {
            Some(&Declared::Goal(id)) => return self.file.goals.get(id.0).map(|g| (id, g)),
            Some(Declared::Type(_) | Declared::Domain(..)) => invalid(format!("`{name}` is a type, not a goal."))
                .with_help("a `call:` line runs a goal; its inputs can be values of this type"),
            None if self.file.scope.is_failed(name) => return None,
            None if Builtin::lookup(name, self.file.scope.features.api_json)
                .is_some_and(|b| b.available(self.file.scope.features.dates)) =>
            {
                invalid(format!("`{name}` is a built-in, not a goal."))
                    .with_help("a `call:` line runs a goal declared in this file")
            }
            None => {
                let goals = self.file.scope.names.iter().filter_map(|(n, d)| match d {
                    Declared::Goal(_) => Some(*n),
                    Declared::Type(_) | Declared::Domain(..) => None,
                });
                let diag = Diagnostic::new(
                    Code::UnknownGoal,
                    callee.span,
                    format!("I don't know a goal called `{name}`."),
                );
                let help =
                    did_you_mean(name, goals).unwrap_or_else(|| "declare it with `goal` in this file".to_owned());
                diag.with_help(help)
            }
        };
        self.diags.push(diag);
        None
    }

    /// A call argument assignable to `ty` (R-GOAL-07, R-GOAL-08). `later` holds the names of this line and the ones
    /// after it, which it can't use yet (R-GOAL-09).
    fn call_arg(&mut self, arg: &'a CallArg, ty: &Type, later: &[&str]) -> Expr {
        let e = match arg {
            CallArg::Literal(literal) => return self.assigned(literal, ty),
            CallArg::Path(path) => self.arg_path(path, later),
            CallArg::Expr(e) => {
                self.diags.push(
                    Diagnostic::new(
                        Code::InvalidCall,
                        e.span,
                        "A call's inputs can only be names, their fields, or plain values.",
                    )
                    .with_help("work this out in a goal of its own, and call that goal on an earlier line"),
                );
                return poisoned(e.span);
            }
        };
        if !assignable(&e.ty, ty) {
            let mut diag = self.mismatch(&e, &[self.type_name(ty)]);
            let domain = match ty {
                Type::Optional(inner) => &**inner,
                other => other,
            };
            if matches!(domain, Type::Domain(..)) && compat(&e.ty, ty) {
                // R-TYP-31: a base value isn't made a member implicitly; the goal producing it should say so.
                let wanted = self.type_name(domain);
                diag = match (&e.kind, path_is_root(arg)) {
                    (ExprKind::Binding { index }, true) => match self.callee_of(*index) {
                        Some(goal) => diag.with_help(format!("declare `{goal}`'s output as `{wanted}`")),
                        None => diag,
                    },
                    (ExprKind::Input { index }, true) => match self.goal.params.get(*index) {
                        Some(p) => diag.with_help(format!("declare the input `{}` as `{wanted}`", p.name)),
                        None => diag,
                    },
                    _ => diag,
                };
            } else if let Some(name) = self.open_root(&e) {
                // R-GOAL-28: a name of a block with no `otherwise` arm is empty when no arm runs.
                diag = diag.with_help(format!(
                    "`{name}` is empty when no arm of its block runs — add `otherwise:` to that block so it always \
                     has a value"
                ));
            } else if matches!(e.ty, Type::Optional(_)) {
                // A call block narrows only in a `when` arm, by its condition (`language/11` §9, R-GOAL-27).
                let wanted = self.type_name(&Type::Optional(Box::new(ty.clone())));
                diag = diag.with_help(format!(
                    "it might be empty, and a call can't check that first — make that input `{wanted}` to accept it"
                ));
            }
            self.diags.push(diag);
        }
        e
    }

    /// The goal the binding at `index` calls, for a name made by a plain line.
    fn callee_of(&self, index: usize) -> Option<&'f str> {
        let v = self.bindings.iter().find(|v| v.index == index)?;
        self.file.goals.get(v.callee?.0).map(|g| g.name.as_str())
    }

    /// The name `e` reads through, if it is a name of a block with no `otherwise` arm (R-GOAL-28).
    fn open_root(&self, e: &Expr) -> Option<&'a str> {
        let mut root = e;
        while let ExprKind::Field { base, .. } = &root.kind {
            root = base;
        }
        let ExprKind::Binding { index } = root.kind else {
            return None;
        };
        self.bindings
            .iter()
            .find(|v| v.index == index && v.open)
            .map(|v| v.name)
    }

    /// `name.field…`, starting at an input or an earlier binding; in a `when` arm, read through its condition's
    /// narrowing (R-GOAL-27).
    fn arg_path(&mut self, path: &'a ast::Path, later: &[&str]) -> Expr {
        let Some((first, fields)) = path.segments.split_first() else {
            return poisoned(path.span);
        };
        let name = first.name.as_str();
        let (root, ty) = if let Some((_, ty)) = self.item.as_ref().filter(|(item, _)| *item == name) {
            (Root::Item, ty.clone())
        } else if let Some((i, p)) = self.goal.params.iter().enumerate().find(|(_, p)| p.name == name) {
            (Root::Input(i), p.ty.clone())
        } else if let Some(v) = self.bindings.iter().find(|v| v.name == name) {
            (Root::Binding(v.index), v.ty.clone())
        } else if later.contains(&name) {
            self.diags.push(
                Diagnostic::new(
                    Code::BindingUsedBeforeDefinition,
                    first.span,
                    format!("`{name}` is used before it's made — move its line up."),
                )
                .with_help("a call can use only the names made on the lines above it"),
            );
            return poisoned(path.span);
        } else {
            let visible = self
                .goal
                .params
                .iter()
                .map(|p| p.name.as_str())
                .chain(self.bindings.iter().map(|v| v.name));
            let help = did_you_mean(name, visible)
                .unwrap_or_else(|| "a call can use the goal's inputs and the names of the calls above it".to_owned());
            self.diags.push(
                Diagnostic::new(
                    Code::UnknownName,
                    first.span,
                    format!("I don't know what `{name}` is here."),
                )
                .with_help(help),
            );
            return poisoned(path.span);
        };
        let mut at = Path {
            root,
            fields: Vec::new(),
        };
        let mut e = Expr {
            kind: root.kind(),
            ty: self.narrowed_at(&at, ty),
            span: first.span,
        };
        for field in fields {
            let span = e.span.to(field.span);
            let may_be_empty = match &e.ty {
                Type::Optional(_) => true,
                Type::List(element) => {
                    matches!(&**element, Type::Optional(inner) if matches!(inner.widened(), Type::Record(_)))
                }
                _ => false,
            };
            if may_be_empty {
                // Outside a `when` arm a call can't narrow, unlike a check (`language/11` §9, R-GOAL-27).
                let source = self.source(e.span);
                let ty = self.type_name(&e.ty);
                self.diags.push(
                    Diagnostic::new(
                        Code::NullableAccess,
                        e.span,
                        format!("`{source}` might be empty, so a call can't use its `{}`.", field.name),
                    )
                    .with_help(format!(
                        "a call can't check that first — pass `{source}` itself to an input of type `{ty}`"
                    )),
                );
                return poisoned(span);
            }
            let (kind, ty) = self.field_of(e, field);
            if matches!(kind, ExprKind::Builtin { .. }) {
                self.diags.push(
                    Diagnostic::new(
                        Code::InvalidCall,
                        field.span,
                        format!("`.{}` is a built-in, which a call's inputs can't use.", field.name),
                    )
                    .with_help("work this out in a goal of its own, and call that goal on an earlier line"),
                );
                return poisoned(span);
            }
            at.fields.push(&field.name);
            e = Expr {
                kind,
                ty: self.narrowed_at(&at, ty),
                span,
            };
        }
        e
    }

    /// `ty` of the path `at`, with `?` removed if the path is narrowed here.
    fn narrowed_at(&self, at: &Path<'a>, ty: Type) -> Type {
        match ty {
            Type::Optional(inner) if self.narrowed.contains(at) => *inner,
            ty => ty,
        }
    }

    /// R-CHK-01: a check item is `Boolean`.
    fn check_item(&mut self, item: &'a ast::Expr) -> Expr {
        let e = self.expr(item, None);
        let help = if self.value.is_some() {
            "a condition must be true or false, like `value > 0`"
        } else {
            "a check must be true or false, like `result > 0`"
        };
        self.expect_boolean(&e, help);
        e
    }

    /// R-GOAL-21: `Goal(literal, …) == literal`, calling the goal it belongs to.
    fn example(&mut self, example: &'a ast::Example) -> Option<Example> {
        let goal = self.goal;
        let args = if example.goal.name != goal.name {
            let other = &example.goal.name;
            let help = if matches!(self.file.scope.names.get(other.as_str()), Some(Declared::Goal(_))) {
                format!(
                    "write `{}(…) == …`; to use `{other}`, list it in `call:` and test it in a check",
                    goal.name
                )
            } else if closest(other, [goal.name.as_str()]).is_some() {
                format!("did you mean `{}`?", goal.name)
            } else {
                format!("write `{}(…) == …`", goal.name)
            };
            self.diags.push(
                Diagnostic::new(
                    Code::InvalidCall,
                    example.goal.span,
                    format!("An example can only call `{}`, the goal it belongs to.", goal.name),
                )
                .with_help(help),
            );
            None
        } else if example.args.len() != goal.params.len() {
            self.diags
                .push(arity(&goal.name, goal.params.len(), example.args.len(), example.span));
            None
        } else {
            Some(
                example
                    .args
                    .iter()
                    .zip(&goal.params)
                    .map(|(arg, param)| self.assigned(arg, &param.ty))
                    .collect(),
            )
        };
        let Some(args) = args else {
            for arg in example.args.iter().chain([&example.expected]) {
                self.literal(arg, Some(&Type::Error));
            }
            return None;
        };
        let expected = self.assigned(&example.expected, &goal.output);
        Some(Example {
            args,
            expected,
            given: self.given(&example.given),
            span: example.span,
        })
    }

    fn given(&mut self, stubs: &'a [ast::GivenStub]) -> Vec<crate::hir::GivenStub> {
        let mut out: Vec<crate::hir::GivenStub> = Vec::new();
        for stub in stubs {
            let name = &stub.op.name;
            let Some(op) =
                velme_builtins::effect_operations(self.file.scope.features.dates, self.file.scope.features.send)
                    .find(|op| op.name == name)
            else {
                let operations =
                    velme_builtins::effect_operations(self.file.scope.features.dates, self.file.scope.features.send)
                        .map(|op| op.name)
                        .collect::<Vec<_>>()
                        .join(", ");
                self.diags.push(Diagnostic::new(
                    Code::InvalidEffects,
                    stub.op.span,
                    format!("`{name}` isn't an effect operation. Operations are: {operations}."),
                ));
                continue;
            };
            if stub.args.len() != op.signature.params.len() {
                self.diags
                    .push(arity(name, op.signature.params.len(), stub.args.len(), stub.span));
                continue;
            }
            if !self.goal.effects.iter().any(|e| e == op.capability) {
                self.diags.push(Diagnostic::new(
                    Code::InvalidEffects,
                    stub.op.span,
                    format!(
                        "This example gives `{name}`, but `{}` doesn't use `{}`.",
                        self.goal.name, op.capability
                    ),
                ));
                continue;
            }
            let before = self.diags.len();
            let args: Vec<_> = stub
                .args
                .iter()
                .zip(op.signature.params)
                .map(|(arg, ty)| self.assigned(arg, &Vars::default().instantiate(ty).unwrap_or(Type::Error)))
                .collect();
            let ty = match op.signature.output {
                velme_builtins::Shape::Record(name) => self
                    .file
                    .types
                    .iter()
                    .position(|r| r.name == name)
                    .map(|i| Type::Record(TypeId(i)))
                    .unwrap_or(Type::Error),
                ref ty => Vars::default().instantiate(ty).unwrap_or(Type::Error),
            };
            let result = self.assigned(&stub.result, &ty);
            if self.diags.len() != before {
                continue;
            }
            if op.capability == velme_builtins::send::CAPABILITY {
                let args_text = text_args(&args);
                let invalid = velme_builtins::send::operands(name, &args_text)
                    .err()
                    .map(|(index, message)| (args.get(index).map_or(stub.span, |arg| arg.span), message));
                let invalid = invalid.or_else(|| {
                    let message = if name == velme_builtins::send::REQUEST {
                        validate_send_response(&result).err()
                    } else {
                        (!matches!(result.kind, ExprKind::Bool { value: true }))
                            .then_some("A staged send stub must answer true.")
                    };
                    message.map(|message| (result.span, message))
                });
                if let Some((span, message)) = invalid {
                    self.diags.push(Diagnostic::new(Code::TypeMismatch, span, message));
                    continue;
                }
            }
            if let Some(first) = out.iter().find(|s| {
                if s.op != *name {
                    return false;
                }
                let (first, args) = (text_args(&s.args), text_args(&args));
                if op.capability == velme_builtins::send::CAPABILITY {
                    first == args
                } else {
                    first.join("\0") == args.join("\0")
                }
            }) {
                let line = velme_diagnostics::render::LineIndex::new(self.file.text)
                    .locate(first.span)
                    .line;
                self.diags.push(Diagnostic::new(
                    Code::DuplicateDeclaration,
                    stub.span,
                    format!("`{name}` is already given on line {line}."),
                ));
                continue;
            }
            let now = velme_builtins::NOW_MS;
            let today = velme_builtins::TODAY;
            if let Some(previous) = out
                .iter()
                .find(|s| (name == now && s.op == today) || (name == today && s.op == now))
            {
                let (clock, date) = if name == now {
                    (&result, &previous.result)
                } else {
                    (&previous.result, &result)
                };
                if let (ExprKind::Number { text }, ExprKind::Date { date, .. }) = (&clock.kind, &date.kind)
                    && crate::number(text).and_then(Date::from_clock_ms) != Some(*date)
                {
                    self.diags.push(Diagnostic::new(
                        Code::TypeMismatch,
                        stub.span,
                        "`today()` and `now_ms()` must give the same UTC date.",
                    ));
                    continue;
                }
            }
            out.push(crate::hir::GivenStub {
                op: name.clone(),
                args,
                result,
                span: stub.span,
            });
        }
        out
    }

    /// `value` checked against `ty`, which it must be assignable to (R-TYP-20).
    fn assigned<V: Value>(&mut self, value: &'a V, ty: &Type) -> Expr {
        let e = value.check(self, Some(ty));
        if !self.fits(&e, ty) {
            let diag = self.mismatch(&e, &[self.type_name(ty)]);
            self.diags.push(diag);
        }
        e
    }

    /// Whether `e` may stand where `ty` is expected in a literal, record field or list item: D-163's `compat`, so a
    /// base value fills a domain position but a different domain doesn't (R-TYP-30). A source literal there is also
    /// checked against the domain's closed set and simple constraints, `VL0204` if it isn't a member (R-TYP-31).
    fn fits(&mut self, e: &Expr, ty: &Type) -> bool {
        if !compat(&e.ty, ty) {
            return false;
        }
        let domain = match ty {
            Type::Optional(inner) => &**inner,
            other => other,
        };
        if let Type::Domain(id, _) = domain
            && let Some(d) = self.file.domains.get(id.0)
            && let Some((value, reason)) = domain::literal_violation(d, e)
        {
            self.diags.push(not_a_member(e.span, &value, &d.name, &reason));
        }
        true
    }

    fn literal(&mut self, literal: &'a ast::Literal, expected: Option<&Type>) -> Expr {
        let (kind, ty) = match &literal.kind {
            LiteralKind::Number { text } => (ExprKind::Number { text: text.clone() }, Type::Number),
            LiteralKind::Text { value } => self.text_literal(value, expected, literal.span),
            LiteralKind::Bool { value } => (ExprKind::Bool { value: *value }, Type::Boolean),
            LiteralKind::Nothing => (ExprKind::Nothing, Type::Nothing),
            LiteralKind::List { items } => self.list(items, expected, literal.span),
            LiteralKind::Record { name, fields } => {
                let fields: Vec<_> = fields.iter().map(|f| (&f.name, &f.value)).collect();
                let declared = self.file.scope.names.get(name.name.as_str()).copied();
                match (declared, declared.and_then(Declared::record)) {
                    (_, Some(id)) => self.record(id, &fields, literal.span),
                    (Some(Declared::Domain(..)), None) => {
                        let diag = self.not_a_record(name);
                        self.diags.push(diag);
                        self.skip(fields.iter().map(|(_, v)| *v));
                        return poisoned(literal.span);
                    }
                    (Some(_), None) => {
                        self.diags.push(
                            Diagnostic::new(
                                Code::UnknownType,
                                name.span,
                                format!("`{}` is a goal, not a type.", name.name),
                            )
                            .with_help(
                                "an example's values are literals, like `3` or a record `Player(name: \"Ada\")`",
                            ),
                        );
                        self.skip(fields.iter().map(|(_, v)| *v));
                        return poisoned(literal.span);
                    }
                    (None, _) => {
                        if !self.file.scope.is_failed(&name.name) {
                            let diag = self.unknown_type(name);
                            self.diags.push(diag);
                        }
                        self.skip(fields.iter().map(|(_, v)| *v));
                        return poisoned(literal.span);
                    }
                }
            }
        };
        Expr {
            kind,
            ty,
            span: literal.span,
        }
    }

    fn expr(&mut self, e: &'a ast::Expr, expected: Option<&Type>) -> Expr {
        self.expr_narrowed(e, expected, true)
    }

    /// Read a source Text literal as a Date only when its position expects one (R-TYP-37).
    fn text_literal(&mut self, value: &str, expected: Option<&Type>, span: Span) -> (ExprKind, Type) {
        let expected = match expected {
            Some(Type::Optional(inner)) => Some(inner.as_ref()),
            other => other,
        };
        let ty = if expected == Some(&Type::Date) {
            match Date::parse(value) {
                Ok(date) => {
                    return (
                        ExprKind::Date {
                            value: value.to_owned(),
                            date,
                        },
                        Type::Date,
                    );
                }
                Err(error) => {
                    self.diags.push(Diagnostic::new(
                        Code::TypeMismatch,
                        span,
                        format!("`{}` isn't a valid Date: {error}", self.source(span)),
                    ));
                    Type::Error
                }
            }
        } else {
            Type::Text
        };
        (
            ExprKind::Text {
                value: value.to_owned(),
            },
            ty,
        )
    }

    /// `e`, narrowed only if `narrow`: `==`, `!=` and `is empty` see a path's declared type, so they can test it
    /// again.
    fn expr_narrowed(&mut self, e: &'a ast::Expr, expected: Option<&Type>, narrow: bool) -> Expr {
        let (kind, ty) = match &e.kind {
            Ast::Number { text } => (ExprKind::Number { text: text.clone() }, Type::Number),
            Ast::Text { value } => self.text_literal(value, expected, e.span),
            Ast::Bool { value } => (ExprKind::Bool { value: *value }, Type::Boolean),
            Ast::Nothing => (ExprKind::Nothing, Type::Nothing),
            Ast::Result if self.value.is_some() => {
                self.diags.push(
                    Diagnostic::new(
                        Code::UnknownName,
                        e.span,
                        "`result` doesn't exist in a domain condition.",
                    )
                    .with_help("a condition tests `value`, the value being checked"),
                );
                return poisoned(e.span);
            }
            Ast::Result => (ExprKind::Result, self.goal.output.clone()),
            Ast::Name { name } => match self.lookup(name) {
                Some((root, ty)) => (root.kind(), ty),
                None => {
                    self.unknown_name(name, e.span);
                    return poisoned(e.span);
                }
            },
            Ast::Call { callee, args } => self.call(callee, args, e.span),
            Ast::List { items } => self.list(items, expected, e.span),
            Ast::Field { base, field } => self.field(base, field),
            Ast::Unary { op, operand } => self.unary(*op, operand),
            Ast::Binary { op, lhs, rhs } => self.binary(*op, lhs, rhs),
            Ast::IsEmpty { operand, negated } => {
                let operand = self.expr_narrowed(operand, None, false);
                self.check_emptiable(&operand, *negated);
                (
                    ExprKind::IsEmpty {
                        operand: Box::new(operand),
                        negated: *negated,
                    },
                    Type::Boolean,
                )
            }
            Ast::IsWhole { operand, negated } => {
                let operand = self.expr(operand, None);
                self.check_whole(&operand, *negated);
                (
                    ExprKind::IsWhole {
                        operand: Box::new(operand),
                        negated: *negated,
                    },
                    Type::Boolean,
                )
            }
            Ast::If { condition, then } => {
                let condition_e = self.expr(condition, None);
                self.expect_boolean(&condition_e, "a condition must be true or false, like `score > 0`");
                let then = self.narrowed(condition, true, |b| b.expr(then, None));
                self.expect_boolean(&then, "what follows `then` must be true or false");
                (
                    ExprKind::If {
                        condition: Box::new(condition_e),
                        then: Box::new(then),
                    },
                    Type::Boolean,
                )
            }
            Ast::Quantified {
                quantifier,
                var,
                collection,
                body,
            } => self.quantified(*quantifier, var, collection, body),
        };
        let ty = if narrow { self.narrow(e, ty) } else { ty };
        Expr { kind, ty, span: e.span }
    }

    /// `ty` of the path `e`, with `?` removed if the path is narrowed here.
    fn narrow(&self, e: &'a ast::Expr, ty: Type) -> Type {
        match ty {
            Type::Optional(inner) if self.path(e).is_some_and(|p| self.narrowed.contains(&p)) => *inner,
            ty => ty,
        }
    }

    /// The value names in scope: quantifier variables (innermost first), inputs, then bindings (R-CHK-02).
    fn lookup(&self, name: &str) -> Option<(Root, Type)> {
        if let Some((depth, (_, ty))) = self.vars.iter().enumerate().rev().find(|(_, (n, _))| *n == name) {
            return Some((Root::Var(depth), ty.clone()));
        }
        if let Some(ty) = &self.value {
            return (name == "value").then(|| (Root::Value, ty.clone()));
        }
        if let Some((i, p)) = self.goal.params.iter().enumerate().find(|(_, p)| p.name == name) {
            return Some((Root::Input(i), p.ty.clone()));
        }
        let v = self.bindings.iter().find(|v| v.name == name)?;
        Some((Root::Binding(v.index), v.ty.clone()))
    }

    fn path(&self, e: &'a ast::Expr) -> Option<Path<'a>> {
        match &e.kind {
            Ast::Result => Some(Path {
                root: Root::Result,
                fields: Vec::new(),
            }),
            Ast::Name { name } => self.lookup(name).map(|(root, _)| Path {
                root,
                fields: Vec::new(),
            }),
            Ast::Field { base, field } => {
                let mut path = self.path(base)?;
                path.fields.push(&field.name);
                Some(path)
            }
            _ => None,
        }
    }

    /// The paths `condition` proves present when it evaluates to `when` (R-TYP-22, R-TYP-27).
    fn narrowings(&self, condition: &'a ast::Expr, when: bool, out: &mut Vec<Path<'a>>) {
        match &condition.kind {
            Ast::IsEmpty { operand, negated } if *negated == when => out.extend(self.path(operand)),
            Ast::Binary {
                op: op @ (BinaryOp::Eq | BinaryOp::NotEq),
                lhs,
                rhs,
            } if (*op == BinaryOp::NotEq) == when => match (&lhs.kind, &rhs.kind) {
                (_, Ast::Nothing) => out.extend(self.path(lhs)),
                (Ast::Nothing, _) => out.extend(self.path(rhs)),
                _ => {}
            },
            Ast::Binary {
                op: BinaryOp::And,
                lhs,
                rhs,
            } if when => {
                self.narrowings(lhs, true, out);
                self.narrowings(rhs, true, out);
            }
            Ast::Binary {
                op: BinaryOp::Or,
                lhs,
                rhs,
            } if !when => {
                self.narrowings(lhs, false, out);
                self.narrowings(rhs, false, out);
            }
            Ast::Unary {
                op: UnaryOp::Not,
                operand,
            } => self.narrowings(operand, !when, out),
            // `if a then b` is `not a or b`.
            Ast::If { condition, then } if !when => {
                self.narrowings(condition, true, out);
                self.narrowings(then, false, out);
            }
            _ => {}
        }
    }

    /// `f`, with the paths `condition` proves present when it is `when`.
    fn narrowed<R>(&mut self, condition: &'a ast::Expr, when: bool, f: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.narrowed.len();
        let mut paths = Vec::new();
        self.narrowings(condition, when, &mut paths);
        self.narrowed.extend(paths);
        let out = f(self);
        self.narrowed.truncate(before);
        out
    }

    /// `Name(args)`: a record literal, a built-in call, or a mistake (R-SYN-16, R-CHK-03).
    fn call(&mut self, callee: &'a ast::Ident, args: &'a [ast::Arg], span: Span) -> (ExprKind, Type) {
        let name = callee.name.as_str();
        let declared = self.file.scope.names.get(name).copied();
        // A check never calls a goal, so a built-in's name calls the built-in even if a goal has it; a type of that
        // name is a record literal only with named fields (R-BLT-12, D-64).
        let named = !args.is_empty() && args.iter().all(|a| a.name.is_some());
        let dates = self.file.scope.features.dates;
        if !(named && declared.and_then(Declared::record).is_some()) {
            let builtin = Builtin::lookup(name, self.file.scope.features.api_json).filter(|b| b.in_checks);
            if let Some(builtin) = builtin
                && builtin.signatures.iter().any(|s| s.in_checks && s.available(dates))
            {
                return self.builtin(builtin, args, span);
            }
        }
        match declared {
            Some(Declared::Domain(_, None)) => {
                let diag = self.not_a_record(callee);
                self.diags.push(diag);
                self.skip(args.iter().map(|a| &a.value));
                (ExprKind::Nothing, Type::Error)
            }
            // A record domain's constructor builds its underlying record, not a member (R-TYP-28).
            Some(Declared::Type(id) | Declared::Domain(_, Some(id))) => {
                let named: Option<Vec<_>> = args.iter().map(|a| a.name.as_ref().map(|n| (n, &a.value))).collect();
                if let Some(fields) = named {
                    return self.record(id, &fields, span);
                }
                self.diags.push(
                    Diagnostic::new(
                        Code::UnexpectedToken,
                        span,
                        format!("Each value in `{name}(…)` needs its field name."),
                    )
                    .with_help(self.field_names_help(id)),
                );
                self.skip(args.iter().map(|a| &a.value));
                (ExprKind::Nothing, Type::Record(id))
            }
            Some(Declared::Goal(_)) => {
                self.diags.push(
                    Diagnostic::new(
                        Code::InvalidCall,
                        callee.span,
                        format!("`{name}` can only be used after it's listed in `call:`."),
                    )
                    .with_help("a check looks at one run; list the call in `call:` and use its name here"),
                );
                self.skip(args.iter().map(|a| &a.value));
                (ExprKind::Nothing, Type::Error)
            }
            None => {
                match Builtin::lookup(name, self.file.scope.features.api_json).filter(|b| b.available(dates)) {
                    _ if self.file.scope.is_failed(name) => {
                        self.skip(args.iter().map(|a| &a.value));
                        (ExprKind::Nothing, Type::Error)
                    }
                    found => {
                        let mut diag = Diagnostic::new(
                            Code::UnknownName,
                            callee.span,
                            format!("I don't know what `{name}` is here."),
                        );
                        if let Some(op) = velme_builtins::effect_operations(dates, self.file.scope.features.send)
                            .find(|op| op.name == name)
                        {
                            let capability = op.capability;
                            diag = diag.with_help(if self.in_condition {
                            format!(
                                "`{name}` uses the `{capability}` effect, and conditions never use effects; call a \
                                 goal that declares `{capability}` on an earlier line and test its result"
                            )
                        } else if self.value.is_some() {
                            format!("`{name}` uses the `{capability}` effect, and a domain's condition never uses effects")
                        } else {
                            format!("`{name}` uses the `{capability}` effect, and checks never use effects")
                        });
                        } else if found.is_some() {
                            diag = diag.with_help(format!(
                                "`{name}` works only in generated code; in a check, use `every … in … has …` or \
                             `some … in … has …`"
                            ));
                        } else {
                            let candidates = velme_builtins::catalog(self.file.scope.features.api_json)
                                .filter(|b| b.signatures.iter().any(|s| s.in_checks && s.available(dates)))
                                .map(|b| b.name)
                                .chain(self.type_names());
                            if let Some(help) = did_you_mean(name, candidates) {
                                diag = diag.with_help(help);
                            }
                        }
                        self.diags.push(diag);
                        self.skip(args.iter().map(|a| &a.value));
                        (ExprKind::Nothing, Type::Error)
                    }
                }
            }
        }
    }

    /// `decode_json(text, T)` (R-BLT-15): `text` is a `Text`, and `T` is read as a type name, not an expression: a
    /// record, `Number`, `Text` or `Boolean`. The value is a `T?`.
    fn decode_json(&mut self, args: &'a [ast::Arg], span: Span) -> (ExprKind, Type) {
        let [text, target] = args else {
            self.diags.push(arity("decode_json", 2, args.len(), span));
            self.skip(args.iter().map(|a| &a.value));
            return (ExprKind::Nothing, Type::Error);
        };
        for named in args.iter().filter_map(|a| a.name.as_ref()) {
            self.diags.push(
                Diagnostic::new(
                    Code::UnexpectedToken,
                    named.span,
                    "`decode_json` takes its inputs without names.".to_owned(),
                )
                .with_help(format!("remove `{}:`", named.name)),
            );
        }
        let text = self.expr(&text.value, Some(&Type::Text));
        let text_ok = Vars::default().unify(&velme_builtins::Shape::Text, &text.ty);
        if !text_ok {
            let diag = self.mismatch(&text, &["Text".to_owned()]);
            self.diags.push(diag);
        }
        let found = self.decode_target(&target.value);
        let ty = match &found {
            Some(target) if text_ok => Type::Optional(Box::new(target.clone())),
            _ => Type::Error,
        };
        let kind = match found {
            Some(target) => ExprKind::Decode {
                text: Box::new(text),
                target,
            },
            None => ExprKind::Nothing,
        };
        (kind, ty)
    }

    /// The type `decode_json`'s second argument names (R-BLT-15), or `None` with the diagnostic pushed.
    fn decode_target(&mut self, e: &'a ast::Expr) -> Option<Type> {
        let Ast::Name { name } = &e.kind else {
            self.diags.push(
                Diagnostic::new(
                    Code::TypeMismatch,
                    e.span,
                    "`decode_json` needs a type name as its second input.".to_owned(),
                )
                .with_help("write a record's name, `Number`, `Text` or `Boolean`"),
            );
            return None;
        };
        match self.file.scope.builtin_type(name) {
            Some(BuiltinType::Number) => return Some(Type::Number),
            Some(BuiltinType::Text) => return Some(Type::Text),
            Some(BuiltinType::Boolean) => return Some(Type::Boolean),
            Some(BuiltinType::Date) => return Some(Type::Date),
            Some(BuiltinType::List | BuiltinType::Nothing) => {
                self.diags.push(
                    Diagnostic::new(
                        Code::TypeMismatch,
                        e.span,
                        format!("`decode_json` can't read into `{name}` here."),
                    )
                    .with_help("wrap a list in a record with one field, and decode that"),
                );
                return None;
            }
            None => {}
        }
        // A name whose declaration already failed has its diagnostic.
        if self.file.scope.is_failed(name) {
            return None;
        }
        match self.file.scope.names.get(name.as_str()).copied() {
            Some(Declared::Type(id)) => Some(Type::Record(id)),
            Some(Declared::Domain(..)) => {
                self.diags.push(
                    Diagnostic::new(
                        Code::TypeMismatch,
                        e.span,
                        format!("`decode_json` can't read into the domain `{name}`."),
                    )
                    .with_help("decode into its base type, then check the value is a member"),
                );
                None
            }
            _ => {
                let mut diag = Diagnostic::new(
                    Code::UnknownType,
                    e.span,
                    format!("I don't know a type called `{name}`."),
                );
                let records = self
                    .file
                    .scope
                    .names
                    .iter()
                    .filter(|(_, d)| matches!(d, Declared::Type(_)))
                    .map(|(n, _)| *n);
                if name == "Date" {
                    diag = diag.with_help(LanguageVersion::dates_help());
                } else if let Some(help) = did_you_mean(name, ["Number", "Text", "Boolean"].into_iter().chain(records))
                {
                    diag = diag.with_help(help);
                }
                self.diags.push(diag);
                None
            }
        }
    }

    /// A call to a built-in allowed in checks (`language/14` §2), matched against its signatures in order.
    fn builtin(&mut self, builtin: &'static Builtin, args: &'a [ast::Arg], span: Span) -> (ExprKind, Type) {
        if builtin.name == "decode_json" {
            return self.decode_json(args, span);
        }
        if let Some(named) = args.iter().find_map(|a| a.name.as_ref()) {
            self.diags.push(
                Diagnostic::new(
                    Code::UnexpectedToken,
                    named.span,
                    format!("`{}` takes its inputs without names.", builtin.name),
                )
                .with_help(format!("remove `{}:`", named.name)),
            );
        }
        let candidates: Vec<_> = builtin
            .signatures
            .iter()
            .filter(|s| s.in_checks && s.available(self.file.scope.features.dates) && s.params.len() == args.len())
            .collect();
        let Some(first) = candidates.first() else {
            let expected = builtin
                .signatures
                .iter()
                .find(|s| s.in_checks && s.available(self.file.scope.features.dates))
                .map_or(0, |s| s.params.len());
            self.diags.push(arity(builtin.name, expected, args.len(), span));
            self.skip(args.iter().map(|a| &a.value));
            return (ExprKind::Nothing, Type::Error);
        };
        // Arguments are checked once, in order; an earlier one fixes `T` for a later one, as in `contains(xs, [])`.
        let mut vars = Vars::default();
        let mut arg_types = Vec::with_capacity(args.len());
        let args: Vec<Expr> = args
            .iter()
            .zip(first.params)
            .map(|(arg, shape)| {
                let date_type =
                    |ty: &Type| *ty == Type::Date || matches!(ty, Type::Optional(inner) if **inner == Type::Date);
                // Reading Text as a Date cannot decide a contest between overloads.
                let expected = signature_parameter(candidates.iter().copied(), &arg_types)
                    .filter(date_type)
                    .or_else(|| vars.instantiate(shape).filter(|ty| !date_type(ty)));
                let e = self.expr(&arg.value, expected.as_ref());
                vars.unify(shape, &e.ty);
                arg_types.push(e.ty.clone());
                e
            })
            .collect();
        if let Some(mode) = args.get(1).filter(|_| builtin.name == "encode_json" && args.len() == 2)
            && mode.ty != Type::Error
            && !matches!(&mode.kind, ExprKind::Text { value } if value == "omit_nothing")
        {
            self.diags.push(Diagnostic::new(
                Code::TypeMismatch,
                mode.span,
                "`encode_json` needs the literal \"omit_nothing\".",
            ));
            return (
                ExprKind::Builtin {
                    name: builtin.name,
                    args,
                },
                Type::Error,
            );
        }
        if let Some(mode) = args.get(2).filter(|_| builtin.name == "round" && args.len() == 3)
            && !matches!(&mode.kind, ExprKind::Text { value } if velme_builtins::ROUND_MODES.contains(&value.as_str()))
        {
            self.diags.push(
                Diagnostic::new(Code::TypeMismatch, mode.span, "`round` needs a literal rounding mode.")
                    .with_help(format!("use one of: {}", velme_builtins::ROUND_MODES.join(", "))),
            );
            return (
                ExprKind::Builtin {
                    name: builtin.name,
                    args,
                },
                Type::Error,
            );
        }
        if let Some(parsing) = builtin.function.and_then(|f| f.date_pattern(args.len()))
            && let Some(pattern) = args.get(1)
            && pattern.ty != Type::Error
            && !matches!(&pattern.kind, ExprKind::Text { value } if velme_builtins::DatePattern::new(value, parsing).is_some())
        {
            self.diags.push(
                Diagnostic::new(
                    Code::TypeMismatch,
                    pattern.span,
                    format!("`{}` needs a valid literal Text pattern.", builtin.name),
                )
                .with_help(velme_builtins::DatePattern::HELP),
            );
            return (ExprKind::Nothing, Type::Error);
        }
        for signature in &candidates {
            if let Some(ty) = signature_output(signature, &arg_types, self.file.types) {
                return (
                    ExprKind::Builtin {
                        name: builtin.name,
                        args,
                    },
                    ty,
                );
            }
        }
        let mut vars = Vars::default();
        let bad = first
            .params
            .iter()
            .zip(&args)
            .position(|(s, a)| {
                let named = match (s, &a.ty) {
                    (velme_builtins::Shape::Record(name), Type::Record(id)) => {
                        self.file.types.get(id.0).is_some_and(|r| r.name == *name)
                    }
                    (velme_builtins::Shape::Record(_), Type::Error) => true,
                    (velme_builtins::Shape::Record(_), _) => false,
                    _ => true,
                };
                !(vars.unify(s, &a.ty) && named)
            })
            .unwrap_or(0);
        let mut wanted: Vec<String> = Vec::new();
        for shape in candidates.iter().filter_map(|s| s.params.get(bad)) {
            let described = vars.describe(shape, self.file.types, self.file.domains);
            if !wanted.contains(&described) {
                wanted.push(described);
            }
        }
        if let Some(arg) = args.get(bad) {
            let diag = self.mismatch(arg, &wanted);
            self.diags.push(diag);
        }
        (
            ExprKind::Builtin {
                name: builtin.name,
                args,
            },
            Type::Error,
        )
    }

    /// `Type(field: value, …)` (R-TYP-17): every field exactly once, each value assignable to its field.
    fn record<V: Value>(&mut self, id: TypeId, fields: &[(&'a ast::Ident, &'a V)], span: Span) -> (ExprKind, Type) {
        let Some(record) = self.file.types.get(id.0) else {
            return (ExprKind::Nothing, Type::Error);
        };
        let mut values: Vec<Option<Expr>> = vec![None; record.fields.len()];
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut unknown = false;
        for &(name, value) in fields {
            let Some((index, field)) = record.fields.iter().enumerate().find(|(_, f)| f.name == name.name) else {
                unknown = true;
                let diag = self.unknown_field(&record.name, name, record.fields.iter().map(|f| f.name.as_str()));
                self.diags.push(diag);
                value.check(self, Some(&Type::Error));
                continue;
            };
            let e = self.assigned(value, &field.ty);
            if !seen.insert(&name.name) {
                self.diags.push(
                    Diagnostic::new(
                        Code::DuplicateDeclaration,
                        name.span,
                        format!("`{}` is given a value twice.", name.name),
                    )
                    .with_help("remove one of them"),
                );
                continue;
            }
            if let Some(slot) = values.get_mut(index) {
                *slot = Some(e);
            }
        }
        let missing: Vec<String> = record
            .fields
            .iter()
            .zip(&values)
            .filter(|(_, v)| v.is_none())
            .map(|(f, _)| format!("`{}`", f.name))
            .collect();
        // A misspelled field is reported once, as unknown, not again as missing.
        if !missing.is_empty() && !unknown {
            self.diags.push(
                Diagnostic::new(
                    Code::TypeMismatch,
                    span,
                    format!("This `{}` is missing {}.", record.name, and_list(&missing)),
                )
                .with_help("give every field a value; a field whose type ends in `?` can be `nothing`"),
            );
        }
        (
            ExprKind::Record {
                record: id,
                fields: values.into_iter().flatten().collect(),
            },
            Type::Record(id),
        )
    }

    /// `[a, b]` (R-TYP-13, R-TYP-26): the expected list type if every item fits it, else the items' common type.
    fn list<V: Value>(&mut self, items: &'a [V], expected: Option<&Type>, span: Span) -> (ExprKind, Type) {
        let element = match expected {
            Some(Type::List(element)) => Some(&**element),
            Some(Type::Optional(inner)) => match &**inner {
                Type::List(element) => Some(&**element),
                _ => None,
            },
            Some(Type::Error) => Some(&Type::Error),
            _ => None,
        };
        let items: Vec<Expr> = items.iter().map(|item| item.check(self, element)).collect();
        // D-163: an item of a different domain than the list's is `VL0204`, never widened away by the join below,
        // as the IR validator would reject it (`hir::domain_mismatch`).
        if let Some(element) = element
            && items.iter().any(|item| domain_mismatch(&item.ty, element))
        {
            for item in items.iter().filter(|item| domain_mismatch(&item.ty, element)) {
                let diag = self.mismatch(item, &[self.type_name(element)]);
                self.diags.push(diag);
            }
            return (ExprKind::List { items }, Type::Error);
        }
        if let Some(element) = element
            && items.iter().all(|item| compat(&item.ty, element))
        {
            for item in &items {
                self.fits(item, element);
            }
            let ty = Type::List(Box::new(element.clone()));
            return (ExprKind::List { items }, ty);
        }
        let mut common: Option<Type> = None;
        let mut clash = None;
        for item in &items {
            let Some(so_far) = common.take() else {
                common = Some(item.ty.clone());
                continue;
            };
            let Some(joined) = join(&so_far, &item.ty) else {
                clash = Some(self.mismatch(item, &[self.type_name(&so_far)]));
                break;
            };
            common = Some(joined);
        }
        if let Some(diag) = clash {
            self.diags.push(diag.with_help("a list holds one type of value"));
            return (ExprKind::List { items }, Type::Error);
        }
        let Some(element) = common else {
            self.diags.push(
                Diagnostic::new(Code::TypeMismatch, span, "I can't tell what kind of list this is.")
                    .with_help("compare the list with a value whose type is known, or use `is empty`"),
            );
            return (ExprKind::List { items }, Type::Error);
        };
        (ExprKind::List { items }, Type::List(Box::new(element)))
    }

    /// `base.field`: a record field, a list's or text's `.length`, or a projection over a list of records
    /// (R-TYP-14, R-TYP-12).
    fn field(&mut self, base: &'a ast::Expr, field: &ast::Ident) -> (ExprKind, Type) {
        let base_e = self.expr(base, None);
        self.field_of(base_e, field)
    }

    /// [`Self::field`] of a base already checked.
    fn field_of(&mut self, base_e: Expr, field: &ast::Ident) -> (ExprKind, Type) {
        let name = field.name.as_str();
        // A domain reads as its base: a record domain's fields, a Text domain's length (R-TYP-30).
        let base_ty = base_e.ty.widened().clone();
        let length = |base_e: Expr| {
            (
                ExprKind::Builtin {
                    name: "length",
                    args: vec![base_e],
                },
                Type::Number,
            )
        };
        match &base_ty {
            Type::Error => (ExprKind::Nothing, Type::Error),
            Type::Optional(_) => {
                self.nullable(base_e.span);
                (ExprKind::Nothing, Type::Error)
            }
            Type::Text | Type::List(_) if name == "length" => length(base_e),
            Type::Date => match DATE_FIELDS.iter().position(|field| *field == name) {
                Some(index) => (
                    ExprKind::Field {
                        base: Box::new(base_e),
                        field: index,
                    },
                    Type::Number,
                ),
                None => {
                    let diag = self.unknown_field("Date", field, DATE_FIELDS);
                    self.diags.push(diag);
                    (ExprKind::Nothing, Type::Error)
                }
            },
            Type::Record(id) => match self.record_field(*id, field) {
                Some((index, ty)) => (
                    ExprKind::Field {
                        base: Box::new(base_e),
                        field: index,
                    },
                    ty,
                ),
                None => (ExprKind::Nothing, Type::Error),
            },
            Type::List(element) => match element.widened() {
                Type::Record(id) => match self.record_field(*id, field) {
                    Some((index, ty)) => (
                        ExprKind::Project {
                            base: Box::new(base_e),
                            field: index,
                        },
                        Type::List(Box::new(ty)),
                    ),
                    None => (ExprKind::Nothing, Type::Error),
                },
                Type::Optional(inner) if matches!(inner.widened(), Type::Record(_)) => {
                    let list = self.source(base_e.span);
                    self.diags.push(
                        Diagnostic::new(
                            Code::NullableAccess,
                            base_e.span,
                            format!("`{list}` may hold `nothing`, so it has no `{name}` to list."),
                        )
                        .with_help("go through it with `every … in … has …` and check each item `is not empty`"),
                    );
                    (ExprKind::Nothing, Type::Error)
                }
                Type::Error => (ExprKind::Nothing, Type::Error),
                _ => {
                    let diag = self.unknown_field(&self.type_name(&base_ty), field, []);
                    self.diags.push(diag);
                    (ExprKind::Nothing, Type::Error)
                }
            },
            _ => {
                let diag = self.unknown_field(&self.type_name(&base_ty), field, []);
                self.diags.push(diag);
                (ExprKind::Nothing, Type::Error)
            }
        }
    }

    /// The field called `field` of record type `id`, or `VL0205`.
    fn record_field(&mut self, id: TypeId, field: &ast::Ident) -> Option<(usize, Type)> {
        let record = self.file.types.get(id.0)?;
        if let Some((index, def)) = record.fields.iter().enumerate().find(|(_, f)| f.name == field.name) {
            return Some((index, def.ty.clone()));
        }
        let diag = self.unknown_field(&record.name, field, record.fields.iter().map(|f| f.name.as_str()));
        self.diags.push(diag);
        None
    }

    fn unary(&mut self, op: UnaryOp, operand: &'a ast::Expr) -> (ExprKind, Type) {
        let e = self.expr(operand, None);
        let (wanted, mut ty) = match op {
            UnaryOp::Neg => (Type::Number, Type::Number),
            UnaryOp::Not => (Type::Boolean, Type::Boolean),
        };
        match e.ty.widened() {
            Type::Error => {}
            t if *t == wanted => {}
            Type::Optional(inner) if *inner.widened() == wanted && op == UnaryOp::Neg => self.nullable(operand.span),
            t => {
                let t = self.type_name(t);
                self.diags.push(Diagnostic::new(
                    Code::InvalidOperandType,
                    e.span,
                    format!("`{}` can't be used with {t}.", op.as_str()),
                ));
                if op == UnaryOp::Neg {
                    ty = Type::Error;
                }
            }
        }
        (
            ExprKind::Unary {
                op,
                operand: Box::new(e),
            },
            ty,
        )
    }

    fn binary(&mut self, op: BinaryOp, lhs: &'a ast::Expr, rhs: &'a ast::Expr) -> (ExprKind, Type) {
        let (l, r, ty) = match op {
            BinaryOp::And | BinaryOp::Or => {
                let l = self.expr(lhs, None);
                let r = self.narrowed(lhs, op == BinaryOp::And, |b| b.expr(rhs, None));
                if !(is(&l.ty, &Type::Boolean) && is(&r.ty, &Type::Boolean)) {
                    let diag = self
                        .invalid_operands(op, &l, &r)
                        .with_help(format!("both sides of `{}` must be true or false", op.as_str()));
                    self.diags.push(diag);
                }
                (l, r, Type::Boolean)
            }
            BinaryOp::Eq | BinaryOp::NotEq => {
                let (l, r) = self.equality_operands(lhs, rhs);
                // Both sides widen first, so distinct domains compare as their bases (R-TYP-30).
                let (lw, rw) = (l.ty.erased(), r.ty.erased());
                if !assignable(&lw, &rw) && !assignable(&rw, &lw) {
                    let diag = self.invalid_operands(op, &l, &r);
                    self.diags.push(diag);
                } else {
                    self.closed_set_literal(&l, &r);
                    self.closed_set_literal(&r, &l);
                }
                (l, r, Type::Boolean)
            }
            BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq => {
                let (l, r, _) = self.numeric(op, lhs, rhs);
                (l, r, Type::Boolean)
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                // A sum that already failed isn't a `Number` to compare again (R-CMP-10).
                let (l, r, ok) = self.numeric(op, lhs, rhs);
                (l, r, if ok { Type::Number } else { Type::Error })
            }
        };
        (
            ExprKind::Binary {
                op,
                lhs: Box::new(l),
                rhs: Box::new(r),
            },
            ty,
        )
    }

    fn equality_operands(&mut self, lhs: &'a ast::Expr, rhs: &'a ast::Expr) -> (Expr, Expr) {
        if self.file.scope.features.dates
            && let (Ast::List { items: left }, Ast::List { items: right }) = (&lhs.kind, &rhs.kind)
            && (left.iter().any(has_list_text) || right.iter().any(has_list_text))
        {
            let left = self.list_context_type(left).ok().flatten().filter(is_date_list);
            let right = self.list_context_type(right).ok().flatten().filter(is_date_list);
            let expected = match (left, right) {
                (Some(left), Some(right)) => join(&left, &right),
                (left, right) => left.or(right),
            };
            if let Some(expected) = expected {
                return (
                    self.expr_narrowed(lhs, Some(&expected), false),
                    self.expr_narrowed(rhs, Some(&expected), false),
                );
            }
        }
        self.comparison_operands(lhs, rhs, false)
    }

    /// Find the list type its typed items supply before any Text literal takes an expected type (R-TYP-37).
    fn list_context_type(&mut self, items: &'a [ast::Expr]) -> Result<Option<Type>, ()> {
        let mut element = None;
        for item in items {
            let ty = match &item.kind {
                Ast::Text { .. } => continue,
                Ast::List { items } => match self.list_context_type(items)? {
                    Some(ty) => ty,
                    None => continue,
                },
                _ => {
                    let before = self.diags.len();
                    let ty = self.expr(item, None).ty;
                    if self.diags.len() != before || ty == Type::Error {
                        self.diags.truncate(before);
                        return Err(());
                    }
                    ty
                }
            };
            element = Some(match element {
                Some(current) => join(&current, &ty).ok_or(())?,
                None => ty,
            });
        }
        Ok(element.map(|ty| Type::List(Box::new(ty))))
    }

    /// A list or Date literal takes its expected type from the other operand (R-TYP-37).
    fn comparison_operands(&mut self, lhs: &'a ast::Expr, rhs: &'a ast::Expr, narrow: bool) -> (Expr, Expr) {
        let right_first = matches!(lhs.kind, Ast::List { .. }) && !matches!(rhs.kind, Ast::List { .. })
            || self.file.scope.features.dates && date_context_literal(lhs) && !date_context_literal(rhs);
        if right_first {
            let r = self.expr_narrowed(rhs, None, narrow);
            (self.expr_narrowed(lhs, Some(&r.ty.erased()), narrow), r)
        } else {
            let l = self.expr_narrowed(lhs, None, narrow);
            let r = self.expr_narrowed(rhs, Some(&l.ty.erased()), narrow);
            (l, r)
        }
    }

    /// Arithmetic takes Numbers. Ordering also accepts two Dates (R-TYP-20, R-TYP-35).
    fn numeric(&mut self, op: BinaryOp, lhs: &'a ast::Expr, rhs: &'a ast::Expr) -> (Expr, Expr, bool) {
        let ordering = matches!(op, BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq);
        let (l, r) = if ordering && self.file.scope.features.dates {
            self.comparison_operands(lhs, rhs, true)
        } else {
            (self.expr(lhs, None), self.expr(rhs, None))
        };
        let date = |t: &Type| *t == Type::Date || matches!(t, Type::Optional(inner) if **inner == Type::Date);
        if ordering
            && (date(&l.ty) || date(&r.ty))
            && (date(&l.ty) || l.ty == Type::Error)
            && (date(&r.ty) || r.ty == Type::Error)
        {
            for e in [&l, &r] {
                if matches!(e.ty, Type::Optional(_)) {
                    self.nullable(e.span);
                }
            }
            return (l, r, true);
        }
        let optional_number = |t: &Type| matches!(t, Type::Optional(inner) if *inner.widened() == Type::Number);
        let fits = |t: &Type| is(t.widened(), &Type::Number) || optional_number(t);
        if !fits(&l.ty) || !fits(&r.ty) {
            let mut diag = self.invalid_operands(op, &l, &r);
            if *l.ty.widened() == Type::Text && *r.ty.widened() == Type::Text {
                diag = diag.with_help(match op {
                    BinaryOp::Add => "use `concat(a, b)` to join text",
                    _ => "text can only be compared with `==` and `!=`",
                });
            } else if op == BinaryOp::Add && (date(&l.ty) || date(&r.ty)) {
                diag = diag.with_help("use `add_days(date, number)` to move a date");
            } else if op == BinaryOp::Sub && date(&l.ty) && date(&r.ty) {
                diag = diag.with_help("use `days_between(a, b)` to subtract dates");
            }
            self.diags.push(diag);
            return (l, r, false);
        }
        for (e, ast) in [(&l, lhs), (&r, rhs)] {
            if optional_number(&e.ty) {
                self.nullable(ast.span);
            }
        }
        (l, r, true)
    }

    /// `is empty` applies to `T?`, lists and text (R-TYP-20 table, R-TYP-21).
    fn check_emptiable(&mut self, operand: &Expr, negated: bool) {
        match operand.ty.widened() {
            Type::Optional(_) | Type::List(_) | Type::Text | Type::Nothing | Type::Error => {}
            ty => {
                let name = self.type_name(ty);
                let op = if negated { "is not empty" } else { "is empty" };
                self.diags.push(
                    Diagnostic::new(
                        Code::InvalidOperandType,
                        operand.span,
                        format!("`{op}` can't be used with {name}."),
                    )
                    .with_help(format!("a `{name}` is never empty — did you mean `{name}?`")),
                );
            }
        }
    }

    /// `every x in xs has p` / `some x in xs has p`: `x` is a new name for each item of the list `xs`.
    fn quantified(
        &mut self,
        quantifier: ast::Quantifier,
        var: &'a ast::Ident,
        collection: &'a ast::Expr,
        body: &'a ast::Expr,
    ) -> (ExprKind, Type) {
        let collection_e = self.expr(collection, None);
        let element = match &collection_e.ty {
            Type::List(element) => (**element).clone(),
            Type::Error => Type::Error,
            Type::Optional(inner) if matches!(**inner, Type::List(_)) => {
                self.nullable(collection.span);
                Type::Error
            }
            ty => {
                let diag = self.mismatch(&collection_e, &["a list".to_owned()]);
                let word = match quantifier {
                    ast::Quantifier::Every => "every",
                    ast::Quantifier::Some => "some",
                };
                self.diags.push(diag.with_help(format!(
                    "`{word}` goes through the items of a list, not a {}",
                    self.type_name(ty)
                )));
                Type::Error
            }
        };
        if self.lookup(&var.name).is_some() {
            self.diags.push(
                Diagnostic::new(
                    Code::DuplicateBinding,
                    var.span,
                    format!("`{}` is already used in this goal.", var.name),
                )
                .with_help("give the item its own name"),
            );
        }
        self.vars.push((&var.name, element));
        let body_e = self.expr(body, None);
        self.vars.pop();
        self.expect_boolean(&body_e, "what follows `has` must be true or false");
        (
            ExprKind::Quantified {
                quantifier,
                var: var.name.clone(),
                collection: Box::new(collection_e),
                body: Box::new(body_e),
            },
            Type::Boolean,
        )
    }

    /// Checks values after an error, so their own mistakes are still reported but nothing is expected of them.
    fn skip<V: Value + 'a>(&mut self, values: impl IntoIterator<Item = &'a V>) {
        for value in values {
            value.check(self, Some(&Type::Error));
        }
    }

    fn expect_boolean(&mut self, e: &Expr, help: &str) {
        if !is(&e.ty, &Type::Boolean) {
            let diag = self.mismatch(e, &["Boolean".to_owned()]).with_help(help);
            self.diags.push(diag);
        }
    }

    /// `VL0204` for `e`, which should have been one of `wanted`.
    fn mismatch(&self, e: &Expr, wanted: &[String]) -> Diagnostic {
        let diag = Diagnostic::new(
            Code::TypeMismatch,
            e.span,
            format!("Expected {}, but got {}.", or_list(wanted), self.type_name(&e.ty)),
        );
        if matches!(e.ty, Type::Optional(_)) {
            let source = self.source(e.span);
            return diag.with_help(format!("it might be empty — check `{source} is not empty` first"));
        }
        diag
    }

    fn invalid_operands(&self, op: BinaryOp, l: &Expr, r: &Expr) -> Diagnostic {
        Diagnostic::new(
            Code::InvalidOperandType,
            l.span.to(r.span),
            format!(
                "`{}` can't be used with {} and {}.",
                op.as_str(),
                self.type_name(&l.ty),
                self.type_name(&r.ty)
            ),
        )
    }

    /// `VL0207` for the path or value at `span` of type `T?` (R-TYP-12). Only a path can be narrowed (R-TYP-22), so for
    /// any other value the text doesn't suggest `is not empty`.
    fn nullable(&mut self, span: Span) {
        let source = self.source(span);
        let path = source.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
        let (message, help) = if path {
            (
                format!("`{source}` might be empty — check `is not empty` first."),
                format!("write `{source} is not empty and …` before using it"),
            )
        } else {
            (
                format!(
                    "`{source}` might be empty, and `is not empty` can't rule that out for a value without a name."
                ),
                "compare it with `==`, or test each item: `every x in xs has …`".to_owned(),
            )
        };
        self.diags
            .push(Diagnostic::new(Code::NullableAccess, span, message).with_help(help));
    }

    fn unknown_name(&mut self, name: &str, span: Span) {
        let visible = self
            .vars
            .iter()
            .map(|(n, _)| *n)
            .chain(self.goal.params.iter().map(|p| p.name.as_str()))
            .chain(self.bindings.iter().map(|v| v.name))
            .chain(["result"]);
        let help = did_you_mean(name, visible)
            .unwrap_or_else(|| "a check can use the goal's inputs, its `call:` names and `result`".to_owned());
        self.diags.push(
            Diagnostic::new(Code::UnknownName, span, format!("I don't know what `{name}` is here.")).with_help(help),
        );
    }

    fn unknown_field<'n>(
        &self,
        owner: &str,
        field: &ast::Ident,
        fields: impl IntoIterator<Item = &'n str>,
    ) -> Diagnostic {
        let diag = Diagnostic::new(
            Code::UnknownField,
            field.span,
            format!("A `{owner}` doesn't have a field called `{}`.", field.name),
        );
        match did_you_mean(&field.name, fields) {
            Some(help) => diag.with_help(help),
            None => diag,
        }
    }

    fn unknown_type(&self, name: &ast::Ident) -> Diagnostic {
        let diag = Diagnostic::new(
            Code::UnknownType,
            name.span,
            format!("I don't know a type called `{}`.", name.name),
        );
        let help = did_you_mean(&name.name, self.type_names()).unwrap_or_else(|| "declare it with `type`".to_owned());
        diag.with_help(help)
    }

    fn field_names_help(&self, id: TypeId) -> String {
        let Some(record) = self.file.types.get(id.0) else {
            return String::new();
        };
        let fields: Vec<String> = record.fields.iter().map(|f| format!("{}: …", f.name)).collect();
        format!("write them like `{}({})`", record.name, fields.join(", "))
    }

    fn type_names(&self) -> Vec<&'f str> {
        let names: &'f BTreeMap<&'f str, Declared> = &self.file.scope.names;
        names
            .iter()
            .filter_map(|(n, d)| match d {
                Declared::Type(_) | Declared::Domain(..) => Some(*n),
                Declared::Goal(_) => None,
            })
            .collect()
    }

    fn type_name(&self, ty: &Type) -> String {
        ty.display(self.file.types, self.file.domains)
    }

    /// R-TYP-32: `VL0204` when `domain_side` is a closed-set domain (or `?` of one) and `other` a Text literal that
    /// isn't a member.
    fn closed_set_literal(&mut self, domain_side: &Expr, other: &Expr) {
        let ty = match &domain_side.ty {
            Type::Optional(inner) => &**inner,
            ty => ty,
        };
        let (Type::Domain(id, _), ExprKind::Text { value }) = (ty, &other.kind) else {
            return;
        };
        let Some(d) = self.file.domains.get(id.0) else { return };
        if let DomainRule::OneOf { members } = &d.rule
            && !members.contains(value)
        {
            self.diags.push(
                Diagnostic::new(
                    Code::TypeMismatch,
                    other.span,
                    format!("`\"{value}\"` isn't a valid `{}`: it isn't one of its members.", d.name),
                )
                .with_help(format!("a `{}` is one of {}", d.name, quoted_list(members))),
            );
        }
    }

    /// `VL0204` for a constructor call of a Number or Text domain, which has no fields.
    fn not_a_record(&self, name: &ast::Ident) -> Diagnostic {
        Diagnostic::new(
            Code::TypeMismatch,
            name.span,
            format!("`{}` isn't a record, so it can't be built with `( )`.", name.name),
        )
        .with_help(format!("write a plain value where a `{}` is expected", name.name))
    }

    /// `is whole` applies to Numbers (R-CHK-13): `VL0207` before narrowing, `VL0206` otherwise.
    fn check_whole(&mut self, operand: &Expr, negated: bool) {
        match operand.ty.widened() {
            Type::Number | Type::Error => {}
            Type::Optional(inner) if *inner.widened() == Type::Number => self.nullable(operand.span),
            ty => {
                let name = self.type_name(ty);
                let op = if negated { "is not whole" } else { "is whole" };
                self.diags.push(
                    Diagnostic::new(
                        Code::InvalidOperandType,
                        operand.span,
                        format!("`{op}` can't be used with {name}."),
                    )
                    .with_help("`is whole` tests whether a number has no fractional part"),
                );
            }
        }
    }

    fn source(&self, span: Span) -> &'f str {
        self.file.text.get(span.start..span.end).unwrap_or_default()
    }
}

fn has_list_text(expr: &ast::Expr) -> bool {
    match &expr.kind {
        Ast::Text { .. } => true,
        Ast::List { items } => items.iter().any(has_list_text),
        _ => false,
    }
}

fn is_date_list(ty: &Type) -> bool {
    match ty {
        Type::List(inner) | Type::Optional(inner) => is_date_list(inner),
        _ => *ty == Type::Date,
    }
}

/// A literal that can take its Date type from the other operand (R-TYP-37).
fn date_context_literal(expr: &ast::Expr) -> bool {
    match &expr.kind {
        Ast::Text { .. } | Ast::Nothing => true,
        Ast::List { items } => items.iter().all(date_context_literal),
        _ => false,
    }
}

/// `"A"`, `"A" or "B"`, at most eight, then `…`.
fn quoted_list(members: &[String]) -> String {
    let mut shown: Vec<String> = members.iter().take(8).map(|m| format!("`\"{m}\"`")).collect();
    if members.len() > 8 {
        shown.push("…".to_owned());
    }
    or_list(&shown)
}

/// Whether a call argument is a bare name, with no `.field`.
fn path_is_root(arg: &CallArg) -> bool {
    matches!(arg, CallArg::Path(p) if p.segments.len() == 1)
}

/// `VL0302` for a call to `name` with `found` inputs instead of `expected`.
fn arity(name: &str, expected: usize, found: usize, span: Span) -> Diagnostic {
    let inputs = if expected == 1 { "input" } else { "inputs" };
    Diagnostic::new(
        Code::CallArityMismatch,
        span,
        format!("`{name}` needs {expected} {inputs}, but got {found}."),
    )
}

/// `ty` is `wanted`, or already has an error.
fn is(ty: &Type, wanted: &Type) -> bool {
    *ty == Type::Error || ty == wanted
}

/// `a`, `a or b`, `a, b or c`.
fn or_list(items: &[String]) -> String {
    joined(items, "or")
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[String]) -> String {
    joined(items, "and")
}

fn joined(items: &[String], word: &str) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} {word} {last}", init.join(", ")),
    }
}
