//! Build Worker end of the dedicated page port (R-SEC-22). The execution Adapter owns no port.
//! Poll the provider future, dispatch queued attempts, and tick at the returned deadlines.
//! Invalidate before aborting Fetch. Only a successful final scope check permits publication.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use velme_runtime_core::clock::Clock;
use velme_sema::LanguageVersion;
use velme_synth::{
    AnthropicConfig, Called, Identity, ProviderError, Sleeper, SynthLimits, SynthOptions, SynthProvider, SynthReply,
    SynthRequest, anthropic_codec, openai_codec, with_generation_retries,
};

use crate::HostTag;

#[cfg(any(target_arch = "wasm32", test))]
mod goals;
pub mod paste;
#[cfg(any(target_arch = "wasm32", test))]
mod scope;
#[cfg(target_arch = "wasm32")]
mod synthesis;
mod wire;

type Headers = &'static [(&'static str, &'static str)];

const ANTHROPIC_HEADERS: Headers = &[
    ("anthropic-version", anthropic_codec::API_VERSION),
    ("anthropic-dangerous-direct-browser-access", "true"),
    ("content-type", "application/json"),
];
const SUMMARY_LIMIT: usize = 32;

#[cfg(any(target_arch = "wasm32", test))]
/// Separate a parsed multi-file lock into entries for `file` (validated by `MemoryStore`)
/// and untouched entries for sibling files in the same directory (R-ART-15, P7p2a review finding 2).
pub(crate) fn split_lock_for_file(
    lock: velme_runtime_core::lock::Lock,
    file: &str,
) -> (velme_runtime_core::lock::Lock, Vec<velme_runtime_core::lock::Entry>) {
    let mut scoped = velme_runtime_core::lock::Lock::new(lock.language);
    let mut other_files = Vec::new();
    for entry in lock.entries.entries() {
        if entry.file == file {
            scoped.entries.insert(entry.clone());
        } else {
            other_files.push(entry.clone());
        }
    }
    (scoped, other_files)
}

#[cfg(any(target_arch = "wasm32", test))]
/// Merge untouched sibling-file lock entries back into the published lock for `file` (P7p2a review finding 2).
pub(crate) fn merge_preserved_lock(
    mut lock: velme_runtime_core::lock::Lock,
    other_files: &[velme_runtime_core::lock::Entry],
) -> velme_runtime_core::lock::Lock {
    for entry in other_files {
        lock.entries.insert(entry.clone());
    }
    lock
}

/// Manifest ids, independent of release evidence. The page must hide unverified tuples.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tuple {
    /// Default when enabled.
    #[default]
    #[serde(rename = "anthropic-messages-haiku-5-5")]
    Haiku,
    /// Explicit selection.
    #[serde(rename = "anthropic-messages-sonnet-5-5")]
    Sonnet,
    /// Explicit selection.
    #[serde(rename = "openai-responses-gpt-6.3-astra")]
    Astra,
    /// Explicit selection.
    #[serde(rename = "openai-responses-gpt-6.1-sol")]
    Sol,
}

/// Attachment instructions for the page's own manifest. Never taken from a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credential {
    /// x-api-key
    ApiKey,
    /// Authorization with the Bearer scheme.
    Bearer,
}

/// Portable envelope selected independently of the provider registry id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Codec {
    /// Anthropic Messages.
    Messages,
    /// OpenAI Responses.
    Responses,
}

impl Codec {
    fn encode(
        self,
        model: &str,
        options: &SynthOptions,
        request: &SynthRequest,
        limits: &SynthLimits,
    ) -> Result<String, ProviderError> {
        match self {
            Self::Responses => openai_codec::request_body(model, options, request),
            Self::Messages => {
                let mut config = AnthropicConfig::new(model);
                config.options = options.clone();
                config.request_body(request, limits)
            }
        }
    }

    fn status_error(self, status: u16, retry_after: Option<Duration>) -> Option<ProviderError> {
        match self {
            Self::Responses => openai_codec::status_error(status, retry_after),
            Self::Messages => anthropic_codec::status_error(status, retry_after),
        }
    }

    fn decode(self, bytes: &[u8], elapsed: Duration, reserved: velme_ir::ReservedKeys) -> Called {
        let Ok(text) = std::str::from_utf8(bytes) else {
            return failed(ProviderError::Malformed(Some(
                velme_synth::MalformedReason::ResponseNotJson,
            )));
        };
        match self {
            Self::Messages => anthropic_codec::decode(text, elapsed, reserved),
            Self::Responses => openai_codec::decode(text, elapsed, reserved),
        }
    }
}

