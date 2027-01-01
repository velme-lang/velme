//! One manual exchange (R-SYNTH-87). The host owns input and continuation storage.
use crate::{
    Called, Identity, ProviderError, ReplyFormat, RetryState, SynthBackend, SynthLimits, SynthOptions, SynthProvider,
    SynthReply, SynthRequest,
};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::fmt;
use std::num::NonZeroU32;
use std::sync::Arc;
use velme_diagnostics::Code;

const INSTRUCTION: &str = "\nReturn exactly one JSON object with a single string field \"body\" in notation.";
const RETRY: &str = "\nRetry: ";
/// Maximum number of screened locations in a paste retry (R-SYNTH-87).
pub const MAX_DIAGNOSTICS: usize = 16;

fn body_schema() -> Value {
    json!({"type":"object", "properties":{"body":{"type":"string"}}, "required":["body"], "additionalProperties":false})
}

pub(crate) fn envelope() -> Value {
    json!({"paste": {"instruction": INSTRUCTION, "schema": body_schema(), "retry": RETRY, "diagnostics": MAX_DIAGNOSTICS, "format": format_feedback([("code", Some(("line", "column"))), ("...", None)])}})
}

/// Maximum submission size in bytes (R-CLI-38).
pub const MAX_REPLY: usize = 128 * 1024;

fn format_feedback<T: fmt::Display>(items: impl IntoIterator<Item = (T, Option<(T, T)>)>) -> String {
    items
        .into_iter()
        .map(|(code, at)| match at {
            Some((line, column)) => format!("{code}@{line}:{column}"),
            None => code.to_string(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    code: Code,
    at: Option<(NonZeroU32, NonZeroU32)>,
}

impl Place {
    fn new(code: &str, at: Option<(u32, u32)>) -> Option<Self> {
        let code = Code::ALL.iter().copied().find(|c| c.as_str() == code)?;
        let at = match at {
            Some((line, column))
                if matches!(code, Code::IRSchemaInvalid | Code::IRInvalid | Code::CapabilityDenied)
                    && u64::from(line) + u64::from(column) <= MAX_REPLY as u64 + 2 =>
            {
                Some((NonZeroU32::new(line)?, NonZeroU32::new(column)?))
            }
            None => None,
            _ => return None,
        };
        Some(Self { code, at })
    }
}

/// The only retry data that can cross the manual prompt boundary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Feedback(Vec<Place>);

impl fmt::Display for Feedback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_feedback(self.0.iter().map(|p| {
            (
                p.code.as_str().to_owned(),
                p.at.map(|(l, c)| (l.to_string(), c.to_string())),
            )
        })))
    }
}

impl Feedback {
    /// Decode only the canonical rendering produced for this rejection.
    pub fn decode(text: &str, cause: &crate::RetryCause, goal: &velme_sema::hir::Goal) -> Option<Self> {
        let mut places = Vec::new();
        for item in text.split(',') {
            if places.len() == MAX_DIAGNOSTICS {
                return None;
            }
            let (code, at) = match item.split_once('@') {
                Some((code, place)) => {
                    let (l, c) = place.split_once(':')?;
                    (code, Some((l.parse().ok()?, c.parse().ok()?)))
                }
                None => (item, None),
            };
            places.push(Place::new(code, at)?);
        }
        let expected = match cause.code {
            Code::IRSchemaInvalid | Code::IRInvalid | Code::CapabilityDenied | Code::RunLimitExceeded => cause.code,
            code if goal.effects.iter().any(|cap| cap == velme_builtins::send::CAPABILITY) => code,
            _ => Code::VerificationFailed,
        };
        if places.iter().any(|p| p.code != expected)
            || (places.len() > 1 && !matches!(expected, Code::IRInvalid | Code::CapabilityDenied))
            || (expected == Code::IRSchemaInvalid && places.first()?.at.is_some() != notation_rule(&cause.label))
        {
            return None;
        }
        let feedback = Self(places);
        (feedback.to_string() == text).then_some(feedback)
    }
}

