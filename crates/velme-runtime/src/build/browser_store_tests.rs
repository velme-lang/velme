use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::json;
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_diagnostics::Code;
use velme_runtime_core::files::MAX_PATH_BYTES;
use velme_runtime_core::lock::MAX_LOCK_BYTES;
use velme_runtime_core::memory::{
    ARTIFACT_HEADER_BYTES, BrowserResourceLimit, MAX_MESSAGE_BYTES, MAX_PATH_COMPONENTS, MemoryBuild, MemoryStore,
    PROJECT_HEADER_BYTES,
};
use velme_runtime_core::store::{MAX_ARTIFACT_BYTES, encode};
use velme_runtime_core::{sched::Options as CoreOptions, verification, wave::SerialWaveExecutor};
use velme_synth::{Identity, MonotonicClock, ProviderError, Scripted, Step, SynthProvider, WallClock};
use velme_test_support::{goal_id, ir_json::literal, program};

use super::*;

const PICK: &str = "goal Pick() -> Number:\n    plan: \"Pick a number.\"\n    check:\n        - result >= 0\n";
const DRAW: &str = "goal Draw(n: Number) -> Number:\n    effects random\n    plan: \"Draw.\"\n    check:\n        - result >= 0\n    examples:\n        - Draw(1) == 7 given:\n            fresh_seed() == 7\n";

#[derive(Debug)]
struct NoEffects;

impl EffectHandler for NoEffects {
    fn perform_with_stop(
        &self,
        _: &[InvocationStep],
        _: u64,
        _: &str,
        _: &[Value],
        _: &StopCheck<'_>,
    ) -> EffectOutcome {
        panic!("verification tried to perform a physical effect")
    }
}

#[derive(Debug, Default)]
struct TestClock(AtomicU64);

impl MonotonicClock for TestClock {
    fn monotonic(&self) -> Duration {
        Duration::from_millis(self.0.fetch_add(12, Ordering::Relaxed))
    }
}

impl velme_runtime_core::clock::Clock for TestClock {
    fn now(&self) -> Duration {
        Duration::ZERO
    }
}

impl WallClock for TestClock {
    fn unix_millis(&self) -> i64 {
        125
    }
}

struct NoRetries;

#[async_trait::async_trait]
impl velme_synth::Sleeper for NoRetries {
    async fn sleep(&self, duration: Duration) {
        panic!("unexpected verification retry after {duration:?}")
    }
}

struct Verification<'a> {
    program: Arc<Program>,
    source: &'a str,
    file: &'a str,
    options: CoreOptions,
    executor: Arc<SerialWaveExecutor>,
    invocations: Mutex<(usize, usize)>,
    calls: Mutex<Vec<CallRecord>>,
}

impl VerificationHost for Verification<'_> {
    fn example_contradictions(&self, lock: &CoreLock, store: &dyn ArtifactReader) -> Vec<Diagnostic> {
        verification::example_contradictions(
            &self.executor,
            &self.program,
            self.source,
            self.file,
            Some(&lock.entries),
            store,
            &self.options,
            None,
        )
    }

    fn admit(&self, goal: GoalId, inputs: &[TestInput]) -> Result<(), Diagnostic> {
        verification::admit(&self.program, self.source, goal, inputs, &self.options)
    }

    fn invoke(
        &self,
        goal: GoalId,
        registry: velme_runtime_core::registry::Registry,
        inputs: Vec<Value>,
        effects: &VerificationEffects,
    ) -> Result<(Invocation, Option<velme_synth::CheckMeter>), Vec<Diagnostic>> {
        let result = verification::verify_run(
            &self.executor,
            &self.program,
            goal,
            self.source,
            &registry,
            &self.options,
            inputs,
            effects,
        )?;
        let mut invocations = self.invocations.lock().unwrap();
        match effects {
            VerificationEffects::Given(_) => invocations.0 += 1,
            VerificationEffects::Generated { .. } => invocations.1 += 1,
            VerificationEffects::Send { .. } => panic!("this fixture has no send operations"),
        }
        Ok(result)
    }

    fn log(&self, _: LogGoal<'_>, records: &[CallRecord]) -> Result<(), String> {
        self.calls.lock().unwrap().extend_from_slice(records);
        Ok(())
    }
}

fn run(
    tx: MemoryBuild,
    source: &str,
    file: &str,
    mode: Mode,
    backend: &dyn SynthBackend,
    first_contact: impl FnMut(),
) -> (BuildReport, (usize, usize), Vec<CallRecord>) {
    let (report, invocations, calls) = try_run(tx, source, file, mode, backend, first_contact);
    (report.unwrap(), invocations, calls)
}

