//! Native build facade and the scheduler adapter used by portable verification.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use tokio::runtime::Builder;
use velme_builtins::Value;
use velme_check::{GoalChecks, Invocation};
use velme_diagnostics::Diagnostic;
use velme_ir::{Fingerprint, ValidIr};
use velme_runtime_core::build::{self as core, LogGoal, VerificationHost};
use velme_runtime_core::lock::Lock as CoreLock;
use velme_runtime_core::store::{ArtifactReader, BuildStore, PublishError};
use velme_sema::hir::{GoalId, Program};
use velme_synth::{CallRecord, SynthBackend, SynthOptions, TestInput, TestInputs, VerificationEffects};

use crate::artifact::{Artifact, Manifest};
use crate::backend::Backend;
use crate::clock::RebuildBudget;
use crate::lock::{Lock, LockError};
use crate::locked::{LockedGoal, load_for_rebuild};
use crate::registry::Registry;
use crate::sched::{Options, VerificationMeter, run_rebuild_answer};
use crate::store::{LoadError, Store, StoreError};
use crate::synth_log;

pub use core::{BuildReport, GoalOutcome, Mode, Source, Status, Summary};

/// What a build works on.
pub struct BuildInput<'a> {
    /// The checked program.
    pub program: &'a Program,
    /// Its source text.
    pub source: &'a str,
    /// The project root, where `velme.lock` and `.velme/` live.
    pub project: &'a Path,
    /// The file's path from the project root, as the lock names it (`tooling/40` R-CLI-19).
    pub file: &'a str,
    /// What the build may do.
    pub mode: Mode,
    /// The provider, or `None` where synthesis is impossible by construction (`compiler/20` R-CMP-19).
    pub backend: Option<&'a dyn SynthBackend>,
    /// The `[synthesis]` settings.
    pub options: SynthOptions,
    /// How verification runs are scheduled and watched. Their backend is always the interpreter, whatever this says
    /// (`runtime/31` R-SBX-17, D-80).
    pub run: Options,
}

/// Builds with the native scheduler and filesystem store.
pub fn build(input: &BuildInput<'_>, first_contact: &mut dyn FnMut()) -> BuildReport {
    build_with_lock_guard(input, first_contact, &|| true, &|_| {})
}

/// As `build`, checking that a manual exchange still owns its source and lock before publication (R-CLI-38).
pub fn build_with_lock_guard(
    input: &BuildInput<'_>,
    first_contact: &mut dyn FnMut(),
    guard: &(dyn Fn() -> bool + Sync),
    published: &(dyn Fn(&str) + Sync),
) -> BuildReport {
    let runtime = match Builder::new_current_thread().build() {
        Ok(runtime) => runtime,
        Err(_) => return BuildReport::failed(Diagnostic::internal_error()),
    };
    runtime.block_on(async {
        let host = NativeVerification::new(input);
        let Ok((mut report, rebuilt)) = core::build(
            &core::BuildInput {
                program: input.program,
                source: input.source,
                file: input.file,
                mode: input.mode,
                backend: input.backend,
                options: input.options.clone(),
            },
            NativeStore {
                guard,
                published,
                generation: std::sync::OnceLock::new(),
                project: input.project,
                store: host.store.clone(),
            },
            &host,
            core::SynthesisTiming {
                wall: Arc::clone(&input.run.wall_clock),
                monotonic: Arc::new(crate::clock::SystemClock::new()),
                sleeper: Arc::new(velme_synth::StdSleeper),
            },
            first_contact,
        )
        .await;
        {
            let logs = host.observations.lock().unwrap_or_else(|e| e.into_inner());
            for result in &mut report.goals {
                if let Some((index, goal)) = input
                    .program
                    .goals
                    .iter()
                    .enumerate()
                    .find(|(_, g)| g.name == result.goal)
                {
                    let log = logs.get(&GoalId(index));
                    if log.is_some() {
                        // Synthesis can verify a directly validated candidate without publishing it.
                        result.trust.validation_cached = Some(false);
                        let mut options = host.options.clone();
                        options.effect_limits = velme_runtime_core::effects::EffectLimits::ceilings();
                        result.trust.effective_limits = options.locked_trust(goal, "").effective_limits;
                    }
                    result.trust.examples_rerun = (!goal.examples.is_empty()).then_some(log.is_some());
                    log.cloned().unwrap_or_default().finish(&mut result.trust);
                }
            }
        }
        if let Some(rebuilt) = rebuilt {
            let mut notices = RebuildNotices {
                host: &host,
                lock: rebuilt.after.into(),
                built: rebuilt.built,
                inputs: rebuilt.inputs,
                reverified: report
                    .goals
                    .iter()
                    .filter(|g| g.status == core::Status::Built(core::Source::Reverified))
                    .map(|g| g.goal.clone())
                    .collect(),
            };
            report.notices = notices.rebuild_notices(&rebuilt.before.into());
        }
        report
    })
}

struct NativeStore<'a> {
    guard: &'a (dyn Fn() -> bool + Sync),
    published: &'a (dyn Fn(&str) + Sync),
    generation: std::sync::OnceLock<Option<blake3::Hash>>,
    project: &'a Path,
    store: Store,
}

impl ArtifactReader for NativeStore<'_> {
    fn get(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        self.store.get(id)
    }

    fn manifest(&self, id: Fingerprint) -> Result<Manifest, LoadError> {
        self.store.manifest(id)
    }
}

impl BuildStore for NativeStore<'_> {
    type Rejection = std::convert::Infallible;

    fn lock(&self) -> Result<Option<CoreLock>, LockError> {
        let bytes = Lock::read_bytes(self.project)?;
        self.generation.get_or_init(|| bytes.as_deref().map(blake3::hash));
        Lock::decode(bytes).map(|lock| lock.map(Into::into))
    }

    fn candidates(&self, key: Fingerprint) -> Vec<Fingerprint> {
        self.store.find_by_synthesis_key(key)
    }

    fn touch(&self, id: Fingerprint) {
        self.store.touch(id);
    }

    fn stage(&mut self, manifest: &Manifest, ir: &ValidIr) -> Result<Fingerprint, StoreError> {
        self.store.put(manifest, ir)
    }

    fn publish(
        &mut self,
        lock: &CoreLock,
        changed: bool,
        _successful: bool,
    ) -> Result<bool, PublishError<Self::Rejection>> {
        if changed {
            let text = lock.to_text();
            let current = || {
                (self.guard)()
                    && Lock::read_bytes(self.project)
                        .is_ok_and(|bytes| self.generation.get() == Some(&bytes.as_deref().map(blake3::hash)))
            };
            crate::lock::write_guarded(self.project, &text, &current, self.published)?;
        }
        Ok(changed)
    }
}

struct NativeVerification<'a> {
    observations: std::sync::Mutex<std::collections::BTreeMap<GoalId, velme_runtime_core::trust::Observations>>,
    input: &'a BuildInput<'a>,
    program: Arc<Program>,
    options: Options,
    store: Store,
}

impl<'a> NativeVerification<'a> {
    fn new(input: &'a BuildInput<'a>) -> Self {
        Self {
            input,
            observations: Default::default(),
            program: Arc::new(input.program.clone()),
            options: Options {
                backend: Backend::Interp,
                ..input.run.clone()
            },
            store: Store::new(input.project),
        }
    }
}

