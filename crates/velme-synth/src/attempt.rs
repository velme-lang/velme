//! What one failed attempt is, for the retry loop and for the `VL0403` summary (`compiler/22` R-SYNTH-31): its cause, the
//! diagnostics the next request carries, and the line the learner reads. Everything a learner reads is composed here from
//! what Velme produced (codes, rule names, check and example source, inputs, computed values); reply text from the
//! provider never reaches it (R-SYNTH-22).

use velme_diagnostics::{Code, Diagnostic};
use velme_ir::{BinaryOperator, Invalid, ParseError, Subject};

use crate::options::ReplyFormat;
use crate::prompt::type_name;
use crate::provider::{MalformedReason, RetryCause, RetryPlace};
use crate::request::{AttemptDiagnostic, AttemptFeedback, AttemptPlace, SynthRequest};

/// The most Unicode scalar values of a question or pending text (R-SYNTH-33).
pub(crate) const MAX_TEXT_CHARS: usize = 280;

impl From<&Rejection> for RetryCause {
    fn from(r: &Rejection) -> Self {
        let code = r.cause.code;
        let mut cause = Self::named(code, r.log_cause.token(), &r.cause.name);
        if matches!(r.log_cause, LogCause::Rule(_))
            && let Some(diagnostic) = r.diagnostics.first()
        {
            cause.place = diagnostic
                .at
                .clone()
                .map(RetryPlace::Body)
                .or_else(|| diagnostic.path.clone().map(RetryPlace::Path));
        }
        cause
    }
}

impl RetryCause {
    fn named(code: Code, label: String, name: &str) -> Self {
        let identity = format!("{}:{name}", code.as_str());
        Self {
            place: None,
            key: velme_ir::Fingerprint::of_bytes(identity.as_bytes()),
            code,
            label,
        }
    }
}

impl RetryCause {
    /// Whether the same cause recurred at the same place (R-SYNTH-37).
    pub fn repeats(&self, previous: &Self) -> bool {
        self.code == previous.code
            && self.key == previous.key
            && match (&self.place, &previous.place) {
                (Some(here), Some(there)) => here == there,
                // Non-rule failures and older continuations have only a cause.
                _ => true,
            }
    }

    /// Screened continuation entry. Only body coordinates cross the continuation.
    pub fn paste_entry(&self) -> String {
        let mut entry = format!("{}~{}~{}", self.code.as_str(), self.label, self.key);
        if let Some(RetryPlace::Body(at)) = &self.place {
            entry.push_str(&format!("@{}:{}", at.line, at.column));
        }
        entry
    }

    /// Reconstruct a paste cause from its closed log vocabulary and the current goal.
    /// Only a missing effect's dynamic call cannot be recovered from source.
    pub fn decode_paste(
        program: &velme_sema::hir::Program,
        goal: velme_sema::hir::GoalId,
        source: &str,
        entry: &str,
    ) -> Option<Self> {
        let (code, rest) = entry.split_once('~')?;
        let code = Code::ALL.iter().copied().find(|c| c.as_str() == code)?;
        let (label, digest) = rest.split_once('~')?;
        let (digest, place) = digest
            .split_once('@')
            .map_or((digest, None), |(key, at)| (key, Some(at)));
        let ordinal = |prefix| {
            let n = label.strip_prefix(prefix)?.parse::<u32>().ok()?;
            (label == format!("{prefix}{n}")).then_some(n.checked_sub(1)? as usize)
        };
        let name = match code {
            Code::ExampleFailed => {
                let checks = velme_check::GoalChecks::new(program, goal, source).ok()?;
                checks.examples().get(ordinal("example-")?)?.given.clone()
            }
            Code::CheckFailed => {
                let span = program.goals.get(goal.0)?.checks.get(ordinal("check-")?)?.span;
                source.get(span.start..span.end)?.to_owned()
            }
            Code::IRSchemaInvalid if label == "malformed" => label.to_owned(),
            Code::IRSchemaInvalid if super::paste::notation_rule(label) => format!("notation/{label}"),
            Code::IRSchemaInvalid if label == "schema-1" => "schema/schema-1".into(),
            Code::CapabilityDenied if label == "capabilities-1" => "capabilities/capabilities-1".into(),
            Code::IRInvalid if rule_words(label) != rule_words("") => {
                let (stage, _) = label.split_once('-')?;
                if matches!(stage, "schema" | "capabilities") {
                    return None;
                }
                format!("{stage}/{label}")
            }
            _ if label != LogCause::Runtime(code).token() => return None,
            Code::EffectNotGiven if !program.goals.get(goal.0)?.effects.is_empty() => {
                // The missing call is private. Its digest can only be checked for canonical form.
                let key: velme_ir::Fingerprint = digest.parse().ok()?;
                return (place.is_none() && key.to_string() == digest).then(|| Self {
                    code,
                    place: None,
                    label: label.into(),
                    key,
                });
            }
            Code::OutputOutsideDomain
            | Code::BudgetExceeded
            | Code::ArithmeticError
            | Code::MemoryLimitExceeded
            | Code::CallLimitExceeded
            | Code::SizeLimitExceeded
            | Code::EffectFailed
            | Code::EffectLimitExceeded
            | Code::NestingTooDeep
            | Code::RunLimitExceeded
            | Code::WriteConflict => String::new(),
            _ => return None,
        };
        let mut cause = Self::named(code, label.to_owned(), &name);
        if let Some(place) = place {
            if !matches!(code, Code::IRSchemaInvalid | Code::IRInvalid | Code::CapabilityDenied) || label == "malformed"
            {
                return None;
            }
            let (line, column) = place.split_once(':')?;
            let at = AttemptPlace {
                line: line.parse().ok()?,
                column: column.parse().ok()?,
            };
            let limit = 1..=crate::notation::MAX_BYTES + 1;
            if !limit.contains(&at.line) || !limit.contains(&at.column) {
                return None;
            }
            cause.place = Some(RetryPlace::Body(at));
        }
        (cause.paste_entry() == entry).then_some(cause)
    }

