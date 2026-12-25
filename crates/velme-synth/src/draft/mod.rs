//! Drafting (`compiler/23`, D-381): asking an assistant for a program, reading its reply into items the user confirms one
//! by one, asking again when it is refused, and assembling the confirmed items into source. A draft is untrusted text (INV-1): no goal of it runs here, and nothing is
//! locked or lowered to an artifact.

mod ask;
mod assemble;
mod expr;
mod extract;
mod literal;
mod marks;
mod parts;
mod retry;
mod rules;
mod types;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value as Json};
use velme_check::GoalChecks;
use velme_diagnostics::render::LineIndex;
use velme_diagnostics::{Code, Diagnostic, Severity, Span};
use velme_sema::hir::{GoalId, GoalKind, Program};
use velme_sema::{SourceFile, analyze};

use crate::request::json;

pub use ask::{
    Excerpt, ExcerptError, LineEnd, MAX_DESCRIPTION, MAX_EXCERPT, MAX_EXCERPT_LINES, MAX_PROMPT, PromptError, excerpt,
    fixed_text, prompt, version,
};
pub use assemble::{Added, AssembleError, Assembled, Edit, ItemDiagnostic, Related, assemble};
pub use expr::{Expr, ExprKind, FieldValue};
pub use literal::{LiteralError, Literals};
pub use marks::Mark;
pub use retry::retry;
pub use rules::{DraftRule, FixedSignature};
pub use types::TypeEntry;

use parts::{Parts, Place, compose};
use types::Types;

/// The one header a draft may have, and the one [`assemble`] writes (R-DRAFT-02).
pub const HEADER: &str = "language: velme/0.4";
/// The most goals of a draft, wired ones included (D-377).
pub const MAX_GOALS: usize = 3;
/// The most types of a draft, a file result's prelude ones not counted (D-382).
pub const MAX_TYPES: usize = 12;
/// The most characters of a name a draft declares (D-382).
pub const MAX_NAME: usize = 64;
/// The most examples of one goal (D-381).
pub const MAX_EXAMPLES: usize = 8;
/// The most checks of one goal (D-381).
pub const MAX_CHECKS: usize = 4;
/// The most refusals [`read`] returns (R-DRAFT-08).
pub const MAX_REFUSALS: usize = 16;

/// The path diagnostics are made with; no host shows it.
const FILE: &str = "draft.velme";

/// Which part of its goal an [`ItemId`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Part {
    Goal,
    Check(usize),
    Example(usize),
    /// An example the user added after the build, by its place among those of its goal (R-DRAFT-23).
    Added(usize),
}

/// An item's id, from its position at reading and nothing else (R-DRAFT-10): `g0`, `g0.check1`, `g0.example2`. That text
/// is its JSON form too. `g0.added0` is the first example the user added to `g0`, which no reply can hold (R-DRAFT-23).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ItemId {
    goal: usize,
    part: Part,
}

impl ItemId {
    /// The id of the goal at `goal` in source order.
    pub fn of_goal(goal: usize) -> Self {
        ItemId { goal, part: Part::Goal }
    }

    /// The id of its goal: itself for a goal.
    pub fn goal(self) -> Self {
        Self::of_goal(self.goal)
    }

    fn check(goal: usize, index: usize) -> Self {
        ItemId {
            goal,
            part: Part::Check(index),
        }
    }

    fn example(goal: usize, index: usize) -> Self {
        ItemId {
            goal,
            part: Part::Example(index),
        }
    }

    fn added(goal: usize, index: usize) -> Self {
        ItemId {
            goal,
            part: Part::Added(index),
        }
    }
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.part {
            Part::Goal => write!(f, "g{}", self.goal),
            Part::Check(index) => write!(f, "g{}.check{index}", self.goal),
            Part::Example(index) => write!(f, "g{}.example{index}", self.goal),
            Part::Added(index) => write!(f, "g{}.added{index}", self.goal),
        }
    }
}

