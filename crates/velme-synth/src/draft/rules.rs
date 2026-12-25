//! The draft rules (R-DRAFT-05): what a draft must keep besides `velme check`.

use serde::{Serialize, Serializer};
use velme_diagnostics::{Code, Diagnostic, Span};
use velme_sema::hir::{Budget, DomainRule, Expr, ExprKind, FieldDef, Goal, GoalId, GoalKind, Keyword, Program};
use velme_sema::{SourceFile, analyze};

use super::extract::header;
use super::parts::{Declared, declared, reached, reached_by};
use super::{FILE, HEADER, MAX_CHECKS, MAX_EXAMPLES, MAX_GOALS, MAX_NAME, MAX_TYPES};
use crate::request::without_comments;

macro_rules! rules {
    ($($(#[$doc:meta])+ $name:ident = $id:literal, $sentence:literal;)+) => {
        /// A rule a draft breaks (R-DRAFT-05). Not a diagnostic code: the program may be valid Velme.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum DraftRule {
            $($(#[$doc])+ $name,)+
        }

        impl DraftRule {
            /// Every rule, in the order of R-DRAFT-05.
            pub const ALL: &[DraftRule] = &[$(DraftRule::$name,)+];

            /// The rule's stable id.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(DraftRule::$name => $id,)+
                }
            }

            /// The one sentence about it, for the person and for their assistant.
            pub fn sentence(self) -> &'static str {
                match self {
                    $(DraftRule::$name => $sentence,)+
                }
            }
        }
    };
}

rules! {
    /// The reply is over the cap, prose included.
    ReplyTooLong = "reply-too-long", "The reply is longer than 128 KiB. Send a shorter program.";
    /// No block and no `language:` line, or a block with another label.
    NoProgram = "no-program", "The reply holds no Velme program. Send the whole program in one code block labelled `velme`.";
    /// More than one block or program.
    SeveralPrograms = "several-programs", "The reply holds more than one code block or program. Send one program in one code block.";
    /// A fence that never ends.
    UnclosedBlock = "unclosed-block", "The code block never ends. Close it with a line of three backticks.";
    /// The first line isn't [`HEADER`].
    WrongHeader = "wrong-header", "The program must start with the line `language: velme/0.4`.";
    /// An `effects` line.
    Effects = "effects", "A draft can't have an `effects` line. Take a file's contents or today's date as an input instead.";
    /// A `budget` line.
    Budget = "budget", "A draft can't have a `budget` line. Leave it out.";
    /// A `when` or `choose` block.
    ConditionalCall = "conditional-call", "A draft can't use `when` or `choose` in `call:`. Say the choice in a plan instead.";
    /// An example with `given:`.
    Given = "given", "An example in a draft can't have `given:`. Leave it out.";
    /// More than [`MAX_GOALS`] goals.
    TooManyGoals = "too-many-goals", "A draft has at most 3 goals. One is best.";
    /// A goal without an example.
    NoExample = "no-example", "Every goal needs at least one example.";
    /// More than [`MAX_EXAMPLES`] examples of one goal.
    TooManyExamples = "too-many-examples", "A goal in a draft has at most 8 examples. Keep the ones that settle a rule.";
    /// More than [`MAX_CHECKS`] checks of one goal.
    TooManyChecks = "too-many-checks", "A goal in a draft has at most 4 checks. Keep the ones that matter most.";
    /// More than [`MAX_TYPES`] types.
    TooManyTypes = "too-many-types", "A draft has at most 12 types. Keep the ones the goals need.";
    /// A declared name over [`MAX_NAME`] characters.
    LongName = "long-name", "A name in a draft has at most 64 characters. Choose a shorter one.";
    /// A type no goal reaches.
    UnusedType = "unused-type", "No goal uses this type. Leave it out.";
    /// Not exactly one goal that no other calls.
    OneMainGoal = "one-main-goal", "The program needs one main goal that uses every other goal through its calls.";
    /// The main goal or a type differs from the [`FixedSignature`].
    Signature = "signature", "The main goal's line and its types must be exactly the ones that were asked for.";
}

