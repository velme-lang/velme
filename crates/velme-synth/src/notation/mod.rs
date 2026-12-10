//! Reply notation (`compiler/22` §4.2): text is lowered before the IR trust boundary.

mod hints;
#[cfg(any(feature = "provider-anthropic", feature = "provider-ollama", test))]
pub(crate) use hints::recipe;
mod lex;
mod lower;
mod parse;

use std::collections::BTreeMap;

use velme_ir::{Node, Request};

use crate::SynthRequest;

/// The grammar and lowering version (R-SYNTH-55).
pub const GRAMMAR_VERSION: &str = "5";
pub(crate) const PROMPT: &str = include_str!("../../prompts/notation.txt");
const MAX_BYTES: usize = 64 * 1024;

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
            #[cfg(any(feature = "provider-anthropic", feature = "provider-ollama", test))]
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
    pub hint: Option<String>,
}

impl Rejected {
    fn hint(mut self, text: &str) -> Self {
        self.hint = Some(text.to_owned());
        self
    }
}

/// Notation spans beside the IR, indexed by JSON pointer (R-SYNTH-59).
#[derive(Debug, Clone, Default)]
pub struct Spans(BTreeMap<String, (Span, Form)>);

#[derive(Debug, Clone, Default)]
pub(crate) enum Form {
    #[default]
    Other,
    NoneTest,
    Or,
    Split(usize),
    Extremum,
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
        self.0.get(pointer).map(|(span, _)| *span)
    }

    pub(crate) fn entry(&self, pointer: &str) -> Option<&(Span, Form)> {
        let mut at = pointer;
        loop {
            if let Some(found) = self.0.get(at) {
                return Some(found);
            }
            at = at.rsplit_once('/')?.0;
        }
    }
}

/// A lowered body and the places its nodes came from (R-SYNTH-56).
#[derive(Debug)]
pub struct Lowered {
    /// The canonical IR expression.
    pub body: Node,
    /// Source places, never serialized into the IR.
    pub spans: Spans,
}

/// Lowers one notation body deterministically, within the parser and IR caps (R-SYNTH-55).
pub fn lower(text: &str, request: &SynthRequest, ir: &Request<'_>) -> Result<Lowered, Rejected> {
    use velme_sema::hir::Type;

    let mut lowered = lower_untyped(text, request, ir.program.version())?;
    let receivers: BTreeMap<_, _> = lowered
        .spans
        .0
        .iter()
        .filter_map(|(path, (_, form))| match form {
            Form::Isoformat { receiver, open } => Some((format!("{path}/args/0"), (*receiver, *open))),
            _ => None,
        })
        .collect();
    let (untyped, types) = velme_ir::infer_list_types_and_resolve(&mut lowered.body, ir, receivers.keys().cloned());
    // Pre-order is the tie breaker, including equal spans of copied chain operands.
    if let Some(span) = untyped
        .iter()
        .filter_map(|p| lowered.spans.at(p))
        .min_by_key(|s| s.start)
    {
        return Err(double_escaped(text, Rule::ListType.reject(span)));
    }
    let wrong_receiver = receivers
        .into_iter()
        .filter_map(|(path, (receiver, open))| match types.get(&path).map(Type::widened) {
            Some(Type::Date) => None,
            Some(Type::Text | Type::Number) => {
                let spelling = text.get(receiver.start..receiver.end).unwrap_or_default();
                let hint = format!("Use `str({spelling})` for Text or Number");
                Some(Rule::Expression.reject(open).hint(&hint))
            }
            _ => Some(Rule::Expression.reject(open).hint("`.isoformat()` takes a Date")),
        })
        .min_by_key(|rejected| rejected.span.start);
    if let Some(rejected) = wrong_receiver {
        return Err(double_escaped(text, rejected));
    }
    Ok(lowered)
}

/// Lowers before contextual list inference, for checking inference and source-map coverage (R-SYNTH-55).
pub fn lower_untyped(
    text: &str,
    request: &SynthRequest,
    version: velme_sema::LanguageVersion,
) -> Result<Lowered, Rejected> {
    if text.len() > MAX_BYTES {
        return Err(Rule::Limit.reject(Span::default()));
    }
    let dates = version.features().dates;
    parse::body(text, request.types.iter().map(|t| t.name.clone()).collect(), dates)
        .and_then(|body| lower::body(&body, request, dates))
        .map_err(|rejected| double_escaped(text, rejected))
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
