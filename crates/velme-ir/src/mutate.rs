//! Frozen mutations of a locked goal's body (R-IR-39, D-257).

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{Value, json};
use velme_builtins::{Number, Value as Decoded};
use velme_diagnostics::{Code, Diagnostic};
use velme_sema::LanguageVersion;
use velme_sema::hir::GoalKind;

use crate::json::pointer;
use crate::{BinaryOperator, Goal, Node, Origin, Request, Type, ValidIr, to_canonical_string, validate};

/// Maximum attempted sites per goal (R-IR-39).
pub const MAX_ATTEMPTS: usize = 64;

/// A row of the frozen catalogue (R-IR-39).
#[derive(Debug, Clone, Copy)]
pub struct Operator {
    /// Stable operator token (R-IR-39).
    pub token: &'static str,
    edit: Edit,
}

#[derive(Debug, Clone, Copy)]
enum Edit {
    BoolFlip,
    NumberToOne,
    NumberToZero,
    Binary(BinaryOperator, BinaryOperator),
    SwapArms,
    DescendingFlip,
    AllToAny,
    AnyToAll,
}

/// The catalogue, in tie-breaking order, for both supported source language versions (R-IR-39).
pub const CATALOGUE: &[Operator] = {
    use BinaryOperator::{Add, And, Div, Eq, Ge, Gt, Le, Lt, Mul, Ne, Or, Sub};
    use Edit::{AllToAny, AnyToAll, Binary, BoolFlip, DescendingFlip, NumberToOne, NumberToZero, SwapArms};

    &[
        Operator::new("literal.bool_flip", BoolFlip),
        Operator::new("literal.zero_to_one", NumberToOne),
        Operator::new("literal.nonzero_to_zero", NumberToZero),
        Operator::new("binary.add_to_sub", Binary(Add, Sub)),
        Operator::new("binary.sub_to_add", Binary(Sub, Add)),
        Operator::new("binary.mul_to_div", Binary(Mul, Div)),
        Operator::new("binary.div_to_mul", Binary(Div, Mul)),
        Operator::new("binary.lt_to_le", Binary(Lt, Le)),
        Operator::new("binary.le_to_lt", Binary(Le, Lt)),
        Operator::new("binary.gt_to_ge", Binary(Gt, Ge)),
        Operator::new("binary.ge_to_gt", Binary(Ge, Gt)),
        Operator::new("binary.eq_to_ne", Binary(Eq, Ne)),
        Operator::new("binary.ne_to_eq", Binary(Ne, Eq)),
        Operator::new("binary.and_to_or", Binary(And, Or)),
        Operator::new("binary.or_to_and", Binary(Or, And)),
        Operator::new("if.swap_arms", SwapArms),
        Operator::new("sort_by.descending_flip", DescendingFlip),
        Operator::new("quant.all_to_any", AllToAny),
        Operator::new("quant.any_to_all", AnyToAll),
    ]
};

/// The attempted sites and the count beyond the attempt cap (R-IR-39).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Mutations {
    /// Attempted sites in catalogue traversal order (R-IR-39).
    pub entries: Vec<Mutation>,
    /// Number of eligible sites beyond the attempt cap (R-IR-39).
    pub omitted: usize,
}

/// One attempted mutation site (R-IR-39).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutation {
    /// JSON Pointer to the edited node, rooted at `/body` (R-IR-39).
    pub path: String,
    /// Frozen token identifying the edit (R-IR-39).
    pub operator: &'static str,
    /// Result of screening the site (R-IR-39).
    pub outcome: Outcome,
}

/// How a mutation site was screened (R-IR-39).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Canonical, fully validated IR with the edited body (R-IR-39).
    Candidate(Box<ValidIr>),
    /// Canonical no-op or repeated candidate (R-IR-39).
    Duplicate,
    /// First occurrence of a candidate the validator rejected (R-IR-39).
    Invalid,
}

/// Enumerates single edits to the locked goal's own body (R-IR-39).
///
/// Validates the baseline and every distinct candidate as complete IR, using the request's goal, call section,
/// and program's source language version. A bad baseline or validator internal error aborts enumeration.
pub fn enumerate(locked: &Goal, request: &Request<'_>) -> Result<Mutations, Diagnostic> {
    enumerate_watched(locked, request, &|| Ok(()))
}