    fn line(&self) -> String {
        match self.label.split_once('-') {
            Some(("example" | "check", _)) => {
                format!("{} failed ({})", self.label.replace('-', " "), self.code.as_str())
            }
            _ if self.label == "malformed" => NOT_USABLE.to_owned(),
            _ => format!("{} ({})", self.label, self.code.as_str()),
        }
    }
}

/// What two attempts must share to have the same cause: the diagnostic's code and the check, example or validator rule
/// it names, whatever the JSON path or input (R-SYNTH-31, D-95).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cause {
    /// The diagnostic's code.
    pub code: Code,
    /// The check, example or validator rule it names.
    pub name: String,
}

/// Why a request ended as it did, for the synth log (R-SYNTH-23, D-155): one token of a closed list, rendered in
/// [`LogCause::token`] and nowhere else, and never text from a reply or a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogCause {
    /// A validator or notation rule id, such as `schema-1` or `ref-3`.
    Rule(&'static str),
    /// The `n`th check of the goal, 1-based, in source order.
    Check(usize),
    /// The `n`th example of the goal, 1-based.
    Example(usize),
    /// A failed run of the candidate before its example or checks were judged.
    Runtime(Code),
    /// A reply that held no body or question: `not-json`, `no-body`, `body-and-question`, `bad-question`,
    /// `body-not-string` or `bad-number`.
    Reply(&'static str),
    /// The reply was a question.
    Question,
    /// A [`ProviderError`](crate::ProviderError) variant by its fixture name.
    Provider(&'static str),
    /// A response that was not a reply, with its reason if it had one.
    Malformed(Option<MalformedReason>),
    /// A bug of Velme's, not of the reply.
    Internal,
}

impl LogCause {
    /// The token the log writes.
    pub fn token(self) -> String {
        match self {
            LogCause::Rule(id) | LogCause::Reply(id) | LogCause::Provider(id) => id.to_owned(),
            LogCause::Check(n) => format!("check-{n}"),
            LogCause::Example(n) => format!("example-{n}"),
            LogCause::Runtime(code) => format!("runtime-{}", code.as_str()),
            LogCause::Question => "question".to_owned(),
            LogCause::Malformed(None) => "malformed".to_owned(),
            LogCause::Malformed(Some(reason)) => format!("malformed-{}", reason.id()),
            LogCause::Internal => "internal".to_owned(),
        }
    }
}

/// One failed attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    /// What it shares with another attempt of the same cause.
    pub cause: Cause,
    /// The cause as the synth log has it, finer than [`Cause`] where the spec keeps causes together (R-SYNTH-23).
    pub log_cause: LogCause,
    /// What the learner reads for this cause, with its details (input, values) from this attempt.
    pub line: String,
    /// What `--verbose` lists for this attempt: Velme's words, with the JSON path or the input.
    pub verbose: String,
    /// For a failed case, the input as Velme worded it (`reference/90` VL0503's `{input}`); empty otherwise.
    pub input: String,
    /// The reply as received, or empty if there was none.
    pub reply: String,
    /// The diagnostics the next request carries, the primary one first (R-SYNTH-31).
    pub diagnostics: Vec<AttemptDiagnostic>,
    /// For a `VL0801`, the capability the candidate used that the goal doesn't declare: a catalog name, for the help.
    pub effect: Option<&'static str>,
    /// For a check that is false, what a host can show the user about it. It is for a host's page only: no prompt, request,
    /// log, manifest, lock or CLI output has it.
    pub failed_check: Option<Box<FailedCheck>>,
}

/// A check a candidate broke, as data (R-WEB-21). Values are canonical JSON text, so a number keeps every digit.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FailedCheck {
    /// The goal.
    pub goal: String,
    /// The check's zero-based place in the goal, in source order.
    pub check: usize,
    /// The goal's inputs, an object by name.
    pub inputs: String,
    /// The candidate's result.
    pub result: String,
    /// Whether the input was generated; else it is an example's.
    pub generated: bool,
}