/// Exact destination and wire format of one admitted model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Target {
    /// Native registry id.
    pub provider: &'static str,
    /// Sole POST destination.
    pub url: &'static str,
    /// Exact model id.
    pub model: &'static str,
    /// Wire format selected by the manifest.
    pub codec: Codec,
    /// Exact ordered non-secret headers.
    pub headers: Headers,
    /// Only the trusted page resolves this policy for credential attachment.
    #[serde(skip)]
    pub credential: Credential,
}

impl Target {
    /// Synthesis provenance for already clamped options. This grants no dispatch authority.
    pub fn identity(self, options: &SynthOptions, version: LanguageVersion) -> Identity {
        match self.codec {
            Codec::Responses => openai_codec::identity(self.model, options, version),
            Codec::Messages => Identity {
                provider: self.provider.to_owned(),
                model: self.model.to_owned(),
                input_version: anthropic_codec::input_version(options, version),
                backend: None,
            },
        }
    }
}

impl Tuple {
    /// Resolve this tuple without consulting user configuration.
    pub const fn target(self) -> Target {
        const fn anthropic(model: &'static str) -> Target {
            Target {
                provider: "anthropic",
                url: "https://api.anthropic.com/v1/messages",
                model,
                codec: Codec::Messages,
                headers: ANTHROPIC_HEADERS,
                credential: Credential::ApiKey,
            }
        }
        const fn openai(model: &'static str) -> Target {
            Target {
                provider: openai_codec::PROVIDER,
                url: "https://api.openai.com/v1/responses",
                model,
                codec: Codec::Responses,
                headers: &[("content-type", "application/json")],
                credential: Credential::Bearer,
            }
        }
        match self {
            Self::Astra => openai("gpt-6.3-astra"),
            Self::Sol => openai("gpt-6.1-sol"),
            Self::Haiku => anthropic("claude-haiku-5-5"),
            Self::Sonnet => anthropic("claude-sonnet-5-5"),
        }
    }
}

/// Hard browser ceilings, also used for stricter user limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Underlying HTTP attempts including retries.
    pub attempts: u8,
    /// Total time from approval, including waits.
    pub build: Duration,
    /// Maximum time for one HTTP exchange.
    pub attempt: Duration,
    /// Maximum encoded body length.
    pub request_bytes: usize,
    /// Maximum decompressed response length.
    pub reply_bytes: usize,
    /// Upper bound on the recipe's output budget.
    pub output_tokens: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            attempts: 6,
            build: Duration::from_secs(90),
            attempt: Duration::from_secs(20),
            request_bytes: 256 * 1024,
            reply_bytes: 1024 * 1024,
            output_tokens: 4096,
        }
    }
}

/// The page supplies the current scope again immediately before each POST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// Selected manifest entry.
    pub tuple: Tuple,
    /// Source revision.
    pub revision: u64,
    /// Page key generation, advanced on replacement or Forget.
    pub key_generation: u64,
    /// Configured recipe and call budget.
    pub options: SynthOptions,
    /// User limits.
    pub ceiling: Limits,
}

impl Scope {
    /// Intersect configured, user and browser budgets.
    pub fn limits(&self) -> Limits {
        let max = Limits::default();
        let user = self.ceiling;
        Limits {
            attempts: max.attempts.min(user.attempts),
            build: wire::floor_ms(max.build.min(user.build)),
            attempt: wire::floor_ms(
                max.attempt
                    .min(user.attempt)
                    .min(Duration::from_secs(self.options.timeout_secs.unwrap_or(u64::MAX))),
            ),
            request_bytes: max.request_bytes.min(user.request_bytes),
            reply_bytes: max.reply_bytes.min(user.reply_bytes),
            output_tokens: max
                .output_tokens
                .min(user.output_tokens)
                .min(self.options.max_output_tokens.unwrap_or(u32::MAX)),
        }
    }
}

/// Unique per authorization, even on the same revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildId {
    /// Page-assigned Worker instance.
    pub worker: u64,
    /// Worker-local disclosure sequence.
    pub serial: u64,
}

/// Display all fields before accepting the Build gesture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disclosure {
    /// Authorization ticket.
    pub build: BuildId,
    /// Frozen configuration and authority.
    pub scope: Scope,
    /// Pinned destination, model and codec.
    pub target: Target,
    /// Categories sent in the prompt.
    pub data: &'static str,
    /// Potential provider cost.
    pub charge_notice: &'static str,
    /// Effective ceilings shown for approval.
    pub limits: Limits,
}

/// Single-use ticket for a pending provider call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptId {
    /// Authorization ticket.
    pub build: BuildId,
    /// Source revision.
    pub revision: u64,
    /// One-based complete() call number.
    pub stage: u32,
    /// One-based HTTP sequence for the whole build.
    pub attempt: u8,
}