/// Text that isn't an [`ItemId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotAnItemId;

impl fmt::Display for NotAnItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("this isn't the id of a draft item")
    }
}

impl std::error::Error for NotAnItemId {}

impl FromStr for ItemId {
    type Err = NotAnItemId;

    fn from_str(text: &str) -> Result<Self, NotAnItemId> {
        let read = || {
            let (goal, part) = match text.strip_prefix('g')?.split_once('.') {
                None => (text.strip_prefix('g')?, Part::Goal),
                Some((goal, part)) => {
                    let index = |kind: &str| part.strip_prefix(kind)?.parse().ok();
                    let check = index("check").map(Part::Check);
                    let example = || index("example").map(Part::Example);
                    let added = || index("added").map(Part::Added);
                    (goal, check.or_else(example).or_else(added)?)
                }
            };
            let id = ItemId {
                goal: goal.parse().ok()?,
                part,
            };
            // One spelling per id: `g+0` and `g00` aren't one.
            (id.to_string() == text).then_some(id)
        };
        read().ok_or(NotAnItemId)
    }
}

impl Serialize for ItemId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ItemId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// Why a reply was refused: a diagnostic code or a draft rule (R-DRAFT-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// What `velme check` reports.
    Code(Code),
    /// A draft rule.
    Rule(DraftRule),
}

/// One refusal of a reply: why and where, and never anything from the reply itself (R-DRAFT-08).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Refusal {
    /// Why.
    #[serde(flatten)]
    pub reason: Reason,
    /// The 1-based line in the reply as it was pasted.
    pub line: usize,
    /// The 1-based column there, in Unicode scalar values.
    pub column: usize,
}

/// An accepted draft (R-DRAFT-09, R-DRAFT-10). As JSON it is what a host shows; assembling it needs this value, and
/// reading the same reply again gives the same one.
#[derive(Debug, Clone, Serialize)]
pub struct Draft {
    /// The main goal, which reaches every other.
    pub root: ItemId,
    /// The items, a goal after the ones it calls, each goal followed by its checks and its examples.
    pub items: Vec<Item>,
    /// The distinct types the items use, in order of first use. A type is named by its place here.
    pub types: Vec<TypeEntry>,
    /// The declared types the goals reach, in the order the goals list them. A goal's card shows every one of
    /// [`GoalItem::reaches`]: confirming the goal accepts them.
    pub declared: Vec<TypeItem>,
    #[serde(skip)]
    parts: Parts,
    /// Every item assembled, and what it means.
    #[serde(skip)]
    source: String,
    #[serde(skip)]
    program: Program,
}

impl Draft {
    /// The checked program of the whole draft, for the types of its values.
    pub fn program(&self) -> &Program {
        &self.program
    }

    /// The whole draft as [`assemble`] writes it: [`Draft::program`]'s source.
    pub fn source(&self) -> &str {
        &self.source
    }
}

/// One thing the user confirms (R-DRAFT-09). Every text in it is untrusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    /// Its id.
    pub id: ItemId,
    /// Its source without comments: a check's condition, an example, or a goal's declaration, calls and plan.
    pub source: String,
    /// The warnings about it, or about a type it reaches.
    pub warnings: Vec<Finding>,
    /// What the user should know before confirming it (R-DRAFT-11).
    pub marks: Vec<Mark>,
    /// What it is.
    pub content: Content,
}

/// What an [`Item`] is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Content {
    /// A goal without its checks and examples.
    Goal(GoalItem),
    /// A check of a goal.
    Check(CheckItem),
    /// An example of a goal.
    Example(ExampleItem),
}