// Fixed synthesis-owned feedback values (D-209); learner-only wording is kept out.
const REPLY_CLAUSE: &str = "the reply {}";
const NOT_USABLE: &str = "the reply was not a usable reply";
const REPLY_PROBLEM: &str = "Velme got no goal body or question: {}.";
const DUPLICATE_KEY: &str = "this key appears twice";
const RESERVED_KEY: &str = "this key is reserved";
const TOO_DEEP: &str = "it nests deeper than {} levels";
const INVALID_SHAPE: &str = "The generated program wasn't in the right shape.";
const DETAIL_HINT: &str = "{}; {}";
const IR_NODE: &str = "`{}` node";
const IR_NONE: &str = "none";
const IR_INPUTS: &str = "the goal's inputs, each read with an {}, are: {}";
const IR_LOCALS: &str = ", and the call results, each read with a {}, are: {}";
const IR_DOTTED: &str = "a name is never dotted: read a field with a {} over the {}; {}{}";
const IR_LOCAL: &str = "{}{}; a {} reads only a call result or a lambda's parameter";
const RECORD_FIELDS: &str = "the fields of `{}` are: {}";
const FIELD_TYPE: &str = "{}: {}";
const IR_OPERATOR: &str = "`{}` is an operator, not a built-in: write a {} with `op` `{}`";
const IR_BUILTIN: &str = "a {} names only a built-in of the list: {}";
const IR_TEXT: &str = "`add` joins two Texts or adds two Numbers; use `to_text` for a Number in Text; `sub`, `mul` and `div` need Numbers";
const NOTATION_PROBLEM: &str = "Velme couldn't read the body: it {} ({}).";
const NOTATION_MAP_ITERATION: &str = "iterate `m.keys()` or `m.items()`";
const NOTATION_RECORD_ITEMS: &str = "`items` is a field; drop the `()`";
const NOTATION_ENCLOSING_NAME: &str = "a function sees only its parameters and the inputs: pass it as a parameter, e.g. `def walk(children: dict[Text, list[Part]], id: Text)`";
const NOTATION_NAMES: &str = "an input or call result is read by its name, a field as `x.f`";
const NOTATION_INPUTS: &str = "; the goal's inputs are: {}";
const NOTATION_LOCALS: &str = "; call results: {}";
const NOTATION_NARROW: &str = "this may be `None` here: put `if x is None: return ...` before it, or read `unwrap_or(x, d).f`; name a call's result or an item `xs[i]` first";
const NOTATION_NONE: &str = "only an optional `T?` can be `None`; test a list or Text with `len(x) == 0`";
const NOTATION_TEXT: &str = "`+` joins two Texts or two lists; use `to_text` or an f-string for a Number";
const NOTATION_NUMBERS: &str = "`{}` is for Numbers only";
const NOTATION_DEFAULT: &str = "a default is `unwrap_or(x, d)`, not `x or d`";
const NOTATION_EXTREMUM: &str = "min(xs) and max(xs) give a value or None: use `unwrap_or(min(xs), …)`";
const NOTATION_TWO_VALUES: &str = "min(a, b) and max(a, b) take two Numbers or two Dates";
const NOTATION_SPLIT: &str = "`s.split(\" \")`, or `s.strip()` first";
const NOTATION_CALLED: &str = "that goal is already called: its result is the name `{}`";
const NOTATION_BUILTIN: &str = "call only a builtin from the allowed list";
pub(crate) const COMMON_TEXTS: &[&str] = &[
    REPLY_CLAUSE,
    NOT_USABLE,
    REPLY_PROBLEM,
    DUPLICATE_KEY,
    RESERVED_KEY,
    TOO_DEEP,
    INVALID_SHAPE,
    DETAIL_HINT,
];
pub(crate) const IR_HINTS: &[&str] = &[
    IR_NODE,
    IR_NONE,
    IR_INPUTS,
    IR_LOCALS,
    IR_DOTTED,
    IR_LOCAL,
    RECORD_FIELDS,
    FIELD_TYPE,
    IR_OPERATOR,
    IR_BUILTIN,
    IR_TEXT,
];
pub(crate) const RECORD_HINTS: &[&str] = &[RECORD_FIELDS, FIELD_TYPE];
pub(crate) const NOTATION_VALIDATION_HINTS: &[&str] = &[
    NOTATION_PROBLEM,
    NOTATION_MAP_ITERATION,
    NOTATION_RECORD_ITEMS,
    NOTATION_ENCLOSING_NAME,
    NOTATION_NAMES,
    NOTATION_INPUTS,
    NOTATION_LOCALS,
    NOTATION_NARROW,
    NOTATION_NONE,
    NOTATION_TEXT,
    NOTATION_NUMBERS,
    NOTATION_DEFAULT,
    NOTATION_SPLIT,
    NOTATION_TWO_VALUES,
    NOTATION_EXTREMUM,
    NOTATION_CALLED,
    NOTATION_BUILTIN,
];
pub(crate) const NOTATION_BUILTIN_HINTS: &[(&str, &str)] = &[
    (
        "Decimal",
        "`parse_number(s)` gives a Number or None: `unwrap_or(parse_number(s), 0)`",
    ),
    ("format", "use `to_fixed(x, 2)` or `f\"{x:.2f}\"`"),
    ("defaultdict", "use `group_by(xs, lambda x: key)`"),
    ("add", "write `a + b`"),
    ("sub", "write `a - b`"),
    ("mul", "write `a * b`"),
    ("div", "write `a / b`"),
    ("eq", "write `a == b`"),
    ("ne", "write `a != b`"),
    ("lt", "write `a < b`"),
    ("le", "write `a <= b`"),
    ("gt", "write `a > b`"),
    ("ge", "write `a >= b`"),
    ("and", "write `a and b`"),
    ("or", "write `a or b`"),
    ("not", "write `not a`"),
    ("neg", "write `-a`"),
    (
        "is_empty",
        "write `x is None` for an optional and `len(x) == 0` for a list or Text",
    ),
];

/// Substitute only template slots, never placeholders within an inserted value.
pub(crate) fn fill_text(template: &str, values: &[&str]) -> String {
    debug_assert_eq!(template.matches("{}").count(), values.len());
    let mut parts = template.split("{}");
    let mut rendered = parts.next().unwrap_or_default().to_owned();
    for (value, part) in values.iter().zip(parts) {
        rendered.push_str(value);
        rendered.push_str(part);
    }
    rendered
}

#[derive(Clone, Copy)]
pub(crate) enum NotAReply {
    NotJson,
    Refused,
    BodyAndQuestion,
    BadQuestion,
    NoBody,
    BodyNotString,
    BadNumber,
}

impl NotAReply {
    pub(crate) const ALL: [Self; 7] = [
        Self::NotJson,
        Self::Refused,
        Self::BodyAndQuestion,
        Self::BadQuestion,
        Self::NoBody,
        Self::BodyNotString,
        Self::BadNumber,
    ];

    pub(crate) fn words(self) -> &'static str {
        match self {
            Self::NotJson => "wasn't JSON",
            Self::Refused => "was refused by the provider",
            Self::BodyAndQuestion => "held both a body and a question",
            Self::BadQuestion => "had a question that was empty, too long or not text",
            Self::NoBody => "had no `body`",
            Self::BodyNotString => "had a body that isn't a string",
            Self::BadNumber => "holds a number Velme can't read",
        }
    }
}

impl Rejection {
    /// A reply that isn't a goal body or a question, or no reply at all: `VL0401` in Velme's own wording (R-SYNTH-10).
    /// `log` is its synth-log cause.
    pub(crate) fn not_a_reply(reply: &str, why: NotAReply, log: LogCause) -> Rejection {
        Self::reply_problem(reply, &fill_text(REPLY_CLAUSE, &[why.words()]), why.words(), log)
    }

    /// A provider error that is a `Malformed` reply (R-SYNTH-07): the reason's words are the learner's line, and every
    /// such attempt is one cause, whatever its reason (R-SYNTH-31, D-153). A replayed or scripted one has no reason.
    pub(crate) fn malformed(reason: Option<MalformedReason>) -> Rejection {
        Self::reply_problem(
            "",
            reason.map_or(NOT_USABLE, MalformedReason::words),
            "malformed",
            LogCause::Malformed(reason),
        )
    }

