//! Phase 3, resolve (`compiler/20` §3): the declaration namespace, record types and goal signatures
//! (`language/11` §7, `language/12` R-GOAL-02).

use std::collections::{BTreeMap, BTreeSet};

use velme_diagnostics::render::LineIndex;
use velme_diagnostics::{Code, Diagnostic, Span, did_you_mean};
use velme_syntax::ast::{self, BaseType, Decl, TypeExpr};
use velme_syntax::{BuiltinType, Features, LanguageVersion};

use crate::graph::shortest_cycle;
use crate::hir::{Budget, DomainId, FieldDef, Goal, GoalId, GoalKind, Param, RecordType, Type, TypeId};

/// The record types every program has without declaring them (`language/11` R-TYP-34).
pub const PRELUDE: [&str; 3] = ["OutputFile", "HttpResponse", "HttpHeader"];

/// What a declared name refers to.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Declared {
    Type(TypeId),
    /// A domain; a record domain's underlying record too, which its constructor builds (R-TYP-28).
    Domain(DomainId, Option<TypeId>),
    Goal(GoalId),
}

impl Declared {
    /// The record a constructor of this name builds, if any.
    pub fn record(self) -> Option<TypeId> {
        match self {
            Declared::Type(id) | Declared::Domain(_, Some(id)) => Some(id),
            Declared::Domain(_, None) | Declared::Goal(_) => None,
        }
    }
}

/// A domain declaration with its base resolved (`language/11` §7.1).
pub(crate) struct DomainSource<'a> {
    pub name: &'a ast::Ident,
    /// `Number`, `Text`, the underlying record, or [`Type::Error`] for an invalid base.
    pub base: Type,
    pub rule: Rule<'a>,
    pub span: Span,
}

/// A domain's closed set or condition, as written.
#[derive(Clone, Copy)]
pub(crate) enum Rule<'a> {
    OneOf(&'a [ast::Literal]),
    Where(&'a ast::Expr),
}

/// The file's declarations after resolving, for the later phases.
pub(crate) struct Scope<'a> {
    pub features: Features,
    /// Type and goal names (R-TYP-19); a name declared twice keeps its first declaration.
    pub names: BTreeMap<&'a str, Declared>,
    /// Each domain, by [`DomainId`].
    pub domains: Vec<DomainSource<'a>>,
    /// Names of declarations that failed to parse or hold an error: references to them are not reported again
    /// (R-SYN-17).
    pub failed: BTreeSet<&'a str>,
    /// Each goal's declaration, by [`GoalId`].
    pub goals: Vec<&'a ast::GoalDecl>,
    /// Goals whose name is taken, with their signatures: their bodies are checked too (CC-ERR-04).
    pub unnamed_goals: Vec<(&'a ast::GoalDecl, Goal)>,
    /// Domains whose name is taken: their conditions are checked too, like goals' (CC-ERR-04). A record domain's base
    /// is [`Type::Error`] here, since its record has no id.
    pub unnamed_domains: Vec<DomainSource<'a>>,
}

impl Scope<'_> {
    pub fn builtin_type(&self, name: &str) -> Option<BuiltinType> {
        BuiltinType::from_name(name).filter(|ty| *ty != BuiltinType::Date || self.features.dates)
    }

    /// Whether `name` belongs to a declaration that already has an error.
    pub fn is_failed(&self, name: &str) -> bool {
        self.failed.contains(name)
    }
}