/// A drafted goal (R-DRAFT-09).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoalItem {
    /// Its name.
    pub name: String,
    /// What is synthesized for it: nothing for a wired goal, which is never built.
    pub goal_kind: GoalKind,
    /// Its plan; only a wired goal may have none.
    pub plan: Option<String>,
    /// Its inputs, in order.
    pub inputs: Vec<TypedName>,
    /// Its result's type, as a place in [`Draft::types`].
    pub result: usize,
    /// The names of the declared types it reaches, through its checks and calls too, in source order. [`Draft::declared`]
    /// says what they are.
    pub reaches: Vec<String>,
    /// Its `call` lines, in order.
    pub calls: Vec<Call>,
    /// The goals it calls, which are confirmed before it.
    pub after: Vec<ItemId>,
}

/// An input or a field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TypedName {
    /// Its name.
    pub name: String,
    /// Its type, as a place in [`Draft::types`].
    #[serde(rename = "type")]
    pub ty: usize,
}

/// A declared type a goal reaches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TypeItem {
    /// Its name.
    pub name: String,
    /// Its declaration without comments; none for a prelude type (`language/11` R-TYP-34).
    pub source: Option<String>,
    /// What it is.
    pub shape: Shape,
}

/// What a declared type admits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Shape {
    /// A record, with its `where` condition if it has one.
    Record {
        /// Its fields, in order.
        fields: Vec<TypedName>,
        /// The condition on the whole record.
        #[serde(rename = "where", skip_serializing_if = "Option::is_none")]
        condition: Option<Expr>,
    },
    /// A closed set of texts.
    OneOf {
        /// Its members, in order.
        members: Vec<String>,
    },
    /// A Number or Text with a condition on `value`.
    Where {
        /// The type it narrows, as a place in [`Draft::types`].
        base: usize,
        /// The condition.
        #[serde(rename = "where")]
        condition: Expr,
    },
}

/// One line of a `call` block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Call {
    /// The name it makes, `result` for a wired goal's answer.
    pub name: String,
    /// The goal it calls.
    pub goal: ItemId,
    /// That goal's name.
    pub callee: String,
    /// The list it goes over, when it calls the goal once per item.
    #[serde(rename = "for", skip_serializing_if = "Option::is_none")]
    pub each: Option<Each>,
    /// One argument per input of the goal it calls, by name.
    pub args: Vec<FieldValue>,
    /// The line as written, without comments.
    pub source: String,
}

/// `for item in list:` of a [`Call`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Each {
    /// The item's name.
    pub item: String,
    /// The list.
    pub list: Expr,
}

/// A drafted check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckItem {
    /// Its goal.
    pub goal: ItemId,
    /// What must hold.
    pub condition: Expr,
}

/// A drafted example.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExampleItem {
    /// Its goal.
    pub goal: ItemId,
    /// The inputs by name, as `velme run` takes them (`language/11` §10).
    pub inputs: Map<String, Json>,
    /// The expected value.
    pub expected: Json,
}

/// What a check of the source found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// The code.
    pub code: Code,
    /// Error or warning.
    pub severity: Severity,
    /// The message, which can quote the draft.
    pub message: String,
    /// More about it, such as why a condition couldn't be decided. It can quote the draft too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// A suggested fix.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

impl From<&Diagnostic> for Finding {
    fn from(diagnostic: &Diagnostic) -> Self {
        Finding {
            code: diagnostic.code,
            severity: diagnostic.severity,
            message: diagnostic.message.clone(),
            notes: diagnostic.notes.clone(),
            help: diagnostic.help.as_deref().map(str::to_owned),
        }
    }
}

