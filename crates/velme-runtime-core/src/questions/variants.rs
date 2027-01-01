//! One-change variants of an example's inputs (R-RUN-45, D-387): one part of one input is another value, and everything
//! else is as in the example, so that a person can still judge the answer.

use std::collections::HashSet;
use std::convert::Infallible;
use std::iter;
use std::ops::Range;

use velme_builtins::{Date, Number, Value};
use velme_ir::mutate::walk_body;
use velme_ir::{Node, ValidIr};
use velme_sema::hir::{Program, Type};

/// What separates the cells of a line of text.
const SEPARATORS: [char; 4] = [',', ';', '\t', '|'];

/// The constants of the locked bodies, each once, in the order they are met.
#[derive(Debug, Default)]
pub(super) struct Constants {
    numbers: Vec<Number>,
    dates: Vec<Date>,
    texts: Vec<String>,
}

impl Constants {
    pub(super) fn of<'a>(bodies: impl IntoIterator<Item = &'a ValidIr>) -> Self {
        let mut found = Constants::default();
        let mut seen = HashSet::new();
        for ir in bodies {
            let Ok(()) = walk_body(ir.body().node(), |node, _| -> Result<(), Infallible> {
                if let Some(date) = written_date(node) {
                    found.add(&Value::Date(date), &mut seen);
                } else if let Some(value) = literal(node) {
                    found.add(value, &mut seen);
                }
                Ok(())
            });
        }
        found
    }

    /// Each Number constant, then 1 more and 1 less than it: past, at and before a limit.
    fn near_numbers(&self) -> impl Iterator<Item = Number> + '_ {
        self.numbers.iter().flat_map(|n| {
            let one = Number::from(1_i64);
            let near = [Some(*n), n.checked_add(one).ok(), n.checked_sub(one).ok()];
            near.into_iter().flatten()
        })
    }

    fn add(&mut self, value: &Value, seen: &mut HashSet<Value>) {
        match value {
            Value::List(items) => items.iter().for_each(|item| self.add(item, seen)),
            Value::Record(record) => record.fields.iter().for_each(|(_, field)| self.add(field, seen)),
            _ if !seen.insert(value.clone()) => {}
            Value::Number(number) => self.numbers.push(*number),
            Value::Date(date) => self.dates.push(*date),
            Value::Text(text) => self.texts.push(text.to_string()),
            _ => {}
        }
    }
}

fn literal(node: &Node) -> Option<&Value> {
    match node {
        Node::Literal { value, .. } => value.decoded(),
        _ => None,
    }
}

/// The Date a body writes as `date(2026, 3, 20)` or `parse_date("2026-03-20")`, the usual ways to say one.
fn written_date(node: &Node) -> Option<Date> {
    let Node::Builtin { name, args } = node else {
        return None;
    };
    let args: Option<Vec<&Value>> = args.iter().map(literal).collect();
    match (name.as_str(), args?.as_slice()) {
        ("date", [Value::Number(year), Value::Number(month), Value::Number(day)]) => {
            let [year, month, day] = [year.to_i64()?, month.to_i64()?, day.to_i64()?];
            Date::parse(&format!("{year:04}-{month:02}-{day:02}")).ok()
        }
        ("parse_date", [Value::Text(text)]) => Date::parse(text).ok(),
        _ => None,
    }
}

/// A change of one part of the inputs.
#[derive(Debug, Clone)]
enum Edit {
    /// Another value.
    Set(Value),
    /// A list without an item.
    Without(usize),
    /// A list with an item twice.
    Twice(usize),
    /// A text with other characters in a stretch of it.
    Splice(Range<usize>, String),
}

/// A part of the inputs, by its field and item numbers from the list of inputs down.
struct Place<'v> {
    path: Vec<usize>,
    value: &'v Value,
    /// Whether `nothing` fits here too.
    optional: bool,
    /// For a text, its lines and cells.
    lines: Vec<Range<usize>>,
    cells: Vec<Range<usize>>,
}

