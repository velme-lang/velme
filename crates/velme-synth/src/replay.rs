//! The `replay` provider (`compiler/22` R-SYNTH-05, R-SYNTH-43, D-94): answers from fixtures recorded in
//! `<replay_dir>`, so integration tests and golden builds need no live provider. A fixture holds, per exchange, the
//! hash of the request sent, the reply or error variant, and usage: never the prompt or the plan.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use velme_ir::{Fingerprint, ReservedKeys, from_json_str};

use crate::fsio::{read_file, refuse_links};
use crate::options::{ReplyFormat, RetryHistory, SynthOptions};
use crate::provider::{
    Identity, ProviderError, ReplyMeta, SynthBackend, SynthLimits, SynthProvider, SynthReply, Usage,
};
use crate::request::SynthRequest;

/// The file in `replay_dir` that holds the recorded build's identity.
pub const IDENTITY_FILE: &str = "replay.json";

/// The most a fixture file may hold: a goal's whole conversation, each reply within the IR limit, with room to spare.
/// A longer file is no fixture and is not read past this (R-ART-10's bound, applied to R-SYNTH-43).
const MAX_FIXTURE_BYTES: u64 = 16 * 1024 * 1024;

/// Grammar of unmarked LLM notation recordings from 0.3.0-alpha.1 (frozen; never change).
const UNMARKED_NOTATION_GRAMMAR: &str = "2";

fn notation_grammar_matches(input_version: &str, current_grammar: &str) -> bool {
    input_version
        .rsplit_once("+reply_format=notation@")
        .map_or(UNMARKED_NOTATION_GRAMMAR, |(_, grammar)| grammar)
        == current_grammar
}

/// The hint that ends every replay failure (R-SYNTH-43).
const RE_RECORD: &str = "re-record the fixture with VELME_SYNTH_RECORD=1";

/// The `ProviderError` variants a fixture may hold: the ones that follow a reply reaching the provider's answer.
const RECORDED: [&str; 4] = ["refused", "malformed", "backend_failed", "pending"];

/// `replay.json`: the identity of the recorded build, which a replay reports so it computes the same keys and writes
/// the same manifests (R-SYNTH-43).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayIdentity {
    /// The provider id of the recorded build.
    pub provider: String,
    /// Its `model_version`.
    pub model_version: String,
    /// Its `input_version`.
    pub input_version: String,
    /// An external backend's name (R-ART-21), so a replayed build writes the same manifests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    /// `retry_history` when it wasn't the default `latest`: it changes the bytes of every retry request, which the
    /// fixtures are keyed on (R-SYNTH-43).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_history: Option<RetryHistory>,
    /// `reply_format` of the recorded build (R-SYNTH-43). Always written since 0.2.0-alpha.1 (D-169); absent in
    /// legacy fixtures recorded under the old default, where absent means `ir-json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_format: Option<ReplyFormat>,
    /// Whether the recorded `external` backend's `describe` said `"call_forms": true` (`compiler/22` R-SYNTH-61, D-190),
    /// so a replay refuses a goal with call forms as the recorded build did. Written for `external` recordings only;
    /// absent, it is `false` for `external` and `true` for any other provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_forms: Option<bool>,
    /// Whether the recorded provider accepts effects; older fixtures use the provider default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<bool>,
    /// The IR versions the recorded `external` backend read (D-411). Written only when `0.5` is among them; absent,
    /// an `external` recording read `0.4` only and any other provider reads both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "present_versions")]
    pub ir_versions: Option<Vec<String>>,
}

// Absence selects the legacy default. A present null is not a version list.
fn present_versions<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<Vec<String>>, D::Error> {
    Vec::<String>::deserialize(de).map(Some)
}

impl ReplayIdentity {
    /// Puts the settings that shaped the recorded requests and replies into `options`, over whatever they were: a
    /// replay must ask and read as the recording did, or its requests match no fixture (R-SYNTH-43).
    pub fn apply(&self, options: &mut SynthOptions) {
        options.retry_history = self.retry_history.unwrap_or_default();
        options.reply_format = self.reply_format.unwrap_or(ReplyFormat::IrJson);
    }

