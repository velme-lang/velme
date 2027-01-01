//! The `ollama` provider (`compiler/22` R-SYNTH-05, R-SYNTH-24, D-41, D-98): a local model through Ollama's chat API at
//! temperature 0, without streaming, with the reply schema as `format`, and no key. Its identity step reads the model's
//! digest from `/api/tags`; no error or diagnostic this module makes holds an address or text the server sent
//! (R-SYNTH-22).

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use velme_ir::{MAX_JSON_DEPTH, ReservedKeys, from_json_str_within, to_canonical_string};

use crate::http::{agent_config_trusting, read_body, rejected, transport_error};
use crate::options::{ReplyFormat, SynthOptions};
use crate::prompt::{Role, render_with};
use crate::provider::{
    Called, Identity, MalformedReason, ProviderError, ReplyMeta, SynthBackend, SynthLimits, SynthProvider, SynthReply,
    Unread, Usage, unread,
};
use crate::request::SynthRequest;
use crate::schema::{notation_reply_schema, reply_schema_for};
use crate::transport::{ENVELOPE_DEPTH, Sleeper, StdSleeper, with_generation_retries, with_transport_retries};
use crate::url::{ExternalUrl, LocalResolver};

/// Where Ollama listens unless `ollama_url` says otherwise (`tooling/40` §5.1).
pub const DEFAULT_URL: &str = "http://127.0.0.1:11434";

/// The default `max_output_tokens` of an Ollama chat: its replies are a body only (D-103, D-110).
pub const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 2048;

/// The longest a digest text may be: a `sha256:` digest is 71 characters.
const MAX_DIGEST_CHARS: usize = 128;

/// The settings of the `ollama` provider (`tooling/40` §5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OllamaConfig {
    /// The model, as `name` or `name:tag`; there is no built-in default.
    pub model: String,
    /// The model for retries; attempt 0 uses `model` (R-SYNTH-39).
    pub retry_model: Option<String>,
    /// The server's base URL, checked; `None` is [`DEFAULT_URL`]. Whether it names this machine, in any spelling, decides
    /// that the server is reached directly and never through a proxy (D-111).
    pub url: Option<ExternalUrl>,
    /// The settings that shape the prompt and enter `input_version` (R-SYNTH-40).
    pub options: SynthOptions,
    /// The most time the digest lookup may take; a chat request has its own `timeout` (`SynthLimits`).
    pub timeout: Duration,
}

impl OllamaConfig {
    /// The defaults with `model`.
    pub fn new(model: impl Into<String>) -> Self {
        OllamaConfig {
            model: model.into(),
            retry_model: None,
            url: None,
            options: SynthOptions::default(),
            timeout: Duration::from_secs(60),
        }
    }
}

/// [`transport_error`] for this server, which needs no key: a request that can't be built is a server Velme can't use
/// (`VL0404`), never "no provider is set up".
fn transport(error: ureq::Error) -> ProviderError {
    match transport_error(error) {
        ProviderError::NotConfigured => {
            ProviderError::Unavailable("Velme couldn't send the request to the server".to_owned())
        }
        other => other,
    }
}

/// `model` with a tag: a name without one is `<name>:latest` (R-SYNTH-24). A `:` before the last `/` belongs to a
/// registry host, not a tag.
pub fn normalize_model(model: &str) -> String {
    let name = model.rsplit('/').next().unwrap_or(model);
    if name.contains(':') {
        model.to_owned()
    } else {
        format!("{model}:latest")
    }
}

/// The `ollama` backend. Its identity step asks the server for the model's digest (R-SYNTH-24, R-SYNTH-25).
#[derive(Clone)]
pub struct Ollama {
    config: OllamaConfig,
    model: String,
    /// The normalized `retry_model`.
    retry_model: Option<String>,
    /// The model and the retry model as the user wrote them, for what is said about a missing one.
    shown: (String, Option<String>),
    input_version: String,
    sleeper: Option<Arc<dyn Sleeper>>,
}

impl std::fmt::Debug for Ollama {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ollama")
            .field("model", &self.model)
            .field("host", &self.config.url.as_ref().map(ExternalUrl::host))
            .finish_non_exhaustive()
    }
}

