//! The `external` provider (`compiler/22` §3.2, R-SYNTH-26..29, R-SYNTH-41, D-42, D-45, D-98, D-101): a standalone
//! service the user starts, spoken to over HTTP and JSON at a URL that comes from the user, never from a project file
//! (`tooling/40` R-CLI-13). Velme starts no process. Whatever the service says is untrusted: the reply goes through the
//! same validation and verification as an LLM's (R-SYNTH-27), and the bearer token, if any, is sent to that URL alone
//! (`tooling/41` R-SEC-13).

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Map, Value};
use ureq::unversioned::transport::DefaultConnector;
use velme_ir::{MAX_JSON_DEPTH, ReservedKeys, from_json_str_within, to_canonical_string};

use crate::attempt::{clean_line, clean_name, clean_tail};
use crate::http::{agent_config_trusting, transport_error};
use crate::options::ReplyFormat;
use crate::provider::{
    Identity, ProviderError, ReplyMeta, SynthBackend, SynthLimits, SynthProvider, SynthReply, Usage,
};
use crate::request::{SynthRequest, external_input_version};
use crate::transport::{ENVELOPE_DEPTH, Sleeper, StdSleeper, with_transport_retries};
use crate::url::{ExternalUrl, LocalResolver};

/// The most a service may send for one reply (R-SYNTH-28).
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// The provider id of the backend (R-SYNTH-26).
const PROVIDER: &str = "external";

/// How much of a service's reply body the notes keep (R-SYNTH-28).
const BODY_TAIL_BYTES: usize = 4096;

/// The longest a backend's name or version may be after cleaning, in Unicode scalar values (R-SYNTH-26).
const MAX_NAME_CHARS: usize = 128;

/// The shortest token Velme accepts: a shorter one could not be told from the text of a reply, so redacting it would
/// mean nothing (D-102).
const MIN_TOKEN_CHARS: usize = 16;

/// The environment variable that holds the bearer token (`tooling/40` §5.2).
pub const TOKEN_VARIABLE: &str = "VELME_EXTERNAL_TOKEN";

/// A bearer token (`tooling/41` R-SEC-05, R-SEC-06). Its `Debug` and `Display` print `***`; the text leaves it only into the
/// `Authorization` header of a request to the configured URL.
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalToken(String);

/// Why the environment holds no token to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenMalformed;

impl ExternalToken {
    /// The token in [`TOKEN_VARIABLE`], trimmed: `None` when it is unset or empty. A value that can't be a token is an
    /// error, never left out, so a typo never sends a request without the token the user meant to send.
    pub fn lookup() -> Result<Option<Self>, TokenMalformed> {
        match std::env::var(TOKEN_VARIABLE) {
            Ok(value) => Self::parse(&value),
            Err(std::env::VarError::NotUnicode(_)) => Err(TokenMalformed),
            Err(std::env::VarError::NotPresent) => Ok(None),
        }
    }

    /// `value` as a token: empty once trimmed is none; anything but visible ASCII, or fewer than 16 characters, is
    /// [`TokenMalformed`].
    pub fn parse(value: &str) -> Result<Option<Self>, TokenMalformed> {
        let value = value.trim();
        if value.is_empty() {
            Ok(None)
        } else if value.len() >= MIN_TOKEN_CHARS && value.bytes().all(|b| b.is_ascii_graphic()) {
            Ok(Some(ExternalToken(value.to_owned())))
        } else {
            Err(TokenMalformed)
        }
    }
}

impl fmt::Debug for ExternalToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ExternalToken(***)")
    }
}

impl fmt::Display for ExternalToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// The settings of the `external` provider (`tooling/40` §5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalConfig {
    /// The service's base URL.
    pub url: ExternalUrl,
    /// The bearer token, if the service wants one.
    pub token: Option<ExternalToken>,
    /// The most time any one request may take, `describe` included (`external_timeout_secs`, R-SYNTH-28).
    pub timeout: Duration,
    /// The PEM certificates of `external_ca_file` (D-105), trusted for this backend's connections only.
    pub ca_pem: Option<Vec<u8>>,
    /// The format the backend's replies are written in (`reply_format`, R-SYNTH-36, D-156). A format other than `ir-json`
    /// is named in each request and enters `input_version`.
    pub reply_format: ReplyFormat,
    /// Whether `reply_format` was set explicitly in configuration (D-169).
    pub reply_format_explicit: bool,
}