/// Enumerates mutations while polling `poll` during traversal and around candidate validations. A diagnostic from
/// `poll` aborts enumeration without a partial catalogue.
pub fn enumerate_watched(
    locked: &Goal,
    request: &Request<'_>,
    poll: &dyn Fn() -> Result<(), Diagnostic>,
) -> Result<Mutations, Diagnostic> {
    poll()?;
    let request = Request {
        origin: Origin::Complete,
        ..*request
    };
    let canonical = canonical(locked)?;
    let baseline = validate_watched(&canonical, &request, poll)?;
    let baseline = baseline.map_err(|diags| diags.into_iter().next().unwrap_or_else(Diagnostic::internal_error))?;
    if request
        .program
        .goals
        .get(request.goal.0)
        .is_some_and(|goal| goal.kind == GoalKind::Wired)
    {
        return Ok(Mutations::default());
    }
    let mut enumeration = Enumeration {
        catalogue: match request.program.version() {
            LanguageVersion::V03 | LanguageVersion::V04 | LanguageVersion::V05 | LanguageVersion::V06 => CATALOGUE,
        },
        request,
        document: json_value(baseline.goal())?,
        seen: BTreeSet::from([canonical]),
        result: Mutations::default(),
        poll,
    };
    walk_body(&baseline.goal().body, |node, path| -> Result<(), Diagnostic> {
        poll()?;
        for operator in enumeration.catalogue {
            operator.visit(node, path, &mut enumeration)?;
        }
        Ok(())
    })?;
    Ok(enumeration.result)
}

fn validate_watched(
    text: &str,
    request: &Request<'_>,
    poll: &dyn Fn() -> Result<(), Diagnostic>,
) -> Result<Result<ValidIr, Vec<Diagnostic>>, Diagnostic> {
    let validated = validate(text, request);
    if let Err(diags) = &validated
        && let Some(internal) = diags.iter().find(|diag| diag.code == Code::InternalError)
    {
        return Err(internal.clone());
    }
    poll()?;
    Ok(validated)
}

impl Operator {
    const fn new(token: &'static str, edit: Edit) -> Self {
        Self { token, edit }
    }

    fn visit(self, node: &Node, path: &[String], enumeration: &mut Enumeration<'_>) -> Result<(), Diagnostic> {
        match (self.edit, node) {
            (
                Edit::BoolFlip,
                Node::Literal {
                    ty: Type::Boolean {},
                    value,
                },
            ) => {
                let value = value.json().as_bool().ok_or_else(Diagnostic::internal_error)?;
                enumeration.record(path, self.token, || literal(Type::Boolean {}, json!(!value)))
            }
            (
                Edit::NumberToOne | Edit::NumberToZero,
                Node::Literal {
                    ty: Type::Number {},
                    value,
                },
            ) => {
                let Some(Decoded::Number(number)) = value.decoded() else {
                    return Err(Diagnostic::internal_error());
                };
                let from_zero = matches!(self.edit, Edit::NumberToOne);
                if (*number == Number::ZERO) == from_zero {
                    enumeration.record(path, self.token, || {
                        literal(Type::Number {}, json!(u8::from(from_zero)))
                    })?;
                }
                Ok(())
            }
            (Edit::Binary(from, to), Node::BinaryOp { op, left, right }) if from == *op => {
                // Binary nodes carry no inferred operand types. A direct Text annotation settles eligibility.
                let text_literal = |node: &Node| matches!(node, Node::Literal { ty: Type::Text {}, .. });
                if from == BinaryOperator::Add && (text_literal(left) || text_literal(right)) {
                    return Ok(());
                }
                enumeration.record(path, self.token, || Node::BinaryOp {
                    op: to,
                    left: left.clone(),
                    right: right.clone(),
                })
            }
            (Edit::SwapArms, Node::Condition { cond, then, otherwise }) => {
                enumeration.record(path, self.token, || Node::Condition {
                    cond: cond.clone(),
                    then: otherwise.clone(),
                    otherwise: then.clone(),
                })
            }
            (Edit::DescendingFlip, Node::Sort { list, key, descending }) => {
                enumeration.record(path, self.token, || Node::Sort {
                    list: list.clone(),
                    key: key.clone(),
                    descending: !descending,
                })
            }
            (Edit::AllToAny, Node::All { list, func }) => enumeration.record(path, self.token, || Node::Any {
                list: list.clone(),
                func: func.clone(),
            }),
            (Edit::AnyToAll, Node::Any { list, func }) => enumeration.record(path, self.token, || Node::All {
                list: list.clone(),
                func: func.clone(),
            }),
            _ => Ok(()),
        }
    }
}