impl VerificationHost for NativeVerification<'_> {
    fn example_contradictions(&self, lock: &CoreLock, store: &dyn ArtifactReader) -> Vec<Diagnostic> {
        crate::verification::example_contradictions(
            &self.program,
            self.input.source,
            self.input.file,
            Some(&lock.entries),
            store,
            &self.options,
            None,
        )
    }

    fn invoke(
        &self,
        goal: GoalId,
        registry: velme_runtime_core::registry::Registry,
        inputs: Vec<Value>,
        effects: &VerificationEffects,
    ) -> Result<(Invocation, Option<velme_synth::CheckMeter>), Vec<Diagnostic>> {
        let mut options = self.options.portable();
        options.evidence = Some(
            self.observations
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(goal)
                .or_default()
                .clone(),
        );
        guard_verification(|| {
            velme_runtime_core::verification::verify_run(
                &self.options.executor(),
                &self.program,
                goal,
                self.input.source,
                &registry,
                &options,
                inputs,
                effects,
            )
        })
    }

    fn log(&self, goal: LogGoal<'_>, records: &[CallRecord]) -> Result<(), String> {
        synth_log::append(
            self.input.project,
            &synth_log::Goal {
                file: goal.file,
                goal: goal.goal,
                key: goal.key,
                provider: goal.provider,
                model: goal.model,
            },
            records,
        )
    }

    fn admit(&self, goal: GoalId, inputs: &[TestInput]) -> Result<(), Diagnostic> {
        let input = self.input;
        velme_runtime_core::verification::admit(input.program, input.source, goal, inputs, &self.options.portable())
    }
}

struct RebuildNotices<'a> {
    host: &'a NativeVerification<'a>,
    lock: Lock,
    built: BTreeMap<GoalId, LockedGoal>,
    inputs: BTreeMap<GoalId, Result<Arc<TestInputs>, Diagnostic>>,
    /// The goals verified again. One whose pin changed was rechecked, and keeps its implementation (R-ART-31).
    reverified: BTreeSet<String>,
}

impl RebuildNotices<'_> {
    fn rebuild_notices(&mut self, before: &Lock) -> Vec<String> {
        let BuildInput { program, file, .. } = self.host.input;
        let mut current = None;
        let mut budget = None;
        let mut notices = Vec::new();
        for (index, target) in program.goals.iter().enumerate() {
            let (Some(old), Some(new)) = (before.entry(file, &target.name), self.lock.entry(file, &target.name)) else {
                continue;
            };
            if old.signature != new.signature || old.artifact == new.artifact || self.reverified.contains(&target.name)
            {
                continue;
            }
            let id = GoalId(index);
            let key = new.contract_key;
            let budget = budget.get_or_insert_with(|| Arc::new(RebuildBudget::start(&self.host.options)));
            let mut answers = RebuildAnswers::default();
            if let Some(Ok(inputs)) = self.inputs.get(&id) {
                answers.unavailable_tail = 0..inputs.inputs.len();
                if let Some(previous) = load_for_rebuild(program, &target.name, file, before, &self.host.store, budget)
                {
                    let current = current.get_or_insert_with(|| Registry::of(std::mem::take(&mut self.built)));
                    if current.get(id).is_some() {
                        answers = self.changed_inputs(id, inputs, key, &previous, current, budget);
                    }
                }
            }
            notices.push(rebuild_notice(&target.name, &answers));
        }
        notices
    }

    fn changed_inputs(
        &self,
        id: GoalId,
        inputs: &TestInputs,
        key: Fingerprint,
        previous: &(Program, GoalId, Registry),
        current: &Registry,
        budget: &Arc<RebuildBudget>,
    ) -> RebuildAnswers {
        let BuildInput { program, source, .. } = self.host.input;
        let mut answers = RebuildAnswers {
            unavailable_tail: 0..inputs.inputs.len(),
            ..RebuildAnswers::default()
        };
        if budget.stopped() {
            return answers;
        }
        let Ok(checks) = GoalChecks::new(program, id, source) else {
            return answers;
        };
        for (index, input) in inputs.inputs.iter().enumerate() {
            if budget.stopped() {
                break;
            }
            let example = checks.examples().get(index);
            let label = || {
                if budget.deadline_elapsed() {
                    return format!("input {}", index + 1);
                }
                if example.is_some_and(|example| !example.stubs.is_empty())
                    && let Ok(identity) = velme_ir::from_json_str::<serde_json::Value>(
                        &input.json,
                        velme_ir::ReservedKeys::for_language(program.version()),
                    )
                    && let Some(inputs) = identity.get("inputs")
                {
                    return format!("example {} at {}", index + 1, inputs);
                }
                input.json.clone()
            };
            let effects = match example {
                Some(example) => VerificationEffects::Given(example.stubs.clone()),
                None => VerificationEffects::Generated {
                    contract_key: key,
                    case: index - inputs.examples,
                    results: Arc::default(),
                },
            };
            let options = crate::verification::options(&self.host.program, &self.host.options, &effects);
            let answer = |program, goal, registry| {
                // The scheduler runs a runtime of its own, which can't start inside the build's.
                std::thread::scope(|scope| {
                    scope
                        .spawn(|| {
                            run_rebuild_answer(
                                program,
                                goal,
                                source,
                                registry,
                                input.args.clone(),
                                options.clone(),
                                Arc::clone(budget),
                            )
                        })
                        .join()
                })
                .ok()
                .flatten()
            };
            let pair = answer(&previous.0, previous.1, &previous.2)
                .and_then(|old| answer(program, id, current).map(|new| (old, new)));
            if let Some((old, new)) = pair {
                let changed = old != new;
                if budget.deadline_elapsed() {
                    break;
                }
                answers.compared += 1;
                if changed {
                    answers.changed.insert(label());
                }
            } else {
                if budget.stopped() {
                    break;
                }
                answers.unavailable.insert(label());
            }
            answers.unavailable_tail.start = index + 1;
        }
        answers
    }
}

#[derive(Default)]
struct RebuildAnswers {
    changed: BTreeSet<String>,
    unavailable: BTreeSet<String>,
    unavailable_tail: Range<usize>,
    compared: usize,
}

fn rebuild_preview(text: &str) -> String {
    const MAX_CHARS: usize = 160;
    let mut chars = text.chars();
    let mut preview: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        preview.push('…');
    }
    preview
}

fn rebuild_notice(goal: &str, answers: &RebuildAnswers) -> String {
    let goal = rebuild_preview(goal);
    let mut notice = if answers.changed.is_empty() {
        let detail = if answers.compared == 0 {
            "Previous verification answers were unavailable"
        } else {
            "Comparable verification answers stayed the same"
        };
        format!("Rebuilt `{goal}`. {detail}.")
    } else {
        let changed = rebuild_input_list(&answers.changed, 0..0);
        format!("Rebuilt `{goal}` with changed answers for {changed}.")
    };
    if !answers.unavailable.is_empty() || !answers.unavailable_tail.is_empty() {
        let unavailable = rebuild_input_list(&answers.unavailable, answers.unavailable_tail.clone());
        notice.push_str(&format!(" Verification answers were unavailable for {unavailable}."));
    }
    notice
}

