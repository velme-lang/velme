//! Lexer and layout pass (`language/10` §2, §3): characters → tokens, with `INDENT`/`DEDENT`/`NEWLINE` and
//! `plan: |` block scalars resolved here so the parser sees a context-free token stream.

use velme_diagnostics::{Code, Diagnostic, Span, is_bidi_control};

use crate::token::{Punct, Token, TokenKind, Unit};
use crate::{Keyword, SourceFile};

/// Indentation width a tab counts for while recovering from `VL0103`.
const TAB_RECOVERY_WIDTH: usize = 4;

/// The whitespace D-21 trims from the end of each plan line: space and tab only.
const TRAILING_WHITESPACE: [char; 2] = [' ', '\t'];

/// Lexes a whole file (`language/10` §2–§3). Always returns a token stream; problems are diagnostics (R-SYN-19).
pub fn lex(file: &SourceFile) -> (Vec<Token>, Vec<Diagnostic>) {
    lex_source(file, false).stream
}

pub(crate) struct Lexed {
    pub stream: (Vec<Token>, Vec<Diagnostic>),
    pub modern: bool,
    pub names_modern: bool,
    pub hints: Vec<(usize, Hint)>,
}

pub(crate) fn lex_source(file: &SourceFile, modern: bool) -> Lexed {
    let (lines, lone_cr) = split_lines(&file.text);
    let mut lexer = Lexer {
        text: &file.text,
        lines,
        tokens: Vec::new(),
        diags: lone_cr.into_iter().collect(),
        indents: vec![Level {
            width: 0,
            alias: None,
            body: Body::Other,
        }],
        context: Context::default(),
        modern,
        names_modern: false,
    };
    lexer.run();
    Lexed {
        stream: (lexer.tokens, lexer.diags),
        modern: lexer.modern,
        names_modern: lexer.names_modern,
        hints: lexer.context.hints,
    }
}

/// Quotes pieces of one source text on one line each, for messages. The text is lexed once, however many pieces are
/// quoted.
#[derive(Debug)]
pub struct OneLine<'a> {
    text: &'a str,
    /// The tokens that hold text, in source order.
    tokens: Vec<Span>,
}

impl<'a> OneLine<'a> {
    /// Lexes `text`, whatever errors it has.
    pub fn new(text: &'a str) -> Self {
        let (tokens, _) = lex_source(&SourceFile::new("", text), true).stream;
        // Layout tokens hold no text.
        let tokens = tokens.iter().map(|t| t.span).filter(|t| t.start != t.end).collect();
        OneLine { text, tokens }
    }

    /// The text at `span`: a line end becomes a space, with the comment before it dropped. What a text literal holds
    /// stays as written, a `#` included.
    pub fn quote(&self, span: Span) -> String {
        let mut line = String::new();
        let mut last = None;
        let first = self.tokens.partition_point(|token| token.start < span.start);
        let inside = self.tokens.iter().skip(first).take_while(|token| token.end <= span.end);
        for token in inside {
            let gap = last.and_then(|end| self.text.get(end..token.start)).unwrap_or_default();
            line.push_str(if gap.contains(['\n', '\r']) { " " } else { gap });
            line.push_str(self.text.get(token.start..token.end).unwrap_or_default());
            last = Some(token.end);
        }
        line
    }
}

/// A declaration or condition's source text without its comments (`compiler/22` R-SYNTH-60, R-SYNTH-92): tokenized by
/// the lexer so `#` inside `"…"` or `'…'` survives, trailing comments and blank/comment-only lines are dropped, and
/// leading indentation is kept.
pub fn without_comments(text: &str) -> String {
    let (lines, _) = split_lines(text);
    let (tokens, _) = lex_source(&SourceFile::new("", text), true).stream;
    let mut kept = Vec::new();
    let mut cursor = 0;
    for line in lines {
        let mut last_end = None;
        while let Some(token) = tokens.get(cursor) {
            if token.span.start >= line.end {
                break;
            }
            if token.span.start < token.span.end && token.span.start >= line.start && token.span.end <= line.end {
                last_end = Some(token.span.end);
            }
            cursor += 1;
        }
        if let Some(end) = last_end
            && let Some(code) = text.get(line.start..end)
        {
            kept.push(code);
        }
    }
    kept.join("\n")
}