fn try_run(
    tx: MemoryBuild,
    source: &str,
    file: &str,
    mode: Mode,
    backend: &dyn SynthBackend,
    mut first_contact: impl FnMut(),
) -> (
    Result<BuildReport, BrowserResourceLimit>,
    (usize, usize),
    Vec<CallRecord>,
) {
    let program = Arc::new(program(source));
    let clock = Arc::new(TestClock::default());
    let mut run = CoreOptions::new(clock.clone(), clock.clone(), clock.clone());
    run.effects = Arc::new(NoEffects);
    let host = Verification {
        program: Arc::clone(&program),
        source,
        file,
        options: run,
        executor: Arc::new(SerialWaveExecutor),
        invocations: Mutex::default(),
        calls: Mutex::default(),
    };
    let input = core::BuildInput {
        program: &program,
        source,
        file,
        mode,
        backend: Some(backend),
        options: SynthOptions {
            max_retries: 0,
            reply_format: velme_synth::ReplyFormat::IrJson,
            ..SynthOptions::default()
        },
    };
    let result = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(core::build(
            &input,
            tx,
            &host,
            core::SynthesisTiming {
                wall: clock.clone(),
                monotonic: clock,
                sleeper: Arc::new(NoRetries),
            },
            &mut first_contact,
        ));
    (
        result.map(|(report, _)| report),
        host.invocations.into_inner().unwrap(),
        host.calls.into_inner().unwrap(),
    )
}

struct NoProvider(bool);

#[async_trait::async_trait]
impl SynthBackend for NoProvider {
    async fn identify(&self) -> Result<Identity, ProviderError> {
        assert!(self.0, "a locked lookup tried to identify a provider");
        Scripted::replies(Vec::<String>::new()).identify().await
    }

    fn open(&self, _: &Identity) -> Result<Box<dyn SynthProvider>, ProviderError> {
        panic!("a store hit tried to open a provider")
    }
}

fn reply(body: serde_json::Value) -> String {
    json!({"body": body}).to_string()
}

fn pick(value: i64) -> (MemoryStore, CoreLock) {
    pick_at(value, "pick.velme")
}

fn pick_at(value: i64, file: &str) -> (MemoryStore, CoreLock) {
    let store = MemoryStore::new(1);
    let provider = Scripted::replies([reply(literal(value))]);
    let (report, _, calls) = run(store.begin(1).unwrap(), PICK, file, Mode::Build, &provider, || {
        assert!(store.begin(1).is_none(), "a second build acquired publication rights");
        assert!(store.lock().is_none());
    });
    assert_eq!(
        report.goals[0].status,
        Status::Built(Source::Synthesized),
        "{report:#?}"
    );
    assert_eq!(calls[0].time_millis, 125);
    let lock = store.lock().expect("published lock");
    assert_eq!(CoreLock::parse(&lock.to_text()).unwrap(), lock);
    (store, lock)
}

#[test]
fn ac_cmp_13_browser_store_build_transaction_p7b_g8_6_folded_collision() {
    let (store, prior) = pick_at(1, "A.velme");
    let original = prior.entries.entry("A.velme", "Pick").unwrap().artifact;
    let source = PICK.replace("Pick()", "Other()");
    for path in ["a.velme", "Ａ.velme"] {
        let provider = Scripted::replies([reply(literal(2))]);
        let (report, _, _) = run(store.begin(1).unwrap(), &source, path, Mode::Build, &provider, || {});
        assert_eq!(report.goals[0].status, Status::Built(Source::Synthesized));
        assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
        assert_eq!(report.diagnostics[0].code, Code::FileError);
        assert_eq!(store.lock().as_ref(), Some(&prior));
        store.get(original).expect("previous generation still readable");
    }
    // A refused generation must not leave a store hit or keep publication rights.
    let provider = Scripted::replies([reply(literal(2))]);
    let (report, _, _) = run(
        store.begin(1).unwrap(),
        &source,
        "B.velme",
        Mode::Build,
        &provider,
        || {},
    );
    assert_eq!(report.goals[0].status, Status::Built(Source::Synthesized));
    assert!(report.diagnostics.is_empty());
    assert_eq!(store.lock().unwrap().entries.entries().len(), 2);
}