/// `first` for attempt 0 of a goal, `retry` (when there is one) for the rest (R-SYNTH-39).
fn for_attempt<'a>(first: &'a str, retry: Option<&'a str>, attempt: u32) -> &'a str {
    match (retry, attempt) {
        (Some(retry), 1..) => retry,
        _ => first,
    }
}

impl Ollama {
    /// The backend for `config`.
    pub fn new(config: OllamaConfig) -> Self {
        let input_version = config
            .options
            .input_version_with_recipe(&envelope(&config.options, velme_sema::LanguageVersion::DEFAULT));
        Ollama {
            model: normalize_model(config.model.trim()),
            retry_model: config.retry_model.as_deref().map(|m| normalize_model(m.trim())),
            shown: (
                config.model.trim().to_owned(),
                config.retry_model.as_deref().map(|m| m.trim().to_owned()),
            ),
            config,
            input_version,
            sleeper: None,
        }
    }

    /// Waits between transport retries on `sleeper` instead of the host's clock (D-95).
    #[must_use]
    pub fn with_sleeper(mut self, sleeper: Arc<dyn Sleeper>) -> Self {
        self.sleeper = Some(sleeper);
        self
    }

    /// The model for attempt `attempt` of a goal: `model` for attempt 0, `retry_model` for the rest (R-SYNTH-39).
    fn model_for(&self, attempt: u32) -> &str {
        for_attempt(&self.model, self.retry_model.as_deref(), attempt)
    }

    /// The URL of the endpoint `path`, which starts with `/`.
    fn endpoint(&self, path: &str) -> String {
        match &self.config.url {
            Some(url) => url.endpoint(path),
            None => format!("{DEFAULT_URL}{path}"),
        }
    }

    /// The model for attempt `attempt` as the user wrote it.
    fn shown_for(&self, attempt: u32) -> &str {
        for_attempt(&self.shown.0, self.shown.1.as_deref(), attempt)
    }

    /// Whether the server is on this machine, in any spelling of its address, and so reached without a proxy (D-111).
    fn reaches_directly(&self) -> bool {
        self.config.url.as_ref().is_none_or(ExternalUrl::is_loopback)
    }

    /// An agent that resolves `localhost` without DNS and reaches a server on this machine without a proxy (D-102, D-111).
    fn agent(&self, timeout: Duration) -> ureq::Agent {
        ureq::Agent::with_parts(
            agent_config_trusting(timeout, self.reaches_directly(), &[]),
            ureq::unversioned::transport::DefaultConnector::default(),
            LocalResolver,
        )
    }

    /// One `/api/tags` exchange: the body of a success.
    fn get_tags(&self) -> Result<String, ProviderError> {
        let mut response = self
            .agent(self.config.timeout)
            .get(&self.endpoint("/api/tags"))
            .call()
            .map_err(transport)?;
        match response.status().as_u16() {
            200..=299 => read_body(&mut response),
            429 => Err(ProviderError::RateLimited { retry_after: None }),
            status => Err(ProviderError::Unavailable(format!(
                "the server answered the model list with status {status}"
            ))),
        }
    }

    /// One `/api/chat` exchange: the body of a success.
    fn post_chat(&self, body: &str, timeout: Duration, attempt: u32) -> Result<String, ProviderError> {
        let mut response = self
            .agent(timeout)
            .post(&self.endpoint("/api/chat"))
            .header("content-type", "application/json")
            .send(body)
            .map_err(transport)?;
        match response.status().as_u16() {
            200..=299 => read_body(&mut response),
            // Ollama answers a model it doesn't have with 404.
            404 => Err(ProviderError::ModelMissing(self.shown_for(attempt).to_owned())),
            429 => Err(ProviderError::RateLimited { retry_after: None }),
            status @ (300..=399 | 408 | 500..=599) => Err(ProviderError::Unavailable(format!(
                "the server answered with status {status}"
            ))),
            status @ 400..=499 => Err(rejected(status, &mut response, "/error", None)),
            status => Err(ProviderError::Internal(format!(
                "the server answered with status {status}"
            ))),
        }
    }

