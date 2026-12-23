//! Checks that tested nothing on the cases a goal was verified on (`language/13` R-CHK-18, `tooling/40` R-CLI-41,
//! D-373): an implication whose condition never held, a quantifier over a list that was always empty.

use std::collections::HashSet;

use velme_builtins::Value;
use velme_diagnostics::Span;
use velme_diagnostics::render::LineIndex;
use velme_interp::{BranchOutcome, Failure, Probe};
use velme_ir::{Node, SHOWN_CHARS};
use velme_sema::OneLine;
use velme_sema::hir::{BinaryOp, Expr, ExprKind, Goal, Quantifier, UnaryOp};

use crate::lower::Lowered;

/// Why a goal's checks say less than they read. The set is open (R-CLI-41): a consumer ignores a kind it doesn't know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WeakKind {
    /// The condition of an `if` was false whenever it was evaluated.
    ConditionNeverTrue,
    /// The list of a quantifier was empty whenever it was evaluated.
    ListAlwaysEmpty,
    /// The goal has no `check` and no `examples` of its own.
    NoCheckOrExample,
}

impl WeakKind {
    /// How `--json` spells it (R-CLI-41).
    pub fn as_str(self) -> &'static str {
        match self {
            WeakKind::ConditionNeverTrue => "condition_never_true",
            WeakKind::ListAlwaysEmpty => "list_always_empty",
            WeakKind::NoCheckOrExample => "no_check_or_example",
        }
    }
}

/// One part of a goal's checks that was tested in no completed case (R-CHK-18), or a goal with nothing to test it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeakCheck {
    /// What kept it from testing anything.
    pub kind: WeakKind,
    /// The part, or the goal's name.
    pub span: Span,
    /// The condition or list to blame when it isn't the part's own but one nested in it, which not every case reaches.
    inner: Option<Span>,
    /// The completed cases, examples and generated inputs together.
    cases: u64,
}

/// The text of the file a goal comes from, read once for all of its notices.
#[derive(Debug)]
pub struct NoticeSource<'a> {
    quotes: OneLine<'a>,
    lines: LineIndex<'a>,
}

impl<'a> NoticeSource<'a> {
    /// Reads `text`, the whole file.
    pub fn new(text: &'a str) -> Self {
        NoticeSource {
            quotes: OneLine::new(text),
            lines: LineIndex::new(text),
        }
    }
}

impl WeakCheck {
    /// The notice for a person, on one line. `source` is of the text the goal named `goal` comes from, and `show` masks
    /// what is quoted from it before anything is cut, so no cut leaves half a credential (R-CLI-17).
    pub fn notice(&self, goal: &str, source: &NoticeSource, show: &dyn Fn(&str) -> String) -> String {
        let goal = show(goal);
        if self.kind == WeakKind::NoCheckOrExample {
            return format!("{goal} has no check or example, so nothing says which answers are right. Add an example.");
        }
        let quoted = |span: Span| cut(&show(&source.quotes.quote(span)));
        let (part, line) = (quoted(self.span), source.lines.locate(self.span).line);
        let (thing, was, advice) = match self.kind {
            WeakKind::ConditionNeverTrue => (
                "condition",
                "false",
                "Add an example where it is true. If it should never be true, check that directly, without `if`.",
            ),
            _ => ("list", "empty", "Add an example where it isn't."),
        };
        let blocked = match self.inner {
            Some(inner) => format!(
                "The {thing} `{}` inside it was {was} every time the check reached it.",
                quoted(inner)
            ),
            None if self.cases == 1 => format!("The {thing} was {was} in the only case."),
            None => format!("The {thing} was {was} in all {} cases.", self.cases),
        };
        format!("{goal}: this check wasn't tested by any case: `{part}` (line {line}). {blocked} {advice}")
    }
}

/// `text`, cut as a long text value is shown (`runtime/30` R-RUN-20).
fn cut(text: &str) -> String {
    match text.char_indices().nth(SHOWN_CHARS) {
        Some((end, _)) => {
            let rest = text.chars().count() - SHOWN_CHARS;
            format!("{}…(+{rest} characters)", text.get(..end).unwrap_or_default())
        }
        None => text.to_owned(),
    }
}

/// What must happen for a part of a check to be tested (R-CHK-18). A form that waits for something names the node of the
/// lowered check that shows it happened.
#[derive(Debug)]
enum Form {
    /// Tested once evaluated.
    Plain,
    /// `if A then B`: `A` was true, and `B` was tested.
    If {
        node: *const Node,
        condition: Span,
        then: Box<Form>,
    },
    /// `every x in xs has P`: `P` was tested for an element.
    Every {
        node: *const Node,
        list: Span,
        body: Box<Form>,
    },
    /// `not (some x in xs has P)`: an element was visited.
    NotSome { node: *const Node, list: Span },
    /// `and` below the top level: either side was tested.
    And(Box<Form>, Box<Form>),
}