    /// Whether the recorded provider took call forms: as recorded, else only a provider other than `external`.
    pub fn call_forms(&self) -> bool {
        self.call_forms.unwrap_or(self.provider != "external")
    }

    /// Whether this provider accepts goals with effects.
    pub fn effects(&self) -> bool {
        self.effects.unwrap_or(self.provider != "external")
    }

    /// Whether the recorded provider read IR `0.5`.
    pub fn reads_api_ir(&self) -> bool {
        self.ir_versions
            .as_ref()
            .map_or(self.provider != "external", |versions| {
                versions.iter().any(|version| version == velme_ir::API_IR_VERSION)
            })
    }
}

/// The recorded build's identity, read from `<dir>/replay.json` like the artifact store reads its files: bounded, and
/// never through a link (`runtime/32` R-ART-10). `None` if there is no such file. Both the `replay` provider and the
/// CLI, which sets the settings a replay follows, read it here.
pub fn read_replay_identity(dir: &Path) -> Result<Option<ReplayIdentity>, ProviderError> {
    let path = dir.join(IDENTITY_FILE);
    let Some(text) = read_text(&path)? else {
        return Ok(None);
    };
    from_json_str(&text, ReservedKeys::Reject)
        .map(Some)
        .map_err(|_| ProviderError::Unavailable(format!("{IDENTITY_FILE} isn't a replay identity; {RE_RECORD}")))
}

/// Token counts as a fixture keeps them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureUsage {
    /// Tokens sent.
    pub input_tokens: u64,
    /// Tokens received.
    pub output_tokens: u64,
    /// Prompt-cache tokens read.
    pub cache_read_tokens: u64,
    /// Prompt-cache tokens written.
    pub cache_write_tokens: u64,
}

impl From<Usage> for FixtureUsage {
    fn from(usage: Usage) -> Self {
        FixtureUsage {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens.unwrap_or(0),
            cache_write_tokens: usage.cache_write_tokens.unwrap_or(0),
        }
    }
}

impl From<FixtureUsage> for Usage {
    fn from(usage: FixtureUsage) -> Self {
        Usage {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            // A fixture keeps no difference between not reported and 0.
            cache_read_tokens: Some(usage.cache_read_tokens).filter(|&n| n > 0),
            cache_write_tokens: Some(usage.cache_write_tokens).filter(|&n| n > 0),
        }
    }
}

/// One exchange of a goal's fixture (R-SYNTH-43): a reply, or an error variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    /// The BLAKE3 of the canonical JSON of the request sent (`b3:<hex>`).
    pub request: Fingerprint,
    /// The reply document, as received.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    /// The `ProviderError` variant: `refused`, `malformed`, `backend_failed` or `pending`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// For `pending`, its cleaned text (R-SYNTH-41).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Tokens used.
    pub usage: FixtureUsage,
}

/// The file of `key`'s fixture in `dir`: `b3-<hex>.json`, spelled as the artifact store spells its files (a `:` is not
/// a portable file name character).
pub fn fixture_path(dir: &Path, key: Fingerprint) -> PathBuf {
    dir.join(fixture_name(key))
}

/// The file name of `key`'s fixture.
pub(crate) fn fixture_name(key: Fingerprint) -> String {
    format!("b3-{}.json", key.hex())
}

/// A replay file that can't be read or written: `VL0901`.
pub(crate) fn file_error(path: &Path, error: &std::io::Error) -> ProviderError {
    ProviderError::File {
        path: path.display().to_string(),
        reason: error.to_string(),
    }
}

