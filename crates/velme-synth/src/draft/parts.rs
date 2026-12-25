//! A draft as the pieces of source its items stand for, and putting the chosen ones together (R-DRAFT-09, R-DRAFT-13).

use std::collections::BTreeSet;
use std::ops::Range;

use velme_diagnostics::{Diagnostic, Span};
use velme_ir::{Declarations, Reachability, declarations};
use velme_sema::hir::{DomainId, DomainRule, ExprKind, Goal, Program, Type, TypeId};

use super::types::Types;
use super::{HEADER, ItemId, Part, Shape, TypeItem, expr, literal};
use crate::request::{one_line, text, without_comments};

/// A type declaration: a record, or a domain with the record it may be made of.
pub(super) struct Declared<'p> {
    pub(super) name: &'p str,
    pub(super) span: Span,
    pub(super) record: Option<TypeId>,
    pub(super) domain: Option<DomainId>,
    /// Whether the source declares it; a prelude type is always there (R-TYP-34).
    pub(super) written: bool,
}

/// The types of `program`, the prelude's first, then in source order.
pub(super) fn declared(program: &Program) -> Vec<Declared<'_>> {
    // A record with a condition is a domain over a record of the same name (R-TYP-28): one declaration.
    let base = |ty: &Type| match ty {
        Type::Record(id) => Some(*id),
        _ => None,
    };
    let of_domains: BTreeSet<TypeId> = program.domains.iter().filter_map(|d| base(&d.base)).collect();
    let domains = program.domains.iter().enumerate().map(|(i, d)| Declared {
        name: &d.name,
        span: d.span,
        record: base(&d.base),
        domain: Some(DomainId(i)),
        written: true,
    });
    let records = program.types.iter().enumerate().map(|(i, r)| Declared {
        name: &r.name,
        span: r.span,
        record: Some(TypeId(i)),
        domain: None,
        written: r.span.start != r.span.end,
    });
    let records = records.filter(|r| r.record.is_none_or(|id| !of_domains.contains(&id)));
    let mut all: Vec<_> = domains.chain(records).collect();
    all.sort_by_key(|ty| (ty.span.start, ty.name));
    all
}

/// Every type `goals` reach: through their inputs, results, the signatures of the goals they call, and whatever their
/// calls and checks name (R-DRAFT-09). `None` for a program with errors.
pub(super) fn reached<'p>(program: &'p Program, goals: impl IntoIterator<Item = &'p Goal>) -> Option<Declarations> {
    let mut roots: Vec<&Type> = Vec::new();
    let mut built: Vec<Type> = Vec::new();
    for goal in goals {
        let callees = goal.bindings.iter().filter_map(|b| program.goals.get(b.callee.0));
        for signature in callees.chain([goal]) {
            roots.extend(signature.params.iter().map(|p| &p.ty).chain([&signature.output]));
        }
        let mut exprs: Vec<_> = goal
            .bindings
            .iter()
            .flat_map(|b| b.exprs())
            .chain(&goal.checks)
            .collect();
        while let Some(e) = exprs.pop() {
            exprs.extend(e.children());
            roots.push(&e.ty);
            match &e.kind {
                ExprKind::Record { record, .. } => built.push(Type::Record(*record)),
                ExprKind::Decode { target, .. } => roots.push(target),
                _ => {}
            }
        }
    }
    declarations(program, roots.into_iter().chain(&built), Reachability::Contract)
}

/// Whether `ty` is among the `reached` types.
pub(super) fn reached_by(reached: &Option<Declarations>, ty: &Declared<'_>) -> bool {
    reached.as_ref().is_some_and(|reached| match (ty.domain, ty.record) {
        (Some(id), _) => reached.domains.contains(&id),
        (None, Some(id)) => reached.records.contains(&id),
        (None, None) => false,
    })
}

/// The source of a draft's items.
#[derive(Debug, Clone)]
pub(super) struct Parts {
    /// Every declared type's source, in [`declared`]'s order; none for a prelude type.
    types: Vec<Option<String>>,
    /// Every goal's, in source order.
    pub(super) goals: Vec<GoalPart>,
}

/// The source of one goal and its items.
#[derive(Debug, Clone)]
pub(super) struct GoalPart {
    /// Its declaration, calls and plan.
    pub(super) source: String,
    /// The types it reaches, as places in [`declared`]'s order.
    pub(super) types: BTreeSet<usize>,
    /// The goals it calls.
    pub(super) after: BTreeSet<usize>,
    pub(super) checks: Vec<String>,
    pub(super) examples: Vec<String>,
}