impl ExternalConfig {
    /// The default `external_timeout_secs`.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

    /// `url`, with no token and the default timeout.
    pub fn new(url: ExternalUrl) -> Self {
        ExternalConfig {
            url,
            token: None,
            timeout: Self::DEFAULT_TIMEOUT,
            ca_pem: None,
            reply_format: ReplyFormat::default(),
            reply_format_explicit: false,
        }
    }
}

/// The certificates of the PEM text `pem` (`external_ca_file`); empty when it holds none.
fn certificates(pem: &[u8]) -> Vec<ureq::tls::Certificate<'static>> {
    ureq::tls::parse_pem(pem)
        .filter_map(|item| match item {
            Ok(ureq::tls::PemItem::Certificate(certificate)) => Some(certificate),
            _ => None,
        })
        .collect()
}

/// Whether `pem` holds at least one certificate, as an `external_ca_file` must (`tooling/40` §5.1).
pub fn has_certificate(pem: &[u8]) -> bool {
    !certificates(pem).is_empty()
}

/// What is asked of the service.
enum Call<'a> {
    /// `GET /v2/describe` (R-SYNTH-26).
    Describe,
    /// `POST /v2/synthesize` with the canonical request as the body.
    Synthesize(&'a str, ReservedKeys),
}

/// The `external` backend. Its identity step asks `describe` (R-SYNTH-25, R-SYNTH-26).
#[derive(Clone)]
pub struct External {
    config: ExternalConfig,
    sleeper: Option<Arc<dyn Sleeper>>,
    /// Whether the last `describe` said `"call_forms": true` (R-SYNTH-61, D-190), for the providers it then opens.
    /// `open` always follows `identify` (R-SYNTH-25); before it, the flag is `false`, which fails safe: a goal with
    /// call forms is refused, and nothing is sent that the backend may not take.
    call_forms: Arc<AtomicBool>,
    /// Whether the last `describe` listed `0.5` in `ir_versions` (D-411).
    api_ir: Arc<AtomicBool>,
    effects: Arc<AtomicBool>,
}

impl fmt::Debug for External {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("External")
            .field("host", &self.config.url.host())
            .finish_non_exhaustive()
    }
}

/// A backend failure with its reason and the cleaned tail of the reply body (R-SYNTH-28).
fn failed(reason: &str, body: &str) -> ProviderError {
    ProviderError::BackendFailed {
        reason: reason.to_owned(),
        body: body.to_owned(),
    }
}

fn describe_effects(offered: Option<&Value>, tail: &str) -> Result<bool, ProviderError> {
    match offered {
        None => Ok(false),
        Some(Value::Bool(offered)) => Ok(*offered),
        Some(_) => Err(failed(
            "its `describe` reply's `effects` wasn't `true` or `false`",
            tail,
        )),
    }
}

/// `ir_versions` lists the IR versions the backend reads; absent, only `0.4` (D-411). Whether `0.5` is among them.
fn describe_ir_versions(offered: Option<&Value>, tail: &str) -> Result<bool, ProviderError> {
    let malformed = || failed("its `describe` reply's `ir_versions` wasn't a list of versions", tail);
    match offered {
        None => Ok(false),
        Some(Value::Array(versions)) => versions.iter().try_fold(false, |found, version| {
            let version = version.as_str().ok_or_else(malformed)?;
            Ok(found || version == velme_ir::API_IR_VERSION)
        }),
        Some(_) => Err(malformed()),
    }
}

impl External {
    /// The backend for `config`.
    pub fn new(config: ExternalConfig) -> Self {
        External {
            config,
            sleeper: None,
            call_forms: Arc::default(),
            api_ir: Arc::default(),
            effects: Arc::default(),
        }
    }

