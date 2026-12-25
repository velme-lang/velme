//! Asking again after a refusal (R-DRAFT-21): codes, places and fixed sentences, never anything from the reply.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde_json::{Value as Json, json};
use velme_diagnostics::render::LineIndex;
use velme_diagnostics::{Code, Span};
use velme_sema::PRELUDE;

use super::extract::{header, program};
use super::{DraftRule, HEADER, MAX_REFUSALS, Reason, Refusal};

const OPENING: &str = "Velme refused the program.";
const PLACES: &str = " Places are line:column, counted from its `language:` line as line 1.";
const CLOSING: &str =
    "Fix these, check the rest against the first request, and reply with the whole program in one code block.";

/// The sentence of `VL0203`, with the prelude types, but not as the whole list: `Date` and `Map` are taken too.
static NAME_TAKEN: LazyLock<String> = LazyLock::new(|| {
    let [first, second, last] = PRELUDE;
    format!(
        "This name is taken. If it is built in, like `{first}`, `{second}` or `{last}`, leave its declaration out, \
         or choose another name if yours differs. \
         Types and goals need different names, as do one goal's inputs and the fields of one type."
    )
});

/// A code or rule, and its places.
type Told = (&'static str, Vec<String>);

/// The message for the same chat that asks for a corrected program (R-DRAFT-21). It tells the first [`MAX_REFUSALS`] of
/// the `refusals` [`super::read`] gave for `reply`, each sentence once. `reply` is only used to count lines from the
/// program's first one, so it doesn't matter how much around the program the person copied.
pub fn retry(reply: &str, refusals: &[Refusal]) -> String {
    let first = first_line(reply);
    // Each sentence with its codes, each code with its places, in the order they first occur.
    let mut told: Vec<(&str, Vec<Told>)> = Vec::new();
    for refusal in refusals.iter().take(MAX_REFUSALS) {
        let (id, sentence) = match refusal.reason {
            Reason::Code(code) => (code.as_str(), code_sentence(code)),
            Reason::Rule(rule) => (rule.as_str(), rule.sentence()),
        };
        let line = first.and_then(|first| refusal.line.checked_sub(first));
        let place = line.map(|line| format!("{}:{}", line + 1, refusal.column));
        match told.iter_mut().find(|(s, _)| *s == sentence) {
            None => told.push((sentence, vec![(id, Vec::from_iter(place))])),
            Some((_, ids)) => match ids.iter_mut().find(|(i, _)| *i == id) {
                None => ids.push((id, Vec::from_iter(place))),
                Some((_, places)) => places.extend(place),
            },
        }
    }
    let placed = told
        .iter()
        .flat_map(|(_, ids)| ids)
        .any(|(_, places)| !places.is_empty());
    let mut message = format!("{OPENING}{}\n", if placed { PLACES } else { "" });
    for (sentence, ids) in told {
        let ids: Vec<_> = ids
            .iter()
            .map(|(id, places)| match places.as_slice() {
                [] => (*id).to_owned(),
                places => format!("{id} at {}", places.join(", ")),
            })
            .collect();
        message += &format!("- {sentence} ({})\n", ids.join("; "));
    }
    message + CLOSING + "\n"
}

/// The line of the `language:` line of the program in `reply`; none if no program was found, when what was refused is
/// the reply as a whole.
fn first_line(reply: &str) -> Option<usize> {
    let program = program(reply).ok()?;
    let at = program.start + header(program.text).ok()?;
    Some(LineIndex::new(reply).locate(Span::new(at, at)).line)
}

/// How to fix what `code` reports, for an assistant that knows Velme from the prompt alone. Every code is decided here:
/// the last arm holds those [`super::read`] never returns.
fn code_sentence(code: Code) -> &'static str {
    match code {
        Code::UnexpectedToken => {
            "Velme can't read this. Use only the forms the request shows; a Velme word such as `type` or `plan` can't be a name."
        }
        Code::InconsistentIndentation => "This line is indented like no line above it. Use 4 spaces a level.",
        Code::TabIndentation => "Indent with spaces, not tabs.",
        Code::ReservedWord => "This is a Velme word, which can't be a name. Choose another.",
        Code::UnterminatedText => {
            "This text never ends. End it with `\"` on the same line, with `\\\"` for a quote and `\\n` for a new line in it."
        }
        Code::UnknownType => {
            "There is no such type. Declare it, or use `Number`, `Text`, `Boolean`, `Date` or a `List<T>` of one."
        }
        Code::UnknownName => {
            "Nothing has this name here. Use the goal's inputs, its `call:` names, `result` in a check, and only the helpers the request lists."
        }
        Code::DuplicateDeclaration => &NAME_TAKEN,
        Code::TypeMismatch => {
            "This isn't of the type needed here, or it breaks that type's rule. Change the value or the type; a record value names every field."
        }
        Code::UnknownField => "The record has no such field. Use the fields its type declares.",
        Code::InvalidOperandType => {
            "`+ - * /` are for numbers, `<` and `>` for two numbers or two dates, `is empty` for a text, a list or a `T?`. Compare values of one type."
        }
        Code::NullableAccess => {
            "This can be `nothing`. In a check, test it first: `if x is not empty then ...`. A `call:` line can't test it: pass the whole value to an input of type `T?`."
        }
        Code::RecursiveType => "A type can't contain itself, not even in a list. Use a plain list of records instead.",
        Code::InvalidDomain => {
            "Narrow `Number` or `Text`: `where` on `value` in the request's forms and helpers, at most one lower and one upper limit, some value left between them; or `Text one of`, no repeats."
        }
        Code::TooFewValidValues => {
            "Too few values fit this type's `where`. Loosen it, or use the plain type and put the rule in the plan."
        }
        Code::UnknownGoal => "There is no such goal. Call only goals this program declares.",
        Code::CallArityMismatch => "Give one value for each input, in the order they are declared.",
        Code::InvalidCall => {
            "Only a `call:` line calls a goal, and only with names, fields or plain values: no helper, no arithmetic. An example calls its own goal."
        }
        Code::CallCycle => "These goals call each other in a circle, or one calls itself. Take one of the calls out.",
        Code::BindingUsedBeforeDefinition => {
            "This name is used above the `call:` line that makes it. Move that line up."
        }
        Code::DuplicateBinding => {
            "The goal already uses this name. Give every input, `call:` line and `for`, `every` or `some` item its own."
        }
        Code::GoalHasNoBody => "This goal needs a `plan:` that says what it does, with every rule in it.",
        Code::InvalidBudget => DraftRule::Budget.sentence(),
        Code::EffectNotDeclared => DraftRule::Effects.sentence(),
        Code::InvalidEffects => {
            "A draft can't have `effects` or `given:`. Take a file's contents or today's date as an input instead."
        }
        Code::BranchMismatch => DraftRule::ConditionalCall.sentence(),
        Code::ExampleContradictsCheck => {
            "This example breaks a check, or another example has the same inputs and another answer. Correct the wrong one."
        }
        Code::BudgetExceeded | Code::MemoryLimitExceeded | Code::SizeLimitExceeded | Code::NestingTooDeep => {
            "This rule takes too much work to evaluate. Write a simpler one, or put it in the plan."
        }
        Code::CallLimitExceeded => "This leads to too many calls. Use fewer, or one `for` line over a list.",
        Code::InternalError => "Velme failed on this itself. Write the program in a simpler way.",
        Code::UnsupportedLanguageVersion
        | Code::LintWarning
        | Code::IRSchemaInvalid
        | Code::IRInvalid
        | Code::SynthesisFailed
        | Code::ProviderUnavailable
        | Code::ProviderNotConfigured
        | Code::BackendFailed
        | Code::PlanUnclear
        | Code::SynthesisPending
        | Code::SynthesisBlocked
        | Code::CheckFailed
        | Code::ExampleFailed
        | Code::VerificationFailed
        | Code::OutputOutsideDomain
        | Code::EffectNotGiven
        | Code::ArithmeticError
        | Code::Timeout
        | Code::EffectFailed
        | Code::EffectLimitExceeded
        | Code::RunLimitExceeded
        | Code::WriteConflict
        | Code::ArtifactUnavailable
        | Code::LockStale
        | Code::ArtifactCorrupt
        | Code::CapabilityDenied
        | Code::EffectNotAllowed
        | Code::EffectOutOfScope
        | Code::SecretMissing
        | Code::SendNotConfirmed
        | Code::FileError
        | Code::InvalidInput
        | Code::GoalNotFound
        | Code::ReplayUnavailable => "Velme can't accept this. Write it in another way.",
    }
}

/// Every sentence [`retry`] can send, and a message as it is sent, for [`super::version`].
pub(super) fn texts() -> Json {
    let codes = Code::ALL.iter().map(|&code| (code.as_str(), code_sentence(code)));
    let rules = DraftRule::ALL.iter().map(|rule| (rule.as_str(), rule.sentence()));
    // One sentence for two ids, one id at two places, and one without a place.
    let refusals = [
        (Reason::Code(Code::InvalidBudget), 2),
        (Reason::Rule(DraftRule::Budget), 3),
        (Reason::Rule(DraftRule::Budget), 4),
        (Reason::Rule(DraftRule::NoProgram), 0),
    ]
    .map(|(reason, line)| Refusal {
        reason,
        line,
        column: 1,
    });
    json!({
        "sentences": codes.chain(rules).collect::<BTreeMap<_, _>>(),
        "message": retry(HEADER, &refusals),
    })
}
