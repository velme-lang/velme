//! One bound dedicated `velme-web/1` port on the build Worker (R-SEC-22).
//! The execution Worker owns no port. No JS value enters a provider future.
use super::paste::{PasteExchange, PastePrompt, PasteSubmission, parse_decimal_u64};
use super::{BrowserProvider, Disclosure, Limits, ProviderExchange, Scope, Tuple};
use crate::HostTag::{self, BrowserResourceLimit, MalformedProtocol};
use crate::project::{self, Admitted, ArtifactBytes, Project, Working};
use crate::worker::wasm::{Host, tag, utc};
use crate::worker::{Header, MAX_HEADER, section, source_path, text};
use crate::{PROTOCOL, virtual_files};
use std::collections::{BTreeMap, BTreeSet};
use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;
use velme_builtins::Value;
use velme_diagnostics::Diagnostic;
use velme_diagnostics::render::{JsonDiagnostic, LineIndex};
use velme_ir::Fingerprint;
use velme_runtime_core::{
    Registry,
    build::{self, BuildInput, Invocation, LogGoal, Mode, Source, Status, SynthesisTiming, VerificationHost},
    clock::Clock,
    config::{PROJECT_FILE, ProjectConfig},
    lock::Lock,
    memory::{MemoryBuild, MemoryStore},
    sched::Options,
    store::{ArtifactReader, BuildStore},
    verification,
    wave::SerialWaveExecutor,
};
use velme_sema::hir::{GoalId, GoalKind, Program};
use velme_synth::{
    CallRecord, CheckMeter, Identity, MonotonicClock, ProviderError, Sleeper, SynthBackend, SynthOptions,
    SynthProvider, TestInput, VerificationEffects, WallClock,
};
use wasm_bindgen::prelude::*;

const MAX_CACHE_BYTES: usize = 16 * 1024 * 1024;
const MAX_PREVIEW_TEXT_BYTES: usize = 512 * 1024;

impl WallClock for Host {
    fn unix_millis(&self) -> i64 {
        utc() as i64
    }
}

impl MonotonicClock for Host {
    fn monotonic(&self) -> Duration {
        self.now()
    }
}

