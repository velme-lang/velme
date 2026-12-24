//! Conditions, checks and call arguments with names instead of ids, for a host to put into words (R-DRAFT-09).

use serde::Serialize;
use velme_diagnostics::Diagnostic;
use velme_sema::hir::{self, BinaryOp, Binding, DATE_FIELDS, Goal, Program, Quantifier, UnaryOp};

use super::types::Types;
use super::{Call, Each, ItemId, TypedName};
use crate::request::{one_line, text, without_comments};

/// A typed expression.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Expr {
    /// What it is.
    #[serde(flatten)]
    pub kind: ExprKind,
    /// Its type, as a place in [`super::Draft::types`].
    #[serde(rename = "type")]
    pub ty: usize,
}

/// A named value: a record's field, or an argument by the name of its input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldValue {
    /// The name.
    pub name: String,
    /// The value.
    pub value: Expr,
}

/// The forms of [`Expr`]. `x.length` is the built-in `length`, as everywhere in Velme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExprKind {
    /// A number, signed, as its exact decimal text.
    Number {
        /// The text.
        text: String,
    },
    /// A text.
    Text {
        /// The decoded text.
        value: String,
    },
    /// A date, `YYYY-MM-DD`.
    Date {
        /// The date.
        value: String,
    },
    /// `true` or `false`.
    Boolean {
        /// The value.
        value: bool,
    },
    /// `nothing`.
    Nothing,
    /// An input of the goal.
    Input {
        /// Its name.
        name: String,
    },
    /// The answer of an earlier line of the `call` block.
    Binding {
        /// The line's name.
        name: String,
    },
    /// The item of a `for` line.
    Item {
        /// Its name.
        name: String,
    },
    /// The goal's result.
    Result,
    /// The value a type's condition is about.
    Value,
    /// The variable of an `every` or `some` around it.
    Variable {
        /// Its name.
        name: String,
    },
    /// A built-in function.
    Builtin {
        /// Its name in `language/14`.
        name: String,
        /// Its arguments.
        args: Vec<Expr>,
    },
    /// The JSON in a text read as a type, or nothing.
    DecodeJson {
        /// The text.
        text: Box<Expr>,
        /// The type it is read as, as a place in [`super::Draft::types`].
        target: usize,
    },
    /// A record.
    Record {
        /// Its type's name.
        name: String,
        /// Every field, in declaration order.
        fields: Vec<FieldValue>,
    },
    /// A list.
    List {
        /// Its items.
        items: Vec<Expr>,
    },
    /// A field of a record or a date.
    Field {
        /// What has it.
        of: Box<Expr>,
        /// Its name.
        name: String,
    },
    /// A field of every record of a list, as a list.
    EachField {
        /// The list.
        of: Box<Expr>,
        /// The field's name.
        name: String,
    },
    /// `-x` or `not x`.
    Unary {
        /// The operator.
        op: UnaryOp,
        /// What it applies to.
        of: Box<Expr>,
    },
    /// `a op b`.
    Binary {
        /// The operator.
        op: BinaryOp,
        /// Its left side.
        left: Box<Expr>,
        /// Its right side.
        right: Box<Expr>,
    },
    /// `x is empty`.
    IsEmpty {
        /// What is tested.
        of: Box<Expr>,
        /// `is not empty`.
        negated: bool,
    },
    /// `x is whole`.
    IsWhole {
        /// What is tested.
        of: Box<Expr>,
        /// `is not whole`.
        negated: bool,
    },
    /// `if a then b`.
    If {
        /// The condition.
        condition: Box<Expr>,
        /// What must hold when it does.
        then: Box<Expr>,
    },
    /// `every x in xs has p`, or `some`.
    Quantified {
        /// Which.
        quantifier: Quantifier,
        /// The variable.
        variable: String,
        /// The list.
        list: Box<Expr>,
        /// What must hold of the variable.
        has: Box<Expr>,
    },
}

/// `name: ty`.
pub(super) fn typed(types: &mut Types<'_>, name: &str, ty: &hir::Type) -> Result<TypedName, Diagnostic> {
    Ok(TypedName {
        name: name.to_owned(),
        ty: types.place(ty)?,
    })
}

