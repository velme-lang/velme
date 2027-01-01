//! The `anthropic` provider (`compiler/22` R-SYNTH-05, R-SYNTH-44, D-14, D-98, D-150): the Messages API, with the reply
//! returned through one of two tools, `write_goal` and `ask_question`, which the system prompt tells the model to call;
//! `tool_choice` is `auto` and no `temperature` is sent, since current models refuse both settings otherwise. The key
//! comes from the environment at request time and lives in a wrapper that prints `***` (`tooling/41` R-SEC-05,
//! R-SEC-06); no error, `Debug` output or diagnostic this module makes holds it, or any text the provider sent back but
//! the cleaned message of a rejected request (R-SYNTH-07, R-SYNTH-22, D-93).

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;

#[cfg(test)]
use crate::DEFAULT_MAX_OUTPUT_TOKENS;
#[cfg(test)]
use crate::anthropic_codec::envelope;
use crate::anthropic_codec::{API_VERSION, AnthropicConfig, SYSTEM, read_response, status_error};
use crate::http::{agent, read_body, rejected, transport_error};
#[cfg(test)]
use crate::options::{ReplyFormat, SynthOptions};
use crate::provider::{Called, Identity, ProviderError, SynthBackend, SynthLimits, SynthProvider, SynthReply};
use crate::request::SynthRequest;
use crate::transport::{Sleeper, StdSleeper, with_generation_retries};
#[cfg(test)]
use serde_json::json;

/// Where the Messages API is, unless a test says otherwise (D-98).
const BASE_URL: &str = "https://api.anthropic.com";

/// An API key. Its `Debug` and `Display` print `***` (R-SEC-06); the text leaves it only into the request header.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// A key with the text `key`.
    pub fn new(key: impl Into<String>) -> Self {
        ApiKey(key.into())
    }

    /// The key in the environment (`tooling/40` §5.2): `VELME_API_KEY`, else `ANTHROPIC_API_KEY`, trimmed. A variable that is empty is not
    /// set. One that is set to something that can't be a key, anything but visible ASCII once trimmed, is an error
    /// naming it: it is not skipped for the next variable, so a typo in `VELME_API_KEY` never sends a request under
    /// another key.
    pub fn lookup() -> Result<Self, KeyError> {
        Self::pick(["VELME_API_KEY", "ANTHROPIC_API_KEY"].map(|name| {
            let value = match std::env::var(name) {
                Ok(value) => Some(value),
                // Set, but not text: it can't be a key.
                Err(std::env::VarError::NotUnicode(_)) => Some("\u{fffd}".to_owned()),
                Err(std::env::VarError::NotPresent) => None,
            };
            (name, value)
        }))
    }

    /// The first of `vars` that is set and not empty, as a key, or the error naming it.
    fn pick(vars: [(&'static str, Option<String>); 2]) -> Result<Self, KeyError> {
        for (name, value) in vars {
            let Some(value) = value else { continue };
            let key = ApiKey(value.trim().to_owned());
            if key.0.is_empty() {
                continue;
            }
            return if key.is_usable() {
                Ok(key)
            } else {
                Err(KeyError::Malformed(name))
            };
        }
        Err(KeyError::Missing)
    }

    /// Whether the text can be an `x-api-key` header value: non-empty visible ASCII.
    fn is_usable(&self) -> bool {
        !self.0.is_empty() && self.0.bytes().all(|b| b.is_ascii_graphic())
    }
}

/// Why the environment holds no key to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    /// Neither variable is set to anything.
    Missing,
    /// This variable is set to something that can't be an API key.
    Malformed(&'static str),
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(***)")
    }
}

impl fmt::Display for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// Where the key is read from, each time a request is made.
#[derive(Clone)]
enum KeySource {
    Env,
    #[cfg_attr(not(feature = "test-endpoint"), allow(dead_code))]
    Fixed(ApiKey),
}

impl KeySource {
    fn get(&self) -> Option<ApiKey> {
        match self {
            KeySource::Env => ApiKey::lookup().ok(),
            KeySource::Fixed(key) => Some(key.clone()).filter(ApiKey::is_usable),
        }
    }
}

/// The `anthropic` backend and provider. Its identity step contacts nothing (R-SYNTH-25).
#[derive(Clone)]
pub struct Anthropic {
    config: AnthropicConfig,
    model: String,
    input_version: String,
    base_url: String,
    key: KeySource,
    sleeper: Option<Arc<dyn Sleeper>>,
}

