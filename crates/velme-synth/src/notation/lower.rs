mod dates;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use velme_ir::{
    BinaryOperator as Bin, ItemShape, Lambda, LocalFn, MapLambda, Node, ReduceLambda, Type, UnaryOperator as Un, limits,
};

use super::hints;
use super::lex::{Kind, Token};
use super::parse::{Annotation, AnnotationKind, Argument, Block, Body, Expr, ExprKind, Function, Statement};
use super::{Form, Lowered, Rejected, Rule, Span, Spans};
use crate::SynthRequest;

#[derive(Clone)]
struct Places {
    span: Span,
    form: Form,
    children: Vec<(String, Places)>,
    depth: usize,
    nodes: usize,
}
#[derive(Clone)]
struct Built {
    node: Node,
    places: Places,
}

#[derive(Default)]
struct Scope {
    names: BTreeMap<String, usize>,
    stack: Vec<String>,
    types: BTreeMap<String, Type>,
}
impl Scope {
    fn len(&self) -> usize {
        self.stack.len()
    }
    fn contains(&self, name: &str) -> bool {
        self.names.contains_key(name)
    }
    fn insert(&mut self, name: String) {
        *self.names.entry(name.clone()).or_default() += 1;
        self.stack.push(name);
    }
    fn truncate(&mut self, mark: usize) {
        while self.stack.len() > mark {
            if let Some(name) = self.stack.pop()
                && let Some(count) = self.names.get_mut(&name)
            {
                *count -= 1;
                if *count == 0 {
                    self.names.remove(&name);
                    self.types.remove(&name);
                }
            }
        }
    }
}

struct Lower<'r> {
    request: &'r SynthRequest,
    dates: bool,
    scope: Scope,
    counter: usize,
    nodes: usize,
    blocks: usize,
    /// The body's `def`s and return types, bound before any block is lowered (R-SYNTH-69).
    functions: BTreeMap<String, Type>,
    enclosing: BTreeSet<String>,
    in_function: bool,
}

/// The notation's own call forms (R-SYNTH-52), which a `def` may not take the name of (R-SYNTH-70, D-195).
const FORM_NAMES: [&str; 30] = [
    "len",
    "unwrap_or",
    "sum",
    "all",
    "any",
    "next",
    "sorted",
    "reduce",
    "decode_json",
    "encode_json",
    "split",
    "to_number",
    "header",
    "get",
    "keys",
    "values",
    "entries",
    "group_by",
    "trim",
    "lower",
    "upper",
    "replace",
    "starts_with",
    "ends_with",
    "join",
    "split_csv",
    "parse_number",
    "at",
    "slice",
    "to_fixed",
];

pub(super) fn body(body: &Body, request: &SynthRequest, dates: bool) -> Result<Lowered, Rejected> {
    let mut lower = Lower {
        request,
        dates,
        scope: Scope::default(),
        counter: 0,
        nodes: 0,
        blocks: 0,
        functions: BTreeMap::new(),
        enclosing: BTreeSet::new(),
        in_function: false,
    };
    let built = lower.root(body)?;
    let mut spans = Spans::default();
    let mut stack = vec![("/body".to_owned(), built.places)];
    while let Some((path, places)) = stack.pop() {
        spans.0.insert(path.clone(), (places.span, places.form));
        for (suffix, child) in places.children.into_iter().rev() {
            stack.push((format!("{path}/{suffix}"), child));
        }
    }
    Ok(Lowered {
        body: built.node,
        spans,
    })
}

/// A place with no node of its own, outside the depth and node counts.
fn note(span: Span) -> Places {
    Places {
        span,
        form: Form::Other,
        children: Vec::new(),
        depth: 0,
        nodes: 0,
    }
}

fn word(token: &Token) -> &str {
    match &token.kind {
        Kind::Word(s) => s,
        _ => "",
    }
}
fn pointer(text: &str) -> String {
    text.replace('~', "~0").replace('/', "~1")
}