/// Resolves the declarations of `program`. A type or goal declared twice keeps its first declaration; the other is
/// still checked, so its own mistakes are reported too (CC-ERR-04).
///
/// D-64 needs no lint here: built-in function names are snake_case, so a type or goal named like one already gets the
/// naming warning, whose suggested name doesn't collide (R-SYN-06).
pub(crate) fn resolve<'a>(
    program: &'a ast::Program,
    features: Features,
    text: &str,
    diags: &mut Vec<Diagnostic>,
) -> (Vec<RecordType>, Vec<Goal>, Scope<'a>) {
    let lines = LineIndex::new(text);
    let mut scope = Scope {
        features,
        names: BTreeMap::new(),
        domains: Vec::new(),
        failed: program
            .failed
            .iter()
            .filter_map(|d| d.name.as_ref().map(|n| n.name.as_str()))
            .collect(),
        goals: Vec::new(),
        unnamed_goals: Vec::new(),
        unnamed_domains: Vec::new(),
    };
    let mut type_decls = Vec::new();
    // Declarations whose name is taken: checked, never referenced.
    let mut unnamed: Vec<&Decl> = Vec::new();
    let mut first_span: BTreeMap<&str, Span> = BTreeMap::new();
    let mut domain_decls: Vec<&Decl> = Vec::new();
    for decl in &program.decls {
        let name = decl.name();
        if PRELUDE.contains(&name.name.as_str()) {
            diags.push(
                Diagnostic::new(
                    Code::DuplicateDeclaration,
                    name.span,
                    format!("`{}` is already the name of a prelude record.", name.name),
                )
                .with_help("choose a different name"),
            );
            unnamed.push(decl);
            continue;
        }
        let reserved = if scope.features.reserve_map_and_date && name.name == "Map" {
            Some("Map")
        } else {
            scope.builtin_type(&name.name).map(BuiltinType::as_str)
        };
        if let Some(reserved) = reserved {
            diags.push(
                Diagnostic::new(
                    Code::DuplicateDeclaration,
                    name.span,
                    format!("`{reserved}` is already the name of a built-in type."),
                )
                .with_help("choose a different name"),
            );
            // A goal of this name is still called elsewhere; those calls aren't reported again.
            scope.failed.insert(&name.name);
            unnamed.push(decl);
            continue;
        }
        if let Some(&first) = first_span.get(name.name.as_str()) {
            diags.push(already_defined(&name.name, name.span, first, &lines));
            unnamed.push(decl);
            continue;
        }
        first_span.insert(&name.name, name.span);
        match decl {
            Decl::Type(t) if t.condition.is_some() => {
                let record = TypeId(type_decls.len());
                let domain = DomainId(domain_decls.len());
                scope.names.insert(&name.name, Declared::Domain(domain, Some(record)));
                type_decls.push(t);
                domain_decls.push(decl);
            }
            Decl::Type(t) => {
                scope.names.insert(&name.name, Declared::Type(TypeId(type_decls.len())));
                type_decls.push(t);
            }
            Decl::Domain(_) => {
                scope
                    .names
                    .insert(&name.name, Declared::Domain(DomainId(domain_decls.len()), None));
                domain_decls.push(decl);
            }
            Decl::Goal(g) => {
                scope
                    .names
                    .insert(&name.name, Declared::Goal(GoalId(scope.goals.len())));
                scope.goals.push(g);
            }
        }
    }

    let first_prelude = type_decls.len();
    for (offset, name) in PRELUDE.iter().enumerate() {
        scope.names.insert(name, Declared::Type(TypeId(first_prelude + offset)));
    }

    // Bases first: a field or parameter of a domain type carries its base (R-TYP-30).
    scope.domains = domain_decls
        .iter()
        .map(|decl| domain_source(decl, &scope, diags))
        .collect();
    let mut types: Vec<RecordType> = type_decls
        .iter()
        .map(|t| record_type(t, &scope, &lines, diags))
        .collect();
    let span = Span::new(0, 0);
    let field = |name: &str, ty| FieldDef {
        json_key: None,
        name: name.to_owned(),
        ty,
        span,
    };
    types.extend([
        RecordType::new(
            PRELUDE[0].to_owned(),
            vec![field("path", Type::Text), field("text", Type::Text)],
            span,
        ),
        RecordType::new(
            PRELUDE[1].to_owned(),
            vec![
                field("status", Type::Number),
                field("headers", Type::List(Box::new(Type::Record(TypeId(first_prelude + 2))))),
                field("body", Type::Text),
            ],
            span,
        ),
        RecordType::new(
            PRELUDE[2].to_owned(),
            vec![field("name", Type::Text), field("value", Type::Text)],
            span,
        ),
    ]);
    report_recursive_types(&types, &type_decls, diags);
    let goals = scope
        .goals
        .iter()
        .map(|g| goal_signature(g, &scope, &lines, diags))
        .collect();
    for decl in unnamed {
        match decl {
            Decl::Type(t) => {
                drop(record_type(t, &scope, &lines, diags));
                if let Some(condition) = &t.condition {
                    scope.unnamed_domains.push(DomainSource {
                        name: &t.name,
                        base: Type::Error,
                        rule: Rule::Where(condition),
                        span: t.span,
                    });
                }
            }
            Decl::Domain(_) => {
                let source = domain_source(decl, &scope, diags);
                scope.unnamed_domains.push(source);
            }
            Decl::Goal(g) => {
                let goal = goal_signature(g, &scope, &lines, diags);
                scope.unnamed_goals.push((g, goal));
            }
        }
    }
    (types, goals, scope)
}