/// No credential field. The page attaches its credential only after validating the envelope.
#[derive(Clone, PartialEq, Eq)]
pub struct Outbound {
    /// Ticket to return with the screened reply.
    pub id: AttemptId,
    /// Selected manifest entry.
    pub tuple: Tuple,
    /// Pinned destination, model and codec.
    pub target: Target,
    /// Required HTTP verb.
    pub method: &'static str,
    /// Complete set before credential attachment.
    pub headers: Headers,
    /// Canonical JSON, shared only with the pending comparison.
    pub body: Arc<[u8]>,
    /// Remaining allowance at dispatch.
    pub timeout: Duration,
}

/// The trusted controller screens raw bytes and every decoded string before handoff. Errors
/// carry only status and Retry-After, never a response body or a transport exception.
pub enum Screened {
    /// Bounded, echo-free response bytes.
    Success(Vec<u8>),
    /// Failed status without a body.
    Http {
        /// HTTP error status.
        status: u16,
        /// Parsed Retry-After delay.
        retry_after: Option<Duration>,
    },
    /// The page stopped the decompressed stream at the approved ceiling.
    ReplyTooLarge,
    /// Network failure without exception text.
    Unavailable,
    /// Generation timed out.
    Timeout,
    /// Page found the credential before handoff.
    CredentialEcho,
    /// Controller rejected an invalid envelope.
    Malformed,
}

/// Closed outcomes for volatile summaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    /// Successful response.
    Ok,
    /// Failed provider call.
    ProviderError,
    /// Terminal host refusal or cancellation.
    Aborted(HostTag),
}

impl Code {
    /// Safe wire label for volatile summaries (R-SYNTH-23).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::ProviderError => "provider_error",
            Self::Aborted(tag) => tag.as_str(),
        }
    }
}

/// One completed or aborted call (R-SYNTH-23).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    /// Safe outcome.
    pub code: Code,
    /// HTTP attempts made for this call.
    pub attempts: u8,
    /// Elapsed time including backoff.
    pub elapsed: Duration,
}

/// Single terminal host event for an invalidated build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Terminal {
    /// Authorization ticket.
    pub build: BuildId,
    /// Pending Fetch to abort after revocation.
    pub abort: Option<AttemptId>,
    /// Safe host diagnostic.
    pub tag: HostTag,
}

enum Phase {
    Encoding,
    Queued(Arc<[u8]>),
    Sent(Outbound, Duration),
    Received(Result<Vec<u8>, ProviderError>),
    Sleeping(Duration),
}

struct Call {
    start: Duration,
    timeout: Duration,
    attempts: u8,
    phase: Phase,
    waker: Option<Waker>,
}

struct Build {
    disclosure: Disclosure,
    deadline: Duration,
    attempts: u8,
    stage: u32,
    call: Option<Call>,
    publishable: bool,
}

#[derive(Default)]
struct State {
    build: Option<Build>,
    terminal: Option<Terminal>,
    summaries: VecDeque<Summary>,
}

impl State {
    fn summarize(&mut self, attempts: u8, code: Code, elapsed: Duration) {
        if self.summaries.len() == SUMMARY_LIMIT {
            self.summaries.pop_front();
        }
        self.summaries.push_back(Summary {
            code,
            attempts,
            elapsed,
        });
    }

    fn stop(&mut self, now: Duration, tag: HostTag) -> Option<Waker> {
        let build = self.build.take()?;
        let abort = match build.call.as_ref().map(|call| &call.phase) {
            Some(Phase::Sent(message, _)) => Some(message.id),
            _ => None,
        };
        self.terminal = Some(Terminal {
            build: build.disclosure.build,
            abort,
            tag,
        });
        let mut call = build.call?;
        let waker = call.waker.take();
        self.summarize(call.attempts, Code::Aborted(tag), now.saturating_sub(call.start));
        waker
    }
}

struct Shared {
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn tick(&self) {
        let now = self.clock.now();
        let mut state = self.lock();
        let Some(build) = &mut state.build else { return };
        let wake = if now >= build.deadline {
            state.stop(now, HostTag::WatchdogStop)
        } else if let Some(call) = &mut build.call {
            match call.phase {
                Phase::Sent(_, end) if now >= end => state.stop(now, HostTag::WatchdogStop),
                Phase::Sleeping(end) if now >= end => call.waker.take(),
                _ => None,
            }
        } else {
            None
        };
        drop(state);
        if let Some(waker) = wake {
            waker.wake();
        }
    }
}