#[test]
fn ac_cmp_13_browser_store_build_transaction_p7b_g8_6_carried_path_over_limit() {
    let (store, prior) = pick(1);
    let bytes = format!("{}é.velme", "x".repeat(MAX_PATH_BYTES - "x.velme".len()));
    let depth = format!("{}a.velme", "d/".repeat(MAX_PATH_COMPONENTS));
    for path in [
        bytes.as_str(),
        depth.as_str(),
        "/a.velme",
        "a//b.velme",
        "./a.velme",
        "../a.velme",
        "a\\b.velme",
        "a:/b.velme",
        "a./b.velme",
        "a /b.velme",
        "CON.velme",
        ".VELME/a.velme",
        "a.VELME",
    ] {
        let mut outgoing = prior.clone();
        let mut carried = prior.entries.entries()[0].clone();
        carried.file = path.to_owned();
        outgoing.entries.insert(carried);
        let mut tx = store.begin(1).unwrap();
        assert!(
            matches!(tx.publish(&outgoing, true, true), Err(PublishError::Io(_))),
            "{path}"
        );
        assert_eq!(store.lock().as_ref(), Some(&prior));

        let (report, _, _) = run(
            store.begin(1).unwrap(),
            PICK,
            path,
            Mode::Build,
            &NoProvider(true),
            || {},
        );
        assert_eq!(report.goals[0].status, Status::Built(Source::Store));
        assert_eq!(report.diagnostics.len(), 1, "{path}");
        assert_eq!(report.diagnostics[0].code, Code::FileError);
        assert_eq!(store.lock().as_ref(), Some(&prior));
    }
}

#[test]
fn ac_cmp_13_browser_store_build_transaction_p7b_g8_6_shared_exact_path_accepted() {
    let dirs = "d/".repeat(MAX_PATH_COMPONENTS - 1);
    let path = format!(
        "{dirs}{}.velme",
        "x".repeat(MAX_PATH_BYTES - dirs.len() - ".velme".len())
    );
    let source = PICK.to_owned() + "\n" + &PICK.replace("Pick()", "Other()");
    let store = MemoryStore::new(1);
    let provider = Scripted::replies([reply(literal(1)), reply(literal(2))]);
    let (report, _, _) = run(store.begin(1).unwrap(), &source, &path, Mode::Build, &provider, || {});
    assert!(report.diagnostics.is_empty(), "{report:#?}");
    let lock = store.lock().unwrap();
    for name in ["Pick", "Other"] {
        store.get(lock.entries.entry(&path, name).unwrap().artifact).unwrap();
    }
    for mode in [Mode::Build, Mode::Offline, Mode::Locked] {
        let (report, _, _) = run(store.begin(1).unwrap(), &source, &path, mode, &NoProvider(false), || {});
        assert!(report.diagnostics.is_empty(), "{report:#?}");
        assert_eq!(report.summary.lock_hits, 2);
        assert_eq!(store.lock().as_ref(), Some(&lock));
    }
}

fn assert_build_overflow(store: &MemoryStore, prior: &CoreLock) {
    let provider = Scripted::replies([reply(literal(2))]);
    let source = PICK.replace("Pick()", "Other()");
    let (result, _, _) = try_run(
        store.begin(1).unwrap(),
        &source,
        "other.velme",
        Mode::Build,
        &provider,
        || {},
    );
    assert_eq!(result.unwrap_err(), BrowserResourceLimit);
    assert_eq!(store.lock().as_ref(), Some(prior));
    store
        .get(prior.entries.entry("pick.velme", "Pick").unwrap().artifact)
        .unwrap();
    assert!(store.begin(1).is_some());
}

#[test]
fn ac_cmp_13_browser_store_build_transaction_p7b_g8_6_lock_over_limit() {
    let (store, mut lock) = pick(1);
    let mut extra = lock.entries.entries()[0].clone();
    extra.file = "extra.velme".into();
    lock.entries.insert(extra.clone());
    let padding = MAX_LOCK_BYTES as usize - lock.to_text().len();
    lock.entries.remove(&extra.file, &extra.name);
    extra.name.push_str(&"x".repeat(padding));
    lock.entries.insert(extra);
    assert_eq!(lock.to_text().len(), MAX_LOCK_BYTES as usize);
    assert!(store.begin(1).unwrap().publish(&lock, true, true).unwrap());
    assert_build_overflow(&store, &lock);
}