#[async_trait::async_trait]
impl Sleeper for Host {
    async fn sleep(&self, duration: Duration) {
        let until = self.now().saturating_add(duration);
        poll_fn(|_| {
            if self.now() >= until {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

#[async_trait::async_trait]
impl SynthBackend for BrowserProvider {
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

struct Verification {
    program: Arc<Program>,
    source: String,
    file: String,
    options: Options,
}

impl VerificationHost for Verification {
    fn example_contradictions(&self, lock: &Lock, store: &dyn ArtifactReader) -> Vec<Diagnostic> {
        verification::example_contradictions(
            &Arc::new(SerialWaveExecutor),
            &self.program,
            &self.source,
            &self.file,
            Some(&lock.entries),
            store,
            &self.options,
            None,
        )
    }

    fn admit(&self, goal: GoalId, inputs: &[TestInput]) -> Result<(), Diagnostic> {
        verification::admit(&self.program, &self.source, goal, inputs, &self.options)
    }

    fn invoke(
        &self,
        goal: GoalId,
        registry: Registry,
        inputs: Vec<Value>,
        effects: &VerificationEffects,
    ) -> Result<(Invocation, Option<CheckMeter>), Vec<Diagnostic>> {
        verification::verify_run(
            &Arc::new(SerialWaveExecutor),
            &self.program,
            goal,
            &self.source,
            &registry,
            &self.options,
            inputs,
            effects,
        )
    }

    fn log(&self, _: LogGoal<'_>, _: &[CallRecord]) -> Result<(), String> {
        // Only the exchange's safe summaries may leave a browser call (R-SYNTH-23).
        Ok(())
    }
}

#[derive(serde::Serialize)]
struct GoalSummary {
    goal: String,
    status: &'static str,
    source: Option<&'static str>,
}

#[derive(serde::Serialize)]
struct BuildPayload {
    status: &'static str,
    lock: Option<String>,
    artifacts: Vec<(Fingerprint, String)>,
    goals: Vec<GoalSummary>,
    diagnostics: Vec<JsonDiagnostic>,
    summary: BuildCounts,
}

#[derive(serde::Serialize)]
struct BuildCounts {
    calls: usize,
    lock_hits: usize,
    store_hits: usize,
    synthesized: usize,
}

enum BuildOutcome {
    Published {
        payload: String,
        committed: Vec<(Fingerprint, String)>,
    },
    Failed(String),
}

type Task = Pin<Box<dyn Future<Output = Result<BuildOutcome, HostTag>>>>;

struct Draft {
    store: MemoryStore,
    host: Arc<Verification>,
    revision: u64,
    synth_options: SynthOptions,
    preserved_lock_entries: Vec<velme_runtime_core::lock::Entry>,
}

enum DraftLoaded {
    Ready(Draft),
    Refused(String),
}

fn render_diagnostics(source: &str, path: &str, diags: &[Diagnostic]) -> Vec<JsonDiagnostic> {
    let lines = LineIndex::new(source);
    diags.iter().map(|d| JsonDiagnostic::new(d, path, &lines)).collect()
}

fn goal_summaries(goals: &[build::GoalOutcome]) -> Vec<GoalSummary> {
    goals
        .iter()
        .map(|g| {
            let (status, source) = match g.status {
                Status::Built(src) => (
                    "built",
                    Some(match src {
                        Source::Lock => "lock",
                        Source::Reverified => "reverified",
                        Source::Store => "store",
                        Source::Synthesized => "synthesized",
                        Source::Compiler => "compiler",
                    }),
                ),
                Status::Failed => ("failed", None),
                Status::Pending => ("pending", None),
                Status::Blocked => ("blocked", None),
            };
            GoalSummary {
                goal: g.goal.clone(),
                status,
                source,
            }
        })
        .collect()
}

fn refused_payload(source: &str, path: &str, diags: &[Diagnostic]) -> Result<String, HostTag> {
    let payload = BuildPayload {
        status: "failed",
        lock: None,
        artifacts: Vec::new(),
        goals: Vec::new(),
        diagnostics: render_diagnostics(source, path, diags),
        summary: BuildCounts {
            calls: 0,
            lock_hits: 0,
            store_hits: 0,
            synthesized: 0,
        },
    };
    serde_json::to_string(&payload).map_err(|_| BrowserResourceLimit)
}

impl Draft {
    fn read(
        release: &str,
        mut bytes: &[u8],
        revision: u64,
        cache: &mut BTreeMap<Fingerprint, String>,
        project_key: &mut String,
    ) -> Result<DraftLoaded, HostTag> {
        let size = bytes.len();
        if size > project::MAX_MESSAGE_BYTES {
            return Err(BrowserResourceLimit);
        }
        let header = section(&mut bytes)?;
        if header.len() > MAX_HEADER {
            return Err(BrowserResourceLimit);
        }
        let h: Header<'_> = serde_json::from_slice(header).map_err(|_| MalformedProtocol)?;
        if h.protocol != PROTOCOL || h.build != release {
            return Err(MalformedProtocol);
        }
        if h.files > virtual_files::MAX_FILES {
            return Err(BrowserResourceLimit);
        }
        let source = section(&mut bytes)?;
        let lock = section(&mut bytes)?;
        let config = section(&mut bytes)?;
        // Run inputs, virtual files and fetch fixtures stay strictly out of synthesis prompts (R-SEC-22).
        let _input = section(&mut bytes)?;
        let mut artifacts = Vec::new();
        for id in h.artifacts {
            artifacts.push(ArtifactBytes {
                id,
                bytes: section(&mut bytes)?,
            });
        }
        for _ in 0..h.files {
            let _path = text(&mut bytes)?;
            let _text = text(&mut bytes)?;
        }
        for (_status, count) in h.fixtures {
            if count > velme_runtime_core::fetch::MAX_RESPONSE_HEADERS {
                return Err(BrowserResourceLimit);
            }
            let _url = text(&mut bytes)?;
            let _body = section(&mut bytes)?;
            for _ in 0..count {
                let _k = text(&mut bytes)?;
                let _v = text(&mut bytes)?;
            }
        }
        if !bytes.is_empty() {
            return Err(MalformedProtocol);
        }
        let resolved_path = source_path(h.path, h.lock_path)?;
        let project = Project {
            path: resolved_path.as_bytes(),
            source,
            lock: (!lock.is_empty()).then_some(lock),
            config: (!config.is_empty()).then_some(config),
            artifacts: &artifacts,
        };
        let held = Working {
            outer: None,
            retained: size,
        };
        let prepared = Admitted::new(project, None, held, size)?.prepare(true);
        if prepared.program.is_none() {
            return Ok(DraftLoaded::Refused(refused_payload(
                prepared.source,
                prepared.path,
                &prepared.diagnostics,
            )?));
        }
        let lock = match prepared.lock()? {
            Ok(lock) => lock,
            Err(diag) => {
                return Ok(DraftLoaded::Refused(refused_payload(
                    prepared.source,
                    prepared.path,
                    &[diag],
                )?));
            }
        };
        let program = prepared.program.ok_or(MalformedProtocol)?;
        // Ignore provider/model/retry_model overrides in velme.toml (R-SEC-22); apply only safe synthesis knobs.
        let mut synth_options = SynthOptions::default();
        if !config.is_empty() {
            let cfg_text = project::utf8(config)?;
            if let Ok(parsed) = ProjectConfig::parse(cfg_text, PROJECT_FILE) {
                if let Some(v) = parsed.max_retries {
                    synth_options.max_retries = v.min(3);
                }
                if let Some(v) = parsed.max_calls_per_build {
                    synth_options.max_calls_per_build = v.min(synth_options.max_calls_per_build);
                }
                if let Some(v) = parsed.timeout_secs {
                    synth_options.timeout_secs = Some(v);
                }
                if let Some(v) = parsed.max_output_tokens {
                    synth_options.max_output_tokens = Some(v);
                }
                if let Some(v) = parsed.stop_on_repeat {
                    synth_options.stop_on_repeat = v;
                }
                if let Some(v) = parsed.retry_history {
                    synth_options.retry_history = v;
                }
                if let Some(v) = parsed.max_prompt_examples {
                    synth_options.max_prompt_examples = v.min(64);
                }
                if let Some(v) = parsed.schema_in_prompt {
                    synth_options.schema_in_prompt = v;
                }
                if let Some(v) = parsed.reply_format {
                    synth_options.reply_format = v;
                }
            }
        }
        let next_key = format!("{}|{}", h.path, h.lock_path.unwrap_or(""));
        if *project_key != next_key {
            cache.clear();
            *project_key = next_key;
        }
        // Validate only this file's pins in MemoryStore (the browser frame may carry only this
        // file's artifact closure), and preserve sibling files' lock entries across publish (R-ART-15).
        let (lock, preserved_lock_entries) = match lock {
            Some(l) => {
                let (scoped, other) = super::split_lock_for_file(l, resolved_path);
                (Some(scoped), other)
            }
            None => (None, Vec::new()),
        };
        let store = MemoryStore::restore(revision, lock, artifacts.iter().map(|a| (a.id, a.bytes)))
            .map_err(|_| MalformedProtocol)?;
        store.seed_cache(cache.iter().map(|(id, text)| (*id, text.as_bytes())));
        let clock = Arc::new(Host);
        let host = Arc::new(Verification {
            program: Arc::new(program),
            source: prepared.source.to_owned(),
            file: prepared.path.to_owned(),
            options: Options::new(clock.clone(), clock.clone(), clock),
        });
        Ok(DraftLoaded::Ready(Self {
            store,
            host,
            revision,
            synth_options,
            preserved_lock_entries,
        }))
    }

    fn locked_check(&self) -> Result<Vec<String>, HostTag> {
        let store = self.store.clone();
        let tx = store.begin(self.revision).ok_or(MalformedProtocol)?;
        let input = BuildInput {
            program: &self.host.program,
            source: &self.host.source,
            file: &self.host.file,
            mode: Mode::Locked,
            backend: None,
            options: self.synth_options.clone(),
        };
        let clock = Arc::new(Host);
        let timing = SynthesisTiming {
            wall: clock.clone(),
            monotonic: clock.clone(),
            sleeper: clock,
        };
        let mut noop = || {};
        let mut fut = Box::pin(build::build(&input, tx, &*self.host, timing, &mut noop));
        let non_wired = |name: &str| {
            self.host
                .program
                .goals
                .iter()
                .find(|g| g.name == name)
                .is_some_and(|g| g.kind != GoalKind::Wired)
        };
        match fut.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(Ok((report, _))) => Ok(report
                .goals
                .into_iter()
                .filter(|g| !matches!(g.status, Status::Built(_)) && non_wired(&g.goal))
                .map(|g| g.goal)
                .collect()),
            _ => Ok(self
                .host
                .program
                .goals
                .iter()
                .filter(|g| g.kind != GoalKind::Wired)
                .map(|g| g.name.clone())
                .collect()),
        }
    }

    fn run<B: SynthBackend + 'static>(&self, backend: B, options: SynthOptions) -> Result<Task, HostTag> {
        self.run_with_store(backend, options, |tx| tx)
    }

    fn run_with_store<B, S, F>(&self, backend: B, options: SynthOptions, wrap_store: F) -> Result<Task, HostTag>
    where
        B: SynthBackend + 'static,
        S: BuildStore<Rejection = velme_runtime_core::memory::BrowserResourceLimit> + 'static,
        F: FnOnce(MemoryBuild) -> S,
    {
        let host = self.host.clone();
        let store = self.store.clone();
        let preserved_lock_entries = self.preserved_lock_entries.clone();
        let tx = wrap_store(store.begin(self.revision).ok_or(MalformedProtocol)?);
        Ok(Box::pin(async move {
            let input = BuildInput {
                program: &host.program,
                source: &host.source,
                file: &host.file,
                mode: Mode::Build,
                backend: Some(&backend),
                options,
            };
            let clock = Arc::new(Host);
            let timing = SynthesisTiming {
                wall: clock.clone(),
                monotonic: clock.clone(),
                sleeper: clock,
            };
            let (report, _) = build::build(&input, tx, &*host, timing, &mut || {})
                .await
                .map_err(|_| BrowserResourceLimit)?;
            let mut diags = report.diagnostics.clone();
            for goal in &report.goals {
                diags.extend(goal.diagnostics.iter().cloned());
            }
            let counts = BuildCounts {
                calls: report.summary.calls,
                lock_hits: report.summary.lock_hits,
                store_hits: report.summary.store_hits,
                synthesized: report.summary.synthesized,
            };
            let goals = goal_summaries(&report.goals);
            if diags.iter().any(Diagnostic::is_error)
                || report.goals.iter().any(|g| !matches!(g.status, Status::Built(_)))
            {
                let payload = BuildPayload {
                    status: "failed",
                    lock: None,
                    artifacts: Vec::new(),
                    goals,
                    diagnostics: render_diagnostics(&host.source, &host.file, &diags),
                    summary: counts,
                };
                let text = serde_json::to_string(&payload).map_err(|_| BrowserResourceLimit)?;
                return Ok(BuildOutcome::Failed(text));
            }
            let lock = super::merge_preserved_lock(store.lock().ok_or(MalformedProtocol)?, &preserved_lock_entries);
            let lock_text = lock.to_text();
            if lock_text.len() > velme_runtime_core::lock::MAX_LOCK_BYTES as usize {
                return Err(BrowserResourceLimit);
            }
            let needed: BTreeSet<Fingerprint> = lock.entries.entries().iter().map(|e| e.artifact).collect();
            let committed = store.snapshot();
            let artifacts: Vec<(Fingerprint, String)> = committed
                .iter()
                .filter(|(id, _)| needed.contains(id))
                .cloned()
                .collect();
            let payload = BuildPayload {
                status: "ok",
                lock: Some(lock_text),
                artifacts,
                goals,
                diagnostics: render_diagnostics(&host.source, &host.file, &diags),
                summary: counts,
            };
            let text = serde_json::to_string(&payload).map_err(|_| BrowserResourceLimit)?;
            if text.len() > project::MAX_MESSAGE_BYTES {
                return Err(BrowserResourceLimit);
            }
            Ok(BuildOutcome::Published {
                payload: text,
                committed,
            })
        }))
    }
}

#[derive(Default, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum BuildMode {
    #[default]
    Direct,
    Paste,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    mode: BuildMode,
    revision: String,
    #[serde(default)]
    lock_generation: Option<String>,
    #[serde(default)]
    serial: Option<String>,
    #[serde(default)]
    key_generation: Option<String>,
    #[serde(default)]
    tuple: Option<Tuple>,
    #[serde(default)]
    output_tokens: Option<u32>,
    #[serde(default)]
    reply_bytes: Option<usize>,
    #[serde(default)]
    request_bytes: Option<usize>,
    #[serde(default)]
    attempts: Option<u8>,
    #[serde(default)]
    attempt_ms: Option<u32>,
    #[serde(default)]
    build_ms: Option<u32>,
    #[serde(default)]
    max_calls_per_build: Option<u32>,
}

#[derive(serde::Serialize)]
struct PasteStepReply {
    status: &'static str,
    prompt: Option<PastePrompt>,
    result: Option<String>,
}

struct ActivePaste {
    exchange: PasteExchange,
    task: Task,
}

/// Port-free build session on the build Worker for manual paste and shared artifact caching (D-304).
#[wasm_bindgen]
pub struct BuildSession {
    cache: BTreeMap<Fingerprint, String>,
    cache_bytes: usize,
    project_key: String,
    paste_serial: u64,
    active_paste: Option<ActivePaste>,
}

impl Default for BuildSession {
    fn default() -> Self {
        Self::new()
    }
}

impl BuildSession {
    fn store_cache(&mut self, committed: Vec<(Fingerprint, String)>) {
        for (id, text) in committed {
            if self.cache.contains_key(&id) {
                continue;
            }
            if self.cache_bytes.saturating_add(text.len()) > MAX_CACHE_BYTES {
                continue;
            }
            self.cache_bytes += text.len();
            self.cache.insert(id, text);
        }
    }

    fn poll_paste(&mut self) -> Result<String, HostTag> {
        let Some(active) = &mut self.active_paste else {
            return Err(HostTag::StaleHandle);
        };
        let polled = active.task.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        match polled {
            Poll::Pending => {
                let prompt = active.exchange.pending_prompt().ok_or(MalformedProtocol)?;
                let reply = PasteStepReply {
                    status: "prompt",
                    prompt: Some(prompt),
                    result: None,
                };
                serde_json::to_string(&reply).map_err(|_| BrowserResourceLimit)
            }
            Poll::Ready(Ok(BuildOutcome::Published { payload, committed })) => {
                self.active_paste = None;
                self.store_cache(committed);
                let reply = PasteStepReply {
                    status: "done",
                    prompt: None,
                    result: Some(payload),
                };
                serde_json::to_string(&reply).map_err(|_| BrowserResourceLimit)
            }
            Poll::Ready(Ok(BuildOutcome::Failed(payload))) => {
                self.active_paste = None;
                let reply = PasteStepReply {
                    status: "done",
                    prompt: None,
                    result: Some(payload),
                };
                serde_json::to_string(&reply).map_err(|_| BrowserResourceLimit)
            }
            Poll::Ready(Err(tag)) => {
                self.active_paste = None;
                Err(tag)
            }
        }
    }

    fn start_paste(&mut self, release: &str, settings: &str, bytes: &[u8]) -> Result<String, HostTag> {
        if self.active_paste.is_some() {
            return Err(MalformedProtocol);
        }
        let s: Settings = serde_json::from_str(settings).map_err(|_| MalformedProtocol)?;
        if s.mode != BuildMode::Paste
            || s.tuple.is_some()
            || s.key_generation.is_some()
            || s.serial.is_some()
            || s.output_tokens.is_some()
            || s.reply_bytes.is_some()
            || s.request_bytes.is_some()
            || s.attempts.is_some()
            || s.attempt_ms.is_some()
            || s.build_ms.is_some()
        {
            return Err(MalformedProtocol);
        }
        let revision = parse_decimal_u64(&s.revision)?;
        let lock_generation = parse_decimal_u64(s.lock_generation.as_deref().ok_or(MalformedProtocol)?)?;
        let draft = match Draft::read(release, bytes, revision, &mut self.cache, &mut self.project_key)? {
            DraftLoaded::Refused(refused) => {
                let reply = PasteStepReply {
                    status: "refused",
                    prompt: None,
                    result: Some(refused),
                };
                return serde_json::to_string(&reply).map_err(|_| BrowserResourceLimit);
            }
            DraftLoaded::Ready(draft) => draft,
        };
        let goals = draft.locked_check()?;
        let mut options = draft.synth_options.clone();
        if let Some(max_calls) = s.max_calls_per_build {
            options.max_calls_per_build = options.max_calls_per_build.min(max_calls);
        }
        self.paste_serial = self.paste_serial.checked_add(1).ok_or(BrowserResourceLimit)?;
        let exchange = PasteExchange::new(self.paste_serial, revision, lock_generation, goals);
        let backend = exchange.provider(options);
        let paste_options = backend.options().clone();
        let task = draft.run_with_store(backend, paste_options, |tx| exchange.wrap_store(tx))?;
        self.active_paste = Some(ActivePaste { exchange, task });
        self.poll_paste()
    }

    fn deliver_paste(&mut self, submission: &str, reply: Vec<u8>) -> Result<String, HostTag> {
        let sub: PasteSubmission = serde_json::from_str(submission).map_err(|_| MalformedProtocol)?;
        let Some(active) = &self.active_paste else {
            return Err(HostTag::StaleHandle);
        };
        // Validate bindings BEFORE extraction; stale or duplicate submissions keep the prompt active.
        active.exchange.submit(&sub, reply)?;
        self.poll_paste()
    }

    fn abort_paste(&mut self, session: Option<String>) -> Result<bool, HostTag> {
        let expected = session.as_deref().map(parse_decimal_u64).transpose()?;
        let Some(active) = &self.active_paste else {
            return Ok(false);
        };
        if let Some(id) = expected
            && active.exchange.session_id() != id
        {
            return Ok(false);
        }
        active.exchange.cancel();
        self.active_paste = None;
        Ok(true)
    }
}

#[wasm_bindgen]
impl BuildSession {
    /// Construct a port-free build session for manual paste (D-304).
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            cache: BTreeMap::new(),
            cache_bytes: 0,
            project_key: String::new(),
            paste_serial: 0,
            active_paste: None,
        }
    }

    /// Admit a project frame and start a manual paste build, returning the first prompt or result.
    pub fn begin_paste(&mut self, release: &str, settings: &str, bytes: &[u8]) -> Result<String, String> {
        self.start_paste(release, settings, bytes).map_err(tag)
    }

    /// Deliver one manual reply bound to the active prompt and advance the build.
    pub fn submit_paste(&mut self, submission: &str, reply: Vec<u8>) -> Result<String, String> {
        self.deliver_paste(submission, reply).map_err(tag)
    }

    /// Cancel an active paste session, discarding any staged generation.
    pub fn cancel_paste(&mut self, session: Option<String>) -> Result<bool, String> {
        self.abort_paste(session).map_err(tag)
    }

    /// Whether no paste session is currently active.
    pub fn is_idle(&self) -> bool {
        self.active_paste.is_none()
    }
}

#[derive(serde::Serialize)]
struct BeginReply {
    status: &'static str,
    disclose: Option<String>,
    goals: Vec<String>,
    request_text: String,
    request_bytes: usize,
    cached: bool,
    refused: Option<String>,
}

#[derive(serde::Serialize)]
struct SummaryJson {
    code: &'static str,
    attempts: u8,
    elapsed_ms: u128,
}

struct ActiveBuild {
    disclosure: Disclosure,
    draft: Draft,
    task: Option<Task>,
}

/// Persistent build-Worker end of one dedicated `velme-web/1` provider port (R-SEC-22).
#[wasm_bindgen]
pub struct ProviderPort {
    exchange: ProviderExchange,
    session: BuildSession,
    active: Option<ActiveBuild>,
    outbound_body: Vec<u8>,
    published: Option<String>,
}

impl ProviderPort {
    fn start_build(&mut self, release: &str, settings: &str, bytes: &[u8]) -> Result<String, HostTag> {
        if self.active.is_some() || !self.exchange.is_idle() {
            return Err(MalformedProtocol);
        }
        let s: Settings = serde_json::from_str(settings).map_err(|_| MalformedProtocol)?;
        if s.mode != BuildMode::Direct || s.lock_generation.is_some() {
            return Err(MalformedProtocol);
        }
        let revision = parse_decimal_u64(&s.revision)?;
        let key_generation = parse_decimal_u64(s.key_generation.as_deref().ok_or(MalformedProtocol)?)?;
        let tuple = s.tuple.ok_or(MalformedProtocol)?;
        let output_tokens = s.output_tokens.ok_or(MalformedProtocol)?;
        let reply_bytes = s.reply_bytes.ok_or(MalformedProtocol)?;
        let request_bytes = s.request_bytes.ok_or(MalformedProtocol)?;
        let attempts = s.attempts.ok_or(MalformedProtocol)?;
        let attempt_ms = s.attempt_ms.ok_or(MalformedProtocol)?;
        let build_ms = s.build_ms.ok_or(MalformedProtocol)?;
        let max_calls_per_build = s.max_calls_per_build.ok_or(MalformedProtocol)?;
        if let Some(serial) = &s.serial {
            self.exchange.advance_serial_to(parse_decimal_u64(serial)?)?;
        }
        let draft = match Draft::read(
            release,
            bytes,
            revision,
            &mut self.session.cache,
            &mut self.session.project_key,
        )? {
            DraftLoaded::Refused(refused) => {
                let reply = BeginReply {
                    status: "refused",
                    disclose: None,
                    goals: Vec::new(),
                    request_text: String::new(),
                    request_bytes: 0,
                    cached: false,
                    refused: Some(refused),
                };
                return serde_json::to_string(&reply).map_err(|_| BrowserResourceLimit);
            }
            DraftLoaded::Ready(draft) => draft,
        };
        let goals = draft.locked_check()?;
        let mut options = draft.synth_options.clone();
        options.max_calls_per_build = options.max_calls_per_build.min(max_calls_per_build);
        let scope = Scope {
            revision,
            key_generation,
            tuple,
            options,
            ceiling: Limits {
                output_tokens,
                reply_bytes,
                request_bytes,
                attempts,
                attempt: Duration::from_millis(attempt_ms.into()),
                build: Duration::from_millis(build_ms.into()),
            },
        };
        // Dry-run to the first uncached request in an isolated transaction BEFORE disclosing on
        // the real exchange, so any error during dry-run leaves self.exchange idle (P7p2a review finding 3).
        let mut preview_scope = scope.clone();
        preview_scope.ceiling.request_bytes = usize::MAX;
        preview_scope.ceiling.attempts = preview_scope.ceiling.attempts.max(1);
        preview_scope.ceiling.output_tokens = preview_scope.ceiling.output_tokens.max(1);
        preview_scope.options.max_calls_per_build = preview_scope.options.max_calls_per_build.max(1);
        let preview_store = MemoryStore::restore(
            revision,
            draft.store.lock(),
            draft.store.snapshot().iter().map(|(id, t)| (*id, t.as_bytes())),
        )
        .map_err(|_| MalformedProtocol)?;
        let preview_draft = Draft {
            store: preview_store,
            host: draft.host.clone(),
            revision,
            synth_options: draft.synth_options.clone(),
            preserved_lock_entries: Vec::new(),
        };
        let mut preview = ProviderExchange::new(0, Arc::new(Host));
        let shown = preview.disclose(preview_scope.clone())?;
        let provider = preview.authorize(shown, draft.host.program.version())?;
        let provider_options = provider.options().clone();
        let mut task = preview_draft.run(provider, provider_options)?;
        let (request_bytes, request_text, cached) = match task.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(_) => (0, String::new(), true),
            Poll::Pending => {
                if let Some(out) = preview.dispatch(&preview_scope) {
                    let len = out.body.len();
                    let slice = out.body.get(..len.min(MAX_PREVIEW_TEXT_BYTES)).unwrap_or_default();
                    let text = String::from_utf8_lossy(slice).into_owned();
                    (len, text, false)
                } else {
                    (0, String::new(), false)
                }
            }
        };
        drop(task);
        drop(preview);

