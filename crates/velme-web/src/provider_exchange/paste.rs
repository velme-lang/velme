//! Port-free manual paste build exchange for the build Worker (D-304, R-WEB-13).
//! Reuses `velme_synth::paste` for prompt rendering, candidate extraction, screened retry feedback
//! and `paste/manual` provenance. Never opens `velme-web/1`, touches a key or invokes Fetch.

use std::future::poll_fn;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use velme_ir::{Fingerprint, ValidIr};
use velme_runtime_core::artifact::{Artifact, Manifest};
use velme_runtime_core::lock::{Lock, LockError};
use velme_runtime_core::store::{
    ArtifactReader, BuildStore, LoadError, PublishError, StoreError, ValidationReservation,
};
use velme_synth::paste::{MAX_REPLY, Paste};
use velme_synth::{
    Called, FailedCheck, Identity, ProviderError, SynthBackend, SynthLimits, SynthOptions, SynthProvider, SynthReply,
    SynthRequest,
};

use crate::HostTag;

const DATA_DISCLOSURE: &str = "plan, types, checks and examples";
const PASTE_NOTICE: &str =
    "You control where you paste this prompt. Third-party assistants may charge you or retain what you paste.";

/// Parse a canonical unsigned decimal 64-bit integer string (no leading zeros except `"0"`).
pub fn parse_decimal_u64(s: &str) -> Result<u64, HostTag> {
    crate::fence::canonical_u64(s).ok_or(HostTag::MalformedProtocol)
}

/// Host-visible paste prompt emitted by the build Worker for one goal attempt (D-304, R-WEB-13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PastePrompt {
    /// Worker-local paste session id (canonical decimal u64).
    pub session: String,
    /// Single-use exchange id for this prompt (canonical decimal u64).
    pub exchange: String,
    /// Source revision bound to this prompt (canonical decimal u64).
    pub revision: String,
    /// Lock generation bound to this prompt (canonical decimal u64).
    pub lock_generation: String,
    /// Current goal name.
    pub goal: String,
    /// Synthesis/recipe key for this goal.
    pub key: String,
    /// Zero-based attempt number (0 = initial, >= 1 = retry).
    pub attempt: u32,
    /// One-based index of this goal in the build scope.
    pub goal_index: usize,
    /// Total number of goals in scope for this paste build.
    pub goal_total: usize,
    /// Goals already verified in this pending multi-goal build.
    pub verified_goals: Vec<String>,
    /// All goals in dependency order needing build in this session.
    pub goals_in_scope: Vec<String>,
    /// Copyable prompt text (identical to native `velme build --provider paste`).
    pub prompt_text: String,
    /// Byte length of `prompt_text`.
    pub prompt_bytes: usize,
    /// Screened retry diagnostic codes/locations (empty on attempt 0).
    pub feedback: String,
    /// The check the attempt before this one broke, if that is why it failed. It is for the page: the prompt doesn't hold
    /// it (R-WEB-21).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_check: Option<FailedCheck>,
    /// Classes of data disclosed in the prompt (R-WEB-11).
    pub data: &'static str,
    /// Third-party cost and retention notice (R-WEB-11, RFC 0008 §4).
    pub notice: &'static str,
    /// Maximum accepted reply size in bytes (128 KiB).
    pub max_reply_bytes: usize,
}

/// Control submission for one pending paste exchange (D-304).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PasteSubmission {
    /// Worker-local paste session id (canonical decimal u64).
    pub session: String,
    /// Single-use exchange id echoed from `PastePrompt` (canonical decimal u64).
    pub exchange: String,
    /// Source revision echoed from `PastePrompt` (canonical decimal u64).
    pub revision: String,
    /// Lock generation echoed from `PastePrompt` (canonical decimal u64).
    pub lock_generation: String,
    /// Goal name echoed from `PastePrompt`.
    pub goal: String,
    /// Synthesis/recipe key echoed from `PastePrompt`.
    pub key: String,
    /// Zero-based attempt echoed from `PastePrompt`.
    pub attempt: u32,
}

enum PastePhase {
    Idle,
    Awaiting {
        prompt: Box<PastePrompt>,
        waker: Option<Waker>,
    },
    Submitted(Vec<u8>),
    Cancelled,
}

struct PasteState {
    session: u64,
    revision: u64,
    lock_generation: u64,
    exchange_seq: u64,
    goals_in_scope: Vec<String>,
    verified_goals: Vec<String>,
    current_goal: Option<String>,
    failed_check: Option<FailedCheck>,
    phase: PastePhase,
}

impl PasteState {
    fn lock_or_recover(mutex: &Mutex<Self>) -> MutexGuard<'_, Self> {
        mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Worker-owned state for one manual paste build session (D-304).
#[derive(Clone)]
pub struct PasteExchange {
    state: Arc<Mutex<PasteState>>,
}

impl PasteExchange {
    /// Create a fresh paste exchange bound to `(session, revision, lock_generation)` and its goals.
    pub fn new(session: u64, revision: u64, lock_generation: u64, goals_in_scope: Vec<String>) -> Self {
        Self {
            state: Arc::new(Mutex::new(PasteState {
                session,
                revision,
                lock_generation,
                exchange_seq: 0,
                goals_in_scope,
                verified_goals: Vec::new(),
                current_goal: None,
                failed_check: None,
                phase: PastePhase::Idle,
            })),
        }
    }

    /// Session id for this paste build.
    pub fn session_id(&self) -> u64 {
        PasteState::lock_or_recover(&self.state).session
    }

    /// Return the currently pending prompt awaiting a manual reply, if any.
    pub fn pending_prompt(&self) -> Option<PastePrompt> {
        let state = PasteState::lock_or_recover(&self.state);
        match &state.phase {
            PastePhase::Awaiting { prompt, .. } => Some((**prompt).clone()),
            _ => None,
        }
    }

