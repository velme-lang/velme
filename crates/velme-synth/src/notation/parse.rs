use std::collections::BTreeSet;

use super::hints;
use super::lex::{FPart, Kind, Lexer, Token};
use super::{Rejected, Rule, Span};

#[derive(Debug)]
pub(super) struct Expr {
    pub kind: Box<ExprKind>,
    pub span: Span,
    pub grouped: bool,
    /// The parser's nesting inside this expression (R-SYNTH-57).
    depth: usize,
}

impl Expr {
    fn new(kind: ExprKind, span: Span) -> Self {
        let depth = kind.depth();
        Self {
            kind: Box::new(kind),
            span,
            grouped: false,
            depth,
        }
    }

    /// The precedence of an ungrouped operator chain.
    fn chain_precedence(&self) -> Option<u8> {
        match self.kind.as_ref() {
            _ if self.grouped => None,
            ExprKind::Compare(_, _) => Some(4),
            ExprKind::Chain(_, rest) => rest.first().map(|(op, _)| op_precedence(op)),
            _ => None,
        }
    }

    /// This expression's nesting as an operand of a chain of `precedence`: a chain of another precedence counts 1.
    fn held_depth(&self, precedence: u8) -> usize {
        self.depth + usize::from(self.chain_precedence().is_some_and(|p| p != precedence))
    }
}

impl ExprKind {
    /// The parser's nesting, counted bottom-up as `Parser::enter` counts it top-down, plus each chain held in a chain
    /// of another precedence, so no syntax tree is deeper than the cap the parser checks (R-SYNTH-57).
    fn depth(&self) -> usize {
        let deepest = |items: &mut dyn Iterator<Item = &Expr>| items.map(|e| e.depth).max().unwrap_or(0);
        match self {
            Self::Number(_) | Self::Text(_) | Self::Boolean(_) | Self::Nothing | Self::Name(_) => 0,
            Self::FString(items) => 1 + deepest(&mut items.iter()),
            Self::Field(of, _) => of.depth,
            Self::List(items) | Self::Tuple(items) => 1 + deepest(&mut items.iter()),
            Self::Map(items) => 1 + items.iter().map(|(k, v)| k.depth.max(v.depth)).max().unwrap_or(0),
            Self::Pair(k, v) => k.depth.max(v.depth),
            Self::MapComprehension(value) => 1 + value.depth,
            Self::Unary(_, value) | Self::Lambda(_, value) | Self::Comprehension(value) => 1 + value.depth,
            Self::Decode(text, _) => 1 + text.depth,
            Self::DateMethod(base, _, args, _) => 1 + base.depth.max(deepest(&mut args.iter().map(|a| &a.value))),
            Self::Chain(first, rest) | Self::Compare(first, rest) => {
                let precedence = match self {
                    Self::Compare(_, _) => 4,
                    _ => rest.first().map_or(0, |(op, _)| op_precedence(op)),
                };
                std::iter::once(first.as_ref())
                    .chain(rest.iter().map(|(_, e)| e))
                    .map(|e| e.held_depth(precedence))
                    .max()
                    .unwrap_or(0)
            }
            Self::Conditional(value, cond, other) => value.depth.max(1 + cond.depth.max(other.depth)),
            Self::Call(_, args) | Self::BuiltinCall(_, args) => 1 + deepest(&mut args.iter().map(|a| &a.value)),
            Self::Generator {
                item, list, predicate, ..
            } => deepest(
                &mut [Some(item.as_ref()), Some(list.as_ref()), predicate.as_deref()]
                    .into_iter()
                    .flatten(),
            ),
        }
    }
}