fn rebuild_input_list(inputs: &BTreeSet<String>, tail: Range<usize>) -> String {
    const MAX_INPUTS: usize = 5;
    let count = inputs.len() + tail.len();
    let mut listed = inputs
        .iter()
        .map(|input| rebuild_preview(input))
        .chain(tail.map(|index| format!("input {}", index + 1)))
        .take(MAX_INPUTS)
        .collect::<Vec<_>>()
        .join(", ");
    if count > MAX_INPUTS {
        listed.push_str(&format!(", and {} more", count - MAX_INPUTS));
    }
    listed
}

pub(crate) use velme_runtime_core::verification::check_meter;

fn guard_verification<T>(run: impl FnOnce() -> Result<T, Vec<Diagnostic>>) -> Result<T, Vec<Diagnostic>> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
        .unwrap_or_else(|_| Err(vec![Diagnostic::internal_error()]))
}

pub(crate) fn verification_invocation<T: Send>(
    program: &Program,
    goal: GoalId,
    run: impl FnOnce() -> Result<(crate::sched::GoalRun, T), Vec<Diagnostic>> + Send,
) -> Result<(Invocation, T), Vec<Diagnostic>> {
    guard_verification(|| velme_runtime_core::verification::verification_invocation(program, goal, run))
}

/// One invocation of `goal` on `inputs` through the scheduler, with the artifacts of `registry` for it and its children, its
/// checks left to the caller: how verification runs a goal, in `velme build` and `velme test` alike (`compiler/22`
/// R-SYNTH-14, D-98, D-107).
pub(crate) fn invoke_registry(
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    options: &Options,
    inputs: Vec<Value>,
) -> Result<(Invocation, VerificationMeter), Vec<Diagnostic>> {
    guard_verification(|| {
        velme_runtime_core::verification::invoke_registry(
            &options.executor(),
            program,
            goal,
            source,
            registry.core(),
            &options.portable(),
            inputs,
        )
    })
}