/// One per build Worker. The controller allocates a fresh worker id on replacement.
pub struct ProviderExchange {
    worker: u64,
    serial: u64,
    disclosed: Option<Disclosure>,
    shared: Arc<Shared>,
}

impl ProviderExchange {
    pub(crate) fn new(worker: u64, clock: Arc<dyn Clock>) -> Self {
        Self {
            worker,
            serial: 0,
            disclosed: None,
            shared: Arc::new(Shared {
                clock,
                state: Mutex::default(),
            }),
        }
    }

    /// Monotonically advance the next disclosure serial without ever rewinding or reusing one.
    pub fn advance_serial_to(&mut self, serial: u64) -> Result<(), HostTag> {
        if serial <= self.serial {
            return Err(HostTag::MalformedProtocol);
        }
        self.serial = serial - 1;
        Ok(())
    }

    /// Whether neither a disclosure nor an active build is live on this port.
    pub fn is_idle(&self) -> bool {
        self.disclosed.is_none() && self.shared.lock().build.is_none()
    }

    /// Clear a completed unpublishable build after ordinary synthesis/verification failure.
    pub fn discard_unpublishable(&mut self, id: BuildId) {
        let mut state = self.shared.lock();
        if state
            .build
            .as_ref()
            .is_some_and(|build| build.disclosure.build == id && build.call.is_none())
        {
            state.build = None;
        }
    }

    /// Issue a fresh, single-use disclosure for the page to show.
    pub fn disclose(&mut self, scope: Scope) -> Result<Disclosure, HostTag> {
        let state = self.shared.lock();
        if state.build.is_some() || state.terminal.is_some() {
            return Err(HostTag::MalformedProtocol);
        }
        self.serial = self.serial.checked_add(1).ok_or(HostTag::BrowserResourceLimit)?;
        let disclosure = Disclosure {
            build: BuildId {
                worker: self.worker,
                serial: self.serial,
            },
            target: scope.tuple.target(),
            limits: scope.limits(),
            data: "plan, types, checks and examples",
            charge_notice: "The provider may charge you for this build.",
            scope,
        };
        self.disclosed = Some(disclosure.clone());
        Ok(disclosure)
    }

    /// Consume the exact disclosure at the Build gesture. Clamp configured output tokens to 4,096
    /// for local recipe identity while applying any stricter user ceiling to the outgoing request.
    pub fn authorize(&mut self, disclosure: Disclosure, version: LanguageVersion) -> Result<BrowserProvider, HostTag> {
        if self
            .disclosed
            .as_ref()
            .is_some_and(|pending| pending.build != disclosure.build)
        {
            return Err(HostTag::StaleHandle);
        }
        if self.disclosed.take().as_ref() != Some(&disclosure) {
            return Err(HostTag::MalformedProtocol);
        }
        let target = disclosure.scope.tuple.target();
        let mut identity_options = disclosure.scope.options.clone();
        identity_options.max_output_tokens = Some(
            identity_options
                .max_output_tokens
                .unwrap_or(u32::MAX)
                .min(Limits::default().output_tokens),
        );
        let mut options = disclosure.scope.options.clone();
        options.max_output_tokens = Some(disclosure.limits.output_tokens);
        let id = disclosure.build;
        let deadline = self.shared.clock.now().saturating_add(disclosure.limits.build);
        self.shared.lock().build = Some(Build {
            disclosure,
            deadline,
            attempts: 0,
            stage: 0,
            call: None,
            publishable: true,
        });
        Ok(BrowserProvider {
            id,
            identity: target.identity(&identity_options, version),
            target,
            options,
            shared: self.shared.clone(),
        })
    }

    /// Edits, cancellation, key replacement, Forget and disposal revoke even an undispatched grant.
    pub fn invalidate(&mut self) {
        self.disclosed = None;
        self.stop(HostTag::Cancelled);
    }

    fn stop(&self, tag: HostTag) {
        let wake = self.shared.lock().stop(self.shared.clock.now(), tag);
        if let Some(waker) = wake {
            waker.wake();
        }
    }

    /// Consume the terminal host event once.
    pub fn take_terminal(&mut self) -> Option<Terminal> {
        self.shared.tick();
        self.shared.lock().terminal.take()
    }

    /// Oldest to newest, retained only for this Worker.
    pub fn summaries(&self) -> Vec<Summary> {
        self.shared.lock().summaries.iter().copied().collect()
    }

    /// Host timer port. Tick even when Fetch never replies or the provider is in backoff.
    pub fn tick(&self) -> Option<Duration> {
        self.shared.tick();
        let state = self.shared.lock();
        let build = state.build.as_ref()?;
        Some(match build.call.as_ref().map(|call| &call.phase) {
            Some(Phase::Sent(_, end) | Phase::Sleeping(end)) => (*end).min(build.deadline),
            _ => build.deadline,
        })
    }

