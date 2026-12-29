//! A JSON value as a Velme literal (R-DRAFT-12): the inverse of `language/11` §10.

use std::fmt::{self, Write as _};

use serde::Serialize;
use serde_json::Value as Json;
use velme_builtins::Value;
use velme_check::{Membership, Refused};
use velme_diagnostics::{Code, Diagnostic, InputStep};
use velme_ir::{Versions, decode_value};
use velme_sema::hir::{Goal, Program, Type};

use super::marks::is_hidden;

/// Why a value has no literal at a type. The value is the user's, so the message may quote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiteralError {
    /// `VL0902` for a value that doesn't fit, `VL0204` for one outside its domain, or a limit's own code.
    pub code: Code,
    /// The part of the value it is about.
    pub path: Vec<InputStep>,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for LiteralError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for LiteralError {}

/// Writes literals for the types of one checked program.
#[derive(Debug)]
pub struct Literals<'p> {
    program: &'p Program,
    membership: Membership,
    versions: Versions,
}

impl<'p> Literals<'p> {
    /// For examples of `goal` in `program`, whose source is `source`.
    pub fn new(program: &'p Program, goal: &Goal, source: &str) -> Result<Self, Diagnostic> {
        Ok(Literals {
            program,
            membership: Membership::new(program, source)?,
            versions: Versions::select(program.version(), &goal.effects),
        })
    }

    /// `value` as a literal of `ty`, a type of the program an input or result can have. Reading it back at `ty` gives
    /// the same value.
    pub fn write(&self, ty: &Type, value: &Json) -> Result<String, LiteralError> {
        let decoded = decode_value(value, ty, self.program).map_err(|error| LiteralError {
            code: error.code(),
            message: error.problem.to_string(),
            path: error.path,
        })?;
        let mut out = String::new();
        self.push(ty, &decoded, &mut Vec::new(), &mut out)?;
        Ok(out)
    }

    fn push(&self, ty: &Type, value: &Value, path: &mut Vec<InputStep>, out: &mut String) -> Result<(), LiteralError> {
        match (ty, value) {
            (Type::Domain(id, base), value) => {
                self.membership
                    .member(self.versions, *id, value)
                    .map_err(|refused| match refused {
                        Refused::Outside(outside) => LiteralError {
                            code: Code::TypeMismatch,
                            path: path.clone(),
                            message: format!("this value isn't a `{}`: {}", outside.domain, outside.reason),
                        },
                        Refused::Stopped(failure) => LiteralError {
                            code: failure.code(),
                            path: path.clone(),
                            message: "checking this value took too long or failed".to_owned(),
                        },
                    })?;
                self.push(base, value, path, out)
            }
            (Type::Optional(_), Value::Nothing) => {
                out.push_str("nothing");
                Ok(())
            }
            (Type::Optional(inner), value) => self.push(inner, value, path, out),
            (Type::Number, Value::Number(number)) => write!(out, "{number}").map_err(|_| internal(path)),
            (Type::Text, Value::Text(value)) => {
                out.push_str(&text(value));
                Ok(())
            }
            (Type::Date, Value::Date(date)) => write!(out, "\"{date}\"").map_err(|_| internal(path)),
            (Type::Boolean, Value::Boolean(value)) => {
                out.push_str(if *value { "true" } else { "false" });
                Ok(())
            }
            (Type::List(element), Value::List(items)) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    path.push(InputStep::Index(i));
                    self.push(element, item, path, out)?;
                    path.pop();
                }
                out.push(']');
                Ok(())
            }
            (Type::Record(id), Value::Record(record)) => {
                let declared = self.program.record(*id).ok_or_else(|| internal(path))?;
                out.push_str(&declared.name);
                out.push('(');
                for (i, (field, (name, value))) in declared.fields.iter().zip(&record.fields).enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let _ = write!(out, "{name}: ");
                    path.push(InputStep::Field(name.to_string()));
                    self.push(&field.ty, value, path, out)?;
                    path.pop();
                }
                out.push(')');
                Ok(())
            }
            // A map is never in a signature (D-213), and `decode_value` gave a value of `ty`.
            _ => Err(internal(path)),
        }
    }
}

fn internal(path: &[InputStep]) -> LiteralError {
    LiteralError {
        code: Code::InternalError,
        path: path.to_vec(),
        message: "Velme can't write this value".to_owned(),
    }
}

/// `value` as a Text literal (`language/10` R-SYN-07), with every character that wouldn't show escaped.
pub(super) fn text(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if is_escaped(c) => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Whether a literal shows `c` as an escape: a control character, a separator an editor may break a line at, a bidi
/// control, or a character that shows as nothing.
pub(super) fn is_escaped(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') || velme_diagnostics::is_bidi_control(c) || is_hidden(c)
}
