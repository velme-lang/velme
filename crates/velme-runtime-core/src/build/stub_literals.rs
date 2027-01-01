//! Exact authored send values that make a cached reply unsafe to carry into synthesis (D-292).

use std::collections::HashSet;

use serde_json::{Value, value::RawValue};
use velme_builtins::{Number, send};
use velme_ir::{Node, ValidIr};
use velme_sema::hir::{Expr, ExprKind, GivenStub, GoalId, Program};

const MIN_LITERAL_BYTES: usize = 4;
const MIN_NUMBER_DIGITS: usize = 4;

pub(super) fn matches(program: &Program, root: GoalId, ir: &ValidIr) -> bool {
    // Checked callers declare all their callees' effects (R-GOAL-25).
    if !program
        .goals
        .get(root.0)
        .is_some_and(|goal| goal.effects.iter().any(|effect| effect == send::CAPABILITY))
    {
        return false;
    }
    let mut literals = Literals::of(ir);
    literals.pieces = program.version().features().api_json;
    if literals.text.is_empty() && literals.numbers.is_empty() && literals.spellings.is_empty() {
        return false;
    }
    let mut pending = vec![root];
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        if let Some(goal) = program.goals.get(id.0) {
            if goal
                .examples
                .iter()
                .flat_map(|example| &example.given)
                .any(|stub| literals.stub(stub))
            {
                return true;
            }
            pending.extend(goal.bindings.iter().map(|binding| binding.callee));
        }
    }
    false
}

/// Whether `number` has the digits D-292 asks for, its sign and decimal point aside.
fn long(number: &Number) -> bool {
    number.to_string().bytes().filter(u8::is_ascii_digit).count() >= MIN_NUMBER_DIGITS
}

#[derive(Default)]
struct Literals<'a> {
    text: HashSet<&'a str>,
    numbers: HashSet<Number>,
    /// Whether a value's exact text counts too: `json_items` and `json_field` hand it out (R-BLT-48, D-292).
    pieces: bool,
    /// Text literals too short to count as Text that spell a Number long enough to count, as `1e3` does.
    spellings: HashSet<&'a str>,
}

impl<'a> Literals<'a> {
    fn of(ir: &'a ValidIr) -> Self {
        let mut literals = Self::default();
        for node in ir.goal().body.preorder() {
            if let Node::Literal { value, .. } = node {
                literals.collect_json(value.json());
            }
        }
        for domain in ir.goal().domains.values() {
            literals.text.extend(
                domain
                    .members
                    .iter()
                    .flatten()
                    .map(String::as_str)
                    .filter(|text| text.len() >= MIN_LITERAL_BYTES),
            );
            let bounds = [&domain.lower, &domain.upper].into_iter().flatten().chain(
                domain
                    .length
                    .iter()
                    .flat_map(|length| [&length.lower, &length.upper])
                    .flatten(),
            );
            for bound in bounds {
                literals.insert_number(&bound.value);
            }
        }
        literals
    }

    fn collect_json(&mut self, value: &'a Value) {
        match value {
            Value::String(text) if text.len() >= MIN_LITERAL_BYTES => {
                self.text.insert(text);
            }
            Value::String(text) if Number::parse(text).is_some_and(|number| long(&number)) => {
                self.spellings.insert(text);
            }
            Value::Number(number) => self.insert_number(number),
            Value::Array(items) => items.iter().for_each(|item| self.collect_json(item)),
            Value::Object(fields) => fields.values().for_each(|field| self.collect_json(field)),
            _ => {}
        }
    }

    fn insert_number(&mut self, value: &serde_json::Number) {
        if let Some(number) = Number::parse(&value.to_string())
            && long(&number)
        {
            self.numbers.insert(number);
        }
    }

    fn number(&self, text: &str) -> bool {
        Number::parse(text).is_some_and(|number| self.numbers.contains(&number))
    }

    fn expr(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Text { value } => self.text.contains(value.as_str()),
            ExprKind::Number { text } => self.number(text),
            _ => expr.children().into_iter().any(|child| self.expr(child)),
        }
    }

    fn stub(&self, stub: &GivenStub) -> bool {
        send::is_operation(&stub.op)
            && (stub.args.iter().any(|arg| self.expr(arg) || self.json_expr(arg))
                || self.expr(&stub.result)
                || matches!(&stub.result.kind, ExprKind::Record { fields, .. }
                    if matches!(fields.as_slice(), [_, _, body] if self.json_expr(body))))
    }

    fn json_expr(&self, expr: &Expr) -> bool {
        let ExprKind::Text { value } = &expr.kind else {
            return false;
        };
        // A response body is arbitrary text. Validate the whole JSON before scanning its scalar values. RawValue
        // preserves duplicate members and exact numbers and accepts wire keys that serde_json reserves in Value.
        let Ok(json) = serde_json::from_str::<&RawValue>(value) else {
            return false;
        };
        if self.pieces
            && self.text.iter().any(|piece| {
                piece.starts_with(['{', '['])
                    && serde_json::from_str::<&RawValue>(piece).is_ok()
                    && json.get().contains(piece)
            })
        {
            return true;
        }
        let mut rest = json.get();
        while let Some(start) = rest.find(|c: char| matches!(c, '"' | '-') || c.is_ascii_digit()) {
            let Some(token) = rest.get(start..) else {
                return false;
            };
            if let Some(string) = token.strip_prefix('"') {
                let mut escaped = false;
                let Some(end) = string.char_indices().find_map(|(index, c)| {
                    let closes = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    closes.then_some(index + 2)
                }) else {
                    return false;
                };
                let Some((quoted, tail)) = token.split_at_checked(end) else {
                    return false;
                };
                rest = tail.trim_start();
                if !rest.starts_with(':')
                    && (self.pieces && self.text.contains(quoted)
                        || serde_json::from_str::<String>(quoted).is_ok_and(|text| self.text.contains(text.as_str())))
                {
                    return true;
                }
            } else {
                let end = token.find(|c: char| c.is_ascii_whitespace() || matches!(c, ',' | ']' | '}'));
                let Some((number, tail)) = token.split_at_checked(end.unwrap_or(token.len())) else {
                    return false;
                };
                // A number's piece is its source spelling, which a candidate holds as Text (R-BLT-48).
                let spelled = self.text.contains(number) || self.spellings.contains(number);
                if self.number(number) || self.pieces && spelled {
                    return true;
                }
                rest = tail;
            }
        }
        false
    }
}