/// Every one-change variant of `inputs`, values of `types`. The kinds of change take turns, so that one long text
/// doesn't use up the search before other parts are varied.
pub(super) fn variants<'a>(
    program: &'a Program,
    types: &'a [&'a Type],
    inputs: &'a [Value],
    constants: &'a Constants,
) -> impl Iterator<Item = Vec<Value>> + 'a {
    let mut places = Vec::new();
    for (i, (ty, value)) in types.iter().zip(inputs).enumerate() {
        find_places(program, ty, value, &mut vec![i], false, &mut places);
    }
    let places = std::rc::Rc::new(places);
    let mut kinds: Vec<_> = KINDS
        .iter()
        .map(|kind| {
            let places = std::rc::Rc::clone(&places);
            (0..places.len()).flat_map(move |at| {
                let place = places.get(at);
                let edits = place.map(|place| (place.path.clone(), kind(place, constants)));
                edits
                    .into_iter()
                    .flat_map(|(path, edits)| edits.map(move |edit| (path.clone(), edit)))
            })
        })
        .collect();
    let rounds = iter::from_fn(move || {
        let round: Vec<_> = kinds.iter_mut().filter_map(Iterator::next).collect();
        (!round.is_empty()).then_some(round)
    });
    rounds.flatten().filter_map(move |(path, edit)| {
        let (&input, rest) = path.split_first()?;
        let mut changed = inputs.to_vec();
        let slot = changed.get_mut(input)?;
        *slot = rebuild(program, types.get(input)?, slot, rest, &edit)?;
        Some(changed)
    })
}

type Edits<'a> = Box<dyn Iterator<Item = Edit> + 'a>;
type Kind = for<'a> fn(&Place<'_>, &'a Constants) -> Edits<'a>;

/// The kinds of change, in the order they take turns.
const KINDS: [Kind; 15] = [
    |place, _| match place.value {
        Value::Boolean(value) => set(Some(Value::Boolean(!value))),
        _ => set(None),
    },
    |place, constants| match place.value {
        Value::Number(_) => set(constants.near_numbers().map(Value::Number)),
        _ => set(None),
    },
    |place, _| match place.value {
        Value::Number(n) => {
            let one = Number::from(1_i64);
            let near = [
                n.checked_add(one).ok(),
                n.checked_sub(one).ok(),
                Some(Number::ZERO),
                Some(-*n),
            ];
            set(near.into_iter().flatten().map(Value::Number))
        }
        _ => set(None),
    },
    |place, constants| match place.value {
        Value::Date(_) => set(constants.dates.iter().flat_map(|date| {
            let near = [Some(*date), day(*date, -1), day(*date, 1)];
            near.into_iter().flatten().map(Value::Date)
        })),
        _ => set(None),
    },
    |place, _| match place.value {
        Value::Date(date) => set([day(*date, 1), day(*date, -1)].into_iter().flatten().map(Value::Date)),
        _ => set(None),
    },
    |place, _| set(place.optional.then_some(Value::Nothing)),
    |place, _| Box::new((0..items(place.value)).map(Edit::Without)),
    |place, _| Box::new((0..items(place.value)).map(Edit::Twice)),
    |place, _| match place.value {
        Value::List(list) => set(Some(Value::list_of(Vec::new(), list.optional_items()))),
        _ => set(None),
    },
    |place, constants| match place.value {
        Value::Text(_) => set(constants.texts.iter().map(String::as_str).chain([""]).map(Value::text)),
        _ => set(None),
    },
    |place, _| {
        let without = place.lines.iter().enumerate().map(|(i, line)| {
            // Without the last line the text ends as the line before it did, not with that line's break.
            let before = i.checked_sub(1).and_then(|i| place.lines.get(i)).cloned();
            let start = match before {
                Some(before) if !line_end(place, line) => before.start + content(slice(place, &before)).len(),
                _ => line.start,
            };
            Edit::Splice(start..line.end, String::new())
        });
        Box::new(without.collect::<Vec<_>>().into_iter())
    },
    |place, _| {
        let twice = place.lines.iter().map(|line| {
            let text = slice(place, line);
            let first = place.lines.first().map_or("", |first| slice(place, first));
            let end = first.get(content(first).len()..).unwrap_or_default();
            let again = if line_end(place, line) {
                String::new()
            } else {
                end.to_owned()
            };
            Edit::Splice(line.end..line.end, again + text)
        });
        Box::new(twice.collect::<Vec<_>>().into_iter())
    },
    |place, constants| {
        let cells = place.cells.clone().into_iter();
        Box::new(cells.flat_map(|cell| {
            let texts = iter::once(String::new()).chain(constants.texts.iter().cloned());
            texts.map(move |with| Edit::Splice(cell.clone(), with))
        }))
    },
    |place, constants| {
        let cells = place.cells.clone().into_iter();
        Box::new(cells.flat_map(|cell| {
            let numbers = constants.near_numbers();
            numbers.map(move |with| Edit::Splice(cell.clone(), with.to_string()))
        }))
    },
    |place, _| {
        let numbers = place.cells.iter().filter_map(|cell| {
            let number = Number::parse(slice(place, cell).trim())?;
            Some([-number, Number::ZERO].map(|with| Edit::Splice(cell.clone(), with.to_string())))
        });
        Box::new(numbers.flatten().collect::<Vec<_>>().into_iter())
    },
];

fn set<'a, I>(values: I) -> Edits<'a>
where
    I: IntoIterator<Item = Value>,
    I::IntoIter: 'a,
{
    Box::new(values.into_iter().map(Edit::Set))
}