/// Reads the reply an assistant gave to a request for a draft (R-DRAFT-01 to R-DRAFT-11). `signature` is the main goal
/// the host asked for, if it fixed one, and `sample` the file excerpt the request held, used only to mark items. The
/// draft is accepted whole, or refused.
///
/// No goal runs. Reading recurses as deep as `velme check` does and needs its stack; the host's time limit bounds the
/// conditions and checks it evaluates (R-DRAFT-06).
pub fn read(reply: &str, signature: Option<&FixedSignature>, sample: Option<&str>) -> Result<Draft, Vec<Refusal>> {
    let body = extract::program(reply).map_err(|(rule, at)| refusals(reply, vec![(at, Reason::Rule(rule))]))?;
    let refuse = |found: Vec<(usize, Reason)>| {
        let found = found.into_iter().map(|(at, reason)| (body.start + at, reason));
        refusals(reply, found.collect())
    };
    let coded = |diagnostics: &[Diagnostic]| {
        diagnostics
            .iter()
            .filter(|d| d.is_error())
            .map(|d| (d.span.start, Reason::Code(d.code)))
            .collect::<Vec<_>>()
    };
    let (program, diagnostics) = analyze(&SourceFile::new(FILE, body.text));
    let program = match program {
        Some(program) if !diagnostics.iter().any(Diagnostic::is_error) => program,
        _ => return Err(refuse(coded(&diagnostics))),
    };
    // Before anything is evaluated, so the limits bound the evaluations too (R-DRAFT-06).
    let broken = rules::broken(&program, body.text, signature);
    if !broken.is_empty() {
        let broken = broken.into_iter().map(|(at, rule)| (at, Reason::Rule(rule)));
        return Err(refuse(broken.collect()));
    }
    let found = coded(&passes(&program, body.text));
    if !found.is_empty() {
        return Err(refuse(found));
    }
    draft(program, body.text, sample).map_err(|d| refuse(coded(&[d])))
}

/// What `velme check` does after analysis, on a program without errors: the domain passes, then the contradictions.
fn passes(program: &Program, source: &str) -> Vec<Diagnostic> {
    let mut found = crate::domain_passes(program, source);
    if !found.iter().any(Diagnostic::is_error) {
        found.extend(crate::source_contradictions(program, source));
    }
    found
}

/// `found`, as byte offsets in `reply`, in source order, each once and at most [`MAX_REFUSALS`] (R-DRAFT-08).
fn refusals(reply: &str, found: Vec<(usize, Reason)>) -> Vec<Refusal> {
    let lines = LineIndex::new(reply);
    let found: BTreeSet<(usize, Reason)> = found.into_iter().collect();
    found
        .into_iter()
        .take(MAX_REFUSALS)
        .map(|(at, reason)| {
            let place = lines.locate(Span::new(at, at));
            Refusal {
                reason,
                line: place.line,
                column: place.column,
            }
        })
        .collect()
}

/// The items of the accepted `read`, whose source is `text`. They are described from the draft as [`assemble`] writes
/// it, so what the user confirms is what enters the source.
fn draft(read: Program, text: &str, sample: Option<&str>) -> Result<Draft, Diagnostic> {
    let keys = |program: &Program| {
        let goals = (0..program.goals.len()).map(GoalId);
        goals
            .map(|goal| velme_ir::contract_key(program, goal))
            .collect::<Result<Vec<_>, _>>()
    };
    let parts = Parts::new(&read, text)?;
    let drafted = keys(&read)?;
    // Only one checked program at a time: a large one takes most of a page's memory.
    drop(read);
    let whole = compose(&parts, |_| true, |_| None, &[]);
    let (program, diagnostics) = analyze(&SourceFile::new(FILE, whole.text.as_str()));
    let program = program.ok_or_else(Diagnostic::internal_error)?;
    // R-DRAFT-13: rewriting the plans and dropping the comments changed no goal.
    if keys(&program)? != drafted {
        return Err(Diagnostic::internal_error());
    }
    let mut items = Vec::new();
    let mut shown = Shown {
        types: Types::new(&program),
        declared: Vec::new(),
        texts: BTreeMap::new(),
    };
    for goal in parts.order() {
        items.extend(goal_items(&program, &whole.text, &parts, goal, sample, &mut shown)?);
    }
    let (types, declared) = (shown.types.into_entries(), shown.declared);
    for diagnostic in &diagnostics {
        let place = whole.at(diagnostic.span.start);
        for item in &mut items {
            let about = match place {
                Some(Place::Item(id)) => id == item.id,
                // A type is part of every goal that reaches it.
                Some(Place::Type(ty)) => item.id == item.id.goal() && parts.reaches(item.id, ty),
                None => false,
            };
            if about {
                item.warnings.push(diagnostic.into());
            }
        }
    }
    Ok(Draft {
        root: ItemId::of_goal(rules::main_goal(&program).ok_or_else(Diagnostic::internal_error)?),
        items,
        types,
        declared,
        parts,
        source: whole.text,
        program,
    })
}

