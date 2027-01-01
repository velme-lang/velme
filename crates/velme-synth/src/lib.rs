//! Velme `synth` crate: see `compiler/20` §2 for its responsibility. Spellbook (`compiler/22`): the provider-neutral
//! interface, the synthesis request, the prompt, and the providers (`anthropic`, `ollama`, `external`, and `scripted` and
//! `replay`, which need no network) and the fixture recorder.
#![forbid(unsafe_code)]

#[cfg(feature = "provider-anthropic")]
mod anthropic;
pub mod anthropic_codec;
mod attempt;
mod domain;
pub mod draft;
#[cfg(feature = "provider-external")]
mod external;
pub mod fsio;
mod generate;
mod given;
#[cfg(any(
    feature = "provider-anthropic",
    feature = "provider-ollama",
    feature = "provider-external"
))]
mod http;
pub mod notation;
#[cfg(feature = "provider-ollama")]
mod ollama;
pub mod openai_codec;
mod options;
pub mod paste;
mod probe;
mod prompt;
mod provider;
mod recipe;
mod record;
mod replay;
mod request;
mod schema;
mod scripted;
mod synthesize;
mod transport;
#[cfg(any(feature = "provider-ollama", feature = "provider-external"))]
mod url;
mod verify;

#[cfg(feature = "provider-anthropic")]
pub use anthropic::{Anthropic, ApiKey, KeyError};
pub use anthropic_codec::AnthropicConfig;
pub use attempt::{Cause, FailedCheck, LogCause, Rejection};
#[cfg(feature = "provider-external")]
pub use external::{External, ExternalConfig, ExternalToken, TOKEN_VARIABLE, TokenMalformed, has_certificate};
pub use generate::{Stream, TestInput, TestInputs, draw_value, test_inputs, test_inputs_within, value_sets};
pub use given::{Given, verification_seed};
#[cfg(feature = "provider-ollama")]
pub use ollama::{
    DEFAULT_MAX_OUTPUT_TOKENS as OLLAMA_DEFAULT_MAX_OUTPUT_TOKENS, DEFAULT_URL as OLLAMA_URL, Ollama, OllamaConfig,
    normalize_model,
};
pub use options::{PromptOptions, ReplyFormat, RetryHistory, SchemaInPrompt, SynthOptions};
pub use probe::{
    PROBE_DRAWS, PROBE_MIN_VALID, Probe, ProbeDraw, domain_passes, probe, probe_domain, probe_domain_within,
    source_contradictions,
};
pub use prompt::{Prompt, Role, Turn, goal_input_version, prompt_version, render, render_with};
pub use provider::{
    Called, DEFAULT_MAX_OUTPUT_TOKENS, Identity, MalformedReason, ProviderError, ReplyMeta, RetryCause, RetryState,
    Seen, SynthBackend, SynthLimits, SynthProvider, SynthReply, Usage,
};
pub use record::Recorder;
pub use replay::{Exchange, FixtureUsage, IDENTITY_FILE, Replay, ReplayIdentity, fixture_path, read_replay_identity};
pub use request::{
    AttemptDiagnostic, AttemptFeedback, AttemptPlace, Budget, BuiltinSig, CheckItem, Example, ForEach, Gate, GateArm,
    GateForm, LocalBinding, Param, REQUEST_VERSION, RecordField, RecordType, Signature, SynthRequest, TaskKind,
    build_request, builtins, request_schema,
};
pub use schema::{reply_schema, schema_summary};
pub use scripted::{ScriptError, Scripted, Step};
pub use synthesize::{
    Built, CallRecord, Failure, MonotonicClock, Outcome, ReplyShape, Session, StopReason, SystemWallClock, Task,
    WallClock, offline, provider_diagnostic, reaches_no_further, stopped_diagnostic, synthesize,
    synthesize_with_prior_run_limit, unavailable,
};
pub use transport::{Sleeper, StdSleeper, with_generation_retries, with_transport_retries};
#[cfg(any(feature = "provider-ollama", feature = "provider-external"))]
pub use url::{ExternalUrl, UrlError};
pub use verify::{
    CheckMeter, ChildRunner, SendTrace, Verdict, VerificationEffects, Verified, goal_inputs, goal_inputs_watched,
    verify, verify_from,
};