        let disclosure = self.exchange.disclose(scope)?;
        let encoded = (|| -> Result<String, HostTag> {
            let disclose_meta = disclosure.metadata()?;
            let reply = BeginReply {
                status: "disclosed",
                disclose: Some(disclose_meta),
                goals,
                request_text,
                request_bytes,
                cached,
                refused: None,
            };
            serde_json::to_string(&reply).map_err(|_| BrowserResourceLimit)
        })();
        match encoded {
            Ok(json) => {
                self.active = Some(ActiveBuild {
                    disclosure,
                    draft,
                    task: None,
                });
                Ok(json)
            }
            Err(err) => {
                self.exchange.invalidate();
                Err(err)
            }
        }
    }

    fn step(&mut self, meta: Option<String>, body: Vec<u8>) -> Result<Option<String>, HostTag> {
        if let Some(meta) = meta {
            let version = self
                .active
                .as_ref()
                .map_or(velme_sema::LanguageVersion::DEFAULT, |a| a.draft.host.program.version());
            if let Some(provider) = self.exchange.handle(meta.as_bytes(), body, version)?
                && let Some(active) = &mut self.active
            {
                let provider_options = provider.options().clone();
                active.task = Some(active.draft.run(provider, provider_options)?);
            }
        }
        self.exchange.tick();
        if let Some(terminal) = self.exchange.take_terminal() {
            self.active = None;
            return terminal.metadata().map(Some);
        }
        if self.exchange.is_idle() {
            self.active = None;
            return Ok(None);
        }
        let Some(active) = &mut self.active else {
            return Ok(None);
        };
        let Some(task) = &mut active.task else {
            return Ok(None);
        };
        let polled = task.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        if let Some(terminal) = self.exchange.take_terminal() {
            self.active = None;
            return terminal.metadata().map(Some);
        }
        let scope = active.disclosure.scope.clone();
        let build_id = active.disclosure.build;
        match polled {
            Poll::Ready(Ok(BuildOutcome::Published { payload, committed })) => {
                active.task = None;
                self.active = None;
                if !self.exchange.finish(build_id, &scope) {
                    self.exchange.discard_unpublishable(build_id);
                    return self.exchange.take_terminal().map(|t| t.metadata()).transpose();
                }
                self.session.store_cache(committed);
                self.published = Some(payload);
            }
            Poll::Ready(Ok(BuildOutcome::Failed(payload))) => {
                active.task = None;
                self.active = None;
                self.exchange.discard_unpublishable(build_id);
                self.published = Some(payload);
            }
            Poll::Ready(Err(tag)) => {
                active.task = None;
                self.active = None;
                self.exchange.discard_unpublishable(build_id);
                return Err(tag);
            }
            Poll::Pending => {
                if let Some(out) = self.exchange.dispatch(&scope) {
                    self.outbound_body = out.body.to_vec();
                    return out.metadata().map(Some);
                }
            }
        }
        if let Some(terminal) = self.exchange.take_terminal() {
            self.active = None;
            return terminal.metadata().map(Some);
        }
        Ok(None)
    }
}