#[derive(Debug)]
pub(super) enum ExprKind {
    Number(String),
    Text(String),
    FString(Vec<Expr>),
    Boolean(bool),
    Nothing,
    Name(String),
    Field(Box<Expr>, Vec<(String, Span)>),
    List(Vec<Expr>),
    Tuple(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Pair(Box<Expr>, Box<Expr>),
    MapComprehension(Box<Expr>),
    Unary(String, Box<Expr>),
    Chain(Box<Expr>, Vec<(String, Expr)>),
    Compare(Box<Expr>, Vec<(String, Expr)>),
    Conditional(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(String, Vec<Argument>),
    BuiltinCall(String, Vec<Argument>),
    DateMethod(Box<Expr>, String, Vec<Argument>, Span),
    /// `decode_json(e, T)`: the second argument is a type, read as an annotation (R-SYNTH-52).
    Decode(Box<Expr>, Annotation),
    Lambda(Vec<Token>, Box<Expr>),
    Generator {
        item: Box<Expr>,
        var: Token,
        second: Option<Token>,
        list: Box<Expr>,
        predicate: Option<Box<Expr>>,
        parenthesized: bool,
    },
    Comprehension(Box<Expr>),
}

#[derive(Debug)]
pub(super) struct Argument {
    pub name: Option<Token>,
    pub value: Expr,
}

#[derive(Debug)]
pub(super) struct Block {
    pub statements: Vec<Statement>,
    pub span: Span,
    /// Whether it ends in `return` on every path; a branch that doesn't holds assignments only (R-SYNTH-89).
    terminal: bool,
    /// The `if`, `elif` or `else` it stands under.
    header: Span,
}

impl Block {
    /// The names a branch that only assigns gives, in order: assignments of different names, or one `if` that gives
    /// a single name (R-SYNTH-89).
    fn assigned(&self) -> Option<Vec<&str>> {
        if let [Statement::Choose { names, .. }] = self.statements.as_slice() {
            return (names.len() == 1).then(|| names.iter().map(String::as_str).collect());
        }
        let mut seen = BTreeSet::new();
        self.statements
            .iter()
            .map(|statement| match statement {
                Statement::Assign(name, _) => {
                    let name = name.word();
                    seen.insert(name).then_some(name)
                }
                _ => None,
            })
            .collect()
    }
}

#[derive(Debug)]
pub(super) enum Statement {
    Assign(Token, Expr),
    Return(Expr),
    If {
        branches: Vec<(Expr, Block)>,
        otherwise: Option<Block>,
        span: Span,
    },
    /// An `if` whose every branch assigns `names`, in that order and nothing else (R-SYNTH-89).
    Choose {
        names: Vec<String>,
        branches: Vec<(Expr, Block)>,
        otherwise: Option<Block>,
        span: Span,
        header: Span,
    },
}

/// A type annotation of a `def` (R-SYNTH-57).
#[derive(Debug)]
pub(super) struct Annotation {
    pub kind: AnnotationKind,
    pub span: Span,
}

#[derive(Debug)]
pub(super) enum AnnotationKind {
    Name(String),
    List(Box<Annotation>),
    Map(Box<Annotation>, Box<Annotation>),
    Optional(Box<Annotation>),
}

/// A `def` leading the body (R-SYNTH-69).
#[derive(Debug)]
pub(super) struct Function {
    pub name: Token,
    pub params: Vec<(Token, Annotation)>,
    pub output: Annotation,
    pub block: Block,
    /// From the `def` token to the end of its block.
    pub span: Span,
}

/// The functions that lead a body, then its block (R-SYNTH-57).
#[derive(Debug)]
pub(super) struct Body {
    pub functions: Vec<Function>,
    pub block: Block,
    /// The names it reads in the reserved form `__v<n>`, which lowering never gives a binding of its own.
    pub reserved: BTreeSet<String>,
    /// Every word in that form, wherever it stands: no name bound again is given one, so a message that has one means
    /// the author's.
    pub written: BTreeSet<String>,
}

/// `types` are the request's record type names, which tell a record constructor from a function (D-210).
pub(super) fn body(text: &str, types: Vec<String>, dates: bool, api: bool) -> Result<Body, Rejected> {
    let mut parser = Parser {
        types,
        dates,
        api,
        defs: Vec::new(),
        lexer: Lexer::new(text),
        tokens: Vec::new(),
        pos: 0,
        nesting: 0,
        braces: 0,
        settled: false,
        reserved: BTreeSet::new(),
        written: BTreeSet::new(),
        end: text.len(),
    };
    let mut functions = Vec::new();
    loop {
        let token = parser.token()?;
        if token.kind == Kind::Newline {
            parser.take()?;
        } else if token.is("def") && matches!(&parser.peek(1)?.kind, Kind::Word(s) if !keyword(s)) {
            functions.push(parser.function()?);
        } else {
            break;
        }
    }
    let block = parser.block(None, false)?;
    Ok(Body {
        functions,
        block,
        reserved: parser.reserved,
        written: parser.written,
    })
}

struct Parser<'t> {
    /// The request's record type names.
    types: Vec<String>,
    dates: bool,
    api: bool,
    /// The `def` names read so far.
    defs: Vec<String>,
    lexer: Lexer<'t>,
    tokens: Vec<Result<Token, Rejected>>,
    pos: usize,
    nesting: usize,
    braces: usize,
    /// A call has already settled a rejection (its hint included): an outer call leaves it as it is.
    settled: bool,
    reserved: BTreeSet<String>,
    written: BTreeSet<String>,
    end: usize,
}

/// The form of the names lowering gives bindings of its own (R-SYNTH-52).
pub(super) fn reserved_binding(name: &str) -> bool {
    name.strip_prefix("__v")
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) fn keyword(name: &str) -> bool {
    matches!(
        name,
        "and"
            | "elif"
            | "else"
            | "False"
            | "for"
            | "if"
            | "in"
            | "is"
            | "lambda"
            | "None"
            | "not"
            | "or"
            | "return"
            | "True"
    )
}

fn reserved(name: &str) -> bool {
    matches!(
        name,
        "while"
            | "def"
            | "class"
            | "import"
            | "from"
            | "try"
            | "except"
            | "finally"
            | "with"
            | "as"
            | "pass"
            | "break"
            | "continue"
            | "raise"
            | "assert"
            | "del"
            | "global"
            | "nonlocal"
            | "yield"
            | "async"
            | "await"
            | "match"
    )
}

impl Parser<'_> {
    fn peek(&mut self, ahead: usize) -> Result<Token, Rejected> {
        while self.tokens.len() <= self.pos + ahead {
            self.tokens.push(self.lexer.next());
        }
        self.tokens.get(self.pos + ahead).cloned().unwrap_or_else(|| {
            Err(Rule::Syntax.reject(Span {
                start: self.end,
                end: self.end,
            }))
        })
    }
    fn token(&mut self) -> Result<Token, Rejected> {
        self.peek(0)
    }
    fn take(&mut self) -> Result<Token, Rejected> {
        let token = self.token()?;
        self.pos += 1;
        if let Kind::Word(word) = &token.kind
            && reserved_binding(word)
        {
            self.written.insert(word.clone());
        }
        Ok(token)
    }
    fn is(&mut self, s: &str) -> Result<bool, Rejected> {
        Ok(self.token()?.is(s))
    }
    fn eat(&mut self, s: &str) -> Result<bool, Rejected> {
        if self.is(s)? {
            self.take()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn want(&mut self, s: &str) -> Result<Token, Rejected> {
        let t = self.token()?;
        if t.is(s) { self.take() } else { Err(self.unexpected(&t)) }
    }
    fn unexpected(&self, token: &Token) -> Rejected {
        if token.is("**") && self.braces > 0 {
            Rule::Expression
                .reject(token.span)
                .hint("use dict forms (`{k: v, …}` or `{k: v for x in xs}`)")
        } else if token.is(";")
            || matches!(&token.kind, Kind::Symbol(s) if ["+=", "-=", "*=", "/=", "//=", "%=", "**="].contains(&s.as_str()))
        {
            Rule::Statement.reject(token.span)
        } else if matches!(&token.kind, Kind::Symbol(s) if ["**", "@", "&", "|", "^", "~", "<<", ">>", ":="].contains(&s.as_str()))
        {
            Rule::Operator.reject(token.span)
        } else if token.is("{") || token.is("}") {
            Rule::Expression.reject(token.span).hint(hints::TUPLE_HINT)
        } else if token.kind == Kind::Indent {
            Rule::Indentation.reject(token.span)
        } else {
            Rule::Syntax.reject(token.span)
        }
    }
    fn enter(&mut self, span: Span) -> Result<(), Rejected> {
        self.nesting += 1;
        if self.nesting > velme_ir::limits::MAX_DEPTH {
            return Err(Rule::Limit.reject(span));
        }
        Ok(())
    }
    fn name(&mut self) -> Result<Token, Rejected> {
        let t = self.token()?;
        if matches!(&t.kind, Kind::Word(s) if !keyword(s)) {
            self.take()
        } else {
            Err(self.unexpected(&t))
        }
    }

    /// `def NAME(p: T, …) -> U:` and its branch (R-SYNTH-57); a header missing an annotation is `notation-15`.
    fn function(&mut self) -> Result<Function, Rejected> {
        let def = self.take()?;
        let name = self.name()?;
        if let Kind::Word(def_name) = &name.kind {
            self.defs.push(def_name.clone());
        }
        self.want("(")?;
        // The parameter list's brackets count toward the nesting (R-SYNTH-57).
        self.enter(def.span)?;
        let mut params = Vec::new();
        while !self.is(")")? {
            let param = self.name()?;
            if !self.eat(":")? {
                let next = self.token()?;
                return Err(if next.is(",") || next.is(")") {
                    Rule::Annotation.reject(def.span)
                } else {
                    self.unexpected(&next)
                });
            }
            params.push((param, self.annotation(def.span, true)?));
            if !self.eat(",")? {
                break;
            }
        }
        self.want(")")?;
        self.nesting -= 1;
        if !self.eat("->")? {
            let next = self.token()?;
            return Err(if next.is(":") {
                Rule::Annotation.reject(def.span)
            } else {
                self.unexpected(&next)
            });
        }
        let output = self.annotation(def.span, true)?;
        let colon = self.want(":")?;
        let block = self.branch(def.span.through(colon.span), false)?;
        let span = def.span.through(block.span);
        Ok(Function {
            name,
            params,
            output,
            block,
            span,
        })
    }

    /// `type = type_base [ "|" "None" ]`, `type_base = "list" "[" type "]" | NAME`.
    fn annotation(&mut self, def: Span, def_header: bool) -> Result<Annotation, Rejected> {
        // Nothing where a header's annotation belongs is a missing annotation (R-SYNTH-70).
        if [",", ")", ":"].iter().any(|s| self.is(s).unwrap_or(false)) {
            return Err(Rule::Annotation.reject(def));
        }
        let first = self.name()?;
        if def_header && first.is("List") && (self.is("<")? || self.is("[")?) {
            return Err(Rule::Syntax.reject(self.token()?.span).hint(hints::DEF_LIST_HINT));
        }
        let mut annotation = if first.is("dict") && self.is("[")? {
            self.take()?;
            self.enter(first.span)?;
            let key = self.annotation(def, def_header)?;
            self.want(",")?;
            let value = self.annotation(def, def_header)?;
            self.nesting -= 1;
            let close = self.want("]")?;
            Annotation {
                kind: AnnotationKind::Map(Box::new(key), Box::new(value)),
                span: first.span.through(close.span),
            }
        } else if matches!(&first.kind, Kind::Word(s) if s == "list") && self.is("[")? {
            self.take()?;
            self.enter(first.span)?;
            let inner = self.annotation(def, def_header)?;
            self.nesting -= 1;
            let close = self.want("]")?;
            Annotation {
                kind: AnnotationKind::List(Box::new(inner)),
                span: first.span.through(close.span),
            }
        } else {
            Annotation {
                kind: AnnotationKind::Name(match &first.kind {
                    Kind::Word(s) => s.clone(),
                    _ => String::new(),
                }),
                span: first.span,
            }
        };
        if self.is("|")? {
            let bar = self.take()?;
            if !self.is("None")? {
                return Err(Rule::Operator.reject(bar.span));
            }
            let none = self.take()?;
            annotation = Annotation {
                span: annotation.span.through(none.span),
                kind: AnnotationKind::Optional(Box::new(annotation)),
            };
        }
        Ok(annotation)
    }

    fn block(&mut self, header: Option<Span>, assigns: bool) -> Result<Block, Rejected> {
        let start = self.token()?.span;
        let mut statements = Vec::new();
        let mut terminal = false;
        loop {
            let t = self.token()?;
            if matches!(t.kind, Kind::End | Kind::Dedent) {
                // What may follow a branch that only assigns is judged with its whole `if` (R-SYNTH-89).
                if !terminal && !(assigns && only_assigns(&statements)) {
                    return Err(Rule::Return.reject(header.unwrap_or(Span {
                        start: self.end,
                        end: self.end,
                    })));
                }
                let end = self
                    .tokens
                    .get(self.pos.saturating_sub(1))
                    .and_then(|r| r.as_ref().ok())
                    .map_or(start, |t| t.span);
                return Ok(Block {
                    statements,
                    span: start.through(end),
                    terminal,
                    header: header.unwrap_or(start),
                });
            }
            if t.kind == Kind::Newline {
                self.take()?;
                continue;
            }
            if t.is("elif") || t.is("else") {
                return Err(Rule::Syntax.reject(t.span));
            }
            if t.kind == Kind::Indent {
                return Err(Rule::Indentation.reject(t.span));
            }
            if terminal {
                return Err(Rule::Return.reject(t.span));
            }
            if t.is("return") {
                self.take()?;
                let e = self.expr(false, false)?;
                self.line_end()?;
                statements.push(Statement::Return(e));
                terminal = true;
            } else if t.is("if") {
                let statement = self.if_statement()?;
                terminal = matches!(&statement, Statement::If { otherwise: Some(_), .. });
                statements.push(statement);
            } else {
                statements.push(self.assignment_statement(&t)?);
            }
        }
    }

    /// Any statement but `return` and `if`: an assignment, or the rejection of what it is instead.
    #[inline(never)]
    fn assignment_statement(&mut self, t: &Token) -> Result<Statement, Rejected> {
        if t.is("for") {
            return Err(Rule::Statement.reject(t.span));
        }
        let is_name = matches!(&t.kind, Kind::Word(s) if !keyword(s));
        if is_name {
            let next = self.peek(1)?;
            if matches!(&t.kind, Kind::Word(s) if reserved(s)) && !next.is("=") && !next.is(".") {
                let hint = if t.is("def") {
                    hints::DEF_HINT
                } else if t.is("class") {
                    hints::CLASS_HINT
                } else if t.is("import") || t.is("from") {
                    hints::IMPORT_HINT
                } else {
                    return Err(Rule::Statement.reject(t.span));
                };
                return Err(Rule::Statement.reject(t.span).hint(hint));
            }
            if next.is(",") || next.is(":") {
                return Err(Rule::Statement.reject(next.span));
            }
            if next.is("=") {
                return self.assignment();
            }
        }
        let e = self.expr(false, false)?;
        self.line_end()?;
        let next = self.token()?;
        Err(if matches!(next.kind, Kind::End | Kind::Dedent) {
            Rule::Return
        } else {
            Rule::Statement
        }
        .reject(e.span))
    }

    /// A branch written on its header's line, a `return` or, if it `assigns`, one assignment; else the indent of its block is taken.
    #[inline(never)]
    fn branch_line(&mut self, header: Span, assigns: bool) -> Result<Option<Block>, Rejected> {
        let token = self.token()?;
        let (statement, value, terminal) = if self.eat("return")? {
            let value = self.expr(false, false)?;
            self.line_end()?;
            let span = value.span;
            (Statement::Return(value), span, true)
        } else if assigns && matches!(&token.kind, Kind::Word(s) if !keyword(s)) && self.peek(1)?.is("=") {
            let assign = self.assignment()?;
            let span = match &assign {
                Statement::Assign(_, value) => value.span,
                _ => header,
            };
            (assign, span, false)
        } else if token.kind != Kind::Newline {
            return Err(Rule::Return.reject(token.span));
        } else {
            self.take()?;
            if self.token()?.kind != Kind::Indent {
                return Err(Rule::Return.reject(header));
            }
            self.take()?;
            return Ok(None);
        };
        Ok(Some(Block {
            statements: vec![statement],
            span: header.through(value),
            terminal,
            header,
        }))
    }

    /// `NAME = e`, up to its line's end.
    fn assignment(&mut self) -> Result<Statement, Rejected> {
        let name = self.take()?;
        self.take()?;
        let value = self.expr(false, false)?;
        self.line_end()?;
        Ok(Statement::Assign(name, value))
    }

    fn line_end(&mut self) -> Result<(), Rejected> {
        let t = self.token()?;
        if t.kind == Kind::Newline {
            self.take()?;
            Ok(())
        } else if t.is("=") {
            Err(Rule::Statement.reject(t.span))
        } else if t.is("for") {
            Err(Rule::Expression.reject(t.span))
        } else if t.is(",") {
            Err(Rule::Expression.reject(t.span).hint(hints::TUPLE_HINT))
        } else if matches!(t.kind, Kind::Text(_)) {
            Err(Rule::Literal.reject(t.span))
        } else {
            Err(self.unexpected(&t))
        }
    }

    #[inline(never)]
    fn condition_header(&mut self) -> Result<Expr, Rejected> {
        let condition = self.expr(false, false)?;
        if self.is("=")? {
            return Err(Rule::Statement.reject(self.token()?.span));
        }
        if self.is(",")? {
            return Err(Rule::Expression.reject(self.token()?.span).hint(hints::TUPLE_HINT));
        }
        self.want(":")?;
        Ok(condition)
    }

    fn if_statement(&mut self) -> Result<Statement, Rejected> {
        let start = self.take()?.span;
        let mut branches = Vec::new();
        let mut header = start;
        loop {
            let condition = self.condition_header()?;
            branches.push((condition, self.branch(header, true)?));
            if self.is("elif")? {
                header = self.take()?.span;
            } else {
                break;
            }
        }
        let otherwise = if self.eat("else")? {
            let header = self
                .tokens
                .get(self.pos - 1)
                .and_then(|r| r.as_ref().ok())
                .map_or(start, |t| t.span);
            self.want(":")?;
            Some(self.branch(header, true)?)
        } else {
            None
        };
        let end = otherwise
            .as_ref()
            .map(|b| b.span)
            .or_else(|| branches.last().map(|(_, b)| b.span))
            .unwrap_or(start);
        if_or_choose(branches, otherwise, start.through(end), start)
    }

    /// The block of `header`; one of an `if` may only assign (`assigns`), and a function's must return.
    fn branch(&mut self, header: Span, assigns: bool) -> Result<Block, Rejected> {
        if let Some(block) = self.branch_line(header, assigns)? {
            return Ok(block);
        }
        self.enter(header)?;
        let block = self.block(Some(header), assigns)?;
        self.nesting -= 1;
        let token = self.token()?;
        if token.kind != Kind::Dedent {
            return Err(self.unexpected(&token));
        }
        self.take()?;
        Ok(block)
    }

    fn expr(&mut self, allow_lambda: bool, allow_generator: bool) -> Result<Expr, Rejected> {
        if self.is("lambda")? {
            return self.lambda(allow_lambda);
        }
        let value = self.disjunction(allow_generator)?;
        if self.eat("if")? {
            self.conditional(value)
        } else {
            Ok(value)
        }
    }

    fn lambda(&mut self, allowed: bool) -> Result<Expr, Rejected> {
        let start = self.take()?.span;
        if !allowed {
            return Err(Rule::Expression.reject(start));
        }
        self.enter(start)?;
        let mut params = Vec::new();
        if !self.is(":")? {
            params.push(self.name()?);
            while self.eat(",")? {
                params.push(self.name()?);
            }
        }
        self.want(":")?;
        let body = self.expr(false, false)?;
        self.nesting -= 1;
        let span = start.through(body.span);
        Ok(Expr::new(ExprKind::Lambda(params, Box::new(body)), span))
    }

    fn conditional(&mut self, value: Expr) -> Result<Expr, Rejected> {
        self.enter(value.span)?;
        let cond = self.disjunction(false)?;
        self.want("else")?;
        let other = self.expr(false, false)?;
        self.nesting -= 1;
        let span = value.span.through(other.span);
        Ok(Expr::new(
            ExprKind::Conditional(Box::new(value), Box::new(cond), Box::new(other)),
            span,
        ))
    }

    fn disjunction(&mut self, generator: bool) -> Result<Expr, Rejected> {
        // Operator stacks keep precedence and chains flat without adding call frames per precedence level.
        let mut values = Vec::new();
        let mut operators: Vec<(String, u8, Span)> = Vec::new();
        let mut allow_not = true;
        let mut tuple = false;
        loop {
            while allow_not && self.is("not")? {
                let token = self.take()?;
                self.enter(token.span)?;
                operators.push(("not".to_owned(), 3, token.span));
            }
            values.push(self.primary(generator && values.is_empty() && operators.is_empty(), tuple)?);
            if matches!(self.token()?.kind, Kind::Text(_) | Kind::FString(_)) {
                return Err(Rule::Literal.reject(self.token()?.span));
            }
            let Some((operator, precedence)) = self.operator()? else {
                break;
            };
            while operators.last().is_some_and(|(_, p, _)| *p >= precedence) {
                self.reduce_operator(&mut values, &mut operators)?;
            }
            allow_not = precedence <= 2;
            tuple = operator == "in" || operator == "not in";
            operators.push((operator, precedence, Span::default()));
        }
        while !operators.is_empty() {
            self.reduce_operator(&mut values, &mut operators)?;
        }
        values.pop().ok_or_else(|| {
            Rule::Syntax.reject(Span {
                start: self.end,
                end: self.end,
            })
        })
    }

    fn operator_ahead(&mut self) -> Result<bool, Rejected> {
        let t = self.token()?;
        Ok([
            "or", "and", "==", "!=", "<", "<=", ">", ">=", "in", "not", "is", "+", "-", "*", "/", "//", "%",
        ]
        .iter()
        .any(|s| t.is(s)))
    }

    fn operator(&mut self) -> Result<Option<(String, u8)>, Rejected> {
        let token = self.token()?;
        let text = match &token.kind {
            Kind::Word(s) | Kind::Symbol(s) => s.as_str(),
            _ => return Ok(None),
        };
        let precedence = match text {
            "or" => 1,
            "and" => 2,
            "==" | "!=" | "<" | "<=" | ">" | ">=" | "in" | "not" | "is" => 4,
            "+" | "-" => 5,
            "*" | "/" | "//" | "%" => 6,
            _ => return Ok(None),
        };
        let mut op = text.to_owned();
        self.take()?;
        if op == "not" {
            self.want("in")?;
            op = "not in".to_owned();
        }
        if op == "is" {
            if self.eat("not")? {
                op = "is not".to_owned();
            }
            if !self.is("None")? {
                return Err(Rule::Operator.reject(token.span));
            }
        }
        Ok(Some((op, precedence)))
    }

    fn reduce_operator(
        &mut self,
        values: &mut Vec<Expr>,
        operators: &mut Vec<(String, u8, Span)>,
    ) -> Result<(), Rejected> {
        let Some((op, precedence, start)) = operators.pop() else {
            return Err(Rule::Syntax.reject(Span::default()));
        };
        let right = values.pop().ok_or_else(|| Rule::Syntax.reject(Span::default()))?;
        if op == "not" {
            self.nesting -= 1;
            let span = start.through(right.span);
            values.push(Expr::new(ExprKind::Unary(op, Box::new(right)), span));
        } else {
            let mut left = values.pop().ok_or_else(|| Rule::Syntax.reject(right.span))?;
            // A tuple is only the whole right operand of `in`, also when a comparison chain continues past it.
            if let ExprKind::Compare(_, rest) = left.kind.as_ref()
                && !left.grouped
                && precedence == 4
                && let Some((_, tuple)) = rest.last()
                && matches!(tuple.kind.as_ref(), ExprKind::Tuple(_))
            {
                return Err(Rule::Expression.reject(tuple.span).hint(hints::TUPLE_HINT));
            }
            if matches!(left.kind.as_ref(), ExprKind::Tuple(_))
                || (matches!(right.kind.as_ref(), ExprKind::Tuple(_)) && op != "in" && op != "not in")
            {
                return Err(Rule::Expression
                    .reject(if matches!(left.kind.as_ref(), ExprKind::Tuple(_)) {
                        left.span
                    } else {
                        right.span
                    })
                    .hint(hints::TUPLE_HINT));
            }
            let span = left.span.through(right.span);
            if !left.grouped {
                let existing = match left.kind.as_mut() {
                    ExprKind::Compare(_, rest) if precedence == 4 => Some(rest),
                    ExprKind::Chain(_, rest)
                        if rest
                            .first()
                            .is_some_and(|(previous, _)| op_precedence(previous) == precedence) =>
                    {
                        Some(rest)
                    }
                    _ => None,
                };
                if let Some(rest) = existing {
                    left.depth = left.depth.max(right.held_depth(precedence));
                    rest.push((op, right));
                    left.span = span;
                    return self.push_chain(values, left);
                }
            }
            let kind = if precedence == 4 {
                ExprKind::Compare(Box::new(left), vec![(op, right)])
            } else {
                ExprKind::Chain(Box::new(left), vec![(op, right)])
            };
            return self.push_chain(values, Expr::new(kind, span));
        }
        Ok(())
    }

    fn push_chain(&self, values: &mut Vec<Expr>, chain: Expr) -> Result<(), Rejected> {
        if self.nesting + chain.depth > velme_ir::limits::MAX_DEPTH {
            return Err(Rule::Limit.reject(chain.span));
        }
        values.push(chain);
        Ok(())
    }

    fn primary(&mut self, generator: bool, tuple: bool) -> Result<Expr, Rejected> {
        let token = self.token()?;
        if token.is("+") {
            return Err(Rule::Operator.reject(token.span));
        }
        if token.is("-") {
            return self.negative();
        }
        let value = self.atom(generator, tuple)?;
        self.postfix(value, tuple)
    }

    fn negative(&mut self) -> Result<Expr, Rejected> {
        let token = self.take()?;
        if let Kind::Number(number) = self.token()?.kind {
            let end = self.take()?.span;
            return Ok(Expr::new(
                ExprKind::Number(format!("-{number}")),
                token.span.through(end),
            ));
        }
        self.enter(token.span)?;
        let value = self.primary(false, false)?;
        self.nesting -= 1;
        let span = token.span.through(value.span);
        Ok(Expr::new(ExprKind::Unary("-".to_owned(), Box::new(value)), span))
    }

    fn postfix(&mut self, mut value: Expr, tuple: bool) -> Result<Expr, Rejected> {
        loop {
            if self.eat("[")? {
                if matches!(value.kind.as_ref(), ExprKind::Tuple(_)) {
                    return Err(Rule::Expression.reject(value.span).hint(hints::TUPLE_HINT));
                }
                value = self.subscript(value)?;
                continue;
            }
            if !self.eat(".")? {
                break;
            }

            let field = self.take()?;
            let Kind::Word(name) = field.kind else {
                return Err(self.unexpected(&field));
            };
            if matches!(value.kind.as_ref(), ExprKind::Tuple(_)) {
                return Err(Rule::Expression.reject(value.span).hint(hints::TUPLE_HINT));
            }
            if self.is("(")?
                && matches!(
                    name.as_str(),
                    "get"
                        | "keys"
                        | "values"
                        | "items"
                        | "strip"
                        | "lower"
                        | "upper"
                        | "replace"
                        | "startswith"
                        | "endswith"
                        | "split"
                        | "join"
                )
            {
                value = self.map_method(value, &name)?;
                continue;
            }
            if self.is("(")?
                && (matches!(name.as_str(), "weekday" | "isoformat" | "strftime" | "isoweekday")
                    || matches!(value.kind.as_ref(), ExprKind::Name(base)
                        if base == "datetime"
                            || base == "date" && (self.dates || name == "strptime")
                            || base == "time" && name == "time"
                            || base == "calendar" && name == "monthrange")
                    || name == "date"
                        && matches!(value.kind.as_ref(),
                        ExprKind::DateMethod(base, method, ..)
                            if method == "strptime" && matches!(base.kind.as_ref(), ExprKind::Name(n) if n == "datetime")))
            {
                value = self.date_method(value, name)?;
                continue;
            }
            let span = value.span.through(field.span);
            if let ExprKind::Field(_, fields) = value.kind.as_mut() {
                fields.push((name, field.span));
                value.span = span;
            } else {
                value = Expr::new(ExprKind::Field(Box::new(value), vec![(name, field.span)]), span);
            }
        }
        if self.is("[")? || self.is("(")? {
            let mut rejected = Rule::Expression.reject(self.token()?.span);
            if let ExprKind::Field(base, fields) = value.kind.as_ref() {
                let name = fields.last().map_or("", |(name, _)| name.as_str());
                let hint = match name {
                    "reader" | "DictReader" if matches!(base.kind.as_ref(), ExprKind::Name(n) if n == "csv") => {
                        Some(hints::CSV_HINT)
                    }
                    "lstrip" | "rstrip" => Some(hints::STRIP_HINT),
                    "capitalize" | "title" | "casefold" => Some(hints::LOWER_HINT),
                    "find" | "index" => Some(hints::FIND_HINT),
                    "zfill" | "rjust" => Some(hints::TEXT_PADDING_HINT),
                    "quantize" if matches!(base.kind.as_ref(), ExprKind::Call(n, _) if n == "Decimal") => {
                        Some(hints::QUANTIZE_HINT)
                    }
                    _ => None,
                };
                if let Some(hint) = hint {
                    rejected = rejected.hint(hint);
                }
            }
            if matches!(value.kind.as_ref(), ExprKind::Field(base, _) if matches!(base.kind.as_ref(), ExprKind::Name(s) if s == "math" || s == "functools"))
            {
                rejected = rejected.hint(hints::IMPORT_HINT);
            }
            if matches!(value.kind.as_ref(), ExprKind::Field(base, fields) if matches!(base.kind.as_ref(), ExprKind::Name(s) if s == "collections" || s == "itertools") && fields.last().is_some_and(|(n, _)| matches!(n.as_str(), "Counter" | "defaultdict" | "groupby")))
            {
                rejected = rejected.hint("use `group_by(xs, lambda x: key)`");
            }
            return Err(rejected);
        }
        if matches!(value.kind.as_ref(), ExprKind::Tuple(_)) && !tuple {
            return Err(Rule::Expression.reject(value.span).hint(hints::TUPLE_HINT));
        }
        Ok(value)
    }

    #[inline(never)]
    fn date_method(&mut self, base: Expr, name: String) -> Result<Expr, Rejected> {
        let start = self.want("(")?.span;
        if self.nesting + base.depth + 1 > velme_ir::limits::MAX_DEPTH {
            return Err(Rule::Limit.reject(start));
        }
        self.enter(start)?;
        let args = self.arguments(&name)?;
        let end = self.want(")")?.span;
        self.nesting -= 1;
        let span = base.span.through(end);
        Ok(Expr::new(ExprKind::DateMethod(Box::new(base), name, args, start), span))
    }

    #[inline(never)]
    fn subscript(&mut self, value: Expr) -> Result<Expr, Rejected> {
        let start = value.span;
        self.enter(start)?;
        let first = if self.is(":")? {
            None
        } else {
            Some(self.expr(false, false)?)
        };
        let mut args = vec![Argument { name: None, value }];
        let builtin = if self.eat(":")? {
            let bound = first.unwrap_or_else(|| Expr::new(ExprKind::Number("0".to_owned()), start));
            args.push(Argument {
                name: None,
                value: bound,
            });
            if !self.is("]")? && !self.is(":")? {
                args.push(Argument {
                    name: None,
                    value: self.expr(false, false)?,
                });
            }
            if self.is(":")? {
                return Err(Rule::Expression.reject(self.token()?.span).hint(hints::SLICE_STEP_HINT));
            }
            "slice"
        } else {
            let Some(index) = first else {
                let token = self.token()?;
                return Err(self.unexpected(&token));
            };
            args.push(Argument {
                name: None,
                value: index,
            });
            "at"
        };
        let end = self.want("]")?.span;
        self.nesting -= 1;
        let value = Expr::new(ExprKind::BuiltinCall(builtin.to_owned(), args), start.through(end));
        if self.nesting + value.depth > velme_ir::limits::MAX_DEPTH {
            return Err(Rule::Limit.reject(start));
        }
        Ok(value)
    }

    #[inline(never)]
    fn map_method(&mut self, value: Expr, name: &str) -> Result<Expr, Rejected> {
        let start = value.span;
        if self.nesting + value.depth + 1 > velme_ir::limits::MAX_DEPTH {
            return Err(Rule::Limit.reject(Span::default()));
        }
        self.take()?;
        self.enter(start)?;
        let mut args = self.arguments(name)?;
        let end = self.want(")")?.span;
        self.nesting -= 1;
        let span = start.through(end);
        let direct_join = name == "join"
            && match value.kind.as_ref() {
                ExprKind::Number(_)
                | ExprKind::Text(_)
                | ExprKind::Boolean(_)
                | ExprKind::Nothing
                | ExprKind::Name(_) => true,
                ExprKind::FString(pieces) => {
                    pieces.is_empty()
                        || matches!(pieces.as_slice(), [piece] if matches!(piece.kind.as_ref(), ExprKind::Text(_)))
                }
                _ => false,
            };
        if direct_join {
            args.push(Argument { name: None, value });
            return Ok(Expr::new(ExprKind::BuiltinCall(name.to_owned(), args), span));
        }
        args.insert(0, Argument { name: None, value });
        let builtin = match name {
            "replace" if matches!(args.as_slice(), [_, arg] if arg.name.as_ref().is_some_and(|t| t.is("day"))) => {
                "$replace_day"
            }
            "join" => "$join",
            "items" => "$items",
            "strip" => "trim",
            "startswith" => "starts_with",
            "endswith" => "ends_with",
            _ => name,
        };
        Ok(Expr::new(ExprKind::BuiltinCall(builtin.to_owned(), args), span))
    }

    fn fstring(&mut self, parts: &[FPart], span: Span) -> Result<Expr, Rejected> {
        self.enter(span)?;
        let mut pieces = Vec::new();
        for part in parts {
            let piece = match part {
                FPart::Text(text) => Expr::new(ExprKind::Text(text.clone()), span),
                FPart::Expression(text, offset, spec) => {
                    let mut lexer = Lexer::new(text);
                    let mut tokens = Vec::new();
                    loop {
                        let mut token = match lexer.next() {
                            Ok(token) => token,
                            Err(mut rejected) => {
                                rejected.span.start += offset;
                                rejected.span.end += offset;
                                tokens.push(Err(rejected));
                                break;
                            }
                        };
                        if matches!(token.kind, Kind::FString(_)) {
                            return Err(Rule::Literal.reject(span));
                        }
                        token.span.start += offset;
                        token.span.end += offset;
                        let end = token.kind == Kind::End;
                        tokens.push(Ok(token));
                        if end {
                            break;
                        }
                    }
                    let mut parser = Parser {
                        types: self.types.clone(),
                        dates: self.dates,
                        api: self.api,
                        defs: self.defs.clone(),
                        lexer: Lexer::new(""),
                        tokens,
                        pos: 0,
                        nesting: self.nesting,
                        braces: 0,
                        settled: false,
                        reserved: BTreeSet::new(),
                        written: BTreeSet::new(),
                        end: span.end,
                    };
                    let expr = parser.expr(false, false).map_err(|rejected| {
                        if rejected.rule == Rule::Syntax {
                            Rule::Literal.reject(span)
                        } else {
                            rejected
                        }
                    })?;
                    if !matches!(parser.token()?.kind, Kind::Newline | Kind::End) {
                        return Err(Rule::Literal.reject(span));
                    }
                    self.reserved.append(&mut parser.reserved);
                    self.written.append(&mut parser.written);
                    let mut args = vec![Argument {
                        name: None,
                        value: expr,
                    }];
                    let name = if let Some(pattern) = spec
                        .as_deref()
                        .and_then(|spec| spec.strip_prefix(':'))
                        .filter(|p| p.contains('%'))
                    {
                        if velme_builtins::DatePattern::new(pattern, false).is_none() {
                            return Err(Rule::Expression.reject(span).hint(hints::DATE_PATTERN_HINT));
                        }
                        args.push(Argument {
                            name: None,
                            value: Expr::new(ExprKind::Text(pattern.to_owned()), span),
                        });
                        "format_date"
                    } else if let Some(spec) = spec {
                        let digits = spec
                            .strip_prefix(":.")
                            .and_then(|s| s.strip_suffix('f'))
                            .filter(|s| (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()));
                        let Some(digits) = digits else {
                            return Err(Rule::Expression.reject(span).hint(hints::FSTRING_FORMAT_HINT));
                        };
                        args.push(Argument {
                            name: None,
                            value: Expr::new(
                                ExprKind::Number(digits.parse::<u8>().unwrap_or_default().to_string()),
                                span,
                            ),
                        });
                        "to_fixed"
                    } else {
                        "to_text"
                    };
                    Expr::new(ExprKind::BuiltinCall(name.to_owned(), args), span)
                }
            };
            pieces.push(piece);
        }
        self.nesting -= 1;
        Ok(Expr::new(ExprKind::FString(pieces), span))
    }

    fn atom(&mut self, generator: bool, tuple: bool) -> Result<Expr, Rejected> {
        let t = self.take()?;
        let kind = match &t.kind {
            Kind::Number(s) => ExprKind::Number(s.clone()),
            Kind::Text(s) => ExprKind::Text(s.clone()),
            Kind::FString(parts) => return self.fstring(parts, t.span),
            Kind::Word(s) if s == "True" || s == "False" => ExprKind::Boolean(s == "True"),
            Kind::Word(s) if s == "None" => ExprKind::Nothing,
            Kind::Word(s) if !keyword(s) => {
                if self.is("(")? {
                    if s == "dict" {
                        return Err(Rule::Expression
                            .reject(t.span)
                            .hint("use dict forms (`{k: v, …}` or `{k: v for x in xs}`)"));
                    }
                    return self.call(s.clone(), t.span);
                }
                if reserved_binding(s) {
                    self.reserved.insert(s.clone());
                }
                ExprKind::Name(s.clone())
            }
            Kind::Symbol(s) if s == "(" || s == "[" => return self.bracket(t, generator, tuple),
            Kind::Symbol(s) if s == "{" => return self.map_bracket(t),
            Kind::Word(s) if s == "lambda" => return Err(Rule::Expression.reject(t.span)),
            _ => return Err(self.unexpected(&t)),
        };
        Ok(Expr::new(kind, t.span))
    }

    fn map_bracket(&mut self, open: Token) -> Result<Expr, Rejected> {
        self.enter(open.span)?;
        self.braces += 1;
        if self.is("}")? {
            return Err(Rule::Expression
                .reject(open.span)
                .hint("use dict forms (`{k: v, …}` or `{k: v for x in xs}`)"));
        }
        let mut pairs = Vec::new();
        loop {
            if self.is("**")? {
                return Err(Rule::Expression
                    .reject(self.token()?.span)
                    .hint("use dict forms (`{k: v, …}` or `{k: v for x in xs}`)"));
            }
            let key = self.expr(false, false)?;
            if !self.eat(":")? {
                return Err(Rule::Expression
                    .reject(open.span)
                    .hint("use dict forms (`{k: v, …}` or `{k: v for x in xs}`)"));
            }
            let value = self.expr(false, false)?;
            if pairs.is_empty() && self.is("for")? {
                let span = key.span.through(value.span);
                let pair = Expr::new(ExprKind::Pair(Box::new(key), Box::new(value)), span);
                let generator = self.generator(pair, false)?;
                let end = self.want("}")?.span;
                self.nesting -= 1;
                self.braces -= 1;
                return Ok(Expr::new(
                    ExprKind::MapComprehension(Box::new(generator)),
                    open.span.through(end),
                ));
            }
            pairs.push((key, value));
            if !self.eat(",")? || self.is("}")? {
                break;
            }
        }
        let end = self.want("}")?.span;
        self.nesting -= 1;
        self.braces -= 1;
        Ok(Expr::new(ExprKind::Map(pairs), open.span.through(end)))
    }

    fn bracket(&mut self, open: Token, generator: bool, tuple_allowed: bool) -> Result<Expr, Rejected> {
        self.enter(open.span)?;
        let list = open.is("[");
        let close = if list { "]" } else { ")" };
        let mut items = Vec::new();
        let mut comma = false;
        if !self.is(close)? {
            let first = self.expr(false, generator && !list)?;
            if self.is("for")? {
                if !list && !generator {
                    return Err(Rule::Expression.reject(self.token()?.span));
                }
                let for_span = self.token()?.span;
                let mut expr = self.generator(first, !list)?;
                let end = self.want(close)?.span;
                expr.span = open.span.through(end);
                self.nesting -= 1;
                if list {
                    let span = expr.span;
                    return Ok(Expr::new(ExprKind::Comprehension(Box::new(expr)), span));
                }
                if self.is("if")? || self.is(".")? || self.is("[")? || self.is("(")? || self.operator_ahead()? {
                    return Err(Rule::Expression.reject(for_span));
                }
                expr.depth += 1;
                return Ok(expr);
            }
            items.push(first);
            while self.eat(",")? {
                if !list && !tuple_allowed {
                    return Err(Rule::Expression.reject(open.span).hint(hints::TUPLE_HINT));
                }
                comma = true;
                if self.is(close)? {
                    break;
                }
                items.push(self.expr(false, false)?);
            }
        }
        let end = self.want(close)?.span;
        self.nesting -= 1;
        let span = open.span.through(end);
        if list {
            Ok(Expr::new(ExprKind::List(items), span))
        } else if comma || items.is_empty() {
            if !tuple_allowed {
                return Err(Rule::Expression.reject(open.span).hint(hints::TUPLE_HINT));
            }
            Ok(Expr::new(ExprKind::Tuple(items), span))
        } else {
            let mut value = items.pop().ok_or_else(|| Rule::Syntax.reject(span))?;
            value.span = span;
            value.grouped = true;
            value.depth += 1;
            Ok(value)
        }
    }

    fn generator(&mut self, item: Expr, parenthesized: bool) -> Result<Expr, Rejected> {
        self.want("for")?;
        let var = self.name()?;
        let target = self.second_target()?;
        self.want("in")?;
        let list = self.disjunction(false)?;
        if let Some(target) = &target
            && !matches!(list.kind.as_ref(), ExprKind::BuiltinCall(name, args) if name == "$items" && args.len() == 1)
        {
            return Err(Rule::Expression.reject(target.1).hint(hints::TUPLE_HINT));
        }
        let second = target.map(|target| target.0);
        let predicate = if self.eat("if")? {
            Some(Box::new(self.disjunction(false)?))
        } else {
            None
        };
        if self.is("for")? || self.is("if")? {
            return Err(Rule::Expression.reject(self.token()?.span));
        }
        let span = item.span.through(predicate.as_ref().map_or(list.span, |p| p.span));
        Ok(Expr::new(
            ExprKind::Generator {
                item: Box::new(item),
                var,
                second,
                list: Box::new(list),
                predicate,
                parenthesized,
            },
            span,
        ))
    }

    #[inline(never)]
    fn second_target(&mut self) -> Result<Option<Box<(Token, Span)>>, Rejected> {
        if self.is(",")? {
            let comma = self.take()?;
            let var = self
                .name()
                .map_err(|_| Rule::Expression.reject(comma.span).hint(hints::TUPLE_HINT))?;
            if !self.is("in")? {
                return Err(Rule::Expression.reject(comma.span).hint(hints::TUPLE_HINT));
            }
            Ok(Some(Box::new((var, comma.span))))
        } else {
            Ok(None)
        }
    }

    /// `decode_json(e, T)`: `T` is an annotation, not an expression (R-SYNTH-52).
    fn decode_call(&mut self, start: Span) -> Result<Expr, Rejected> {
        self.want("(")?;
        self.enter(start)?;
        let shape = |at: Span| Rule::Shape.reject(at).hint(hints::DECODE_HINT);
        // A shape error spans the call through its `)`.
        if self.is(")")? {
            let close = self.take()?;
            return Err(shape(start.through(close.span)));
        }
        let text = self.expr(false, false)?;
        if self.is(")")? {
            let close = self.take()?;
            return Err(shape(start.through(close.span)));
        }
        self.want(",")?;
        if self.is(")")? {
            let close = self.take()?;
            return Err(shape(start.through(close.span)));
        }
        let target = self.annotation(start, false)?;
        if self.is(",")? {
            // More than two arguments: skip to the call's own `)`.
            let mut open = 1usize;
            loop {
                let token = self.take()?;
                if token.is("(") {
                    open += 1;
                } else if token.is(")") {
                    open -= 1;
                    if open == 0 {
                        return Err(shape(start.through(token.span)));
                    }
                }
            }
        }
        let end = self.want(")")?.span;
        self.nesting -= 1;
        let span = start.through(end);
        Ok(Expr::new(ExprKind::Decode(Box::new(text), target), span))
    }

    fn call(&mut self, name: String, start: Span) -> Result<Expr, Rejected> {
        if name == "decode_json" {
            return self.decode_call(start);
        }
        self.want("(")?;
        self.enter(start)?;
        let args = self.arguments(&name).map_err(|rejected| {
            if std::mem::replace(&mut self.settled, true) {
                return rejected;
            }
            // A form the notation lacks, in a call of a Python built-in, gets that built-in's hint (R-SYNTH-59).
            let generic = Rule::Expression.reject(rejected.span).hint;
            match super::lower::python_builtin(&name, start).and_then(|python| python.hint) {
                Some(hint) if rejected.rule == Rule::Expression && rejected.hint == generic => Rejected {
                    hint: Some(hint),
                    ..rejected
                },
                _ => rejected,
            }
        })?;
        let end = self.want(")")?.span;
        self.nesting -= 1;
        let span = start.through(end);
        check_shape(&name, &args, span)?;
        Ok(Expr::new(ExprKind::Call(name, args), span))
    }

    /// The hint for `NAME :` in a call of `callee` (`notation-13`, D-210) that is no record type of the
    /// request: that there is no such type for another capitalized name that is no `def`, the built-in hint for a built-in
    /// or call form, and the function hint for any other name: a `def`, one not read yet, or an unknown name.
    /// `sorted` keeps the rule's own hint, since its `key` and `reverse` are named.
    fn colon_hint(&self, callee: &str) -> Option<&'static str> {
        let def = self.defs.iter().any(|d| d == callee);
        if !def && callee.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            Some(hints::RECORD_COLON_HINT)
        } else if def {
            Some(hints::FUNCTION_ARGUMENTS_HINT)
        } else if callee == "sorted" {
            None
        } else if velme_builtins::Builtin::lookup(callee, self.api).is_some_and(|builtin| builtin.available(self.dates))
            || matches!(callee, "len" | "unwrap_or" | "reduce" | "next" | "all" | "any" | "sum")
        {
            Some(hints::BUILTIN_ARGUMENTS_HINT)
        } else {
            Some(hints::FUNCTION_ARGUMENTS_HINT)
        }
    }