/// What the items described so far share.
struct Shown<'p> {
    types: Types<'p>,
    declared: Vec<TypeItem>,
    /// The texts of each declared type for the marks, by its place in [`parts::declared`]'s order.
    texts: BTreeMap<usize, Vec<String>>,
}

/// The items of the goal at `index` in `program`, whose source is `text`: the goal, its checks, its examples.
fn goal_items<'p>(
    program: &'p Program,
    text: &str,
    parts: &Parts,
    index: usize,
    sample: Option<&str>,
    shown: &mut Shown<'p>,
) -> Result<Vec<Item>, Diagnostic> {
    let goal = program.goals.get(index).ok_or_else(Diagnostic::internal_error)?;
    let part = parts.goals.get(index).ok_or_else(Diagnostic::internal_error)?;
    let id = ItemId::of_goal(index);
    let item = |id, source: &str, texts: Vec<String>, content| Item {
        id,
        source: source.to_owned(),
        warnings: Vec::new(),
        marks: marks::of(source, &texts, sample),
        content,
    };

    let mut texts: Vec<String> = goal.plan.iter().cloned().collect();
    let inputs = goal.params.iter();
    let inputs = inputs.map(|p| expr::typed(&mut shown.types, &p.name, &p.ty));
    let inputs = inputs.collect::<Result<_, _>>()?;
    let result = shown.types.place(&goal.output)?;
    let mut reaches = Vec::new();
    let all = parts::declared(program);
    for &ty in &part.types {
        reaches.push(all.get(ty).ok_or_else(Diagnostic::internal_error)?.name.to_owned());
        if !shown.texts.contains_key(&ty) {
            let (item, mut held) = parts.describe(program, &mut shown.types, &all, ty)?;
            held.extend(item.source.clone());
            shown.texts.insert(ty, held);
            shown.declared.push(item);
        }
        texts.extend(shown.texts.get(&ty).into_iter().flatten().cloned());
    }
    texts.extend(goal.bindings.iter().flat_map(|b| b.exprs()).flat_map(expr::values));
    let content = GoalItem {
        name: goal.name.clone(),
        goal_kind: goal.kind,
        plan: goal.plan.clone(),
        inputs,
        result,
        reaches,
        calls: expr::calls(program, &mut shown.types, goal, text)?,
        after: part.after.iter().copied().map(ItemId::of_goal).collect(),
    };
    let mut items = vec![item(id, &part.source, texts, Content::Goal(content))];

    for (i, (check, source)) in goal.checks.iter().zip(&part.checks).enumerate() {
        let content = CheckItem {
            goal: id,
            condition: expr::in_goal(program, &mut shown.types, goal, check)?,
        };
        items.push(item(
            ItemId::check(index, i),
            source,
            expr::values(check),
            Content::Check(content),
        ));
    }

    let cases = GoalChecks::new(program, GoalId(index), text)?;
    let examples = goal.examples.iter().zip(cases.examples()).zip(&part.examples);
    for (i, ((example, case), source)) in examples.enumerate() {
        let inputs = goal.params.iter().zip(&case.args);
        let content = ExampleItem {
            goal: id,
            inputs: inputs
                .map(|(param, value)| Ok((param.name.clone(), json(value)?)))
                .collect::<Result<_, Diagnostic>>()?,
            expected: json(&case.expected)?,
        };
        let values = example.args.iter().chain([&example.expected]).flat_map(expr::values);
        items.push(item(
            ItemId::example(index, i),
            source,
            values.collect(),
            Content::Example(content),
        ));
    }
    Ok(items)
}