pub(crate) fn notation_rule(label: &str) -> bool {
    crate::notation::Rule::ALL.iter().any(|rule| rule.id() == label)
}

/// Host-visible scope and copyable request.
pub struct Prompt {
    /// Current goal.
    pub goal: String,
    /// Synthesis key including the recipe.
    pub key: String,
    /// Initial request.
    pub text: String,
    /// Screened diagnostics.
    pub feedback: Feedback,
    /// Zero-based attempt.
    pub attempt: u32,
    /// Local continuation state, never rendered into the prompt.
    pub previous: Option<RetryState>,
}

impl Prompt {
    /// Copyable text, including only screened retry information.
    pub fn copy_text(&self) -> String {
        if self.feedback.0.is_empty() {
            self.text.clone()
        } else {
            format!("{}{RETRY}{}", self.text, self.feedback)
        }
    }
}

type Prior = dyn Fn(&str) -> Option<Code> + Send + Sync;
type Exchange = dyn Fn(Prompt) -> Option<Vec<u8>> + Send + Sync;

/// Shared manual provider.
#[derive(Clone)]
pub struct Paste {
    prior: Option<Arc<Prior>>,
    resume: Option<(String, u32, Option<RetryState>)>,
    options: SynthOptions,
    version: String,
    exchange: Arc<Exchange>,
}

impl Paste {
    /// Keep failed goals terminal when resuming an independent goal.
    pub fn retain_failures(&mut self, prior: impl Fn(&str) -> Option<Code> + Send + Sync + 'static) {
        self.prior = Some(Arc::new(prior));
    }

    /// Resume at a previously issued attempt for this goal.
    pub fn resume(&mut self, goal: String, attempt: u32, previous: Option<RetryState>) {
        self.resume = Some((goal, attempt, previous));
    }

    /// A missing response suspends synthesis.
    pub fn new(
        mut options: SynthOptions,
        exchange: impl Fn(Prompt) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        options.reply_format = ReplyFormat::Notation;
        let version = options.input_version_with_recipe(&envelope());
        Self {
            prior: None,
            resume: None,
            options,
            version,
            exchange: Arc::new(exchange),
        }
    }

    /// Bind the manual provider to the recipe selected for the file, including in browser builds.
    pub fn for_identity(&self, identity: &Identity) -> Result<Self, ProviderError> {
        if identity.provider != "paste"
            || identity.model != "manual"
            || (identity.input_version != self.version
                && identity.input_version
                    != self
                        .options
                        .input_version_for(&envelope(), velme_sema::LanguageVersion::V06))
        {
            return Err(ProviderError::NotConfigured);
        }
        let mut provider = self.clone();
        provider.version.clone_from(&identity.input_version);
        Ok(provider)
    }

    /// Normalized synthesis options used for paste (`reply_format = Notation`).
    pub fn options(&self) -> &SynthOptions {
        &self.options
    }

    /// Render one manual prompt with screened retry feedback (R-SYNTH-87).
    pub fn render(&self, request: &SynthRequest, limits: &SynthLimits) -> Result<Prompt, ProviderError> {
        let mut clean = request.clone();
        clean.attempts.clear();
        let rendered = crate::prompt::render_contract(&clean, &self.options.prompt(), Some(&body_schema()))
            .map_err(|_| ProviderError::Internal("the prompt could not be rendered".into()))?;
        let mut feedback = Vec::new();
        if let Some(last) = request.attempts.last() {
            for d in last.diagnostics.iter().take(MAX_DIAGNOSTICS) {
                let at =
                    d.at.as_ref()
                        .and_then(|p| Some((u32::try_from(p.line).ok()?, u32::try_from(p.column).ok()?)));
                if let Some(place) = Place::new(&d.code, at) {
                    feedback.push(place);
                }
            }
        }
        Ok(Prompt {
            goal: request.goal.clone(),
            key: limits.synthesis_key.to_string(),
            text: format!("{}{INSTRUCTION}", rendered.first_turn()),
            feedback: Feedback(feedback),
            attempt: limits.attempt,
            previous: limits.previous.clone(),
        })
    }
}