/// One physical line: byte range of its content, without the `\n` or `\r\n` that ends it (R-SYN-02).
#[derive(Debug, Clone, Copy)]
struct Line {
    start: usize,
    end: usize,
}

/// Splits `text` into lines. A lone `\r` is `VL0101` (R-SYN-02); it still ends the line, so a file saved with
/// old-style line endings is reported once and otherwise read as intended. A leading BOM is skipped, and offsets stay
/// file bytes (R-SYN-01, D-75).
fn split_lines(text: &str) -> (Vec<Line>, Option<Diagnostic>) {
    let mut lines = Vec::new();
    let mut lone_cr = None;
    let mut start = if text.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let end = match c {
            '\n' => i + 1,
            '\r' if chars.peek().is_some_and(|&(_, next)| next == '\n') => {
                chars.next();
                i + 2
            }
            '\r' => {
                lone_cr.get_or_insert(i);
                i + 1
            }
            _ => continue,
        };
        lines.push(Line { start, end: i });
        start = end;
    }
    if start < text.len() {
        lines.push(Line { start, end: text.len() });
    }
    let diag = lone_cr.map(|at| {
        Diagnostic::new(
            Code::UnexpectedToken,
            Span::new(at, at + 1),
            "I didn't expect a carriage return here — lines should end with a normal line break.",
        )
        .with_help("save the file with `\\n` or `\\r\\n` line endings")
    });
    (lines, diag)
}

/// Visual width of leading whitespace; a tab (already an error) advances to the next multiple of 4.
fn width_of(ws: &str) -> usize {
    ws.chars().fold(0, |w, c| {
        if c == '\t' {
            (w / TAB_RECOVERY_WIDTH + 1) * TAB_RECOVERY_WIDTH
        } else {
            w + 1
        }
    })
}

/// A character of a word: what a name is lexed from. Non-ASCII letters are read into the word so that the whole word
/// gets one error (D-76) rather than one per letter.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `c` can start a token, or is whitespace or a comment; anything else is part of a run of unexpected
/// characters, reported once (D-76).
fn starts_token(c: char, modern: bool) -> bool {
    matches!(c, ' ' | '\t' | '#' | '"') || (modern && c == '\'') || is_word_char(c) || Punct::single(c).is_some()
}

/// One level of the indentation stack.
#[derive(Clone, Copy)]
struct Level {
    width: usize,
    /// A second width whose lines are siblings at this level, set during recovery: the level's width before a line
    /// joined it between two widths (D-76), or the guessed width of a tab line placed here (`VL0103`).
    alias: Option<usize>,
    body: Body,
}

struct Lexer<'a> {
    text: &'a str,
    lines: Vec<Line>,
    tokens: Vec<Token>,
    diags: Vec<Diagnostic>,
    /// Indentation stack (R-SYN-09); never empty, bottom is 0.
    indents: Vec<Level>,
    context: Context,
    modern: bool,
    names_modern: bool,
}