    /// `clause` is a whole sentence part with its own subject ("the reply …", "the response …"): a response-level fault
    /// is not a fault of the reply.
    fn reply_problem(reply: &str, clause: &str, cause: &str, log: LogCause) -> Rejection {
        let message = fill_text(REPLY_PROBLEM, &[clause]);
        Rejection {
            cause: Cause {
                code: Code::IRSchemaInvalid,
                name: cause.to_owned(),
            },
            log_cause: log,
            effect: None,
            failed_check: None,
            line: clause.to_owned(),
            verbose: format!("{}: {clause}", Code::IRSchemaInvalid.as_str()),
            input: String::new(),
            reply: reply.to_owned(),
            diagnostics: vec![AttemptDiagnostic {
                code: Code::IRSchemaInvalid.as_str().to_owned(),
                message,
                path: None,
                detail: None,
                at: None,
                quote: Vec::new(),
            }],
        }
    }

    /// A reply that is JSON but breaks a rule of the JSON itself (`ParseError`: a repeated or reserved key, or nesting too
    /// deep): the validator's `schema-1`, at the reply's own JSON path, which is under `/body` (R-SYNTH-10, D-103).
    pub(crate) fn unparsable(reply: &str, error: &ParseError) -> Rejection {
        let (pointer, detail) = match error {
            ParseError::DuplicateKey { pointer } => (pointer.clone(), DUPLICATE_KEY.to_owned()),
            ParseError::ReservedKey { pointer } => (pointer.clone(), RESERVED_KEY.to_owned()),
            ParseError::TooDeep { pointer, limit } => (pointer.clone(), fill_text(TOO_DEEP, &[&limit.to_string()])),
            ParseError::Json(_) => {
                return Rejection::not_a_reply(reply, NotAReply::NotJson, LogCause::Reply("not-json"));
            }
        };
        let code = Code::IRSchemaInvalid;
        let shown = safe_path(&pointer);
        let at = if shown.is_empty() {
            String::new()
        } else {
            format!(" at {shown}")
        };
        let line = format!("the reply {}{at}", rule_words("schema-1"));
        Rejection {
            cause: Cause {
                code,
                name: "schema/schema-1".to_owned(),
            },
            log_cause: LogCause::Rule("schema-1"),
            effect: None,
            failed_check: None,
            verbose: format!("{}: {line} (schema-1)", code.as_str()),
            input: String::new(),
            line,
            reply: reply.to_owned(),
            diagnostics: vec![AttemptDiagnostic {
                code: code.as_str().to_owned(),
                message: INVALID_SHAPE.to_owned(),
                path: Some(pointer),
                detail: Some(detail),
                at: None,
                quote: Vec::new(),
            }],
        }
    }

    /// A candidate that failed validation (`compiler/21` §6): the first finding, in `R-CMP-16` order, is primary. What the
    /// learner reads is composed from the stage, the rule's id and the path, never from the finding's message, which can
    /// carry the candidate's own names (R-SYNTH-22); the next request carries the full detail.
    pub(crate) fn invalid(reply: &str, found: &[Invalid], request: &SynthRequest, format: ReplyFormat) -> Rejection {
        // A hint is said once per attempt, on the first finding that has it.
        let mut said: Vec<String> = Vec::new();
        let diagnostics: Vec<AttemptDiagnostic> = found
            .iter()
            .map(|f| {
                let mut sent = feedback(&f.diagnostic);
                if let Some(hint) = (format != ReplyFormat::Notation)
                    .then(|| hint(f, request))
                    .flatten()
                    .filter(|h| !said.contains(h))
                {
                    said.push(hint.clone());
                    sent.detail = Some(match sent.detail.take() {
                        Some(detail) => fill_text(DETAIL_HINT, &[&detail, &hint]),
                        None => hint,
                    });
                }
                sent
            })
            .collect();
        // A validator that failed with no finding is a bug of Velme's.
        let (code, stage, rule, path) = found
            .first()
            .map_or((Code::IRInvalid, "internal", "internal-1", String::new()), |f| {
                (f.diagnostic.code, f.stage, f.rule, safe_path(&f.path))
            });
        let effect = found.first().and_then(|f| match f.subject {
            Subject::Capability(effect) => Some(effect),
            _ => None,
        });
        let log_cause = if found.is_empty() {
            LogCause::Internal
        } else {
            LogCause::Rule(rule)
        };
        let at = if path.is_empty() {
            String::new()
        } else {
            format!(" at {path}")
        };
        // What the learner reads is a one-line paraphrase of the rule; its id goes to `--verbose`, for tools and bug
        // reports (P-6).
        let line = format!("the reply {}{at}", rule_words(rule));
        Rejection {
            cause: Cause {
                code,
                name: format!("{stage}/{rule}"),
            },
            log_cause,
            effect,
            failed_check: None,
            verbose: format!("{}: {line} ({rule})", code.as_str()),
            input: String::new(),
            line,
            reply: reply.to_owned(),
            diagnostics,
        }
    }

    /// A notation rejection at its body place (R-SYNTH-59), kept out of learner output.
    pub(crate) fn notation(reply: &str, text: &str, rejected: &crate::notation::Rejected) -> Self {
        let rule = rejected.rule;
        let text = rejected.text.as_ref().map_or(text, |plain| plain.as_str());
        let line = format!("the body {} ({})", rule.words(), rule.id());
        let (line_number, column) = crate::notation::locate(text, rejected.span.start);
        Self {
            cause: Cause {
                code: Code::IRSchemaInvalid,
                name: format!("notation/{}", rule.id()),
            },
            log_cause: LogCause::Rule(rule.id()),
            effect: None,
            failed_check: None,
            verbose: format!("{}: {line}", Code::IRSchemaInvalid.as_str()),
            line,
            input: String::new(),
            reply: reply.to_owned(),
            diagnostics: vec![AttemptDiagnostic {
                code: Code::IRSchemaInvalid.as_str().to_owned(),
                message: fill_text(NOTATION_PROBLEM, &[rule.words(), rule.id()]),
                detail: rejected.hint.as_deref().map(str::to_owned),
                path: None,
                at: Some(AttemptPlace {
                    line: line_number,
                    column,
                }),
                quote: crate::notation::quote(text, rejected.span),
            }],
        }
    }

