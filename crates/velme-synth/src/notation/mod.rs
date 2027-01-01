//! Reply notation (`compiler/22` §4.2): text is lowered before the IR trust boundary.

mod hints;
pub(crate) use hints::recipe;
mod escaped;
mod lex;
mod lower;
mod parse;

use std::collections::BTreeMap;

use velme_ir::{Node, Request};

use crate::SynthRequest;

/// The grammar and lowering version (R-SYNTH-55).
pub const GRAMMAR_VERSION: &str = "7";
pub(crate) const PROMPT: &str = include_str!("../../prompts/notation.txt");
pub(crate) const MAX_BYTES: usize = 64 * 1024;

/// A byte range in a notation body (R-SYNTH-59).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Span {
    /// First byte, inclusive.
    pub start: usize,
    /// Last byte, exclusive.
    pub end: usize,
}

impl Span {
    fn through(self, end: Span) -> Self {
        Self {
            start: self.start,
            end: end.end,
        }
    }
}

macro_rules! rules {
    ($( $(#[$doc:meta])* $variant:ident, )*) => {
        /// A notation rejection rule (R-SYNTH-54).
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Rule { $( $(#[$doc])* $variant, )* }

        impl Rule {
            pub(crate) const ALL: &'static [Self] = &[$(Self::$variant),*];
        }
    };
}

rules! {

    /// A forbidden character.
    Character,
    /// Indentation outside an open block.
    Indentation,
    /// A malformed literal.
    Literal,
    /// An unsupported statement.
    Statement,
    /// A block without a terminal return.
    Return,
    /// A reused or reserved binding.
    Binding,
    /// An unsupported operator.
    Operator,
    /// An unsupported expression.
    Expression,
    /// A form with the wrong shape.
    Shape,
    /// A Python builtin outside the catalog.
    PythonBuiltin,
    /// A list without an item type.
    ListType,
    /// A size or nesting cap.
    Limit,
    /// Other invalid syntax.
    Syntax,
    /// A leading `def` without every annotation (grammar 2).
    Annotation,
}

/// One rejection, before IR validation (R-SYNTH-59).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    /// The rule that failed.
    pub rule: Rule,
    /// Where it failed.
    pub span: Span,
    /// The fixed or per-form retry hint.
    pub hint: Option<Box<str>>,
    /// The text `span` points into when it isn't the one sent: an escaped body with one level undone (R-SYNTH-89).
    /// Boxed: every frame of the parser and of lowering holds this type.
    pub text: Option<Box<String>>,
}

impl Rejected {
    fn hint(mut self, text: &str) -> Self {
        self.hint = Some(text.into());
        self
    }
}

/// Notation spans beside the IR, indexed by JSON pointer (R-SYNTH-59).
#[derive(Debug, Clone, Default)]
pub struct Spans {
    places: BTreeMap<String, (Span, Form)>,
    /// What the author wrote where the IR has a reserved name (R-SYNTH-89).
    authored: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) enum Form {
    #[default]
    Other,
    NoneTest,
    Or,
    Split(usize),
    Extremum,
    /// The comparison of a two-value `min` or `max`.
    TwoValues,
    /// The `apply` of a `//` or `%`.
    Operator(&'static str),
    MapIteration,
    RecordItems,
    EnclosingName,
    Isoformat {
        receiver: Span,
        open: Span,
    },
}

impl Spans {
    /// The innermost node at or above `pointer`.
    pub fn at(&self, pointer: &str) -> Option<Span> {
        self.entry(pointer).map(|(span, _)| *span)
    }

    /// The node exactly at `pointer`, without searching its ancestors (R-SYNTH-59).
    pub fn exact(&self, pointer: &str) -> Option<Span> {
        self.places.get(pointer).map(|(span, _)| *span)
    }

    pub(crate) fn entry(&self, pointer: &str) -> Option<&(Span, Form)> {
        let mut at = pointer;
        loop {
            if let Some(found) = self.places.get(at) {
                return Some(found);
            }
            at = at.rsplit_once('/')?.0;
        }
    }

    /// `text`, a diagnostic, with each reserved name it names between backticks as the author wrote it (R-SYNTH-89).
    pub(crate) fn as_written(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find("__v") {
            let (before, from) = rest.split_at(start);
            let digits = from.bytes().skip(3).take_while(u8::is_ascii_digit).count();
            let (name, after) = from.split_at(3 + digits);
            out.push_str(before);
            let whole = before.ends_with('`') && after.starts_with('`');
            out.push_str(self.authored.get(name).filter(|_| whole).map_or(name, String::as_str));
            rest = after;
        }
        out.push_str(rest);
        out
    }
}

/// A lowered body and the places its nodes came from (R-SYNTH-56).
#[derive(Debug)]
pub struct Lowered {
    /// The canonical IR expression.
    pub body: Node,
    /// Source places, never serialized into the IR.
    pub spans: Spans,
    /// The text the spans point into when it isn't the one sent: an escaped body with one level undone (R-SYNTH-89).
    pub text: Option<String>,
}

/// Lowers one notation body deterministically, within the parser and IR caps (R-SYNTH-55).
pub fn lower(text: &str, request: &SynthRequest, ir: &Request<'_>) -> Result<Lowered, Rejected> {
    read(text, request, |text| typed(text, request, ir))
}

/// Lowers before contextual list inference, for checking inference and source-map coverage (R-SYNTH-55).
pub fn lower_untyped(
    text: &str,
    request: &SynthRequest,
    version: velme_sema::LanguageVersion,
) -> Result<Lowered, Rejected> {
    read(text, request, |text| Ok(draft(text, request, version, &[])?.finish()))
}

fn backslash(request: &SynthRequest) -> bool {
    use serde_json::Value;
    fn contains(value: &Value) -> bool {
        match value {
            Value::String(s) => s.contains('\\'),
            Value::Array(items) => items.iter().any(contains),
            Value::Object(fields) => fields.iter().any(|(k, v)| k.contains('\\') || contains(v)),
            _ => false,
        }
    }
    request
        .checks
        .iter()
        .any(|check| check.source.contains(r"\\") || contains(&check.ir))
        || request.examples.iter().any(|example| {
            example.args.iter().any(contains)
                || contains(&example.expected)
                || example.given.iter().any(|given| contains(&given.result))
        })
}

/// `lower` on the body as sent and, only when that is refused, on the body with one level of escaping undone
/// (R-SYNTH-89). When both are refused, the rejection is the one that is about more than the escaping.
fn read(
    text: &str,
    request: &SynthRequest,
    lower: impl Fn(&str) -> Result<Lowered, Rejected>,
) -> Result<Lowered, Rejected> {
    let rejected = match lower(text) {
        Ok(lowered) => return Ok(lowered),
        Err(rejected) => rejected,
    };
    if text.len() > MAX_BYTES {
        return Err(rejected);
    }
    let Some(plain) = escaped::undo(text, text.contains(r"\\n") && backslash(request)) else {
        return Err(double_escaped(text, rejected));
    };
    match lower(&plain.text) {
        Ok(lowered) => Ok(Lowered {
            text: Some(plain.text),
            ..lowered
        }),
        Err(again) if matches!(again.rule, Rule::Character | Rule::Literal) && plain.escaped_within(again.span) => {
            Err(double_escaped(text, rejected))
        }
        Err(again) => Err(Rejected {
            text: Some(Box::new(plain.text)),
            ..again
        }),
    }
}

fn draft<'r>(
    text: &str,
    request: &'r SynthRequest,
    version: velme_sema::LanguageVersion,
    declared: &[&str],
) -> Result<lower::Draft<'r>, Rejected> {
    if text.len() > MAX_BYTES {
        return Err(Rule::Limit.reject(Span::default()));
    }
    let dates = version.features().dates;
    let mut body = parse::body(
        text,
        request.types.iter().map(|t| t.name.clone()).collect(),
        dates,
        version.features().api_json,
    )
    .map_err(|error| error.for_recipe(crate::recipe::Recipe::for_language(version)))?;
    // A function can't have the name of a type of the program, which may be none of the request's; and a diagnostic
    // that names a field is not about a name lowering made.
    let declared = declared.iter().filter(|name| parse::reserved_binding(name));
    body.written.extend(declared.map(|name| (*name).to_owned()));
    lower::body(&body, request, version)
}

fn typed(text: &str, request: &SynthRequest, ir: &Request<'_>) -> Result<Lowered, Rejected> {
    use velme_sema::hir::Type;

    let types = ir.program.types.iter().map(|ty| ty.name.as_str());
    let fields = ir.program.types.iter().flat_map(|ty| &ty.fields);
    let declared: Vec<_> = types
        .chain(fields.map(|field| field.name.as_str()))
        .chain(ir.program.domains.iter().map(|ty| ty.name.as_str()))
        .collect();
    let mut draft = draft(text, request, ir.program.version(), &declared)?;
    let spans = draft.spans();
    let receivers: BTreeMap<_, _> = spans
        .places
        .iter()
        .filter_map(|(path, (_, form))| match form {
            Form::Isoformat { receiver, open } => Some((format!("{path}/args/0"), (*receiver, *open))),
            _ => None,
        })
        .collect();
    let inferred = velme_ir::infer_types(draft.body_mut(), ir, receivers.keys().cloned());
    // Pre-order is the tie breaker, including equal spans of copied chain operands.
    if let Some(span) = inferred
        .untyped
        .iter()
        .filter_map(|p| spans.at(p))
        .min_by_key(|s| s.start)
    {
        return Err(Rule::ListType.reject(span));
    }
    let wrong_receiver = receivers
        .into_iter()
        .filter_map(
            |(path, (receiver, open))| match inferred.types.get(&path).map(Type::widened) {
                Some(Type::Date) => None,
                Some(Type::Text | Type::Number) => {
                    let spelling = text.get(receiver.start..receiver.end).unwrap_or_default();
                    let hint = format!("Use `str({spelling})` for Text or Number");
                    Some(Rule::Expression.reject(open).hint(&hint))
                }
                _ => Some(Rule::Expression.reject(open).hint("`.isoformat()` takes a Date")),
            },
        )
        .min_by_key(|rejected| rejected.span.start);
    if let Some(rejected) = wrong_receiver {
        return Err(rejected);
    }
    draft.rewrite(inferred.rewrites)?;
    Ok(draft.finish())
}

/// A rejected body with no real line break and a literal `\n` in a comment is a double-escaped body: the rejection
/// moves to that `\` with the literal-`\n` hint. Accepted bodies are never touched (D-208, D-211).
fn double_escaped(text: &str, rejected: Rejected) -> Rejected {
    match lex::Lexer::double_escaped_comment(text) {
        Some(at) => Rule::Character
            .reject(Span { start: at, end: at + 1 })
            .hint(hints::LITERAL_NEWLINE_HINT),
        None => rejected,
    }
}

/// A byte offset's 1-based line and scalar-value column (R-SYNTH-59).
pub fn locate(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = text.get(..offset).unwrap_or_default();
    (
        before.bytes().filter(|&c| c == b'\n').count() + 1,
        before.rsplit('\n').next().unwrap_or_default().chars().count() + 1,
    )
}

/// At most three covered lines, each cut to 160 scalar values (R-SYNTH-59).
pub fn quote(text: &str, span: Span) -> Vec<String> {
    let first = locate(text, span.start).0;
    let last = locate(text, span.end.saturating_sub(usize::from(span.end > span.start))).0;
    text.split('\n')
        .skip(first - 1)
        .take((last - first + 1).min(3))
        .map(|line| line.trim_end_matches('\r').chars().take(160).collect())
        .collect()
}
