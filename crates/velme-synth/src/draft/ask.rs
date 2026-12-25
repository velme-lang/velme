//! Asking for a draft (R-DRAFT-18 to R-DRAFT-20, R-DRAFT-22): the sample excerpt, the prompt and its version.

use std::fmt;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::json;
use velme_ir::Fingerprint;

use super::{FixedSignature, HEADER, MAX_CHECKS, MAX_EXAMPLES, MAX_GOALS, MAX_NAME, MAX_REFUSALS, MAX_TYPES, retry};
use crate::paste::MAX_REPLY;
use crate::prompt::fenced;

/// The most bytes of a description (D-381).
pub const MAX_DESCRIPTION: usize = 8 * 1024;
/// The most bytes of an excerpt (D-381).
pub const MAX_EXCERPT: usize = 4 * 1024;
/// The most lines of an excerpt, a header included (D-377).
pub const MAX_EXCERPT_LINES: usize = 20;
/// The most bytes of a whole prompt (D-381).
pub const MAX_PROMPT: usize = 20 * 1024;

/// What [`fixed_text`] returns.
const FIXED: &str = include_str!("../../prompts/draft.txt");
const SIGNATURE: &str = "The main goal's line and its types must be exactly these";
const DESCRIPTION: &str = "The description:";
const SAMPLE: &str = "The sample file";
const SAMPLE_CUT: &str = "The start of a longer sample file";
const LINES_LF: &str = " (its lines end in `\\n`)";
const LINES_CRLF: &str = " (its lines end in `\\u{d}\\n`; say so in the plan and in one example)";
const LINES_MIXED: &str = " (some lines end in `\\u{d}\\n`, others in `\\n`; say so in the plan and in one example)";
const CLOSING: &str = "Reply now, as the instructions above say.";

/// How the lines of a sample file end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineEnd {
    /// No line ends: the file is empty or one line.
    None,
    /// Every line ends in a newline alone.
    Lf,
    /// Every line ends in a carriage return and a newline.
    Crlf,
    /// Some do one, some the other.
    Mixed,
}

impl LineEnd {
    fn of(text: &str) -> Self {
        let all = text.matches('\n').count();
        match text.matches("\r\n").count() {
            _ if all == 0 => LineEnd::None,
            0 => LineEnd::Lf,
            crlf if crlf == all => LineEnd::Crlf,
            _ => LineEnd::Mixed,
        }
    }

    fn words(self) -> &'static str {
        match self {
            LineEnd::None => "",
            LineEnd::Lf => LINES_LF,
            LineEnd::Crlf => LINES_CRLF,
            LineEnd::Mixed => LINES_MIXED,
        }
    }
}

/// The start of a sample file, within the caps (R-DRAFT-18). The user sees and can edit it before it is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Excerpt {
    text: String,
    cut: bool,
    line_end: LineEnd,
}

/// Why an edited excerpt can't be used. Nothing is cut from what the user wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum ExcerptError {
    /// More than [`MAX_EXCERPT_LINES`] lines.
    TooManyLines,
    /// More than [`MAX_EXCERPT`] bytes.
    TooLong,
}

impl fmt::Display for ExcerptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExcerptError::TooManyLines => write!(f, "The sample has more than {MAX_EXCERPT_LINES} lines."),
            ExcerptError::TooLong => write!(f, "The sample is longer than {} KiB.", MAX_EXCERPT / 1024),
        }
    }
}

impl std::error::Error for ExcerptError {}

impl Excerpt {
    /// Its text: what the prompt holds and what [`super::read`] marks copied lines of.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether the file goes on after it.
    pub fn is_cut(&self) -> bool {
        self.cut
    }

    /// How the lines of the whole file end.
    pub fn line_end(&self) -> LineEnd {
        self.line_end
    }

    /// An excerpt the user edited: their `text`, with what [`excerpt`] said about the file. That stays true: an edit
    /// box may turn every line end into a newline, and the program still gets the file's.
    pub fn new(text: String, cut: bool, line_end: LineEnd) -> Result<Self, ExcerptError> {
        if text.len() > MAX_EXCERPT {
            return Err(ExcerptError::TooLong);
        }
        if text.split_inclusive('\n').count() > MAX_EXCERPT_LINES {
            return Err(ExcerptError::TooManyLines);
        }
        Ok(Excerpt { text, cut, line_end })
    }
}

/// The start of the sample file `text` as it is, but for a leading BOM (R-DRAFT-18).
pub fn excerpt(text: &str) -> Excerpt {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut end = 0;
    for line in text.split_inclusive('\n').take(MAX_EXCERPT_LINES) {
        if end + line.len() > MAX_EXCERPT {
            break;
        }
        end += line.len();
    }
    if end == 0 {
        // The first line alone is too long, or there is none.
        end = text.floor_char_boundary(MAX_EXCERPT);
        // Its line end stays whole.
        if text.get(end..).is_some_and(|rest| rest.starts_with('\n')) {
            let start = text.get(..end).unwrap_or_default();
            end = start.strip_suffix('\r').unwrap_or(start).len();
        }
    }
    let shown = text.get(..end).unwrap_or_default();
    Excerpt {
        text: shown.to_owned(),
        cut: end < text.len(),
        line_end: LineEnd::of(text),
    }
}