impl Serialize for DraftRule {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The draft rules the checked `program` breaks, each with its place in `source`. Nothing is evaluated.
pub(super) fn broken(program: &Program, source: &str, signature: Option<&FixedSignature>) -> Vec<(usize, DraftRule)> {
    let mut found = Vec::new();
    for goal in &program.goals {
        let line = |word: Keyword| body_line(source, goal, word);
        if !goal.effects.is_empty() {
            let at = line(Keyword::Effects).unwrap_or(goal.name_span.start);
            found.push((at, DraftRule::Effects));
        }
        // The line can state the system caps, which the checked program doesn't tell from no line.
        let budget = line(Keyword::Budget);
        if budget.is_some() || goal.budget != Budget::SYSTEM {
            found.push((budget.unwrap_or(goal.name_span.start), DraftRule::Budget));
        }
        found.extend(goal.gates.iter().map(|g| (g.span.start, DraftRule::ConditionalCall)));
        let given = goal.examples.iter().filter_map(|e| e.given.first());
        found.extend(given.map(|stub| (stub.span.start, DraftRule::Given)));
        if goal.examples.is_empty() {
            found.push((goal.name_span.start, DraftRule::NoExample));
        }
        if let Some(example) = goal.examples.get(MAX_EXAMPLES) {
            found.push((example.span.start, DraftRule::TooManyExamples));
        }
        if let Some(check) = goal.checks.get(MAX_CHECKS) {
            found.push((check.span.start, DraftRule::TooManyChecks));
        }
    }
    if let Some(goal) = program.goals.get(MAX_GOALS) {
        found.push((goal.name_span.start, DraftRule::TooManyGoals));
    }
    let types = written(program);
    found.extend(over_limits(program, &types));
    let used = reached(program, &program.goals);
    let unused = types.iter().filter(|ty| !reached_by(&used, ty));
    found.extend(unused.map(|ty| (ty.span.start, DraftRule::UnusedType)));
    match main_goal(program) {
        Some(main) => {
            if let Some(signature) = signature {
                found.extend(
                    signature
                        .differences(program, main)
                        .map(|at| (at, DraftRule::Signature)),
                );
            }
        }
        None => {
            // At the second goal nobody calls, or at the header of a program without goals.
            let extra = uncalled(program).nth(1).and_then(|i| program.goals.get(i));
            let at = extra.map_or_else(|| header(source).unwrap_or_else(|at| at), |goal| goal.name_span.start);
            found.push((at, DraftRule::OneMainGoal));
        }
    }
    found
}

/// The types `program` itself declares, in source order.
fn written(program: &Program) -> Vec<Declared<'_>> {
    declared(program).into_iter().filter(|ty| ty.written).collect()
}

