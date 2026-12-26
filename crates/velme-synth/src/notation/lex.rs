use std::collections::VecDeque;

use super::{Rejected, Rule, Span, hints};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Kind {
    Word(String),
    Number(String),
    Text(String),
    FString(Vec<FPart>),
    Symbol(String),
    Newline,
    Indent,
    Dedent,
    End,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FPart {
    Text(String),
    Expression(String, usize, Option<String>),
}

#[derive(Debug, Clone)]
pub(super) struct Token {
    pub kind: Kind,
    pub span: Span,
}

impl Token {
    pub fn is(&self, text: &str) -> bool {
        matches!(&self.kind, Kind::Word(s) | Kind::Symbol(s) if s == text)
    }

    /// The name or keyword it is, else nothing.
    pub fn word(&self) -> &str {
        match &self.kind {
            Kind::Word(s) => s,
            _ => "",
        }
    }
}

pub(super) struct Lexer<'t> {
    text: &'t str,
    pos: usize,
    /// Where the token, comment or indentation being read starts; everything before it is read.
    pub begun: usize,
    line_start: bool,
    brackets: usize,
    indents: Vec<usize>,
    pending: VecDeque<Token>,
    line_has_token: bool,
    /// Offset of the first literal backslash-`n` inside a `#` comment; it never changes what lexes (D-211).
    comment_newline: Option<usize>,
}

impl<'t> Lexer<'t> {
    pub fn new(text: &'t str) -> Self {
        Self {
            text,
            pos: 0,
            begun: 0,
            line_start: true,
            brackets: 0,
            indents: Vec::new(),
            pending: VecDeque::new(),
            line_has_token: false,
            comment_newline: None,
        }
    }

    /// In a body with no real line break, the first literal `\n` inside a comment: where a double-escaped body
    /// shows itself when something else rejects it (D-211).
    pub fn double_escaped_comment(text: &'t str) -> Option<usize> {
        if text.contains(['\n', '\r']) {
            return None;
        }
        let mut lexer = Self::new(text);
        while lexer.next().is_ok_and(|t| t.kind != Kind::End) {}
        lexer.comment_newline
    }

