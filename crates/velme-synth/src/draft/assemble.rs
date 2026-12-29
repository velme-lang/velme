//! Assembling the confirmed items of a draft into source (R-DRAFT-13 to R-DRAFT-16).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value as Json};
use velme_diagnostics::render::{JsonSpan, LineIndex};
use velme_diagnostics::{Diagnostic, Span};
use velme_sema::hir::Goal;
use velme_sema::{SourceFile, analyze};

use super::parts::{Place, compose};
use super::{Draft, FILE, Finding, ItemId, LiteralError, Literals, Part, passes};

/// The user's changes to one example (R-DRAFT-15).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    /// New values of some inputs, by name.
    #[serde(default)]
    pub inputs: Map<String, Json>,
    /// The new expected value. `null` is the value `nothing`; leave the member out to keep the drafted one.
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub expected: Option<Json>,
}

/// An example the user added to a goal, such as an answer they confirmed after the build (R-DRAFT-23).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Added {
    /// The goal it is an example of.
    pub goal: ItemId,
    /// The value of every input, by name.
    pub inputs: Map<String, Json>,
    /// The expected value.
    pub expected: Json,
}

/// A member that is there, `null` included.
fn given<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Json>, D::Error> {
    Json::deserialize(deserializer).map(Some)
}

/// Source assembled from confirmed items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Assembled {
    /// The source.
    pub source: String,
    /// What `velme check` says about it, by item. It has no errors when none of these is one.
    pub diagnostics: Vec<ItemDiagnostic>,
}

/// A diagnostic of assembled source and the items it is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemDiagnostic {
    /// The item it is about; for a type, the first confirmed goal that reaches it.
    pub item: Option<ItemId>,
    /// The other places it points to, such as the check an example contradicts, and what it says about each.
    pub related: Vec<Related>,
    /// What it says.
    #[serde(flatten)]
    pub finding: Finding,
    /// Where, in the assembled source.
    pub span: JsonSpan,
}

/// A place a diagnostic points to besides its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Related {
    /// The item there, found as [`ItemDiagnostic::item`] is; absent when the place is in no item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<ItemId>,
    /// What it says about it, such as why a check failed. Like every message, it can quote the draft.
    pub message: String,
}

/// Why items can't be assembled as asked (R-DRAFT-14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum AssembleError {
    /// The draft has no such item.
    UnknownItem {
        /// The id.
        item: ItemId,
    },
    /// An item is confirmed before a goal it needs: a check or an example before its own, a goal before one it calls.
    NeedsGoal {
        /// The confirmed item.
        item: ItemId,
        /// The goal it needs.
        goal: ItemId,
    },
    /// An edit of something other than a confirmed example.
    NotEditable {
        /// The edited item.
        item: ItemId,
    },
    /// An edit or an added example with an input the goal doesn't have.
    UnknownInput {
        /// The example.
        item: ItemId,
        /// The name.
        input: String,
    },
    /// An added example without a value for an input of its goal.
    MissingInput {
        /// The added example.
        item: ItemId,
        /// The name.
        input: String,
    },
    /// An edited or added value that doesn't fit its type.
    Value {
        /// The example.
        item: ItemId,
        /// The input; none for the expected value.
        input: Option<String>,
        /// What is wrong with it.
        problem: LiteralError,
    },
    /// A bug in Velme.
    Internal,
}

impl fmt::Display for AssembleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AssembleError::UnknownItem { item } => write!(f, "the draft has no item {item}"),
            AssembleError::NeedsGoal { item, goal } => write!(f, "{item} needs {goal} to be confirmed first"),
            AssembleError::NotEditable { item } => write!(f, "{item} isn't a confirmed example"),
            AssembleError::UnknownInput { item, input } => write!(f, "{item} has no input `{input}`"),
            AssembleError::MissingInput { item, input } => write!(f, "{item} has no value for the input `{input}`"),
            AssembleError::Value { item, input, problem } => match input {
                Some(input) => write!(f, "{item}, input `{input}`: {problem}"),
                None => write!(f, "{item}, expected value: {problem}"),
            },
            AssembleError::Internal => f.write_str(&Diagnostic::internal_error().message),
        }
    }
}

impl std::error::Error for AssembleError {}