/// A domain declaration with its base checked: only `Number`, `Text`, or a record domain's own fields (R-TYP-28);
/// anything else is `VL0209` (R-TYP-29, AC-TYP-32).
fn domain_source<'a>(decl: &'a Decl, scope: &Scope<'a>, diags: &mut Vec<Diagnostic>) -> DomainSource<'a> {
    let (name, base, rule, span) = match decl {
        Decl::Type(t) => {
            let record = match scope.names.get(t.name.name.as_str()) {
                Some(Declared::Domain(_, Some(id))) => Type::Record(*id),
                _ => Type::Error,
            };
            let rule = t.condition.as_ref().map_or(Rule::OneOf(&[]), Rule::Where);
            return DomainSource {
                name: &t.name,
                base: record,
                rule,
                span: t.span,
            };
        }
        Decl::Domain(d) => (
            &d.name,
            &d.base,
            match &d.rule {
                ast::DomainRule::OneOf { members } => Rule::OneOf(members),
                ast::DomainRule::Where { condition } => Rule::Where(condition),
            },
            d.span,
        ),
        Decl::Goal(g) => (&g.name, &g.output, Rule::OneOf(&[]), g.span),
    };
    let invalid = |reason: String, help: &str| {
        Diagnostic::new(
            Code::InvalidDomain,
            base.span,
            format!("Domain `{}` is invalid: {reason}.", name.name),
        )
        .with_help(help.to_owned())
    };
    let plain = "a domain's base is `Number` or `Text`; write `List<…>` or `?` where the domain is used";
    let ty = match &base.base {
        _ if base.optional => Err(invalid("its base can't be optional".to_owned(), plain)),
        BaseType::List { .. } => Err(invalid("its base can't be a list".to_owned(), plain)),
        BaseType::Named { name: base_name } => match scope.builtin_type(&base_name.name) {
            Some(BuiltinType::Number) => Ok(Type::Number),
            Some(BuiltinType::Text) => Ok(Type::Text),
            Some(BuiltinType::Date) => Err(invalid(
                "its base can't be `Date`".to_owned(),
                "Date domains aren't in Velme yet",
            )),
            Some(other) => Err(invalid(
                format!("its base can't be `{}`", other.as_str()),
                "a domain's base is `Number` or `Text`, or it is a record with its own fields",
            )),
            None => match scope.names.get(base_name.name.as_str()) {
                Some(Declared::Type(_) | Declared::Domain(_, Some(_))) => Err(invalid(
                    format!("its base can't be the record `{}`", base_name.name),
                    &format!(
                        "write a record domain with its own fields, like `type {} where …:` followed by the fields",
                        name.name
                    ),
                )),
                Some(Declared::Domain(..)) => Err(invalid(
                    format!("its base can't be another domain, `{}`", base_name.name),
                    "use that domain's own base, `Number` or `Text`, and repeat the condition",
                )),
                _ => Ok(resolve_type(base, scope, diags)),
            },
        },
    };
    let base = ty.unwrap_or_else(|diag| {
        diags.push(diag);
        Type::Error
    });
    DomainSource { name, base, rule, span }
}

/// A record type with its fields resolved; a field declared twice is reported and left out (R-TYP-16).
fn record_type(
    decl: &ast::TypeDecl,
    scope: &Scope<'_>,
    lines: &LineIndex<'_>,
    diags: &mut Vec<Diagnostic>,
) -> RecordType {
    let mut seen: BTreeMap<&str, Span> = BTreeMap::new();
    let mut fields = Vec::new();
    let mut keys = BTreeMap::new();
    for field in &decl.fields {
        if let Some(&first) = seen.get(field.name.name.as_str()) {
            diags.push(already_defined(&field.name.name, field.name.span, first, lines));
            continue;
        }
        seen.insert(&field.name.name, field.name.span);
        let key = field.json_key.as_deref().unwrap_or(&field.name.name);
        if let Some(&first) = keys.get(key) {
            diags.push(already_defined(
                &key.escape_debug().to_string(),
                field.name.span,
                first,
                lines,
            ));
        } else {
            keys.insert(key, field.name.span);
        }
        fields.push(FieldDef {
            json_key: field.json_key.clone(),
            name: field.name.name.clone(),
            ty: declared_type(&field.ty, scope, diags),
            span: field.span,
        });
    }
    RecordType::new(decl.name.name.clone(), fields, decl.span)
}