fn literal(ty: Type, value: Value) -> Node {
    Node::Literal {
        ty,
        value: value.into(),
    }
}

fn json_value(value: &impl Serialize) -> Result<Value, Diagnostic> {
    serde_json::to_value(value).map_err(|error| Diagnostic::internal_error().with_note(error.to_string()))
}

fn canonical(value: &impl Serialize) -> Result<String, Diagnostic> {
    to_canonical_string(value).map_err(|error| Diagnostic::internal_error().with_note(error.to_string()))
}

struct Enumeration<'a> {
    catalogue: &'static [Operator],
    request: Request<'a>,
    document: Value,
    seen: BTreeSet<String>,
    result: Mutations,
    poll: &'a dyn Fn() -> Result<(), Diagnostic>,
}

impl Enumeration<'_> {
    fn record(
        &mut self,
        path: &[String],
        operator: &'static str,
        replacement: impl FnOnce() -> Node,
    ) -> Result<(), Diagnostic> {
        if self.result.entries.len() == MAX_ATTEMPTS {
            self.result.omitted += 1;
            return Ok(());
        }
        let path = pointer(path);
        let outcome = self.screen(&path, replacement())?;
        self.result.entries.push(Mutation {
            path,
            operator,
            outcome,
        });
        Ok(())
    }

    fn screen(&mut self, path: &str, replacement: Node) -> Result<Outcome, Diagnostic> {
        let replacement = json_value(&replacement)?;
        let original = std::mem::replace(
            self.document.pointer_mut(path).ok_or_else(Diagnostic::internal_error)?,
            replacement,
        );
        let candidate = canonical(&self.document);
        *self.document.pointer_mut(path).ok_or_else(Diagnostic::internal_error)? = original;
        let candidate = candidate?;
        if self.seen.contains(&candidate) {
            return Ok(Outcome::Duplicate);
        }
        (self.poll)()?;
        let outcome = match validate_watched(&candidate, &self.request, self.poll)? {
            Ok(valid) => Outcome::Candidate(Box::new(valid)),
            Err(_) => Outcome::Invalid,
        };
        self.seen.insert(candidate);
        Ok(outcome)
    }
}

/// Visits a goal's body in R-IR-39 typed preorder, with its JSON Pointer segments starting at `body`.
pub fn walk_body<'a, E>(body: &'a Node, mut visit: impl FnMut(&'a Node, &[String]) -> Result<(), E>) -> Result<(), E> {
    walk(body, &mut vec!["body".to_owned()], &mut visit)
}

fn walk_child<'a, E>(
    path: &mut Vec<String>,
    keys: &[&str],
    node: &'a Node,
    visit: &mut impl FnMut(&'a Node, &[String]) -> Result<(), E>,
) -> Result<(), E> {
    let depth = path.len();
    path.extend(keys.iter().map(|key| (*key).to_owned()));
    let result = walk(node, path, visit);
    path.truncate(depth);
    result
}