    /// Places and notation hints for validator findings (R-SYNTH-59).
    pub(crate) fn notation_findings(
        &mut self,
        text: &str,
        spans: &crate::notation::Spans,
        found: &[Invalid],
        request: &SynthRequest,
    ) {
        let mut said = Vec::new();
        for (diagnostic, finding) in self.diagnostics.iter_mut().zip(found) {
            if let Some(span) = spans.at(&finding.path) {
                let (line, column) = crate::notation::locate(text, span.start);
                diagnostic.at = Some(AttemptPlace { line, column });
                diagnostic.quote = crate::notation::quote(text, span);
                diagnostic.path = None;
            }
            // A name bound again has a reserved name in the IR; the model reads the one it wrote (R-SYNTH-89).
            diagnostic.message = spans.as_written(&diagnostic.message);
            // Help that suggests a binding of lowering's own is no help.
            diagnostic.detail = diagnostic
                .detail
                .take()
                .map(|detail| spans.as_written(&detail))
                .filter(|detail| !detail.contains("`__v"));
            let hint = notation_hint(finding, request, spans);
            // Replace the IR-node help, including the validator's narrowing help.
            if finding.rule == "types-12" {
                diagnostic.detail = None;
            }
            if let Some(hint) = hint.filter(|h| !said.contains(h)) {
                said.push(hint.clone());
                diagnostic.detail = Some(match diagnostic.detail.take() {
                    Some(detail) => fill_text(DETAIL_HINT, &[&detail, &hint]),
                    None => hint,
                });
            }
        }
        // One fault read at several nodes of the same place is said once.
        let mut shown = std::collections::HashSet::new();
        let mut places = found.iter().map(|finding| spans.at(&finding.path));
        self.diagnostics.retain(|diagnostic| {
            places.next().flatten().is_none_or(|span| {
                shown.insert((
                    diagnostic.code.clone(),
                    diagnostic.message.clone(),
                    span.start,
                    span.end,
                ))
            })
        });
    }

    /// A candidate stopped by the whole-run cap, for retries under D-261.
    pub fn run_limit(diagnostic: &Diagnostic) -> Self {
        let code = Code::RunLimitExceeded;
        Self {
            cause: Cause {
                code,
                name: String::new(),
            },
            log_cause: LogCause::Runtime(code),
            line: diagnostic.message.clone(),
            verbose: format!("{}: {}", code.as_str(), diagnostic.message),
            input: String::new(),
            reply: String::new(),
            diagnostics: vec![AttemptDiagnostic {
                code: code.as_str().to_owned(),
                message: diagnostic.message.clone(),
                path: None,
                detail: None,
                at: None,
                quote: Vec::new(),
            }],
            effect: None,
            failed_check: None,
        }
    }

    /// The feedback an earlier attempt becomes in the next request.
    pub fn feedback(&self) -> AttemptFeedback {
        AttemptFeedback {
            reply: self.reply.clone(),
            diagnostics: self.diagnostics.clone(),
        }
    }

    /// What `--verbose` adds for this attempt.
    pub fn verbose(&self) -> &str {
        &self.verbose
    }

    /// What to suggest for this cause (`compiler/22` R-SYNTH-31's table).
    pub fn help(&self) -> String {
        if self.cause.code == Code::CapabilityDenied
            && let Some(effect) = self.effect
        {
            return format!("add `{effect}` to the goal's `effects` line, or take the need out of the plan");
        }
        cause_help(self.cause.code, &self.cause.name)
    }
}

fn cause_help(code: Code, name: &str) -> String {
    match code {
        Code::ExampleFailed => "check the example, or say in the plan how that case is handled",
        Code::CheckFailed | Code::VerificationFailed => {
            "say in the plan what happens for that input, or narrow the check with `if … then …`"
        }
        Code::IRSchemaInvalid | Code::IRInvalid => match name.split_once('/') {
            // A rule of the body's own content (`compiler/21` §6); a reply that wasn't a body at all has no rule.
            Some((_, "names-11" | "types-6" | "types-7" | "types-25" | "types-26")) => {
                "the plan may need more than the listed builtins can do: simplify it or split the goal"
            }
            Some(("resources", _) | ("structure", "structure-1" | "structure-3")) => {
                "the plan may be too big for one goal: simplify it or split the goal"
            }
            Some(("schema" | "notation", _)) | None => {
                "the AI helper's reply wasn't in a form Velme can use: build again, or try another model"
            }
            Some(_) => "the AI helper's code didn't fit the goal: build again, or add an example that shows the result",
        },
        Code::CapabilityDenied => "add the capability to the goal's `effects` line, or take the need out of the plan",
        Code::EffectNotGiven => "add the missing operation and its answer in the example’s `given:` block",
        Code::ArithmeticError => "say in the plan what should happen in that case",
        _ => "make the plan do less work per input, or split the goal",
    }
    .to_owned()
}