    fn arguments(&mut self, name: &str) -> Result<Vec<Argument>, Rejected> {
        let mut args = Vec::new();
        if !self.is(")")? {
            loop {
                let t = self.token()?;
                if t.is("*") || t.is("**") {
                    if t.is("**") && self.braces > 0 {
                        return Err(self.unexpected(&t));
                    }
                    return Err(Rule::Expression.reject(t.span));
                }
                // A record takes `field: value` as `field=value` (R-SYNTH-89).
                let colon = matches!(t.kind, Kind::Word(_)) && self.peek(1).is_ok_and(|n| n.is(":"));
                let field = colon && self.types.iter().any(|t| t == name) && !self.defs.iter().any(|d| d == name);
                if colon && !field && matches!(&t.kind, Kind::Word(word) if !keyword(word)) {
                    let rejected = Rule::Syntax.reject(self.peek(1)?.span);
                    return Err(match self.colon_hint(name) {
                        Some(hint) => rejected.hint(hint),
                        None => rejected,
                    });
                }
                let arg_name = if field || matches!(t.kind, Kind::Word(_)) && self.peek(1).is_ok_and(|n| n.is("=")) {
                    let token = self.take()?;
                    self.take()?;
                    Some(token)
                } else {
                    None
                };
                let lambda = (name == "group_by" && args.len() == 1 && arg_name.is_none())
                    || (name == "sorted" && arg_name.as_ref().is_some_and(|t| t.is("key")))
                    || (name == "reduce" && args.is_empty() && arg_name.is_none());
                let generators =
                    matches!(name, "sum" | "all" | "any" | "next") && args.is_empty() && arg_name.is_none();
                let mut value = self.expr(lambda, generators)?;
                if self.is("for")? {
                    if !generators {
                        return Err(Rule::Expression.reject(self.token()?.span));
                    }
                    // A bare generator with other arguments is left to `check_shape` (`notation-9`).
                    value = self.generator(value, false)?;
                }
                args.push(Argument { name: arg_name, value });
                if !self.eat(",")? || self.is(")")? {
                    break;
                }
            }
        }
        Ok(args)
    }
}