    /// Validate all bindings before candidate extraction and deliver one reply to the pending exchange.
    /// Stale, mismatched or duplicate submissions are refused with `HostTag::StaleHandle` without
    /// consuming or altering the active prompt.
    pub fn submit(&self, submission: &PasteSubmission, reply: Vec<u8>) -> Result<(), HostTag> {
        let sub_session = parse_decimal_u64(&submission.session)?;
        let sub_exchange = parse_decimal_u64(&submission.exchange)?;
        let sub_revision = parse_decimal_u64(&submission.revision)?;
        let sub_lock_gen = parse_decimal_u64(&submission.lock_generation)?;

        let mut state = PasteState::lock_or_recover(&self.state);
        let matches = match &state.phase {
            PastePhase::Awaiting { prompt, .. } => {
                parse_decimal_u64(&prompt.session).ok() == Some(sub_session)
                    && parse_decimal_u64(&prompt.exchange).ok() == Some(sub_exchange)
                    && parse_decimal_u64(&prompt.revision).ok() == Some(sub_revision)
                    && parse_decimal_u64(&prompt.lock_generation).ok() == Some(sub_lock_gen)
                    && prompt.goal == submission.goal
                    && prompt.key == submission.key
                    && prompt.attempt == submission.attempt
            }
            _ => false,
        };
        if !matches {
            return Err(HostTag::StaleHandle);
        }
        let prev = std::mem::replace(&mut state.phase, PastePhase::Submitted(reply));
        drop(state);
        if let PastePhase::Awaiting { waker: Some(waker), .. } = prev {
            waker.wake();
        }
        Ok(())
    }

    /// Cancel this session, discarding any pending exchange.
    pub fn cancel(&self) {
        let mut state = PasteState::lock_or_recover(&self.state);
        let prev = std::mem::replace(&mut state.phase, PastePhase::Cancelled);
        drop(state);
        if let PastePhase::Awaiting { waker: Some(waker), .. } = prev {
            waker.wake();
        }
    }

    /// Record a goal whose staged artifact passed verification (called from `BuildStore::stage`).
    pub fn mark_verified(&self, goal: &str) {
        let mut state = PasteState::lock_or_recover(&self.state);
        if state.current_goal.as_deref() == Some(goal) && !state.verified_goals.iter().any(|g| g == goal) {
            state.verified_goals.push(goal.to_owned());
        }
    }

    /// Wrap a `BuildStore` so only goals that reach `stage` (i.e. verified `Status::Built`) are
    /// recorded in `verified_goals` (P7p2b review finding 3).
    pub fn wrap_store<S: BuildStore>(&self, inner: S) -> PasteBuildStore<S> {
        PasteBuildStore {
            inner,
            exchange: self.clone(),
        }
    }

    /// Create the async `SynthBackend` / `SynthProvider` bound to this exchange.
    pub fn provider(&self, options: SynthOptions) -> BrowserPaste {
        BrowserPaste {
            paste: Paste::new(options, |_| None),
            exchange: self.clone(),
        }
    }
}

/// `BuildStore` wrapper that records verified goals into `PasteExchange` only when staged.
pub struct PasteBuildStore<S> {
    inner: S,
    exchange: PasteExchange,
}

impl<S: ArtifactReader> ArtifactReader for PasteBuildStore<S> {
    fn reserve_validation(&self, id: Fingerprint) -> Result<Option<Box<dyn ValidationReservation + '_>>, LoadError> {
        self.inner.reserve_validation(id)
    }

    fn get(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        self.inner.get(id)
    }

    fn get_for_staleness(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        self.inner.get_for_staleness(id)
    }

    fn manifest(&self, id: Fingerprint) -> Result<Manifest, LoadError> {
        self.inner.manifest(id)
    }
}

impl<S: BuildStore> BuildStore for PasteBuildStore<S> {
    type Rejection = S::Rejection;

    fn lock(&self) -> Result<Option<Lock>, LockError> {
        self.inner.lock()
    }

    fn candidates(&self, key: Fingerprint) -> Vec<Fingerprint> {
        self.inner.candidates(key)
    }

    fn touch(&self, id: Fingerprint) {
        self.inner.touch(id);
    }

    fn stage(&mut self, manifest: &Manifest, ir: &ValidIr) -> Result<Fingerprint, StoreError> {
        let id = self.inner.stage(manifest, ir)?;
        self.exchange.mark_verified(&manifest.goal);
        Ok(id)
    }

    fn publish(&mut self, lock: &Lock, changed: bool, successful: bool) -> Result<bool, PublishError<Self::Rejection>> {
        self.inner.publish(lock, changed, successful)
    }
}

/// Async paste provider bridging `velme_synth::paste::Paste` into the build Worker's `build::build`.
#[derive(Clone)]
pub struct BrowserPaste {
    paste: Paste,
    exchange: PasteExchange,
}

impl BrowserPaste {
    /// Normalized synthesis options (`reply_format = Notation`) to pass into `BuildInput`.
    pub fn options(&self) -> &SynthOptions {
        self.paste.options()
    }
}

#[async_trait]
impl SynthBackend for BrowserPaste {
    async fn identify(&self) -> Result<Identity, ProviderError> {
        self.paste.identify().await
    }

    async fn identify_for_language(&self, version: velme_sema::LanguageVersion) -> Result<Identity, ProviderError> {
        self.paste.identify_for_language(version).await
    }

    fn open(&self, identity: &Identity) -> Result<Box<dyn SynthProvider>, ProviderError> {
        Ok(Box::new(Self {
            paste: self.paste.for_identity(identity)?,
            exchange: self.exchange.clone(),
        }))
    }
}

#[async_trait]
impl SynthProvider for BrowserPaste {
    fn id(&self) -> &str {
        self.paste.id()
    }

    fn attempt_failed(&self, check: Option<&FailedCheck>) {
        PasteState::lock_or_recover(&self.exchange.state).failed_check = check.cloned();
    }

    fn model(&self) -> &str {
        self.paste.model()
    }

    fn input_version(&self) -> &str {
        self.paste.input_version()
    }

    async fn complete(&self, request: &SynthRequest, limits: &SynthLimits) -> Result<SynthReply, ProviderError> {
        self.call_with_size(request, limits).await.0.result
    }