/// The source of the `confirmed` items of `draft`, with the user's `edits` in place and the examples they `added` last
/// in each goal's list, and what `velme check` says about it. The text depends on these four alone. Every mistake in what was asked is reported, and then there is no source.
pub fn assemble(
    draft: &Draft,
    confirmed: &BTreeSet<ItemId>,
    edits: &BTreeMap<ItemId, Edit>,
    added: &[Added],
) -> Result<Assembled, Vec<AssembleError>> {
    let mut errors = Vec::new();
    for &item in confirmed {
        if !draft.parts.has(item) {
            errors.push(AssembleError::UnknownItem { item });
            continue;
        }
        let needed: Vec<ItemId> = match (item.part, draft.parts.goals.get(item.goal)) {
            (Part::Goal, Some(goal)) => goal.after.iter().copied().map(ItemId::of_goal).collect(),
            _ => vec![item.goal()],
        };
        let missing = needed.into_iter().filter(|goal| !confirmed.contains(goal));
        errors.extend(missing.map(|goal| AssembleError::NeedsGoal { item, goal }));
    }
    let mut edited = BTreeMap::new();
    for (&item, edit) in edits {
        match edited_example(draft, confirmed, item, edit) {
            Ok(source) => {
                edited.insert(item, source);
            }
            Err(found) => errors.extend(found),
        }
    }
    let mut extra: Vec<(ItemId, String)> = Vec::new();
    let mut counts = BTreeMap::new();
    for example in added {
        let count: &mut usize = counts.entry(example.goal).or_default();
        let item = ItemId::added(example.goal.goal, *count);
        *count += 1;
        match added_example(draft, confirmed, item, example) {
            Ok(source) => extra.push((item, source)),
            Err(found) => errors.extend(found),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    let composed = compose(
        &draft.parts,
        |id| confirmed.contains(&id),
        |id| edited.get(&id).map(String::as_str),
        &extra,
    );
    let (program, mut diagnostics) = analyze(&SourceFile::new(FILE, composed.text.as_str()));
    if let Some(program) = &program {
        diagnostics.extend(passes(program, &composed.text));
    }
    let lines = LineIndex::new(&composed.text);
    let item = |span: Span| match composed.at(span.start)? {
        Place::Item(id) => Some(id),
        Place::Type(ty) => (0..draft.parts.goals.len())
            .map(ItemId::of_goal)
            .find(|id| confirmed.contains(id) && draft.parts.reaches(*id, ty)),
    };
    let diagnostics = diagnostics
        .iter()
        .map(|diagnostic| ItemDiagnostic {
            item: item(diagnostic.span),
            related: diagnostic
                .labels
                .iter()
                .map(|label| Related {
                    item: item(label.span),
                    message: label.text.clone(),
                })
                .collect(),
            finding: diagnostic.into(),
            span: lines.locate(diagnostic.span),
        })
        .collect();
    drop(lines);
    Ok(Assembled {
        diagnostics,
        source: composed.text,
    })
}

/// The source of the example `item` with `edit` in place. What the edit leaves out stays as it was drafted.
fn edited_example(
    draft: &Draft,
    confirmed: &BTreeSet<ItemId>,
    item: ItemId,
    edit: &Edit,
) -> Result<String, Vec<AssembleError>> {
    if !draft.parts.has(item) {
        return Err(vec![AssembleError::UnknownItem { item }]);
    }
    let Part::Example(index) = item.part else {
        return Err(vec![AssembleError::NotEditable { item }]);
    };
    if !confirmed.contains(&item) {
        return Err(vec![AssembleError::NotEditable { item }]);
    }
    let internal = || vec![AssembleError::Internal];
    let goal = draft.program.goals.get(item.goal).ok_or_else(internal)?;
    let example = goal.examples.get(index).ok_or_else(internal)?;
    let literals = Literals::new(&draft.program, goal, &draft.source).map_err(|_| internal())?;
    let mut errors = unknown_inputs(goal, item, &edit.inputs);
    let mut value = |input: Option<&str>, ty, new: Option<&Json>, drafted: Span| match new {
        Some(new) => literals.write(ty, new).unwrap_or_else(|problem| {
            errors.push(AssembleError::Value {
                item,
                input: input.map(str::to_owned),
                problem,
            });
            String::new()
        }),
        None => draft
            .source
            .get(drafted.start..drafted.end)
            .unwrap_or_default()
            .to_owned(),
    };
    let args: Vec<String> = goal
        .params
        .iter()
        .zip(&example.args)
        .map(|(p, arg)| value(Some(&p.name), &p.ty, edit.inputs.get(&p.name), arg.span))
        .collect();
    let expected = value(None, &goal.output, edit.expected.as_ref(), example.expected.span);
    if errors.is_empty() {
        Ok(format!("{}({}) == {expected}", goal.name, args.join(", ")))
    } else {
        Err(errors)
    }
}

/// The source of the added example `item`.
fn added_example(
    draft: &Draft,
    confirmed: &BTreeSet<ItemId>,
    item: ItemId,
    added: &Added,
) -> Result<String, Vec<AssembleError>> {
    if added.goal.part != Part::Goal || !draft.parts.has(added.goal) {
        return Err(vec![AssembleError::UnknownItem { item: added.goal }]);
    }
    let internal = || vec![AssembleError::Internal];
    let goal = draft.program.goals.get(item.goal).ok_or_else(internal)?;
    let literals = Literals::new(&draft.program, goal, &draft.source).map_err(|_| internal())?;
    let mut errors = Vec::new();
    if !confirmed.contains(&added.goal) {
        errors.push(AssembleError::NeedsGoal { item, goal: added.goal });
    }
    errors.extend(unknown_inputs(goal, item, &added.inputs));
    let mut value = |input: Option<&str>, ty, value| {
        literals.write(ty, value).unwrap_or_else(|problem| {
            errors.push(AssembleError::Value {
                item,
                input: input.map(str::to_owned),
                problem,
            });
            String::new()
        })
    };
    let mut missing = Vec::new();
    let mut args = Vec::new();
    for param in &goal.params {
        match added.inputs.get(&param.name) {
            Some(given) => args.push(value(Some(&param.name), &param.ty, given)),
            None => missing.push(AssembleError::MissingInput {
                item,
                input: param.name.clone(),
            }),
        }
    }
    let expected = value(None, &goal.output, &added.expected);
    errors.extend(missing);
    if errors.is_empty() {
        Ok(format!("{}({}) == {expected}", goal.name, args.join(", ")))
    } else {
        Err(errors)
    }
}

fn unknown_inputs(goal: &Goal, item: ItemId, inputs: &Map<String, Json>) -> Vec<AssembleError> {
    let unknown = inputs
        .keys()
        .filter(|name| !goal.params.iter().any(|p| p.name == **name));
    unknown
        .map(|name| AssembleError::UnknownInput {
            item,
            input: name.clone(),
        })
        .collect()
}