/// A check of `goal`.
pub(super) fn in_goal<'p>(
    program: &'p Program,
    types: &mut Types<'p>,
    goal: &'p Goal,
    e: &'p hir::Expr,
) -> Result<Expr, Diagnostic> {
    Scope {
        program,
        types,
        goal: Some(goal),
        item: None,
        variables: Vec::new(),
    }
    .expr(e)
}

/// The condition of a type.
pub(super) fn in_type<'p>(program: &'p Program, types: &mut Types<'p>, e: &'p hir::Expr) -> Result<Expr, Diagnostic> {
    Scope {
        program,
        types,
        goal: None,
        item: None,
        variables: Vec::new(),
    }
    .expr(e)
}

/// The `call` lines of `goal`, whose source is `source`.
pub(super) fn calls<'p>(
    program: &'p Program,
    types: &mut Types<'p>,
    goal: &'p Goal,
    source: &str,
) -> Result<Vec<Call>, Diagnostic> {
    let bindings = goal.bindings.iter();
    bindings.map(|b| call(program, types, goal, source, b)).collect()
}

fn call<'p>(
    program: &'p Program,
    types: &mut Types<'p>,
    goal: &'p Goal,
    source: &str,
    binding: &'p Binding,
) -> Result<Call, Diagnostic> {
    let callee = program
        .goals
        .get(binding.callee.0)
        .ok_or_else(Diagnostic::internal_error)?;
    let mut scope = Scope {
        program,
        types,
        goal: Some(goal),
        item: None,
        variables: Vec::new(),
    };
    let each = match &binding.each {
        Some(each) => {
            let list = scope.expr(&each.list)?;
            scope.item = Some(&each.item);
            Some(Each {
                item: each.item.clone(),
                list,
            })
        }
        None => None,
    };
    let args = callee.params.iter().zip(&binding.args);
    Ok(Call {
        name: binding.name.clone(),
        goal: ItemId::of_goal(binding.callee.0),
        callee: callee.name.clone(),
        each,
        args: args
            .map(|(param, arg)| scope.named(&param.name, arg))
            .collect::<Result<_, _>>()?,
        source: one_line(&without_comments(text(source, binding.span)?)),
    })
}

/// The texts, dates and numbers written in `e`, decoded.
pub(super) fn values(e: &hir::Expr) -> Vec<String> {
    let (mut found, mut pending) = (Vec::new(), vec![e]);
    while let Some(e) = pending.pop() {
        match &e.kind {
            hir::ExprKind::Text { value } | hir::ExprKind::Date { value, .. } => found.push(value.clone()),
            hir::ExprKind::Number { text } => found.push(text.clone()),
            _ => pending.extend(e.children()),
        }
    }
    found
}

/// The names an expression can use.
struct Scope<'t, 'p> {
    program: &'p Program,
    types: &'t mut Types<'p>,
    goal: Option<&'p Goal>,
    item: Option<&'p str>,
    /// Of the quantifiers around it, the outermost first.
    variables: Vec<&'p str>,
}