#[cfg(test)]
mod browser_store_tests;

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::time::Duration;

    use serde_json::json;
    use velme_builtins::Number;
    use velme_diagnostics::Code;
    use velme_interp::{Evaluator, Interrupt, Limits};
    use velme_ir::contract_key;
    use velme_runtime_core::build::manifest;
    use velme_synth::Rejection;
    use velme_test_support::{goal_id, install_artifact, program, valid_ir};

    use super::*;
    use crate::clock::{Clock, Watchdog};
    use crate::load;

    const REPLAY_SOURCE: &str = "language: velme/0.3\n\ngoal Compare(a: List<Number>, b: List<Number>) -> Boolean:\n    plan: \"Compare the lists.\"\n";
    const REPLAY_FILE: &str = "compare.velme";

    #[derive(Debug)]
    struct FinalDebitClock(Arc<AtomicU64>);

    impl Clock for FinalDebitClock {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::Relaxed).min(1) * 2)
        }
    }

    #[test]
    fn gate_f1_final_debit_supersedes_a_failed_verification_body() {
        use crate::{run_goal_unchecked, test_goal};
        use velme_builtins::limits::MAX_LIST_SIZE;
        use velme_synth::{ReplyFormat, Scripted};
        use velme_test_support::install;

        let source = "goal Root() -> List<Number>:\n    plan: \"Return too many items.\"\n    check:\n        - sum(result) == 1\n";
        let program = program(source);
        let goal = goal_id(&program, "Root");
        let file = "root.velme";
        let body = json!({
            "kind": "builtin", "name": "range",
            "args": [{"kind": "literal", "type": {"t": "Number"}, "value": MAX_LIST_SIZE + 1}]
        });
        let mut ir = serde_json::to_value(velme_ir::wired_goal(&program, goal, Vec::new()).expect("goal")).expect("IR");
        ir["body"] = body.clone();
        let locked = tempfile::tempdir().expect("locked project");
        install(locked.path(), file, &program, &ir.to_string());
        let lock = Lock::require(locked.path()).expect("lock");
        let registry = Registry::load(&program, goal, file, &lock, &Store::new(locked.path())).expect("registry");
        let failed = run_goal_unchecked(&program, goal, source, &registry, Vec::new(), Options::default());
        assert_eq!(
            failed.result().expect_err("oversized list")[0].code,
            Code::SizeLimitExceeded
        );

        let fuel = Arc::new(AtomicU64::new(0));
        let options = Options {
            clock: Arc::new(FinalDebitClock(Arc::clone(&fuel))),
            max_wall_clock: Duration::from_millis(1),
            test_fuel_clock: Some(Arc::clone(&fuel)),
            ..Options::default()
        };
        let fresh = tempfile::tempdir().expect("fresh project");
        let provider = Scripted::replies([json!({"body": body}).to_string()]);
        for (project, mode, backend) in [
            (fresh.path(), Mode::Build, Some(&provider as &dyn SynthBackend)),
            (locked.path(), Mode::Locked, None),
        ] {
            fuel.store(0, Ordering::Relaxed);
            let report = build(
                &BuildInput {
                    program: &program,
                    source,
                    project,
                    file,
                    mode,
                    backend,
                    options: SynthOptions {
                        reply_format: ReplyFormat::IrJson,
                        max_retries: 0,
                        ..SynthOptions::default()
                    },
                    run: options.clone(),
                },
                &mut || {},
            );
            assert_eq!(report.goals[0].diagnostics[0].code, Code::Timeout, "{report:#?}");
            assert!(fuel.load(Ordering::Relaxed) > 0, "clock expired at the only fuel debit");
        }
        assert_eq!(provider.calls(), 1);
        assert!(Lock::read(fresh.path()).expect("read fresh lock").is_none());

        fuel.store(0, Ordering::Relaxed);
        let failures = test_goal(&program, goal, source, &registry, &options).expect_err("watchdog abort");
        assert_eq!(failures[0].code, Code::Timeout);
        assert!(fuel.load(Ordering::Relaxed) > 0, "clock expired at the only fuel debit");
    }

    #[test]
    fn gate_f2_first_capped_candidate_retries_and_pins_the_second() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::literal;

        let dir = tempfile::tempdir().expect("project");
        let provider = Scripted::replies([gate_f2_expensive(2), literal(2)].map(gate_f2_reply));
        let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&provider), 1, 1);

        assert_eq!(report.goals[0].status, Status::Built(Source::Synthesized));
        let requests = provider.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].attempts[0].diagnostics[0].code,
            Code::RunLimitExceeded.as_str()
        );
        let locked = gate_f2_locked(GATE_F2_LEAF, dir.path(), "Root");
        assert_eq!(serde_json::to_value(&locked.ir.goal().body).expect("body"), literal(2));
    }

    #[test]
    fn gate_f2_all_capped_candidates_report_the_run_limit() {
        use velme_synth::Scripted;

        for max_retries in [1, 3] {
            let dir = tempfile::tempdir().expect("project");
            let provider = Scripted::replies([2, 3].map(|value| gate_f2_reply(gate_f2_expensive(value))));
            let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&provider), 1, max_retries);

            assert_eq!(provider.calls(), 2);
            assert_eq!(report.goals[0].status, Status::Failed);
            assert_eq!(report.goals[0].diagnostics[0].code, Code::RunLimitExceeded);
            assert!(Lock::read(dir.path()).expect("read lock").is_none());
        }
    }

    // P7b3b review #1: compare only after staging, and remove the temp on veto.
    // P7b3b arch #4. Both publishers have already loaded the absent generation.
    #[test]
    fn p7b3b_arch_4_only_one_writer_replaces_a_generation() {
        use std::sync::Barrier;
        let dir = tempfile::tempdir().expect("project");
        let root = dir.path();
        let start = Barrier::new(2);
        let lock = Lock::path(root);
        let publish = |text: &str| {
            let expected = Lock::read_bytes(root).expect("generation");
            start.wait();
            crate::lock::write_guarded(
                root,
                text,
                &|| {
                    let writer = std::fs::File::open(root.join(".velme/.gitignore")).expect("writer lock");
                    assert!(matches!(writer.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
                    Lock::read_bytes(root).expect("generation") == expected
                },
                &|_| {},
            )
        };
        std::thread::scope(|scope| {
            let a = scope.spawn(|| publish("first"));
            let b = publish("second");
            let a = a.join().expect("writer");
            assert_ne!(a.is_ok(), b.is_ok());
            let (winner, refused) = if a.is_ok() { ("first", b) } else { ("second", a) };
            assert!(refused.expect_err("stale").to_string().contains("inputs changed"));
            assert_eq!(std::fs::read_to_string(&lock).expect("winner"), winner);
        });
        let ignore = root.join(".velme/.gitignore");
        assert_eq!(std::fs::read(&ignore).expect("default ignore"), b"synth-log.jsonl\n");
        std::fs::write(&ignore, b"# local\r\ncustom\r\n").expect("custom ignore");
        crate::lock::write_guarded(root, "next", &|| true, &|_| {}).expect("publish");
        assert_eq!(
            std::fs::read(ignore).expect("preserved ignore"),
            b"# local\r\ncustom\r\n"
        );
        std::fs::remove_file(&lock).expect("remove test lock");
        std::fs::create_dir(&lock).expect("make rename fail");
        let advances = AtomicUsize::new(0);
        let result = crate::lock::write_guarded(root, "replacement", &|| true, &|_| {
            advances.fetch_add(1, Ordering::Relaxed);
        });
        assert!(result.is_err());
        assert_eq!(advances.load(Ordering::Relaxed), 0);
        assert_eq!(std::fs::read_dir(root.join(".velme/tmp")).expect("tmp").count(), 0);
    }

    #[test]
    fn paste_publication_veto_leaves_the_concurrent_lock_and_no_temp() {
        let dir = tempfile::tempdir().expect("project");
        let lock = Lock::path(dir.path());
        let tmp = dir.path().join(".velme/tmp");
        let advanced = std::sync::atomic::AtomicBool::new(false);
        let result = crate::lock::write_guarded(
            dir.path(),
            "replacement",
            &|| {
                assert_eq!(std::fs::read_dir(&tmp).expect("staged").count(), 1);
                std::fs::write(&lock, "concurrent").expect("new generation");
                false
            },
            &|_| advanced.store(true, std::sync::atomic::Ordering::Relaxed),
        );
        assert!(result.is_err());
        assert!(!advanced.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(std::fs::read_to_string(lock).expect("lock"), "concurrent");
        assert_eq!(std::fs::read_dir(tmp).expect("temp directory").count(), 0);
    }

    #[test]
    fn paste_resume_keeps_a_prior_run_cap_across_a_malformed_reply() {
        use std::sync::Mutex;
        use velme_synth::paste::Paste;

        let dir = tempfile::tempdir().expect("project");
        let saved = Arc::new(Mutex::new(None));
        let pending = saved.clone();
        let first = Paste::new(SynthOptions::default(), move |prompt| {
            if prompt.attempt == 0 {
                return Some(r#"{"body":"return 2 + 0"}"#.into());
            }
            assert_eq!(prompt.feedback.to_string(), "VL0611");
            *pending.lock().expect("pending") = prompt.previous;
            None
        });
        let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&first), 1, 1);
        assert_eq!(report.goals[0].status, Status::Pending);
        let previous = saved.lock().expect("pending").take().expect("retry");
        assert!(previous.run_limit && previous.all_capped);
        let mut resumed = Paste::new(SynthOptions::default(), |_| Some("malformed".into()));
        resumed.resume("Root".into(), 1, Some(previous));
        let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&resumed), 1, 1);
        assert_eq!(report.goals[0].diagnostics[0].code, Code::RunLimitExceeded);
        assert!(Lock::read(dir.path()).expect("lock").is_none());
    }

    #[test]
    fn gate_review_1_call_quota_after_capped_candidate_reports_vl0403() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::literal;

        let dir = tempfile::tempdir().expect("project");
        let provider = Scripted::replies([gate_f2_expensive(2), literal(2)].map(gate_f2_reply));
        let report = build(
            &BuildInput {
                program: &program(GATE_F2_LEAF),
                source: GATE_F2_LEAF,
                project: dir.path(),
                file: GATE_F2_FILE,
                mode: Mode::Build,
                backend: Some(&provider),
                options: SynthOptions {
                    reply_format: velme_synth::ReplyFormat::IrJson,
                    max_retries: 1,
                    max_calls_per_build: 1,
                    ..SynthOptions::default()
                },
                run: Options {
                    test_limits: (1, u64::MAX),
                    ..Options::default()
                },
            },
            &mut || {},
        );

        assert_eq!(provider.calls(), 1);
        assert_eq!(report.goals[0].status, Status::Failed);
        let diagnostic = &report.goals[0].diagnostics[0];
        assert_eq!(diagnostic.code, Code::SynthesisFailed);
        assert!(
            diagnostic
                .notes
                .iter()
                .any(|note| note.contains("`max_calls_per_build` = 1"))
        );
    }

    #[test]
    fn gate_f2_mixed_candidate_failures_keep_the_synthesis_summary() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::input;

        let dir = tempfile::tempdir().expect("project");
        let provider = Scripted::replies([gate_f2_expensive(2), input("missing")].map(gate_f2_reply));
        let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&provider), 1, 1);

        assert_eq!(provider.calls(), 2);
        assert_eq!(report.goals[0].status, Status::Failed);
        assert_eq!(report.goals[0].diagnostics[0].code, Code::SynthesisFailed);
    }

    #[test]
    fn gate_f2_child_rebuild_drops_the_unreplaced_capped_parent() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::{literal, local};

        let source = "goal Child() -> Number:\n    plan: \"Return one.\"\n\n\
                      goal Root() -> Number:\n    call:\n        child = Child()\n    plan: \"Return child.\"\n";
        let dir = tempfile::tempdir().expect("project");
        let initial = Scripted::replies([literal(1), local("child")].map(gate_f2_reply));
        let report = gate_f2_build(source, dir.path(), Some(&initial), u64::MAX, 0);
        assert_eq!(report.summary.synthesized, 2, "{report:#?}");
        let child_before = gate_f2_locked(source, dir.path(), "Child");

        let changed = source.replace("Return one.", "Return two.");
        let provider = Scripted::replies([gate_f2_expensive(2), local("child")].map(gate_f2_reply));
        let report = gate_f2_build(&changed, dir.path(), Some(&provider), 3, 0);
        assert_eq!(
            report.goals[0].status,
            Status::Built(Source::Synthesized),
            "{report:#?}"
        );
        assert_eq!(report.goals[1].status, Status::Failed, "{report:#?}");
        assert_eq!(report.goals[1].diagnostics[0].code, Code::RunLimitExceeded);
        let requests = provider.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].attempts[0].diagnostics[0].code,
            Code::RunLimitExceeded.as_str()
        );

        let lock = Lock::read(dir.path()).expect("read lock").expect("lock");
        let child = lock.entry(GATE_F2_FILE, "Child").expect("new child pin");
        assert_ne!(child.artifact, child_before.artifact);
        assert!(lock.entry(GATE_F2_FILE, "Root").is_none());
        let program = program(&changed);
        let root = goal_id(&program, "Root");
        let store = Store::new(dir.path());
        let Err(diagnostics) = Registry::load(&program, root, GATE_F2_FILE, &lock, &store) else {
            panic!("run loaded the root and its child");
        };
        assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
        assert_eq!(diagnostics[0].code, Code::LockStale);
    }

    #[test]
    fn ac_synth_123_cached_candidate_ir_cannot_carry_authored_send_stub_values_after_the_run_cap() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::literal;

        let source = r#"language: velme/0.5