/// The text of the replay file `path`, or `None` if there is no such file. Read like the artifact store reads: bounded,
/// and never through a link or from anything but a regular file (R-ART-10).
fn read_text(path: &Path) -> Result<Option<String>, ProviderError> {
    let Some(dir) = path.parent() else {
        return Ok(None);
    };
    let read = refuse_links(&[dir]).and_then(|()| read_file(path, MAX_FIXTURE_BYTES));
    match read {
        Ok(Some(bytes)) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|e| file_error(path, &std::io::Error::other(e))),
        Ok(None) => Err(file_error(
            path,
            &std::io::Error::other(format!(
                "it is longer than the {MAX_FIXTURE_BYTES} bytes a fixture may be"
            )),
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(file_error(path, &e)),
    }
}

/// The replay backend over the fixtures in one directory.
#[derive(Debug, Clone)]
pub struct Replay {
    dir: PathBuf,
    /// [`ReplayIdentity::call_forms`] of the last `identify`, for the providers it then opens. `open` always follows
    /// `identify`; before it, the flag is `false`, which only refuses goals with call forms.
    call_forms: Arc<AtomicBool>,
    effects: Arc<AtomicBool>,
    /// [`ReplayIdentity::reads_api_ir`] of the last `identify`, likewise.
    api_ir: Arc<AtomicBool>,
}

impl Replay {
    /// Replays the fixtures in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Replay {
            dir: dir.into(),
            call_forms: Arc::default(),
            effects: Arc::default(),
            api_ir: Arc::default(),
        }
    }

    fn identify_with_grammar(&self, current_grammar: &str) -> Result<Identity, ProviderError> {
        let identity = read_replay_identity(&self.dir)?.ok_or_else(|| {
            ProviderError::Unavailable(format!(
                "there is no {IDENTITY_FILE} in the replay directory; {RE_RECORD}"
            ))
        })?;
        // Keep recorded prompt recipes, but never lower notation under a different grammar (D-208).
        let format = identity.reply_format.unwrap_or(ReplyFormat::IrJson);
        let incompatible = if identity.provider == "external" {
            identity.input_version != crate::request::external_input_version(format, current_grammar)
        } else if format == ReplyFormat::Notation {
            !notation_grammar_matches(&identity.input_version, current_grammar)
        } else {
            false
        };
        if incompatible {
            return Err(ProviderError::Unavailable(format!(
                "the recorded `input_version` in {IDENTITY_FILE} isn't the current one for its reply format; {RE_RECORD}"
            )));
        }
        self.call_forms.store(identity.call_forms(), Ordering::Relaxed);
        self.effects.store(identity.effects(), Ordering::Relaxed);
        self.api_ir.store(identity.reads_api_ir(), Ordering::Relaxed);
        Ok(Identity {
            provider: identity.provider,
            model: identity.model_version,
            input_version: identity.input_version,
            backend: identity.backend,
        })
    }
}

#[async_trait]
impl SynthBackend for Replay {
    fn effects(&self) -> bool {
        self.effects.load(Ordering::Relaxed)
    }

    fn reads_api_ir(&self) -> bool {
        self.api_ir.load(Ordering::Relaxed)
    }

    /// Reads `replay.json` (R-SYNTH-25). Contacts nothing else.
    async fn identify(&self) -> Result<Identity, ProviderError> {
        self.identify_with_grammar(crate::notation::GRAMMAR_VERSION)
    }

    async fn identify_for_language(&self, version: velme_sema::LanguageVersion) -> Result<Identity, ProviderError> {
        self.identify_with_grammar(crate::recipe::Recipe::for_language(version).grammar)
    }

    fn open(&self, identity: &Identity) -> Result<Box<dyn SynthProvider>, ProviderError> {
        Ok(Box::new(ReplayProvider {
            dir: self.dir.clone(),
            identity: identity.clone(),
            used: Arc::default(),
            call_forms: self.call_forms.load(Ordering::Relaxed),
            effects: self.effects.load(Ordering::Relaxed),
            api_ir: self.api_ir.load(Ordering::Relaxed),
        }))
    }
}

/// The provider a [`Replay`] opens: plays each goal's exchanges back in order.
#[derive(Debug)]
struct ReplayProvider {
    dir: PathBuf,
    identity: Identity,
    /// Exchanges already played, by goal.
    used: Arc<Mutex<BTreeMap<Fingerprint, usize>>>,
    /// Whether the recorded provider took call forms.
    call_forms: bool,
    effects: bool,
    api_ir: bool,
}