fn only_assigns(statements: &[Statement]) -> bool {
    !statements.is_empty()
        && statements
            .iter()
            .all(|s| matches!(s, Statement::Assign(..) | Statement::Choose { .. }))
}

/// The statement of an `if`'s branches: one whose branches return, or one whose branches assign (R-SYNTH-89).
fn if_or_choose(
    branches: Vec<(Expr, Block)>,
    otherwise: Option<Block>,
    span: Span,
    header: Span,
) -> Result<Statement, Rejected> {
    let mut blocks = branches.iter().map(|(_, block)| block).chain(&otherwise);
    let Some(first) = blocks.clone().find(|block| !block.terminal) else {
        return Ok(Statement::If {
            branches,
            otherwise,
            span,
        });
    };
    let rejected = |block: &Block| Rule::Return.reject(block.header).hint(hints::ASSIGN_BRANCHES_HINT);
    if blocks.clone().any(|block| block.terminal) {
        return Err(rejected(first));
    }
    let names = first.assigned().ok_or_else(|| rejected(first))?;
    if let Some(other) = blocks.find(|block| block.assigned().as_ref() != Some(&names)) {
        return Err(rejected(other));
    }
    Ok(Statement::Choose {
        names: names.into_iter().map(str::to_owned).collect(),
        branches,
        otherwise,
        span,
        header,
    })
}