    /// Waits between transport retries on `sleeper` instead of the host's clock (D-95).
    #[must_use]
    pub fn with_sleeper(mut self, sleeper: Arc<dyn Sleeper>) -> Self {
        self.sleeper = Some(sleeper);
        self
    }

    /// `text` without the token, if the service echoed it, in either its plain or its JSON-escaped spelling. Every message
    /// text that comes from the service passes through here before it is kept or shown (`tooling/41` R-SEC-13, D-102).
    fn redact(&self, text: &str) -> String {
        let Some(token) = &self.config.token else {
            return text.to_owned();
        };
        let mut out = text.replace(token.0.as_str(), "***");
        if let Ok(escaped) = serde_json::to_string(&token.0)
            && let Some(inner) = escaped.get(1..escaped.len().saturating_sub(1))
            && inner != token.0
        {
            out = out.replace(inner, "***");
        }
        out
    }

    /// Whether `text`, JSON, holds the token in either spelling.
    fn holds_token(&self, text: &str) -> bool {
        self.redact(text) != text
    }

    /// The tail of `bytes` as the notes carry it: the token is taken out of the whole text first, so one cut by the start
    /// of the tail can't leave part of it, then the last 4 KiB is cleaned.
    fn tail(&self, bytes: &[u8]) -> String {
        let whole = self.redact(&String::from_utf8_lossy(bytes));
        clean_tail(whole.as_bytes(), BODY_TAIL_BYTES)
    }

    /// One HTTP exchange: the whole body of a success. A `5xx` leaves the tail of its body in `server` for the failure the
    /// retries end with.
    fn once(&self, call: &Call<'_>, server: &Mutex<Option<(u16, String)>>) -> Result<Vec<u8>, ProviderError> {
        if let Ok(mut held) = server.lock() {
            *held = None;
        }
        let roots = self.config.ca_pem.as_deref().map(certificates).unwrap_or_default();
        let agent = ureq::Agent::with_parts(
            agent_config_trusting(self.config.timeout, self.config.url.is_loopback(), &roots),
            DefaultConnector::default(),
            LocalResolver,
        );
        let auth = self.config.token.as_ref().map(|token| format!("Bearer {}", token.0));
        let mut response = match call {
            Call::Describe => {
                let mut request = agent
                    .get(&self.config.url.endpoint("/v2/describe"))
                    .header("accept", "application/json");
                if let Some(auth) = &auth {
                    request = request.header("authorization", auth.as_str());
                }
                request.call()
            }
            Call::Synthesize(body, _) => {
                let mut request = agent
                    .post(&self.config.url.endpoint("/v2/synthesize"))
                    .header("content-type", "application/json")
                    .header("accept", "application/json");
                if let Some(auth) = &auth {
                    request = request.header("authorization", auth.as_str());
                }
                request.send(*body)
            }
        }
        .map_err(transport_error)?;
        let status = response.status().as_u16();
        let (bytes, over) = read_capped(&mut response).map_err(|error| {
            // ureq wraps its own timeout in an `io::Error` of another kind.
            let wrapped = error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<ureq::Error>())
                .is_some_and(|inner| matches!(inner, ureq::Error::Timeout(_)));
            if wrapped || error.kind() == std::io::ErrorKind::TimedOut {
                ProviderError::Timeout
            } else {
                ProviderError::Unavailable("Velme couldn't read the reply".to_owned())
            }
        })?;
        match status {
            200..=299 if over => Err(failed(
                &format!("it wrote more than {} MiB", MAX_BODY_BYTES / (1024 * 1024)),
                &self.tail(&bytes),
            )),
            200..=299 => Ok(bytes),
            401 | 403 => Err(ProviderError::TokenRejected {
                sent: self.config.token.is_some(),
            }),
            429 => Err(ProviderError::RateLimited { retry_after: None }),
            408 | 500..=599 => {
                if let Ok(mut held) = server.lock() {
                    *held = Some((status, self.tail(&bytes)));
                }
                Err(ProviderError::Unavailable(format!(
                    "the backend answered with status {status}"
                )))
            }
            300..=399 => Err(failed(
                &format!("it answered with a redirect (status {status}), which Velme doesn't follow"),
                &self.tail(&bytes),
            )),
            _ => Err(failed(&format!("it answered with status {status}"), &self.tail(&bytes))),
        }
    }

    /// Sends `call`, retrying a transport failure as every provider does (R-SYNTH-12), and reads its one JSON object
    /// with the cleaned tail of the body, which every failure that follows carries (R-SYNTH-28).
    async fn exchange(&self, call: &Call<'_>) -> Result<(Map<String, Value>, String), ProviderError> {
        let server = Mutex::new(None);
        let sent = with_transport_retries(self.sleeper.as_deref().unwrap_or(&StdSleeper), || {
            std::future::ready(self.once(call, &server))
        })
        .await;
        let bytes = match sent {
            Ok(bytes) => bytes,
            // A server error that outlived the retries is the backend failing, not the network (R-SYNTH-28).
            Err(ProviderError::Unavailable(why)) => {
                let held = server.lock().ok().and_then(|mut held| held.take());
                return Err(match held {
                    Some((status, tail)) => failed(&format!("it answered with status {status}"), &tail),
                    None => ProviderError::Unavailable(why),
                });
            }
            Err(error) => return Err(error),
        };
        let tail = self.tail(&bytes);
        let text = String::from_utf8(bytes).map_err(|_| failed("its reply wasn't text", &tail))?;
        let reserved = match call {
            Call::Describe => ReservedKeys::Reject,
            Call::Synthesize(_, policy) => *policy,
        };
        match from_json_str_within::<Value>(&text, MAX_JSON_DEPTH + ENVELOPE_DEPTH, reserved) {
            Ok(Value::Object(doc)) => Ok((doc, tail)),
            _ => Err(failed(
                "its reply wasn't one JSON object, or nested too deeply or repeated a key",
                &tail,
            )),
        }
    }
}