    /// Recheck authority and emit at most one pending attempt.
    pub fn dispatch(&mut self, current: &Scope) -> Option<Outbound> {
        self.shared.tick();
        let mut state = self.shared.lock();
        let build = state.build.as_mut()?;
        if &build.disclosure.scope != current {
            drop(state);
            self.invalidate();
            return None;
        }
        let call = build.call.as_mut()?;
        let Phase::Queued(body) = &call.phase else { return None };
        let limits = build.disclosure.limits;
        let now = self.shared.clock.now();
        let timeout = wire::floor_ms(call.timeout.min(build.deadline.saturating_sub(now)));
        if build.attempts >= limits.attempts
            || body.len() > limits.request_bytes
            || timeout.is_zero()
            || limits.output_tokens == 0
        {
            drop(state);
            self.stop(HostTag::BrowserResourceLimit);
            return None;
        }
        build.attempts += 1;
        call.attempts += 1;
        let message = Outbound {
            id: AttemptId {
                build: build.disclosure.build,
                revision: current.revision,
                stage: build.stage,
                attempt: build.attempts,
            },
            tuple: current.tuple,
            target: build.disclosure.target,
            method: "POST",
            headers: build.disclosure.target.headers,
            body: body.clone(),
            timeout,
        };
        call.phase = Phase::Sent(message.clone(), now.saturating_add(timeout));
        Some(message)
    }

    /// Compare the entire envelope, including model and token cap inside the canonical body.
    pub fn admitted(&self, message: &Outbound) -> bool {
        self.shared.tick();
        let state = self.shared.lock();
        matches!(state.build.as_ref().and_then(|b| b.call.as_ref()).map(|c| &c.phase),
            Some(Phase::Sent(expected, _)) if expected == message)
    }

    /// Ignore old tickets before inspecting their payload. A corrupt current ticket fails closed.
    pub fn receive(&mut self, id: AttemptId, reply: Screened) {
        self.shared.tick();
        let mut state = self.shared.lock();
        let Some(build) = &mut state.build else { return };
        let Some(call) = &mut build.call else { return };
        let Phase::Sent(sent, _) = &call.phase else { return };
        if sent.id != id {
            return;
        }
        let result = match reply {
            Screened::ReplyTooLarge => Err(HostTag::BrowserResourceLimit),
            Screened::Success(bytes) if bytes.len() > build.disclosure.limits.reply_bytes => {
                Err(HostTag::BrowserResourceLimit)
            }
            Screened::Success(bytes) => Ok(Ok(bytes)),
            Screened::Http {
                status: status @ 300..=599,
                retry_after,
            } => build
                .disclosure
                .target
                .codec
                .status_error(status, retry_after)
                .map(Err)
                .ok_or(HostTag::MalformedProtocol),
            Screened::Unavailable => Ok(Err(ProviderError::Unavailable(String::new()))),
            Screened::Timeout => Ok(Err(ProviderError::Timeout)),
            Screened::Http { .. } | Screened::CredentialEcho | Screened::Malformed => Err(HostTag::MalformedProtocol),
        };
        let wake = match result {
            Ok(result) => {
                call.phase = Phase::Received(result);
                call.waker.take()
            }
            Err(tag) => state.stop(self.shared.clock.now(), tag),
        };
        drop(state);
        if let Some(waker) = wake {
            waker.wake();
        }
    }

    /// Consume the grant only at the verified build's publication boundary.
    pub fn finish(&mut self, id: BuildId, current: &Scope) -> bool {
        self.shared.tick();
        let mut state = self.shared.lock();
        let Some(build) = &state.build else { return false };
        if build.disclosure.build != id {
            return false;
        }
        if &build.disclosure.scope != current {
            drop(state);
            self.invalidate();
            return false;
        }
        if build.call.is_some() || !build.publishable {
            return false;
        }
        state.build = None;
        true
    }
}

impl Drop for ProviderExchange {
    fn drop(&mut self) {
        self.invalidate();
    }
}

/// The ordinary synthesis driver supplies the request after lock/store misses and owns candidate retries.
#[derive(Clone)]
pub struct BrowserProvider {
    id: BuildId,
    target: Target,
    options: SynthOptions,
    identity: Identity,
    shared: Arc<Shared>,
}

impl BrowserProvider {
    /// Local identity for the store lookup.
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Clamped options for the synthesis session.
    pub fn options(&self) -> &SynthOptions {
        &self.options
    }