impl fmt::Debug for Anthropic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Anthropic")
            .field("model", &self.model)
            .field("input_version", &self.input_version)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl Anthropic {
    /// The system prompt sent with every Anthropic request (R-SYNTH-44, D-169).
    pub fn system_prompt() -> &'static str {
        SYSTEM
    }

    /// The provider for `config`, talking to the real API with the key from the environment.
    pub fn new(config: AnthropicConfig) -> Self {
        let Identity {
            model, input_version, ..
        } = config.identity(velme_sema::LanguageVersion::DEFAULT);
        Anthropic {
            config,
            model,
            input_version,
            base_url: BASE_URL.to_owned(),
            key: KeySource::Env,
            sleeper: None,
        }
    }

    /// Waits between transport retries on `sleeper` instead of the host's clock (D-95).
    #[must_use]
    pub fn with_sleeper(mut self, sleeper: Arc<dyn Sleeper>) -> Self {
        self.sleeper = Some(sleeper);
        self
    }

    /// Points the provider at `base_url` with a fixed `key`. For tests against a local mock server only: it exists
    /// only under the `test-endpoint` feature, which `velme-test-support` alone turns on, and it accepts a loopback
    /// address only; never a config key or an environment variable (R-SYNTH-44, D-98).
    #[cfg(feature = "test-endpoint")]
    #[doc(hidden)]
    #[must_use]
    pub fn with_test_endpoint(mut self, base_url: impl Into<String>, key: ApiKey) -> Self {
        let base_url = base_url.into();
        assert!(
            matches!(crate::http::host_of(&base_url), "127.0.0.1" | "localhost"),
            "the test endpoint must be a loopback address"
        );
        self.base_url = base_url;
        self.key = KeySource::Fixed(key);
        self
    }

    /// The request body: the conversation of R-SYNTH-11, the two tools and the system prompt asking for one of them. It is
    /// what `call` sends, built with no network and no key, so a tool can show exactly what the model would be asked.
    #[doc(hidden)]
    pub fn request_body(&self, request: &SynthRequest, limits: &SynthLimits) -> Result<String, ProviderError> {
        self.config.request_body(request, limits)
    }

    /// One HTTP exchange: the response body of a success, or the error the status or the transport means.
    fn send(&self, key: &ApiKey, body: &str, timeout: Duration) -> Result<String, ProviderError> {
        // A mock server on this machine is never reached through a proxy from the test's environment.
        let agent = agent(timeout, matches!(self.key, KeySource::Fixed(_)));
        let url = format!("{}/v1/messages", self.base_url.trim_end_matches('/'));
        let mut response = agent
            .post(&url)
            .header("x-api-key", key.0.as_str())
            .header("anthropic-version", API_VERSION)
            .header("content-type", "application/json")
            .send(body)
            .map_err(transport_error)?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        match status_error(status, retry_after) {
            None => read_body(&mut response),
            Some(ProviderError::Rejected { .. }) => {
                Err(rejected(status, &mut response, "/error/message", Some(key.0.as_str())))
            }
            Some(error) => Err(error),
        }
    }
}

#[async_trait]
impl SynthBackend for Anthropic {
    fn with_host_sleeper(&self, sleeper: Arc<dyn Sleeper>) -> Option<Box<dyn SynthBackend>> {
        Some(Box::new(
            self.clone().with_sleeper(self.sleeper.clone().unwrap_or(sleeper)),
        ))
    }

    /// Contacts nothing (R-SYNTH-25).
    async fn identify(&self) -> Result<Identity, ProviderError> {
        Ok(Identity {
            provider: "anthropic".to_owned(),
            model: self.model.clone(),
            input_version: self.input_version.clone(),
            backend: None,
        })
    }

    async fn identify_for_language(&self, version: velme_sema::LanguageVersion) -> Result<Identity, ProviderError> {
        Ok(self.config.identity(version))
    }

    fn open(&self, identity: &Identity) -> Result<Box<dyn SynthProvider>, ProviderError> {
        let mut provider = self.clone();
        provider.input_version.clone_from(&identity.input_version);
        Ok(Box::new(provider))
    }
}