    /// The request body: the conversation of R-SYNTH-11, the reply schema as `format`, temperature 0, no streaming. It is
    /// what `call` sends, built with no network, so a tool can show exactly what the model would be asked.
    #[doc(hidden)]
    pub fn request_body(&self, request: &SynthRequest, limits: &SynthLimits) -> Result<String, ProviderError> {
        let prompt = render_with(request, &self.config.options.prompt())
            .map_err(|_| ProviderError::Internal("the prompt could not be rendered".to_owned()))?;
        let mut messages = vec![json!({"role": "user", "content": prompt.first_turn()})];
        for turn in &prompt.retries {
            let role = match turn.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            messages.push(json!({"role": role, "content": turn.text}));
        }
        let format = match self.config.options.reply_format {
            ReplyFormat::IrJson => request.output_schema.clone(),
            ReplyFormat::Notation => notation_reply_schema(),
        };
        let body = json!({
            "model": self.model_for(limits.attempt),
            "messages": messages,
            "stream": false,
            "format": format,
            "options": generation_options(self.config.options.max_output_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS)),
        });
        to_canonical_string(&body).map_err(|_| ProviderError::Internal("the request could not be written".to_owned()))
    }
}

fn generation_options(max_output_tokens: u32) -> Value {
    json!({"temperature": 0, "num_predict": max_output_tokens})
}

pub(crate) fn envelope(options: &SynthOptions, version: velme_sema::LanguageVersion) -> Value {
    json!({
        "format": reply_schema_for(options.reply_format, version),
        "options": generation_options(options.max_output_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS)),
    })
}

/// The digest of `model` in the body of `/api/tags` (R-SYNTH-24): kept whole. A model the server lacks is
/// `NotConfigured`; a list that isn't a model list, or a digest that can't be one, is a server Velme can't use.
fn find_digest(text: &str, model: &str) -> Result<String, ProviderError> {
    let unusable = |why: &str| ProviderError::Unavailable(why.to_owned());
    let doc: Value = from_json_str_within(text, MAX_JSON_DEPTH + ENVELOPE_DEPTH, ReservedKeys::Reject)
        .map_err(|_| unusable("the server's model list wasn't JSON"))?;
    let models = doc
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| unusable("the server's answer had no model list"))?;
    let entry = models.iter().find(|entry| {
        ["name", "model"]
            .iter()
            .filter_map(|field| entry.get(field).and_then(Value::as_str))
            .any(|name| normalize_model(name) == model)
    });
    let Some(entry) = entry else {
        return Err(ProviderError::NotConfigured);
    };
    let digest = entry.get("digest").and_then(Value::as_str).unwrap_or_default();
    let usable = !digest.is_empty()
        && digest.chars().count() <= MAX_DIGEST_CHARS
        && digest.chars().all(|c| c.is_ascii_alphanumeric() || c == ':');
    if usable {
        Ok(digest.to_owned())
    } else {
        Err(unusable("the server's model list had no usable digest"))
    }
}

/// The reply and the tokens of a chat response: the message's content, which is itself the reply document.
// A response that gave no reply is rare and read once; boxing it would only add noise to every `?`.
#[allow(clippy::result_large_err)]
fn read_response(text: &str, reserved: ReservedKeys) -> Result<(String, Usage, ReplyMeta), Unread> {
    let malformed = |why: MalformedReason| ProviderError::Malformed(Some(why));
    let doc: Value = from_json_str_within(text, MAX_JSON_DEPTH + ENVELOPE_DEPTH, reserved)
        .map_err(|_| (malformed(MalformedReason::ResponseNotJson), None))?;
    let count = |name: &str| doc.get(name).and_then(Value::as_u64).unwrap_or(0);
    let usage = Usage {
        input_tokens: count("prompt_eval_count"),
        output_tokens: count("eval_count"),
        ..Usage::default()
    };
    let meta = ReplyMeta {
        stop_reason: doc.get("done_reason").and_then(Value::as_str).map(str::to_owned),
        blocks: None,
    };
    // A failure from here on still shows how the response looked and what it billed.
    let unread = |why: ProviderError| unread(why, &meta, usage);
    if doc.get("done_reason").and_then(Value::as_str) == Some("length") {
        return Err(unread(malformed(MalformedReason::CutOff)));
    }
    let content = doc
        .pointer("/message/content")
        .and_then(Value::as_str)
        .ok_or_else(|| unread(malformed(MalformedReason::NoMessage)))?;
    let reply: Value = from_json_str_within(content, MAX_JSON_DEPTH, reserved)
        .map_err(|_| unread(malformed(MalformedReason::ReplyNotJson)))?;
    if !reply.is_object() {
        return Err(unread(malformed(MalformedReason::ReplyNotObject)));
    }
    let reply = to_canonical_string(&reply).map_err(|_| unread(malformed(MalformedReason::ReplyNotJson)))?;
    Ok((reply, usage, meta.clone()))
}