/// Why there is no prompt (R-DRAFT-19). Nothing is cut to make it fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum PromptError {
    /// The description is empty or only spaces.
    BlankDescription,
    /// The description is over [`MAX_DESCRIPTION`].
    LongDescription,
    /// Everything together is over [`MAX_PROMPT`]: a long signature, or fences longer than what they hold.
    LongPrompt,
}

impl fmt::Display for PromptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PromptError::BlankDescription => f.write_str("The description is empty."),
            PromptError::LongDescription => {
                write!(f, "The description is longer than {} KiB.", MAX_DESCRIPTION / 1024)
            }
            PromptError::LongPrompt => write!(f, "The whole request is longer than {} KiB.", MAX_PROMPT / 1024),
        }
    }
}

impl std::error::Error for PromptError {}

/// What every [`prompt`] starts with, byte for byte, so that a host can cache it (R-DRAFT-20).
pub fn fixed_text() -> &'static str {
    FIXED
}

/// The text that asks an assistant for a draft of what `description` says (R-DRAFT-19, R-DRAFT-20). A blank `excerpt`
/// counts as none. The host reads the reply with the same `signature` and the excerpt's text ([`super::read`]).
pub fn prompt(
    description: &str,
    excerpt: Option<&Excerpt>,
    signature: Option<&FixedSignature>,
) -> Result<String, PromptError> {
    if description.trim().is_empty() {
        return Err(PromptError::BlankDescription);
    }
    if description.len() > MAX_DESCRIPTION {
        return Err(PromptError::LongDescription);
    }
    let mut parts = Vec::new();
    if let Some(signature) = signature {
        let built_in = built_in_words(&signature.built_in());
        parts.push(format!("{SIGNATURE}{built_in}:\n{}", fenced(signature.text())));
    }
    parts.push(format!("{DESCRIPTION}\n{}", block(description)));
    if let Some(excerpt) = excerpt.filter(|excerpt| !excerpt.text.trim().is_empty()) {
        let label = if excerpt.cut { SAMPLE_CUT } else { SAMPLE };
        parts.push(format!(
            "{label}{}:\n{}",
            excerpt.line_end.words(),
            block(&excerpt.text)
        ));
    }
    parts.push(CLOSING.to_owned());
    let prompt = format!("{FIXED}\n{}\n", parts.join("\n\n"));
    if prompt.len() > MAX_PROMPT {
        return Err(PromptError::LongPrompt);
    }
    Ok(prompt)
}

/// What the line before a signature adds for the built-in types it reaches, each as `Name(field: Type, …)`: none of its
/// lines declares them, and a draft that does is refused (`language/11` R-TYP-34).
fn built_in_words(types: &[String]) -> String {
    let named = types.iter().map(|ty| format!("`{ty}`")).collect::<Vec<_>>().join(", ");
    match types {
        [] => String::new(),
        [_] => format!(" ({named} is built in: never declare it)"),
        _ => format!(" ({named} are built in: never declare them)"),
    }
}

/// `text` fenced (R-SYNTH-22). The closing fence stands on its own line, so the last line end of `text` isn't repeated.
fn block(text: &str) -> String {
    let shown = text.strip_suffix("\r\n").or_else(|| text.strip_suffix('\n'));
    fenced(shown.unwrap_or(text))
}

/// The version of everything that shapes the two texts drafting sends (R-DRAFT-22). It is in no synthesis key: a draft
/// is source, and a goal is built from what the user confirmed (INV-8).
pub fn version() -> String {
    static VERSION: LazyLock<String> = LazyLock::new(compute_version);
    VERSION.clone()
}

#[allow(clippy::expect_used)] // The fixed inputs are within the caps, and texts and numbers are canonical JSON.
fn compute_version() -> String {
    // Prompts as they are sent, for their parts' order, fences and separators too. Together they have every label.
    let long = "a\n".repeat(MAX_EXCERPT_LINES + 1);
    let prompts = [
        ("Number", ""),
        ("Number", "a"),
        ("Number", "a\n"),
        ("Number", "a\r\n"),
        ("OutputFile", "a\r\nb\n"),
        ("HttpResponse", &long),
    ]
    .map(|(result, sample)| {
        let signature = FixedSignature::parse(&format!("goal G(n: Number) -> {result}:")).expect("a signature");
        prompt("d ``` d", Some(&excerpt(sample)), Some(&signature)).expect("a prompt")
    });
    let doc = json!({
        "prompts": prompts,
        "retry": retry::texts(),
        "limits": {
            "header": HEADER,
            "goals": MAX_GOALS,
            "types": MAX_TYPES,
            "name": MAX_NAME,
            "examples": MAX_EXAMPLES,
            "checks": MAX_CHECKS,
            "refusals": MAX_REFUSALS,
            "reply": MAX_REPLY,
            "description": MAX_DESCRIPTION,
            "excerpt": MAX_EXCERPT,
            "excerpt_lines": MAX_EXCERPT_LINES,
            "prompt": MAX_PROMPT,
        },
    });
    let hash = Fingerprint::of(&doc)
        .expect("fixed drafting texts are canonical JSON")
        .hex();
    format!("draft-1:{hash}")
}