/// The validator rule `rule` (`compiler/21` §6) in a learner's words, completing "the reply …". Only what the rule means:
/// never a name or value from the candidate (R-SYNTH-22).
fn rule_words(rule: &str) -> &'static str {
    match rule {
        "schema-1" => "isn't valid JSON of the shape the IR needs",
        "structure-1" | "structure-3" => "is longer than an IR program may be",
        "structure-2" | "structure-6" => "calls another goal itself, which only the goal's `call` block may do",
        "structure-4" => "is written for another version of the IR",
        "structure-5" | "structure-9" | "structure-10" => "uses one name twice in the same place",
        "structure-7" => "has a `when` or `choose` block whose arms don't fit its form",
        "structure-8" => "puts local functions somewhere other than the start of the body",
        "structure-11" => "has a `letfn` with no functions",
        "names-1" => "is for a different goal than the one asked for",
        "names-2" | "names-3" | "names-5" | "names-19" | "types-3" => {
            "describes a record type the goal doesn't have, or describes one wrongly"
        }
        "names-6" => "uses a record type the goal doesn't have",
        "names-4" => "calls a goal the program doesn't have",
        "names-7" | "names-8" => "uses a name that isn't defined there",
        "names-9" | "names-10" => "uses a field its record doesn't have",
        "names-11" => "uses a built-in that doesn't exist",
        "names-18" => "uses an effect operation that doesn't exist",
        "names-16" | "structure-12" => "gives a local function a name that is already taken",
        "names-17" => "calls a local function that isn't defined there",
        "types-1" | "types-2" | "types-5" => "gives a result of a different type than the goal promises",
        "types-4" => "takes inputs that differ from the goal's",
        "types-6" | "types-7" | "types-26" | "types-31" | "types-32" | "types-34" | "types-36" => {
            "passes the wrong number or type of inputs"
        }
        "types-35" => "decodes into an optional type, which `decode` already returns",
        "types-33" => "gives a local function a result of another type than it says",
        "types-8" => "holds a value that doesn't fit its type",
        "types-9" | "types-10" => "builds a record with the wrong fields",
        "types-11" => "puts an item in a list of another type",
        "types-12" | "types-13" => "reads a field from a value that may be nothing, or has none",
        "types-14" | "types-15" | "types-16" => "combines values of types that don't go together",
        "types-17" => "uses a condition that isn't true or false",
        "types-18" => "gives `if` branches of types that don't mix",
        "types-19" | "types-20" => "misuses a value that may be nothing",
        "types-21" | "types-22" | "types-23" | "types-24" => "misuses a list operation",
        "types-25" => "calls a list operation as a built-in",
        "names-12" | "names-13" | "names-14" | "names-15" | "types-27" => {
            "describes a declared type the goal doesn't have, or describes one wrongly"
        }
        "types-28" => "gives a value of one declared type where another is needed",
        "types-29" | "types-30" => "uses a literal its declared type doesn't allow",
        "callgraph-1" | "callgraph-2" => "lists calls that differ from the goal's `call` block",
        "callgraph-3" => "declares effects that differ from the goal's `effects` line",
        "capabilities-1" => "uses an effect the goal doesn't declare",
        "resources-1" | "resources-2" | "resources-6" | "resources-7" => "is too large or too deeply nested",
        "resources-3" | "resources-4" | "resources-5" => "holds a text or list that is too long",
        _ => "broke a rule of the IR",
    }
}

/// What the next request adds to a name or field the goal doesn't have (D-104, R-SYNTH-49): what is there, from the request
/// alone, and which node reads it, named as the reply is asked to spell it. The finding's `subject` only chooses the
/// words; nothing of the candidate's own text is repeated.
fn hint(found: &Invalid, request: &SynthRequest) -> Option<String> {
    let node = |kind: &str| fill_text(IR_NODE, &[kind]);
    let list = |items: Vec<String>| {
        if items.is_empty() {
            IR_NONE.to_owned()
        } else {
            items.join(", ")
        }
    };
    let (input_names, local_names) = typed_names(request);
    let inputs = fill_text(IR_INPUTS, &[&node("input"), &list(input_names)]);
    // A composite's call bindings are names too (`compiler/22` R-SYNTH-49).
    let locals = if request.locals.is_empty() {
        String::new()
    } else {
        fill_text(IR_LOCALS, &[&node("local"), &list(local_names)])
    };
    match (found.rule, &found.subject) {
        ("names-7", Subject::Name(_)) => Some(format!("{inputs}{locals}")),
        ("names-8", Subject::Name(name)) if name.contains('.') => {
            let head = name.split('.').next().unwrap_or_default();
            let base = if request.locals.iter().any(|l| l.name == head) {
                "local"
            } else {
                "input"
            };
            Some(fill_text(IR_DOTTED, &[&node("field"), &node(base), &inputs, &locals]))
        }
        ("names-8", Subject::Name(_)) => Some(fill_text(IR_LOCAL, &[&inputs, &locals, &node("local")])),
        ("names-9" | "names-10", Subject::Record(name)) => {
            let record = request.types.iter().find(|r| &r.name == name)?;
            let fields = record
                .fields
                .iter()
                .map(|f| fill_text(FIELD_TYPE, &[&f.name, &type_name(&f.ty)]));
            Some(fill_text(RECORD_FIELDS, &[name, &list(fields.collect())]))
        }
        ("names-11", Subject::Builtin(name)) => {
            let (binary, unary) = crate::schema::operators();
            if binary.contains(name) {
                Some(fill_text(IR_OPERATOR, &[name, &node("binary"), name]))
            } else if unary.contains(name) {
                Some(fill_text(IR_OPERATOR, &[name, &node("unary"), name]))
            } else {
                Some(fill_text(
                    IR_BUILTIN,
                    &[
                        &node("builtin"),
                        &list(
                            request
                                .builtins
                                .iter()
                                // A collection primitive is a node of its own, which a `builtin` node can't call (types-25).
                                .filter(|b| {
                                    let api = request.ir_version == velme_ir::API_IR_VERSION;
                                    velme_builtins::Builtin::lookup(&b.name, api).is_some_and(|c| c.function.is_some())
                                })
                                .map(|b| b.name.clone())
                                .collect(),
                        ),
                    ],
                ))
            }
        }
        ("types-15", Subject::TextArithmetic(_)) => Some(IR_TEXT.to_owned()),
        _ => None,
    }
}

/// The goal's inputs and the composite's call results as `name: type`, the names a reply may read.
fn typed_names(request: &SynthRequest) -> (Vec<String>, Vec<String>) {
    let inputs = request
        .signature
        .params
        .iter()
        .map(|p| fill_text(FIELD_TYPE, &[&p.name, &type_name(&p.ty)]))
        .collect();
    let locals = request
        .locals
        .iter()
        .map(|l| fill_text(FIELD_TYPE, &[&l.name, &type_name(&l.ty)]))
        .collect();
    (inputs, locals)
}

