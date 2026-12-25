//! `if` statements that assign, and two-value `min` and `max` (R-SYNTH-89).

use super::{Bin, Built, Expr, Form, Lower, Node, Rejected, Rule, Span, Statement, Type, hints, word};
use crate::notation::lex::Token;
use crate::notation::parse::{Argument, Block};

/// One type only when every branch's is known and the same.
fn same(types: Vec<Option<Type>>) -> Option<Type> {
    let mut types = types.into_iter();
    let first = types.next()??;
    types.all(|ty| ty.as_ref() == Some(&first)).then_some(first)
}

impl Lower<'_> {
    /// Lowers a `Choose` to the bindings it makes, and puts its names in scope.
    #[inline(never)]
    pub(super) fn choose(&mut self, statement: &Statement) -> Result<Vec<(String, Built)>, Rejected> {
        let Statement::Choose {
            names,
            branches,
            otherwise,
            span,
            header,
        } = statement
        else {
            return Err(Rule::Syntax.reject(Span::default()));
        };
        let tokens = first_tokens(branches);
        if let ([_], [token]) = (names.as_slice(), tokens.as_slice()) {
            let (value, ty) = self.choice(statement)?;
            let ir = self.ir_name(token);
            self.scope.insert(word(token), ir.clone(), ty);
            return Ok(vec![(ir, value)]);
        }
        // Several names: the conditions are evaluated once, before any value, and each value is guarded on its own.
        let guard = self.fresh();
        let irs: Vec<String> = tokens.iter().map(|token| self.ir_name(token)).collect();
        let mut conds = Vec::new();
        let mut columns: Vec<Vec<Built>> = irs.iter().map(|_| Vec::new()).collect();
        let mut types: Vec<Vec<Option<Type>>> = irs.iter().map(|_| Vec::new()).collect();
        for (cond, block) in branches {
            conds.push(self.expr(cond)?);
            self.branch_values(block, &irs, &mut columns, &mut types)?;
        }
        if let Some(block) = otherwise {
            self.branch_values(block, &irs, &mut columns, &mut types)?;
        } else {
            for ((name, column), types) in names.iter().zip(&mut columns).zip(&mut types) {
                column.push(self.kept(name, *header)?);
                types.push(self.name_type(name));
            }
        }
        // The one condition itself is read again as each guard: a fault in it is said where it stands.
        let single = if conds.len() == 1 { branches.first() } else { None };
        let read = single.map_or(*span, |(cond, _)| cond.span);
        let mut bindings = vec![(guard.clone(), self.branch_number(conds, *span)?)];
        for ((token, ir), (column, types)) in tokens.iter().zip(irs).zip(columns.into_iter().zip(types)) {
            let mut values = column.into_iter().enumerate().rev();
            let (_, mut value) = values.next().ok_or_else(|| Rule::Syntax.reject(*span))?;
            for (i, then) in values {
                let mut test = self.plain(Node::Local { name: guard.clone() }, read)?;
                if single.is_none() {
                    let number = self.literal(Type::Number {}, i.into(), *span)?;
                    test = self.binary(Bin::Eq, test, number, *span, Form::Other)?;
                }
                value = self.condition(test, then, value, *span)?;
            }
            self.scope.insert(word(token), ir.clone(), same(types));
            bindings.push((ir, value));
        }
        Ok(bindings)
    }

    /// The one condition itself, or the number of the first branch whose condition holds.
    fn branch_number(&mut self, mut conds: Vec<Built>, span: Span) -> Result<Built, Rejected> {
        if conds.len() == 1
            && let Some(cond) = conds.pop()
        {
            return Ok(cond);
        }
        let mut number = self.literal(Type::Number {}, conds.len().into(), span)?;
        for (i, cond) in conds.into_iter().enumerate().rev() {
            let this = self.literal(Type::Number {}, i.into(), span)?;
            number = self.condition(cond, this, number, span)?;
        }
        Ok(number)
    }

    /// One branch's values in order, each seeing the ones before it.
    fn branch_values(
        &mut self,
        block: &Block,
        irs: &[String],
        columns: &mut [Vec<Built>],
        types: &mut [Vec<Option<Type>>],
    ) -> Result<(), Rejected> {
        let mark = self.scope.len();
        for (((statement, ir), column), types) in block.statements.iter().zip(irs).zip(columns).zip(types) {
            let Statement::Assign(name, value) = statement else {
                return Err(Rule::Return.reject(block.span));
            };
            self.check_name(name)?;
            let ty = self.expr_type(value);
            column.push(self.expr(value)?);
            types.push(ty.clone());
            self.scope.insert(word(name), ir.clone(), ty);
        }
        self.scope.truncate(mark);
        Ok(())
    }

    /// The value of an `if` that gives a single name.
    #[inline(never)]
    fn choice(&mut self, statement: &Statement) -> Result<(Built, Option<Type>), Rejected> {
        let Statement::Choose {
            names,
            branches,
            otherwise,
            span,
            header,
        } = statement
        else {
            return Err(Rule::Syntax.reject(Span::default()));
        };
        let mut built = Vec::new();
        let mut types = Vec::new();
        for (cond, block) in branches {
            let cond = self.expr(cond)?;
            let (value, ty) = self.branch_value(block)?;
            built.push((cond, value));
            types.push(ty);
        }
        let mut value = if let Some(block) = otherwise {
            let (value, ty) = self.branch_value(block)?;
            types.push(ty);
            value
        } else {
            let name = names.first().map(String::as_str).unwrap_or_default();
            types.push(self.name_type(name));
            self.kept(name, *header)?
        };
        for (cond, then) in built.into_iter().rev() {
            value = self.condition(cond, then, value, *span)?;
        }
        Ok((value, same(types)))
    }

    fn branch_value(&mut self, block: &Block) -> Result<(Built, Option<Type>), Rejected> {
        match block.statements.first() {
            Some(Statement::Assign(name, value)) => {
                self.check_name(name)?;
                let ty = self.expr_type(value);
                Ok((self.expr(value)?, ty))
            }
            Some(statement @ Statement::Choose { .. }) => self.choice(statement),
            _ => Err(Rule::Return.reject(block.span)),
        }
    }

    /// The value a name keeps when no branch runs: it must have one already.
    fn kept(&mut self, name: &str, header: Span) -> Result<Built, Rejected> {
        if self.scope.contains(name) || self.given(name) {
            return self.name(name, header);
        }
        let hint = hints::MISSING_ELSE_HINT.replace("{name}", name);
        Err(Rule::Return.reject(header).hint(&hint))
    }

    /// `min(a, b)` is `b if b < a else a`, and `max(a, b)` is `b if b > a else a`: a tie gives the first, as in Python.
    #[inline(never)]
    pub(super) fn extremum(&mut self, min: bool, args: &[Argument], span: Span) -> Result<Built, Rejected> {
        let [first, second] = args else {
            return Err(Rule::Shape.reject(span));
        };
        let mut saved = Saved::default();
        let first = self.saved(&first.value, &mut saved)?;
        let second = self.saved(&second.value, &mut saved)?;
        self.pick(min, first, second, saved, span)
    }

    #[inline(never)]
    fn pick(&mut self, min: bool, first: Built, second: Built, saved: Saved, span: Span) -> Result<Built, Rejected> {
        let (then, other) = (self.copy(&second)?, self.copy(&first)?);
        let op = if min { Bin::Lt } else { Bin::Gt };
        let test = self.binary(op, second, first, span, Form::TwoValues)?;
        let value = self.condition(test, then, other, span)?;
        self.with_saved(saved, value, span)
    }

    fn saved(&mut self, value: &Expr, saved: &mut Saved) -> Result<Built, Rejected> {
        let value = self.expr(value)?;
        self.save(value, saved)
    }
}