#[async_trait]
impl SynthBackend for Ollama {
    fn with_host_sleeper(&self, sleeper: Arc<dyn Sleeper>) -> Option<Box<dyn SynthBackend>> {
        Some(Box::new(
            self.clone().with_sleeper(self.sleeper.clone().unwrap_or(sleeper)),
        ))
    }

    /// Resolves the model's digest from `/api/tags` (R-SYNTH-24): `<model>@<digest>`, a model with no tag as
    /// `<name>:latest`; with a `retry_model`, `<model>@<digest>+<retry_model>@<digest>` (R-SYNTH-39). The transport tries
    /// inside wait as the providers' do (R-SYNTH-12).
    async fn identify(&self) -> Result<Identity, ProviderError> {
        let text = with_transport_retries(self.sleeper.as_deref().unwrap_or(&StdSleeper), || {
            std::future::ready(self.get_tags())
        })
        .await?;
        // The model that is missing is the one named, the retry model as much as the primary (R-SYNTH-24, R-SYNTH-39).
        let missing = |error, shown: &str| match error {
            ProviderError::NotConfigured => ProviderError::ModelMissing(shown.to_owned()),
            other => other,
        };
        let digest = find_digest(&text, &self.model).map_err(|e| missing(e, self.shown_for(0)))?;
        let mut model = format!("{}@{digest}", self.model);
        if let Some(retry) = &self.retry_model {
            let digest = find_digest(&text, retry).map_err(|e| missing(e, self.shown_for(1)))?;
            model.push_str(&format!("+{retry}@{digest}"));
        }
        Ok(Identity {
            provider: "ollama".to_owned(),
            model,
            input_version: self.input_version.clone(),
            backend: None,
        })
    }

    async fn identify_for_language(&self, version: velme_sema::LanguageVersion) -> Result<Identity, ProviderError> {
        let mut identity = self.identify().await?;
        if version != velme_sema::LanguageVersion::DEFAULT {
            identity.input_version = self
                .config
                .options
                .input_version_for(&envelope(&self.config.options, version), version);
        }
        Ok(identity)
    }

    fn open(&self, identity: &Identity) -> Result<Box<dyn SynthProvider>, ProviderError> {
        Ok(Box::new(OllamaProvider {
            server: self.clone(),
            identity: identity.clone(),
        }))
    }
}

/// The provider an [`Ollama`] opens, for the digest its identity step found.
struct OllamaProvider {
    server: Ollama,
    identity: Identity,
}

#[async_trait]
impl SynthProvider for OllamaProvider {
    fn id(&self) -> &str {
        "ollama"
    }

    fn default_max_output_tokens(&self) -> u32 {
        DEFAULT_MAX_OUTPUT_TOKENS
    }

    fn model(&self) -> &str {
        &self.identity.model
    }

    fn input_version(&self) -> &str {
        &self.identity.input_version
    }

    /// One provider call (R-SYNTH-21): the transport tries inside it wait 1 s then 2 s (R-SYNTH-12, D-95).
    async fn complete(&self, request: &SynthRequest, limits: &SynthLimits) -> Result<SynthReply, ProviderError> {
        self.call(request, limits).await.result
    }

    async fn call(&self, request: &SynthRequest, limits: &SynthLimits) -> Called {
        let body = match self.server.request_body(request, limits) {
            Ok(body) => body,
            Err(error) => return Called::unsent(error),
        };
        let started = Instant::now();
        let sent = with_generation_retries(self.server.sleeper.as_deref().unwrap_or(&StdSleeper), || {
            std::future::ready(self.server.post_chat(&body, limits.timeout, limits.attempt))
        })
        .await;
        Called::from_sent(sent, started, &request.ir_version, read_response)
    }
}