/// Extract a single bare or fenced notation JSON object from a manual reply (R-SYNTH-87).
pub fn extract(text: &str) -> Option<String> {
    extract_for(text, velme_ir::ReservedKeys::Reject)
}

/// Extracts a paste using the goal's JSON reader policy.
pub fn extract_for(text: &str, reserved: velme_ir::ReservedKeys) -> Option<String> {
    if text.len() > MAX_REPLY {
        return None;
    }
    let text = text.trim();
    // Only whole lines delimit a fence. Backticks inside a JSON string are data.
    if text.starts_with('{') {
        return candidate(text, reserved);
    }
    let mut lines = text.lines();
    loop {
        let line = lines.next()?.trim();
        if let Some(language) = line.strip_prefix("```") {
            if !matches!(language.trim(), "" | "json" | "notation" | "velme") {
                return None;
            }
            break;
        }
        if !prose(line) {
            return None;
        }
    }
    let mut body = String::new();
    loop {
        let line = lines.next()?;
        if line.trim() == "```" {
            break;
        }
        body.push_str(line);
        body.push('\n');
    }
    if !lines.all(prose) {
        return None;
    }
    candidate(body.trim(), reserved)
}

fn prose(line: &str) -> bool {
    !line.contains(['{', '}', '[', ']', '?'])
        && !line.contains("```")
        && !line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word.eq_ignore_ascii_case("batch") || word.eq_ignore_ascii_case("question"))
}

fn candidate(body: &str, reserved: velme_ir::ReservedKeys) -> Option<String> {
    let Value::Object(map) = velme_ir::from_json_str(body, reserved).ok()? else {
        return None;
    };
    (map.len() == 1 && map.get("body")?.is_string()).then(|| body.to_owned())
}

#[async_trait]
impl SynthBackend for Paste {
    async fn identify(&self) -> Result<Identity, ProviderError> {
        Ok(Identity {
            provider: "paste".into(),
            model: "manual".into(),
            input_version: self.version.clone(),
            backend: None,
        })
    }
    async fn identify_for_language(&self, version: velme_sema::LanguageVersion) -> Result<Identity, ProviderError> {
        let mut identity = self.identify().await?;
        identity.input_version = self.options.input_version_for(&envelope(), version);
        Ok(identity)
    }

    fn open(&self, identity: &Identity) -> Result<Box<dyn SynthProvider>, ProviderError> {
        Ok(Box::new(self.for_identity(identity)?))
    }
}

#[async_trait]
impl SynthProvider for Paste {
    fn id(&self) -> &str {
        "paste"
    }
    fn prior_failure(&self, goal: &str) -> Option<Code> {
        self.prior.as_ref().and_then(|prior| prior(goal))
    }
    fn resume_at(&self, goal: &str) -> (u32, Option<RetryState>) {
        self.resume
            .as_ref()
            .filter(|(g, ..)| g == goal)
            .map_or((0, None), |(_, n, state)| (*n, state.clone()))
    }
    fn model(&self) -> &str {
        "manual"
    }
    fn input_version(&self) -> &str {
        &self.version
    }
    async fn complete(&self, request: &SynthRequest, limits: &SynthLimits) -> Result<SynthReply, ProviderError> {
        self.call_with_size(request, limits).await.0.result
    }

    async fn call_with_size(&self, request: &SynthRequest, limits: &SynthLimits) -> (Called, Option<usize>) {
        let mut received = None;
        let result = self.render(request, limits).and_then(|prompt| {
            let bytes = (self.exchange)(prompt).ok_or_else(|| ProviderError::Pending(String::new()))?;
            received = Some(bytes.len());
            let reply_json = std::str::from_utf8(&bytes)
                .ok()
                .and_then(|text| extract_for(text, velme_ir::ReservedKeys::for_ir(&request.ir_version)))
                .ok_or(ProviderError::Malformed(None))?;
            Ok(SynthReply {
                reply_json,
                usage: Default::default(),
                latency: Default::default(),
                meta: Default::default(),
            })
        });
        (Called { result, seen: None }, received)
    }
}