fn walk<'a, E>(
    node: &'a Node,
    path: &mut Vec<String>,
    visit: &mut impl FnMut(&'a Node, &[String]) -> Result<(), E>,
) -> Result<(), E> {
    visit(node, path)?;
    // Child order is the order of their JSON keys and array indices.
    match node {
        Node::Literal { .. } | Node::Input { .. } | Node::Local { .. } | Node::Call(_) => {}
        Node::Record { fields, .. } => {
            for (name, field) in fields {
                walk_child(path, &["fields", name], field, visit)?;
            }
        }
        Node::List { items, .. } => {
            for (index, item) in items.iter().enumerate() {
                walk_child(path, &["items", &index.to_string()], item, visit)?;
            }
        }
        Node::FieldGet { of, .. } => walk_child(path, &["of"], of, visit)?,
        Node::Decode { text, .. } => walk_child(path, &["text"], text, visit)?,
        Node::BinaryOp { left, right, .. } => {
            walk_child(path, &["left"], left, visit)?;
            walk_child(path, &["right"], right, visit)?;
        }
        Node::UnaryOp { arg, .. } => walk_child(path, &["arg"], arg, visit)?,
        Node::Let { bind, body } => {
            for (index, (_, value)) in bind.iter().enumerate() {
                walk_child(path, &["bind", &index.to_string(), "1"], value, visit)?;
            }
            walk_child(path, &["body"], body, visit)?;
        }
        Node::Condition { cond, then, otherwise } => {
            walk_child(path, &["cond"], cond, visit)?;
            walk_child(path, &["else"], otherwise, visit)?;
            walk_child(path, &["then"], then, visit)?;
        }
        Node::Narrow { of, default } => {
            walk_child(path, &["default"], default, visit)?;
            walk_child(path, &["of"], of, visit)?;
        }
        Node::Map { list, func, .. }
        | Node::GroupBy { list, func }
        | Node::Filter { list, func }
        | Node::Find { list, func }
        | Node::All { list, func }
        | Node::Any { list, func } => {
            walk_child(path, &["fn", "body"], &func.body, visit)?;
            walk_child(path, &["list"], list, visit)?;
        }
        Node::ToMap { list, func, .. } => {
            walk_child(path, &["fn", "key"], &func.key, visit)?;
            walk_child(path, &["fn", "value"], &func.value, visit)?;
            walk_child(path, &["list"], list, visit)?;
        }
        Node::MapLit { entries, .. } => {
            for (index, (key, value)) in entries.iter().enumerate() {
                let index = index.to_string();
                walk_child(path, &["entries", &index, "0"], key, visit)?;
                walk_child(path, &["entries", &index, "1"], value, visit)?;
            }
        }
        Node::Reduce { list, init, func } => {
            walk_child(path, &["fn", "body"], &func.body, visit)?;
            walk_child(path, &["init"], init, visit)?;
            walk_child(path, &["list"], list, visit)?;
        }
        Node::Sort { list, key, .. } => {
            walk_child(path, &["key", "body"], &key.body, visit)?;
            walk_child(path, &["list"], list, visit)?;
        }
        Node::Builtin { args, .. } | Node::Effect { args, .. } | Node::Apply { args, .. } => {
            for (index, arg) in args.iter().enumerate() {
                walk_child(path, &["args", &index.to_string()], arg, visit)?;
            }
        }
        Node::LetFn { fns, body } => {
            walk_child(path, &["body"], body, visit)?;
            for (index, function) in fns.iter().enumerate() {
                walk_child(path, &["fns", &index.to_string(), "body"], &function.body, visit)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use velme_sema::hir::{GoalId, Program};
    use velme_sema::{SourceFile, analyze};

    fn boolean_program() -> Program {
        let source = SourceFile::new(
            "screen.velme",
            "goal Probe() -> Boolean:\n    plan: \"Return a flag.\"\n",
        );
        let (program, _) = analyze(&source);
        program.expect("checked fixture")
    }

    fn boolean_enumeration(program: &Program) -> Enumeration<'_> {
        let id = GoalId(0);
        let mut locked = crate::wired_goal(program, id, Vec::new()).expect("goal envelope");
        locked.body = literal(Type::Boolean {}, json!(false));
        Enumeration {
            catalogue: CATALOGUE,
            request: Request {
                program,
                goal: id,
                calls: &[],
                origin: Origin::Complete,
            },
            document: json_value(&locked).expect("fixture JSON"),
            seen: BTreeSet::from([canonical(&locked).expect("canonical fixture")]),
            result: Mutations::default(),
            poll: &|| Ok(()),
        }
    }

    #[test]
    fn catalogue_watchdog_aborts_traversal_and_candidate_screening() {
        let program = boolean_program();
        let enumeration = boolean_enumeration(&program);
        let locked = serde_json::from_value(enumeration.document.clone()).expect("locked goal");
        // A one-node body polls before traversal, before validation and after validation, in that order.
        for expired in [3, 4, 5] {
            let calls = std::cell::Cell::new(0);
            let outcome = enumerate_watched(&locked, &enumeration.request, &|| {
                calls.set(calls.get() + 1);
                if calls.get() == expired {
                    Err(Diagnostic::new(Code::Timeout, Default::default(), "watchdog expired"))
                } else {
                    Ok(())
                }
            });
            assert_eq!(outcome.expect_err("expired catalogue").code, Code::Timeout);
            assert_eq!(calls.get(), expired);
        }
    }

    #[test]
    fn ac_ir_42_a_repeated_candidate_keeps_the_first_occurrence() {
        let program = boolean_program();
        let mut enumeration = boolean_enumeration(&program);

        // Present the same edit twice to the screener. Each current catalogue row edits a different source form.
        let replacement = || literal(Type::Boolean {}, json!(true));
        let first = enumeration.screen("/body", replacement()).expect("first occurrence");
        assert!(matches!(first, Outcome::Candidate(_)));
        let second = enumeration.screen("/body", replacement()).expect("repeat");
        assert_eq!(second, Outcome::Duplicate);
    }

    #[test]
    fn ac_ir_42_replaying_a_rejected_edit_is_duplicate() {
        let program = boolean_program();
        let mut enumeration = boolean_enumeration(&program);

        let replacement = || literal(Type::Number {}, json!(0));
        let first = enumeration.screen("/body", replacement()).expect("first occurrence");
        assert_eq!(first, Outcome::Invalid);
        let second = enumeration
            .screen("/body", replacement())
            .expect("repeat rejected edit");
        assert_eq!(second, Outcome::Duplicate);
    }

    #[test]
    fn ac_ir_42_validator_internal_error_aborts_candidate_screening() {
        let program = boolean_program();
        let mut enumeration = boolean_enumeration(&program);
        let polls = std::cell::Cell::new(0);
        let poll = || {
            polls.set(polls.get() + 1);
            if polls.get() >= 2 {
                Err(Diagnostic::new(Code::Timeout, Default::default(), "watchdog expired"))
            } else {
                Ok(())
            }
        };
        enumeration.poll = &poll;
        // The validator returns an internal error before the next poll would time out.
        enumeration.request.goal = GoalId(1);
        let error = enumeration
            .screen("/body", literal(Type::Boolean {}, json!(true)))
            .expect_err("validator internal error while screening the candidate");
        assert_eq!(error.code, Code::InternalError);
        assert_eq!(polls.get(), 1);

        let locked = serde_json::from_value(enumeration.document.clone()).expect("locked goal");
        polls.set(0);
        let error =
            enumerate_watched(&locked, &enumeration.request, &poll).expect_err("validator internal error on baseline");
        assert_eq!(error.code, Code::InternalError);
        assert_eq!(polls.get(), 1);
    }

    #[test]
    fn ac_ir_42_watchdog_supersedes_ordinary_validation_failures() {
        let program = boolean_program();
        let mut enumeration = boolean_enumeration(&program);
        let mut locked: Goal = serde_json::from_value(enumeration.document.clone()).expect("locked goal");
        locked.body = literal(Type::Number {}, json!(0));
        let error = enumerate(&locked, &enumeration.request).expect_err("invalid baseline");
        assert_eq!(error.code, Code::IRInvalid);

        let polls = std::cell::Cell::new(0);
        let poll = || {
            polls.set(polls.get() + 1);
            if polls.get() >= 2 {
                Err(Diagnostic::new(Code::Timeout, Default::default(), "watchdog expired"))
            } else {
                Ok(())
            }
        };
        let error = enumerate_watched(&locked, &enumeration.request, &poll).expect_err("expired after baseline");
        assert_eq!(error.code, Code::Timeout);
        assert_eq!(polls.get(), 2);

        polls.set(0);
        enumeration.poll = &poll;
        let error = enumeration
            .screen("/body", locked.body)
            .expect_err("expired after rejected candidate");
        assert_eq!(error.code, Code::Timeout);
        assert_eq!(polls.get(), 2);
    }
}