impl<'a> Lexer<'a> {
    fn line_text(&self, line: Line) -> &'a str {
        self.slice(line.start, line.end)
    }

    /// The text from byte `start` to `end`; empty if that isn't a range of the text.
    fn slice(&self, start: usize, end: usize) -> &'a str {
        self.text.get(start..end).unwrap_or_default()
    }

    /// The character at byte `pos`, if it starts before `end`.
    fn char_at(&self, pos: usize, end: usize) -> Option<char> {
        self.slice(pos, end).chars().next()
    }

    /// `VL0103` for the tab at byte `at` in layout whitespace (R-SYN-08, D-67).
    fn tab_indentation(&mut self, at: usize) {
        self.error(
            Code::TabIndentation,
            Span::new(at, at + 1),
            "Please indent with spaces, not tabs.",
            "replace the tab with spaces",
        );
    }

    fn push(&mut self, kind: TokenKind, span: Span) {
        self.tokens.push(Token { kind, span });
    }

    fn error(&mut self, code: Code, span: Span, message: impl Into<String>, help: impl Into<String>) {
        self.diags.push(Diagnostic::new(code, span, message).with_help(help));
    }

    fn run(&mut self) {
        let mut i = 0;

        while let Some(&line) = self.lines.get(i) {
            i += 1;
            let text = self.line_text(line);
            let ws_len = text.len() - text.trim_start_matches([' ', '\t']).len();
            let rest = text.get(ws_len..).unwrap_or_default();
            if rest.is_empty() || rest.starts_with('#') {
                self.lint_bidi(rest, Span::new(line.start + ws_len, line.end), "comment");
                continue; // R-SYN-10: blank and comment-only lines produce no tokens.
            }
            let ws = text.get(..ws_len).unwrap_or_default();
            if let Some(tab) = ws.find('\t') {
                self.tab_indentation(line.start + tab);
            }
            let content_start = line.start + ws_len;
            let candidate = self.tokens.is_empty();
            // An unclosed bracket must not swallow the rest of the file: a declaration at column 0 ends it.
            let declaration =
                (self.context.brackets.is_empty() || ws_len == 0) && Context::starts_declaration(rest, self.modern);
            if !self.context.brackets.is_empty() && declaration {
                self.context.brackets.clear();
                self.push(TokenKind::Newline, Span::new(content_start, content_start));
            }
            if self.context.brackets.is_empty() {
                self.layout(width_of(ws), ws.contains('\t'), line.start, content_start);
            }
            let first_token = self.tokens.len();
            if self.context.brackets.is_empty() {
                self.context.start = first_token;
            }
            self.lex_line(content_start, line.end);
            // Inspect only the header tokens. A lone CR can already be in diags for a later line.
            if candidate
                && let Some([language, tail @ ..]) = self.tokens.get(first_token..)
                && language.kind == TokenKind::Keyword(Keyword::Language)
            {
                let colon = tail.first().is_some_and(|t| t.kind == TokenKind::Punct(Punct::Colon));
                if let Some([name, slash, version, extra @ ..]) = tail.get(usize::from(colon)..)
                    && slash.kind == TokenKind::Punct(Punct::Slash)
                    && let (TokenKind::Name(name), TokenKind::Number(version)) = (&name.kind, &version.kind)
                    && name == "velme"
                    && version == "0.6"
                {
                    self.names_modern = true;
                    self.modern |= first_token == 0
                        && colon
                        && extra.is_empty()
                        && self
                            .slice(line.end, self.text.len())
                            .strip_prefix('\r')
                            .is_none_or(|tail| tail.starts_with('\n'))
                        && !self
                            .diags
                            .iter()
                            .any(|d| d.is_error() && (line.start..=line.end).contains(&d.span.start));
                }
            }

            let body = self.indents.last().map_or(Body::Other, |l| l.body);
            let plan = if self.modern {
                self.context
                    .classify(&mut self.tokens, first_token, body, self.text, declaration)
            } else {
                // D-412: even a suffix opened a scalar, and only bracket depth mattered.
                let line_tokens = self.tokens.get(first_token..).unwrap_or_default();
                for token in line_tokens {
                    match token.kind {
                        TokenKind::Punct(Punct::LParen | Punct::LBracket) => self.context.brackets.push(Bracket::Group),
                        TokenKind::Punct(Punct::RParen | Punct::RBracket) => {
                            self.context.brackets.pop();
                        }
                        _ => {}
                    }
                }
                scalar(line_tokens)
            };
            if self.context.brackets.is_empty() {
                self.push(TokenKind::Newline, Span::new(line.end, line.end));
                if let Some(start) = plan {
                    let plan_col = width_of(self.slice(line.start, start));
                    i = self.block_scalar(i, plan_col, line.end);
                }
            }
        }
        let end = self.text.len();
        if !self.context.brackets.is_empty() {
            self.push(TokenKind::Newline, Span::new(end, end));
        }
        while self.indents.len() > 1 {
            self.indents.pop();
            self.push(TokenKind::Dedent, Span::new(end, end));
        }
    }

    /// R-SYN-09: compare the line's width with the indentation stack. A line indented with a tab (`tab`) already has
    /// `VL0103`, so its width is only a guess: it goes where the line above says it should, with no second error.
    fn layout(&mut self, width: usize, tab: bool, line_start: usize, content_start: usize) {
        let at = Span::new(content_start, content_start);
        let top = self.indents.last().copied().unwrap_or(Level {
            width: 0,
            alias: None,
            body: Body::Other,
        });
        let opens_block = self
            .tokens
            .iter()
            .rev()
            .nth(1)
            .is_some_and(|t| t.kind == TokenKind::Punct(Punct::Colon));
        if tab && opens_block && width <= top.width {
            self.indents.push(Level {
                width: top.width + TAB_RECOVERY_WIDTH,
                alias: Some(width),
                body: self.context.next,
            });
            self.push(TokenKind::Indent, at);
            return;
        }
        // A sibling at the width this level had before a line joined it, or at a tab line's guessed width, unless the
        // line above opened a block; a line with spaces is exact, so it matches a tab alias (never deeper) only by width.
        if !opens_block && top.alias == Some(width) && (tab || width > top.width) {
            return;
        }
        if width > top.width {
            if !opens_block && tab {
                return;
            }
            self.indents.push(Level {
                width,
                alias: None,
                body: self.context.next,
            });
            self.push(TokenKind::Indent, at);
            return;
        }
        // A tab line stops at the level whose guessed width it matches.
        while let Some(&level) = self.indents.last()
            && width < level.width
            && !(tab && level.alias == Some(width))
        {
            let outer = self
                .indents
                .len()
                .checked_sub(2)
                .and_then(|i| self.indents.get(i))
                .map(|level| level.width);
            if outer.is_some_and(|outer| outer < width) {
                if tab {
                    return;
                }
                // Between two levels: the line stays in the block it came from, at its own width, so the lines after
                // it parse as intended and the mistake is reported once (D-76).
                if let Some(top) = self.indents.last_mut() {
                    *top = Level {
                        width,
                        alias: Some(top.width),
                        body: top.body,
                    };
                }
                self.error(
                    Code::InconsistentIndentation,
                    Span::new(line_start, content_start),
                    "This line's indentation doesn't line up with the lines above it.",
                    "indent it exactly as far as the line it belongs with",
                );
                return;
            }
            self.indents.pop();
            self.push(TokenKind::Dedent, at);
        }
    }

    /// Consumes the block scalar starting at line `first`; returns the index of the first line after it.
    /// R-SYN-12, D-21 normalization, D-67 edge cases, D-73 content column.
    fn block_scalar(&mut self, first: usize, plan_col: usize, pipe_end: usize) -> usize {
        // The content of each line, from the content column on; `None` for a blank line.
        let mut content: Vec<Option<Line>> = Vec::new();
        // D-73: the first content line's indentation.
        let mut column = None;
        let mut next = first;
        while let Some(&line) = self.lines.get(next) {
            let text = self.line_text(line);
            let ws_len = text.len() - text.trim_start_matches([' ', '\t']).len();
            if ws_len == text.len() {
                content.push(None);
                next += 1;
                continue;
            }
            let spaces = text.len() - text.trim_start_matches(' ').len();
            let width = width_of(text.get(..ws_len).unwrap_or_default());
            if width <= plan_col {
                break;
            }
            let col = *column.get_or_insert(if spaces > plan_col { spaces } else { width });
            let start = if spaces >= col {
                col
            } else if spaces < ws_len {
                // D-67: a tab before the content column is layout whitespace, so VL0103; keep the line as content.
                self.tab_indentation(line.start + spaces);
                ws_len
            } else {
                // D-73: deeper than `plan` but shallower than the text above; keep it as content.
                self.error(
                    Code::InconsistentIndentation,
                    Span::new(line.start, line.start + spaces),
                    "This line is indented less than the plan text above it.",
                    "indent it as far as the plan's first line, or no further than `plan` to end the plan",
                );
                spaces
            };
            content.push(Some(Line {
                start: line.start + start,
                end: line.end,
            }));
            next += 1;
        }
        while content.last().is_some_and(Option::is_none) {
            content.pop(); // D-67: trailing blank lines are dropped.
        }
        let lines: Vec<&str> = content
            .iter()
            .map(|line| line.map_or("", |line| self.line_text(line).trim_end_matches(TRAILING_WHITESPACE)))
            .collect();
        let span = match (content.iter().flatten().next(), content.iter().flatten().last()) {
            (Some(first), Some(last)) => Span::new(first.start, last.end),
            _ => Span::new(pipe_end, pipe_end),
        };
        let text = lines.join("\n");
        self.lint_bidi(&text, span, "text");
        self.push(TokenKind::BlockText(text), span);
        next
    }

    /// R-SYN-22: bidi control characters in text or a comment are a lint warning (D-69). `what` names which.
    fn lint_bidi(&mut self, s: &str, span: Span, what: &str) {
        if let Some(c) = s.chars().find(|&c| is_bidi_control(c)) {
            self.error(
                Code::LintWarning,
                span,
                format!(
                    "This {what} contains an invisible character (U+{:04X}) that can make it look different from \
                     what Velme reads.",
                    u32::from(c)
                ),
                "remove the invisible character",
            );
        }
    }

    /// Lexes the tokens of one line from `start` to `end` (comments dropped, R-SYN-04).
    fn lex_line(&mut self, start: usize, end: usize) {
        let mut pos = start;
        while let Some(c) = self.char_at(pos, end) {
            let from = pos;
            pos += c.len_utf8();
            match c {
                ' ' | '\t' => {}
                '#' => {
                    self.lint_bidi(self.slice(from, end), Span::new(from, end), "comment");
                    return;
                }
                '"' => pos = self.text_literal(from, end),
                '\'' if self.modern => pos = self.text_literal(from, end),
                c if c.is_ascii_digit() => pos = self.number(from, end),
                c if is_word_char(c) => {
                    pos = self.scan_while(pos, end, is_word_char);
                    self.word(Span::new(from, pos));
                }
                c => {
                    let double = self
                        .text
                        .get(from..from + 2)
                        .and_then(|s| Punct::DOUBLE.iter().find(|(d, _)| *d == s));
                    let punct = match double {
                        Some(&(_, p)) => {
                            pos = from + 2;
                            Some(p)
                        }
                        None => Punct::single(c),
                    };
                    match punct {
                        Some(p) => {
                            self.push(TokenKind::Punct(p), Span::new(from, pos));
                        }
                        None => {
                            // D-76: a run of characters Velme can't read is one error.
                            pos = self.scan_while(pos, end, |c| !starts_token(c, self.modern));
                            let run = self.slice(from, pos);
                            self.diags.push(Diagnostic::new(
                                Code::UnexpectedToken,
                                Span::new(from, pos),
                                format!("I didn't expect `{run}` here."),
                            ));
                        }
                    }
                }
            }
        }
    }

    /// A word: a keyword, a name, or a name with letters outside ASCII (`VL0101`, then read as a name so parsing
    /// continues; D-76).
    fn word(&mut self, span: Span) {
        let word = self.slice(span.start, span.end);
        let kind = match Keyword::from_word(word) {
            Some(kw) => TokenKind::Keyword(kw),
            None => TokenKind::Name(word.to_owned()),
        };
        if !word.is_ascii() {
            self.error(
                Code::UnexpectedToken,
                span,
                format!("I can't use `{word}` as a name."),
                "names use the letters a–z and A–Z, digits and `_` in this version of Velme",
            );
        }
        self.push(kind, span);
    }

    fn scan_while(&self, mut pos: usize, end: usize, pred: impl Fn(char) -> bool) -> usize {
        while let Some(c) = self.char_at(pos, end) {
            if !pred(c) {
                break;
            }
            pos += c.len_utf8();
        }
        pos
    }

    /// `NUMBER` (§2.1): digits, optional `.digits`, `_` only between digits, then a `UNIT` if one follows with no
    /// space. Returns the end offset.
    fn number(&mut self, from: usize, end: usize) -> usize {
        let is_part = |c: char| c.is_ascii_digit() || c == '_';
        let mut pos = self.scan_while(from, end, is_part);
        let rest = self.slice(pos, end);
        if rest.starts_with('.') && rest.chars().nth(1).is_some_and(|c| c.is_ascii_digit()) {
            pos = self.scan_while(pos + 1, end, is_part);
        }
        let text = self.slice(from, pos).to_owned();
        let bytes = text.as_bytes();
        let misplaced = bytes.iter().enumerate().any(|(i, &b)| {
            b == b'_'
                && !(i > 0
                    && bytes.get(i - 1).is_some_and(u8::is_ascii_digit)
                    && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        });
        if misplaced {
            self.error(
                Code::UnexpectedToken,
                Span::new(from, pos),
                "A `_` in a number must sit between two digits.",
                format!("write `{}`", text.replace('_', "")),
            );
        }
        self.push(TokenKind::Number(text), Span::new(from, pos));
        let word_end = self.scan_while(pos, end, is_word_char);
        match Unit::from_word(self.slice(pos, word_end)) {
            Some(unit) => {
                self.push(TokenKind::Unit(unit), Span::new(pos, word_end));
                word_end
            }
            None => pos,
        }
    }

    /// `TEXT` (§2.3, R-SYN-07). `from` is the opening quote; returns the end offset.
    fn text_literal(&mut self, from: usize, end: usize) -> usize {
        let quote = self.char_at(from, end).unwrap_or('"');
        let mut value = String::new();
        let mut pos = from + 1;
        loop {
            let Some(c) = self.char_at(pos, end) else {
                self.error(
                    Code::UnterminatedText,
                    Span::new(from, end),
                    format!("This text starts with `{quote}` but never ends."),
                    format!("add a `{quote}` at the end of the text"),
                );
                break;
            };
            let at = pos;
            pos += c.len_utf8();
            match c {
                c if c == quote => break,
                '\\' => pos = self.escape(at, end, &mut value),
                c => value.push(c),
            }
        }
        let span = Span::new(from, pos);
        self.lint_bidi(&value, span, "text");
        self.push(TokenKind::Text(value), span);
        pos
    }

    /// One escape starting at the backslash `at`; appends its character and returns the end offset.
    fn escape(&mut self, at: usize, end: usize, value: &mut String) -> usize {
        let rest = self.slice(at + 1, end);
        let Some(c) = rest.chars().next() else { return at + 1 }; // a trailing `\` leaves the text unterminated.
        let simple = match c {
            '"' => Some(c),
            '\'' if self.modern => Some(c),
            '\\' => Some('\\'),
            'n' => Some('\n'),
            't' => Some('\t'),
            _ => None,
        };
        if let Some(ch) = simple {
            value.push(ch);
            return at + 2;
        }
        if let Some(body) = rest.strip_prefix("u{") {
            let hex_len = body.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(body.len());
            let closed = body.get(hex_len..).is_some_and(|s| s.starts_with('}'));
            let len = 2 + hex_len + usize::from(closed);
            let span = Span::new(at, at + 1 + len);
            let decoded = body
                .get(..hex_len)
                .filter(|h| closed && (1..=6).contains(&h.len()))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .and_then(char::from_u32);
            match decoded {
                Some(ch) => value.push(ch),
                None => {
                    let written = self.slice(span.start, span.end).to_owned();
                    self.error(
                        Code::UnexpectedToken,
                        span,
                        format!("`{written}` isn't a character Velme knows."),
                        "write `\\u{…}` with 1 to 6 hex digits naming a Unicode character",
                    );
                }
            }
            return span.end;
        }
        let span = Span::new(at, at + 1 + c.len_utf8());
        self.diags.push(unknown_escape(c, span));
        span.end
    }
}

