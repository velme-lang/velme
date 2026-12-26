//! A body escaped twice (R-SYNTH-89): a reply whose `body` string holds the JSON escapes as text.

use super::Span;
use super::lex::{FPart, Kind, Lexer};

/// A body with one level of escaping undone.
pub(super) struct Plain {
    pub text: String,
    escapes: Vec<Escape>,
}

/// One escape undone: where its character starts in the new text, and whether a Text that holds the escape as it was
/// sent means the same as one that holds the character.
struct Escape {
    at: usize,
    same: bool,
}

/// Try the whole JSON string first. Some providers escape only the line breaks between statements.
pub(super) fn undo(text: &str) -> Option<Plain> {
    if text.contains(['\n', '\r']) || !text.contains('\\') {
        return None;
    }
    json_string(text).or_else(|| lines(text))
}

fn ambiguous(bytes: &[u8]) -> bool {
    bytes
        .windows(3)
        .any(|w| matches!(w, [b'\\', b'\\', b'n' | b't' | b'r' | b'u' | b'"' | b'\\']))
}

fn lines(text: &str) -> Option<Plain> {
    if !text.contains("\\n") {
        return None;
    }
    let mut lexer = Lexer::new(text);
    let mut plain = Plain {
        text: String::with_capacity(text.len()),
        escapes: Vec::new(),
    };
    let mut from = 0;
    loop {
        let token = lexer.next_token(true).ok()?;
        let Span { start, end } = token.span;
        match token.kind {
            Kind::End => break,
            Kind::Newline if start < end => {
                plain.text.push_str(text.get(from..start)?);
                plain.escapes.push(Escape {
                    at: plain.text.len(),
                    same: false,
                });
                plain.text.push('\n');
                from = end;
            }
            // Leave out the closing quote. A backslash at the end of a Text isn't followed by a quote in it.
            Kind::Text(_) | Kind::FString(_) if ambiguous(text.as_bytes().get(start..end - 1)?) => return None,
            _ => {}
        }
    }
    plain.text.push_str(text.get(from..)?);
    (!plain.escapes.is_empty()).then_some(plain)
}

/// A JSON string's inside with an escape outside a Text and no ambiguous single-quoted Text.
fn json_string(text: &str) -> Option<Plain> {
    let plain = decode(text)?;
    let mut lexer = Lexer::new(&plain.text);
    let mut inside = 0;
    loop {
        let Ok(token) = lexer.next() else {
            if plain.escapes.last().is_some_and(|escape| escape.at >= lexer.begun) {
                return None;
            }
            break;
        };
        // An f-string's expressions are code, not Text.
        let (prefix, parts) = match &token.kind {
            Kind::End => break,
            Kind::Text(_) => (0, [].as_slice()),
            Kind::FString(parts) => (1, parts.as_slice()),
            _ => continue,
        };
        if plain.text.as_bytes().get(token.span.start + prefix) == Some(&b'\'') {
            let code = |escape: &Escape| {
                parts.iter().any(|part| match part {
                    FPart::Expression(code, start, _) => (*start..start + code.len()).contains(&escape.at),
                    FPart::Text(_) => false,
                })
            };
            for escape in plain.within(token.span).iter().filter(|escape| !code(escape)) {
                if !escape.same {
                    return None;
                }
                inside += 1;
            }
        }
    }
    (inside < plain.escapes.len()).then_some(plain)
}

impl Plain {
    fn within(&self, span: Span) -> &[Escape] {
        let start = self.escapes.partition_point(|escape| escape.at < span.start);
        let end = self.escapes.partition_point(|escape| escape.at < span.end);
        self.escapes.get(start..end).unwrap_or_default()
    }

    /// Whether an escape was undone in `span` or straight after it, as a line break that ends a Text early is.
    pub fn escaped_within(&self, span: Span) -> bool {
        !self
            .within(Span {
                start: span.start,
                end: span.end + 1,
            })
            .is_empty()
    }
}

/// The JSON string whose inside is `text`.
fn decode(text: &str) -> Option<Plain> {
    let mut plain = Plain {
        text: String::with_capacity(text.len()),
        escapes: Vec::new(),
    };
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '"' || c.is_ascii_control() {
            return None;
        }
        if c != '\\' {
            plain.text.push(c);
            continue;
        }
        let escape = chars.next()?;
        let decoded = match escape {
            '"' | '\\' | '/' => escape,
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => unicode(&mut chars)?,
            _ => return None,
        };
        plain.escapes.push(Escape {
            at: plain.text.len(),
            // `\"` and `\uXXXX` say the same in a Text; a syntax character would not stay one character of it.
            same: escape == '"' || (escape == 'u' && !decoded.is_ascii()),
        });
        plain.text.push(decoded);
    }
    Some(plain)
}

/// The character after `\u`: 4 hex digits, or a surrogate pair.
fn unicode(chars: &mut std::str::Chars<'_>) -> Option<char> {
    fn unit(chars: &mut std::str::Chars<'_>) -> Option<u32> {
        (0..4).try_fold(0, |code, _| Some(code * 16 + chars.next()?.to_digit(16)?))
    }
    let first = unit(chars)?;
    if !(0xd800..0xdc00).contains(&first) {
        return char::from_u32(first);
    }
    if chars.next() != Some('\\') || chars.next() != Some('u') {
        return None;
    }
    let second = unit(chars).filter(|unit| (0xdc00..0xe000).contains(unit))?;
    char::from_u32(0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00))
}
