//! A goal and its inputs as the command line names them (`tooling/40` §3.1, D-23): one JSON object keyed by parameter
//! name, with single arguments overriding its keys, decoded against the goal's signature before anything runs
//! (`runtime/30` §4 step 2).

use std::collections::BTreeMap;
use std::io::Read;

use serde_json::Value as Json;
use velme_builtins::Value;
use velme_builtins::limits::{MAX_LIST_SIZE, MIB};
use velme_diagnostics::{Code, Diagnostic, InputStep, Span, closest, did_you_mean};
use velme_ir::limits::MAX_DEPTH;
use velme_ir::{DecodeProblem, ReservedKeys, decode_value, from_json_str, json_kind};
use velme_sema::hir::{GoalId, Program};
use velme_sema::{LanguageVersion, SourceFile};

/// The largest input document read (`tooling/40` R-CLI-07, T-9).
pub const MAX_INPUT_BYTES: u64 = 16 * MIB;

pub(crate) fn too_large() -> Diagnostic {
    invalid(Span::default(), "The input is too big.".to_owned())
        .with_note(format!("at most {MAX_INPUT_BYTES} bytes are allowed"))
}

/// An input document from `reader`, which is named `name` if it can't be read (`tooling/40` §3.1). No more than
/// [`MAX_INPUT_BYTES`] and one byte are read: a longer document is `VL0902` before the rest is read (R-CLI-07, T-9).
/// Its problems have no place in the source.
pub fn read_input(reader: impl Read, name: &str) -> Result<String, Diagnostic> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| SourceFile::unreadable(name, &e))?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_INPUT_BYTES) {
        return Err(too_large());
    }
    String::from_utf8(bytes).map_err(|_| {
        invalid(Span::default(), "The input isn't valid JSON.".to_owned()).with_note("it isn't UTF-8 text")
    })
}

/// The goal called `name` (`tooling/40` R-CLI-06): `VL0903` with the nearest spelling otherwise.
pub fn find_goal(program: &Program, name: &str) -> Result<GoalId, Diagnostic> {
    find_goal_while(program, name, || true)
}

// Stop between candidates. Length differences over two can never be a suggestion.
pub(crate) fn find_goal_while(
    program: &Program,
    name: &str,
    proceed: impl FnMut() -> bool,
) -> Result<GoalId, Diagnostic> {
    if let Some(i) = program.goals.iter().position(|g| g.name == name) {
        return Ok(GoalId(i));
    }
    let length = name.chars().count();
    let mut proceed = proceed;
    let candidates = program
        .goals
        .iter()
        .take_while(|_| proceed())
        .map(|g| g.name.as_str())
        .filter(|s| length.abs_diff(s.chars().count()) <= 2);
    let message = match closest(name, candidates) {
        Some(suggestion) => format!("There's no goal called `{name}`. Did you mean `{suggestion}`?"),
        None => format!("There's no goal called `{name}`."),
    };
    Err(Diagnostic::new(Code::GoalNotFound, Default::default(), message))
}

/// The inputs of `goal`, one per parameter in order, from the `--input` object `input` and the `--arg`s `args` (a
/// parameter name and its JSON text each), which override its keys. Every missing, extra or mistyped argument is
/// reported, naming the parameter, the type it needs and what it got (R-CLI-07), at the parameter it concerns or at the
/// goal, with its path in the input.
pub fn decode_inputs(
    program: &Program,
    goal: GoalId,
    input: Option<&str>,
    args: &[(String, String)],
) -> Result<Vec<Value>, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let Ok(inputs) = decode_reporting(program, goal, input, args, |diag| {
        diags.push(diag);
        Ok::<_, std::convert::Infallible>(())
    });
    if diags.is_empty() { Ok(inputs) } else { Err(diags) }
}