/// The body of `response` up to [`MAX_BODY_BYTES`], and whether there was more.
fn read_capped(response: &mut ureq::http::Response<ureq::Body>) -> Result<(Vec<u8>, bool), std::io::Error> {
    use std::io::Read;
    let mut reader = response.body_mut().as_reader();
    let mut kept = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            return Ok((kept, false));
        }
        kept.extend_from_slice(chunk.get(..n).unwrap_or_default());
        if kept.len() > MAX_BODY_BYTES {
            return Ok((kept, true));
        }
    }
}

#[async_trait]
impl SynthBackend for External {
    fn with_host_sleeper(&self, sleeper: Arc<dyn Sleeper>) -> Option<Box<dyn SynthBackend>> {
        Some(Box::new(
            self.clone().with_sleeper(self.sleeper.clone().unwrap_or(sleeper)),
        ))
    }

    /// Sends `describe` (R-SYNTH-26): the backend's name and version, each 1..=128 cleaned characters; the model of the
    /// identity is `<backend>@<backend_version>`, as Ollama's is `<model>@<digest>`.
    async fn identify(&self) -> Result<Identity, ProviderError> {
        let (doc, tail) = self.exchange(&Call::Describe).await?;
        // The token is taken out before the text is cleaned and kept, so a name that is the token is `***` (D-102).
        let text = |key: &str| {
            doc.get(key)
                .and_then(Value::as_str)
                .and_then(|text| clean_name(&self.redact(text), MAX_NAME_CHARS))
        };
        let (Some(backend), Some(version)) = (text("backend"), text("backend_version")) else {
            return Err(failed(
                "its `describe` reply wasn't a `backend` and a `backend_version` of 1 to 128 characters each, with no control or invisible characters",
                &tail,
            ));
        };
        // `reply_formats` lists the names the backend answers in; absent, it answers in `ir-json` only. A name Velme
        // doesn't know is ignored; a list that isn't a list of names is a backend that failed (R-SYNTH-26, D-156).
        let offered: Vec<ReplyFormat> = match doc.get("reply_formats") {
            None => vec![ReplyFormat::IrJson],
            Some(Value::Array(names)) => names
                .iter()
                .map(|name| name.as_str().ok_or(()))
                .collect::<Result<Vec<_>, ()>>()
                .map_err(|()| failed("its `describe` reply's `reply_formats` wasn't a list of names", &tail))?
                .into_iter()
                .filter_map(ReplyFormat::from_name)
                .collect(),
            Some(_) => {
                return Err(failed(
                    "its `describe` reply's `reply_formats` wasn't a list of names",
                    &tail,
                ));
            }
        };
        // `call_forms` says the backend takes a composite's `gates` and `for` lines (R-SYNTH-61, D-190); absent, it
        // doesn't. Like a malformed `reply_formats`, a value that isn't `true` or `false` is a backend that failed.
        let call_forms = match doc.get("call_forms") {
            None => false,
            Some(Value::Bool(offered)) => *offered,
            Some(_) => {
                return Err(failed(
                    "its `describe` reply's `call_forms` wasn't `true` or `false`",
                    &tail,
                ));
            }
        };
        // Read by `open`, which always follows this step; see the field.
        let effects = describe_effects(doc.get("effects"), &tail)?;
        let api_ir = describe_ir_versions(doc.get("ir_versions"), &tail)?;
        // Read by `open`, which always follows this step; see the field.
        self.api_ir.store(api_ir, Ordering::Relaxed);
        self.call_forms.store(call_forms, Ordering::Relaxed);
        self.effects.store(effects, Ordering::Relaxed);
        let asked = self.config.reply_format;
        // A format the backend doesn't list is never sent: the format would then depend on the backend (D-156).
        if asked != ReplyFormat::IrJson && !offered.contains(&asked) {
            return Err(ProviderError::FormatUnsupported {
                backend,
                offered: offered.iter().map(|format| format.name()).collect(),
                asked: asked.name(),
                explicit: self.config.reply_format_explicit || asked != ReplyFormat::default(),
            });
        }
        Ok(Identity {
            provider: PROVIDER.to_owned(),
            model: format!("{backend}@{version}"),
            input_version: external_input_version(asked, crate::notation::GRAMMAR_VERSION),
            backend: Some(backend),
        })
    }