/// A goal's signature. A parameter declared twice is reported but kept, so the goal's input count stays as written
/// and calls to it aren't reported again (R-GOAL-02).
fn goal_signature(decl: &ast::GoalDecl, scope: &Scope<'_>, lines: &LineIndex<'_>, diags: &mut Vec<Diagnostic>) -> Goal {
    let mut seen: BTreeMap<&str, Span> = BTreeMap::new();
    let params = decl
        .params
        .iter()
        .map(|param| {
            if let Some(&first) = seen.get(param.name.name.as_str()) {
                diags.push(already_defined(&param.name.name, param.name.span, first, lines));
            } else {
                seen.insert(&param.name.name, param.name.span);
            }
            Param {
                name: param.name.name.clone(),
                ty: declared_type(&param.ty, scope, diags),
                span: param.span,
            }
        })
        .collect();
    let mut effects = BTreeSet::new();
    for effect in decl.effects.iter().flatten() {
        let message = if !velme_builtins::capabilities(scope.features.send).any(|name| name == effect.name) {
            format!(
                "`{}` isn't an effect Velme knows. Effects are: {}.",
                effect.name,
                velme_builtins::capabilities(scope.features.send)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else if !effects.insert(effect.name.clone()) {
            format!(
                "`{}` is listed twice in `{}`'s `effects` line.",
                effect.name, decl.name.name
            )
        } else {
            continue;
        };
        diags.push(Diagnostic::new(Code::InvalidEffects, effect.span, message));
    }
    Goal {
        name: decl.name.name.clone(),
        params,
        output: declared_type(&decl.output, scope, diags),
        kind: GoalKind::Leaf,
        effects: effects.into_iter().collect(),
        budget: Budget::SYSTEM,
        bindings: Vec::new(),
        gates: Vec::new(),
        plan: decl.plan.as_ref().map(|p| p.text.clone()),
        checks: Vec::new(),
        examples: Vec::new(),
        span: decl.span,
        name_span: decl.name.span,
    }
}

/// `VL0203` for `name` at `span`, first declared at `first`.
fn already_defined(name: &str, span: Span, first: Span, lines: &LineIndex<'_>) -> Diagnostic {
    let line = lines.locate(first).line;
    Diagnostic::new(
        Code::DuplicateDeclaration,
        span,
        format!("`{name}` is already defined on line {line}."),
    )
    .with_help("rename one of them")
}

/// The type of a parameter, field or output: [`resolve_type`], and never `Nothing` or `Nothing?` (R-TYP-03).
fn declared_type(expr: &TypeExpr, scope: &Scope<'_>, diags: &mut Vec<Diagnostic>) -> Type {
    let ty = resolve_type(expr, scope, diags);
    let only_nothing = match &ty {
        Type::Nothing => true,
        Type::Optional(inner) => **inner == Type::Nothing,
        _ => false,
    };
    if !only_nothing {
        return ty;
    }
    diags.push(
        Diagnostic::new(
            Code::TypeMismatch,
            expr.span,
            "A value that can only be `nothing` carries no information.",
        )
        .with_help("use the type of the value, with `?` if it may be missing, like `Number?`"),
    );
    Type::Error
}

/// Resolves a written type (`language/11` §2): `VL0201` for a name that isn't a type.
pub(crate) fn resolve_type(expr: &TypeExpr, scope: &Scope<'_>, diags: &mut Vec<Diagnostic>) -> Type {
    let base = match &expr.base {
        BaseType::List { element } => Type::List(Box::new(resolve_type(element, scope, diags))),
        BaseType::Named { name } => named_type(name, scope, diags),
    };
    match base {
        Type::Error => Type::Error,
        base if expr.optional => Type::Optional(Box::new(base)),
        base => base,
    }
}

fn named_type(name: &ast::Ident, scope: &Scope<'_>, diags: &mut Vec<Diagnostic>) -> Type {
    match scope.builtin_type(&name.name) {
        Some(BuiltinType::Number) => return Type::Number,
        Some(BuiltinType::Text) => return Type::Text,
        Some(BuiltinType::Date) => return Type::Date,
        Some(BuiltinType::Boolean) => return Type::Boolean,
        Some(BuiltinType::Nothing) => return Type::Nothing,
        Some(BuiltinType::List) => {
            diags.push(
                Diagnostic::new(Code::UnknownType, name.span, "`List` needs to say what it holds.")
                    .with_help("write the type of its items in `< >`, like `List<Number>`"),
            );
            return Type::Error;
        }
        None => {}
    }
    match scope.names.get(name.name.as_str()) {
        Some(Declared::Type(id)) => Type::Record(*id),
        Some(Declared::Domain(id, _)) => match scope.domains.get(id.0).map(|d| &d.base) {
            Some(Type::Error) | None => Type::Error,
            Some(base) => Type::Domain(*id, Box::new(base.clone())),
        },
        Some(Declared::Goal(_)) => {
            diags.push(
                Diagnostic::new(
                    Code::UnknownType,
                    name.span,
                    format!("`{}` is a goal, not a type.", name.name),
                )
                .with_help("use a type here, like `Number` or a `type` declared in this file"),
            );
            Type::Error
        }
        None if scope.is_failed(&name.name) => Type::Error,
        None => {
            let types = BuiltinType::ALL
                .iter()
                .filter(|ty| **ty != BuiltinType::Date || scope.features.dates)
                .map(|t| t.as_str())
                .chain(scope.names.iter().filter_map(|(n, d)| match d {
                    Declared::Type(_) | Declared::Domain(..) => Some(*n),
                    Declared::Goal(_) => None,
                }));
            let diag = Diagnostic::new(
                Code::UnknownType,
                name.span,
                format!("I don't know a type called `{}`.", name.name),
            );
            let help = if name.name == "Date" {
                LanguageVersion::dates_help()
            } else {
                did_you_mean(&name.name, types)
                    .unwrap_or_else(|| "declare it with `type`, or use `Number`, `Text` or `Boolean`".to_owned())
            };
            diags.push(diag.with_help(help));
            Type::Error
        }
    }
}

/// The record types `ty` mentions directly, through `List` and `?`.
fn mentioned_records(ty: &Type, out: &mut Vec<TypeId>) {
    match ty {
        Type::Record(id) => out.push(*id),
        Type::Optional(inner) | Type::List(inner) | Type::Domain(_, inner) => mentioned_records(inner, out),
        Type::Map(key, value) | Type::Entry(key, value) => {
            mentioned_records(key, out);
            mentioned_records(value, out);
        }
        Type::Number | Type::Text | Type::Date | Type::Boolean | Type::Nothing | Type::Error => {}
    }
}

/// R-TYP-18: `VL0208` once per cycle of record types, at its first type in source order, with the path.
fn report_recursive_types(types: &[RecordType], decls: &[&ast::TypeDecl], diags: &mut Vec<Diagnostic>) {
    // For each type, the types its fields mention, in field order, with the field.
    let edges: Vec<Vec<(TypeId, usize)>> = types
        .iter()
        .map(|t| {
            let mut out = Vec::new();
            for (i, field) in t.fields.iter().enumerate() {
                let mut ids = Vec::new();
                mentioned_records(&field.ty, &mut ids);
                out.extend(ids.into_iter().map(|id| (id, i)));
            }
            out
        })
        .collect();
    let mut reported: BTreeSet<TypeId> = BTreeSet::new();
    for start in (0..types.len()).map(TypeId) {
        if reported.contains(&start) {
            continue;
        }
        let Some(cycle) = shortest_cycle(start, |t: TypeId| edges.get(t.0).map_or(&[][..], Vec::as_slice)) else {
            continue;
        };
        reported.extend(cycle.iter().map(|&(id, _)| id));
        let name = |id: TypeId| types.get(id.0).map_or("?", |t| t.name.as_str());
        let path: Vec<&str> = cycle
            .iter()
            .map(|&(id, _)| name(id))
            .chain(std::iter::once(name(start)))
            .collect();
        let (Some(decl), Some(&(_, field))) = (decls.get(start.0), cycle.first()) else {
            continue;
        };
        let mut diag = Diagnostic::new(
            Code::RecursiveType,
            decl.name.span,
            format!("`{}` contains itself, which Velme doesn't allow yet.", decl.name.name),
        )
        .with_note(path.join(" → "));
        let span = types.get(start.0).and_then(|t| t.fields.get(field)).map(|f| f.span);
        if let Some(field) = decl.fields.iter().find(|f| Some(f.span) == span) {
            diag = diag.with_label(field.span, "this field leads back to it");
        }
        diags.push(diag.with_help("store the related values in a separate list instead of inside each other"));
    }
}