/// What a stretch of assembled source is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// An item's own source.
    Item(ItemId),
    /// A type, as its place in [`declared`]'s order.
    Type(usize),
}

impl Parts {
    /// The parts of the checked `program`, whose source is `source`.
    pub(super) fn new(program: &Program, source: &str) -> Result<Self, Diagnostic> {
        let line = |span: Span| Ok::<_, Diagnostic>(one_line(&without_comments(text(source, span)?)));
        let types = declared(program);
        let goals = program.goals.iter().map(|goal| {
            let used = reached(program, [goal]);
            Ok(GoalPart {
                source: goal_source(program, goal, &line)?,
                types: (0..types.len())
                    .filter(|&i| types.get(i).is_some_and(|ty| reached_by(&used, ty)))
                    .collect(),
                after: goal.bindings.iter().map(|b| b.callee.0).collect(),
                checks: goal.checks.iter().map(|e| line(e.span)).collect::<Result<_, _>>()?,
                examples: goal.examples.iter().map(|e| line(e.span)).collect::<Result<_, _>>()?,
            })
        });
        Ok(Parts {
            goals: goals.collect::<Result<_, Diagnostic>>()?,
            types: types
                .iter()
                .map(|ty| {
                    ty.written
                        .then(|| Ok(without_comments(text(source, ty.span)?)))
                        .transpose()
                })
                .collect::<Result<_, Diagnostic>>()?,
        })
    }

    /// The goals, each after the ones it calls and otherwise in source order (R-DRAFT-10).
    pub(super) fn order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = Vec::with_capacity(self.goals.len());
        // Calls have no cycle, so each pass finds one.
        while let Some((next, _)) = self
            .goals
            .iter()
            .enumerate()
            .find(|(i, goal)| !order.contains(i) && goal.after.iter().all(|callee| order.contains(callee)))
        {
            order.push(next);
        }
        order
    }

    /// Whether the goal of `id` reaches the type `ty`.
    pub(super) fn reaches(&self, id: ItemId, ty: usize) -> bool {
        self.goals.get(id.goal).is_some_and(|goal| goal.types.contains(&ty))
    }

    /// Whether the draft has the item `id`.
    pub(super) fn has(&self, id: ItemId) -> bool {
        self.goals.get(id.goal).is_some_and(|goal| match id.part {
            Part::Goal => true,
            Part::Check(index) => index < goal.checks.len(),
            Part::Example(index) => index < goal.examples.len(),
            Part::Added(_) => false,
        })
    }

    /// The type at `index` of `declared`, `program`'s own [`declared`], and the values its declaration holds.
    pub(super) fn describe<'p>(
        &self,
        program: &'p Program,
        types: &mut Types<'p>,
        declared: &[Declared<'_>],
        index: usize,
    ) -> Result<(TypeItem, Vec<String>), Diagnostic> {
        let found = declared.get(index).ok_or_else(Diagnostic::internal_error)?;
        let record = found.record.and_then(|id| program.record(id));
        let domain = found.domain.and_then(|id| program.domain(id));
        let (condition, values) = match domain.map(|d| &d.rule) {
            Some(DomainRule::Where { condition }) => {
                (Some(expr::in_type(program, types, condition)?), expr::values(condition))
            }
            Some(DomainRule::OneOf { members }) => (None, members.clone()),
            None => (None, Vec::new()),
        };
        let shape = match (record, domain, condition) {
            (Some(record), _, condition) => Shape::Record {
                fields: record
                    .fields
                    .iter()
                    .map(|f| expr::typed(types, &f.name, &f.ty))
                    .collect::<Result<_, _>>()?,
                condition,
            },
            (None, Some(domain), Some(condition)) => Shape::Where {
                base: types.place(&domain.base)?,
                condition,
            },
            (None, Some(_), None) => Shape::OneOf {
                members: values.clone(),
            },
            (None, None, _) => return Err(Diagnostic::internal_error()),
        };
        let item = TypeItem {
            name: found.name.to_owned(),
            source: self.types.get(index).cloned().flatten(),
            shape,
        };
        Ok((item, values))
    }
}