/// Where `program`, whose own types are `types`, breaks the limits on types and names, which a [`FixedSignature`] must
/// keep too.
fn over_limits(program: &Program, types: &[Declared<'_>]) -> Vec<(usize, DraftRule)> {
    let extra = types.get(MAX_TYPES).map(|ty| (ty.span.start, DraftRule::TooManyTypes));
    let long = long_names(program, types).into_iter();
    extra
        .into_iter()
        .chain(long.map(|at| (at, DraftRule::LongName)))
        .collect()
}

/// Where `program`, whose own types are `types`, declares a name over [`MAX_NAME`] characters. Every place that uses a
/// name repeats it in the items.
fn long_names(program: &Program, types: &[Declared<'_>]) -> Vec<usize> {
    let mut names: Vec<(&str, usize)> = Vec::new();
    let mut exprs: Vec<&Expr> = Vec::new();
    for ty in types {
        names.push((ty.name, ty.span.start));
        let record = ty.record.and_then(|id| program.record(id));
        names.extend(
            record
                .into_iter()
                .flat_map(|r| &r.fields)
                .map(|f| (f.name.as_str(), f.span.start)),
        );
        if let Some(DomainRule::Where { condition }) = ty.domain.and_then(|id| program.domain(id)).map(|d| &d.rule) {
            exprs.push(condition);
        }
    }
    for goal in &program.goals {
        names.push((&goal.name, goal.name_span.start));
        names.extend(goal.params.iter().map(|p| (p.name.as_str(), p.span.start)));
        for binding in &goal.bindings {
            let item = binding.each.iter().map(|each| each.item.as_str());
            names.extend(
                [binding.name.as_str()]
                    .into_iter()
                    .chain(item)
                    .map(|name| (name, binding.span.start)),
            );
        }
        exprs.extend(&goal.checks);
    }
    while let Some(e) = exprs.pop() {
        if let ExprKind::Quantified { var, .. } = &e.kind {
            names.push((var, e.span.start));
        }
        exprs.extend(e.children());
    }
    names
        .into_iter()
        .filter_map(|(name, at)| (name.chars().count() > MAX_NAME).then_some(at))
        .collect()
}

/// The goals no goal calls. Calls have no cycle, so every other goal is reached from one of them.
fn uncalled(program: &Program) -> impl Iterator<Item = usize> {
    let mut called = vec![false; program.goals.len()];
    for binding in program.goals.iter().flat_map(|goal| &goal.bindings) {
        if let Some(callee) = called.get_mut(binding.callee.0) {
            *callee = true;
        }
    }
    called
        .into_iter()
        .enumerate()
        .filter_map(|(i, called)| (!called).then_some(i))
}

/// The one goal that reaches every other, if there is one.
pub(super) fn main_goal(program: &Program) -> Option<usize> {
    let mut uncalled = uncalled(program);
    uncalled.next().filter(|_| uncalled.next().is_none())
}

/// Where the `effects` or `budget` line of `goal` starts. Both come before every other part of the body, so the search
/// ends there and never reads a plan. `goal` has no syntax error, so a line starting with a keyword is that part.
fn body_line(source: &str, goal: &Goal, word: Keyword) -> Option<usize> {
    let mut at = goal.span.start;
    for line in source.get(goal.span.start..goal.span.end)?.split_inclusive('\n') {
        let text = line.trim_start();
        let first = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next()?;
        if first == word.as_str() {
            return Some(at + line.len() - text.len());
        }
        if [Keyword::Call, Keyword::Plan, Keyword::Check, Keyword::Examples]
            .iter()
            .any(|part| part.as_str() == first)
        {
            return None;
        }
        at += line.len();
    }
    None
}

/// The main goal a host asks for: type declarations and one goal line (R-DRAFT-07).
#[derive(Debug, Clone)]
pub struct FixedSignature {
    program: Program,
    /// It as the host wrote it, without its comments, which is how the prompt asks for it (R-DRAFT-19).
    text: String,
}

impl FixedSignature {
    /// Reads `text`: `type` declarations and one `goal Name(…) -> T:` line, without a header. The diagnostics are the
    /// host's own mistakes, with spans in `text`.
    pub fn parse(text: &str) -> Result<Self, Vec<Diagnostic>> {
        // The goal line gets the least body that makes it a program.
        let source = format!("{HEADER}\n{}\n    plan: \"-\"\n", text.trim_end());
        // A diagnostic of `source` with its span in `text`.
        let moved = |mut d: Diagnostic| {
            let place = |at: usize| at.saturating_sub(HEADER.len() + 1).min(text.len());
            d.span = Span::new(place(d.span.start), place(d.span.end));
            d
        };
        let (program, diagnostics) = analyze(&SourceFile::new(FILE, source.as_str()));
        let errors: Vec<_> = diagnostics.into_iter().filter(Diagnostic::is_error).collect();
        if let (Some(program), true) = (program, errors.is_empty()) {
            let line_only = |goal: &Goal| {
                goal.kind == GoalKind::Leaf
                    && goal.effects.is_empty()
                    && body_line(&source, goal, Keyword::Budget).is_none()
            };
            if let [goal] = program.goals.as_slice()
                && line_only(goal)
            {
                // No draft could keep these rules and the signature.
                let over: Vec<_> = over_limits(&program, &written(&program))
                    .into_iter()
                    .map(|(at, rule)| Diagnostic::new(Code::UnexpectedToken, Span::new(at, at), rule.sentence()))
                    .collect();
                return if over.is_empty() {
                    Ok(FixedSignature {
                        program,
                        text: without_comments(text),
                    })
                } else {
                    Err(over.into_iter().map(moved).collect())
                };
            }
            return Err(vec![Diagnostic::new(
                Code::UnexpectedToken,
                Span::default(),
                "A fixed signature is type declarations and one goal line.",
            )]);
        }
        Err(errors.into_iter().map(moved).collect())
    }

    /// It as the host wrote it, without its comments.
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// The built-in types it reaches (`language/11` R-TYP-34), as `Name(field: Type, …)`.
    pub(super) fn built_in(&self) -> Vec<String> {
        let used = reached(&self.program, &self.program.goals);
        let types = declared(&self.program);
        let built_in = types.iter().filter(|ty| !ty.written && reached_by(&used, ty));
        let records = built_in.filter_map(|ty| self.program.record(ty.record?));
        records
            .map(|record| {
                let field = |f: &FieldDef| format!("{}: {}", f.name, self.program.type_name(&f.ty));
                let fields: Vec<_> = record.fields.iter().map(field).collect();
                format!("{}({})", record.name, fields.join(", "))
            })
            .collect()
    }

    /// Where `program`, whose main goal is `main`, differs.
    fn differences<'a>(&'a self, program: &'a Program, main: usize) -> impl Iterator<Item = usize> + 'a {
        let main_at = program.goals.get(main).map_or(0, |goal| goal.name_span.start);
        // The goal line, and every type it reaches.
        let same =
            velme_ir::signature(program, GoalId(main)).ok() == velme_ir::signature(&self.program, GoalId(0)).ok();
        let types = declared(program);
        let changed = written(&self.program).into_iter();
        let changed = changed.filter_map(move |wanted| match types.iter().find(|ty| ty.name == wanted.name) {
            Some(found) => (!same_type(&self.program, &wanted, program, found)).then_some(found.span.start),
            None => Some(main_at),
        });
        (!same).then_some(main_at).into_iter().chain(changed)
    }
}

/// Whether two declarations of one name are the same. A field's type counts by name: its own declaration is compared
/// too.
fn same_type(p: &Program, a: &Declared<'_>, q: &Program, b: &Declared<'_>) -> bool {
    match (a.domain, b.domain) {
        (Some(a), Some(b)) => {
            matches!((velme_ir::declaration_hash(p, a), velme_ir::declaration_hash(q, b)), (Ok(a), Ok(b)) if a == b)
        }
        (None, None) => {
            let fields = |program: &Program, ty: &Declared<'_>| {
                let record = ty.record.and_then(|id| program.record(id))?;
                let fields = record.fields.iter();
                Some(
                    fields
                        .map(|f| (f.name.clone(), program.type_name(&f.ty)))
                        .collect::<Vec<_>>(),
                )
            };
            fields(p, a) == fields(q, b)
        }
        _ => false,
    }
}
