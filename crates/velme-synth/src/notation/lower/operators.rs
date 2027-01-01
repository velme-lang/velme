//! `//` and `%` (R-SYNTH-89): each is one function of the body's `letfn`, so a use is an `apply` that evaluates both
//! operands once, left first, and costs one node.

use super::{Built, Form, LocalFn, Lower, Places, Rejected, Rule, Span};
use crate::notation::parse;

/// `a / b` is rounded, so a quotient just under a whole number can become it. Only then is the quotient's floor 1 too
/// much, and the sign of the remainder tells. The remainder is taken on whole numbers: `w` is the longer fraction of the
/// two operands plus 2 characters, and both are scaled by that power of ten. A product of whole numbers is exact or
/// `VL0602`, so the result is exact or an error. The last line only ends the text the way every body ends.
const FLOOR_DIVISION: &str = "\
def f(a: Number, b: Number) -> Number:
    q = a / b
    n = floor(q)
    if q != n: return n
    u = len(to_text(a - floor(a)))
    v = len(to_text(b - floor(b)))
    w = v if v > u else u
    s = 1 if w == 1 else pow(10, w - 2)
    y = b * s
    m = a * s - n * y
    return n - 1 if m != 0 and (m < 0) != (y < 0) else n
return 0
";

const REMAINDER: &str = "\
def f(a: Number, b: Number) -> Number:
    n = floor(a / b)
    u = len(to_text(a - floor(a)))
    v = len(to_text(b - floor(b)))
    w = v if v > u else u
    s = 1 if w == 1 else pow(10, w - 2)
    y = b * s
    m = a * s - n * y
    return (m + y if m != 0 and (m < 0) != (y < 0) else m) / s
return 0
";

/// The operator that needs a function, if `op` is one.
pub(super) fn named(op: &str) -> Option<&'static str> {
    match op {
        "//" => Some("//"),
        "%" => Some("%"),
        _ => None,
    }
}

impl Lower<'_> {
    #[inline(never)]
    pub(super) fn operator(
        &mut self,
        op: &'static str,
        left: Built,
        right: Built,
        span: Span,
    ) -> Result<Built, Rejected> {
        let name = if let Some((_, name, _)) = self.operators.iter().find(|(known, ..)| *known == op) {
            name.clone()
        } else {
            let name = self.standing_for(op);
            self.operators.push((op, name.clone(), span));
            name
        };
        let mut built = self.apply_built(&name, vec![left, right], span)?;
        built.places.form = Form::Operator(op);
        Ok(built)
    }

    /// The function of `op`, called `name`; every node of it stands at the operator's first use.
    pub(super) fn operator_function(
        &mut self,
        op: &'static str,
        name: String,
        span: Span,
    ) -> Result<(LocalFn, Places), Rejected> {
        let text = if op == "%" { REMAINDER } else { FLOOR_DIVISION };
        let body = parse::body(text, Vec::new(), false, false)?;
        let function = body.functions.first().ok_or_else(|| Rule::Syntax.reject(span))?;
        self.own = true;
        let built = self.function(function);
        self.own = false;
        let (mut func, mut places) = built?;
        func.name = name;
        let mut stack = vec![&mut places];
        while let Some(place) = stack.pop() {
            place.span = span;
            stack.extend(place.children.iter_mut().map(|(_, child)| child));
        }
        Ok((func, places))
    }
}