// A bounded host can stop as soon as one more diagnostic would exceed its reply budget.
pub(crate) fn decode_reporting<E>(
    program: &Program,
    goal: GoalId,
    input: Option<&str>,
    args: &[(String, String)],
    mut report: impl FnMut(Diagnostic) -> Result<(), E>,
) -> Result<Vec<Value>, E> {
    let Some(target) = program.goals.get(goal.0) else {
        report(Diagnostic::internal_error())?;
        return Ok(Vec::new());
    };
    // Where a problem with the input as a whole points: the goal's name and inputs, not its whole body.
    let header = Span::new(
        target.span.start,
        target.params.last().map_or(target.span.start, |p| p.span.end),
    );
    let mut given: BTreeMap<String, Json> = BTreeMap::new();
    // One diagnostic per root cause: a value that couldn't be read isn't also missing (CC-ERR-04).
    let mut unread: Vec<&str> = Vec::new();
    let mut input_unread = false;
    if let Some(text) = input {
        input_unread = true;
        // The object holding the values is not a level of any value.
        match document(text, 1, program.version()) {
            Ok(Json::Object(object)) => {
                given.extend(object);
                input_unread = false;
            }
            Ok(other) => report(invalid(
                header,
                format!(
                    "The input should be a record with one field per input, but got {}.",
                    json_kind(&other)
                ),
            ))?,
            Err(reason) => report(invalid(header, "The input isn't valid JSON.".to_owned()).with_note(reason))?,
        }
    }
    for (name, text) in args {
        match document(text, 0, program.version()) {
            Ok(json) => {
                given.insert(name.clone(), json);
            }
            Err(reason) => {
                unread.push(name);
                let span = target
                    .params
                    .iter()
                    .find(|p| &p.name == name)
                    .map_or(header, |p| p.span);
                report(
                    invalid(span, format!("Input `{name}` isn't valid JSON."))
                        .with_note(reason)
                        .with_input([InputStep::Field(name.clone())]),
                )?;
            }
        }
    }
    let mut inputs = Vec::with_capacity(target.params.len());
    for param in &target.params {
        let ty = program.type_name(&param.ty);
        let Some(json) = given.remove(&param.name) else {
            if input_unread || unread.contains(&param.name.as_str()) {
                continue;
            }
            report(
                invalid(
                    param.span,
                    format!("Input `{}` should be {ty}, but got no value.", param.name),
                )
                .with_help(format!("give it with `--arg {}=<json>`", param.name))
                .with_input([InputStep::Field(param.name.clone())]),
            )?;
            continue;
        };
        match decode_value(&json, &param.ty, program) {
            Ok(value) => inputs.push(value),
            Err(error) => {
                let at = (!error.path.is_empty()).then(|| format!("at `{}`", error.pointer()));
                let mut diag = match &error.problem {
                    // A list over `max_list_size` is too big, not mistyped (R-TYP-24).
                    DecodeProblem::TooManyItems { items } => Diagnostic::new(
                        error.code(),
                        param.span,
                        format!("`{}` made a list or answer that's too big.", target.name),
                    )
                    .with_note(format!(
                        "input `{}` has a list of {items} items{}; at most {MAX_LIST_SIZE} are allowed",
                        param.name,
                        at.as_ref().map_or(String::new(), |at| format!(" {at}"))
                    )),
                    problem => {
                        let expected: &str = match problem {
                            DecodeProblem::Mismatch { expected, .. } => expected,
                            DecodeProblem::InvalidDate(_) => "Date",
                            _ => &ty,
                        };
                        let message = format!("Input `{}` should be {expected}, but got {}.", param.name, got(problem));
                        let diag = Diagnostic::new(error.code(), param.span, message);
                        at.map_or(diag.clone(), |at| diag.with_note(at)).with_input(
                            std::iter::once(InputStep::Field(param.name.clone()))
                                .chain(error.path.iter().cloned())
                                .chain(missing(problem)),
                        )
                    }
                };
                if let DecodeProblem::UnknownField { help: Some(help), .. } = &error.problem {
                    diag = diag.with_help(help.clone());
                }
                report(diag)?;
            }
        }
    }
    for name in given.keys() {
        let diag = invalid(header, format!("`{}` has no input called `{name}`.", target.name))
            .with_input([InputStep::Field(name.clone())]);
        let help = did_you_mean(name, target.params.iter().map(|p| p.name.as_str()));
        report(match help {
            Some(help) => diag.with_help(help),
            None => diag,
        })?;
    }
    Ok(inputs)
}

/// What JSON failing the mapping with `problem` holds, as the `found` of `reference/90`'s VL0902 message.
fn got(problem: &DecodeProblem) -> String {
    match problem {
        DecodeProblem::InvalidJson { .. } => "something that isn't valid JSON".to_owned(),
        DecodeProblem::Mismatch { found, .. } => (*found).to_owned(),
        DecodeProblem::NumberOutOfRange { number } => format!("{number}, which no Number holds exactly"),
        DecodeProblem::InvalidDate(error) => format!("text that isn't a Date ({error})"),
        DecodeProblem::UnknownField { record, field, .. } => format!("a field `{field}` that `{record}` doesn't have"),
        DecodeProblem::MissingField { record, field } => format!("a `{record}` without the field `{field}`"),
        DecodeProblem::TooManyItems { items } => format!("a list of {items} items"),
    }
}

/// The field a record lacks, which the decoder's path stops short of.
fn missing(problem: &DecodeProblem) -> Option<InputStep> {
    match problem {
        DecodeProblem::MissingField { field, .. } => Some(InputStep::Field(field.clone())),
        _ => None,
    }
}

fn invalid(span: Span, message: String) -> Diagnostic {
    Diagnostic::new(Code::InvalidInput, span, message)
}

/// `text` as JSON, rejected before decoding if it is too big or if a value in it nests too deep (R-CLI-07), the values
/// being `outer` levels down; the reason otherwise.
fn document(text: &str, outer: usize, version: LanguageVersion) -> Result<Json, String> {
    if u64::try_from(text.len()).map_or(true, |len| len > MAX_INPUT_BYTES) {
        return Err(format!(
            "it is {} bytes long; at most {MAX_INPUT_BYTES} are allowed",
            text.len()
        ));
    }
    if nesting(text) > MAX_DEPTH + outer {
        return Err(format!("it nests deeper than {MAX_DEPTH} levels"));
    }
    from_json_str(text, ReservedKeys::for_language(version)).map_err(|e| e.to_string())
}

/// How deep arrays and objects nest in JSON `text`, counted without parsing it.
fn nesting(text: &str) -> usize {
    let (mut depth, mut deepest, mut in_string, mut escaped) = (0usize, 0, false, false);
    for byte in text.bytes() {
        match (in_string, byte) {
            (true, _) if escaped => escaped = false,
            (true, b'\\') => escaped = true,
            (true, b'"') | (false, b'"') => in_string = !in_string,
            (false, b'[' | b'{') => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            (false, b']' | b'}') => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}