#[async_trait]
impl SynthProvider for Anthropic {
    fn id(&self) -> &str {
        "anthropic"
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn input_version(&self) -> &str {
        &self.input_version
    }

    /// One provider call (R-SYNTH-21): the transport tries inside it wait 1 s then 2 s (R-SYNTH-12, D-95).
    async fn complete(&self, request: &SynthRequest, limits: &SynthLimits) -> Result<SynthReply, ProviderError> {
        self.call(request, limits).await.result
    }

    async fn call(&self, request: &SynthRequest, limits: &SynthLimits) -> Called {
        let Some(key) = self.key.get() else {
            return Called::unsent(ProviderError::NotConfigured);
        };
        let body = match self.request_body(request, limits) {
            Ok(body) => body,
            Err(error) => return Called::unsent(error),
        };
        let started = Instant::now();
        let sent = with_generation_retries(self.sleeper.as_deref().unwrap_or(&StdSleeper), || {
            std::future::ready(self.send(&key, &body, limits.timeout))
        })
        .await;
        Called::from_sent(sent, started, &request.ir_version, read_response)
    }
}

#[cfg(test)]
mod tests {
    use super::{ApiKey, KeyError};

    #[test]
    fn ac_synth_87_anthropic_envelope_keys_and_golden() {
        use super::*;
        for format in [ReplyFormat::IrJson, ReplyFormat::Notation] {
            let options = SynthOptions {
                reply_format: format,
                ..SynthOptions::default()
            };
            let base = envelope(&options, velme_sema::LanguageVersion::DEFAULT);
            let mut variants = Vec::new();
            for path in ["system", "max_tokens", "tool_choice", "api_version"] {
                let mut changed = base.clone();
                changed[path] = match path {
                    "max_tokens" => 1234.into(),
                    "tool_choice" => json!({"type": "any"}),
                    _ => "Changed policy".into(),
                };
                variants.push(changed);
            }
            for field in ["name", "description", "input_schema"] {
                let mut changed = base.clone();
                changed["tools"][0][field] = "Changed tool value".into();
                variants.push(changed);
            }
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
            let changed_options = SynthOptions {
                max_output_tokens: Some(1234),
                ..options.clone()
            };
            let backend = |options| {
                let mut config = AnthropicConfig::new("test");
                config.options = options;
                Anthropic::new(config)
            };
            assert_ne!(
                backend(options.clone()).input_version,
                backend(changed_options).input_version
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
            "anthropic_input_version",
            Anthropic::new(AnthropicConfig::new("test")).input_version
        );
    }

    fn pick(velme: Option<&str>, anthropic: Option<&str>) -> Result<ApiKey, KeyError> {
        ApiKey::pick([
            ("VELME_API_KEY", velme.map(str::to_owned)),
            ("ANTHROPIC_API_KEY", anthropic.map(str::to_owned)),
        ])
    }

    /// A key is trimmed, and an empty or blank variable is not set (`VL0405`).
    #[test]
    fn a_key_is_trimmed_and_an_empty_variable_is_not_set() {
        assert_eq!(pick(Some("  sk-1\n"), None), Ok(ApiKey("sk-1".to_owned())));
        assert_eq!(pick(Some("  "), Some("sk-2")), Ok(ApiKey("sk-2".to_owned())));
        assert_eq!(pick(None, Some("sk-3")), Ok(ApiKey("sk-3".to_owned())));
        assert_eq!(pick(Some(""), None), Err(KeyError::Missing));
        assert_eq!(pick(None, None), Err(KeyError::Missing));
    }

    /// A variable set to what can't be a key is an error naming it; it never falls back to the next variable, so a typo
    /// in `VELME_API_KEY` doesn't send a request under `ANTHROPIC_API_KEY`.
    #[test]
    fn a_malformed_key_is_an_error_naming_the_variable_and_never_falls_back() {
        for bad in ["sk\u{7}1", "sk-\u{e9}", "sk 3", "sk-\nx", "\u{fffd}"] {
            assert_eq!(
                pick(Some(bad), Some("sk-good")),
                Err(KeyError::Malformed("VELME_API_KEY")),
                "{bad:?}"
            );
            assert_eq!(
                pick(None, Some(bad)),
                Err(KeyError::Malformed("ANTHROPIC_API_KEY")),
                "{bad:?}"
            );
        }
    }
}