#[wasm_bindgen]
impl ProviderPort {
    /// Bind once on a fresh dedicated port against the verified release id (R-SEC-22).
    #[wasm_bindgen(constructor)]
    pub fn new(release: &str, bind_meta: &str) -> Result<ProviderPort, String> {
        let exchange = ProviderExchange::bind(release, bind_meta.as_bytes(), Arc::new(Host)).map_err(tag)?;
        Ok(Self {
            exchange,
            session: BuildSession::new(),
            active: None,
            outbound_body: Vec::new(),
            published: None,
        })
    }

    /// Admit a project frame, dry-run to capture the exact first request, and issue one disclosure.
    pub fn begin_build(&mut self, release: &str, settings: &str, bytes: &[u8]) -> Result<String, String> {
        self.start_build(release, settings, bytes).map_err(tag)
    }

    /// Deliver one incoming dedicated-port frame or service a deadline tick.
    pub fn receive_port(&mut self, meta: Option<String>, body: Vec<u8>) -> Result<Option<String>, String> {
        self.step(meta, body).map_err(tag)
    }

    /// Consume the binary body paired with the most recent outbound `dispatch`.
    pub fn take_body(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.outbound_body)
    }

    /// Consume the completed build result once.
    pub fn take_result(&mut self) -> Option<String> {
        self.published.take()
    }

    /// Discard any undisclosed or active local build state after a Worker-side failure (e.g. memory limit).
    pub fn invalidate(&mut self) {
        self.active = None;
        self.outbound_body.clear();
        self.published = None;
        self.exchange.invalidate();
        let _ = self.exchange.take_terminal();
    }

    /// Whether no disclosure or active build remains on this port.
    pub fn is_idle(&self) -> bool {
        self.active.is_none() && self.exchange.is_idle()
    }

    /// Milliseconds until the next deadline or backoff wake, or `-1` when idle.
    pub fn next_wake_ms(&self) -> f64 {
        let Some(at) = self.exchange.tick() else {
            return -1.0;
        };
        let now = Host.now();
        at.saturating_sub(now).as_secs_f64() * 1000.0
    }

    /// Volatile R-SYNTH-23 summaries retained on this port (safe codes, attempt counts and timing only).
    pub fn summaries(&self) -> String {
        let list: Vec<SummaryJson> = self
            .exchange
            .summaries()
            .into_iter()
            .map(|s| SummaryJson {
                code: s.code.as_str(),
                attempts: s.attempts,
                elapsed_ms: s.elapsed.as_millis(),
            })
            .collect();
        serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_owned())
    }
}