#[test]
fn ac_cmp_13_browser_store_build_transaction_p7b_g8_6_generation_over_limit() {
    let (store, lock) = pick(1);
    let p = program(PICK);
    let artifact =
        velme_runtime_core::locked::load(&p, goal_id(&p, "Pick"), "pick.velme", &lock.entries, &store).unwrap();
    let mut tx = store.begin(1).unwrap();
    let (_, text) = encode(&artifact.manifest, &artifact.ir).unwrap();
    let mut left = MAX_MESSAGE_BYTES - PROJECT_HEADER_BYTES - lock.to_text().len() - ARTIFACT_HEADER_BYTES - text.len();
    // Fill the retained cache exactly, restaging the pinned artifact without charging it twice.
    tx.stage(&artifact.manifest, &artifact.ir).unwrap();
    let mut manifest = artifact.manifest.clone();
    while left > 0 {
        manifest.provider = left.to_string();
        let size = (left - ARTIFACT_HEADER_BYTES).min(MAX_ARTIFACT_BYTES as usize);
        let base = encode(&manifest, &artifact.ir).unwrap().1.len();
        manifest.provider.push_str(&"x".repeat(size - base));
        tx.stage(&manifest, &artifact.ir).unwrap();
        left -= ARTIFACT_HEADER_BYTES + size;
    }
    assert!(!tx.publish(&lock, false, true).unwrap());
    let mut over = lock.clone();
    over.language.push('x');
    assert!(matches!(
        store.begin(1).unwrap().publish(&over, true, true),
        Err(PublishError::Host(BrowserResourceLimit))
    ));
    assert_build_overflow(&store, &lock);
}

#[test]
fn browser_store_build_transaction() {
    let (first, first_lock) = pick(1);
    let (second, second_lock) = pick(2);
    let first_id = first_lock.entries.entry("pick.velme", "Pick").unwrap().artifact;
    let second_id = second_lock.entries.entry("pick.velme", "Pick").unwrap().artifact;
    let (store, pinned, other, smaller) = if first_id > second_id {
        (first, first_id, second, second_id)
    } else {
        (second, second_id, first, first_id)
    };
    let p = program(PICK);
    let artifact = velme_runtime_core::locked::load(
        &p,
        goal_id(&p, "Pick"),
        "pick.velme",
        &other.lock().unwrap().entries,
        &other,
    )
    .expect("published artifact");
    let mut tx = store.begin(1).unwrap();
    let key = artifact.manifest.synthesis_key;
    assert_eq!(tx.stage(&artifact.manifest, &artifact.ir).unwrap(), smaller);
    assert!(matches!(store.get(smaller), Err(LoadError::Unavailable { .. })));
    assert_eq!(tx.candidates(key), vec![pinned]);
    assert!(!tx.publish(&store.lock().unwrap(), false, true).unwrap());
    assert_eq!(tx.candidates(key), vec![smaller, pinned]);

    for mode in [Mode::Build, Mode::Locked] {
        let (report, _, _) = run(
            store.begin(1).unwrap(),
            PICK,
            "pick.velme",
            mode,
            &NoProvider(false),
            || {
                panic!("the matching lock entry must win before contacting the backend");
            },
        );
        assert_eq!(report.goals[0].status, Status::Built(Source::Lock), "{report:#?}");
        assert_eq!(
            store
                .lock()
                .unwrap()
                .entries
                .entry("pick.velme", "Pick")
                .unwrap()
                .artifact,
            pinned
        );
    }
    let (report, _, _) = run(
        store.begin(1).unwrap(),
        PICK,
        "copy.velme",
        Mode::Locked,
        &NoProvider(false),
        || {
            panic!("a missing exact pin must not consult the store or provider");
        },
    );
    assert_eq!(report.goals[0].status, Status::Failed);
    assert!(store.lock().unwrap().entries.entry("copy.velme", "Pick").is_none());

    let (report, _, _) = run(
        store.begin(1).unwrap(),
        PICK,
        "copy.velme",
        Mode::Build,
        &NoProvider(true),
        || {},
    );
    assert_eq!(report.goals[0].status, Status::Built(Source::Store), "{report:#?}");
    assert_eq!(
        store
            .lock()
            .unwrap()
            .entries
            .entry("copy.velme", "Pick")
            .unwrap()
            .artifact,
        smaller
    );

    let provider = Scripted::replies([reply(json!({"kind":"effect", "op":"fresh_seed", "args":[]}))]);
    let (report, (given, generated), _) = run(
        store.begin(1).unwrap(),
        DRAW,
        "draw.velme",
        Mode::Build,
        &provider,
        || {},
    );
    assert_eq!(
        report.goals[0].status,
        Status::Built(Source::Synthesized),
        "{report:#?}"
    );
    assert_eq!(given, 1);
    assert!(generated > 0);
    assert_eq!(provider.calls(), 1);

    failed_and_revoked_publication(&store);
}