fn day(date: Date, by: i64) -> Option<Date> {
    Date::from_day_number(i64::from(date.day_number()) + by)
}

fn items(value: &Value) -> usize {
    match value {
        Value::List(list) => list.len(),
        _ => 0,
    }
}

fn slice<'v>(place: &Place<'v>, range: &Range<usize>) -> &'v str {
    match place.value {
        Value::Text(text) => text.get(range.clone()).unwrap_or_default(),
        _ => "",
    }
}

/// A line without its end.
fn content(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

fn line_end(place: &Place<'_>, line: &Range<usize>) -> bool {
    slice(place, line).ends_with('\n')
}

/// Adds `value` and the parts in it to `places`, a whole before its parts.
fn find_places<'v>(
    program: &Program,
    ty: &Type,
    value: &'v Value,
    path: &mut Vec<usize>,
    optional: bool,
    places: &mut Vec<Place<'v>>,
) {
    match (ty, value) {
        (Type::Domain(_, base), _) => return find_places(program, base, value, path, optional, places),
        (Type::Optional(_), Value::Nothing) => return,
        (Type::Optional(inner), _) => return find_places(program, inner, value, path, true, places),
        _ => {}
    }
    let (lines, cells) = match value {
        Value::Text(text) => layout(text),
        _ => Default::default(),
    };
    places.push(Place {
        path: path.clone(),
        value,
        optional,
        lines,
        cells,
    });
    let mut part = |i, ty: &Type, value: &'v Value| {
        path.push(i);
        find_places(program, ty, value, path, false, places);
        path.pop();
    };
    match (ty, value) {
        (Type::List(element), Value::List(items)) => {
            for (i, item) in items.iter().enumerate() {
                part(i, element, item);
            }
        }
        (Type::Record(id), Value::Record(record)) => {
            let fields = program
                .record(*id)
                .map(|record| record.fields.as_slice())
                .unwrap_or_default();
            for (i, (field, (_, value))) in fields.iter().zip(&record.fields).enumerate() {
                part(i, &field.ty, value);
            }
        }
        _ => {}
    }
}

/// The lines and the cells of a text with several of either; nothing for any other text. A line has its end.
fn layout(text: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let mut lines = Vec::new();
    let mut cells = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        lines.push(start..start + line.len());
        let mut at = start;
        for cell in content(line).split(SEPARATORS) {
            cells.push(at..at + cell.len());
            at += cell.len() + 1;
        }
        start += line.len();
    }
    if lines.len() < 2 {
        lines.clear();
        if cells.len() < 2 {
            cells.clear();
        }
    }
    (lines, cells)
}

/// `value`, of type `ty`, with `edit` made at `path`.
fn rebuild(program: &Program, ty: &Type, value: &Value, path: &[usize], edit: &Edit) -> Option<Value> {
    let ty = match ty {
        Type::Domain(_, base) => return rebuild(program, base, value, path, edit),
        Type::Optional(inner) => return rebuild(program, inner, value, path, edit),
        ty => ty,
    };
    let Some((&at, rest)) = path.split_first() else {
        return edited(value, edit);
    };
    match (ty, value) {
        (Type::List(element), Value::List(list)) => {
            let mut items = list.to_vec();
            let item = items.get_mut(at)?;
            *item = rebuild(program, element, item, rest, edit)?;
            Some(Value::list_of(items, list.optional_items()))
        }
        (Type::Record(id), Value::Record(record)) => {
            let types = &program.record(*id)?.fields;
            let optional: Vec<bool> = types.iter().map(|f| matches!(f.ty, Type::Optional(_))).collect();
            let mut fields = record.fields.clone();
            let (_, field) = fields.get_mut(at)?;
            *field = rebuild(program, &types.get(at)?.ty, field, rest, edit)?;
            Some(Value::record_of_keyed(
                &record.name,
                fields,
                &optional,
                record.json_keys().cloned(),
            ))
        }
        _ => None,
    }
}

fn edited(value: &Value, edit: &Edit) -> Option<Value> {
    match (edit, value) {
        (Edit::Set(value), _) => Some(value.clone()),
        (Edit::Without(at) | Edit::Twice(at), Value::List(list)) => {
            let mut items = list.to_vec();
            if matches!(edit, Edit::Without(_)) {
                items.remove(*at);
            } else {
                items.insert(*at, items.get(*at)?.clone());
            }
            Some(Value::list_of(items, list.optional_items()))
        }
        (Edit::Splice(range, with), Value::Text(text)) => {
            let (before, after) = (text.get(..range.start)?, text.get(range.end..)?);
            Some(Value::text(&[before, with, after].concat()))
        }
        _ => None,
    }
}