goal Child() -> Number:
    effects send
    plan: "Return one."
    examples:
        - Child() == 1 given:
            request("dst", "POST", "{}", "{}") == HttpResponse(status: 200, headers: [], body: "cached-cap-sentinel")

goal Root() -> Text:
    effects send
    call:
        child = Child()
    plan: "Return text."
"#;
        let dir = tempfile::tempdir().expect("project");
        let old_text = serde_json::json!({"kind":"literal","type":{"t":"Text"},"value":"cached-cap-sentinel"});
        let initial = Scripted::replies([literal(1), old_text].map(gate_f2_reply));
        let report = gate_f2_build(source, dir.path(), Some(&initial), u64::MAX, 0);
        assert_eq!(report.summary.synthesized, 2, "{report:#?}");

        let changed = source
            .replace("Return one.", "Return two.")
            .replace("Child() == 1", "Child() == 2");
        let new_text = serde_json::json!({"kind":"literal","type":{"t":"Text"},"value":"replacement"});
        let provider = Scripted::replies([gate_f2_expensive(2), new_text].map(gate_f2_reply));
        let report = gate_f2_build(&changed, dir.path(), Some(&provider), 3, 0);
        assert_eq!(
            report.goals[0].status,
            Status::Built(Source::Synthesized),
            "{report:#?}"
        );
        assert_eq!(report.goals[1].diagnostics[0].code, Code::RunLimitExceeded);
        let requests = provider.requests();
        assert_eq!(requests.len(), 2);
        let request = &requests[1];
        assert!(
            !serde_json::to_string(request)
                .expect("request")
                .contains("cached-cap-sentinel")
        );
        assert_eq!(
            request.attempts,
            [Rejection::run_limit(&report.goals[1].diagnostics[0]).feedback()]
        );
    }

    #[test]
    fn gate_f2_store_lookup_skips_a_capped_hit() {
        use velme_synth::Scripted;
        use velme_test_support::ir_json::literal;

        let dir = tempfile::tempdir().expect("store project");
        let store = Store::new(dir.path());
        let seed = |body| {
            let scratch = tempfile::tempdir().expect("seed project");
            let provider = Scripted::replies([gate_f2_reply(body)]);
            let report = gate_f2_build(GATE_F2_LEAF, scratch.path(), Some(&provider), u64::MAX, 0);
            assert_eq!(report.summary.synthesized, 1, "{report:#?}");
            let locked = gate_f2_locked(GATE_F2_LEAF, scratch.path(), "Root");
            assert_eq!(
                store.put(&locked.manifest, &locked.ir).expect("seed artifact"),
                locked.artifact
            );
            locked
        };
        let fits = seed(literal(2));
        // Store lookup walks addresses, so seed capped candidates until one sorts before the fitting artifact.
        let capped = (0..64)
            .map(|value| seed(gate_f2_expensive(value)))
            .find(|artifact| artifact.artifact < fits.artifact)
            .expect("a capped artifact before the fitting artifact");
        assert_eq!(
            store.find_by_synthesis_key(fits.manifest.synthesis_key)[0],
            capped.artifact
        );

        let provider = Scripted::replies(Vec::<String>::new());
        let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&provider), 1, 0);
        assert_eq!(report.goals[0].status, Status::Built(Source::Store), "{report:#?}");
        assert_eq!(provider.calls(), 0);
        assert_eq!(gate_f2_locked(GATE_F2_LEAF, dir.path(), "Root").artifact, fits.artifact);
    }

    #[test]
    fn gate_f2_capped_pin_with_unchanged_children_fails_and_keeps_the_pin() {
        use velme_synth::Scripted;

        let dir = tempfile::tempdir().expect("project");
        let initial = Scripted::replies([gate_f2_reply(gate_f2_expensive(2))]);
        let report = gate_f2_build(GATE_F2_LEAF, dir.path(), Some(&initial), u64::MAX, 0);
        assert_eq!(report.goals[0].status, Status::Built(Source::Synthesized));
        let before = Lock::read(dir.path()).expect("read lock").expect("lock");

        let provider = Scripted::replies([gate_f2_reply(gate_f2_expensive(3))]);
        for backend in [Some(&provider as &dyn SynthBackend), None] {
            let report = gate_f2_build(GATE_F2_LEAF, dir.path(), backend, 1, 0);
            assert_eq!(report.goals[0].status, Status::Failed, "{report:#?}");
            assert_eq!(report.goals[0].diagnostics[0].code, Code::RunLimitExceeded);
            assert_eq!(Lock::read(dir.path()).expect("read lock").as_ref(), Some(&before));
        }
        assert_eq!(provider.calls(), 1);
    }

    const GATE_F2_LEAF: &str = "goal Root() -> Number:\n    plan: \"Return a number.\"\n";
    const GATE_F2_FILE: &str = "root.velme";

    fn gate_f2_reply(body: serde_json::Value) -> String {
        json!({"body": body}).to_string()
    }

    fn gate_f2_expensive(value: i64) -> serde_json::Value {
        use velme_test_support::ir_json::{binary, literal};
        binary("add", literal(value), literal(0))
    }

    fn gate_f2_build(
        source: &str,
        project: &Path,
        backend: Option<&dyn SynthBackend>,
        cap: u64,
        max_retries: u32,
    ) -> BuildReport {
        build(
            &BuildInput {
                program: &program(source),
                source,
                project,
                file: GATE_F2_FILE,
                mode: Mode::Build,
                backend,
                options: SynthOptions {
                    reply_format: velme_synth::ReplyFormat::IrJson,
                    max_retries,
                    ..SynthOptions::default()
                },
                run: Options {
                    test_limits: (cap, u64::MAX),
                    ..Options::default()
                },
            },
            &mut || {},
        )
    }

    fn gate_f2_locked(source: &str, project: &Path, name: &str) -> LockedGoal {
        let program = program(source);
        let lock = Lock::read(project).expect("read lock").expect("lock");
        load(
            &program,
            goal_id(&program, name),
            GATE_F2_FILE,
            &lock,
            &Store::new(project),
        )
        .expect("load goal")
    }

    #[test]
    fn gate_f4_verification_retains_root_output_only_after_checks_pass() {
        use crate::{Wasm, run_goal, test_goal};
        use velme_synth::{ReplyFormat, Scripted};
        use velme_test_support::{install, ir_json::literal};

        for (expected, code) in [(1, Code::CheckFailed), (2, Code::RunLimitExceeded)] {
            let source = format!(
                "goal Child() -> Number:\n    plan: \"Return one.\"\n\ngoal Root() -> Number:\n    call:\n        child = Child()\n    plan: \"Return two.\"\n    check:\n        - result == {expected}\n"
            );
            let program = program(&source);
            let goal = goal_id(&program, "Root");
            let file = "root.velme";
            let dir = tempfile::tempdir().expect("project");
            let provider = Scripted::replies([1, 2].map(|value| json!({"body": literal(value)}).to_string()));
            let options = Options {
                test_limits: (u64::MAX, 1),
                ..Options::default()
            };
            let build_at = |mode, backend: Option<&dyn SynthBackend>| {
                build(
                    &BuildInput {
                        program: &program,
                        source: &source,
                        project: dir.path(),
                        file,
                        mode,
                        backend,
                        options: SynthOptions {
                            reply_format: ReplyFormat::IrJson,
                            max_retries: 0,
                            ..SynthOptions::default()
                        },
                        run: options.clone(),
                    },
                    &mut || {},
                )
            };
            let report = build_at(Mode::Build, Some(&provider));
            assert!(matches!(report.goals[0].status, Status::Built(_)), "{report:#?}");
            let root = &report.goals[1];
            if code == Code::CheckFailed {
                assert_eq!(root.diagnostics[0].code, Code::SynthesisFailed, "{report:#?}");
                assert!(root.attempts[0].starts_with("attempt 1: VL0503"), "{report:#?}");
                let log = std::fs::read_to_string(dir.path().join(".velme").join(crate::SYNTH_LOG_FILE)).expect("log");
                let attempt = log
                    .lines()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("log line"))
                    .find(|entry| entry["goal"] == "Root")
                    .expect("root attempt");
                assert_eq!(attempt["outcome"], Code::CheckFailed.as_str());
            } else {
                assert_eq!(root.diagnostics[0].code, code, "{report:#?}");
            }

            let calls = velme_check::calls(&program, goal).expect("calls");
            let mut ir = serde_json::to_value(velme_ir::wired_goal(&program, goal, calls).expect("goal")).expect("IR");
            ir["body"] = literal(2);
            install(dir.path(), file, &program, &ir.to_string());
            let lock = Lock::require(dir.path()).expect("lock");
            let registry = Registry::load(&program, goal, file, &lock, &Store::new(dir.path())).expect("registry");
            let locked = build_at(Mode::Locked, None);
            let replay_code = if code == Code::CheckFailed {
                Code::LockStale
            } else {
                code
            };
            assert_eq!(locked.goals[1].diagnostics[0].code, replay_code, "{locked:#?}");
            for backend in [Backend::Interp, Backend::Wasm(Arc::new(Wasm::new(None)))] {
                let options = Options {
                    backend,
                    ..options.clone()
                };
                let run = run_goal(&program, goal, &source, &registry, Vec::new(), options.clone());
                assert_eq!(run.result().expect_err("root did not pass")[0].code, code);
                if code == Code::CheckFailed {
                    assert!(!run.checks[0].passed);
                } else {
                    assert_eq!(run.stopped_by.expect("output cap").0, "max_run_output_bytes");
                }
                let tested = test_goal(&program, goal, &source, &registry, &options);
                assert_eq!(tested.expect_err("test did not pass")[0].code, code);
            }
        }
    }

    #[test]
    fn ac_run_58_root_check_fuel_at_the_whole_run_cutoff() {
        use crate::{Wasm, run_goal, run_goal_unchecked, test_goal};
        use velme_synth::{ReplyFormat, Scripted};

        for examples in ["", "    examples:\n        - Root() == 1\n"] {
            let source = format!(
                "goal Root() -> Number:\n    plan: \"Return one.\"\n    check:\n        - sum(range(64)) > 0 and result == 1\n{examples}"
            );
            let program = program(&source);
            let goal = goal_id(&program, "Root");
            let dir = tempfile::tempdir().expect("project");
            let file = "root.velme";
            let provider = || Scripted::replies([r#"{"body":{"kind":"literal","type":{"t":"Number"},"value":1}}"#]);
            let build_at = |project: &Path, backend: Option<&dyn SynthBackend>, mode, cap| {
                build(
                    &BuildInput {
                        program: &program,
                        source: &source,
                        project,
                        file,
                        mode,
                        backend,
                        options: SynthOptions {
                            reply_format: ReplyFormat::IrJson,
                            max_retries: 0,
                            ..SynthOptions::default()
                        },
                        run: Options {
                            test_limits: (cap, u64::MAX),
                            ..Options::default()
                        },
                    },
                    &mut || {},
                )
            };
            let initial = build_at(dir.path(), Some(&provider()), Mode::Build, u64::MAX);
            assert!(matches!(initial.goals[0].status, Status::Built(_)), "{initial:#?}");
            let lock = Lock::read(dir.path()).expect("read lock").expect("lock");
            let registry = Registry::load(&program, goal, file, &lock, &Store::new(dir.path())).expect("registry");
            let body = run_goal_unchecked(&program, goal, &source, &registry, Vec::new(), Options::default());
            let total = run_goal(&program, goal, &source, &registry, Vec::new(), Options::default()).fuel;
            assert!(body.result().is_ok() && body.fuel < total);

            for (cap, passes) in [(total, true), (total - 1, false)] {
                let fresh = tempfile::tempdir().expect("fresh project");
                for report in [
                    build_at(fresh.path(), Some(&provider()), Mode::Build, cap),
                    build_at(dir.path(), None, Mode::Locked, cap),
                ] {
                    if passes {
                        assert!(matches!(report.goals[0].status, Status::Built(_)), "{report:#?}");
                    } else {
                        assert_eq!(report.goals[0].diagnostics[0].code, Code::RunLimitExceeded);
                    }
                }
                let fresh_lock = Lock::read(fresh.path()).expect("read new lock");
                assert_eq!(fresh_lock.is_some(), passes);
                let registry = fresh_lock.map_or_else(
                    || registry.clone(),
                    |lock| {
                        Registry::load(&program, goal, file, &lock, &Store::new(fresh.path())).expect("fresh registry")
                    },
                );
                for backend in [Backend::Interp, Backend::Wasm(Arc::new(Wasm::new(None)))] {
                    let options = Options {
                        backend,
                        test_limits: (cap, u64::MAX),
                        ..Options::default()
                    };
                    let run = run_goal(&program, goal, &source, &registry, Vec::new(), options.clone());
                    let tested = test_goal(&program, goal, &source, &registry, &options);
                    if passes {
                        assert_eq!(run.result(), body.result());
                        assert!(tested.is_ok(), "{tested:?}");
                    } else {
                        assert_eq!(run.stopped_by.as_ref().expect("stopped").0, "max_run_fuel");
                        assert_eq!(run.result().expect_err("run capped")[0].code, Code::RunLimitExceeded);
                        assert_eq!(tested.expect_err("test capped")[0].code, Code::RunLimitExceeded);
                    }
                }
            }
        }
    }

    #[derive(Debug, Default)]
    struct ReplayClock {
        readings: AtomicUsize,
        expire_at: Option<usize>,
    }

    impl Clock for ReplayClock {
        fn now(&self) -> Duration {
            let reading = self.readings.fetch_add(1, Ordering::Relaxed);
            if self.expire_at.is_some_and(|at| reading >= at) {
                Duration::from_millis(500)
            } else {
                Duration::ZERO
            }
        }
    }

    fn replay_input<'a>(project: &'a Path, program: &'a Program, clock: Arc<dyn Clock>) -> BuildInput<'a> {
        BuildInput {
            program,
            source: REPLAY_SOURCE,
            project,
            file: REPLAY_FILE,
            mode: Mode::Build,
            backend: None,
            options: SynthOptions::default(),
            run: Options {
                clock,
                ..Options::default()
            },
        }
    }

    fn replay_comparison(program: &Program, op: &str) -> ValidIr {
        let list = json!({"t": "List", "of": {"t": "Number"}});
        valid_ir(
            program,
            &json!({
                "ir_version": "0.4", "builtins_version": "0.4", "goal": "Compare",
                "effects": [], "types": {}, "domains": {}, "inputs": [["a", list], ["b", list]],
                "output": {"t": "Boolean"}, "body": {
                    "kind": "binary", "op": op,
                    "left": {"kind": "input", "name": "a"}, "right": {"kind": "input", "name": "b"}
                }
            })
            .to_string(),
        )
    }

    fn replay_cases(count: i64) -> TestInputs {
        let inputs = (1..=count)
            .map(|number| {
                let items = [number; 1_000];
                TestInput {
                    json: json!({"a": items.as_slice(), "b": items.as_slice()}).to_string(),
                    args: (0..2)
                        .map(|_| Value::list(vec![Value::Number(Number::from(number)); 1_000]))
                        .collect(),
                }
            })
            .collect::<Vec<_>>();
        TestInputs {
            random: inputs.len(),
            inputs,
            examples: 0,
            boundary: 0,
            pairwise: 0,
            retries: 0,
        }
    }

    #[test]
    fn p6x_gate_f4_shared_fuel_caps_equal_lists_and_marks_input_unavailable() {
        let dir = tempfile::tempdir().expect("project");
        let program = program(REPLAY_SOURCE);
        let input = replay_input(dir.path(), &program, Arc::new(ReplayClock::default()));
        let old = replay_comparison(&program, "eq");
        let new = replay_comparison(&program, "ne");
        let (before, _) = pin_replay_comparison(&input, &old);
        let (after, current) = pin_replay_comparison(&input, &new);
        let id = goal_id(&program, "Compare");
        let entries = Registry::of(BTreeMap::from([(id, current)]));
        let host = NativeVerification::new(&input);
        let build = RebuildNotices {
            host: &host,
            lock: after,
            built: BTreeMap::new(),
            inputs: BTreeMap::new(),
            reverified: BTreeSet::new(),
        };
        let budget = Arc::new(RebuildBudget::start(&input.run));
        let previous = load_for_rebuild(&program, "Compare", input.file, &before, &build.host.store, &budget)
            .expect("valid historical comparison");
        let key = contract_key(&program, id).expect("contract key");
        let cases = replay_cases(1);
        assert!(
            !build
                .changed_inputs(id, &cases, key, &previous, &entries, &budget)
                .changed
                .is_empty()
        );

        let budget = Arc::new(RebuildBudget::start(&input.run));
        let meter = budget.interrupt(&Arc::new(Watchdog::start(&input.run)));
        assert!(meter.charge_fuel(999_950));
        let answers = build.changed_inputs(id, &cases, key, &previous, &entries, &budget);
        assert_eq!(answers.compared, 0);
        assert_eq!(answers.unavailable_tail, 0..1);
        assert!(rebuild_notice("Compare", &answers).ends_with("Verification answers were unavailable for input 1."));
        assert_eq!(meter.fuel_left(), Some(0));

        let budget = Arc::new(RebuildBudget::start(&input.run));
        let meter = budget.interrupt(&Arc::new(Watchdog::start(&input.run)));
        assert!(meter.charge_fuel(999_950));
        let remaining = meter.clone();
        let charge = meter.clone();
        let interrupt = Interrupt::new(move || meter.stopped()).with_fuel_meter(
            move || remaining.fuel_left().expect("shared meter"),
            move |fuel| {
                let accepted = charge.charge_fuel(fuel);
                assert!(accepted, "equality tried to spend past the shared limit");
                accepted
            },
        );
        let mut eval = Evaluator::new(Limits::SYSTEM).with_interrupt(Some(interrupt));
        let args = &cases.inputs[0].args;
        eval.bind_input("a", args[0].clone());
        eval.bind_input("b", args[1].clone());
        assert!(eval.eval(old.body()).is_err());
        assert!(budget.stopped());
    }

    #[test]
    fn p6x_gate_f4_local_builtin_exhaustion_debits_the_shared_meter() {
        let program = program(REPLAY_SOURCE);
        let ir = replay_comparison(&program, "eq");
        let options = Options {
            clock: Arc::new(ReplayClock::default()),
            ..Options::default()
        };
        let budget = Arc::new(RebuildBudget::start(&options));
        let meter = budget.interrupt(&Arc::new(Watchdog::start(&options)));
        let mut eval = Evaluator::new(Limits {
            fuel: 50,
            ..Limits::SYSTEM
        })
        .with_interrupt(Some(meter.clone()));
        let cases = replay_cases(1);
        let args = &cases.inputs[0].args;
        eval.bind_input("a", args[0].clone());
        eval.bind_input("b", args[1].clone());
        assert_eq!(
            eval.eval(ir.body()).expect_err("local fuel must run out").code(),
            Code::BudgetExceeded
        );
        assert_eq!(eval.spent().fuel, 50);
        assert_eq!(meter.fuel_left(), Some(999_950));
    }

    fn pin_replay_comparison(input: &BuildInput<'_>, ir: &ValidIr) -> (Lock, LockedGoal) {
        let manifest = velme_test_support::fixture_manifest(input.program, ir);
        install_artifact(input.project, input.file, input.program, &manifest, ir);
        let lock = Lock::require(input.project).expect("fixture lock");
        let id = goal_id(input.program, &ir.goal().goal);
        let goal = crate::load(input.program, id, input.file, &lock, &Store::new(input.project)).expect("fixture goal");
        (lock, goal)
    }

    #[test]
    fn p6x_gate_f5_expiry_during_historical_loading_bounds_unavailable_output() {
        let clock = Arc::new(ReplayClock {
            expire_at: Some(3),
            ..ReplayClock::default()
        });
        let (notices, reads, historical) = replay_with_large_lock(clock.clone(), 64);
        assert_eq!(reads, [historical]);
        assert_eq!(clock.readings.load(Ordering::Relaxed), 4);
        let [notice] = notices.as_slice() else {
            panic!("{notices:?}")
        };
        let labels = notice
            .split_once("Verification answers were unavailable for ")
            .expect("unavailable inputs")
            .1;
        assert_eq!(labels, "input 1, input 2, input 3, input 4, input 5, and 59 more.");
        assert!(labels.chars().count() <= 160);
    }

    #[test]
    fn p6x_gate_f5_replay_never_reads_unrelated_locked_artifacts() {
        let (notices, reads, historical) = replay_with_large_lock(Arc::new(ReplayClock::default()), 1);
        assert_eq!(reads, [historical]);
        let [notice] = notices.as_slice() else {
            panic!("{notices:?}")
        };
        assert!(
            notice.starts_with("Rebuilt `Compare` with changed answers for "),
            "{notice}"
        );
        assert!(
            notice.chars().count() <= "Rebuilt `Compare` with changed answers for ".len() + 160 + "….".chars().count()
        );
    }

    fn replay_with_large_lock(clock: Arc<dyn Clock>, cases: i64) -> (Vec<String>, Vec<Fingerprint>, Fingerprint) {
        let dir = tempfile::tempdir().expect("project");
        let program = program(REPLAY_SOURCE);
        let input = replay_input(dir.path(), &program, clock);
        let (mut before, old) = pin_replay_comparison(&input, &replay_comparison(&program, "eq"));
        let (after, new) = pin_replay_comparison(&input, &replay_comparison(&program, "ne"));
        let template = before.entry(input.file, "Compare").expect("historical entry").clone();
        for index in 0..1_024 {
            let name = format!("Unrelated{index}");
            let artifact = Fingerprint::of_bytes(name.as_bytes());
            before.insert(crate::Entry {
                name,
                artifact,
                ..template.clone()
            });
        }
        let id = goal_id(&program, "Compare");
        let host = NativeVerification::new(&input);
        let mut build = RebuildNotices {
            host: &host,
            lock: after,
            built: BTreeMap::new(),
            inputs: BTreeMap::new(),
            reverified: BTreeSet::new(),
        };
        build.built.insert(id, new);
        build.inputs.insert(id, Ok(Arc::new(replay_cases(cases))));
        let (notices, reads) = Store::record_reads(|| build.rebuild_notices(&before));
        (notices, reads, old.artifact)
    }

    #[test]
    fn rebuild_notice_bounds_unicode_and_reports_unavailable_answers() {
        let goal = "é".repeat(161);
        let input = "à".repeat(161);
        let notice = rebuild_notice(
            &goal,
            &RebuildAnswers {
                changed: BTreeSet::from([input]),
                compared: 1,
                ..RebuildAnswers::default()
            },
        );
        assert_eq!(
            notice,
            format!(
                "Rebuilt `{}…` with changed answers for {}….",
                "é".repeat(160),
                "à".repeat(160)
            )
        );
        assert_eq!(
            rebuild_notice("Measure", &RebuildAnswers::default()),
            "Rebuilt `Measure`. Previous verification answers were unavailable."
        );
    }

    #[test]
    fn ac_art_17_manifest_records_declared_effects() {
        let source = "language: velme/0.3\n\ngoal Read() -> Text:\n    effects read\n    plan: \"Read a file.\"\n\ngoal Pure() -> Text:\n    plan: \"Return text.\"\n";
        let program = program(source);
        for (name, effects) in [("Read", vec!["read"]), ("Pure", vec![])] {
            let document = serde_json::json!({"ir_version":"0.4", "builtins_version":"0.4", "goal":name,
                "effects":effects, "types":{}, "domains":{}, "inputs":[], "output":{"t":"Text"},
                "body":{"kind":"literal", "type":{"t":"Text"}, "value":"ok"}});
            let ir = velme_test_support::valid_ir(&program, &document.to_string());
            let id = goal_id(&program, name);
            let manifest = manifest(&program, id, &ir, Fingerprint::of_bytes(b"test")).expect("manifest");
            let json = serde_json::to_value(manifest).expect("json");
            assert_eq!(json["format"], "velme-artifact/1");
            if name == "Read" {
                assert_eq!(json["effects"], serde_json::json!(["read"]));
            } else {
                assert!(json.get("effects").is_none());
            }
        }
    }

    /// Gate F4: the generator and the walk can only disagree through a bug of ours, and no source can make them (the
    /// analyzer refuses a literal outside its domain), so `admit` is called with the input they would disagree on. It
    /// ends the goal with `VL0607`, naming the input, before the first request.
    #[test]
    fn gate_f4_admit_refuses_a_non_member_as_vl0607() {
        let source = "language: velme/0.3\n\ntype Age = Number where value >= 18\n\ngoal Keep(n: Age) -> Number:\n    plan: \"Return n.\"\n";
        let program = program(source);
        let goal = goal_id(&program, "Keep");
        let dir = Path::new("unused");
        let input = BuildInput {
            program: &program,
            source,
            project: dir,
            file: "keep.velme",
            mode: Mode::Build,
            backend: None,
            options: SynthOptions::default(),
            run: Options::default(),
        };
        let runner = NativeVerification::new(&input);
        let member = TestInput {
            json: "{\"n\":20}".to_owned(),
            args: vec![Value::Number(Number::from(20_i64))],
        };
        let outside = TestInput {
            json: "{\"n\":5}".to_owned(),
            args: vec![Value::Number(Number::from(5_i64))],
        };
        assert!(runner.admit(goal, std::slice::from_ref(&member)).is_ok());
        let d = runner
            .admit(goal, &[member, outside])
            .expect_err("a non-member is refused");
        assert_eq!(d.code, Code::InternalError, "{d:?}");
        assert!(d.notes.iter().any(|n| n.contains("is outside `Age`")), "{d:?}");
        assert!(d.notes.contains(&"input: {\"n\":5}".to_owned()), "{d:?}");
    }

    #[test]
    fn p4o_r1_f6_admit_refusal_only_prints_plain_inputs() {
        let source = "type Age = Number where value >= 18\n\ngoal Keep(n: Age) -> Number:\n    effects read\n    plan: \"Keep n.\"\n";
        let program = program(source);
        let goal = goal_id(&program, "Keep");
        let input = BuildInput {
            program: &program,
            source,
            project: Path::new("unused"),
            file: "keep.velme",
            mode: Mode::Build,
            backend: None,
            options: SynthOptions::default(),
            run: Options::default(),
        };
        let runner = NativeVerification::new(&input);
        let stubs = (0..300)
            .map(|i| serde_json::json!({"op":"read_text","args":[i.to_string()],"result":"private stub ".repeat(1024)}))
            .collect::<Vec<_>>();
        let test = TestInput {
            json: serde_json::json!({"given":stubs,"inputs":{"n":5}}).to_string(),
            args: vec![Value::Number(Number::from(5_i64))],
        };
        let diagnostic = runner.admit(goal, &[test]).expect_err("non-member");
        assert!(diagnostic.notes.contains(&"input: {\"n\":5}".to_owned()));
        assert!(!format!("{diagnostic:?}").contains("private stub"));
    }
}