    async fn identify_for_language(&self, version: velme_sema::LanguageVersion) -> Result<Identity, ProviderError> {
        let mut identity = self.identify().await?;
        identity.input_version = external_input_version(
            self.config.reply_format,
            crate::recipe::Recipe::for_language(version).grammar,
        );
        Ok(identity)
    }

    fn call_forms(&self) -> bool {
        self.call_forms.load(Ordering::Relaxed)
    }

    /// Whether this provider accepts goals with effects.
    fn effects(&self) -> bool {
        self.effects.load(Ordering::Relaxed)
    }

    fn reads_api_ir(&self) -> bool {
        self.api_ir.load(Ordering::Relaxed)
    }

    fn open(&self, identity: &Identity) -> Result<Box<dyn SynthProvider>, ProviderError> {
        Ok(Box::new(ExternalProvider {
            backend: self.clone(),
            identity: identity.clone(),
            call_forms: self.call_forms.load(Ordering::Relaxed),
            api_ir: self.api_ir.load(Ordering::Relaxed),
            effects: self.effects.load(Ordering::Relaxed),
        }))
    }
}

/// The provider an [`External`] opens.
struct ExternalProvider {
    backend: External,
    identity: Identity,
    /// Whether its `describe` said `"call_forms": true`.
    call_forms: bool,
    api_ir: bool,
    effects: bool,
}

#[async_trait]
impl SynthProvider for ExternalProvider {
    fn id(&self) -> &str {
        PROVIDER
    }

    fn model(&self) -> &str {
        &self.identity.model
    }

    fn input_version(&self) -> &str {
        &self.identity.input_version
    }

    fn backend(&self) -> &str {
        self.identity.backend.as_deref().unwrap_or(PROVIDER)
    }

    fn call_forms(&self) -> bool {
        self.call_forms
    }

    /// Whether this provider accepts goals with effects.
    fn effects(&self) -> bool {
        self.effects
    }

    fn reads_api_ir(&self) -> bool {
        self.api_ir
    }

