//! Grammar 5's syntactic Date forms and their canonical IR.

use std::collections::BTreeMap;

use super::{Argument, Built, Expr, ExprKind, Form, Lower, Node, Rejected, Rule, Span, Type, hints};
use velme_builtins::DatePattern;

/// `timedelta(…)` or `relativedelta(…)` as written, unless a local `def` of that name makes it an ordinary call.
fn delta_form<'a>(expr: &'a Expr, functions: &BTreeMap<String, Type>) -> Option<(&'a str, &'a [Argument])> {
    match expr.kind.as_ref() {
        ExprKind::Call(name, args)
            if matches!(name.as_str(), "timedelta" | "relativedelta") && !functions.contains_key(name) =>
        {
            Some((name, args))
        }
        _ => None,
    }
}

fn keyword(args: &[Argument]) -> Option<&str> {
    let [arg] = args else { return None };
    arg.name.as_ref().map(super::word)
}

fn delta_hint(name: &str, args: &[Argument]) -> &'static str {
    match (name, keyword(args)) {
        ("timedelta", Some("hours" | "minutes" | "seconds" | "milliseconds" | "microseconds")) => {
            hints::DATE_NO_TIME_HINT
        }
        ("timedelta", None) if matches!(args, [arg] if arg.name.is_none()) => hints::DATE_DELTA_POSITIONAL_HINT,
        ("relativedelta", Some("day")) => hints::DATE_MONTH_END_HINT,
        _ => hints::DATE_DELTA_SHAPE_HINT,
    }
}

fn check_pattern(pattern: &Expr, parsing: bool) -> Result<(), Rejected> {
    if matches!(pattern.kind.as_ref(), ExprKind::Text(text) if DatePattern::new(text, parsing).is_some()) {
        return Ok(());
    }
    Err(Rule::Expression.reject(pattern.span).hint(hints::DATE_PATTERN_HINT))
}