fn failed_and_revoked_publication(store: &MemoryStore) {
    let before = store.lock().unwrap();
    let source = PICK.replace("Pick()", "First()")
        + "\ngoal Last() -> Number:\n    plan: \"Return a number.\"\n    check:\n        - result == 1\n";
    let provider = Scripted::replies([reply(literal(1)), reply(literal(0))]);
    let (report, _, _) = run(
        store.begin(1).unwrap(),
        &source,
        "fail.velme",
        Mode::Build,
        &provider,
        || {},
    );
    assert_eq!(
        report.goals[0].status,
        Status::Built(Source::Synthesized),
        "{report:#?}"
    );
    assert_eq!(report.goals[1].status, Status::Failed, "{report:#?}");
    assert_eq!(store.lock().unwrap(), before);

    let failing = Scripted::new([Step::Error(ProviderError::Timeout)]);
    let (report, _, calls) = run(
        store.begin(1).unwrap(),
        &source,
        "fail.velme",
        Mode::Build,
        &failing,
        || {},
    );
    assert_ne!(
        report.goals[0].status,
        Status::Built(Source::Store),
        "the failed build leaked a verified artifact"
    );
    assert_eq!(calls[0].latency, Duration::from_millis(12));

    let tx = store.begin(1).unwrap();
    let ticket = tx.ticket();
    let provider = Scripted::replies([reply(literal(1)), reply(literal(1))]);
    let (report, _, _) = run(tx, &source, "cancel.velme", Mode::Build, &provider, || {
        assert!(store.cancel(&ticket));
        assert!(!store.cancel(&ticket));
    });
    assert!(report.diagnostics.iter().any(|d| d.code == Code::FileError));
    assert_eq!(store.lock().unwrap(), before);

    let tx = store.begin(1).unwrap();
    let ticket = tx.ticket();
    let mut replacement = None;
    let provider = Scripted::replies([reply(literal(1)), reply(literal(1))]);
    let (report, _, _) = run(tx, &source, "stale.velme", Mode::Build, &provider, || {
        assert!(!store.advance_revision(1));
        assert!(store.advance_revision(2));
        assert!(store.begin(1).is_none());
        replacement = store.begin(2);
        assert!(replacement.is_some());
        assert!(!store.cancel(&ticket));
    });
    assert!(report.diagnostics.iter().any(|d| d.code == Code::FileError));
    assert!(store.begin(2).is_none(), "the stale build revoked the new owner");
    assert_eq!(store.lock().unwrap(), before);
    let provider = Scripted::replies([reply(literal(1)), reply(literal(1))]);
    let (report, _, _) = run(
        replacement.unwrap(),
        &source,
        "retry.velme",
        Mode::Build,
        &provider,
        || {},
    );
    assert_eq!(report.summary.synthesized, 2, "{report:#?}");
    let published = store.lock().unwrap();
    assert_eq!(published.entries.entries().len(), before.entries.entries().len() + 2);
    for pin in published.entries.entries() {
        store.get(pin.artifact).expect("complete published lock");
    }
}

#[test]
fn browser_store_build_transaction_discards_staging() {
    let (seed, lock) = pick(3);
    let p = program(PICK);
    let artifact = velme_runtime_core::locked::load(&p, goal_id(&p, "Pick"), "pick.velme", &lock.entries, &seed)
        .expect("published seed");
    let id = artifact.artifact;
    let store = MemoryStore::new(0);

    let mut cancelled = store.begin(0).unwrap();
    assert_eq!(cancelled.stage(&artifact.manifest, &artifact.ir).unwrap(), id);
    assert!(store.cancel(&cancelled.ticket()));
    let mut stale = store.begin(0).unwrap();
    assert!(cancelled.publish(&lock, true, true).is_err());
    assert!(store.begin(0).is_none());
    assert!(matches!(store.get(id), Err(LoadError::Unavailable { .. })));
    assert!(store.lock().is_none());

    assert_eq!(stale.stage(&artifact.manifest, &artifact.ir).unwrap(), id);
    assert!(store.advance_revision(1));
    let mut latest = store.begin(1).unwrap();
    assert!(
        latest.publish(&lock, true, true).is_err(),
        "the latest build reused discarded staging"
    );
    assert!(store.lock().is_none());
    assert!(matches!(store.get(id), Err(LoadError::Unavailable { .. })));

    let mut abandoned = store.begin(1).unwrap();
    abandoned.stage(&artifact.manifest, &artifact.ir).unwrap();
    drop(abandoned);
    let mut retry = store.begin(1).unwrap();
    assert!(retry.publish(&lock, true, true).is_err());
    let mut retry = store.begin(1).unwrap();
    retry.stage(&artifact.manifest, &artifact.ir).unwrap();
    assert!(retry.publish(&lock, true, true).unwrap());
    assert!(stale.publish(&CoreLock::new(&lock.language), true, true).is_err());
    assert_eq!(store.lock(), Some(lock));
    assert!(store.get(id).is_ok());
}