fn notation_hint(found: &Invalid, request: &SynthRequest, spans: &crate::notation::Spans) -> Option<String> {
    use crate::notation::Form;
    let form = spans.entry(&found.path).map(|(_, form)| form);
    let hint = match (found.rule, &found.subject, form) {
        ("types-2" | "types-12", _, Some(Form::Extremum)) => NOTATION_EXTREMUM,
        ("types-21", _, Some(Form::MapIteration)) => NOTATION_MAP_ITERATION,
        ("types-26", _, Some(Form::RecordItems)) => NOTATION_RECORD_ITEMS,
        ("names-8", _, Some(Form::EnclosingName)) => NOTATION_ENCLOSING_NAME,
        ("names-7" | "names-8", _, _) => {
            let (inputs, locals) = typed_names(request);
            let (inputs, locals) = (inputs.join(", "), locals.join(", "));
            // An empty list is left out, as R-SYNTH-49's own hint leaves it.
            let mut hint = NOTATION_NAMES.to_owned();
            if !inputs.is_empty() {
                hint.push_str(&fill_text(NOTATION_INPUTS, &[&inputs]));
            }
            if !locals.is_empty() {
                hint.push_str(&fill_text(NOTATION_LOCALS, &[&locals]));
            }
            return Some(hint);
        }
        ("types-12", _, _) => NOTATION_NARROW,
        ("types-32", _, _)
            if let Some(Form::Operator(op)) = found
                .path
                .rsplit_once("/args/")
                .and_then(|(apply, _)| spans.entry(apply))
                .map(|(_, form)| form) =>
        {
            return Some(fill_text(NOTATION_NUMBERS, &[op]));
        }
        ("types-15", _, Some(Form::TwoValues)) => NOTATION_TWO_VALUES,
        ("types-14", _, Some(Form::NoneTest)) => NOTATION_NONE,
        ("types-15", Subject::TextArithmetic(BinaryOperator::Add), _) => NOTATION_TEXT,
        ("types-15", Subject::TextArithmetic(op), _) => {
            let symbol = match op {
                BinaryOperator::Sub => "-",
                BinaryOperator::Mul => "*",
                BinaryOperator::Div => "/",
                _ => return None,
            };
            return Some(fill_text(NOTATION_NUMBERS, &[symbol]));
        }
        ("types-15", _, Some(Form::Or)) => NOTATION_DEFAULT,
        // The validator's own help (a Text where a Date goes, `to_text` of a Boolean) reaches the retry (P6d2 fix 2).
        ("types-15", _, _) if found.diagnostic.help.is_some() => {
            return found.diagnostic.help.as_deref().map(str::to_owned);
        }
        (_, Subject::DateTimeField | Subject::DateSubtraction, _) => {
            return found.diagnostic.help.as_deref().map(str::to_owned);
        }
        ("types-26", _, Some(Form::Split(1))) => NOTATION_SPLIT,
        ("types-26", _, _) if found.diagnostic.help.is_some() => {
            return found.diagnostic.help.as_deref().map(str::to_owned);
        }
        ("names-11", Subject::Builtin(name), _) => {
            if let Some(binding) = request.locals.iter().find(|b| b.child.name == *name) {
                return Some(fill_text(NOTATION_CALLED, &[&binding.name]));
            }
            return Some(
                NOTATION_BUILTIN_HINTS
                    .iter()
                    .find(|(builtin, _)| *builtin == name)
                    .map_or(NOTATION_BUILTIN, |(_, hint)| *hint)
                    .to_owned(),
            );
        }
        ("names-9" | "names-10", _, _) => return hint(found, request),
        _ => return None,
    };
    Some(hint.to_owned())
}

/// A validator diagnostic as the next request carries it, in full: its code and message, the JSON path of its note, and
/// what the note says after the path.
fn feedback(diagnostic: &Diagnostic) -> AttemptDiagnostic {
    // serde's own errors end with a line and column of the document Velme assembled, which mean nothing in the reply.
    let without_position = |note: &str| -> String {
        match note.rsplit_once(" at line ") {
            Some((head, tail))
                if tail
                    .split_once(" column ")
                    .is_some_and(|(l, c)| l.bytes().chain(c.bytes()).all(|b| b.is_ascii_digit())) =>
            {
                head.to_owned()
            }
            _ => note.to_owned(),
        }
    };
    let mut path = None;
    let mut detail = Vec::new();
    for note in diagnostic.notes.iter().map(|n| without_position(n)) {
        let note = &note;
        match note.strip_prefix("at `").and_then(|rest| rest.split_once('`')) {
            Some((at, rest)) if path.is_none() => {
                path = Some(at.to_owned());
                let rest = rest.trim_start_matches(':').trim();
                if !rest.is_empty() {
                    detail.push(rest.to_owned());
                }
            }
            _ => detail.push(note.to_owned()),
        }
    }
    AttemptDiagnostic {
        code: diagnostic.code.as_str().to_owned(),
        message: diagnostic.message.clone(),
        path,
        detail: (!detail.is_empty()).then(|| detail.join("; ")),
        at: None,
        quote: Vec::new(),
    }
}