    fn rest(&self) -> &'t str {
        self.text.get(self.pos..).unwrap_or_default()
    }
    fn char(&self) -> Option<char> {
        self.rest().chars().next()
    }
    fn span(&self, start: usize) -> Span {
        Span { start, end: self.pos }
    }
    fn token(&self, start: usize, kind: Kind) -> Token {
        Token {
            kind,
            span: self.span(start),
        }
    }

    fn eof(&self, kind: Kind) -> Token {
        let last = self.text.strip_suffix('\n').unwrap_or(self.text);
        let end = last.strip_suffix('\r').unwrap_or(last).len();
        Token {
            kind,
            span: Span { start: end, end },
        }
    }

    pub fn next(&mut self) -> Result<Token, Rejected> {
        self.next_token(false)
    }

    /// When locating escaped lines, leave indentation and bracket continuation to the restored body.
    pub fn next_token(&mut self, escaped_lines: bool) -> Result<Token, Rejected> {
        loop {
            if let Some(token) = self.pending.pop_front() {
                return Ok(token);
            }
            self.begun = self.pos;
            if self.line_start && self.brackets == 0 && self.char().is_some() {
                self.indentation()?;
                if !self.pending.is_empty() {
                    continue;
                }
            }
            let start = self.pos;
            self.begun = start;
            let Some(c) = self.char() else {
                if self.line_has_token {
                    self.line_has_token = false;
                    return Ok(self.eof(Kind::Newline));
                }
                if self.indents.len() > 1 {
                    self.indents.pop();
                    return Ok(self.eof(Kind::Dedent));
                }
                return Ok(self.eof(Kind::End));
            };
            match c {
                '\\' if escaped_lines && self.rest().starts_with("\\n") => {
                    self.pos += 2;
                    return Ok(self.token(start, Kind::Newline));
                }
                ' ' => {
                    self.pos += 1;
                    continue;
                }
                '\n' | '\r' if c == '\n' || self.rest().starts_with("\r\n") => {
                    self.pos += if c == '\r' { 2 } else { 1 };
                    self.line_start = true;
                    if self.brackets == 0 && self.line_has_token {
                        self.line_has_token = false;
                        return Ok(self.token(start, Kind::Newline));
                    }
                    continue;
                }
                '#' => {
                    self.pos += 1;
                    while let Some(c) = self.char() {
                        if c == '\n' || self.rest().starts_with("\r\n") || (escaped_lines && c == '\\') {
                            break;
                        }
                        if c == '\\' && self.comment_newline.is_none() && self.rest().starts_with("\\n") {
                            self.comment_newline = Some(self.pos);
                        }
                        if c.is_control() {
                            return Err(self.reject_character(Span {
                                start: self.pos,
                                end: self.pos + c.len_utf8(),
                            }));
                        }
                        self.pos += c.len_utf8();
                    }
                    continue;
                }
                _ => {}
            }
            self.line_start = false;
            self.line_has_token = true;
            if c.is_ascii_alphabetic() || c == '_' {
                self.pos += 1;
                while self.char().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                    self.pos += 1;
                }
                if matches!(self.char(), Some('\'' | '"'))
                    && !super::parse::keyword(self.text.get(start..self.pos).unwrap_or_default())
                {
                    if self.text.get(start..self.pos) == Some("f") {
                        return self.fstring(start, self.char().unwrap_or('"'));
                    }
                    return Err(Rule::Literal.reject(self.span(start)));
                }
                return Ok(self.token(
                    start,
                    Kind::Word(self.text.get(start..self.pos).unwrap_or_default().to_owned()),
                ));
            }
            if c.is_ascii_digit() {
                return self.number(start);
            }
            if c == '.' && self.rest().chars().nth(1).is_some_and(|c| c.is_ascii_digit()) {
                self.pos += 1;
                while self
                    .char()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
                {
                    self.pos += 1;
                }
                return Err(Rule::Literal.reject(self.span(start)));
            }
            if c == '\'' || c == '"' {
                return self.string(start, c);
            }
            if !c.is_ascii() || c.is_control() || !"+-*/=!<>()[],:.;%@&|^~{}".contains(c) {
                self.pos += c.len_utf8();
                return Err(self.reject_character(self.span(start)));
            }
            const OPS: [&str; 17] = [
                "//=", "**=", "+=", "-=", "*=", "/=", "%=", "==", "!=", "<=", ">=", "**", "//", "<<", ">>", ":=", "->",
            ];
            let symbol = OPS
                .iter()
                .find(|op| self.rest().starts_with(**op))
                .copied()
                .map(str::to_owned)
                .unwrap_or_else(|| c.to_string());
            self.pos += symbol.len();
            if symbol == "(" || symbol == "[" || symbol == "{" {
                self.brackets += 1;
            }
            if symbol == ")" || symbol == "]" || symbol == "}" {
                self.brackets = self.brackets.saturating_sub(1);
            }
            return Ok(self.token(start, Kind::Symbol(symbol)));
        }
    }

    fn reject_character(&self, span: Span) -> Rejected {
        let rejected = Rule::Character.reject(span);
        if self.text.get(span.start..).is_some_and(|rest| rest.starts_with("\\n")) {
            return rejected.hint(hints::LITERAL_NEWLINE_HINT);
        }
        // A real error beside a legitimate `\n` escape keeps its own hint: the literal-`\n` one is appended (D-211).
        if !self.text.contains(['\n', '\r']) && self.text.contains("\\n") {
            let generic = rejected.hint.clone().unwrap_or_default();
            return rejected.hint(&format!("{generic}; {}", hints::LITERAL_NEWLINE_ALSO_HINT));
        }
        rejected
    }

    fn indentation(&mut self) -> Result<(), Rejected> {
        let start = self.pos;
        while self.char() == Some(' ') {
            self.pos += 1;
        }
        if matches!(self.char(), Some('#' | '\n')) || self.rest().starts_with("\r\n") || self.char().is_none() {
            self.line_start = false;
            return Ok(());
        }
        if self.char() == Some('\t') {
            return Err(self.reject_character(Span {
                start: self.pos,
                end: self.pos + 1,
            }));
        }
        let indent = self.pos - start;
        let Some(&open) = self.indents.last() else {
            self.indents.push(indent);
            self.line_start = false;
            return Ok(());
        };
        if indent > open {
            self.indents.push(indent);
            self.pending.push_back(self.token(start, Kind::Indent));
        } else if indent < open {
            while self.indents.last().is_some_and(|&n| n > indent) {
                self.indents.pop();
                self.pending.push_back(self.token(start, Kind::Dedent));
            }
            if self.indents.last() != Some(&indent) {
                return Err(Rule::Indentation.reject(self.span(start)));
            }
        }
        self.line_start = false;
        Ok(())
    }

    fn number(&mut self, start: usize) -> Result<Token, Rejected> {
        while self.char().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        let integer_end = self.pos;
        let mut valid = integer_end - start == 1 || !self.text.get(start..).unwrap_or_default().starts_with('0');
        if self.char() == Some('.') {
            self.pos += 1;
            let fraction = self.pos;
            while self.char().is_some_and(|c| c.is_ascii_digit()) {
                self.pos += 1;
            }
            valid &= self.pos > fraction;
        }
        if self
            .char()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        {
            valid = false;
            while self
                .char()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            {
                self.pos += 1;
            }
        }
        if !valid {
            return Err(Rule::Literal.reject(self.span(start)));
        }
        Ok(self.token(
            start,
            Kind::Number(self.text.get(start..self.pos).unwrap_or_default().to_owned()),
        ))
    }

    fn fstring(&mut self, start: usize, delimiter: char) -> Result<Token, Rejected> {
        self.pos += 1;
        if self.rest().starts_with(&delimiter.to_string().repeat(2)) {
            return Err(Rule::Literal.reject(self.span(start)));
        }
        let mut parts = Vec::new();
        let mut raw = String::new();
        loop {
            let Some(c) = self.char() else {
                return Err(Rule::Literal.reject(self.span(start)));
            };
            self.pos += c.len_utf8();
            if c == delimiter || c == '{' {
                if c == '{' && self.char() == Some('{') {
                    self.pos += 1;
                    raw.push('{');
                    continue;
                }
                if !raw.is_empty() {
                    let quoted = format!("{delimiter}{raw}{delimiter}");
                    let mut lexer = Lexer::new(&quoted);
                    if let Kind::Text(text) = lexer
                        .string(0, delimiter)
                        .map_err(|mut rejected| {
                            if rejected.rule == Rule::Literal {
                                rejected.span = self.span(start);
                                rejected
                            } else {
                                Rule::Literal.reject(self.span(start))
                            }
                        })?
                        .kind
                    {
                        parts.push(FPart::Text(text));
                    }
                    raw.clear();
                }
                if c == delimiter {
                    return Ok(self.token(start, Kind::FString(parts)));
                }
                let at = self.pos;
                while let Some(ch) = self.char() {
                    if ch == '}' {
                        break;
                    }
                    if ch == '{' || ch == delimiter || ch == '\n' || ch == '\r' {
                        return Err(Rule::Literal.reject(self.span(start)));
                    }
                    self.pos += ch.len_utf8();
                }
                if self.char() != Some('}') {
                    return Err(Rule::Literal.reject(self.span(start)));
                }
                let expression = self.text.get(at..self.pos).unwrap_or_default();
                if expression.trim().is_empty() {
                    return Err(Rule::Literal.reject(self.span(start)));
                }
                // Colons inside the other quote kind or brackets belong to the expression.
                let mut quote = None;
                let mut depth = 0usize;
                let mut format_at = None;
                let mut escaped = false;
                for (i, ch) in expression.char_indices() {
                    if escaped {
                        escaped = false;
                        continue;
                    }
                    if ch == '\\' {
                        escaped = true;
                        continue;
                    }
                    if quote == Some(ch) {
                        quote = None;
                        continue;
                    }
                    if quote.is_some() {
                        continue;
                    }
                    if ch == '\'' || ch == '"' {
                        quote = Some(ch);
                        continue;
                    }
                    match ch {
                        '(' | '[' => depth += 1,
                        ')' | ']' => depth = depth.saturating_sub(1),
                        ':' | '!' | '='
                            if depth == 0
                                && (ch != '!' || !expression[i..].starts_with("!="))
                                && (ch != '='
                                    || (!expression[i..].starts_with("==")
                                        && !expression[..i].ends_with(['=', '!', '<', '>']))) =>
                        {
                            format_at = Some(i);
                            break;
                        }
                        _ => {}
                    }
                }
                let (expr, spec) = format_at.map_or((expression, None), |i| {
                    (&expression[..i], Some(expression[i..].to_owned()))
                });
                if expr.trim().is_empty() {
                    return Err(Rule::Literal.reject(self.span(start)));
                }
                parts.push(FPart::Expression(expr.to_owned(), at, spec));
                self.pos += 1;
            } else if c == '}' {
                if self.char() != Some('}') {
                    return Err(Rule::Literal.reject(self.span(start)));
                }
                self.pos += 1;
                raw.push('}');
            } else if c == '\\' {
                raw.push(c);
                let Some(next) = self.char() else {
                    return Err(Rule::Literal.reject(self.span(start)));
                };
                raw.push(next);
                self.pos += next.len_utf8();
            } else if c == '\n' || c == '\r' {
                return Err(Rule::Literal.reject(self.span(start)));
            } else {
                raw.push(c);
            }
        }
    }

    fn string(&mut self, start: usize, delimiter: char) -> Result<Token, Rejected> {
        self.pos += 1;
        if self.rest().starts_with(&delimiter.to_string().repeat(2)) {
            self.pos += 2;
            return Err(Rule::Literal.reject(self.span(start)));
        }
        let mut value = String::new();
        loop {
            let Some(c) = self.char() else {
                return Err(Rule::Literal.reject(self.span(start)));
            };
            if c == '\n' || self.rest().starts_with("\r\n") {
                return Err(Rule::Literal.reject(self.span(start)));
            }
            let at = self.pos;
            self.pos += c.len_utf8();
            if c == delimiter {
                return Ok(self.token(start, Kind::Text(value)));
            }
            if c.is_control() {
                return Err(self.reject_character(Span {
                    start: at,
                    end: self.pos,
                }));
            }
            if c != '\\' {
                value.push(c);
                continue;
            }
            let Some(escape) = self.char() else {
                return Err(Rule::Literal.reject(self.span(start)));
            };
            self.pos += escape.len_utf8();
            match escape {
                '\\' | '\'' | '"' => value.push(escape),
                'n' => value.push('\n'),
                't' => value.push('\t'),
                'r' => value.push('\r'),
                'u' => {
                    let mut code = 0;
                    for _ in 0..4 {
                        let Some(digit) = self.char().and_then(|c| c.to_digit(16)) else {
                            return Err(Rule::Literal.reject(self.span(start)));
                        };
                        self.pos += 1;
                        code = code * 16 + digit;
                    }
                    let Some(decoded) = char::from_u32(code) else {
                        return Err(Rule::Literal.reject(self.span(start)));
                    };
                    value.push(decoded);
                }
                _ => return Err(Rule::Literal.reject(self.span(start))),
            }
        }
    }
}