    async fn call_with_size(&self, request: &SynthRequest, limits: &SynthLimits) -> (Called, Option<usize>) {
        let prompt = match self.paste.render(request, limits) {
            Ok(prompt) => prompt,
            Err(err) => {
                return (
                    Called {
                        result: Err(err),
                        seen: None,
                    },
                    None,
                );
            }
        };
        let prompt_text = prompt.copy_text();
        let prompt_bytes = prompt_text.len();
        let feedback = prompt.feedback.to_string();

        let registered = {
            let mut state = PasteState::lock_or_recover(&self.exchange.state);
            if matches!(state.phase, PastePhase::Cancelled) {
                Err(ProviderError::Pending(String::new()))
            } else if let Some(next_exchange) = state.exchange_seq.checked_add(1) {
                state.exchange_seq = next_exchange;
                state.current_goal = Some(prompt.goal.clone());
                let goal_index = state
                    .goals_in_scope
                    .iter()
                    .position(|g| g == &prompt.goal)
                    .map_or(state.verified_goals.len() + 1, |idx| idx + 1);
                let goal_total = state.goals_in_scope.len().max(goal_index);
                let wire_prompt = PastePrompt {
                    session: state.session.to_string(),
                    exchange: next_exchange.to_string(),
                    revision: state.revision.to_string(),
                    lock_generation: state.lock_generation.to_string(),
                    goal: prompt.goal,
                    key: prompt.key,
                    attempt: prompt.attempt,
                    goal_index,
                    goal_total,
                    verified_goals: state.verified_goals.clone(),
                    goals_in_scope: state.goals_in_scope.clone(),
                    prompt_text,
                    prompt_bytes,
                    feedback,
                    failed_check: state.failed_check.take(),
                    data: DATA_DISCLOSURE,
                    notice: PASTE_NOTICE,
                    max_reply_bytes: MAX_REPLY,
                };
                state.phase = PastePhase::Awaiting {
                    prompt: Box::new(wire_prompt),
                    waker: None,
                };
                Ok(())
            } else {
                Err(ProviderError::Internal("paste exchange id overflow".into()))
            }
        };
        if let Err(err) = registered {
            return (
                Called {
                    result: Err(err),
                    seen: None,
                },
                None,
            );
        }

        let bytes = poll_fn(|cx| {
            let mut state = PasteState::lock_or_recover(&self.exchange.state);
            match &mut state.phase {
                PastePhase::Submitted(_) => {
                    let PastePhase::Submitted(bytes) = std::mem::replace(&mut state.phase, PastePhase::Idle) else {
                        return Poll::Ready(Err(ProviderError::Pending(String::new())));
                    };
                    Poll::Ready(Ok(bytes))
                }
                PastePhase::Awaiting { waker, .. } => {
                    *waker = Some(cx.waker().clone());
                    Poll::Pending
                }
                PastePhase::Cancelled | PastePhase::Idle => Poll::Ready(Err(ProviderError::Pending(String::new()))),
            }
        })
        .await;

        let Ok(bytes) = bytes else {
            return (
                Called {
                    result: Err(ProviderError::Pending(String::new())),
                    seen: None,
                },
                None,
            );
        };
        let received = Some(bytes.len());
        let result = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| velme_synth::paste::extract_for(text, velme_ir::ReservedKeys::for_ir(&request.ir_version)))
            .ok_or(ProviderError::Malformed(None))
            .map(|reply_json| SynthReply {
                reply_json,
                usage: Default::default(),
                latency: Default::default(),
                meta: Default::default(),
            });
        (Called { result, seen: None }, received)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Waker};
    use std::time::Duration;
    use velme_builtins::Value;
    use velme_diagnostics::Diagnostic;
    use velme_runtime_core::{
        Registry,
        build::{self, BuildInput, Invocation, LogGoal, Mode, Status, SynthesisTiming, VerificationHost},
        lock::Lock,
        memory::MemoryStore,
        sched::Options,
        store::ArtifactReader,
        verification,
        wave::SerialWaveExecutor,
    };
    use velme_sema::hir::{GoalId, Program};
    use velme_synth::{CallRecord, CheckMeter, MonotonicClock, Sleeper, TestInput, VerificationEffects, WallClock};

    const TWO_GOAL_SOURCE: &str = "\
language: velme/0.3

goal Double(x: Number) -> Number:
    plan: \"Multiply x by 2.\"
    check:
        - result == x * 2

goal AddOne(x: Number) -> Number:
    plan: \"Add 1 to x.\"
    check:
        - result == x + 1

goal Main(x: Number) -> Number:
    call:
        doubled = Double(x)
        result = AddOne(doubled)
    plan: \"Double x, then add one.\"
    examples:
        - Main(4) == 9