impl Lower<'_> {
    pub(super) fn delta_call<'a>(&self, expr: &'a Expr) -> Option<(&'a str, &'a [Argument])> {
        delta_form(expr, &self.functions)
    }

    /// `hint`, which names a velme/0.4 builtin, under velme/0.4; under velme/0.3 (D-248) the grammar-4 behaviour is
    /// a rejection that sends the goal to the language it needs (P6d2 fix 9).
    fn gated(&self, hint: &'static str) -> &'static str {
        if self.dates { hint } else { hints::DATE_NEEDS_04_HINT }
    }

    pub(super) fn unsupported_call(&self, name: &str, args: &[Argument], span: Span) -> Rejected {
        let hint = match (name, keyword(args)) {
            ("datetime", _) => hints::DATE_NO_TIME_HINT,
            ("timedelta", Some("days" | "weeks")) => self.gated(hints::DATE_DELTA_COMPARE_HINT),
            _ => self.delta_hint(name, args),
        };
        Rule::Expression.reject(span).hint(hint)
    }

    fn delta_hint(&self, name: &str, args: &[Argument]) -> &'static str {
        match delta_hint(name, args) {
            hints::DATE_MONTH_END_HINT => self.gated(hints::DATE_MONTH_END_HINT),
            hint => hint,
        }
    }

    pub(super) fn add_delta(
        &mut self,
        left: Built,
        name: &str,
        args: &[Argument],
        subtract: bool,
        delta_span: Span,
        span: Span,
    ) -> Result<Built, Rejected> {
        let (builtin, weeks) = match (name, keyword(args)) {
            ("timedelta", Some("days")) => ("add_days", false),
            ("timedelta", Some("weeks")) => ("add_days", true),
            ("relativedelta", Some("months")) => ("add_months", false),
            ("relativedelta", Some("years")) => ("add_years", false),
            _ => return Err(Rule::Expression.reject(delta_span).hint(self.delta_hint(name, args))),
        };
        let [arg] = args else {
            return Err(Rule::Expression.reject(delta_span));
        };
        let mut amount = self.expr(&arg.value)?;
        if weeks {
            let seven = self.literal(Type::Number {}, 7.into(), delta_span)?;
            amount = self.binary(super::Bin::Mul, seven, amount, delta_span, super::Form::Other)?;
        }
        if subtract {
            amount = self.unary(super::Un::Neg, amount, delta_span)?;
        }
        self.builtin(builtin, vec![left, amount], span)
    }

    fn namespace<'a>(&self, base: &'a Expr) -> Option<&'a str> {
        let ExprKind::Name(name) = base.kind.as_ref() else {
            return None;
        };
        if self.scope.contains(name)
            || self.request.signature.params.iter().any(|p| p.name == *name)
            || self.request.locals.iter().any(|p| p.name == *name)
            || self.functions.contains_key(name)
            || self.in_function && self.enclosing.contains_key(name)
        {
            return None;
        }
        Some(name)
    }

    pub(super) fn date_field(&mut self, base: &Expr, field: &str, end: Span) -> Result<Option<Built>, Rejected> {
        let span = base.span.through(end);
        if field == "days"
            && base.grouped
            && let ExprKind::Chain(first, ops) = base.kind.as_ref()
            && let Some(((op, right), prefix)) = ops.split_last()
            && op == "-"
            && self.delta_call(right).is_none()
        {
            let left = self.chain(first, prefix, base.span)?;
            let saved = match left.node {
                Node::Literal { .. } | Node::Input { .. } | Node::Local { .. } => None,
                _ => Some(self.fresh()),
            };
            let right = self.expr(right)?;
            return match saved {
                Some(name) => {
                    let left_span = left.places.span;
                    self.builtin_with_saved_last_arg("days_between", name, left, vec![right], left_span, span)
                }
                None => self.builtin("days_between", vec![right, left], span),
            }
            .map(Some);
        }
        if let ExprKind::Call(name, args) = base.kind.as_ref()
            && name == "relativedelta"
            && !self.functions.contains_key(name)
            && matches!((field, args.as_slice()), ("months" | "years", [a, b]) if a.name.is_none() && b.name.is_none())
        {
            let hint = self.gated(if field == "years" {
                hints::DATE_YEARS_BETWEEN_HINT
            } else {
                hints::DATE_MONTHS_BETWEEN_HINT
            });
            return Err(Rule::Expression.reject(span).hint(hint));
        }
        if matches!(self.namespace(base), Some("datetime"))
            || self.date_name("date") && self.namespace(base) == Some("date")
        {
            return Err(Rule::Expression.reject(span).hint(self.gated(hints::DATE_PARSE_HINT)));
        }
        Ok(None)
    }

    pub(super) fn date_method(
        &mut self,
        base: &Expr,
        name: &str,
        args: &[Argument],
        open: Span,
        span: Span,
    ) -> Result<Built, Rejected> {
        let rejected = || Rule::Expression.reject(open);
        match (self.namespace(base), name) {
            (Some("date"), "strptime") => {
                if !self.dates {
                    return Err(rejected().hint(hints::DATE_NEEDS_04_HINT));
                }
                return self.strptime(args, span, open);
            }
            (Some("date"), _) if self.date_name("date") => match name {
                "today" if args.is_empty() => return self.builtin("today", Vec::new(), span),
                _ => return Err(rejected().hint(self.gated(hints::DATE_PARSE_HINT))),
            },
            (Some("datetime"), "now" | "utcnow") | (Some("time"), "time") => {
                let hint = if self.dates {
                    hints::DATE_CLOCK_HINT
                } else {
                    hints::DATE_CLOCK_03_HINT
                };
                return Err(rejected().hint(hint));
            }
            (Some("calendar"), "monthrange") => {
                return Err(rejected().hint(self.gated(hints::DATE_MONTHRANGE_HINT)));
            }
            (Some("datetime"), "strptime") => {
                let (_, pattern) = self.strptime_args(args, open)?;
                let hint = match pattern.kind.as_ref() {
                    ExprKind::Text(value) if DatePattern::new(value, true).is_some() => {
                        self.gated(hints::DATE_STRPTIME_HINT)
                    }
                    _ => hints::DATE_PATTERN_HINT,
                };
                return Err(rejected().hint(hint));
            }
            (Some("datetime"), _) => return Err(rejected().hint(self.gated(hints::DATE_PARSE_HINT))),
            _ => {}
        }
        match (name, args) {
            ("date", [])
                if let ExprKind::DateMethod(receiver, method, parse_args, parse_open) = base.kind.as_ref()
                    && method == "strptime"
                    && self.namespace(receiver) == Some("datetime") =>
            {
                self.strptime(parse_args, span, *parse_open)
            }
            ("weekday", []) => {
                let value = self.expr(base)?;
                self.builtin("weekday", vec![value], span)
            }
            ("isoformat", []) => {
                if !self.dates {
                    return Err(rejected().hint(hints::DATE_NEEDS_04_HINT));
                }
                let value = self.expr(base)?;
                let mut call = self.builtin("to_text", vec![value], span)?;
                call.places.form = Form::Isoformat {
                    receiver: base.span,
                    open,
                };
                Ok(call)
            }
            ("strftime", [pattern]) if pattern.name.is_none() => {
                check_pattern(&pattern.value, false)?;
                let value = self.expr(base)?;
                let pattern = self.expr(&pattern.value)?;
                self.builtin("format_date", vec![value, pattern], span)
            }
            ("strftime", _) => Err(rejected().hint(hints::DATE_PATTERN_HINT)),
            ("isoweekday", _) => Err(rejected().hint(self.gated(hints::DATE_ISOWEEKDAY_HINT))),
            _ => Err(rejected()),
        }
    }

    fn strptime(&mut self, args: &[Argument], span: Span, open: Span) -> Result<Built, Rejected> {
        let (text, pattern) = self.strptime_args(args, open)?;
        check_pattern(pattern, true)?;
        let text = self.expr(text)?;
        let pattern = self.expr(pattern)?;
        self.builtin("parse_date", vec![text, pattern], span)
    }

    pub(super) fn check_date_call(&self, name: &str, args: &[Argument], span: Span) -> Result<(), Rejected> {
        if name == "$replace_day" {
            return Err(Rule::Expression.reject(span).hint(self.gated(hints::DATE_REPLACE_HINT)));
        }
        if self.date_name(name)
            && name == "parse_date"
            && let [arg] = args
            && arg.name.is_none()
            && matches!(arg.value.kind.as_ref(), ExprKind::Text(text)
                if text.split_once('T').is_some_and(|(day, time)| iso_day(day) && !time.is_empty()))
        {
            return Err(Rule::Expression.reject(arg.value.span).hint(hints::DATE_TIMESTAMP_HINT));
        }
        Ok(())
    }
}

impl Lower<'_> {
    fn strptime_args<'a>(&self, args: &'a [Argument], open: Span) -> Result<(&'a Expr, &'a Expr), Rejected> {
        match args {
            [text, pattern] if text.name.is_none() && pattern.name.is_none() => Ok((&text.value, &pattern.value)),
            _ => Err(Rule::Expression.reject(open).hint(self.gated(hints::DATE_PARSE_HINT))),
        }
    }
}

fn iso_day(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(i, byte)| {
            if matches!(i, 4 | 7) {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
}