/// `goal`'s declaration with its calls and plan. The declaration and the plan are written from what they mean, since a
/// comment can stand among the inputs and a `#` in a block plan starts none (R-SYN-04); `line` gives a call as written.
fn goal_source(
    program: &Program,
    goal: &Goal,
    line: &impl Fn(Span) -> Result<String, Diagnostic>,
) -> Result<String, Diagnostic> {
    let params: Vec<_> = goal
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, program.type_name(&p.ty)))
        .collect();
    let mut out = format!(
        "goal {}({}) -> {}:",
        goal.name,
        params.join(", "),
        program.type_name(&goal.output)
    );
    if !goal.bindings.is_empty() {
        out.push_str("\n    call:");
        for binding in &goal.bindings {
            out.push_str("\n        ");
            out.push_str(&line(binding.span)?);
        }
    }
    if let Some(plan) = &goal.plan {
        out.push_str("\n    plan: ");
        if is_block(plan) {
            out.push('|');
            for text in plan.split('\n') {
                out.push('\n');
                if !text.is_empty() {
                    out.push_str("        ");
                    out.push_str(text);
                }
            }
        } else {
            out.push_str(&literal::text(plan));
        }
    }
    Ok(out)
}

/// Whether `plan` reads back unchanged from a `plan: |` block (R-SYN-12) and is easier to read there.
fn is_block(plan: &str) -> bool {
    let blank = [' ', '\t'];
    plan.contains('\n')
        && !plan.starts_with(blank)
        && !plan.starts_with('\n')
        && !plan.ends_with('\n')
        && plan.split('\n').all(|line| line.trim_end_matches(blank) == line)
        && !plan.contains(|c: char| literal::is_escaped(c) && c != '\n' && c != '\t')
}

/// Assembled source, and what each stretch of it is.
pub(super) struct Composed {
    pub(super) text: String,
    placed: Vec<(Range<usize>, Place)>,
}

impl Composed {
    /// What stands at byte `offset`.
    pub(super) fn at(&self, offset: usize) -> Option<Place> {
        let (_, place) = self.placed.iter().find(|(range, _)| range.contains(&offset))?;
        Some(*place)
    }

    fn push(&mut self, source: &str, place: Place) {
        let start = self.text.len();
        self.text.push_str(source);
        self.placed.push((start..self.text.len(), place));
    }
}

/// The source of the items `keep` says, in the draft's order: the header, the types the kept goals reach, and each kept
/// goal with its kept checks and examples, then its `added` ones (R-DRAFT-13). `edited` gives an example's new text.
pub(super) fn compose<'e>(
    parts: &Parts,
    keep: impl Fn(ItemId) -> bool,
    edited: impl Fn(ItemId) -> Option<&'e str>,
    added: &[(ItemId, String)],
) -> Composed {
    let mut out = Composed {
        text: format!("{HEADER}\n"),
        placed: Vec::new(),
    };
    let goals = || {
        parts
            .goals
            .iter()
            .enumerate()
            .filter(|(i, _)| keep(ItemId::of_goal(*i)))
    };
    let used: BTreeSet<usize> = goals().flat_map(|(_, goal)| &goal.types).copied().collect();
    for ty in used {
        if let Some(Some(source)) = parts.types.get(ty) {
            out.text.push('\n');
            out.push(source, Place::Type(ty));
            out.text.push('\n');
        }
    }
    for (index, goal) in goals() {
        out.text.push('\n');
        out.push(&goal.source, Place::Item(ItemId::of_goal(index)));
        out.text.push('\n');
        let checks = goal
            .checks
            .iter()
            .enumerate()
            .map(|(i, s)| (ItemId::check(index, i), s))
            .filter(|(id, _)| keep(*id));
        let examples = goal
            .examples
            .iter()
            .enumerate()
            .map(|(i, s)| (ItemId::example(index, i), s))
            .filter(|(id, _)| keep(*id));
        let added = added.iter().filter(|(id, _)| id.goal == index).map(|(id, s)| (*id, s));
        let mut block = |title: &str, items: Vec<(ItemId, &String)>| {
            if !items.is_empty() {
                out.text.push_str(title);
            }
            for (id, source) in items {
                out.text.push_str("        - ");
                out.push(edited(id).unwrap_or(source), Place::Item(id));
                out.text.push('\n');
            }
        };
        block("    check:\n", checks.collect());
        block("    examples:\n", examples.chain(added).collect());
    }
    out
}