";

    #[derive(Debug)]
    struct TestClock;
    impl WallClock for TestClock {
        fn unix_millis(&self) -> i64 {
            1_700_000_000_000
        }
    }
    impl MonotonicClock for TestClock {
        fn monotonic(&self) -> Duration {
            Duration::ZERO
        }
    }
    #[async_trait]
    impl Sleeper for TestClock {
        async fn sleep(&self, _: Duration) {}
    }

    struct TestHost {
        program: Arc<Program>,
        source: String,
        file: String,
        options: Options,
    }

    impl VerificationHost for TestHost {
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
            Ok(())
        }
    }

    fn make_host(source: &str) -> TestHost {
        let project = crate::project::Project {
            path: b"two_goals.velme",
            source: source.as_bytes(),
            lock: None,
            config: None,
            artifacts: &[],
        };
        let held = crate::project::Working {
            outer: None,
            retained: source.len(),
        };
        let prepared = crate::project::Admitted::new(project, None, held, source.len())
            .expect("admit")
            .prepare(true);
        assert!(prepared.diagnostics.is_empty(), "sema: {:?}", prepared.diagnostics);
        let program = prepared.program.expect("program");
        let clock = Arc::new(crate::ZeroClock);
        TestHost {
            program: Arc::new(program),
            source: source.to_owned(),
            file: "two_goals.velme".to_owned(),
            options: Options::new(clock.clone(), clock.clone(), clock),
        }
    }

    fn poll_once<F: Future>(fut: &mut Pin<Box<F>>) -> Poll<F::Output> {
        fut.as_mut().poll(&mut Context::from_waker(Waker::noop()))
    }

    fn submission_for(p: &PastePrompt) -> PasteSubmission {
        PasteSubmission {
            session: p.session.clone(),
            exchange: p.exchange.clone(),
            revision: p.revision.clone(),
            lock_generation: p.lock_generation.clone(),
            goal: p.goal.clone(),
            key: p.key.clone(),
            attempt: p.attempt,
        }
    }

    /// The build result of a goal that ends failed has the check its last such attempt broke, whatever came after it.
    #[test]
    fn ac_web_21_a_failed_goal_shows_the_check_it_broke_last() {
        let ends = |replies: [&[u8]; 3]| {
            let host = make_host(TWO_GOAL_SOURCE);
            let options = SynthOptions {
                max_retries: 2,
                stop_on_repeat: false,
                ..SynthOptions::default()
            };
            let store = MemoryStore::restore(1, None, std::iter::empty::<(_, &[u8])>()).unwrap();
            let exchange = PasteExchange::new(1, 1, 0, vec!["Double".into(), "AddOne".into()]);
            let provider = exchange.provider(options);
            let input = BuildInput {
                program: &host.program,
                source: &host.source,
                file: &host.file,
                mode: Mode::Build,
                backend: Some(&provider),
                options: provider.options().clone(),
            };
            let clock = Arc::new(TestClock);
            let timing = SynthesisTiming {
                wall: clock.clone(),
                monotonic: clock.clone(),
                sleeper: clock,
            };
            let mut noop = || {};
            let tx = exchange.wrap_store(store.begin(1).unwrap());
            let mut fut = Box::pin(build::build(&input, tx, &host, timing, &mut noop));
            let mut shown = Vec::new();
            for reply in replies {
                assert!(poll_once(&mut fut).is_pending());
                let prompt = exchange.pending_prompt().expect("a prompt");
                assert_eq!(prompt.goal, "Double");
                exchange
                    .submit(&submission_for(&prompt), reply.to_vec())
                    .expect("submitted");
                shown.push(prompt.failed_check.is_some());
            }
            // The next goal's first prompt has nothing of the goal that failed.
            if poll_once(&mut fut).is_pending() {
                let prompt = exchange.pending_prompt().expect("a prompt");
                assert_eq!((prompt.goal.as_str(), prompt.failed_check.is_none()), ("AddOne", true));
                exchange
                    .submit(&submission_for(&prompt), br#"{"body":"return x + 1"}"#.to_vec())
                    .expect("submitted");
            }
            let Poll::Ready(Ok((report, _))) = poll_once(&mut fut) else {
                panic!("expected a finished build");
            };
            let goal = report
                .goals
                .into_iter()
                .find(|goal| goal.goal == "Double")
                .expect("Double");
            assert_eq!(goal.status, Status::Failed);
            (shown, summary(&goal, &host))
        };
        let (wrong, broken) = (br#"{"body":"return x * 3"}"#, br#"{"body":"return y"}"#);
        let (shown, failed) = ends([wrong, broken, broken]);
        assert_eq!(shown, [false, true, false]);
        assert_eq!(failed["failed_check"], broken_double(&failed));
        let none = serde_json::json!({"goal": "Double", "status": "failed", "source": null});
        assert_eq!(ends([broken, broken, broken]), (vec![false; 3], none));
    }

    /// What the page gets of `goal` in the build result (finding 3).
    fn summary(goal: &build::GoalOutcome, host: &TestHost) -> serde_json::Value {
        let goals = super::super::goals::goal_summaries(std::slice::from_ref(goal), &host.program, &host.source);
        serde_json::to_value(&goals[0]).expect("JSON")
    }

    /// The failed check of `x * 3` for `Double`, whose generated input is the one `goal` shows.
    fn broken_double(goal: &serde_json::Value) -> serde_json::Value {
        let inputs = goal["failed_check"]["inputs"]
            .as_str()
            .expect("the inputs as JSON text");
        let x = serde_json::from_str::<serde_json::Value>(inputs).expect("JSON")["x"]
            .as_i64()
            .expect("a small number");
        assert_ne!(x, 0);
        serde_json::json!({
            "goal": "Double", "check": 0, "inputs": inputs, "result": (x * 3).to_string(), "generated": true,
        })
    }

    /// Finding 3: a direct provider's build that ends on a false check has it in its result too.
    #[test]
    fn ac_web_21_a_direct_build_shows_the_check_it_broke() {
        use super::super::{Limits, ProviderExchange, Scope, Screened, Tuple};

        let host = make_host(TWO_GOAL_SOURCE);
        let scope = Scope {
            tuple: Tuple::Haiku,
            revision: 1,
            key_generation: 1,
            options: SynthOptions {
                max_retries: 0,
                ..SynthOptions::default()
            },
            ceiling: Limits::default(),
        };
        let mut exchange = ProviderExchange::new(1, Arc::new(crate::ZeroClock));
        let shown = exchange.disclose(scope.clone()).expect("disclosed");
        let provider = exchange.authorize(shown, host.program.version()).expect("authorized");
        let input = BuildInput {
            program: &host.program,
            source: &host.source,
            file: &host.file,
            mode: Mode::Build,
            backend: Some(&provider),
            options: provider.options().clone(),
        };
        let clock = Arc::new(TestClock);
        let timing = SynthesisTiming {
            wall: clock.clone(),
            monotonic: clock.clone(),
            sleeper: clock,
        };
        let store = MemoryStore::restore(1, None, std::iter::empty::<(_, &[u8])>()).unwrap();
        let mut noop = || {};
        let mut fut = Box::pin(build::build(&input, store.begin(1).unwrap(), &host, timing, &mut noop));
        let mut sent = 0;
        let report = loop {
            if let Poll::Ready(done) = poll_once(&mut fut) {
                break done.expect("a report").0;
            }
            let message = exchange.dispatch(&scope).expect("a request");
            sent += 1;
            // Wrong for both goals.
            let reply = br#"{"stop_reason":"tool_use","content":[{"type":"tool_use","name":"write_goal","input":{"body":"return x * 3"}}],"usage":{"input_tokens":1,"output_tokens":1}}"#;
            exchange.receive(message.id, Screened::Success(reply.to_vec()));
        };
        assert_eq!(sent, 2);
        let goal = report.goals.iter().find(|goal| goal.goal == "Double").expect("Double");
        let failed = summary(goal, &host);
        assert_eq!(failed["failed_check"], broken_double(&failed));
    }

    #[test]
    fn browser_paste_opens_the_recipe_selected_for_the_file() {
        let exchange = PasteExchange::new(7, 1, 0, vec!["Double".into()]);
        let provider = exchange.provider(SynthOptions::default());
        for (language, grammar) in [
            (velme_sema::LanguageVersion::V05, "7"),
            (velme_sema::LanguageVersion::V06, "8"),
        ] {
            let Poll::Ready(Ok(identity)) = poll_once(&mut Box::pin(provider.identify_for_language(language))) else {
                panic!("paste has a local identity")
            };
            assert!(identity.input_version.ends_with(&format!("notation@{grammar}")));
            assert_eq!(
                provider.open(&identity).unwrap().input_version(),
                identity.input_version
            );
        }
    }

    #[test]
    fn golden_browser_paste_matches_native_initial_and_retry_prompts() {
        let host = make_host(TWO_GOAL_SOURCE);
        let options = SynthOptions::default();

        // 1. Capture native `velme build --provider paste` initial and retry prompt bytes for Double.
        let native_prompts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let captured = native_prompts.clone();
        let native_paste = Paste::new(options.clone(), move |prompt| {
            let mut list = captured.lock().unwrap();
            list.push(prompt.copy_text());
            if list.len() == 1 {
                // Wrong implementation triggers VL0502 verification failure and retry prompt.
                Some(br#"{"body":"return x * 3"}"#.to_vec())
            } else {
                None
            }
        });
        let native_store = MemoryStore::restore(1, None, std::iter::empty::<(_, &[u8])>()).unwrap();
        let native_tx = native_store.begin(1).unwrap();
        let native_input = BuildInput {
            program: &host.program,
            source: &host.source,
            file: &host.file,
            mode: Mode::Build,
            backend: Some(&native_paste),
            options: native_paste.options().clone(),
        };
        let clock = Arc::new(TestClock);
        let timing = SynthesisTiming {
            wall: clock.clone(),
            monotonic: clock.clone(),
            sleeper: clock.clone(),
        };
        let mut noop = || {};
        let mut native_fut = Box::pin(build::build(&native_input, native_tx, &host, timing, &mut noop));
        assert!(matches!(poll_once(&mut native_fut), Poll::Ready(Ok(_))));
        let native_captured = native_prompts.lock().unwrap().clone();
        assert_eq!(
            native_captured.len(),
            3,
            "expected Double initial, Double retry, AddOne initial"
        );

        // 2. Run BrowserPaste on the exact same program, verify initial & retry prompt bytes match byte-for-byte,
        //    exercise stale/duplicate submission refusal, and finish both goals into one published generation.
        let store = MemoryStore::restore(1, None, std::iter::empty::<(_, &[u8])>()).unwrap();
        let tx = store.begin(1).unwrap();
        let exchange = PasteExchange::new(7, 1, 0, vec!["Double".into(), "AddOne".into()]);
        let provider = exchange.provider(options);
        let input = BuildInput {
            program: &host.program,
            source: &host.source,
            file: &host.file,
            mode: Mode::Build,
            backend: Some(&provider),
            options: provider.options().clone(),
        };
        let timing = SynthesisTiming {
            wall: clock.clone(),
            monotonic: clock.clone(),
            sleeper: clock,
        };
        let mut noop = || {};
        let mut fut = Box::pin(build::build(&input, exchange.wrap_store(tx), &host, timing, &mut noop));

        assert!(poll_once(&mut fut).is_pending());
        let p0 = exchange.pending_prompt().expect("initial prompt for Double");
        assert_eq!(p0.goal, "Double");
        assert_eq!(p0.attempt, 0);
        assert_eq!(p0.goal_index, 1);
        assert_eq!(p0.goal_total, 2);
        assert!(p0.feedback.is_empty());
        assert!(p0.failed_check.is_none());
        assert_eq!(p0.prompt_text.as_bytes(), native_captured[0].as_bytes());

        // Mismatched bindings are refused before validation and keep p0 resumable.
        let mut bad_rev = submission_for(&p0);
        bad_rev.revision = "2".into();
        assert_eq!(
            exchange.submit(&bad_rev, b"ignored".to_vec()),
            Err(HostTag::StaleHandle)
        );
        let mut bad_lock = submission_for(&p0);
        bad_lock.lock_generation = "1".into();
        assert_eq!(
            exchange.submit(&bad_lock, b"ignored".to_vec()),
            Err(HostTag::StaleHandle)
        );
        let mut bad_goal = submission_for(&p0);
        bad_goal.goal = "AddOne".into();
        assert_eq!(
            exchange.submit(&bad_goal, b"ignored".to_vec()),
            Err(HostTag::StaleHandle)
        );
        let mut bad_key = submission_for(&p0);
        bad_key.key = "b3:0000".into();
        assert_eq!(
            exchange.submit(&bad_key, b"ignored".to_vec()),
            Err(HostTag::StaleHandle)
        );
        let mut bad_attempt = submission_for(&p0);
        bad_attempt.attempt = 1;
        assert_eq!(
            exchange.submit(&bad_attempt, b"ignored".to_vec()),
            Err(HostTag::StaleHandle)
        );

        // Submit wrong body -> triggers retry prompt for Double with VL0502 feedback.
        let sub0 = submission_for(&p0);
        exchange
            .submit(&sub0, br#"{"body":"return x * 3"}"#.to_vec())
            .expect("accept attempt 0");
        // Duplicate submission of attempt 0 before polling is refused.
        assert_eq!(
            exchange.submit(&sub0, br#"{"body":"return x * 2"}"#.to_vec()),
            Err(HostTag::StaleHandle)
        );

        assert!(poll_once(&mut fut).is_pending());
        let p1 = exchange.pending_prompt().expect("retry prompt for Double");
        assert_eq!(p1.goal, "Double");
        assert_eq!(p1.attempt, 1);
        assert_eq!(p1.feedback, "VL0503");
        assert!(
            !p1.prompt_text.contains("x * 3"),
            "protected candidate must stay out of retry prompt"
        );
        assert_eq!(p1.prompt_text.as_bytes(), native_captured[1].as_bytes());
        // The page also gets the check that was false, as data beside the unchanged prompt (R-WEB-21).
        let failed = p1.failed_check.as_ref().expect("the failed check");
        assert_eq!(
            (failed.goal.as_str(), failed.check, failed.generated),
            ("Double", 0, true)
        );
        let number = |text: &str| text.parse::<f64>().expect("a number");
        let x = failed
            .inputs
            .strip_prefix(r#"{"x":"#)
            .and_then(|text| text.strip_suffix('}'));
        assert_eq!(number(&failed.result), 3.0 * number(x.expect("x")));
        // Duplicate/stale submission of attempt 0 after retry prompt is still refused.
        assert_eq!(
            exchange.submit(&sub0, br#"{"body":"return x * 2"}"#.to_vec()),
            Err(HostTag::StaleHandle)
        );

        // Submit valid fenced reply for Double -> advances to AddOne (goal 2 of 2).
        exchange
            .submit(
                &submission_for(&p1),
                b"Here you go:\n```json\n{\"body\":\"return x * 2\"}\n```\n".to_vec(),
            )
            .expect("accept Double retry");
        assert!(poll_once(&mut fut).is_pending());
        let p2 = exchange.pending_prompt().expect("prompt for AddOne");
        assert_eq!(p2.goal, "AddOne");
        assert_eq!(p2.attempt, 0);
        assert_eq!(p2.goal_index, 2);
        assert_eq!(p2.goal_total, 2);
        assert_eq!(p2.verified_goals, vec!["Double".to_owned()]);
        assert!(p2.failed_check.is_none());
        assert_eq!(p2.prompt_text.as_bytes(), native_captured[2].as_bytes());
        // Lock is not published yet while AddOne is pending.
        assert!(store.lock().is_none());

        // Submit valid bare reply for AddOne -> publishes one generation with all goals (Double, AddOne, Main).
        exchange
            .submit(&submission_for(&p2), br#"{"body":"return x + 1"}"#.to_vec())
            .expect("accept AddOne");
        let Poll::Ready(Ok((report, _))) = poll_once(&mut fut) else {
            panic!("expected completed build");
        };
        assert!(report.goals.iter().all(|g| matches!(g.status, Status::Built(_))));
        let lock = store.lock().expect("published lock");
        assert_eq!(lock.entries.entries().len(), 3);
        let artifacts = store.snapshot();
        assert!(
            artifacts
                .iter()
                .any(|(_, text)| text.contains("\"paste\"") && text.contains("\"manual\"")),
            "published artifacts must record paste/manual provenance"
        );
    }

    #[test]
    fn paste_cancel_discards_staged_generation_and_publishes_nothing() {
        let host = make_host(TWO_GOAL_SOURCE);
        let store = MemoryStore::restore(1, None, std::iter::empty::<(_, &[u8])>()).unwrap();
        let tx = store.begin(1).unwrap();
        let exchange = PasteExchange::new(1, 1, 0, vec!["Double".into(), "AddOne".into()]);
        let provider = exchange.provider(SynthOptions::default());
        let input = BuildInput {
            program: &host.program,
            source: &host.source,
            file: &host.file,
            mode: Mode::Build,
            backend: Some(&provider),
            options: provider.options().clone(),
        };
        let clock = Arc::new(TestClock);
        let timing = SynthesisTiming {
            wall: clock.clone(),
            monotonic: clock.clone(),
            sleeper: clock,
        };
        let mut noop = || {};
        let mut fut = Box::pin(build::build(&input, exchange.wrap_store(tx), &host, timing, &mut noop));

        assert!(poll_once(&mut fut).is_pending());
        let p0 = exchange.pending_prompt().expect("Double prompt");
        exchange
            .submit(&submission_for(&p0), br#"{"body":"return x * 2"}"#.to_vec())
            .expect("verify Double");
        assert!(poll_once(&mut fut).is_pending());
        let p1 = exchange.pending_prompt().expect("AddOne prompt");
        assert_eq!(p1.goal, "AddOne");

        // Cancel during goal 2 of 2: staged Double entry is discarded and nothing is published.
        exchange.cancel();
        let Poll::Ready(Ok((report, _))) = poll_once(&mut fut) else {
            panic!("expected cancelled build to finish");
        };
        assert!(report.goals.iter().any(|g| !matches!(g.status, Status::Built(_))));
        assert!(
            store.lock().is_none(),
            "cancelled multi-goal paste must publish nothing"
        );
    }

    /// Regression test for P7p2b review finding 3: when a goal exhausts its attempts and fails,
    /// the next independent goal's prompt must NOT list the failed goal in `verified_goals`, and
    /// nothing is published when the build finishes.
    #[test]
    fn ac_web_03_failed_goal_not_marked_verified_finding_3() {
        let source = r#"language: velme/0.3

goal First(x: Number) -> Number:
    plan: "Multiply x by 2."
    check:
        - result == x * 2

goal Second(x: Number) -> Number:
    plan: "Add 1 to x."
    check:
        - result == x + 1
"#;
        let host = make_host(source);
        let store = MemoryStore::restore(1, None, std::iter::empty::<(_, &[u8])>()).unwrap();
        let tx = store.begin(1).expect("begin");
        let exchange = PasteExchange::new(1, 1, 0, vec!["First".into(), "Second".into()]);
        let backend = exchange.provider(SynthOptions::default());
        let input = BuildInput {
            program: &host.program,
            source: &host.source,
            file: &host.file,
            mode: Mode::Build,
            backend: Some(&backend),
            options: backend.options().clone(),
        };
        let clock = Arc::new(TestClock);
        let timing = SynthesisTiming {
            wall: clock.clone(),
            monotonic: clock.clone(),
            sleeper: clock,
        };
        let mut noop = || {};
        let mut fut = Box::pin(build::build(&input, exchange.wrap_store(tx), &host, timing, &mut noop));

        // Exhaust First's attempts with refused replies until the build moves on to Second.
        let mut first_attempts = 0u32;
        let p_second = loop {
            assert!(poll_once(&mut fut).is_pending());
            let p = exchange.pending_prompt().expect("prompt");
            if p.goal == "Second" {
                break p;
            }
            assert_eq!(p.goal, "First");
            assert_eq!(p.attempt, first_attempts);
            assert!(p.verified_goals.is_empty());
            first_attempts += 1;
            assert!(first_attempts <= 10, "First did not exhaust attempts");
            let wrong = format!(r#"{{"body":"return x * {}"}}"#, first_attempts + 10);
            exchange
                .submit(&submission_for(&p), wrong.into_bytes())
                .expect("submit refused reply");
        };
        assert!(first_attempts >= 2, "expected at least one retry before failing First");
        assert_eq!(p_second.goal, "Second");
        assert!(
            p_second.verified_goals.is_empty(),
            "failed goal First must not appear in verified_goals: {:?}",
            p_second.verified_goals
        );

        // Even after Second passes, the overall build fails and publishes nothing.
        exchange
            .submit(&submission_for(&p_second), br#"{"body":"return x + 1"}"#.to_vec())
            .expect("submit valid Second");
        let Poll::Ready(Ok((report, _))) = poll_once(&mut fut) else {
            panic!("expected build to complete");
        };
        assert!(
            report
                .goals
                .iter()
                .any(|g| g.goal == "First" && !matches!(g.status, Status::Built(_)))
        );
        assert!(
            report
                .goals
                .iter()
                .any(|g| g.goal == "Second" && matches!(g.status, Status::Built(_)))
        );
        assert!(store.lock().is_none(), "build with failed goal must publish nothing");
    }

    fn timing() -> SynthesisTiming {
        let clock = Arc::new(TestClock);
        SynthesisTiming {
            wall: clock.clone(),
            monotonic: clock.clone(),
            sleeper: clock,
        }
    }

    type Locked = (Lock, Vec<(Fingerprint, String)>);

    /// What `Draft::read` hands on from `locked`: the lock's text parsed and scoped to the file, stale entries included.
    fn restored(host: &TestHost, locked: Option<&Locked>) -> MemoryStore {
        let lock = locked.map(|(lock, _)| {
            let lock = Lock::parse(&lock.to_text()).expect("a lock");
            crate::provider_exchange::split_lock_for_file(lock, &host.file).0
        });
        let artifacts = locked.map_or(&[][..], |(_, artifacts)| artifacts);
        MemoryStore::restore(1, lock, artifacts.iter().map(|(id, text)| (*id, text.as_bytes()))).unwrap()
    }

    fn to_build(host: &TestHost, store: &MemoryStore) -> Vec<String> {
        let input = BuildInput {
            program: &host.program,
            source: &host.source,
            file: &host.file,
            mode: Mode::Build,
            backend: None,
            options: SynthOptions::default(),
        };
        crate::provider_exchange::scope::goals_to_build(&input, store, 1, host, timing()).expect("a list")
    }

    /// A paste build of `source` over `locked`, as `BuildSession::start_paste` puts it together. Each reply goes to the
    /// prompt `(goal, index, total)` named with it; the build must want no other.
    fn paste_build(source: &str, locked: Option<&Locked>, replies: &[(&str, usize, usize, &str)]) -> Locked {
        paste_built(source, locked, replies).0
    }

    /// [`paste_build`], with what the page gets of each goal.
    fn paste_built(
        source: &str,
        locked: Option<&Locked>,
        replies: &[(&str, usize, usize, &str)],
    ) -> (Locked, Vec<serde_json::Value>) {
        let host = make_host(source);
        let store = restored(&host, locked);
        let goals = to_build(&host, &store);
        let exchange = PasteExchange::new(1, 1, 0, goals.clone());
        let provider = exchange.provider(SynthOptions::default());
        let input = BuildInput {
            program: &host.program,
            source: &host.source,
            file: &host.file,
            mode: Mode::Build,
            backend: Some(&provider),
            options: provider.options().clone(),
        };
        let mut noop = || {};
        let tx = exchange.wrap_store(store.begin(1).expect("the list left the store free"));
        let mut fut = Box::pin(build::build(&input, tx, &host, timing(), &mut noop));
        for &(goal, index, total, body) in replies {
            assert!(poll_once(&mut fut).is_pending());
            let prompt = exchange.pending_prompt().expect("a prompt");
            assert_eq!(
                (&*prompt.goal, prompt.goal_index, prompt.goal_total),
                (goal, index, total)
            );
            assert_eq!(prompt.goals_in_scope, goals);
            let reply = serde_json::json!({"body": body}).to_string();
            exchange
                .submit(&submission_for(&prompt), reply.into_bytes())
                .expect("submitted");
        }
        let Poll::Ready(Ok((report, _))) = poll_once(&mut fut) else {
            panic!("the build waits for a reply: {:?}", exchange.pending_prompt());
        };
        let mut built = report.goals.iter().map(|g| g.status);
        assert!(built.all(|status| matches!(status, Status::Built(_))), "{report:?}");
        assert_eq!(report.summary.calls, replies.len());
        drop(fut);
        let shown = report.goals.iter().map(|goal| summary(goal, &host)).collect();
        ((store.lock().expect("a published lock"), store.snapshot()), shown)
    }

    const FIRST_REPLIES: [(&str, usize, usize, &str); 2] =
        [("Double", 1, 2, "return x * 2"), ("AddOne", 2, 2, "return x + 1")];

    #[test]
    fn paste_retries_the_same_rule_at_another_place() {
        paste_build(
            TWO_GOAL_SOURCE,
            None,
            &[
                ("Double", 1, 2, "return int(x)"),
                ("Double", 1, 2, "n = 1\nreturn float(x)"),
                FIRST_REPLIES[0],
                FIRST_REPLIES[1],
            ],
        );
    }

    /// `TWO_GOAL_SOURCE` with an example added to `Double` that `x * 2` satisfies.
    fn with_added_example() -> String {
        let check = "        - result == x * 2\n";
        assert!(TWO_GOAL_SOURCE.contains(check));
        TWO_GOAL_SOURCE.replace(check, &format!("{check}    examples:\n        - Double(5) == 10\n"))
    }

    /// D-386, R-ART-31: a paste build whose only change is an added example the locked goal satisfies ends verified
    /// without a prompt. It covers the lock's parsing and scoping, the store, the list of goals and the build; the frame
    /// `Draft::read` decodes and `BuildSession` itself exist only in the browser (review R2).
    #[test]
    fn a_paste_build_with_only_added_passing_examples_shows_no_prompt() {
        let first = paste_build(TWO_GOAL_SOURCE, None, &FIRST_REPLIES);
        let second = paste_build(&with_added_example(), Some(&first), &[]);
        let pin = |lock: &Lock| lock.entries.entry("two_goals.velme", "Double").expect("a pin").clone();
        assert_ne!(pin(&second.0).contract_key, pin(&first.0).contract_key);
        assert!(second.1.iter().any(|(id, _)| *id == pin(&second.0).artifact));
    }

    /// P14e1 review R1: a goal the recheck settles is not among those disclosed, so the first prompt is goal 1 of 1.
    /// Working the list out changes nothing in the store.
    #[test]
    fn p14e1_r1_a_rechecked_goal_is_not_in_the_goals_to_build() {
        let first = paste_build(TWO_GOAL_SOURCE, None, &FIRST_REPLIES);
        let text = with_added_example().replace("Add 1 to x.", "Add one to x.");
        let host = make_host(&text);
        let store = restored(&host, Some(&first));
        assert_eq!(to_build(&host, &store), ["AddOne"]);
        assert_eq!(store.lock().as_ref(), Some(&first.0));
        assert_eq!(store.snapshot(), first.1);
        paste_build(&text, Some(&first), &[("AddOne", 1, 1, "return x + 1")]);
    }

    /// The build result has each accepted goal's weak checks with their place, and an empty list when nothing is weak. A
    /// goal of a current lock has them too; a failed one has none (`ac_web_21_a_failed_goal_shows_the_check_it_broke_last`).
    #[test]
    fn ac_web_21_the_build_result_has_the_weak_checks() {
        let check = "        - result == x * 2\n";
        let weak = "(if x > 5 and x < 4 then result == 0)";
        let list = "every n in [x, x] has n == x";
        let source = TWO_GOAL_SOURCE.replace(
            check,
            &format!("{check}        - result == x + x and {weak}\n        - {list}\n"),
        );
        let (locked, goals) = paste_built(&source, None, &FIRST_REPLIES);
        let start = source.find(weak).expect("the part");
        let line = source[..start].lines().count();
        let found = serde_json::json!([{
            "kind": "condition_never_true",
            "span": {"start": start, "end": start + weak.len(), "line": line, "column": 31},
            "check": 1, "part": 1,
        }]);
        let empty = serde_json::json!([]);
        let shown =
            |goals: &[serde_json::Value]| -> Vec<_> { goals.iter().map(|goal| goal["weak_checks"].clone()).collect() };
        assert_eq!(shown(&goals), [found.clone(), empty.clone(), empty.clone()]);
        assert_eq!(
            shown(&paste_built(&source, Some(&locked), &[]).1),
            [found, empty.clone(), empty.clone()]
        );

        // A goal with neither a check nor an example: its name, and no place in a list of checks.
        let bare = TWO_GOAL_SOURCE.replace("    examples:\n        - Main(4) == 9\n", "");
        let start = bare.rfind("Main(").expect("the goal");
        let (_, goals) = paste_built(&bare, None, &FIRST_REPLIES);
        let whole = &shown(&goals)[2];
        assert_eq!(whole[0]["kind"], "no_check_or_example");
        assert_eq!(
            (&whole[0]["span"]["start"], whole[0].get("check")),
            (&start.into(), None)
        );
    }

    /// Everything else in the list is as a locked build has it: a failed recheck, a changed goal, and the planned callers
    /// of a goal with no build, though their own entries are current; never a wired goal.
    #[test]
    fn p14e1_r1_the_goals_to_build_include_the_callers_of_an_unbuilt_goal() {
        let source = format!(
            "{TWO_GOAL_SOURCE}\ngoal Total(x: Number) -> Number:\n    call:\n        d = Double(x)\n    plan: \"Add 3 to d.\"\n    check:\n        - result == d + 3\n"
        );
        let first = [
            ("Double", 1, 3, "return x * 2"),
            ("AddOne", 2, 3, "return x + 1"),
            ("Total", 3, 3, "return d + 3"),
        ];
        let first = paste_build(&source, None, &first);
        let list = |text: &str| {
            let host = make_host(text);
            to_build(&host, &restored(&host, Some(&first)))
        };
        assert!(list(&source).is_empty());
        assert_eq!(
            list(&source.replace("Multiply x by 2.", "Double x.")),
            ["Double", "Total"]
        );
        let failing = source.replace("result == x + 1\n", "result == x + 1\n        - result >= 0\n");
        assert_eq!(list(&failing), ["AddOne"]);
    }
}