    /// One `synthesize` request (R-SYNTH-26): one provider call; the transport tries inside it wait as every provider's do
    /// (R-SYNTH-12), and a reply the service gave is never asked for again by the transport (R-SYNTH-28).
    async fn complete(&self, request: &SynthRequest, _limits: &SynthLimits) -> Result<SynthReply, ProviderError> {
        if !request.can_send_to(self.reads_api_ir()) {
            return Err(failed(
                &format!(
                    "it doesn't read IR `{}`, which `velme/0.6` goals use",
                    request.ir_version
                ),
                "",
            ));
        }
        let started = Instant::now();
        let body = to_canonical_string(request)
            .map_err(|_| ProviderError::Internal("the request could not be written".to_owned()))?;
        let (doc, tail) = self
            .backend
            .exchange(&Call::Synthesize(&body, ReservedKeys::for_ir(&request.ir_version)))
            .await?;
        let reply = self.backend.read_reply(doc, &tail)?;
        Ok(SynthReply {
            reply_json: reply,
            usage: Usage::default(),
            latency: started.elapsed(),
            meta: ReplyMeta::default(),
        })
    }
}

impl External {
    /// The reply document of a `synthesize` request: exactly one of `body`, `question`, `pending` or `error` (R-SYNTH-28),
    /// as the reply text the retry loop reads (R-SYNTH-10). Whatever `body` holds is read by the reply format (an object,
    /// or a string in `notation`, R-SYNTH-36). Any other key is ignored (R-SYNTH-26). The token is taken out of message texts; a `body` that
    /// holds it is refused, never rewritten (D-102, D-103).
    fn read_reply(&self, mut doc: Map<String, Value>, tail: &str) -> Result<String, ProviderError> {
        let unknown = || {
            failed(
                "its reply wasn't exactly one of `body`, `question`, `pending` or `error`",
                tail,
            )
        };
        let kinds: Vec<&str> = ["body", "question", "pending", "error"]
            .into_iter()
            .filter(|kind| doc.contains_key(*kind))
            .collect();
        let (&[kind], Some(value)) = (kinds.as_slice(), kinds.first().and_then(|kind| doc.remove(*kind))) else {
            return Err(unknown());
        };
        let text = |value: Value| {
            value
                .as_str()
                .map(|text| self.redact(text))
                .ok_or_else(|| failed("a reply text wasn't a string", tail))
        };
        match (kind, value) {
            ("body", body) => {
                let mut reply = Map::new();
                reply.insert("body".to_owned(), body);
                let canonical = to_canonical_string(&Value::Object(reply)).map_err(|_| unknown())?;
                if self.holds_token(&canonical) {
                    return Err(failed("the reply contains your token", tail));
                }
                Ok(canonical)
            }
            ("question", question) => {
                let question = text(question)?;
                to_canonical_string(&serde_json::json!({ "question": question })).map_err(|_| unknown())
            }
            ("pending", pending) => Err(ProviderError::Pending(text(pending)?)),
            ("error", reason) => Err(failed(
                &format!("it reported an error: {}", clean_line(&text(reason)?)),
                tail,
            )),
            _ => Err(unknown()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ExternalToken, TokenMalformed};
    use crate::url::localhost_addrs;
    use crate::url::{ExternalUrl, UrlError};

    #[test]
    fn describe_effects_requires_a_boolean_including_null() {
        use serde_json::json;
        assert!(!super::describe_effects(None, "").expect("absent"));
        for flag in [true, false] {
            assert_eq!(super::describe_effects(Some(&json!(flag)), "").expect("boolean"), flag);
        }
        for flag in [json!(null), json!(1), json!("true"), json!([]), json!({})] {
            assert!(
                matches!(super::describe_effects(Some(&flag), "tail"), Err(crate::ProviderError::BackendFailed {reason,body}) if reason.contains("effects") && body == "tail")
            );
        }
    }

    /// Plain `http` only for this machine; every other host needs `https`; userinfo, other schemes, queries and junk are
    /// refused before any contact (R-SYNTH-29, D-101).
    #[test]
    fn a_url_is_https_or_plain_http_to_this_machine_only() {
        for good in [
            "http://localhost:8080",
            "http://LOCALHOST",
            "http://127.0.0.1:9/x/",
            "http://127.9.8.7",
            "http://[::1]:8080",
            "https://example.com",
            "HTTPS://svc.example.com:8443/base",
            "https://svc.example.com/a-b_c.d~e/%41/x:y@z/(a);b=c,d",
        ] {
            assert!(ExternalUrl::parse(good).is_ok(), "{good}");
        }
        for (bad, why) in [
            ("http://example.com", UrlError::Insecure),
            ("http://128.0.0.1", UrlError::Insecure),
            ("http://127.0.0.1.evil.example", UrlError::Insecure),
            ("http://localhost.evil.example", UrlError::Insecure),
            ("http://[::2]", UrlError::Insecure),
            ("http://0.0.0.0", UrlError::Insecure),
            ("ftp://localhost", UrlError::Scheme),
            ("file:///etc/passwd", UrlError::Scheme),
            ("https://user:pw@example.com", UrlError::Userinfo),
            ("http://user@localhost", UrlError::Userinfo),
            ("localhost:8080", UrlError::Unparsable),
            ("example.com", UrlError::Unparsable),
            ("https://", UrlError::Unparsable),
            ("https://exa mple.com", UrlError::Unparsable),
            ("https://example.com:99999", UrlError::Unparsable),
            ("https://example.com:", UrlError::Unparsable),
            ("https://example.com/x?y=1", UrlError::Unparsable),
            ("https://example.com/#x", UrlError::Unparsable),
            ("https://example.com/a\"b", UrlError::Unparsable),
            ("https://example.com/<x>", UrlError::Unparsable),
            ("https://example.com/{x}", UrlError::Unparsable),
            ("https://example.com/a\\b", UrlError::Unparsable),
            ("https://example.com/%zz", UrlError::Unparsable),
            ("https://example.com/%4", UrlError::Unparsable),
            ("https://[::1", UrlError::Unparsable),
            ("https://ex\u{e9}mple.com", UrlError::Unparsable),
            ("", UrlError::Unparsable),
        ] {
            assert_eq!(ExternalUrl::parse(bad), Err(why), "{bad}");
        }
        let url = ExternalUrl::parse(" https://svc.example.com:8443/base/ ").expect("a URL");
        assert_eq!(url.host(), "svc.example.com");
        assert_eq!(
            url.endpoint("/v2/describe"),
            "https://svc.example.com:8443/base/v2/describe"
        );
        assert_eq!(ExternalUrl::parse("http://[::1]:80").expect("a URL").host(), "[::1]");
    }

    /// A token is visible ASCII once trimmed; empty is none; anything else is an error, and it never prints (R-SEC-06).
    #[test]
    fn a_token_is_visible_ascii_and_never_printed() {
        assert_eq!(ExternalToken::parse(""), Ok(None));
        assert_eq!(ExternalToken::parse("  "), Ok(None));
        let token = ExternalToken::parse(" s3cret-token-0123456 ")
            .expect("a token")
            .expect("one");
        assert_eq!(token.0, "s3cret-token-0123456");
        assert!(!format!("{token:?} {token}").contains("s3cret-token-0123456"));
        for bad in [
            "a b-0123456789abcdef",
            "a\nb-0123456789abcdef",
            "a\u{1b}b-0123456789abcdef",
            "t\u{e9}-0123456789abcdef",
            "a\u{0}-0123456789abcdef",
            // Shorter than 16 characters.
            "s3cret",
            "0123456789abcde",
        ] {
            assert_eq!(ExternalToken::parse(bad), Err(TokenMalformed), "{bad:?}");
        }
    }

    /// `localhost` is 127.0.0.1 and `::1`, with the URL's port, and nothing DNS says (R-SYNTH-29, D-102).
    #[test]
    fn localhost_is_the_loopback_addresses() {
        let addrs = localhost_addrs(8080);
        assert_eq!(addrs.map(|a| a.to_string()), ["127.0.0.1:8080", "[::1]:8080"]);
        assert!(addrs.iter().all(|a| a.ip().is_loopback()));
    }
}