#[async_trait]
impl SynthProvider for ReplayProvider {
    fn id(&self) -> &str {
        &self.identity.provider
    }

    fn model(&self) -> &str {
        &self.identity.model
    }

    fn input_version(&self) -> &str {
        &self.identity.input_version
    }

    fn backend(&self) -> &str {
        self.identity.backend.as_deref().unwrap_or(&self.identity.provider)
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

    async fn complete(&self, request: &SynthRequest, limits: &SynthLimits) -> Result<SynthReply, ProviderError> {
        let key = limits.synthesis_key;
        let attempt = {
            let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
            let count = used.entry(key).or_insert(0);
            *count += 1;
            *count
        };
        let fail = |why: &str| {
            ProviderError::Unavailable(format!("replay fixture {key}, attempt {attempt}: {why}; {RE_RECORD}"))
        };
        let path = fixture_path(&self.dir, key);
        let text = read_text(&path)?.ok_or_else(|| fail("there is no fixture"))?;
        let exchanges: Vec<Exchange> =
            from_json_str(&text, ReservedKeys::Reject).map_err(|_| fail("the fixture isn't a list of exchanges"))?;
        let exchange = exchanges
            .get(attempt - 1)
            .ok_or_else(|| fail("the build asked for more attempts than were recorded"))?;
        let sent = request
            .hash()
            .map_err(|_| ProviderError::Internal("the request has no hash".to_owned()))?;
        if sent != exchange.request {
            return Err(fail("the request differs from the one recorded"));
        }
        if exchange.text.is_some() && exchange.error.as_deref() != Some("pending") {
            return Err(fail("an exchange has `text` without a `pending` error"));
        }
        match (&exchange.reply, &exchange.error) {
            (Some(reply), None) => Ok(SynthReply {
                reply_json: reply.clone(),
                usage: exchange.usage.into(),
                latency: Duration::ZERO,
                meta: ReplyMeta::default(),
            }),
            (None, Some(name)) if RECORDED.contains(&name.as_str()) => {
                match ProviderError::from_variant(name, exchange.text.as_deref()) {
                    Some(error) => Err(error),
                    None => Err(fail("an exchange names an unknown error")),
                }
            }
            (None, Some(_)) => Err(fail("an exchange names an error a recorder doesn't write")),
            _ => Err(fail("an exchange has both a reply and an error, or neither")),
        }
    }
}

#[cfg(test)]
mod grammar_tests {
    #![allow(clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn review_f2_present_versions_must_be_a_list_of_strings() {
        for versions in ["null", "1", "[1]", r#"["0.5",null]"#] {
            let text = format!(
                r#"{{"provider":"external","model_version":"v","input_version":"x","ir_versions":{versions}}}"#
            );
            assert!(serde_json::from_str::<ReplayIdentity>(&text).is_err(), "{versions}");
        }
    }