/// `\c` where `c` makes no escape (R-SYN-07). Below `velme/0.6` that includes `\'`.
pub(crate) fn unknown_escape(c: char, span: Span) -> Diagnostic {
    Diagnostic::new(
        Code::UnexpectedToken,
        span,
        format!("`\\{c}` isn't an escape Velme knows."),
    )
    .with_help("use `\\\"`, `\\\\`, `\\n`, `\\t` or `\\u{…}`, or write `\\\\` for a backslash")
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Body {
    Record,
    Goal,
    Bindings,
    Examples,
    Given,
    #[default]
    Other,
}

pub(crate) enum Hint {
    Word(Keyword),
    Alias,
    Quote,
}

#[derive(Default)]
struct Context {
    start: usize,
    next: Body,
    brackets: Vec<Bracket>,
    hints: Vec<(usize, Hint)>,
}

enum Bracket {
    Constructor,
    Positional,
    Group,
    List,
    Parameters,
}

fn scalar(tokens: &[Token]) -> Option<usize> {
    let [.., plan, colon, pipe] = tokens else { return None };
    (plan.kind == TokenKind::Keyword(Keyword::Plan)
        && colon.kind == TokenKind::Punct(Punct::Colon)
        && pipe.kind == TokenKind::Punct(Punct::Pipe))
    .then_some(plan.span.start)
}

impl Context {
    // A logical line can span physical lines. Resolve a constructor argument only at
    // its colon, including when the word and colon are on different lines.
    fn classify(
        &mut self,
        tokens: &mut [Token],
        first: usize,
        body: Body,
        text: &str,
        declaration: bool,
    ) -> Option<usize> {
        use TokenKind as T;
        let line = tokens.get_mut(self.start..)?;
        let offset = first - self.start;
        let head = |n: usize| line.get(n).map(|t| &t.kind);
        let goal = declaration && head(0) == Some(&T::Keyword(Keyword::Goal));
        let record = declaration && !goal && head(2) != Some(&T::Punct(Punct::Assign));
        // A misindented goal may be followed by its plan at the same width.
        let plan = if offset == 0 && line.len() == 3 && (body == Body::Goal || self.next == Body::Goal) {
            scalar(line)
        } else {
            None
        };
        if offset == 0 {
            self.next = if goal {
                Body::Goal
            } else if record {
                Body::Record
            } else if body == Body::Record {
                Body::Other
            } else {
                match head(0) {
                    Some(T::Keyword(Keyword::Examples)) => Body::Examples,
                    Some(T::Keyword(Keyword::Call | Keyword::When | Keyword::Otherwise)) => Body::Bindings,
                    _ if body == Body::Examples => Body::Given,
                    _ => Body::Other,
                }
            };
            if body == Body::Record && !declaration && plan.is_none() {
                let alias = matches!(head(1), Some(T::Name(n)) if n == "as") && matches!(head(2), Some(T::Text(_)));
                if alias || head(1) == Some(&T::Punct(Punct::Colon)) {
                    self.field(line.first_mut());
                    if alias && let Some(token) = line.get(1) {
                        self.hints.push((token.span.start, Hint::Alias));
                    }
                }
            }
        }
        for i in offset..line.len() {
            let Some((before, tail)) = line.split_at_mut_checked(i) else {
                continue;
            };
            let Some(token) = tail.first_mut() else { continue };
            let prev = before.last().map(|t| &t.kind);
            if prev == Some(&T::Punct(Punct::Dot)) {
                self.field(Some(token));
            }
            match &token.kind {
                T::Punct(Punct::LParen) => {
                    let outer = self.brackets.is_empty();
                    let positional = outer
                        && match body {
                            Body::Bindings => matches!(
                                before.iter().rev().nth(1).map(|t| &t.kind),
                                Some(T::Punct(Punct::Assign | Punct::Colon))
                            ),
                            Body::Examples => i == 2,
                            Body::Given => i == 1,
                            _ => false,
                        };
                    self.brackets.push(if goal && i == 2 {
                        Bracket::Parameters
                    } else if positional {
                        Bracket::Positional
                    } else if matches!(prev, Some(T::Name(_))) {
                        Bracket::Constructor
                    } else {
                        Bracket::Group
                    });
                }
                T::Punct(Punct::LBracket) => self.brackets.push(Bracket::List),
                T::Punct(Punct::RParen | Punct::RBracket) => {
                    self.brackets.pop();
                }
                T::Punct(Punct::Colon)
                    if matches!(self.brackets.last(), Some(Bracket::Constructor))
                        && matches!(
                            before.iter().rev().nth(1).map(|t| &t.kind),
                            Some(T::Punct(Punct::LParen | Punct::Comma))
                        ) =>
                {
                    self.field(before.last_mut());
                }
                T::Text(_)
                    if text
                        .get(token.span.start..token.span.end)
                        .is_some_and(|t| t.starts_with('\'') && t.ends_with('\'')) =>
                {
                    self.hints.push((token.span.start, Hint::Quote));
                    self.hints.push((token.span.end - 1, Hint::Quote));
                }
                _ => {}
            }
        }
        plan
    }

    fn field(&mut self, token: Option<&mut Token>) {
        if let Some(token) = token
            && let TokenKind::Keyword(word) = token.kind
        {
            self.hints.push((token.span.start, Hint::Word(word)));
            token.kind = TokenKind::Name(word.as_str().to_owned());
        }
    }

    /// At a line boundary, distinguish a declaration from a word field, including an aliased one.
    /// A declaration can itself be named `as` when no quoted key follows it.
    fn starts_declaration(rest: &str, modern: bool) -> bool {
        let Some(after) = rest.strip_prefix("type").or_else(|| rest.strip_prefix("goal")) else {
            return false;
        };
        if after.starts_with(is_word_char) {
            return false;
        }
        if !modern {
            return true;
        }
        let after = after.trim_start_matches([' ', '\t']);
        let name = after.split(|c| !is_word_char(c)).next().unwrap_or_default();
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && Keyword::from_word(name).is_none_or(Keyword::is_reserved)
            && !(name == "as" && after[2..].trim_start_matches([' ', '\t']).starts_with(['"', '\'']))
    }
}