/// Values bound to reserved names so that each is evaluated once, in order.
#[derive(Default)]
pub(super) struct Saved(Vec<(String, Built)>);

impl Lower<'_> {
    /// A literal or a name read as it is, and anything else through a binding of its own.
    pub(super) fn save(&mut self, value: Built, saved: &mut Saved) -> Result<Built, Rejected> {
        if matches!(
            value.node,
            Node::Literal { .. } | Node::Input { .. } | Node::Local { .. }
        ) {
            return Ok(value);
        }
        let name = self.fresh();
        let read = self.plain(Node::Local { name: name.clone() }, value.places.span)?;
        saved.0.push((name, value));
        Ok(read)
    }

    pub(super) fn with_saved(&mut self, saved: Saved, body: Built, span: Span) -> Result<Built, Rejected> {
        if saved.0.is_empty() {
            return Ok(body);
        }
        self.let_in(saved.0, body, span)
    }
}

/// The names of the first branch where it writes them.
fn first_tokens(branches: &[(Expr, Block)]) -> Vec<&Token> {
    let Some((_, block)) = branches.first() else {
        return Vec::new();
    };
    match block.statements.as_slice() {
        [Statement::Choose { branches, .. }] => first_tokens(branches),
        statements => statements
            .iter()
            .filter_map(|statement| match statement {
                Statement::Assign(name, _) => Some(name),
                _ => None,
            })
            .collect(),
    }
}