impl Form {
    /// The form of `e`, which was lowered to `node` (R-CHK-11).
    fn of(e: &Expr, node: &Node) -> Form {
        match (&e.kind, node) {
            (
                ExprKind::Binary {
                    op: BinaryOp::And,
                    lhs,
                    rhs,
                },
                Node::BinaryOp { left, right, .. },
            ) => Form::And(Box::new(Form::of(lhs, left)), Box::new(Form::of(rhs, right))),
            (ExprKind::If { condition, then }, Node::BinaryOp { right, .. }) => Form::If {
                node,
                condition: condition.span,
                then: Box::new(Form::of(then, right)),
            },
            (
                ExprKind::Quantified {
                    quantifier: Quantifier::Every,
                    collection,
                    body,
                    ..
                },
                Node::All { func, .. },
            ) => Form::Every {
                node,
                list: collection.span,
                body: Box::new(Form::of(body, &func.body)),
            },
            (
                ExprKind::Unary {
                    op: UnaryOp::Not,
                    operand,
                },
                Node::UnaryOp { arg, .. },
            ) => match &operand.kind {
                ExprKind::Quantified {
                    quantifier: Quantifier::Some,
                    collection,
                    ..
                } => Form::NotSome {
                    node: &**arg,
                    list: collection.span,
                },
                _ => Form::Plain,
            },
            _ => Form::Plain,
        }
    }

    /// The nodes it waits for.
    fn awaited(&self, nodes: &mut HashSet<*const Node>) {
        match self {
            Form::Plain => {}
            Form::If { node, then: next, .. } | Form::Every { node, body: next, .. } => {
                nodes.insert(*node);
                next.awaited(nodes);
            }
            Form::NotSome { node, .. } => {
                nodes.insert(*node);
            }
            Form::And(left, right) => {
                left.awaited(nodes);
                right.awaited(nodes);
            }
        }
    }

    /// What kept this form, which was evaluated, from being tested, with the condition or list to blame; `None` if it was
    /// tested. `waiting` holds the nodes nothing happened at.
    fn blocked(&self, waiting: &HashSet<*const Node>) -> Option<(WeakKind, Span)> {
        match self {
            Form::Plain => None,
            Form::If { node, condition, .. } if waiting.contains(node) => {
                Some((WeakKind::ConditionNeverTrue, *condition))
            }
            Form::Every { node, list, .. } | Form::NotSome { node, list } if waiting.contains(node) => {
                Some((WeakKind::ListAlwaysEmpty, *list))
            }
            Form::If { then: next, .. } | Form::Every { body: next, .. } => next.blocked(waiting),
            Form::NotSome { .. } => None,
            // Both were evaluated: a false left side would have failed the check.
            Form::And(left, right) => {
                let first = left.blocked(waiting)?;
                right.blocked(waiting).map(|_| first)
            }
        }
    }

    /// Whether its own condition or list, which every case evaluates, is the one still waited for.
    fn own(&self, waiting: &HashSet<*const Node>) -> bool {
        match self {
            Form::If { node, .. } | Form::Every { node, .. } | Form::NotSome { node, .. } => waiting.contains(node),
            Form::Plain | Form::And(..) => false,
        }
    }
}

/// Watches a goal's checks over the cases of one verification, to say which parts tested nothing (R-CHK-18). It belongs to
/// the [`crate::GoalChecks`] that made it. It sees what the evaluation does and changes none of it.
#[derive(Debug, Default)]
pub struct Strength {
    parts: Vec<(Span, Form)>,
    /// The nodes the parts wait for at which nothing has happened yet: a condition that was true, an element visited.
    waiting: HashSet<*const Node>,
}

impl Strength {
    /// The parts of `checks`, lowered to `lowered`: each item's top-level `and` taken apart, in source order.
    pub(crate) fn new(checks: &[Expr], lowered: &[Lowered]) -> Self {
        let mut strength = Strength::default();
        for (check, lowered) in checks.iter().zip(lowered) {
            strength.split(check, lowered.node.node());
        }
        for (_, form) in &strength.parts {
            form.awaited(&mut strength.waiting);
        }
        strength
    }

    fn split(&mut self, e: &Expr, node: &Node) {
        if let (
            ExprKind::Binary {
                op: BinaryOp::And,
                lhs,
                rhs,
            },
            Node::BinaryOp { left, right, .. },
        ) = (&e.kind, node)
        {
            self.split(lhs, left);
            self.split(rhs, right);
        } else {
            self.parts.push((e.span, Form::of(e, node)));
        }
    }

    /// Whether every part has been tested, so there is nothing left to watch for.
    pub fn settled(&self) -> bool {
        self.waiting.is_empty()
    }

    /// The weak parts of `goal` after `cases` completed ones, in source order; `None` if it has checks and no case
    /// completed, so they weren't looked at (R-CLI-41).
    pub(crate) fn weak(&self, goal: &Goal, cases: u64) -> Option<Vec<WeakCheck>> {
        if goal.checks.is_empty() && goal.examples.is_empty() {
            return Some(vec![WeakCheck {
                kind: WeakKind::NoCheckOrExample,
                span: goal.name_span,
                inner: None,
                cases,
            }]);
        }
        if cases == 0 {
            return None;
        }
        let weak = self
            .parts
            .iter()
            .filter_map(|(span, form)| {
                let (kind, blamed) = form.blocked(&self.waiting)?;
                Some(WeakCheck {
                    kind,
                    span: *span,
                    inner: (!form.own(&self.waiting)).then_some(blamed),
                    cases,
                })
            })
            .collect();
        Some(weak)
    }
}

impl Probe for Strength {
    fn value(&mut self, _: &Node, _: &Value) {}

    fn element(&mut self, node: &Node, _: usize, _: &Value) {
        self.waiting.remove(&std::ptr::from_ref(node));
    }

    fn failed(&mut self, _: &Node, _: &Failure) {}

    fn branch(&mut self, node: &Node, outcome: BranchOutcome) {
        // `if A then B` is `not A or B`: its right side runs when `A` is true.
        if outcome == BranchOutcome::Rhs {
            self.waiting.remove(&std::ptr::from_ref(node));
        }
    }
}