impl<'p> Scope<'_, 'p> {
    fn named(&mut self, name: &str, e: &'p hir::Expr) -> Result<FieldValue, Diagnostic> {
        Ok(FieldValue {
            name: name.to_owned(),
            value: self.expr(e)?,
        })
    }

    fn boxed(&mut self, e: &'p hir::Expr) -> Result<Box<Expr>, Diagnostic> {
        self.expr(e).map(Box::new)
    }

    fn all(&mut self, items: &'p [hir::Expr]) -> Result<Vec<Expr>, Diagnostic> {
        items.iter().map(|e| self.expr(e)).collect()
    }

    /// The name of field `index` of `ty`, a record or a date, whatever narrows it.
    fn field(&self, ty: &hir::Type, index: usize) -> Option<String> {
        match ty {
            hir::Type::Optional(inner) | hir::Type::Domain(_, inner) => self.field(inner, index),
            hir::Type::Date => DATE_FIELDS.get(index).map(|name| (*name).to_owned()),
            hir::Type::Record(id) => Some(self.program.record(*id)?.fields.get(index)?.name.clone()),
            _ => None,
        }
    }

    fn expr(&mut self, e: &'p hir::Expr) -> Result<Expr, Diagnostic> {
        use hir::ExprKind as Hir;
        let missing = Diagnostic::internal_error;
        let kind = match &e.kind {
            Hir::Number { text } => ExprKind::Number { text: text.clone() },
            Hir::Text { value } => ExprKind::Text { value: value.clone() },
            Hir::Date { value, .. } => ExprKind::Date { value: value.clone() },
            Hir::Bool { value } => ExprKind::Boolean { value: *value },
            Hir::Nothing => ExprKind::Nothing,
            Hir::Input { index } => {
                let param = self.goal.and_then(|goal| goal.params.get(*index));
                ExprKind::Input {
                    name: param.ok_or_else(missing)?.name.clone(),
                }
            }
            Hir::Binding { index } => {
                let binding = self.goal.and_then(|goal| goal.bindings.get(*index));
                ExprKind::Binding {
                    name: binding.ok_or_else(missing)?.name.clone(),
                }
            }
            Hir::Item => ExprKind::Item {
                name: self.item.ok_or_else(missing)?.to_owned(),
            },
            Hir::Result => ExprKind::Result,
            Hir::Value => ExprKind::Value,
            Hir::Var { depth } => ExprKind::Variable {
                name: (*self.variables.get(*depth).ok_or_else(missing)?).to_owned(),
            },
            Hir::Builtin { name, args } => ExprKind::Builtin {
                name: (*name).to_owned(),
                args: self.all(args)?,
            },
            Hir::Decode { text, target } => ExprKind::DecodeJson {
                text: self.boxed(text)?,
                target: self.types.place(target)?,
            },
            Hir::Record { record, fields } => {
                let record = self.program.record(*record).ok_or_else(missing)?;
                ExprKind::Record {
                    name: record.name.clone(),
                    fields: record
                        .fields
                        .iter()
                        .zip(fields)
                        .map(|(def, value)| self.named(&def.name, value))
                        .collect::<Result<_, _>>()?,
                }
            }
            Hir::List { items } => ExprKind::List {
                items: self.all(items)?,
            },
            Hir::Field { base, field } => ExprKind::Field {
                name: self.field(&base.ty, *field).ok_or_else(missing)?,
                of: self.boxed(base)?,
            },
            Hir::Project { base, field } => {
                let mut list = &base.ty;
                while let hir::Type::Optional(inner) = list {
                    list = inner;
                }
                let hir::Type::List(element) = list else {
                    return Err(missing());
                };
                ExprKind::EachField {
                    name: self.field(element, *field).ok_or_else(missing)?,
                    of: self.boxed(base)?,
                }
            }
            Hir::Unary { op, operand } => match (op, &operand.kind) {
                (UnaryOp::Neg, Hir::Number { text }) => ExprKind::Number {
                    text: format!("-{text}"),
                },
                _ => ExprKind::Unary {
                    op: *op,
                    of: self.boxed(operand)?,
                },
            },
            Hir::Binary { op, lhs, rhs } => ExprKind::Binary {
                op: *op,
                left: self.boxed(lhs)?,
                right: self.boxed(rhs)?,
            },
            Hir::IsEmpty { operand, negated } => ExprKind::IsEmpty {
                of: self.boxed(operand)?,
                negated: *negated,
            },
            Hir::IsWhole { operand, negated } => ExprKind::IsWhole {
                of: self.boxed(operand)?,
                negated: *negated,
            },
            Hir::If { condition, then } => ExprKind::If {
                condition: self.boxed(condition)?,
                then: self.boxed(then)?,
            },
            Hir::Quantified {
                quantifier,
                var,
                collection,
                body,
            } => {
                let list = self.boxed(collection)?;
                self.variables.push(var);
                let has = self.boxed(body)?;
                self.variables.pop();
                ExprKind::Quantified {
                    quantifier: *quantifier,
                    variable: var.clone(),
                    list,
                    has,
                }
            }
        };
        Ok(Expr {
            kind,
            ty: self.types.place(&e.ty)?,
        })
    }
}