    #[test]
    fn ac_synth_90_replay_grammar_and_recorded_request_compatibility() {
        let dir = tempfile::tempdir().expect("replay directory");
        let backend = Replay::new(dir.path());
        let mut recorded = ReplayIdentity {
            provider: "anthropic".to_owned(),
            model_version: "recorded-model".to_owned(),
            input_version: "old-recipe".to_owned(),
            backend: None,
            retry_history: None,
            reply_format: Some(ReplyFormat::Notation),
            call_forms: None,
            effects: None,
            ir_versions: None,
        };
        let store = |identity: &ReplayIdentity| {
            std::fs::write(
                dir.path().join(IDENTITY_FILE),
                serde_json::to_vec(identity).expect("identity JSON"),
            )
            .expect("write identity");
        };
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        for provider in ["anthropic", "ollama", "external"] {
            recorded.provider = provider.to_owned();
            for grammar in ["7", "8"] {
                recorded.input_version = if provider == "external" {
                    crate::request::external_input_version(ReplyFormat::Notation, grammar)
                } else {
                    format!("recipe+reply_format=notation@{grammar}")
                };
                store(&recorded);
                for (language, expected) in [
                    (velme_sema::LanguageVersion::V05, "7"),
                    (velme_sema::LanguageVersion::V06, "8"),
                ] {
                    assert_eq!(
                        runtime.block_on(backend.identify_for_language(language)).is_ok(),
                        grammar == expected
                    );
                }
            }
        }
        for provider in ["anthropic", "ollama", "future-llm"] {
            recorded.provider = provider.to_owned();
            for (version, current, compatible) in [
                ("old-recipe", "2", true),
                ("old-recipe", "3", false),
                ("old+reply_format=notation@2", "2", true),
                ("old+reply_format=notation@2", "3", false),
                ("new+reply_format=notation@3", "3", true),
            ] {
                recorded.input_version = version.to_owned();
                recorded.reply_format = Some(ReplyFormat::Notation);
                store(&recorded);
                match backend.identify_with_grammar(current) {
                    Ok(identity) => {
                        assert!(compatible, "accepted incompatible grammar");
                        assert_eq!(identity.input_version, version);
                        assert_eq!(backend.open(&identity).expect("provider").input_version(), version);
                    }
                    Err(error) => {
                        assert!(!compatible, "{error:?}");
                        assert!(matches!(error, ProviderError::Unavailable(ref text) if text.ends_with(RE_RECORD)));
                    }
                }
            }
            recorded.reply_format = None;
            recorded.input_version = "legacy-ir-json".to_owned();
            store(&recorded);
            assert_eq!(
                backend.identify_with_grammar("3").expect("legacy IR").input_version,
                "legacy-ir-json"
            );
        }
        let source = "language: velme/0.3\n\ngoal Rank(score: Number) -> Number:\n    plan: \"Return the score.\"\n";
        let program = velme_test_support::program(source);
        let mut request =
            crate::build_request(&program, velme_test_support::goal_id(&program, "Rank"), source).expect("request");
        let mut rejected = crate::Rejection::not_a_reply(
            "{}",
            crate::attempt::NotAReply::NoBody,
            crate::LogCause::Reply("no-body"),
        );
        rejected.diagnostics.push(crate::AttemptDiagnostic {
            code: "VL0401".to_owned(),
            message: "old feedback".to_owned(),
            path: None,
            detail: Some("old hint".to_owned()),
            at: None,
            quote: Vec::new(),
        });
        request.attempts.push(rejected.feedback());
        let key = Fingerprint::of_bytes(b"changed-retry-feedback");
        let exchange = Exchange {
            request: request.hash().expect("hash"),
            reply: Some("recorded reply".to_owned()),
            error: None,
            text: None,
            usage: FixtureUsage::default(),
        };
        std::fs::write(
            fixture_path(dir.path(), key),
            serde_json::to_vec(&[exchange]).expect("fixture JSON"),
        )
        .expect("write fixture");
        let identity = backend.identify_with_grammar("3").expect("recorded identity");
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        let limits = SynthLimits::new(key);
        let provider = backend.open(&identity).expect("provider");
        assert_eq!(
            runtime
                .block_on(provider.complete(&request, &limits))
                .expect("unchanged retry")
                .reply_json,
            "recorded reply"
        );
        for edit_hint in [false, true] {
            let mut edited = request.clone();
            let diagnostic = edited
                .attempts
                .first_mut()
                .expect("retry")
                .diagnostics
                .first_mut()
                .expect("diagnostic");
            if edit_hint {
                diagnostic.detail = Some("new hint".to_owned());
            } else {
                diagnostic.message = "new feedback".to_owned();
            }
            let provider = backend.open(&identity).expect("provider");
            let error = runtime
                .block_on(provider.complete(&edited, &limits))
                .expect_err("changed retry");
            assert!(
                matches!(error, ProviderError::Unavailable(ref text) if text.contains("request differs") && text.ends_with(RE_RECORD))
            );
        }
    }
}