    fn active<'a>(&self, state: &'a mut State) -> Option<&'a mut Build> {
        state.build.as_mut().filter(|build| build.disclosure.build == self.id)
    }

    fn begin(&self, limits: &SynthLimits) -> Option<Guard<'_>> {
        self.shared.tick();
        let mut state = self.shared.lock();
        let Some(build) = self.active(&mut state).filter(|build| build.call.is_none()) else {
            state.summarize(0, Code::ProviderError, Duration::ZERO);
            return None;
        };
        let start = self.shared.clock.now();
        let ceiling = build.disclosure.limits;
        build.call = Some(Call {
            start,
            timeout: limits.timeout.min(ceiling.attempt),
            attempts: 0,
            phase: Phase::Encoding,
            waker: None,
        });
        if build.attempts >= ceiling.attempts || build.stage >= self.options.max_calls_per_build {
            state.stop(start, HostTag::BrowserResourceLimit);
            return None;
        }
        build.stage += 1;
        Some(Guard {
            provider: self,
            start,
            finished: false,
        })
    }

    async fn send(&self, body: &Arc<[u8]>) -> Result<Vec<u8>, ProviderError> {
        poll_fn(|cx| {
            self.shared.tick();
            let mut state = self.shared.lock();
            let Some(call) = self.active(&mut state).and_then(|build| build.call.as_mut()) else {
                return Poll::Ready(Err(ProviderError::Timeout));
            };
            if matches!(call.phase, Phase::Received(_))
                && let Phase::Received(result) = std::mem::replace(&mut call.phase, Phase::Encoding)
            {
                return Poll::Ready(result);
            }
            if matches!(call.phase, Phase::Encoding) {
                call.phase = Phase::Queued(body.clone());
            }
            call.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

#[async_trait]
impl Sleeper for Guard<'_> {
    async fn sleep(&self, duration: Duration) {
        let end = self.provider.shared.clock.now().saturating_add(duration);
        poll_fn(|cx| {
            self.provider.shared.tick();
            let mut state = self.provider.shared.lock();
            let Some(build) = self.provider.active(&mut state) else {
                return Poll::Ready(());
            };
            if build.attempts >= build.disclosure.limits.attempts {
                state.stop(self.provider.shared.clock.now(), HostTag::BrowserResourceLimit);
                return Poll::Ready(());
            }
            let Some(call) = &mut build.call else {
                return Poll::Ready(());
            };
            if self.provider.shared.clock.now() >= end {
                call.phase = Phase::Encoding;
                return Poll::Ready(());
            }
            call.phase = Phase::Sleeping(end);
            call.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

#[cfg(any(target_arch = "wasm32", test))]
#[async_trait]
impl velme_synth::SynthBackend for BrowserProvider {
    async fn identify(&self) -> Result<Identity, ProviderError> {
        Ok(self.identity().clone())
    }

    fn open(&self, identity: &Identity) -> Result<Box<dyn SynthProvider>, ProviderError> {
        if identity != self.identity() {
            return Err(ProviderError::NotConfigured);
        }
        Ok(Box::new(self.clone()))
    }
}

struct Guard<'a> {
    provider: &'a BrowserProvider,
    start: Duration,
    finished: bool,
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let mut state = self.provider.shared.lock();
            if self.provider.active(&mut state).is_some() {
                state.stop(self.provider.shared.clock.now(), HostTag::Cancelled);
            }
        }
    }
}

fn failed(error: ProviderError) -> Called {
    Called {
        result: Err(error),
        seen: None,
    }
}

#[async_trait]
impl SynthProvider for BrowserProvider {
    fn id(&self) -> &str {
        &self.identity.provider
    }
    fn model(&self) -> &str {
        &self.identity.model
    }
    fn input_version(&self) -> &str {
        &self.identity.input_version
    }

    fn default_max_output_tokens(&self) -> u32 {
        self.options
            .max_output_tokens
            .unwrap_or(Limits::default().output_tokens)
    }

    async fn complete(&self, request: &SynthRequest, limits: &SynthLimits) -> Result<SynthReply, ProviderError> {
        self.call(request, limits).await.result
    }

    async fn call(&self, request: &SynthRequest, limits: &SynthLimits) -> Called {
        let Some(mut guard) = self.begin(limits) else {
            return failed(ProviderError::Timeout);
        };
        let called = match self
            .target
            .codec
            .encode(self.target.model, &self.options, request, limits)
        {
            Err(error) => failed(error),
            Ok(body) => {
                let bytes = Arc::from(body.into_bytes());
                match with_generation_retries(&guard, || self.send(&bytes)).await {
                    Err(error) => failed(error),
                    Ok(bytes) => self.target.codec.decode(
                        &bytes,
                        self.shared.clock.now().saturating_sub(guard.start),
                        velme_ir::ReservedKeys::for_ir(&request.ir_version),
                    ),
                }
            }
        };
        self.shared.tick();
        let mut state = self.shared.lock();
        let Some(build) = self.active(&mut state) else {
            return failed(ProviderError::Timeout);
        };
        let now = self.shared.clock.now();
        build.publishable = called.result.is_ok();
        let code = if build.publishable {
            Code::Ok
        } else {
            Code::ProviderError
        };
        if let Some(call) = build.call.take() {
            state.summarize(call.attempts, code, now.saturating_sub(call.start));
        }
        guard.finished = true;
        called
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_advances_monotonically_and_rejects_rewind_or_overflow() {
        let mut exchange = ProviderExchange::new(u64::MAX - 1, Arc::new(crate::ZeroClock));
        assert!(exchange.is_idle());
        assert_eq!(exchange.advance_serial_to(0), Err(HostTag::MalformedProtocol));
        exchange.advance_serial_to(u64::MAX).expect("advance to max");
        let scope = Scope {
            tuple: Tuple::Haiku,
            revision: u64::MAX - 2,
            key_generation: u64::MAX - 3,
            options: SynthOptions::default(),
            ceiling: Limits::default(),
        };
        let shown = exchange.disclose(scope.clone()).expect("max serial disclosure");
        assert_eq!(shown.build.worker, u64::MAX - 1);
        assert_eq!(shown.build.serial, u64::MAX);
        assert!(!exchange.is_idle());
        assert_eq!(exchange.advance_serial_to(u64::MAX), Err(HostTag::MalformedProtocol));
        exchange.invalidate();
        assert!(exchange.is_idle());
        assert_eq!(exchange.disclose(scope), Err(HostTag::BrowserResourceLimit));
    }

    #[test]
    fn discard_unpublishable_releases_failed_build_slot() {
        let mut exchange = ProviderExchange::new(1, Arc::new(crate::ZeroClock));
        let scope = Scope {
            tuple: Tuple::Astra,
            revision: 1,
            key_generation: 1,
            options: SynthOptions::default(),
            ceiling: Limits::default(),
        };
        let shown = exchange.disclose(scope.clone()).expect("disclose");
        let _provider = exchange
            .authorize(shown.clone(), LanguageVersion::DEFAULT)
            .expect("authorize");
        assert!(!exchange.is_idle());
        exchange.discard_unpublishable(shown.build);
        assert!(exchange.is_idle());
        let next = exchange.disclose(scope).expect("next disclosure after failed build");
        assert_eq!(next.build.serial, 2);
        assert_eq!(Code::Ok.as_str(), "ok");
        assert_eq!(Code::ProviderError.as_str(), "provider_error");
        assert_eq!(
            Code::Aborted(HostTag::BrowserResourceLimit).as_str(),
            "browser_resource_limit"
        );
    }

    #[test]
    fn p7p2a_f2_two_file_lock_preserves_sibling_entries() {
        use velme_ir::Fingerprint;
        use velme_runtime_core::lock::{Entry, Lock};

        let fp = |byte: u8| Fingerprint::of_bytes(&[byte]);
        let mut original = Lock::new("0.3".to_owned());
        let add_entry = Entry {
            file: "add.velme".to_owned(),
            name: "Add".to_owned(),
            signature: fp(1),
            contract_key: fp(2),
            artifact: fp(3),
        };
        let double_old = Entry {
            file: "double_then_add_one.velme".to_owned(),
            name: "Double".to_owned(),
            signature: fp(4),
            contract_key: fp(5),
            artifact: fp(6),
        };
        original.entries.insert(add_entry.clone());
        original.entries.insert(double_old);

        let (mut scoped, preserved) = split_lock_for_file(original, "double_then_add_one.velme");
        assert_eq!(scoped.entries.entries().len(), 1);
        assert_eq!(scoped.entries.entries()[0].file, "double_then_add_one.velme");
        assert_eq!(preserved, vec![add_entry.clone()]);

        let double_new = Entry {
            file: "double_then_add_one.velme".to_owned(),
            name: "Double".to_owned(),
            signature: fp(4),
            contract_key: fp(5),
            artifact: fp(7),
        };
        scoped.entries.insert(double_new.clone());

        let merged = merge_preserved_lock(scoped, &preserved);
        assert_eq!(merged.entries.entries(), &[add_entry, double_new]);
    }

    #[test]
    fn p7p2a_f3_invalidate_and_drain_terminal_restores_idle_slot() {
        let mut exchange = ProviderExchange::new(1, Arc::new(crate::ZeroClock));
        let scope = Scope {
            tuple: Tuple::Haiku,
            revision: 1,
            key_generation: 1,
            options: SynthOptions::default(),
            ceiling: Limits::default(),
        };
        // Invalidate after disclose (before authorize) leaves exchange idle and ready for next build.
        let shown = exchange.disclose(scope.clone()).expect("first disclose");
        assert!(!exchange.is_idle());
        exchange.invalidate();
        let _ = exchange.take_terminal();
        assert!(exchange.is_idle());
        assert_eq!(shown.build.serial, 1);

        // Invalidate after authorize produces a terminal that must be drained before next disclose.
        let shown2 = exchange.disclose(scope.clone()).expect("second disclose");
        let _provider = exchange.authorize(shown2, LanguageVersion::DEFAULT).expect("authorize");
        exchange.invalidate();
        assert!(exchange.take_terminal().is_some());
        assert!(exchange.is_idle());
        let shown3 = exchange.disclose(scope).expect("third disclose after invalidate");
        assert_eq!(shown3.build.serial, 3);
    }

    #[test]
    fn both_browser_codecs_select_the_files_recipe() {
        for tuple in [Tuple::Haiku, Tuple::Astra] {
            let target = tuple.target();
            let options = SynthOptions::default();
            for (language, prompt, grammar) in [
                (LanguageVersion::V05, "prompt-3:", "7"),
                (LanguageVersion::V06, "prompt-4:", "8"),
            ] {
                let identity = target.identity(&options, language);
                assert_eq!(identity.provider, target.provider);
                assert_eq!(identity.model, target.model);
                let version = identity.input_version;
                assert!(version.starts_with(prompt));
                assert!(version.ends_with(&format!("notation@{grammar}")));
            }
        }
    }

    #[test]
    fn recipe_cap_lowered_user_ceiling_preserves_recipe_identity() {
        for tuple in [Tuple::Haiku, Tuple::Astra] {
            let mut ex1 = ProviderExchange::new(1, Arc::new(crate::ZeroClock));
            let scope_default = Scope {
                tuple,
                revision: 1,
                key_generation: 1,
                options: SynthOptions::default(),
                ceiling: Limits::default(),
            };
            let d1 = ex1.disclose(scope_default).expect("default disclose");
            let p1 = ex1.authorize(d1, LanguageVersion::DEFAULT).expect("default authorize");

            let mut ex2 = ProviderExchange::new(2, Arc::new(crate::ZeroClock));
            let scope_lowered = Scope {
                tuple,
                revision: 1,
                key_generation: 1,
                options: SynthOptions::default(),
                ceiling: Limits {
                    output_tokens: 512,
                    ..Limits::default()
                },
            };
            let d2 = ex2.disclose(scope_lowered).expect("lowered disclose");
            let p2 = ex2.authorize(d2, LanguageVersion::DEFAULT).expect("lowered authorize");

            assert_eq!(
                p1.identity(),
                p2.identity(),
                "lowered user ceiling must keep recipe identity"
            );
            assert_eq!(p1.options().max_output_tokens, Some(4096));
            assert_eq!(p2.options().max_output_tokens, Some(512));

            let mut ex3 = ProviderExchange::new(3, Arc::new(crate::ZeroClock));
            let cfg_opts = SynthOptions {
                max_output_tokens: Some(2048),
                ..SynthOptions::default()
            };
            let scope_cfg = Scope {
                tuple,
                revision: 1,
                key_generation: 1,
                options: cfg_opts.clone(),
                ceiling: Limits::default(),
            };
            let d3 = ex3.disclose(scope_cfg).expect("configured disclose");
            let p3 = ex3
                .authorize(d3, LanguageVersion::DEFAULT)
                .expect("configured authorize");
            assert_ne!(
                p1.identity(),
                p3.identity(),
                "configured cap below 4096 enters recipe identity"
            );

            let mut ex4 = ProviderExchange::new(4, Arc::new(crate::ZeroClock));
            let scope_cfg_lowered = Scope {
                tuple,
                revision: 1,
                key_generation: 1,
                options: cfg_opts,
                ceiling: Limits {
                    output_tokens: 512,
                    ..Limits::default()
                },
            };
            let d4 = ex4.disclose(scope_cfg_lowered).expect("configured+lowered disclose");
            let p4 = ex4
                .authorize(d4, LanguageVersion::DEFAULT)
                .expect("configured+lowered authorize");
            assert_eq!(p3.identity(), p4.identity());
            assert_eq!(p4.options().max_output_tokens, Some(512));
        }
    }
}