impl Lower<'_> {
    fn make(&mut self, node: Node, span: Span, form: Form, children: Vec<(String, Places)>) -> Result<Built, Rejected> {
        self.nodes += 1;
        let depth = 1 + children.iter().map(|(_, p)| p.depth).max().unwrap_or(0);
        if self.nodes > limits::MAX_NODES || depth > limits::MAX_DEPTH {
            return Err(Rule::Limit.reject(span));
        }
        let nodes = 1 + children.iter().map(|(_, p)| p.nodes).sum::<usize>();
        Ok(Built {
            node,
            places: Places {
                span,
                form,
                children,
                depth,
                nodes,
            },
        })
    }
    fn plain(&mut self, node: Node, span: Span) -> Result<Built, Rejected> {
        self.make(node, span, Form::Other, Vec::new())
    }
    fn literal(&mut self, ty: Type, value: Value, span: Span) -> Result<Built, Rejected> {
        self.plain(
            Node::Literal {
                ty,
                value: value.into(),
            },
            span,
        )
    }
    fn binary(&mut self, op: Bin, left: Built, right: Built, span: Span, form: Form) -> Result<Built, Rejected> {
        self.make(
            Node::BinaryOp {
                op,
                left: Box::new(left.node),
                right: Box::new(right.node),
            },
            span,
            form,
            vec![("left".to_owned(), left.places), ("right".to_owned(), right.places)],
        )
    }
    fn unary(&mut self, op: Un, arg: Built, span: Span) -> Result<Built, Rejected> {
        self.make(
            Node::UnaryOp {
                op,
                arg: Box::new(arg.node),
            },
            span,
            Form::Other,
            vec![("arg".to_owned(), arg.places)],
        )
    }
    fn condition(&mut self, cond: Built, then: Built, other: Built, span: Span) -> Result<Built, Rejected> {
        self.make(
            Node::Condition {
                cond: Box::new(cond.node),
                then: Box::new(then.node),
                otherwise: Box::new(other.node),
            },
            span,
            Form::Other,
            vec![
                ("cond".to_owned(), cond.places),
                ("then".to_owned(), then.places),
                ("else".to_owned(), other.places),
            ],
        )
    }
    fn builtin(&mut self, name: &str, args: Vec<Built>, span: Span) -> Result<Built, Rejected> {
        let (nodes, places): (Vec<Node>, Vec<(String, Places)>) = args
            .into_iter()
            .enumerate()
            .map(|(i, b)| (b.node, (format!("args/{i}"), b.places)))
            .unzip();
        let form = match name {
            "split" => Form::Split(nodes.len()),
            "minimum" | "maximum" => Form::Extremum,
            _ => Form::Other,
        };
        let node = if self.effect_name(name) {
            Node::Effect {
                op: name.to_owned(),
                args: nodes,
            }
        } else {
            Node::Builtin {
                name: name.to_owned(),
                args: nodes,
            }
        };
        self.make(node, span, form, places)
    }
    fn narrow(&mut self, of: Built, default: Built, span: Span) -> Result<Built, Rejected> {
        self.make(
            Node::Narrow {
                of: Box::new(of.node),
                default: Box::new(default.node),
            },
            span,
            Form::Other,
            vec![("of".to_owned(), of.places), ("default".to_owned(), default.places)],
        )
    }
    fn bind(&mut self, token: &Token) -> Result<String, Rejected> {
        let name = word(token);
        self.fresh_name(token)?;
        self.scope.insert(name.to_owned());
        Ok(name.to_owned())
    }
    fn binding_rejection(&self, token: &Token) -> Rejected {
        let name = word(token);
        let hint = if self.request.signature.params.iter().any(|p| p.name == name) {
            hints::INPUT_BINDING_HINT
        } else {
            hints::BINDING_HINT
        };
        let mut echoed: String = name.chars().take(40).collect();
        if name.chars().count() > 40 {
            echoed.push('…');
        }
        Rule::Binding.reject(token.span).hint(&hint.replace("{name}", &echoed))
    }
    /// R-SYNTH-51's once-only binding: no reserved `__v<n>`, and no input, call binding, function or name in scope.
    fn fresh_name(&self, token: &Token) -> Result<(), Rejected> {
        let name = word(token);
        let reserved = name
            .strip_prefix("__v")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        if reserved
            || self.date_name(name)
            || self.scope.contains(name)
            || self.functions.contains_key(name)
            || self.request.signature.params.iter().any(|p| p.name == name)
            || self.request.locals.iter().any(|p| p.name == name)
        {
            return Err(self.binding_rejection(token));
        }
        Ok(())
    }
    fn effect_name(&self, name: &str) -> bool {
        velme_builtins::effect_operations(
            self.dates,
            self.request.builtins_version == velme_builtins::SEND_BUILTINS_VERSION,
        )
        .any(|op| op.name == name)
    }

    fn date_name(&self, name: &str) -> bool {
        self.dates
            && (velme_builtins::Builtin::find(name).is_some_and(|builtin| !builtin.available(false))
                || velme_builtins::EFFECT_OPERATIONS
                    .iter()
                    .any(|op| op.name == name && !op.signature.available(false)))
    }

    /// A `def`'s name: no call form, no earlier function, and nothing `fresh_name` refuses besides the group itself.
    fn def_name(&self, function: &Function, earlier: &[Function]) -> Result<(), Rejected> {
        let name = word(&function.name);
        if FORM_NAMES.contains(&name)
            || self.date_name(name)
            || self.effect_name(name)
            || earlier.iter().any(|f| word(&f.name) == name)
        {
            return Err(self.binding_rejection(&function.name));
        }
        let reserved = name
            .strip_prefix("__v")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        if reserved
            || self.request.signature.params.iter().any(|p| p.name == name)
            || self.request.locals.iter().any(|p| p.name == name)
        {
            return Err(self.binding_rejection(&function.name));
        }
        Ok(())
    }
    fn fresh(&mut self) -> String {
        loop {
            let name = format!("__v{}", self.counter);
            self.counter += 1;
            if !self.request.signature.params.iter().any(|p| p.name == name)
                && !self.request.locals.iter().any(|p| p.name == name)
            {
                return name;
            }
        }
    }
    fn copy(&mut self, built: &Built) -> Result<Built, Rejected> {
        if self.nodes + built.places.nodes > limits::MAX_NODES {
            return Err(Rule::Limit.reject(built.places.span));
        }
        self.nodes += built.places.nodes;
        Ok(built.clone())
    }

    /// The body's `letfn`, if it has `def`s, around its block (R-SYNTH-51, R-SYNTH-69).
    fn root(&mut self, body: &Body) -> Result<Built, Rejected> {
        if body.functions.is_empty() {
            return self.block(&body.block, 0);
        }
        fn enclosing_names(block: &Block, names: &mut BTreeSet<String>) {
            for statement in &block.statements {
                match statement {
                    Statement::Assign(name, _) => {
                        names.insert(word(name).to_owned());
                    }
                    Statement::If {
                        branches, otherwise, ..
                    } => {
                        for (_, branch) in branches {
                            enclosing_names(branch, names);
                        }
                        if let Some(branch) = otherwise {
                            enclosing_names(branch, names);
                        }
                    }
                    Statement::Return(_) => {}
                }
            }
        }
        enclosing_names(&body.block, &mut self.enclosing);
        // Every name is known before any function is lowered, so a function reads itself and the others.
        self.functions = body
            .functions
            .iter()
            .map(|f| (word(&f.name).to_owned(), self.annotation(&f.output)))
            .collect();
        let mut fns = Vec::new();
        let mut places = Vec::new();
        for (i, function) in body.functions.iter().enumerate() {
            // A name is judged where the text reaches it, so an earlier body's error comes first (R-SYNTH-59).
            self.def_name(function, body.functions.get(..i).unwrap_or_default())?;
            let (func, wrapper) = self.function(function)?;
            fns.push(func);
            places.push((format!("fns/{i}"), wrapper));
        }
        let result = self.block(&body.block, 0)?;
        places.push(("body".to_owned(), result.places));
        let first = body.functions.first().map_or(body.block.span, |f| f.span);
        self.make(
            Node::LetFn {
                fns,
                body: Box::new(result.node),
            },
            first.through(body.block.span),
            Form::Other,
            places,
        )
    }

    /// One function, its parameters bound over its block alone, and the places of the function and its annotations.
    fn function(&mut self, function: &Function) -> Result<(LocalFn, Places), Rejected> {
        let scope = self.scope.len();
        let mut params = Vec::new();
        let mut notes = vec![("name".to_owned(), note(function.name.span))];
        for (i, (token, annotation)) in function.params.iter().enumerate() {
            let name = self.bind(token)?;
            let ty = self.annotation(annotation);
            self.scope.types.insert(name.clone(), ty.clone());
            params.push((name, ty));
            notes.push((format!("params/{i}/0"), note(token.span)));
            notes.push((format!("params/{i}/1"), note(annotation.span)));
        }
        notes.push(("output".to_owned(), note(function.output.span)));
        let output = self.annotation(&function.output);
        self.in_function = true;
        let body = self.block(&function.block, 0);
        self.in_function = false;
        self.scope.truncate(scope);
        let body = body?;
        let mut children = vec![("body".to_owned(), body.places.clone())];
        children.extend(notes);
        let wrapper = Places {
            span: function.span,
            form: Form::Other,
            children,
            depth: body.places.depth,
            nodes: body.places.nodes,
        };
        let func = LocalFn {
            name: word(&function.name).to_owned(),
            params,
            output,
            body: body.node,
        };
        Ok((func, wrapper))
    }

    /// An annotation as a body type: a domain is its base (R-SYNTH-69, R-IR-25), a name of no type of the request is
    /// a record name the validator rejects (`names-6`).
    fn annotation(&self, annotation: &Annotation) -> Type {
        match &annotation.kind {
            AnnotationKind::Map(key, value) => Type::Map {
                key: Box::new(self.annotation(key)),
                value: Box::new(self.annotation(value)),
            },
            AnnotationKind::List(of) => Type::List {
                of: Box::new(self.annotation(of)),
            },
            AnnotationKind::Optional(of) => Type::Optional {
                of: Box::new(self.annotation(of)),
            },
            AnnotationKind::Name(name) => match name.as_str() {
                "Number" => Type::Number {},
                "Text" => Type::Text {},
                "Boolean" => Type::Boolean {},
                _ if let Some(domain) = self.request.domains.get(name) => domain.base.clone(),
                "Date" | "date" if self.dates && !self.request.types.iter().any(|ty| ty.name == *name) => Type::Date {},
                _ => Type::Record { name: name.clone() },
            },
        }
    }

    fn block(&mut self, block: &Block, offset: usize) -> Result<Built, Rejected> {
        let scope = self.scope.len();
        let result = self.statements(block, offset);
        self.scope.truncate(scope);
        result
    }
    fn statements(&mut self, block: &Block, offset: usize) -> Result<Built, Rejected> {
        self.blocks += 1;
        if self.blocks > limits::MAX_DEPTH {
            return Err(Rule::Limit.reject(block.span));
        }
        let result = self.statements_inner(block, offset);
        self.blocks -= 1;
        result
    }
    fn statements_inner(&mut self, block: &Block, offset: usize) -> Result<Built, Rejected> {
        let mut bind = Vec::new();
        let mut places = Vec::new();
        let mut start = None;
        let mut cursor = offset;
        while let Some(Statement::Assign(name, value)) = block.statements.get(cursor) {
            start.get_or_insert(name.span);
            // The binding starts before its value in lowering order.
            let bound = self.bind(name)?;
            self.scope.truncate(self.scope.len() - 1);
            let ty = self.expr_type(value);
            let value = self.expr(value)?;
            self.scope.insert(bound.clone());
            if let Some(ty) = ty {
                self.scope.types.insert(bound.clone(), ty);
            }
            places.push((format!("bind/{}/1", bind.len()), value.places));
            bind.push((bound, value.node));
            cursor += 1;
        }
        let statement = block
            .statements
            .get(cursor)
            .ok_or_else(|| Rule::Return.reject(block.span))?;
        let result = match statement {
            Statement::Return(expr) => self.expr(expr)?,
            Statement::If {
                branches,
                otherwise,
                span,
            } => {
                // Conditions and branches lower in text order, before the continuation.
                let mut built = Vec::new();
                for (cond, branch) in branches {
                    built.push((self.expr(cond)?, self.block(branch, 0)?));
                }
                let mut rest = if let Some(other) = otherwise {
                    self.block(other, 0)?
                } else {
                    self.statements(block, cursor + 1)?
                };
                let span = if otherwise.is_some() {
                    *span
                } else {
                    span.through(block.span)
                };
                for (cond, then) in built.into_iter().rev() {
                    rest = self.condition(cond, then, rest, span)?;
                }
                rest
            }
            Statement::Assign(_, _) => return Err(Rule::Syntax.reject(block.span)),
        };
        if let Some(start) = start {
            places.push(("body".to_owned(), result.places));
            self.make(
                Node::Let {
                    bind,
                    body: Box::new(result.node),
                },
                start.through(block.span),
                Form::Other,
                places,
            )
        } else {
            Ok(result)
        }
    }

    fn expr_type(&self, expr: &Expr) -> Option<Type> {
        match expr.kind.as_ref() {
            ExprKind::Name(name) => self.scope.types.get(name).cloned().or_else(|| {
                if self.scope.contains(name) {
                    None
                } else {
                    self.request
                        .signature
                        .params
                        .iter()
                        .find(|p| p.name == *name)
                        .map(|p| p.ty.clone())
                        .or_else(|| {
                            self.request
                                .locals
                                .iter()
                                .find(|p| p.name == *name)
                                .map(|p| p.ty.clone())
                        })
                }
            }),
            ExprKind::Text(_) | ExprKind::FString(_) => Some(Type::Text {}),
            ExprKind::Field(base, fields) => {
                let mut ty = self.expr_type(base)?;
                for (field, _) in fields {
                    let Type::Record { name } = ty else { return None };
                    ty = self
                        .request
                        .types
                        .iter()
                        .find(|t| t.name == name)?
                        .fields
                        .iter()
                        .find(|f| f.name == *field)?
                        .ty
                        .clone();
                }
                Some(ty)
            }
            ExprKind::Map(_) | ExprKind::MapComprehension(_) => Some(Type::Map {
                key: Box::new(Type::Nothing {}),
                value: Box::new(Type::Nothing {}),
            }),
            ExprKind::Call(name, _) if self.functions.contains_key(name) => self.functions.get(name).cloned(),
            ExprKind::Call(name, _) if name == "group_by" => Some(Type::Map {
                key: Box::new(Type::Nothing {}),
                value: Box::new(Type::Nothing {}),
            }),
            ExprKind::Call(name, _) if self.request.types.iter().any(|t| t.name == *name) => {
                Some(Type::Record { name: name.clone() })
            }
            ExprKind::Call(name, _) if name == "to_map" => Some(Type::Map {
                key: Box::new(Type::Nothing {}),
                value: Box::new(Type::Nothing {}),
            }),
            _ => None,
        }
    }

    fn iteration_source(&mut self, expr: &Expr) -> Result<Built, Rejected> {
        let is_map = matches!(self.expr_type(expr), Some(Type::Map { .. }));
        let mut result = self.expr(expr)?;
        if is_map {
            result.places.form = Form::MapIteration;
        }
        Ok(result)
    }

    fn iteration_types(&self, list: &Expr, second: bool) -> (Option<Type>, Option<Type>) {
        if second {
            if let ExprKind::BuiltinCall(name, args) = list.kind.as_ref()
                && name == "$items"
                && let Some(Type::Map { key, value }) = args.first().and_then(|arg| self.expr_type(&arg.value))
            {
                return (Some(*key), Some(*value));
            }
        } else if let Some(Type::List { of }) = self.expr_type(list) {
            return (Some(*of), None);
        }
        (None, None)
    }

    fn iteration_targets(&mut self, var: &Token, second: Option<&Token>, types: &(Option<Type>, Option<Type>)) {
        for (token, ty) in [(Some(var), &types.0), (second, &types.1)] {
            if let Some(token) = token {
                let name = word(token).to_owned();
                self.scope.insert(name.clone());
                if let Some(ty) = ty {
                    self.scope.types.insert(name, ty.clone());
                }
            }
        }
    }

    // Keep the accumulator out of `expr`'s frame so nested calls fit the 2 MiB debug stack.
    #[inline(never)]
    fn fstring(&mut self, pieces: &[Expr], span: Span) -> Result<Built, Rejected> {
        let mut built = None;
        for piece in pieces {
            let next = self.expr(piece)?;
            built = Some(if let Some(previous) = built {
                self.builtin("concat", vec![previous, next], span)?
            } else {
                next
            });
        }
        match built {
            Some(built) => Ok(built),
            None => self.literal(Type::Text {}, Value::String(String::new()), span),
        }
    }

    fn expr(&mut self, expr: &Expr) -> Result<Built, Rejected> {
        let span = expr.span;
        match expr.kind.as_ref() {
            ExprKind::Number(text) => {
                let value = serde_json::Number::from_str(text)
                    .map(Value::Number)
                    .map_err(|_| Rule::Literal.reject(span))?;
                self.literal(Type::Number {}, value, span)
            }
            ExprKind::Text(text) => self.literal(Type::Text {}, Value::String(text.clone()), span),
            ExprKind::FString(pieces) => self.fstring(pieces, span),
            ExprKind::Boolean(value) => self.literal(Type::Boolean {}, Value::Bool(*value), span),
            ExprKind::Nothing => self.literal(Type::Nothing {}, Value::Null, span),
            ExprKind::Name(name) => {
                let node =
                    if !self.scope.contains(name) && self.request.signature.params.iter().any(|p| p.name == *name) {
                        Node::Input { name: name.clone() }
                    } else {
                        Node::Local { name: name.clone() }
                    };
                let form = if self.in_function && !self.scope.contains(name) && self.enclosing.contains(name) {
                    Form::EnclosingName
                } else {
                    Form::Other
                };
                self.make(node, span, form, Vec::new())
            }
            ExprKind::Field(of, fields) => self.fields(of, fields, span),
            ExprKind::DateMethod(base, name, args, open) => self.date_method(base, name, args, *open, span),
            ExprKind::List(items) | ExprKind::Tuple(items) => self.list(items, span),
            ExprKind::Map(items) => self.map_literal(items, span),
            ExprKind::MapComprehension(generator) => self.map_comprehension(generator, span),
            ExprKind::Pair(_, _) => Err(Rule::Expression.reject(span)),
            ExprKind::Unary(op, value) => self.unary_expr(op, value, span),
            ExprKind::Chain(first, rest) => self.chain(first, rest, span),
            ExprKind::Compare(first, rest) => self.comparison(first, rest, span),
            ExprKind::Conditional(then, cond, other) => self.conditional_expr(then, cond, other, span),
            ExprKind::BuiltinCall(name, args) if name == "$join" => self.join_method(args, span),
            ExprKind::BuiltinCall(name, args) if name == "$items" => self.items_method(args, span),
            ExprKind::BuiltinCall(name, args) => self.builtin_call(name, args, span),
            ExprKind::Call(name, args) => self.call(name, args, span),
            ExprKind::Decode(text, target) => self.decode(text, target, span),
            ExprKind::Comprehension(generator) => self.comprehension(generator),
            ExprKind::Lambda(_, _) | ExprKind::Generator { .. } => Err(Rule::Expression.reject(span)),
        }
    }

    /// `decode_json(e, T)`: a `decode` of `e` as `T`, read as an annotation (R-SYNTH-52, R-SYNTH-69).
    fn decode(&mut self, text: &Expr, target: &Annotation, span: Span) -> Result<Built, Rejected> {
        let text = self.expr(text)?;
        let ty = self.annotation(target);
        self.make(
            Node::Decode {
                text: Box::new(text.node),
                ty,
            },
            span,
            Form::Other,
            vec![("text".to_owned(), text.places)],
        )
    }

    fn fields(&mut self, of: &Expr, fields: &[(String, Span)], span: Span) -> Result<Built, Rejected> {
        let (mut value, fields) = if let Some(((field, end), rest)) = fields.split_first()
            && let Some(value) = self.date_field(of, field, *end)?
        {
            (value, rest)
        } else {
            (self.expr(of)?, fields)
        };
        for (field, end) in fields {
            let span = Span {
                start: span.start,
                end: end.end,
            };
            value = self.make(
                Node::FieldGet {
                    of: Box::new(value.node),
                    field: field.clone(),
                },
                span,
                Form::Other,
                vec![("of".to_owned(), value.places)],
            )?;
        }
        Ok(value)
    }

    fn list(&mut self, items: &[Expr], span: Span) -> Result<Built, Rejected> {
        let mut nodes = Vec::new();
        let mut places = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let item = self.expr(item)?;
            nodes.push(item.node);
            places.push((format!("items/{i}"), item.places));
        }
        self.make(
            Node::List {
                of: Type::Nothing {},
                items: nodes,
            },
            span,
            Form::Other,
            places,
        )
    }

    fn map_literal(&mut self, items: &[(Expr, Expr)], span: Span) -> Result<Built, Rejected> {
        let mut entries = Vec::new();
        let mut places = Vec::new();
        for (i, (key, value)) in items.iter().enumerate() {
            let key = self.expr(key)?;
            let value = self.expr(value)?;
            places.push((format!("entries/{i}/0"), key.places));
            places.push((format!("entries/{i}/1"), value.places));
            entries.push((key.node, value.node));
        }
        self.make(
            Node::MapLit {
                key: Type::Nothing {},
                value: Type::Nothing {},
                entries,
                values: ItemShape::default(),
            },
            span,
            Form::Other,
            places,
        )
    }

    fn unary_expr(&mut self, op: &str, value: &Expr, span: Span) -> Result<Built, Rejected> {
        let value = self.expr(value)?;
        self.unary(if op == "not" { Un::Not } else { Un::Neg }, value, span)
    }

    fn chain(&mut self, first: &Expr, rest: &[(String, Expr)], span: Span) -> Result<Built, Rejected> {
        // R-SYNTH-82: a delta is recognised only as a right operand, so `timedelta(days=7) + d` gets the order hint
        // (P6d2 fix 8).
        if let Some((op, right)) = rest.first()
            && op == "+"
            && self.delta_call(first).is_some()
            && self.delta_call(right).is_none()
        {
            return Err(Rule::Expression.reject(first.span).hint(hints::DATE_DELTA_ORDER_HINT));
        }
        let mut value = self.expr(first)?;
        for (i, (op, right)) in rest.iter().enumerate() {
            let place = if i + 1 == rest.len() {
                span
            } else {
                first.span.through(right.span)
            };
            if matches!(op.as_str(), "+" | "-")
                && let Some((name, args)) = self.delta_call(right)
            {
                value = self.add_delta(value, name, args, op == "-", right.span, place)?;
                continue;
            }
            let right = self.expr(right)?;
            value = self.binary(
                binary(op),
                value,
                right,
                place,
                if op == "or" { Form::Or } else { Form::Other },
            )?;
        }
        Ok(value)
    }

    fn conditional_expr(&mut self, then: &Expr, cond: &Expr, other: &Expr, span: Span) -> Result<Built, Rejected> {
        let then = self.expr(then)?;
        let cond = self.expr(cond)?;
        let other = self.expr(other)?;
        self.condition(cond, then, other, span)
    }

    fn comparison(&mut self, first: &Expr, rest: &[(String, Expr)], span: Span) -> Result<Built, Rejected> {
        let mut left = self.expr(first)?;
        let mut previous_span = first.span;
        let mut previous_none = matches!(first.kind.as_ref(), ExprKind::Nothing);
        let mut result = None;
        for (i, (op, expr)) in rest.iter().enumerate() {
            let place = if rest.len() == 1 {
                span
            } else {
                previous_span.through(expr.span)
            };
            let right = self.expr(expr)?;
            let copy = if i + 1 < rest.len() {
                Some(self.copy(&right)?)
            } else {
                None
            };
            let none = matches!(expr.kind.as_ref(), ExprKind::Nothing);
            let compare = if op == "in" || op == "not in" {
                let contains = self.builtin("contains", vec![right, left], place)?;
                if op == "not in" {
                    self.unary(Un::Not, contains, place)?
                } else {
                    contains
                }
            } else {
                let (left, right) = if previous_none && !none && matches!(op.as_str(), "==" | "!=") {
                    (right, left)
                } else {
                    (left, right)
                };
                let form = if (none || previous_none) && matches!(op.as_str(), "==" | "!=" | "is" | "is not") {
                    Form::NoneTest
                } else {
                    Form::Other
                };
                self.binary(binary(op), left, right, place, form)?
            };
            result = Some(if let Some(result) = result {
                self.binary(Bin::And, result, compare, span, Form::Other)?
            } else {
                compare
            });
            left = if let Some(copy) = copy {
                copy
            } else {
                return result.ok_or_else(|| Rule::Syntax.reject(span));
            };
            previous_none = none;
            previous_span = expr.span;
        }
        result.ok_or_else(|| Rule::Syntax.reject(span))
    }

    fn comprehension(&mut self, generator: &Expr) -> Result<Built, Rejected> {
        let ExprKind::Generator {
            item,
            var,
            second,
            list,
            predicate,
            ..
        } = generator.kind.as_ref()
        else {
            return Err(Rule::Shape.reject(generator.span));
        };
        let types = self.iteration_types(list, second.is_some());
        let scope = self.scope.len();
        let param = if second.is_some() {
            self.fresh()
        } else {
            word(var).to_owned()
        };
        self.iteration_targets(var, second.as_ref(), &types);
        // Item text precedes the iterable and predicate, but its variable scopes only item and predicate.
        let identity_filter = second.is_none()
            && predicate.is_some()
            && matches!(item.kind.as_ref(), ExprKind::Name(name) if name == &param);
        let mapped = if identity_filter {
            None
        } else {
            let body = self.expr(item)?;
            Some(self.items_bindings(body, var, second.as_ref(), &param)?)
        };
        self.scope.truncate(scope);
        self.bind(var)?;
        if let Some(second) = second {
            self.bind(second)?;
        }
        self.scope.truncate(scope);
        let mut list = self.iteration_source(list)?;
        self.iteration_targets(var, second.as_ref(), &types);
        if let Some(predicate) = predicate {
            let pred = self.expr(predicate)?;
            let pred = self.items_bindings(pred, var, second.as_ref(), &param)?;
            list = self.collection("filter", list, param.clone(), pred, generator.span, false)?;
            if identity_filter {
                self.scope.truncate(scope);
                return Ok(list);
            }
        }
        self.scope.truncate(scope);
        self.collection(
            "map",
            list,
            param,
            mapped.ok_or_else(|| Rule::Shape.reject(generator.span))?,
            generator.span,
            false,
        )
    }

    fn items_bindings(
        &mut self,
        body: Built,
        first: &Token,
        second: Option<&Token>,
        param: &str,
    ) -> Result<Built, Rejected> {
        let Some(second) = second else {
            return Ok(body);
        };
        let mut bind = Vec::new();
        let mut places = Vec::new();
        for (i, (token, field)) in [(first, "key"), (second, "value")].into_iter().enumerate() {
            let local = self.plain(Node::Local { name: param.to_owned() }, token.span)?;
            let value = self.make(
                Node::FieldGet {
                    of: Box::new(local.node),
                    field: field.to_owned(),
                },
                token.span,
                Form::Other,
                vec![("of".to_owned(), local.places)],
            )?;
            places.push((format!("bind/{i}/1"), value.places));
            bind.push((word(token).to_owned(), value.node));
        }
        let span = body.places.span;
        places.push(("body".to_owned(), body.places));
        self.make(
            Node::Let {
                bind,
                body: Box::new(body.node),
            },
            span,
            Form::Other,
            places,
        )
    }

    fn map_comprehension(&mut self, generator: &Expr, span: Span) -> Result<Built, Rejected> {
        let ExprKind::Generator {
            item,
            var,
            second,
            list,
            predicate,
            ..
        } = generator.kind.as_ref()
        else {
            return Err(Rule::Shape.reject(span));
        };
        let ExprKind::Pair(key, value) = item.kind.as_ref() else {
            return Err(Rule::Shape.reject(span));
        };
        let types = self.iteration_types(list, second.is_some());
        let scope = self.scope.len();
        let param = if second.is_some() {
            self.fresh()
        } else {
            word(var).to_owned()
        };
        self.iteration_targets(var, second.as_ref(), &types);
        let key = self.expr(key)?;
        let key = self.items_bindings(key, var, second.as_ref(), &param)?;
        let value = self.expr(value)?;
        let value = self.items_bindings(value, var, second.as_ref(), &param)?;
        self.scope.truncate(scope);
        self.bind(var)?;
        if let Some(second) = second {
            self.bind(second)?;
        }
        self.scope.truncate(scope);
        let mut list = self.iteration_source(list)?;
        self.iteration_targets(var, second.as_ref(), &types);
        if let Some(predicate) = predicate {
            let pred = self.expr(predicate)?;
            let pred = self.items_bindings(pred, var, second.as_ref(), &param)?;
            list = self.collection("filter", list, param.clone(), pred, span, false)?;
        }
        self.scope.truncate(scope);
        let places = vec![
            ("list".to_owned(), list.places),
            ("fn/key".to_owned(), key.places),
            ("fn/value".to_owned(), value.places),
        ];
        self.make(
            Node::ToMap {
                list: Box::new(list.node),
                func: MapLambda {
                    param,
                    key: Box::new(key.node),
                    value: Box::new(value.node),
                },
                values: ItemShape::default(),
            },
            span,
            Form::Other,
            places,
        )
    }

    fn collection(
        &mut self,
        kind: &str,
        list: Built,
        param: String,
        body: Built,
        span: Span,
        descending: bool,
    ) -> Result<Built, Rejected> {
        let key = if kind == "sorted" { "key/body" } else { "fn/body" };
        let places = vec![("list".to_owned(), list.places), (key.to_owned(), body.places)];
        let func = Lambda {
            param,
            body: Box::new(body.node),
        };
        let list = Box::new(list.node);
        let node = match kind {
            "map" => Node::Map {
                list,
                func,
                items: ItemShape::default(),
            },
            "filter" => Node::Filter { list, func },
            "next" => Node::Find { list, func },
            "all" => Node::All { list, func },
            "any" => Node::Any { list, func },
            "sorted" => Node::Sort {
                list,
                key: func,
                descending,
            },
            _ => return Err(Rule::Shape.reject(span)),
        };
        self.make(node, span, Form::Other, places)
    }

    fn call(&mut self, name: &str, args: &[Argument], span: Span) -> Result<Built, Rejected> {
        if self.functions.contains_key(name) {
            return self.apply(name, args, span);
        }
        match name {
            "group_by" => {
                let list = self.expr(&args.first().ok_or_else(|| Rule::Shape.reject(span))?.value)?;
                let ExprKind::Lambda(params, body) =
                    args.get(1).ok_or_else(|| Rule::Shape.reject(span))?.value.kind.as_ref()
                else {
                    return Err(Rule::Shape.reject(span));
                };
                let scope = self.scope.len();
                let param = self.bind(params.first().ok_or_else(|| Rule::Shape.reject(span))?)?;
                let body = self.expr(body)?;
                self.scope.truncate(scope);
                let places = vec![("list".to_owned(), list.places), ("fn/body".to_owned(), body.places)];
                return self.make(
                    Node::GroupBy {
                        list: Box::new(list.node),
                        func: Lambda {
                            param,
                            body: Box::new(body.node),
                        },
                    },
                    span,
                    Form::Other,
                    places,
                );
            }
            "len" | "unwrap_or" => {
                let first = self.expr(&args.first().ok_or_else(|| Rule::Shape.reject(span))?.value)?;
                if name == "len" {
                    return self.builtin("length", vec![first], span);
                }
                let default = self.expr(&args.get(1).ok_or_else(|| Rule::Shape.reject(span))?.value)?;
                return self.narrow(first, default, span);
            }
            "str" if matches!(args, [arg] if arg.name.is_none()) => return self.builtin_call("to_text", args, span),
            "min" | "max" if matches!(args, [arg] if arg.name.is_none()) => {
                return self.builtin_call(if name == "min" { "minimum" } else { "maximum" }, args, span);
            }
            "timedelta" | "relativedelta" | "datetime" => return Err(self.unsupported_call(name, args, span)),
            "sorted" => return self.sorted(args, span),
            "reduce" => return self.reduce(args, span),
            "next" => return self.find(args, span),
            "all" | "any" | "sum"
                if args
                    .first()
                    .is_some_and(|a| matches!(a.value.kind.as_ref(), ExprKind::Generator { .. })) =>
            {
                return self.quantified(name, &args.first().ok_or_else(|| Rule::Shape.reject(span))?.value, span);
            }
            "all" | "any" => {
                let param = self.fresh();
                let list = self.expr(&args.first().ok_or_else(|| Rule::Shape.reject(span))?.value)?;
                let body = self.plain(Node::Local { name: param.clone() }, span)?;
                return self.collection(name, list, param, body, span, false);
            }
            _ => {}
        }
        self.catalog_call(name, args, span)
    }

    /// `f(e, …)` for a `def`'d `f` (R-SYNTH-52): the arguments in order, no keywords.
    fn apply(&mut self, name: &str, args: &[Argument], span: Span) -> Result<Built, Rejected> {
        let mut nodes = Vec::new();
        let mut places = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            if let Some(keyword) = &arg.name {
                return Err(Rule::Expression
                    .reject(keyword.span)
                    .hint(hints::FUNCTION_ARGUMENTS_HINT));
            }
            let built = self.expr(&arg.value)?;
            nodes.push(built.node);
            places.push((format!("args/{i}"), built.places));
        }
        self.make(
            Node::Apply {
                func: name.to_owned(),
                args: nodes,
            },
            span,
            Form::Other,
            places,
        )
    }

    fn catalog_call(&mut self, name: &str, args: &[Argument], span: Span) -> Result<Built, Rejected> {
        if self.request.types.iter().any(|t| t.name == name) {
            return self.record(name, args, span);
        }

        if !self.request.builtins.iter().any(|b| {
            b.name == name
                && velme_builtins::Builtin::find(name).is_some_and(|b| b.function.is_some() && b.available(self.dates))
        }) && let Some(rejection) = python_builtin(
            name,
            Span {
                start: span.start,
                end: span.start + name.len(),
            },
        ) {
            if name == "int"
                && args
                    .first()
                    .and_then(|a| self.expr_type(&a.value))
                    .is_some_and(|ty| matches!(ty, Type::Text {}))
            {
                return Err(rejection.hint(hints::PARSE_NUMBER_HINT));
            }
            return Err(rejection);
        }
        self.builtin_call(name, args, span)
    }

    fn builtin_call(&mut self, name: &str, args: &[Argument], span: Span) -> Result<Built, Rejected> {
        self.check_date_call(name, args, span)?;
        let mut built = Vec::new();
        for arg in args {
            if let Some(name) = &arg.name {
                return Err(Rule::Expression.reject(name.span).hint(hints::BUILTIN_ARGUMENTS_HINT));
            }
            built.push(self.expr(&arg.value)?);
        }
        self.builtin(name, built, span)
    }

    fn items_method(&mut self, args: &[Argument], span: Span) -> Result<Built, Rejected> {
        let record_items = args
            .first()
            .and_then(|arg| self.expr_type(&arg.value))
            .is_some_and(|ty| match ty {
                Type::Record { name } => self
                    .request
                    .types
                    .iter()
                    .any(|t| t.name == name && t.fields.iter().any(|f| f.name == "items")),
                _ => false,
            });
        let mut result = self.builtin_call("entries", args, span)?;
        if record_items {
            result.places.form = Form::RecordItems;
            if let Some((_, arg)) = result.places.children.first_mut() {
                arg.form = Form::RecordItems;
            }
        }
        Ok(result)
    }

    fn join_method(&mut self, args: &[Argument], span: Span) -> Result<Built, Rejected> {
        let (receiver, args) = args.split_first().ok_or_else(|| Rule::Shape.reject(span))?;
        let receiver = self.expr(&receiver.value)?;
        let name = self.fresh();
        let mut built = Vec::new();
        for arg in args {
            if let Some(name) = &arg.name {
                return Err(Rule::Expression.reject(name.span).hint(hints::BUILTIN_ARGUMENTS_HINT));
            }
            built.push(self.expr(&arg.value)?);
        }
        self.builtin_with_saved_last_arg("join", name, receiver, built, span, span)
    }

    fn builtin_with_saved_last_arg(
        &mut self,
        builtin: &str,
        mut name: String,
        saved: Built,
        mut args: Vec<Built>,
        arg_span: Span,
        span: Span,
    ) -> Result<Built, Rejected> {
        // The synthetic binding must not capture an unbound source name in the other arguments.
        let names = args
            .iter()
            .flat_map(|arg| arg.node.preorder())
            .filter_map(|node| match node {
                Node::Local { name } => Some(name),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        while names.contains(&name) {
            name = self.fresh();
        }
        args.push(self.plain(Node::Local { name: name.clone() }, arg_span)?);
        let body = self.builtin(builtin, args, span)?;
        self.make(
            Node::Let {
                bind: vec![(name, saved.node)],
                body: Box::new(body.node),
            },
            span,
            Form::Other,
            vec![("bind/0/1".to_owned(), saved.places), ("body".to_owned(), body.places)],
        )
    }

    fn record(&mut self, name: &str, args: &[Argument], span: Span) -> Result<Built, Rejected> {
        let mut seen = BTreeSet::new();
        if args
            .iter()
            .any(|a| a.name.as_ref().is_none_or(|n| !seen.insert(word(n))))
        {
            return Err(Rule::Shape.reject(span).hint(hints::RECORD_HINT));
        }
        let mut fields = BTreeMap::new();
        let mut places = BTreeMap::new();
        for arg in args {
            let field = arg.name.as_ref().map(word).unwrap_or_default();
            let value = self.expr(&arg.value)?;
            places.insert(field.to_owned(), value.places);
            fields.insert(field.to_owned(), value.node);
        }
        self.make(
            Node::Record {
                ty: name.to_owned(),
                fields,
            },
            span,
            Form::Other,
            places
                .into_iter()
                .map(|(n, p)| (format!("fields/{}", pointer(&n)), p))
                .collect(),
        )
    }

    fn quantified(&mut self, name: &str, generator: &Expr, span: Span) -> Result<Built, Rejected> {
        if name == "sum" {
            let list = self.comprehension(generator)?;
            return self.builtin(name, vec![list], span);
        }
        let ExprKind::Generator {
            item,
            var,
            second,
            list,
            predicate,
            ..
        } = generator.kind.as_ref()
        else {
            return Err(Rule::Shape.reject(span));
        };
        let types = self.iteration_types(list, second.is_some());
        let scope = self.scope.len();
        let param = if second.is_some() {
            self.fresh()
        } else {
            word(var).to_owned()
        };
        self.iteration_targets(var, second.as_ref(), &types);
        let body = self.expr(item)?;
        let body = self.items_bindings(body, var, second.as_ref(), &param)?;
        self.scope.truncate(scope);
        self.bind(var)?;
        if let Some(second) = second {
            self.bind(second)?;
        }
        self.scope.truncate(scope);
        let mut list = self.iteration_source(list)?;
        self.iteration_targets(var, second.as_ref(), &types);
        if let Some(predicate) = predicate {
            let pred = self.expr(predicate)?;
            let pred = self.items_bindings(pred, var, second.as_ref(), &param)?;
            list = self.collection("filter", list, param.clone(), pred, generator.span, false)?;
        }
        self.scope.truncate(scope);
        self.collection(name, list, param, body, span, false)
    }

    fn sorted(&mut self, args: &[Argument], span: Span) -> Result<Built, Rejected> {
        let key = args.iter().find(|a| a.name.as_ref().is_some_and(|n| n.is("key")));
        let param = if key.is_none() { Some(self.fresh()) } else { None };
        let list = self.expr(&args.first().ok_or_else(|| Rule::Shape.reject(span))?.value)?;
        let mut descending = false;
        let mut lambda = None;
        for arg in args.iter().skip(1) {
            if arg.name.as_ref().is_some_and(|n| n.is("reverse")) {
                descending = matches!(arg.value.kind.as_ref(), ExprKind::Boolean(true));
            } else if let ExprKind::Lambda(params, body) = arg.value.kind.as_ref() {
                let scope = self.scope.len();
                let param = self.bind(params.first().ok_or_else(|| Rule::Shape.reject(span))?)?;
                let body = self.expr(body)?;
                self.scope.truncate(scope);
                lambda = Some((param, body));
            }
        }
        let (param, body) = if let Some(lambda) = lambda {
            lambda
        } else {
            let param = param.unwrap_or_default();
            let body = self.plain(Node::Local { name: param.clone() }, span)?;
            (param, body)
        };
        self.collection("sorted", list, param, body, span, descending)
    }

    fn reduce(&mut self, args: &[Argument], span: Span) -> Result<Built, Rejected> {
        let Some(ExprKind::Lambda(params, expr)) = args.first().map(|a| a.value.kind.as_ref()) else {
            return Err(Rule::Shape.reject(span));
        };
        let scope = self.scope.len();
        let acc = self.bind(params.first().ok_or_else(|| Rule::Shape.reject(span))?)?;
        let param = self.bind(params.get(1).ok_or_else(|| Rule::Shape.reject(span))?)?;
        let body = self.expr(expr)?;
        self.scope.truncate(scope);
        let list = self.expr(&args.get(1).ok_or_else(|| Rule::Shape.reject(span))?.value)?;
        let init = self.expr(&args.get(2).ok_or_else(|| Rule::Shape.reject(span))?.value)?;
        self.make(
            Node::Reduce {
                list: Box::new(list.node),
                init: Box::new(init.node),
                func: ReduceLambda {
                    acc,
                    param,
                    body: Box::new(body.node),
                },
            },
            span,
            Form::Other,
            vec![
                ("list".to_owned(), list.places),
                ("init".to_owned(), init.places),
                ("fn/body".to_owned(), body.places),
            ],
        )
    }

    fn find(&mut self, args: &[Argument], span: Span) -> Result<Built, Rejected> {
        let Some(ExprKind::Generator {
            var,
            list,
            predicate: Some(predicate),
            ..
        }) = args.first().map(|a| a.value.kind.as_ref())
        else {
            return Err(Rule::Shape.reject(span));
        };
        let types = self.iteration_types(list, false);
        let scope = self.scope.len();
        let param = self.bind(var)?;
        self.scope.truncate(scope);
        let list = self.iteration_source(list)?;
        self.iteration_targets(var, None, &types);
        let pred = self.expr(predicate)?;
        self.scope.truncate(scope);
        let found = self.collection("next", list, param, pred, span, false)?;
        let default = &args.get(1).ok_or_else(|| Rule::Shape.reject(span))?.value;
        if matches!(default.kind.as_ref(), ExprKind::Nothing) {
            Ok(found)
        } else {
            let default = self.expr(default)?;
            self.narrow(found, default, span)
        }
    }
}

/// `notation-10` with its hint by name, when `name` is a listed Python built-in (R-SYNTH-59).
pub(super) fn python_builtin(name: &str, span: Span) -> Option<Rejected> {
    const PYTHON: [&str; 19] = [
        "max",
        "min",
        "int",
        "float",
        "str",
        "bool",
        "list",
        "dict",
        "set",
        "tuple",
        "print",
        "enumerate",
        "zip",
        "map",
        "filter",
        "pow",
        "divmod",
        "isinstance",
        "type",
    ];
    if !PYTHON.contains(&name) {
        return None;
    }
    let rejection = Rule::PythonBuiltin.reject(span);
    Some(match name {
        "max" | "min" => rejection.hint(hints::MIN_MAX_HINT),
        "int" => rejection.hint(hints::INT_HINT),
        "float" => rejection.hint(hints::PARSE_NUMBER_HINT),
        "str" => rejection.hint(hints::STR_HINT),
        "pow" => rejection.hint(hints::POW_HINT),
        "divmod" => rejection.hint(Rule::Operator.reject(span).hint.as_deref().unwrap_or_default()),
        "map" | "filter" | "enumerate" | "zip" => rejection.hint(hints::COMPREHENSION_HINT),
        _ => rejection,
    })
}

use std::str::FromStr;

fn binary(op: &str) -> Bin {
    match op {
        "+" => Bin::Add,
        "-" => Bin::Sub,
        "*" => Bin::Mul,
        "/" => Bin::Div,
        "<" => Bin::Lt,
        "<=" => Bin::Le,
        ">" => Bin::Gt,
        ">=" => Bin::Ge,
        "!=" | "is not" => Bin::Ne,
        "and" => Bin::And,
        "or" => Bin::Or,
        _ => Bin::Eq,
    }
}