fn check_shape(name: &str, args: &[Argument], span: Span) -> Result<(), Rejected> {
    let positional = args.iter().all(|a| a.name.is_none());
    let count = args.len();
    let at = |i: usize| args.get(i).map(|a| a.value.kind.as_ref());
    let hint = match name {
        "group_by" if !positional || count != 2 || !matches!(at(1), Some(ExprKind::Lambda(p, _)) if p.len() == 1) => {
            "use group_by(xs, lambda x: key)"
        }
        "len" if !positional || count != 1 => hints::LEN_HINT,
        "unwrap_or" if !positional || count != 2 => hints::UNWRAP_HINT,
        "all" | "any" if !positional || count != 1 => hints::QUANTIFIER_HINT,
        "sum"
            if args
                .iter()
                .any(|a| matches!(a.value.kind.as_ref(), ExprKind::Generator { .. }))
                && (!positional || count != 1) =>
        {
            hints::SUM_HINT
        }
        "next" => {
            if matches!(at(0), Some(ExprKind::Generator { second: Some(_), .. })) {
                return Err(Rule::Shape
                    .reject(span)
                    .hint("build `[a for a, b in m.items() if p]` and test it, or look the key up with `m.get`"));
            }
            let valid = matches!(at(0), Some(ExprKind::Generator { item, var, parenthesized: true, .. }) if matches!(item.kind.as_ref(), ExprKind::Name(s) if var.is(s)));
            if positional && count == 2 && valid {
                return Ok(());
            }
            hints::NEXT_HINT
        }
        "reduce" => {
            // Whether a name is a function of two parameters is lowering's to say.
            let step = match at(0) {
                Some(ExprKind::Lambda(params, _)) => params.len() == 2,
                Some(ExprKind::Name(_)) => true,
                _ => false,
            };
            if positional && count == 3 && step {
                return Ok(());
            }
            hints::REDUCE_HINT
        }
        "sorted" => {
            let mut key = false;
            let mut reverse = false;
            let valid = args.first().is_some_and(|a| a.name.is_none())
                && args.iter().skip(1).all(|a| {
                    if a.name.as_ref().is_some_and(|t| t.is("key")) && !key {
                        key = true;
                        matches!(a.value.kind.as_ref(), ExprKind::Lambda(p, _) if p.len() == 1)
                    } else if a.name.as_ref().is_some_and(|t| t.is("reverse")) && !reverse {
                        reverse = true;
                        matches!(a.value.kind.as_ref(), ExprKind::Boolean(_))
                    } else {
                        false
                    }
                });
            if valid {
                return Ok(());
            }
            hints::SORTED_HINT
        }
        _ => return Ok(()),
    };
    Err(Rule::Shape.reject(span).hint(hint))
}

fn op_precedence(op: &str) -> u8 {
    match op {
        "or" => 1,
        "and" => 2,
        "+" | "-" => 5,
        _ => 6,
    }
}