#[cfg(test)]
mod tests {
    use super::{Ollama, OllamaConfig, ProviderError, normalize_model, transport};
    use crate::url::ExternalUrl;

    #[test]
    fn ac_synth_88_ollama_envelope_keys_and_golden() {
        use super::*;
        for format in [ReplyFormat::IrJson, ReplyFormat::Notation] {
            let options = SynthOptions {
                reply_format: format,
                ..SynthOptions::default()
            };
            let base = envelope(&options, velme_sema::LanguageVersion::DEFAULT);
            assert!(base.get("system").is_none());
            assert!(base.get("tools").is_none());
            let mut variants = Vec::new();
            for field in ["temperature", "num_predict"] {
                let mut changed = base.clone();
                changed["options"][field] = 123.into();
                variants.push(changed);
            }
            let mut changed_schema = base.clone();
            changed_schema["format"]["description"] = "Changed schema template".into();
            variants.push(changed_schema);
            crate::recipe::assert_rekeys(&options, &base, variants);
            crate::recipe::assert_construction_rekeys(&options, &base);
            assert_eq!(
                base,
                envelope(
                    &SynthOptions {
                        max_output_tokens: Some(DEFAULT_MAX_OUTPUT_TOKENS),
                        ..options.clone()
                    },
                    velme_sema::LanguageVersion::DEFAULT
                )
            );
            let backend = |options| {
                let mut config = OllamaConfig::new("test");
                config.options = options;
                Ollama::new(config)
            };
            assert_ne!(
                backend(options.clone()).input_version,
                backend(SynthOptions {
                    max_output_tokens: Some(1234),
                    ..options.clone()
                })
                .input_version
            );
            assert_eq!(
                backend(options.clone()).input_version,
                backend(SynthOptions {
                    timeout_secs: Some(1),
                    max_retries: 1,
                    ..options
                })
                .input_version
            );
        }
        insta::assert_snapshot!(
            "ollama_input_version",
            Ollama::new(OllamaConfig::new("test")).input_version
        );
    }

    /// A request that can't be built is `Unavailable` for Ollama, which has no key or provider to be missing.
    #[test]
    fn an_unbuildable_request_is_unavailable_not_unconfigured() {
        let error = transport(ureq::Error::BadUri("x".to_owned()));
        assert!(matches!(error, ProviderError::Unavailable(_)), "{error:?}");
    }

    /// A server on this machine is reached without a proxy whatever the spelling of its address, and no other is: the
    /// decision is the checked URL's, not a comparison of strings (D-111).
    #[test]
    fn every_spelling_of_this_machine_is_reached_directly() {
        let direct = |url: Option<&str>| {
            let mut config = OllamaConfig::new("m");
            config.url = url.map(|u| ExternalUrl::parse(u).expect("a URL"));
            Ollama::new(config).reaches_directly()
        };
        assert!(direct(None));
        for local in [
            "http://127.0.0.1:11434",
            "http://127.0.0.2:11434",
            "http://Localhost:11434",
            "http://LOCALHOST",
            "http://[::1]:11434",
            "http://[0:0:0:0:0:0:0:1]:11434",
        ] {
            assert!(direct(Some(local)), "{local}");
        }
        for remote in ["https://ollama.example.com", "https://127.0.0.1.evil.example"] {
            assert!(!direct(Some(remote)), "{remote}");
        }
    }

    /// A name with no tag gets `:latest`; a registry port is not a tag (R-SYNTH-24).
    #[test]
    fn a_tagless_model_gets_latest() {
        assert_eq!(normalize_model("llama3.1"), "llama3.1:latest");
        assert_eq!(normalize_model("llama3.1:8b"), "llama3.1:8b");
        assert_eq!(
            normalize_model("host:5000/library/llama3"),
            "host:5000/library/llama3:latest"
        );
        assert_eq!(normalize_model("host:5000/llama3:q4"), "host:5000/llama3:q4");
    }
}