/// `path`, a JSON Pointer into a reply, with every segment that isn't an IR property name or an index replaced by `…`:
/// a segment can be a name the reply chose (R-SYNTH-22).
fn safe_path(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            if segment.is_empty()
                || segment.chars().all(|c| c.is_ascii_digit())
                || crate::schema::is_property_name(segment)
            {
                segment
            } else {
                "…"
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// `text` as an untrusted line (R-SYNTH-33): control and format (`Cf`) characters other than bidi controls, newlines
/// and ANSI escapes become spaces, whitespace runs collapse to one, and the ends are trimmed. Bidi controls are kept,
/// for the renderer to show escaped (R-CLI-17). `None` unless what is left is 1..=280 Unicode scalar values.
pub(crate) fn clean_text(text: &str) -> Option<String> {
    let collapsed = collapse(text);
    let length = collapsed.chars().count();
    (1..=MAX_TEXT_CHARS).contains(&length).then_some(collapsed)
}

/// `text` with escape sequences and control and non-bidi format characters replaced by spaces and whitespace runs
/// collapsed, in any length.
fn collapse(text: &str) -> String {
    let mut spaced = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                // A CSI sequence: parameters, then a final byte in `@`..`~`.
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                // An OSC sequence ends at BEL or ST (`ESC \`).
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\u{7}' {
                            break;
                        }
                        if next == '\u{1b}' {
                            if chars.peek() == Some(&'\\') {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {}
            }
            spaced.push(' ');
        } else if c.is_control() || (is_format(c) && !velme_diagnostics::is_bidi_control(c)) {
            spaced.push(' ');
        } else {
            spaced.push(c);
        }
    }
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A backend's name or version (R-SYNTH-26): `None` if it holds any control, format (Unicode `Cf`) or bidi character,
/// which no honest name needs and which could reorder or hide what is shown; else whitespace runs collapse to one space
/// and the result must be 1..=`max` Unicode scalar values.
#[cfg(feature = "provider-external")]
pub(crate) fn clean_name(text: &str, max: usize) -> Option<String> {
    if text
        .chars()
        .any(|c| c.is_control() || is_format(c) || velme_diagnostics::is_bidi_control(c))
    {
        return None;
    }
    let collapsed = collapse(text);
    (1..=max).contains(&collapsed.chars().count()).then_some(collapsed)
}

/// Whether `c` is in Unicode general category `Cf` (format), which `std` doesn't expose: invisible characters such as
/// zero-width spaces and joiners, the bidi controls, and the tag characters.
fn is_format(c: char) -> bool {
    matches!(u32::from(c),
        0xad | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x890..=0x891 | 0x8e2 | 0x180e | 0x200b..=0x200f
        | 0x202a..=0x202e | 0x2060..=0x2064 | 0x2066..=0x206f | 0xfeff | 0xfff9..=0xfffb | 0x110bd | 0x110cd
        | 0x13430..=0x1343f | 0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a | 0xe0001 | 0xe0020..=0xe007f)
}

/// The last `max` bytes of a backend's error output, cleaned as one line (R-SYNTH-28); a character cut by the start is
/// shown as U+FFFD.
#[cfg(feature = "provider-external")]
pub(crate) fn clean_tail(bytes: &[u8], max: usize) -> String {
    let tail = bytes.get(bytes.len().saturating_sub(max)..).unwrap_or_default();
    collapse(&String::from_utf8_lossy(tail))
}

/// `text` as one untrusted line for a message (R-SYNTH-33's cleaning), cut to 280 scalar values instead of refused.
pub(crate) fn clean_line(text: &str) -> String {
    let collapsed = collapse(text);
    if collapsed.chars().count() > MAX_TEXT_CHARS {
        let cut: String = collapsed.chars().take(MAX_TEXT_CHARS).collect();
        format!("{cut}…")
    } else {
        collapsed
    }
}

/// `n` attempts, worded.
pub(crate) fn attempts(n: usize) -> String {
    if n == 1 {
        "1 attempt".to_owned()
    } else {
        format!("{n} attempts")
    }
}

/// The `VL0403` for a goal whose attempts `history` all failed (R-SYNTH-13, R-SYNTH-31): the cause shared by the most
/// attempts, ties going to the later one, with its details from the latest attempt with that cause; each other cause is
/// one note, in first-seen order. `stopped` is set when the loop ended early on a repeat (R-SYNTH-37).
pub(crate) fn summary(
    goal: &str,
    history: &[Rejection],
    prior: &[RetryCause],
    stopped: bool,
    span: velme_diagnostics::Span,
) -> Diagnostic {
    let attempts_seen: Vec<_> = prior
        .iter()
        .cloned()
        .chain(history.iter().map(RetryCause::from))
        .collect();
    let mut causes = Vec::new();
    for (i, attempt) in attempts_seen.iter().enumerate() {
        let identity = (attempt.code, attempt.key);
        match causes.iter_mut().find(|(key, _, _)| *key == identity) {
            Some(entry) => {
                entry.1 += 1;
                entry.2 = i;
            }
            None => causes.push((identity, 1, i)),
        }
    }
    let n = attempts_seen.len();
    let Some(&(key, shared, latest)) = causes.iter().max_by_key(|(_, count, last)| (*count, *last)) else {
        return Diagnostic::internal_error();
    };
    // Earlier invocations keep identities only. Prefer the latest local details whenever available.
    let current = |i: usize| i.checked_sub(prior.len()).and_then(|n| history.get(n));
    let line = |i| {
        current(i)
            .map(|r| r.line.clone())
            .or_else(|| prior.get(i).map(RetryCause::line))
    };
    let Some(main) = line(latest) else {
        return Diagnostic::internal_error();
    };
    let tries = if stopped {
        format!("{shared} of {n} tries, stopped after {}", attempts(n))
    } else {
        format!("{shared} of {n} tries")
    };
    let message = format!("Velme couldn't build `{goal}`: {main} ({tries}).");
    let mut diagnostic = Diagnostic::new(Code::SynthesisFailed, span, message);
    for (cause, _, last) in &causes {
        if *cause != key
            && let Some(other) = line(*last)
        {
            diagnostic = diagnostic.with_note(format!("Another attempt failed differently: {other}"));
        }
    }
    let help = if let Some(r) = current(latest) {
        r.help()
    } else if let Some(r) = prior.get(latest) {
        let stage = r.label.split_once('-').map_or("", |p| p.0);
        cause_help(r.code, &format!("{stage}/{}", r.label))
    } else {
        return Diagnostic::internal_error();
    };
    let help = if stopped {
        format!("{help}; `stop_on_repeat = false` retries anyway")
    } else {
        help
    };
    diagnostic.with_help(help)
}

#[cfg(test)]
mod tests {
    use super::rule_words;

    /// Every rule id of the validator (`compiler/21` §6) has words of its own (they are fixed text, so none can quote the candidate).
    /// P4k review: the count runs to each stage's last rule, so `structure-7` to `structure-12` are checked too.
    #[test]
    fn every_validator_rule_has_a_learner_sentence() {
        let stages: [(&str, u32); 7] = [
            ("schema", 1),
            ("structure", 12),
            ("names", 19),
            ("types", 36),
            ("capabilities", 1),
            ("callgraph", 3),
            ("resources", 7),
        ];
        for (stage, count) in stages {
            for n in 1..=count {
                let words = rule_words(&format!("{stage}-{n}"));
                assert_ne!(words, rule_words("no-such-rule"), "{stage}-{n}");
            }
        }
    }
}
