//! `build` (`compiler/20` R-CMP-20, `runtime/32` R-ART-15, `compiler/22` R-SYNTH-02): the lookup order, post-order
//! synthesis, blocked ancestors, re-verification of ancestors, and the artifacts and lock a build writes.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use velme_builtins::BUILTINS_VERSION;
use velme_diagnostics::Code;
use velme_ir::IR_VERSION;
use velme_runtime::{Backend, BuildInput, BuildReport, Clock, Lock, Mode, Options, Source, Status, Wasm, build};
use velme_synth::{
    AnthropicConfig, AttemptDiagnostic, AttemptFeedback, Identity, ProviderError, Recorder, Replay, Scripted, Step,
    SynthBackend, SynthOptions, SynthProvider, build_request,
};
use velme_test_support::mock::{MockResponse, MockServer};
use velme_test_support::{PanicProvider, RecordingSleeper, body_reply, goal_id, install, mock_anthropic, program};

const FILE: &str = "game.velme";

fn source(double_plan: &str) -> String {
    format!(
        "language: velme/0.3

goal Double(n: Number) -> Number:
    plan: \"{double_plan}\"
    examples:
        - Double(2) == 4

goal AddOne(n: Number) -> Number:
    plan: \"Add one.\"
    examples:
        - AddOne(1) == 2

goal Sum(n: Number) -> Number:
    call:
        d = Double(n)
    plan: \"Add one to d.\"
    check:
        - result == n * 2 + 1
    examples:
        - Sum(3) == 7

goal Both(n: Number) -> Number:
    call:
        d = Double(n)
        result = AddOne(d)
"
    )
}

fn project(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("build").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("project directory");
    dir
}

fn number() -> Value {
    json!({"t": "Number"})
}

fn input() -> Value {
    json!({"kind": "input", "name": "n"})
}

fn literal(n: i64) -> Value {
    json!({"kind": "literal", "type": number(), "value": n})
}

fn ir(goal: &str, body: &Value) -> String {
    json!({"effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": goal, "types": {},
           "domains": {}, "inputs": [["n", number()]], "output": number(), "body": body})
    .to_string()
}

fn double() -> String {
    ir(
        "Double",
        &json!({"kind": "binary", "op": "mul", "left": input(), "right": literal(2)}),
    )
}

/// `Double` that differs from `n * 2` at 3 only, so its example still holds.
fn double_off_at_three() -> String {
    ir(
        "Double",
        &json!({"kind": "if", "cond": {"kind": "binary", "op": "eq", "left": input(), "right": literal(3)},
                "then": literal(0), "else": {"kind": "binary", "op": "mul", "left": input(), "right": literal(2)}}),
    )
}

fn add_one() -> String {
    ir(
        "AddOne",
        &json!({"kind": "binary", "op": "add", "left": input(), "right": literal(1)}),
    )
}

fn sum() -> String {
    ir(
        "Sum",
        &json!({"kind": "binary", "op": "add", "left": {"kind": "local", "name": "d"}, "right": literal(1)}),
    )
}

/// `Sum` that does not use its child.
fn sum_alone() -> String {
    ir(
        "Sum",
        &json!({"kind": "binary", "op": "add", "left": {"kind": "binary", "op": "mul", "left": input(), "right": literal(2)},
                "right": literal(1)}),
    )
}

fn replies(list: &[String]) -> Scripted {
    Scripted::replies(list.iter().map(|ir| body_reply(ir)))
}

struct Built {
    report: BuildReport,
    contacts: usize,
}

fn build_with(dir: &Path, text: &str, backend: Option<&dyn SynthBackend>, options: SynthOptions) -> Built {
    build_mode(dir, text, backend, options, Mode::Build)
}

fn build_mode(
    dir: &Path,
    text: &str,
    backend: Option<&dyn SynthBackend>,
    mut options: SynthOptions,
    mode: Mode,
) -> Built {
    if options.reply_format == velme_synth::ReplyFormat::Notation {
        options.reply_format = velme_synth::ReplyFormat::IrJson;
    }
    build_exact(dir, text, backend, options, mode)
}

/// [`build_mode`] with `options` as given, the default `notation` included.
fn build_exact(dir: &Path, text: &str, backend: Option<&dyn SynthBackend>, options: SynthOptions, mode: Mode) -> Built {
    let program = program(text);
    let mut contacts = 0;
    let input = BuildInput {
        mode,
        program: &program,
        source: text,
        project: dir,
        file: FILE,
        backend,
        options,
        run: Options::default(),
    };
    let report = build(&input, &mut || contacts += 1);
    Built { report, contacts }
}

fn status(built: &Built, goal: &str) -> Status {
    built
        .report
        .goals
        .iter()
        .find(|g| g.goal == goal)
        .unwrap_or_else(|| panic!("no goal {goal}"))
        .status
}

fn diagnostics(built: &Built, goal: &str) -> Vec<velme_diagnostics::Diagnostic> {
    built
        .report
        .goals
        .iter()
        .find(|g| g.goal == goal)
        .expect("goal")
        .diagnostics
        .clone()
}

/// Every file under the project's `.velme/artifacts` and its lock, by name, for comparing two builds.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files = vec![(
        "velme.lock".to_owned(),
        fs::read(dir.join("velme.lock")).unwrap_or_default(),
    )];
    if let Ok(entries) = fs::read_dir(dir.join(".velme/artifacts")) {
        let mut found: Vec<_> = entries.filter_map(Result::ok).collect();
        found.sort_by_key(std::fs::DirEntry::file_name);
        for e in found {
            files.push((
                e.file_name().to_string_lossy().into_owned(),
                fs::read(e.path()).expect("artifact"),
            ));
        }
    }
    files
}

fn full_script() -> Scripted {
    replies(&[double(), add_one(), sum()])
}

/// Building twice: the second build makes zero provider calls, contacts no provider at all, and leaves the lock and the
/// store byte-identical (AC-ART-01, AC-SYNTH-01, AC-CMP-02's panicking provider, R-ART-17).
#[test]
fn ac_art_01_a_second_build_makes_no_provider_call() {
    let dir = project("twice");
    let text = source("Double it.");
    let script = full_script();
    let first = build_with(&dir, &text, Some(&script), SynthOptions::default());
    assert_eq!(status(&first, "Double"), Status::Built(Source::Synthesized));
    assert_eq!(status(&first, "Sum"), Status::Built(Source::Synthesized));
    assert_eq!(status(&first, "Both"), Status::Built(Source::Compiler));
    assert_eq!((first.report.summary.calls, first.contacts), (3, 1));
    let before = snapshot(&dir);
    let second = build_with(&dir, &text, Some(&PanicProvider), SynthOptions::default());
    for goal in ["Double", "AddOne"] {
        assert_eq!(status(&second, goal), Status::Built(Source::Lock), "{goal}");
    }
    // A goal with calls is checked again against them, on the interpreter and with no provider (R-ART-22).
    for goal in ["Sum", "Both"] {
        assert_eq!(status(&second, goal), Status::Built(Source::Reverified), "{goal}");
    }
    assert_eq!((second.report.summary.calls, second.contacts), (0, 0));
    assert_eq!(snapshot(&dir), before);
}

/// A wired goal builds with no provider at all, and its artifact records `compiler` (AC-ART-09, AC-CMP-06).
#[test]
fn ac_art_09_a_wired_goal_builds_without_a_provider() {
    let dir = project("wired");
    let text = source("Double it.");
    let program = program(&text);
    install(&dir, FILE, &program, &double());
    install(&dir, FILE, &program, &add_one());
    let built = build_with(&dir, &text, None, SynthOptions::default());
    assert_eq!(status(&built, "Both"), Status::Built(Source::Compiler));
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    let entry = lock.entry(FILE, "Both").expect("an entry");
    let artifact = velme_runtime::Store::new(&dir).get(entry.artifact).expect("artifact");
    assert_eq!(artifact.manifest.provider, "compiler");
    assert_eq!(artifact.manifest.model_version, None);
    // The goals that needed a provider have none: `Sum` fails with `VL0404`, which `Both` doesn't call.
    assert_eq!(diagnostics(&built, "Sum")[0].code, Code::ProviderUnavailable);
}

/// Changing only `Double`'s plan re-synthesizes `Double` only; `Sum`'s entry is unchanged (AC-ART-02, AC-CMP-05).
#[test]
fn ac_art_02_only_the_edited_goal_is_synthesized_again() {
    let dir = project("edit");
    let first = build_with(
        &dir,
        &source("Double it."),
        Some(&full_script()),
        SynthOptions::default(),
    );
    assert_eq!(first.report.summary.calls, 3);
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    let (sum, double_before) = (
        lock.entry(FILE, "Sum").expect("entry").clone(),
        lock.entry(FILE, "Double").expect("entry").clone(),
    );
    let script = replies(&[double()]);
    let second = build_with(
        &dir,
        &source("Twice the number."),
        Some(&script),
        SynthOptions::default(),
    );
    assert_eq!(second.report.summary.calls, 1);
    assert_eq!(status(&second, "Double"), Status::Built(Source::Synthesized));
    assert_eq!(status(&second, "AddOne"), Status::Built(Source::Lock));
    // `Sum` is checked again against the new `Double`, with no call (R-ART-22).
    assert_eq!(status(&second, "Sum"), Status::Built(Source::Reverified));
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    assert_eq!(lock.entry(FILE, "Sum"), Some(&sum));
    assert_ne!(lock.entry(FILE, "Double"), Some(&double_before));
}

/// A model change with an up-to-date lock makes no call and no contact (AC-ART-03).
#[test]
fn ac_art_03_a_new_model_with_a_fresh_lock_makes_no_call() {
    struct Model(Scripted, &'static str);
    #[async_trait]
    impl SynthBackend for Model {
        async fn identify(&self) -> Result<Identity, ProviderError> {
            let mut identity = self.0.identify().await?;
            identity.model = self.1.to_owned();
            Ok(identity)
        }
        fn open(&self, identity: &Identity) -> Result<Box<dyn SynthProvider>, ProviderError> {
            self.0.open(identity)
        }
    }
    let dir = project("model");
    let text = source("Double it.");
    let first = build_with(
        &dir,
        &text,
        Some(&Model(full_script(), "model-a")),
        SynthOptions::default(),
    );
    assert_eq!(first.report.summary.calls, 3);
    let second = build_with(&dir, &text, Some(&PanicProvider), SynthOptions::default());
    assert_eq!((second.report.summary.calls, second.contacts), (0, 0));
    // Without the lock, the store is asked under the new model's key and misses; under the old one it hits (D-92).
    fs::remove_file(dir.join("velme.lock")).expect("lock removed");
    let hit = build_with(
        &dir,
        &text,
        Some(&Model(replies(&[]), "model-a")),
        SynthOptions::default(),
    );
    assert_eq!((hit.report.summary.calls, hit.report.summary.store_hits), (0, 3));
    assert_eq!(status(&hit, "Sum"), Status::Built(Source::Store));
    fs::remove_file(dir.join("velme.lock")).expect("lock removed");
    let miss = build_with(
        &dir,
        &text,
        Some(&Model(full_script(), "model-b")),
        SynthOptions::default(),
    );
    assert_eq!(miss.report.summary.calls, 3);
}

/// A changed child that leaves the parent passing costs no call; one that breaks it re-synthesizes the parent, its first
/// request carrying the old IR and the failure, and the learner sees a note naming the child (AC-ART-10, R-SYNTH-46).
#[test]
fn ac_art_10_a_parent_is_checked_against_a_changed_child() {
    let dir = project("reverify");
    let first = build_with(
        &dir,
        &source("Double it."),
        Some(&full_script()),
        SynthOptions::default(),
    );
    assert_eq!(first.report.summary.calls, 3);
    let script = replies(&[double_off_at_three(), sum_alone()]);
    let second = build_with(&dir, &source("Twice."), Some(&script), SynthOptions::default());
    assert_eq!(status(&second, "Double"), Status::Built(Source::Synthesized));
    assert_eq!(status(&second, "Sum"), Status::Built(Source::Synthesized));
    assert_eq!(second.report.summary.calls, 2);
    let requests = script.requests();
    let attempt = &requests[1].attempts[0];
    assert!(attempt.reply.contains("\"goal\":\"Sum\""), "{}", attempt.reply);
    assert_eq!(attempt.diagnostics[0].code, "VL0503");
    let sum = second.report.goals.iter().find(|g| g.goal == "Sum").expect("goal");
    assert!(
        sum.notes.iter().any(|n| n.contains("`Double` changed")),
        "{:?}",
        sum.notes
    );
}

/// A question ends its goal at once, storing nothing and leaving the lock without it, while another goal in the same file
/// still builds (AC-SYNTH-22).
#[test]
fn ac_synth_22_a_question_leaves_other_goals_building() {
    let dir = project("question");
    let script = Scripted::new([
        Step::Reply(r#"{"question": "Round up?"}"#.to_owned()),
        Step::Reply(body_reply(&add_one())),
    ]);
    let built = build_with(&dir, &source("Double it."), Some(&script), SynthOptions::default());
    assert_eq!(status(&built, "Double"), Status::Failed);
    assert_eq!(diagnostics(&built, "Double")[0].code, Code::PlanUnclear);
    assert_eq!(status(&built, "AddOne"), Status::Built(Source::Synthesized));
    assert_eq!(script.calls(), 3 - 1);
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    assert!(lock.entry(FILE, "Double").is_none());
    assert!(lock.entry(FILE, "AddOne").is_some());
    assert_eq!(snapshot(&dir).len(), 2, "one artifact and the lock");
}

/// A goal with no artifact blocks its ancestors, which get `VL0409` naming the child and its code, with no call for them
/// (AC-SYNTH-33, R-SYNTH-42).
#[test]
fn ac_synth_33_a_failed_child_blocks_its_ancestors() {
    let dir = project("blocked");
    let script = Scripted::new([Step::Reply("not json".to_owned()), Step::Reply(body_reply(&add_one()))]);
    let options = SynthOptions {
        max_retries: 0,
        ..SynthOptions::default()
    };
    let built = build_with(&dir, &source("Double it."), Some(&script), options);
    assert_eq!(diagnostics(&built, "Double")[0].code, Code::SynthesisFailed);
    for goal in ["Sum", "Both"] {
        assert_eq!(status(&built, goal), Status::Blocked, "{goal}");
        let d = &diagnostics(&built, goal)[0];
        assert_eq!(d.code, Code::SynthesisBlocked);
        assert!(d.message.contains("`Double`"), "{}", d.message);
        assert!(d.notes.iter().any(|n| n.contains("VL0403")), "{:?}", d.notes);
    }
    assert_eq!(script.calls(), 2, "Double and AddOne only");
}

/// The call cap fails the goals that reach it with `VL0403`, and never the ones that already have an artifact
/// (R-SYNTH-21).
#[test]
fn r_synth_21_the_call_cap_stops_a_build() {
    let dir = project("cap");
    let options = SynthOptions {
        max_calls_per_build: 1,
        ..SynthOptions::default()
    };
    let built = build_with(&dir, &source("Double it."), Some(&full_script()), options);
    assert_eq!(status(&built, "Double"), Status::Built(Source::Synthesized));
    assert_eq!(diagnostics(&built, "AddOne")[0].code, Code::SynthesisFailed);
    assert!(diagnostics(&built, "AddOne")[0].message.contains("limit of 1"));
    assert_eq!(built.report.summary.calls, 1);
}

/// A watchdog stop during verification ends the goal with `VL0603` after one call, storing nothing, and its parent gets
/// `VL0409` (AC-SYNTH-35, D-93).
#[test]
fn ac_synth_35_a_watchdog_stop_is_not_a_rejection() {
    #[derive(Debug)]
    struct Jumping(AtomicU64);
    impl Clock for Jumping {
        fn now(&self) -> Duration {
            Duration::from_secs(self.0.fetch_add(1000, Ordering::SeqCst))
        }
    }
    let dir = project("watchdog");
    let text = source("Double it.");
    let program = program(&text);
    let script = replies(&[double(), add_one()]);
    let mut contacts = 0;
    let input = BuildInput {
        mode: velme_runtime::Mode::Build,
        program: &program,
        source: &text,
        project: &dir,
        file: FILE,
        backend: Some(&script),
        options: SynthOptions {
            reply_format: velme_synth::ReplyFormat::IrJson,
            ..SynthOptions::default()
        },
        run: Options {
            clock: Arc::new(Jumping(AtomicU64::new(0))),
            ..Options::default()
        },
    };
    let report = build(&input, &mut || contacts += 1);
    let goal = |name: &str| report.goals.iter().find(|g| g.goal == name).expect("goal");
    assert_eq!(goal("Double").diagnostics[0].code, Code::Timeout);
    assert_eq!(goal("Sum").status, Status::Blocked);
    assert_eq!(script.calls(), 2, "{:?}", report.goals);
    assert!(
        Lock::read(&dir)
            .expect("lock")
            .is_none_or(|l| l.entry(FILE, "Double").is_none())
    );
}

/// A store that can't be written is a diagnostic, never a panic (`VL0901`).
#[test]
fn a_store_that_cannot_be_written_is_a_diagnostic() {
    let dir = project("unwritable");
    fs::write(dir.join(".velme"), "not a directory").expect("a file in the way");
    let script = full_script();
    let built = build_with(&dir, &source("Double it."), Some(&script), SynthOptions::default());
    assert_eq!(diagnostics(&built, "Double")[0].code, Code::FileError);
    assert_eq!(status(&built, "Sum"), Status::Blocked);
}

/// Every file under `dir`, with its text where it is text.
fn files_under(dir: &Path, found: &mut Vec<(PathBuf, String)>) {
    for entry in fs::read_dir(dir).expect("a directory").filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, found);
        } else {
            let text = String::from_utf8_lossy(&fs::read(&path).expect("a file")).into_owned();
            found.push((path, text));
        }
    }
}

/// A recorded build through the `anthropic` provider with a sentinel key leaves the key in no lock, artifact, fixture or
/// log, and not in the report either (AC-SYNTH-09, AC-SEC-05, R-SEC-06).
#[test]
fn ac_synth_09_a_recorded_anthropic_build_leaks_no_key() {
    const SENTINEL: &str = "sk-ant-SENTINEL-KEY-0123456789";
    let dir = project("sentinel");
    let server = MockServer::start([double(), add_one(), sum()].map(|reply| {
        MockResponse::tool_call(
            "write_goal",
            &serde_json::from_str::<Value>(&body_reply(&reply)).expect("JSON"),
        )
    }));
    let sleeper = RecordingSleeper::default();
    let anthropic = mock_anthropic(AnthropicConfig::new("claude-test"), &server, SENTINEL, &sleeper);
    let recorder = Recorder::new(Box::new(anthropic), dir.join("tests/fixtures/synth"));
    let built = build_with(&dir, &source("Double it."), Some(&recorder), SynthOptions::default());
    assert_eq!(built.report.summary.calls, 3, "{:?}", built.report.goals);
    assert_eq!(server.requests()[0].headers["x-api-key"], SENTINEL, "the key was sent");
    let mut found = Vec::new();
    files_under(&dir, &mut found);
    assert!(
        found.iter().any(|(p, _)| p.ends_with("replay.json")) && found.len() >= 6,
        "{found:?}"
    );
    for (path, text) in &found {
        assert!(
            !text.contains(SENTINEL) && !text.contains("SENTINEL"),
            "{}",
            path.display()
        );
    }
    let shown = format!("{:?}", built.report);
    assert!(!shown.contains("SENTINEL"), "{shown}");
}

/// A replayed build reproduces a recorded one byte for byte: the same artifacts and the same lock (AC-SYNTH-10).
#[test]
fn ac_synth_10_replay_reproduces_a_recorded_build() {
    let text = source("Double it.");
    let fixtures = project("fixtures");
    let recorded = project("recorded");
    let recording_options = SynthOptions {
        reply_format: velme_synth::ReplyFormat::IrJson,
        ..SynthOptions::default()
    };
    let recorder =
        Recorder::new(Box::new(replies(&[double(), add_one(), sum()])), &fixtures).with_options(&recording_options);
    let first = build_with(&recorded, &text, Some(&recorder), SynthOptions::default());
    assert_eq!(first.report.summary.calls, 3, "{:?}", first.report.goals);
    let replayed = project("replayed");
    let replay = Replay::new(&fixtures);
    let second = build_with(&replayed, &text, Some(&replay), SynthOptions::default());
    assert_eq!(second.report.summary.calls, 3, "{:?}", second.report.goals);
    assert_eq!(snapshot(&replayed), snapshot(&recorded));
}

/// A replay asks and reads as the recording did: the settings that shape requests and replies are in `replay.json`, and
/// applied over the local defaults, a recording made with `ir-json` replies replays to the same artifacts and lock. Under
/// the defaults it would read the replies as notation and fail (R-SYNTH-43).
#[test]
fn r_synth_43_a_replay_follows_the_recorded_reply_format_and_history() {
    let text = source("Double it.");
    let (fixtures, recorded, replayed, defaults) = (
        project("options-fixtures"),
        project("options-recorded"),
        project("options-replayed"),
        project("options-defaults"),
    );
    let recorded_options = SynthOptions {
        reply_format: velme_synth::ReplyFormat::IrJson,
        retry_history: velme_synth::RetryHistory::All,
        ..SynthOptions::default()
    };
    let scripted = Scripted::replies([body_reply(&double()), body_reply(&add_one()), body_reply(&sum())]);
    let recorder = Recorder::new(Box::new(scripted), &fixtures).with_options(&recorded_options);
    let first = build_with(&recorded, &text, Some(&recorder), recorded_options);
    assert_eq!(first.report.summary.calls, 3, "{:?}", first.report.goals);

    let identity = velme_synth::read_replay_identity(&fixtures)
        .expect("readable")
        .expect("a replay.json");
    let mut options = SynthOptions::default();
    identity.apply(&mut options);
    assert_eq!(options.reply_format, velme_synth::ReplyFormat::IrJson);
    assert_eq!(options.retry_history, velme_synth::RetryHistory::All);
    let replay = Replay::new(&fixtures);
    let second = build_with(&replayed, &text, Some(&replay), options);
    assert_eq!(second.report.summary.calls, 3, "{:?}", second.report.goals);
    assert_eq!(snapshot(&replayed), snapshot(&recorded));

    let third = build_exact(&defaults, &text, Some(&replay), SynthOptions::default(), Mode::Build);
    assert_ne!(status(&third, "Double"), Status::Built(Source::Synthesized));
}

/// Goals are built in a topological order that takes the ready goal with the lowest source index next: `P` calls `B`
/// then `A`, and `A` and `B` follow it in the file, so the order is `A`, `B`, `P` (D-93, R-SYNTH-01).
#[test]
fn r_synth_01_goals_are_built_in_source_order_among_the_ready_ones() {
    let text = "language: velme/0.3

goal P(n: Number) -> Number:
    call:
        b = B(n)
        result = A(n)

goal A(n: Number) -> Number:
    plan: \"Add one.\"

goal B(n: Number) -> Number:
    plan: \"Double it.\"
";
    let dir = project("order");
    let program = program(text);
    install(
        &dir,
        FILE,
        &program,
        &ir(
            "A",
            &json!({"kind": "binary", "op": "add", "left": input(), "right": literal(1)}),
        ),
    );
    install(
        &dir,
        FILE,
        &program,
        &ir(
            "B",
            &json!({"kind": "binary", "op": "mul", "left": input(), "right": literal(2)}),
        ),
    );
    let built = build_with(&dir, text, None, SynthOptions::default());
    let order: Vec<&str> = built.report.goals.iter().map(|g| g.goal.as_str()).collect();
    assert_eq!(order, ["A", "B", "P"]);
    assert_eq!(status(&built, "P"), Status::Built(Source::Compiler));
}

/// A stored artifact found by its key is checked against a changed child like the lock's (R-ART-22): one that no longer
/// passes is not taken, and the goal is written again with the old IR and the failure in its first request (R-SYNTH-46).
#[test]
fn ac_art_10_a_store_hit_is_checked_against_a_changed_child() {
    let dir = project("store-reverify");
    build_with(
        &dir,
        &source("Double it."),
        Some(&full_script()),
        SynthOptions::default(),
    );
    fs::remove_file(dir.join("velme.lock")).expect("lock removed");
    let script = replies(&[double_off_at_three(), sum_alone()]);
    let built = build_with(&dir, &source("Twice."), Some(&script), SynthOptions::default());
    assert_eq!(status(&built, "Sum"), Status::Built(Source::Synthesized));
    assert_eq!(status(&built, "AddOne"), Status::Built(Source::Store));
    let requests = script.requests();
    assert_eq!(requests[1].attempts[0].diagnostics[0].code, "VL0503");
    let sum = built.report.goals.iter().find(|g| g.goal == "Sum").expect("goal");
    assert!(
        sum.notes
            .iter()
            .any(|n| n.starts_with("a stored version of `Sum` didn't pass after `Double` changed")),
        "{:?}",
        sum.notes
    );
}

/// A store hit is verified before it is pinned, even for a goal with no calls: an artifact planted under the goal's
/// `synthesis_key` whose hashes all agree but whose behaviour is wrong is rejected, not pinned (D-46, T-12, R-ART-22).
#[test]
fn ac_art_10_a_planted_store_hit_with_wrong_behaviour_is_rejected() {
    let dir = project("planted");
    let text = source("Double it.");
    build_with(&dir, &text, Some(&full_script()), SynthOptions::default());
    let store = velme_runtime::Store::new(&dir);
    let good = Lock::read(&dir)
        .expect("lock")
        .expect("a lock")
        .entry(FILE, "Double")
        .expect("entry")
        .artifact;
    // The same artifact with `Double` tripling: still canonical, still hashing to its own name, keyed as the real one.
    let mut planted = serde_json::to_value(store.get(good).expect("artifact")).expect("value");
    planted["ir"]["body"]["right"] = literal(3);
    let bytes = velme_ir::to_canonical_string(&planted).expect("canonical");
    let id = velme_ir::Fingerprint::of_bytes(bytes.as_bytes());
    assert_ne!(id, good);
    fs::remove_file(store.path(good)).expect("original removed");
    fs::write(store.path(id), &bytes).expect("planted");
    fs::remove_file(dir.join("velme.lock")).expect("lock removed");
    let script = replies(&[double()]);
    let built = build_with(&dir, &text, Some(&script), SynthOptions::default());
    assert_eq!(status(&built, "Double"), Status::Built(Source::Synthesized));
    assert_eq!(script.calls(), 1);
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    assert_eq!(lock.entry(FILE, "Double").expect("entry").artifact, good);
}

/// A parent that could not be rebuilt after its child changed loses its lock entry (AC-SYNTH-03, R-ART-22, D-100), so
/// `velme run` finds it missing and asks for a build, and the next build, with no provider, says the same.
#[test]
fn ac_art_10_a_failed_rebuild_drops_the_parent_entry_and_run_asks_for_a_build() {
    let dir = project("stale-parent");
    build_with(
        &dir,
        &source("Double it."),
        Some(&full_script()),
        SynthOptions::default(),
    );
    let script = Scripted::new([
        Step::Reply(body_reply(&double_off_at_three())),
        Step::Reply("nope".to_owned()),
    ]);
    let options = SynthOptions {
        max_retries: 0,
        ..SynthOptions::default()
    };
    let text = source("Twice.");
    let second = build_with(&dir, &text, Some(&script), options);
    assert_eq!(diagnostics(&second, "Sum")[0].code, Code::SynthesisFailed);
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    assert_eq!(lock.entry(FILE, "Sum"), None);
    assert!(lock.entry(FILE, "Double").is_some());
    let program = program(&text);
    let id = program
        .goals
        .iter()
        .position(|g| g.name == "Sum")
        .map(velme_sema::hir::GoalId)
        .expect("Sum");
    let Err(error) = velme_runtime::Registry::load(&program, id, FILE, &lock, &velme_runtime::Store::new(&dir)) else {
        panic!("a goal without an entry must not load");
    };
    assert_eq!(error[0].code, Code::LockStale);
    let third = build_with(&dir, &text, None, SynthOptions::default());
    assert_eq!(status(&third, "Sum"), Status::Failed);
    assert_eq!(diagnostics(&third, "Sum")[0].code, Code::ProviderUnavailable);
}

/// A leaf that is a lock hit is checked again on every build with no provider call, and one that no longer passes is
/// synthesized in the ordinary way (R-ART-22, D-100).
#[test]
fn ac_art_10_a_locked_leaf_is_verified_again_and_a_failing_one_is_synthesized() {
    let dir = project("leaf-reverify");
    let text = source("Double it.");
    build_with(&dir, &text, Some(&full_script()), SynthOptions::default());
    let store = velme_runtime::Store::new(&dir);
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    let good = lock.entry(FILE, "Double").expect("entry").artifact;
    // The stored file is replaced by a wrong artifact and the lock is pointed at it, keys unchanged.
    let mut planted = serde_json::to_value(store.get(good).expect("artifact")).expect("value");
    planted["ir"]["body"]["right"] = literal(3);
    let bytes = velme_ir::to_canonical_string(&planted).expect("canonical");
    let id = velme_ir::Fingerprint::of_bytes(bytes.as_bytes());
    fs::remove_file(store.path(good)).expect("original removed");
    fs::write(store.path(id), &bytes).expect("planted");
    let mut edited = lock.clone();
    let mut entry = lock.entry(FILE, "Double").expect("entry").clone();
    entry.artifact = id;
    edited.insert(entry);
    edited.write(&dir).expect("lock written");
    let script = replies(&[double()]);
    let built = build_with(&dir, &text, Some(&script), SynthOptions::default());
    assert_eq!(status(&built, "Double"), Status::Built(Source::Synthesized));
    assert_eq!(script.calls(), 1);
    let double = built.report.goals.iter().find(|g| g.goal == "Double").expect("goal");
    assert!(
        double
            .notes
            .iter()
            .any(|n| n.starts_with("the locked version of `Double` was checked again, and no longer passes: ")),
        "{:?}",
        double.notes
    );
}

/// Three levels: `Double` changes, `Sum` fails to verify and to rebuild, `Top` is blocked. `Sum` loses its entry, `Top`
/// keeps its own, and running `Top` fails naming `Sum` (R-ART-22, D-100).
#[test]
fn ac_art_10_only_the_rejected_goal_loses_its_entry_and_run_names_it() {
    let dir = project("three-levels");
    let text = format!(
        "{}\ngoal Top(n: Number) -> Number:\n    call:\n        result = Sum(n)\n",
        source("Double it.")
    );
    build_with(&dir, &text, Some(&full_script()), SynthOptions::default());
    let text = text.replace("Double it.", "Twice.");
    let script = Scripted::new([
        Step::Reply(body_reply(&double_off_at_three())),
        Step::Reply("nope".to_owned()),
    ]);
    let options = SynthOptions {
        max_retries: 0,
        ..SynthOptions::default()
    };
    let built = build_with(&dir, &text, Some(&script), options);
    assert_eq!(status(&built, "Sum"), Status::Failed);
    assert_eq!(status(&built, "Top"), Status::Blocked);
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    assert!(lock.entry(FILE, "Sum").is_none());
    assert!(lock.entry(FILE, "Top").is_some());
    let program = program(&text);
    let id = program
        .goals
        .iter()
        .position(|g| g.name == "Top")
        .map(velme_sema::hir::GoalId)
        .expect("Top");
    let Err(error) = velme_runtime::Registry::load(&program, id, FILE, &lock, &velme_runtime::Store::new(&dir)) else {
        panic!("Top must not load");
    };
    assert!(
        error.iter().any(|d| d.message.contains("`Sum` has no verified build")),
        "{error:?}"
    );
}

/// A watchdog stop while a locked goal is checked again fails the goal with `VL0603` and keeps its entry: the lock never
/// depends on timing (INV-3, D-100).
#[test]
fn ac_art_10_a_watchdog_stop_on_a_lock_hit_keeps_the_entry() {
    #[derive(Debug)]
    struct Jumping(AtomicU64);
    impl Clock for Jumping {
        fn now(&self) -> Duration {
            Duration::from_secs(self.0.fetch_add(1000, Ordering::SeqCst))
        }
    }
    let dir = project("watchdog-lock-hit");
    let text = source("Double it.");
    build_with(&dir, &text, Some(&full_script()), SynthOptions::default());
    let before = Lock::read(&dir).expect("lock").expect("a lock");
    let program = program(&text);
    let mut contacts = 0;
    let input = BuildInput {
        mode: velme_runtime::Mode::Build,
        program: &program,
        source: &text,
        project: &dir,
        file: FILE,
        backend: None,
        options: SynthOptions {
            reply_format: velme_synth::ReplyFormat::IrJson,
            ..SynthOptions::default()
        },
        run: Options {
            clock: Arc::new(Jumping(AtomicU64::new(0))),
            ..Options::default()
        },
    };
    let report = build(&input, &mut || contacts += 1);
    let double = report.goals.iter().find(|g| g.goal == "Double").expect("goal");
    assert_eq!(double.diagnostics[0].code, Code::Timeout);
    let after = Lock::read(&dir).expect("lock").expect("a lock");
    assert_eq!(after.entry(FILE, "Double"), before.entry(FILE, "Double"));
}

/// After one `VL0404` the provider is not called again: the next goal that needs it ends the same way with no request
/// (AC-SYNTH-39, R-SYNTH-45).
#[test]
fn ac_synth_39_the_second_goal_gets_vl0404_without_a_request() {
    let dir = project("unavailable");
    let script = Scripted::new([
        Step::Error(ProviderError::Unavailable("down".to_owned())),
        Step::Reply(body_reply(&add_one())),
    ]);
    let built = build_with(&dir, &source("Double it."), Some(&script), SynthOptions::default());
    for goal in ["Double", "AddOne"] {
        let d = &diagnostics(&built, goal)[0];
        assert_eq!(d.code, Code::ProviderUnavailable, "{goal}");
        assert_eq!(
            d.message,
            format!("Velme couldn't reach the AI helper to build `{goal}`.")
        );
    }
    assert_eq!(script.calls(), 1);
}

/// A stored version that fails is a note of its own wording, and the note goes when a later stored version is taken:
/// the learner hears only about what still matters (R-SYNTH-46).
#[test]
fn ac_art_10_a_rejected_store_hit_leaves_no_note_when_another_is_taken() {
    let dir = project("planted-then-good");
    let text = source("Double it.");
    build_with(&dir, &text, Some(&full_script()), SynthOptions::default());
    let store = velme_runtime::Store::new(&dir);
    let good = Lock::read(&dir)
        .expect("lock")
        .expect("a lock")
        .entry(FILE, "Double")
        .expect("entry")
        .artifact;
    // A wrong artifact under the same key whose name sorts before the good one, so it is tried first.
    let genuine = serde_json::to_value(store.get(good).expect("artifact")).expect("value");
    let (id, bytes) = (3..100_000)
        .find_map(|k| {
            let mut planted = genuine.clone();
            planted["ir"]["body"]["right"] = literal(k);
            let bytes = velme_ir::to_canonical_string(&planted).expect("canonical");
            let id = velme_ir::Fingerprint::of_bytes(bytes.as_bytes());
            (id.hex() < good.hex()).then_some((id, bytes))
        })
        .expect("a wrong artifact that sorts first");
    fs::write(store.path(id), &bytes).expect("planted");
    fs::remove_file(dir.join("velme.lock")).expect("lock removed");
    let none = replies(&[]);
    let built = build_with(&dir, &text, Some(&none), SynthOptions::default());
    assert_eq!(none.calls(), 0);
    assert_eq!(status(&built, "Double"), Status::Built(Source::Store));
    let double = built.report.goals.iter().find(|g| g.goal == "Double").expect("goal");
    assert!(double.notes.is_empty(), "{:?}", double.notes);
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    assert_eq!(lock.entry(FILE, "Double").expect("entry").artifact, good);
}

/// The one-line codes of a goal's diagnostics, for asserting how a locked or offline build ended.
fn codes(built: &Built, goal: &str) -> Vec<Code> {
    diagnostics(built, goal).iter().map(|d| d.code).collect()
}

/// `--locked` with one stale goal fails with `VL0702` naming it, constructs no provider, contacts none, and writes
/// nothing (AC-ART-05, AC-SYNTH-08, R-ART-15, D-106).
#[test]
fn ac_art_05_a_locked_build_lists_the_stale_goal_and_constructs_no_provider() {
    let dir = project("locked_stale");
    build_with(
        &dir,
        &source("Double it."),
        Some(&full_script()),
        SynthOptions::default(),
    );
    let before = snapshot(&dir);
    // Only what the artifact doesn't record changed, so the entry is stale by its `contract_key` alone.
    let edited = source("Twice the number.");
    let locked = build_mode(
        &dir,
        &edited,
        Some(&PanicProvider),
        SynthOptions::default(),
        Mode::Locked,
    );
    assert_eq!(status(&locked, "Double"), Status::Failed);
    let d = &diagnostics(&locked, "Double")[0];
    assert_eq!(d.code, Code::LockStale);
    assert!(
        d.message.contains("`Double` changed since it was last built"),
        "{}",
        d.message
    );
    assert_eq!(status(&locked, "AddOne"), Status::Built(Source::Lock));
    // Goals above the stale one can't be checked against it.
    assert_eq!(status(&locked, "Sum"), Status::Blocked);
    // A locked build builds nothing, so it says it didn't check.
    assert_eq!(
        diagnostics(&locked, "Sum")[0].message,
        "`Sum` wasn't checked because `Double` isn't usable."
    );
    assert_eq!((locked.report.summary.calls, locked.contacts), (0, 0));
    assert_eq!(snapshot(&dir), before);
}

/// A locked build ignores the lock entries of goals no longer in the source, and never prunes them (D-106).
#[test]
fn a_locked_build_ignores_entries_of_deleted_goals_and_writes_nothing() {
    let dir = project("locked_deleted");
    build_with(
        &dir,
        &source("Double it."),
        Some(&full_script()),
        SynthOptions::default(),
    );
    let before = snapshot(&dir);
    // `Both` is gone from the source, but its entry stays in the lock.
    let text = source("Double it.");
    let text = text.split("goal Both").next().expect("a prefix").to_owned();
    let locked = build_mode(&dir, &text, Some(&PanicProvider), SynthOptions::default(), Mode::Locked);
    assert!(locked.report.goals.iter().all(|g| matches!(g.status, Status::Built(_))));
    assert_eq!(locked.report.goals.len(), 3);
    assert_eq!(locked.report.summary.lock_hits, 3);
    assert_eq!(snapshot(&dir), before);
}

/// A locked artifact that no longer passes its examples, though its file is consistent, is `VL0702` with that cause;
/// the entry is not dropped and nothing is written (R-ART-15, D-106, AC-ART-11 locked part).
#[test]
fn a_locked_build_reverifies_lock_hits_and_reports_a_failure_as_vl0702() {
    let dir = project("locked_reverify");
    let text = source("Double it.");
    let program = program(&text);
    // `n + 1` is a valid `Double` that fails its example.
    install(
        &dir,
        FILE,
        &program,
        &ir(
            "Double",
            &json!({"kind": "binary", "op": "add", "left": input(), "right": literal(1)}),
        ),
    );
    install(&dir, FILE, &program, &add_one());
    let before = snapshot(&dir);
    let lock = fs::read(dir.join("velme.lock")).expect("lock");
    let locked = build_mode(&dir, &text, Some(&PanicProvider), SynthOptions::default(), Mode::Locked);
    assert_eq!(codes(&locked, "Double"), [Code::LockStale]);
    let d = &diagnostics(&locked, "Double")[0];
    assert!(d.message.contains("no longer passes its examples"), "{}", d.message);
    assert!(!d.notes.is_empty());
    assert_eq!(status(&locked, "AddOne"), Status::Built(Source::Lock));
    assert_eq!((locked.report.summary.calls, locked.contacts), (0, 0));
    assert_eq!(snapshot(&dir), before);
    assert_eq!(fs::read(dir.join("velme.lock")).expect("lock"), lock);
}

/// A missing lock entry is `VL0702`; a missing or damaged artifact file is `VL0701` or `VL0703` (R-ART-10, D-106).
#[test]
fn a_locked_build_tells_a_missing_entry_from_a_missing_or_damaged_file() {
    let dir = project("locked_codes");
    let text = source("Double it.");
    build_with(&dir, &text, Some(&full_script()), SynthOptions::default());
    let lock = Lock::read(&dir).expect("lock").expect("a lock");
    let file = |goal: &str| velme_runtime::Store::new(&dir).path(lock.entry(FILE, goal).expect("an entry").artifact);
    fs::remove_file(file("Double")).expect("removed");
    let mut bytes = fs::read(file("AddOne")).expect("artifact");
    bytes.push(b' ');
    fs::write(file("AddOne"), bytes).expect("damaged");
    let locked = build_mode(&dir, &text, Some(&PanicProvider), SynthOptions::default(), Mode::Locked);
    assert_eq!(codes(&locked, "Double"), [Code::ArtifactUnavailable]);
    assert_eq!(codes(&locked, "AddOne"), [Code::ArtifactCorrupt]);
    fs::remove_file(dir.join("velme.lock")).expect("lock removed");
    let locked = build_mode(&dir, &text, Some(&PanicProvider), SynthOptions::default(), Mode::Locked);
    assert_eq!(codes(&locked, "Double"), [Code::LockStale]);
    assert!(diagnostics(&locked, "Double")[0].message.contains("no verified build"));
}

/// `--offline` contacts no provider at all, the identity step included, and doesn't look in the store: a goal that
/// isn't fresh in the lock is `VL0404` in the offline wording, even when the store holds its artifact (AC-SYNTH-08,
/// R-CLI-05, D-106).
#[test]
fn ac_synth_08_an_offline_build_needs_no_contact_and_skips_the_store() {
    let dir = project("offline");
    let first = source("Double it.");
    build_with(&dir, &first, Some(&full_script()), SynthOptions::default());
    // A second plan, so the store holds a `Double` for each and the lock the newer one.
    build_with(
        &dir,
        &source("Twice the number."),
        Some(&replies(&[double()])),
        SynthOptions::default(),
    );
    let before = snapshot(&dir);
    let offline = build_mode(
        &dir,
        &first,
        Some(&PanicProvider),
        SynthOptions::default(),
        Mode::Offline,
    );
    assert_eq!(status(&offline, "Double"), Status::Failed);
    let d = &diagnostics(&offline, "Double")[0];
    assert_eq!(d.code, Code::ProviderUnavailable);
    assert_eq!(d.message, "`Double` needs building, and `--offline` is on.");
    assert_eq!(d.help.as_deref(), Some("run `velme build` without `--offline`"));
    assert_eq!(status(&offline, "AddOne"), Status::Built(Source::Lock));
    assert_eq!((offline.report.summary.calls, offline.contacts), (0, 0));
    assert_eq!(snapshot(&dir), before);
    // With every goal fresh, an offline build is a plain re-check.
    let fresh = build_mode(
        &dir,
        &source("Twice the number."),
        Some(&PanicProvider),
        SynthOptions::default(),
        Mode::Offline,
    );
    assert!(fresh.report.goals.iter().all(|g| matches!(g.status, Status::Built(_))));
    assert_eq!(fresh.contacts, 0);
}

/// Build verification and `--locked` re-verification run on the interpreter whatever backend the caller's run options
/// name: a leaf the WASM emitter declines builds and re-verifies under `wasm`, where running it would be `VL0607`,
/// and under `auto` leaves no note of a fallback (R-SBX-17, D-80, D-117).
#[test]
fn r_sbx_17_build_and_locked_verification_run_on_the_interpreter() {
    let text = "language: velme/0.3

goal Hidden(xs: List<Number>) -> Boolean:
    plan: \"Say whether a list of nothing has nothing in it.\"
    examples:
        - Hidden([1, 2]) == true
";
    // `is_empty(find(map(xs, x -> nothing), y -> true))`: a `Nothing?`, which the emitter declines.
    let nothing = json!({"kind": "literal", "type": {"t": "Nothing"}, "value": null});
    let mapped = json!({"kind": "map", "list": {"kind": "input", "name": "xs"}, "fn": {"param": "x", "body": nothing}});
    let yes = json!({"kind": "literal", "type": {"t": "Boolean"}, "value": true});
    let found = json!({"kind": "find", "list": mapped, "fn": {"param": "y", "body": yes}});
    let hidden = json!({"effects": [], "ir_version": IR_VERSION, "builtins_version": BUILTINS_VERSION, "goal": "Hidden", "types": {},
                        "domains": {}, "inputs": [["xs", {"t": "List", "of": number()}]], "output": {"t": "Boolean"},
                        "body": {"kind": "unary", "op": "is_empty", "arg": found}})
    .to_string();
    let checked = program(text);
    let wasm = Arc::new(Wasm::new(None));
    for (name, backend) in [
        ("wasm", Backend::Wasm(Arc::clone(&wasm))),
        ("auto", Backend::Auto(Arc::clone(&wasm))),
    ] {
        let dir = project(&format!("backend_{name}"));
        let script = replies(std::slice::from_ref(&hidden));
        for (mode, provider) in [
            (Mode::Build, &script as &dyn SynthBackend),
            (Mode::Locked, &PanicProvider),
        ] {
            let input = BuildInput {
                mode,
                program: &checked,
                source: text,
                project: &dir,
                file: FILE,
                backend: Some(provider),
                options: SynthOptions {
                    reply_format: velme_synth::ReplyFormat::IrJson,
                    ..SynthOptions::default()
                },
                run: Options {
                    backend: backend.clone(),
                    ..Options::default()
                },
            };
            let built = Built {
                report: build(&input, &mut || {}),
                contacts: 0,
            };
            let source = if mode == Mode::Build {
                Source::Synthesized
            } else {
                Source::Lock
            };
            assert_eq!(status(&built, "Hidden"), Status::Built(source), "{name} {mode:?}");
        }
    }
    assert!(wasm.notes().is_empty(), "{:?}", wasm.notes());
}

fn outbound_text(text: &str) -> Value {
    json!({"kind":"literal","type":{"t":"Text"},"value":text})
}

fn outbound_effect(op: &str, args: &[&str]) -> Value {
    json!({"kind":"effect","op":op,"args":args.iter().map(|value| outbound_text(value)).collect::<Vec<_>>()})
}

fn outbound_body() -> Value {
    let call = outbound_effect("request", &["test", "POST", "{}", "{}"]);
    json!({"kind":"field","of":call,"field":"body"})
}

fn outbound_replies(bodies: impl IntoIterator<Item = Value>) -> Scripted {
    Scripted::replies(bodies.into_iter().map(|body| json!({"body": body}).to_string()))
}

const CACHED_SEND_SENTINEL: &str = "cached-stub-sentinel";

fn cached_send_source(send: bool, child_stub: &str, parent_stub: &str) -> String {
    let effects = if send { "    effects send\n" } else { "" };
    format!(
        r#"language: velme/0.5

goal Child(flag: Boolean) -> Boolean:
{effects}    plan: "Start with true."
    examples:
        - Child(true) == true{child_stub}

goal Parent() -> Text:
{effects}    call:
        value = Child(false)
    plan: "Use the child value."
    examples:
        - Parent() == "expected"{parent_stub}
"#
    )
}

fn cached_send_stub(body: &str, headers: &str) -> String {
    let body = json!(body);
    format!(
        " given:\n            request(\"dst\", \"POST\", \"{{}}\", \"{{}}\") == \
         HttpResponse(status: 200, headers: [{headers}], body: {body})"
    )
}

fn cached_send_seed(dir: &Path, text: &str, fallback: Value) -> (String, velme_ir::Fingerprint) {
    let old = outbound_replies([
        json!({"kind":"literal","type":{"t":"Boolean"},"value":true}),
        json!({"kind":"if","cond":{"kind":"local","name":"value"},"then":outbound_text("expected"),"else":fallback}),
    ]);
    let built = build_with(dir, text, Some(&old), SynthOptions::default());
    assert_eq!(
        status(&built, "Parent"),
        Status::Built(Source::Synthesized),
        "{:?}",
        built.report
    );
    let program = program(text);
    let lock = Lock::read(dir).expect("read lock").expect("lock");
    let id = goal_id(&program, "Parent");
    let registry = velme_runtime::Registry::load(&program, id, FILE, &lock, &velme_runtime::Store::new(dir))
        .expect("load old candidate");
    let cached = registry.get(id).expect("cached parent");
    let mut ir = cached.ir.goal().clone();
    ir.calls.clear();
    (
        velme_ir::to_canonical_string(&ir).expect("canonical cached candidate"),
        cached.manifest.synthesis_key,
    )
}

fn cached_send_replacement() -> Scripted {
    outbound_replies([json!({"kind":"input","name":"flag"}), outbound_text("expected")])
}

#[test]
fn ac_synth_123_cached_candidate_ir_cannot_carry_authored_send_stub_values() {
    let sentinel = CACHED_SEND_SENTINEL;
    let body_stub = cached_send_stub(sentinel, "");
    let json_stub = cached_send_stub(r#"{"value":"cached\u002dstub-sentinel"}"#, "");
    let pieces = |name: &str, doc: String| {
        let mut args = vec![outbound_text(&doc)];
        if name == "json_field" {
            args.push(outbound_text("value"));
        }
        json!({"kind":"builtin","name":"encode_json","args":[{"kind":"builtin","name":name,"args":args}]})
    };
    let items_doc = json!([sentinel]).to_string();
    let field_doc = json!({"value":sentinel}).to_string();
    let items_stub = cached_send_stub(&items_doc, "");
    let field_stub = cached_send_stub(&field_doc, "");
    // A candidate that spells a piece rather than the whole body or its decoded value (R-BLT-48, D-292).
    let object_piece = json!({"id":sentinel}).to_string();
    let string_piece = json!(sentinel).to_string();
    let nested_stub = cached_send_stub(&format!(r#"{{"value":{object_piece}}}"#), "");
    // Review finding P16d1 1: a number's piece is its source spelling, which a candidate holds as Text.
    let spelled_stub = cached_send_stub(r#"{"id":12345678,"rate":1.50,"big":1e3,"low":-7}"#, "");
    let header_stub = cached_send_stub("", &format!(r#"HttpHeader(name: "location", value: "{sentinel}")"#));
    let operand_stub = format!(
        r#" given:
            notify("dst", "{{}}", "{sentinel}") == true"#
    );
    let short_stub = cached_send_stub("雪", "");
    let number_stub = cached_send_stub(r#"{"long":-1234e-3,"short":-123e-2,"flag":true}"#, "");
    let with_literal = |literal: Value| {
        json!({"kind":"if","cond":{"kind":"binary","op":"eq","left":literal,"right":literal},
            "then":outbound_text("unrelated"),"else":outbound_text("other")})
    };
    for (name, send, child, parent, fallback, projects) in [
        (
            "json_items",
            true,
            "",
            items_stub.as_str(),
            pieces("json_items", items_doc),
            true,
        ),
        (
            "json_field",
            true,
            "",
            field_stub.as_str(),
            pieces("json_field", field_doc),
            true,
        ),
        (
            "json_object_piece",
            true,
            "",
            nested_stub.as_str(),
            outbound_text(&object_piece),
            true,
        ),
        (
            "json_string_piece",
            true,
            "",
            field_stub.as_str(),
            outbound_text(&string_piece),
            true,
        ),
        (
            "older_object_piece",
            true,
            "",
            nested_stub.as_str(),
            outbound_text(&object_piece),
            false,
        ),
        (
            "older_string_piece",
            true,
            "",
            field_stub.as_str(),
            outbound_text(&string_piece),
            false,
        ),
        (
            "json_number_piece",
            true,
            "",
            spelled_stub.as_str(),
            outbound_text("12345678"),
            true,
        ),
        (
            "json_decimal_piece",
            true,
            "",
            spelled_stub.as_str(),
            outbound_text("1.50"),
            true,
        ),
        (
            "json_exponent_piece",
            true,
            "",
            spelled_stub.as_str(),
            outbound_text("1e3"),
            true,
        ),
        // Under both of D-292's minimums, four bytes of Text and four digits of a Number.
        (
            "json_short_number_piece",
            true,
            "",
            spelled_stub.as_str(),
            outbound_text("-7"),
            false,
        ),
        (
            "older_number_piece",
            true,
            "",
            spelled_stub.as_str(),
            outbound_text("12345678"),
            false,
        ),
        ("own", true, "", body_stub.as_str(), outbound_text(sentinel), true),
        (
            "descendant",
            true,
            body_stub.as_str(),
            "",
            outbound_text(sentinel),
            true,
        ),
        ("json", true, "", json_stub.as_str(), outbound_text(sentinel), true),
        ("header", true, "", header_stub.as_str(), outbound_text(sentinel), true),
        (
            "operand",
            true,
            "",
            operand_stub.as_str(),
            outbound_text(sentinel),
            true,
        ),
        ("short", true, "", short_stub.as_str(), outbound_text("雪"), false),
        ("other", true, "", body_stub.as_str(), outbound_text("unrelated"), false),
        ("pure", false, "", "", outbound_text("unrelated"), false),
        (
            "four digits",
            true,
            "",
            number_stub.as_str(),
            with_literal(json!({"kind":"literal","type":{"t":"Number"},"value":-1.234})),
            true,
        ),
        (
            "three digits",
            true,
            "",
            number_stub.as_str(),
            with_literal(json!({"kind":"literal","type":{"t":"Number"},"value":-1.23})),
            false,
        ),
        (
            "boolean",
            true,
            "",
            number_stub.as_str(),
            with_literal(json!({"kind":"literal","type":{"t":"Boolean"},"value":true})),
            false,
        ),
    ] {
        let dir = project(&format!("cached-send-{name}"));
        let mut text = cached_send_source(send, child, parent);
        if name.starts_with("json_") {
            text = text.replace("velme/0.5", "velme/0.6");
        }
        let (old_ir, old_key) = cached_send_seed(&dir, &text, fallback);
        if name == "descendant" {
            fs::remove_file(dir.join("velme.lock")).expect("exercise the stored candidate without its pin");
        }
        let changed = text.replace("Start with true.", "Use the input.");
        let provider = cached_send_replacement();
        let built = build_with(&dir, &changed, Some(&provider), SynthOptions::default());
        assert_eq!(
            status(&built, "Parent"),
            Status::Built(Source::Synthesized),
            "{name}: {:?}",
            built.report
        );
        let requests = provider.requests();
        assert_eq!(requests.len(), 2, "{name}");
        assert_eq!(provider.limits()[1].synthesis_key, old_key, "{name}");
        let actual = velme_ir::to_canonical_string(&requests[1]).expect("canonical request");
        if projects {
            assert!(
                !actual.contains(sentinel),
                "{name}: cached candidate leaked a send stub literal"
            );
            if old_ir.contains(sentinel) {
                assert!(
                    built.report.goals[1].notes.iter().any(|note| note.contains(sentinel)),
                    "{name}: the local rejection lost the actual result"
                );
            }
        }
        let program = program(&changed);
        let mut expected = build_request(&program, goal_id(&program, "Parent"), &changed).expect("parent request");
        let (code, message, detail) = if send {
            (
                Code::ExampleFailed,
                "Verification case 1 failed. Check the outbound operation and its fixture.".to_owned(),
                String::new(),
            )
        } else {
            (
                Code::VerificationFailed,
                "The candidate failed verification: For Parent(), `Parent` gave \"unrelated\" but the example expects \"expected\".".to_owned(),
                "input: {}".to_owned(),
            )
        };
        expected.attempts.push(AttemptFeedback {
            reply: if projects { String::new() } else { old_ir },
            diagnostics: vec![AttemptDiagnostic {
                code: code.as_str().to_owned(),
                message,
                path: None,
                detail: Some(detail),
                at: None,
                quote: Vec::new(),
            }],
        });
        assert_eq!(requests[1].attempts, expected.attempts, "{name}");
        assert_eq!(
            actual,
            velme_ir::to_canonical_string(&expected).expect("expected request bytes"),
            "{name}"
        );
    }
}

#[test]
fn ac_synth_123_cached_candidate_ir_cannot_carry_authored_send_stub_values_in_synthesis_replay() {
    let sentinel = CACHED_SEND_SENTINEL;
    let text = cached_send_source(true, "", &cached_send_stub(sentinel, ""));
    let recorded = project("cached-send-recorded");
    let replayed = project("cached-send-replayed");
    for dir in [&recorded, &replayed] {
        cached_send_seed(dir, &text, outbound_text(sentinel));
    }
    let changed = text.replace("Start with true.", "Use the input.");
    let fixtures = project("cached-send-fixtures");
    let provider = cached_send_replacement();
    let options = SynthOptions {
        reply_format: velme_synth::ReplyFormat::IrJson,
        ..SynthOptions::default()
    };
    let recorder = Recorder::new(Box::new(provider.clone()), &fixtures).with_options(&options);
    let first = build_with(&recorded, &changed, Some(&recorder), options.clone());
    assert_eq!(first.report.summary.calls, 2, "{:?}", first.report.goals);
    assert_eq!(status(&first, "Parent"), Status::Built(Source::Synthesized));
    let requests = provider.requests();
    assert!(
        !serde_json::to_string(&requests[1])
            .expect("recorded request")
            .contains(sentinel)
    );
    assert!(requests[1].attempts[0].reply.is_empty());
    assert_eq!(
        requests[1].attempts[0].diagnostics[0].code,
        Code::ExampleFailed.as_str()
    );
    let replay = Replay::new(&fixtures);
    let second = build_with(&replayed, &changed, Some(&replay), options);
    assert_eq!(second.report.summary.calls, 2, "{:?}", second.report.goals);
    assert_eq!(status(&second, "Parent"), Status::Built(Source::Synthesized));
    assert_eq!(snapshot(&replayed), snapshot(&recorded));
}

#[test]
fn outbound_omission_keeps_independent_sibling_and_caller_checks() {
    let source = r#"language: velme/0.5
goal Writer() -> Boolean:
    effects send
    plan: "Notify test."
    examples:
        - Writer() == true given:
            notify("test", "{}", "hello") == true

goal Sibling(flag: Boolean) -> Boolean:
    plan: "Return flag."
    examples:
        - Sibling(true) == true

goal Parent(flag: Boolean) -> Boolean:
    effects send
    call:
        written = Writer()
        checked = Sibling(flag)
    plan: "Return written."
    check:
        - checked == true
    examples:
        - Parent(true) == true given:
            notify("test", "{}", "hello") == true
"#;
    let dir = project("outbound-independent-sibling");
    let provider = outbound_replies([
        outbound_effect("notify", &["test", "{}", "hello"]),
        json!({"kind":"input","name":"flag"}),
        json!({"kind":"local","name":"written"}),
    ]);
    let built = build_with(
        &dir,
        source,
        Some(&provider),
        SynthOptions {
            max_retries: 0,
            ..SynthOptions::default()
        },
    );
    assert_eq!(
        status(&built, "Writer"),
        Status::Built(Source::Synthesized),
        "{:?}",
        built.report
    );
    assert_eq!(
        status(&built, "Sibling"),
        Status::Built(Source::Synthesized),
        "{:?}",
        built.report
    );
    let details = format!("{:?}", diagnostics(&built, "Parent"));
    assert!(details.contains("checked == true"), "{details}");

    let program = program(source);
    let lock = velme_runtime::Lock::read(&dir).expect("read lock").expect("lock");
    let store = velme_runtime::Store::new(&dir);
    for (goal, builtins) in [("Writer", "0.5"), ("Sibling", "0.4")] {
        let id = velme_test_support::goal_id(&program, goal);
        let registry = velme_runtime::Registry::load(&program, id, FILE, &lock, &store).expect("registry");
        let manifest = &registry.get(id).expect("goal").manifest;
        assert_eq!(manifest.builtins_version, builtins);
        assert_eq!(manifest.ir_version, "0.4");
        assert_eq!(
            manifest.prompt_version.as_deref(),
            Some(velme_synth::goal_input_version(&velme_synth::prompt_version(), builtins).as_str())
        );
    }
}

#[test]
fn ac_synth_123_child_fixture_diagnostics_stay_local_across_retries() {
    const SECRET: &str = "private-child-fixture-sentinel";
    let child = r#"language: velme/0.5
goal Child() -> Text:
    effects send
    plan: "Read the response body."
    check:
        - result == "ok"
    examples:
        - Child() == "ok" given:
            request("test", "POST", "{}", "{}") == HttpResponse(status: 200, headers: [], body: "FIXTURE")
"#;
    let local = child.replace("FIXTURE", SECRET);
    let dir = project("outbound-child-local");
    let provider = outbound_replies([outbound_body()]);
    let options = SynthOptions {
        max_retries: 0,
        ..SynthOptions::default()
    };
    let failed = build_with(&dir, &local, Some(&provider), options);
    assert_eq!(provider.requests().len(), 1);
    let local_diagnostics = diagnostics(&failed, "Child")
        .into_iter()
        .map(|d| d.message)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(local_diagnostics.contains("result == \"ok\""), "{local_diagnostics}");
    assert!(local_diagnostics.contains(SECRET), "{local_diagnostics}");
    assert!(
        !serde_json::to_string(&provider.requests())
            .expect("requests")
            .contains(SECRET)
    );

    for nested in [false, true] {
        let child = if nested {
            child.replace("FIXTURE", "ok")
        } else {
            child
                .replace("    check:\n        - result == \"ok\"\n", "")
                .replace("FIXTURE", "ok")
        };
        let text = format!(
            "{child}{}",
            r#"
goal Parent() -> Text:
    effects send
    call:
        value = Child()
    plan: "Return the child value."
    check:
        - result == "ok"
    examples:
        - Parent() == "ok" given:
            request("test", "POST", "{}", "{}") == HttpResponse(status: 200, headers: [], body: "FIXTURE")
"#
            .replace("FIXTURE", SECRET)
        );
        let dir = project(if nested { "outbound-nested" } else { "outbound-caller" });
        let provider = outbound_replies([
            outbound_body(),
            json!({"kind":"local","name":"value"}),
            outbound_text("ok"),
        ]);
        let built = build_with(&dir, &text, Some(&provider), SynthOptions::default());
        let requests = provider.requests();
        assert_eq!(requests.len(), 3, "{:?}", built.report);
        assert_eq!(requests[1].goal, "Parent");
        assert_eq!(requests[2].goal, "Parent");
        assert!(!requests[2].attempts.is_empty());
        let captured = serde_json::to_string(&requests).expect("requests");
        assert!(!captured.contains(SECRET), "{captured}");
    }
    let text = child
        .replace("Child()", "Child(flag: Boolean)")
        .replace("- Child(flag: Boolean)", "- Child(true)")
        .replace("FIXTURE", SECRET)
        .replace("    check:\n        - result == \"ok\"\n", "")
        .replace("Child(true) == \"ok\"", "Child(true) == \"safe\"");
    let call = outbound_effect("request", &["test", "POST", "{}", "{}"]);
    let gives_safe = |cond| json!({"kind":"if","cond":cond,"then":outbound_text("safe"),"else":outbound_text("other")});
    let condition =
        json!({"kind":"binary","op":"eq","left":{"kind":"field","of":call,"field":"status"},"right":literal(200)});
    let branches = |otherwise| {
        json!({
            "kind":"if","cond":{"kind":"input","name":"flag"},"then":gives_safe(condition.clone()),"else":otherwise,
        })
    };
    let provider = outbound_replies([
        branches(gives_safe(outbound_effect("delete", &["test", "{}"]))),
        branches(outbound_text("other")),
    ]);
    let dir = project("outbound-omission-retry");
    let built = build_with(&dir, &text, Some(&provider), SynthOptions::default());
    assert_eq!(
        status(&built, "Child"),
        Status::Built(Source::Synthesized),
        "{:?}",
        built.report
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].attempts[0].diagnostics[0].message.contains("delete"));
    assert!(!serde_json::to_string(&requests).expect("requests").contains(SECRET));
}

#[test]
fn outbound_fixtures_validate_before_omission_and_require_root_coverage() {
    let base = r#"language: velme/0.5
goal Alert(flag: Boolean) -> Boolean:
    effects send
    plan: "Notify the recipient."
    examples:
        - Alert(true) == true given:
            notify("alerts", "{}", "fixture") == true
            delete("unused", "{}") == true
"#;
    let happy = outbound_effect("notify", &["alerts", "{}", "fixture"]);
    let conditional = |other| {
        json!({
            "kind":"if", "cond":{"kind":"input","name":"flag"},
            "then": happy, "else":other,
        })
    };

    let dir = project("outbound-accepted");
    let provider = outbound_replies([happy.clone()]);
    let built = build_with(&dir, base, Some(&provider), SynthOptions::default());
    assert_eq!(
        status(&built, "Alert"),
        Status::Built(Source::Synthesized),
        "{:?}",
        built.report
    );
    assert!(format!("{:?}", built.report).contains("Omitted"));
    let locked = build_mode(&dir, base, None, SynthOptions::default(), Mode::Locked);
    assert_eq!(status(&locked, "Alert"), Status::Built(Source::Lock));
    assert!(format!("{:?}", locked.report).contains("Omitted"));
    let program = program(base);
    let id = velme_test_support::goal_id(&program, "Alert");
    let lock = velme_runtime::Lock::read(&dir).expect("read lock").expect("lock");
    let registry =
        velme_runtime::Registry::load(&program, id, FILE, &lock, &velme_runtime::Store::new(&dir)).expect("registry");
    velme_wasm::emit(&registry.get(id).expect("Alert").ir).expect("send goal emits WASM");
    let tested = velme_runtime::test_goal(&program, id, base, &registry, &Options::default()).expect("test");
    assert_eq!(tested.examples, 1);
    assert!(tested.omitted_inputs > 0);

    let missing = outbound_effect("notify", &["alerts", "{}", "different"]);
    let provider = outbound_replies([missing]);
    let built = build_with(
        &project("outbound-missing"),
        base,
        Some(&provider),
        SynthOptions {
            max_retries: 0,
            ..SynthOptions::default()
        },
    );
    let missing_details = format!("{:?}", diagnostics(&built, "Alert"));
    assert!(
        missing_details.contains("VL0505") && missing_details.contains("different"),
        "{missing_details}"
    );

    let checked = base.replace("    examples:", "    check:\n        - flag == true\n    examples:");
    let provider = outbound_replies([happy.clone()]);
    let built = build_with(
        &project("outbound-independent-check"),
        &checked,
        Some(&provider),
        SynthOptions {
            max_retries: 0,
            ..SynthOptions::default()
        },
    );
    let check_details = format!("{:?}", diagnostics(&built, "Alert"));
    assert!(check_details.contains("flag == true"), "{check_details}");

    for (name, otherwise, expected) in [
        ("coverage", outbound_effect("delete", &["alerts", "{}"]), "delete"),
        ("malformed", outbound_effect("delete", &["Bad", "{}"]), "destination"),
        (
            "overcap",
            json!({"kind":"effect","op":"notify","args":[
                outbound_text("alerts"),outbound_text("{}"),
                json!({"kind":"binary","op":"add","left":outbound_text(&"x".repeat(32768)),"right":outbound_text(&"x".repeat(32769))})
            ]}),
            "64 KiB",
        ),
    ] {
        let dir = project(&format!("outbound-{name}"));
        let provider = outbound_replies([conditional(otherwise)]);
        let options = SynthOptions {
            max_retries: 0,
            ..SynthOptions::default()
        };
        let built = build_with(&dir, base, Some(&provider), options);
        let diagnostics = format!("{:?}", diagnostics(&built, "Alert"));
        assert!(diagnostics.contains(expected), "{name}: {diagnostics}");
    }
}

#[test]
fn outbound_child_omission_does_not_hide_a_caller_body_division_by_zero() {
    let source = r#"language: velme/0.5
goal Child() -> HttpResponse:
    effects send
    plan: "Make the request."
    examples:
        - Child() == HttpResponse(status: 200, headers: [], body: "ok") given:
            request("test", "POST", "{}", "{}") == HttpResponse(status: 200, headers: [], body: "ok")
goal Parent(flag: Boolean) -> Number:
    effects send
    call:
        response = Child()
    plan: "Use the response status only when flag is true."
    examples:
        - Parent(true) == 200 given:
            request("test", "POST", "{}", "{}") == HttpResponse(status: 200, headers: [], body: "ok")
"#;
    let body = json!({"kind":"if","cond":{"kind":"input","name":"flag"},
        "then":{"kind":"field","of":{"kind":"local","name":"response"},"field":"status"},
        "else":{"kind":"binary","op":"div","left":literal(1),"right":literal(0)}});
    let provider = outbound_replies([
        outbound_effect("request", &["test", "POST", "{}", "{}"]),
        body.clone(),
        body,
    ]);
    let built = build_with(
        &project("outbound-independent-body"),
        source,
        Some(&provider),
        SynthOptions {
            max_retries: 1,
            ..SynthOptions::default()
        },
    );
    assert_eq!(
        status(&built, "Child"),
        Status::Built(Source::Synthesized),
        "{:?}",
        built.report
    );
    assert_eq!(status(&built, "Parent"), Status::Failed, "{:?}", built.report);
    let diagnostics = format!("{:?}", diagnostics(&built, "Parent"));
    assert!(diagnostics.contains("divide 1 by 0"), "{diagnostics}");
    let requests = provider.requests();
    let feedback = &requests[2].attempts[0].diagnostics;
    assert!(feedback.iter().any(|d| d.code == "VL0602"), "{feedback:?}");
}

#[test]
fn outbound_fixture_operation_501_stops_the_whole_verification_case() {
    for count in [500, 501] {
        let source = format!(
            r#"language: velme/0.5
goal Alert() -> Number:
    effects send
    plan: "Notify once per item and count the results."
    examples:
        - Alert() == {count} given:
            notify("alerts", "{{}}", "fixture") == true
"#
        );
        let body = json!({"kind":"builtin","name":"length","args":[{"kind":"map",
            "list":{"kind":"list","of":{"t":"Number"},"items":vec![literal(1); count]},
            "fn":{"param":"x","body":outbound_effect("notify", &["alerts", "{}", "fixture"])}
        }]});
        let provider = outbound_replies([body]);
        let built = build_with(
            &project(&format!("outbound-operations-{count}")),
            &source,
            Some(&provider),
            SynthOptions {
                max_retries: 0,
                ..SynthOptions::default()
            },
        );
        if count == 500 {
            assert_eq!(
                status(&built, "Alert"),
                Status::Built(Source::Synthesized),
                "{:?}",
                built.report
            );
        } else {
            assert_eq!(status(&built, "Alert"), Status::Failed, "{:?}", built.report);
            assert_eq!(diagnostics(&built, "Alert")[0].code, Code::RunLimitExceeded);
        }
    }
}

#[test]
fn repeated_missing_send_fixture_keeps_the_response_derived_call_local() {
    const SECRET: &str = "sentinel-from-child-fixture";
    let source = r#"language: velme/0.5
goal Child() -> Text:
    effects send
    plan: "Return the response body."
    examples:
        - Child() == "ok" given:
            request("test", "POST", "{}", "{}") == HttpResponse(status: 200, headers: [], body: "ok")
goal Parent() -> Boolean:
    effects send
    call:
        message = Child()
    plan: "Notify with the response body."
    examples:
        - Parent() == true given:
            request("test", "POST", "{}", "{}") == HttpResponse(status: 200, headers: [], body: "SENTINEL")
"#
    .replace("SENTINEL", SECRET);
    let body = json!({"kind":"effect","op":"notify","args":[outbound_text("alerts"),outbound_text("{}"),
        {"kind":"local","name":"message"}]});
    let provider = outbound_replies([outbound_body(), body.clone(), body]);
    let built = build_with(
        &project("outbound-repeat-private-stub"),
        &source,
        Some(&provider),
        SynthOptions::default(),
    );
    assert_eq!(
        status(&built, "Child"),
        Status::Built(Source::Synthesized),
        "{:?}",
        built.report
    );
    assert_eq!(status(&built, "Parent"), Status::Failed, "{:?}", built.report);
    let local = diagnostics(&built, "Parent")
        .into_iter()
        .map(|d| d.message)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        local.contains(&format!(r#"notify("alerts", "{{}}", "{SECRET}")"#)),
        "{local}"
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    assert!(
        !serde_json::to_string(&requests)
            .expect("provider requests")
            .contains(SECRET)
    );
}

#[test]
fn outbound_root_loads_legacy_child_with_preslice_identity_and_rejects_swapped_catalogs() {
    let source = r#"language: velme/0.5
goal Plain() -> Text:
    plan: "Return text."
goal Parent() -> Text:
    effects send
    call:
        text = Plain()
    plan: "Notify and return the child's text."
    examples:
        - Parent() == "yes" given:
            notify("alerts", "{}", "fixture") == true
"#;
    let dir = project("outbound-mixed-catalogs");
    let provider = outbound_replies([
        outbound_text("yes"),
        json!({"kind":"if","cond":outbound_effect("notify", &["alerts", "{}", "fixture"]),
            "then":{"kind":"local","name":"text"},"else":outbound_text("no")}),
    ]);
    let built = build_with(&dir, source, Some(&provider), SynthOptions::default());
    assert_eq!(
        status(&built, "Parent"),
        Status::Built(Source::Synthesized),
        "{:?}",
        built.report
    );
    let requests = provider.requests();
    assert_eq!(requests[0].goal, "Plain");
    // Built with the pre-slice code at 207d5df, with Plain alone under velme/0.4.
    assert_eq!(
        velme_ir::Fingerprint::of_bytes(&serde_json::to_vec(&requests[0]).expect("request bytes")).to_string(),
        "b3:cb32f813627846cefcd766485d54f36a44546a7bd6e59d1d3b175996ced09d99",
    );
    let p = program(source);
    let parent = velme_test_support::goal_id(&p, "Parent");
    let lock = Lock::read(&dir).expect("read lock").expect("lock");
    let registry = velme_runtime::Registry::load(&p, parent, FILE, &lock, &velme_runtime::Store::new(&dir))
        .expect("load the send root and its legacy child");
    for (name, catalog, swapped) in [("Plain", "0.4", "0.5"), ("Parent", "0.5", "0.4")] {
        let id = velme_test_support::goal_id(&p, name);
        let locked = registry.get(id).expect("reachable goal");
        assert_eq!(locked.manifest.builtins_version, catalog);
        assert_eq!(locked.manifest.ir_version, "0.4");
        if name == "Plain" {
            assert_eq!(
                locked.manifest.prompt_version.as_deref(),
                Some("prompt-3:4185464a625a77e6b24c8ca91b77fc895dfd47a322acc80c8071d1d0800a40a4"),
            );
        }
        let mut ir = locked.ir.goal().clone();
        ir.builtins_version = swapped.to_owned();
        let calls = velme_check::calls(&p, id).expect("compiler calls");
        let request = velme_ir::Request {
            program: &p,
            goal: id,
            calls: &calls,
            origin: velme_ir::Origin::Complete,
        };
        let diagnostics =
            velme_ir::validate(&serde_json::to_string(&ir).expect("IR JSON"), &request).expect_err("swapped catalog");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains(&format!("built-ins version {swapped}"))),
            "{diagnostics:?}"
        );
    }

    // An explicit language-header migration changes the contract key even for a legacy-catalog goal.
    let legacy_source = "language: velme/0.4\ngoal Plain() -> Text:\n    plan: \"Return text.\"\n";
    let legacy_dir = project("outbound-preslice-identity");
    let legacy_provider = outbound_replies([outbound_text("yes")]);
    let legacy = build_with(
        &legacy_dir,
        legacy_source,
        Some(&legacy_provider),
        SynthOptions::default(),
    );
    assert_eq!(
        status(&legacy, "Plain"),
        Status::Built(Source::Synthesized),
        "{:?}",
        legacy.report
    );
    let legacy_program = program(legacy_source);
    let plain = velme_test_support::goal_id(&legacy_program, "Plain");
    let lock = Lock::read(&legacy_dir).expect("read lock").expect("lock");
    let registry = velme_runtime::Registry::load(
        &legacy_program,
        plain,
        FILE,
        &lock,
        &velme_runtime::Store::new(&legacy_dir),
    )
    .expect("load standalone legacy goal");
    let manifest = &registry.get(plain).expect("legacy goal").manifest;
    assert_eq!(
        manifest.contract_key.to_string(),
        "b3:dadcd7b867564f29ccf40a62dc213543d48e5e079c2835a085735293627998f9"
    );
    assert_eq!(
        manifest.synthesis_key.to_string(),
        "b3:374f78ab8a252940eaf390522785f5c1faaaa476222e84c172adc291ac8bbfab"
    );
}

// ---- a recheck when only examples or checks were added (R-ART-31, D-386) ----

const SUM_CHECK: &str = "        - result == n * 2 + 1\n";
const SUM_EXAMPLE: &str = "        - Sum(3) == 7\n";
const DOUBLE_EXAMPLE: &str = "        - Double(2) == 4\n";

/// `source("Double it.")` with each `from` replaced by its `to`.
fn changed(edits: &[(&str, &str)]) -> String {
    edits.iter().fold(source("Double it."), |text, (from, to)| {
        assert_eq!(text.matches(from).count(), 1, "{from}");
        text.replace(from, to)
    })
}

/// A project built from `source("Double it.")`, with `sum` as the body of `Sum`.
fn seeded(name: &str, sum: String) -> PathBuf {
    let dir = project(name);
    let script = replies(&[double(), add_one(), sum]);
    let built = build_with(&dir, &source("Double it."), Some(&script), SynthOptions::default());
    assert_eq!(built.report.summary.calls, 3);
    dir
}

fn pin(dir: &Path, goal: &str) -> velme_runtime::Entry {
    let lock = Lock::read(dir).expect("lock").expect("a lock");
    lock.entry(FILE, goal).expect("an entry").clone()
}

/// Added examples, checks or both that the locked implementation satisfies cost no contact with the provider, not even
/// its identity step, and need none, nor a network: the same IR is stored and pinned under the new contract, with the
/// provenance of the provider that wrote it.
#[test]
fn ac_art_26_added_cases_the_locked_implementation_passes_are_pinned_without_a_provider() {
    let example = format!("{DOUBLE_EXAMPLE}        - Double(5) == 10\n");
    let check = "    check:\n        - result == n + n\n    examples:\n        - Double(2) == 4\n";
    let both = format!("{check}        - Double(5) == 10\n        - Double(0.5) == 1\n");
    let old = "    examples:\n        - Double(2) == 4\n";
    let seeds = [
        ("example", DOUBLE_EXAMPLE, &*example),
        ("check", old, check),
        ("both", old, &*both),
    ];
    let ways: [(&str, Option<&dyn SynthBackend>, Mode); 3] = [
        ("provider", Some(&PanicProvider), Mode::Build),
        ("none", None, Mode::Build),
        ("offline", Some(&PanicProvider), Mode::Offline),
    ];
    for (what, from, to) in seeds {
        for (way, backend, mode) in ways {
            let dir = seeded(&format!("recheck-{what}-{way}"), sum());
            let store = velme_runtime::Store::new(&dir);
            let text = changed(&[(from, to)]);
            let (double_before, sum_before) = (pin(&dir, "Double"), pin(&dir, "Sum"));
            let built = build_mode(&dir, &text, backend, SynthOptions::default(), mode);
            assert_eq!(
                status(&built, "Double"),
                Status::Built(Source::Reverified),
                "{what} {way}"
            );
            let summary = built.report.summary;
            assert_eq!(
                (summary.calls, summary.synthesized, summary.store_hits, built.contacts),
                (0, 0, 0, 0)
            );
            assert_eq!(summary.lock_hits, 4);
            let double = built.report.goals.iter().find(|g| g.goal == "Double").expect("goal");
            assert_eq!(
                (double.weak_checks.as_deref(), double.notes.as_slice()),
                (Some(&[][..]), &[][..])
            );

            // The IR and its author are the old ones, the contract and what was verified are new.
            let after = pin(&dir, "Double");
            let program = program(&text);
            let contract = velme_ir::contract_key(&program, goal_id(&program, "Double")).expect("contract key");
            assert_ne!(after.artifact, double_before.artifact);
            assert_eq!(
                (after.contract_key, after.signature),
                (contract, double_before.signature)
            );
            let (old, new) = (
                store.get(double_before.artifact).expect("old artifact"),
                store.get(after.artifact).expect("new artifact"),
            );
            assert_eq!(old.ir, new.ir);
            let author = |a: &velme_runtime::Artifact| {
                let m = &a.manifest;
                (
                    m.provider.clone(),
                    m.prompt_version.clone(),
                    m.model_version.clone(),
                    m.backend.clone(),
                )
            };
            assert_eq!(author(&old), author(&new));
            assert_eq!(new.manifest.contract_key, contract);
            assert_eq!(
                new.manifest.verification.examples,
                to.matches("Double(").count() as u64,
                "{what}"
            );
            assert_ne!(old.manifest.verification.input_set, new.manifest.verification.input_set);
            let synthesis = velme_ir::Synthesis {
                input_version: new.manifest.prompt_version.as_deref().expect("a prompt version"),
                compiler_version: &new.manifest.compiler_version,
                provider: &new.manifest.provider,
                model: new.manifest.model_version.as_deref().expect("a model version"),
            };
            let key = velme_ir::synthesis_key(contract, &synthesis).expect("synthesis key");
            assert_eq!(new.manifest.synthesis_key, key);

            // Its caller is checked against it as against any changed child, and keeps its own pin.
            assert_eq!(status(&built, "Sum"), Status::Built(Source::Reverified));
            assert_eq!(pin(&dir, "Sum"), sum_before);

            let files = snapshot(&dir);
            let locked = build_mode(&dir, &text, None, SynthOptions::default(), Mode::Locked);
            assert!(locked.report.goals.iter().all(|g| matches!(g.status, Status::Built(_))));
            let again = build_with(&dir, &text, Some(&PanicProvider), SynthOptions::default());
            assert_eq!(status(&again, "Double"), Status::Built(Source::Lock));
            assert_eq!(snapshot(&dir), files);
        }
    }
}

/// A `--locked` build says the lock is stale and writes nothing, whatever a recheck would have given.
#[test]
fn a_locked_build_never_rechecks_an_added_example() {
    let dir = seeded("recheck-locked", sum());
    let before = snapshot(&dir);
    let text = changed(&[(SUM_EXAMPLE, "        - Sum(3) == 7\n        - Sum(5) == 11\n")]);
    let locked = build_mode(&dir, &text, Some(&PanicProvider), SynthOptions::default(), Mode::Locked);
    assert_eq!(codes(&locked, "Sum"), [Code::LockStale]);
    assert_eq!(snapshot(&dir), before);
}

/// An added example the locked implementation fails leads to ordinary synthesis: the request is the one a project with
/// no lock sends, with nothing about the recheck in it. A failed synthesis keeps the stale entry (R-ART-22).
#[test]
fn ac_art_28_an_added_example_the_locked_implementation_fails_is_synthesized_as_before() {
    let edit = [
        ("Double it.", "Double it, but give zero for three."),
        (DOUBLE_EXAMPLE, "        - Double(2) == 4\n        - Double(3) == 0\n"),
    ];
    // The seed has the new plan already, so the example is all that is added.
    let (seed, text) = (changed(&edit[..1]), changed(&edit));
    let dir = project("recheck-fails");
    build_with(&dir, &seed, Some(&full_script()), SynthOptions::default());
    let entry = pin(&dir, "Double");
    let options = SynthOptions {
        max_retries: 0,
        ..SynthOptions::default()
    };
    let refused = build_with(&dir, &text, Some(&replies(&[double()])), options);
    assert_eq!(codes(&refused, "Double"), [Code::SynthesisFailed]);
    assert_eq!(pin(&dir, "Double"), entry);
    let unavailable = build_with(&dir, &text, None, SynthOptions::default());
    assert_eq!(codes(&unavailable, "Double"), [Code::ProviderUnavailable]);
    let offline = build_mode(&dir, &text, None, SynthOptions::default(), Mode::Offline);
    assert_eq!(codes(&offline, "Double"), [Code::ProviderUnavailable]);
    assert_eq!(pin(&dir, "Double"), entry);

    let script = replies(&[double_off_at_three(), sum_alone()]);
    let built = build_with(&dir, &text, Some(&script), SynthOptions::default());
    assert_eq!(status(&built, "Double"), Status::Built(Source::Synthesized));
    let fresh = replies(&[double_off_at_three(), add_one(), sum_alone()]);
    build_with(
        &project("recheck-fails-fresh"),
        &text,
        Some(&fresh),
        SynthOptions::default(),
    );
    assert_eq!(
        format!("{:?}", script.requests()[0]),
        format!("{:?}", fresh.requests()[0])
    );
}

/// Any change besides cases added at the end of the lists goes to synthesis, even with an added example that passes. The
/// locked body of `Sum` satisfies each of these sources, so only the proof keeps it out.
#[test]
fn ac_art_27_any_other_change_is_never_rechecked() {
    let added = "        - Sum(3) == 7\n        - Sum(5) == 11\n";
    let nine = (1..=9).map(|n| format!("        - Sum({}) == {}\n", n + 10, n * 2 + 21));
    let past = format!("{SUM_EXAMPLE}{}", nine.collect::<String>());
    let cases: [(&str, Vec<(&str, &str)>); 10] = [
        ("plan", vec![("Add one to d.", "Add 1 to d."), (SUM_EXAMPLE, added)]),
        (
            "edited",
            vec![(SUM_EXAMPLE, "        - Sum(4) == 9\n        - Sum(5) == 11\n")],
        ),
        ("removed-example", vec![("    examples:\n        - Sum(3) == 7\n", "")]),
        (
            "edited-check",
            vec![(SUM_CHECK, "        - result > n * 2\n"), (SUM_EXAMPLE, added)],
        ),
        (
            "removed-check",
            vec![
                ("    check:\n        - result == n * 2 + 1\n", ""),
                (SUM_EXAMPLE, added),
            ],
        ),
        (
            "inserted",
            vec![(SUM_EXAMPLE, "        - Sum(5) == 11\n        - Sum(3) == 7\n")],
        ),
        (
            "call",
            vec![
                ("d = Double(n)\n    plan", "d = Double(3)\n    plan"),
                (SUM_EXAMPLE, added),
            ],
        ),
        (
            "type",
            vec![
                ("Sum(n: Number) -> Number:", "Sum(n: Number) -> Number?:"),
                (SUM_EXAMPLE, added),
            ],
        ),
        (
            "child",
            vec![
                (
                    "Double(n: Number) -> Number:",
                    "Double(n: Number, m: Number?) -> Number:",
                ),
                ("Double(2) == 4", "Double(2, nothing) == 4"),
                ("d = Double(n)\n    plan", "d = Double(n, nothing)\n    plan"),
                (
                    "d = Double(n)\n        result",
                    "d = Double(n, nothing)\n        result",
                ),
                (SUM_EXAMPLE, added),
            ],
        ),
        ("past-the-bound", vec![(SUM_EXAMPLE, &past)]),
    ];
    for (what, edits) in cases {
        let dir = seeded(&format!("recheck-not-{what}"), sum_alone());
        let text = changed(&edits);
        let script = if what == "child" {
            replies(&[double(), sum_alone()])
        } else {
            replies(&[sum_alone()])
        };
        let built = build_with(&dir, &text, Some(&script), SynthOptions::default());
        assert_eq!(
            status(&built, "Sum"),
            Status::Built(Source::Synthesized),
            "{what}: {:?}",
            built.report
        );
        assert_eq!(built.contacts, 1, "{what}");
    }
    // One example fewer is within the bound, so the body above is really one that would have passed.
    let dir = seeded("recheck-at-the-bound", sum_alone());
    let eight = past.rsplit_once("        - ").expect("examples").0;
    let built = build_with(
        &dir,
        &changed(&[(SUM_EXAMPLE, eight)]),
        Some(&PanicProvider),
        SynthOptions::default(),
    );
    assert_eq!(status(&built, "Sum"), Status::Built(Source::Reverified));
}

/// A recheck runs the children of this build: one that changed behaviour in it fails its caller, which keeps nothing of
/// the attempt, and one that didn't lets the caller through.
#[test]
fn a_recheck_uses_the_children_of_this_build() {
    let text = changed(&[
        ("Double it.", "Twice."),
        (SUM_EXAMPLE, "        - Sum(3) == 7\n        - Sum(5) == 11\n"),
    ]);
    let dir = seeded("recheck-changed-child", sum());
    let script = replies(&[double_off_at_three(), sum_alone()]);
    let built = build_with(&dir, &text, Some(&script), SynthOptions::default());
    assert_eq!(status(&built, "Sum"), Status::Built(Source::Synthesized));
    assert!(script.requests()[1].attempts.is_empty());
    let dir = seeded("recheck-rebuilt-child", sum());
    let built = build_with(&dir, &text, Some(&replies(&[double()])), SynthOptions::default());
    assert_eq!(status(&built, "Double"), Status::Built(Source::Synthesized));
    assert_eq!(status(&built, "Sum"), Status::Built(Source::Reverified));
}

/// An artifact that is missing, changed on disk, or whose manifest disagrees with the lock's own entry is not used
/// (R-ART-10): with no provider the goal has no build.
#[test]
fn ac_art_29_a_recheck_uses_only_an_artifact_that_matches_the_old_entry() {
    let text = changed(&[(DOUBLE_EXAMPLE, "        - Double(2) == 4\n        - Double(5) == 10\n")]);
    let other = velme_ir::Fingerprint::of_bytes(b"other").to_string();
    for what in ["missing", "damaged", "contract_key", "signature", "effects", "goal"] {
        let dir = seeded(&format!("recheck-artifact-{what}"), sum());
        let store = velme_runtime::Store::new(&dir);
        let mut entry = pin(&dir, "Double");
        let path = store.path(entry.artifact);
        match what {
            "missing" => fs::remove_file(path).expect("removed"),
            "damaged" => fs::write(path, "{}").expect("damaged"),
            field => {
                let mut planted = serde_json::to_value(store.get(entry.artifact).expect("artifact")).expect("value");
                planted["manifest"][field] = match field {
                    "effects" => json!(["fetch"]),
                    "goal" => json!("AddOne"),
                    _ => json!(other),
                };
                let bytes = velme_ir::to_canonical_string(&planted).expect("canonical");
                entry.artifact = velme_ir::Fingerprint::of_bytes(bytes.as_bytes());
                fs::write(store.path(entry.artifact), &bytes).expect("planted");
                store.get(entry.artifact).expect("a readable artifact");
                let mut lock = Lock::read(&dir).expect("lock").expect("a lock");
                lock.insert(entry.clone());
                lock.write(&dir).expect("lock written");
            }
        }
        let built = build_with(&dir, &text, None, SynthOptions::default());
        assert_eq!(codes(&built, "Double"), [Code::ProviderUnavailable], "{what}");
        assert_eq!(pin(&dir, "Double"), entry, "{what}");
    }
}

/// P14e1 review A2: a manifest that just fits its artifact and grows in the recheck is no internal error. The goal is
/// synthesized, and nothing of the recheck stays pinned.
#[test]
fn ac_art_29_p14e1_a2_a_recheck_too_large_to_store_goes_on_to_synthesis() {
    let list = |range: std::ops::RangeInclusive<i64>| -> String {
        range.map(|n| format!("        - Double({n}) == {}\n", n * 2)).collect()
    };
    let nine = changed(&[(DOUBLE_EXAMPLE, &list(1..=9))]);
    // The tenth example makes the manifest's count one digit longer.
    let ten = changed(&[(DOUBLE_EXAMPLE, &list(1..=10))]);
    let dir = project("recheck-too-large");
    build_with(&dir, &nine, Some(&full_script()), SynthOptions::default());
    let store = velme_runtime::Store::new(&dir);
    let mut entry = pin(&dir, "Double");
    let mut planted = serde_json::to_value(store.get(entry.artifact).expect("artifact")).expect("value");
    let size = |value: &Value| velme_ir::to_canonical_string(value).expect("canonical").len();
    let room = velme_runtime_core::store::MAX_ARTIFACT_BYTES as usize - size(&planted);
    let model = planted["manifest"]["model_version"]
        .as_str()
        .expect("a model")
        .to_owned();
    planted["manifest"]["model_version"] = json!(format!("{model}{}", "m".repeat(room)));
    let bytes = velme_ir::to_canonical_string(&planted).expect("canonical");
    entry.artifact = velme_ir::Fingerprint::of_bytes(bytes.as_bytes());
    fs::write(store.path(entry.artifact), &bytes).expect("planted");
    store.get(entry.artifact).expect("it is just small enough to read");
    let mut lock = Lock::read(&dir).expect("lock").expect("a lock");
    lock.insert(entry.clone());
    lock.write(&dir).expect("lock written");

    let none = build_with(&dir, &ten, None, SynthOptions::default());
    assert_eq!(codes(&none, "Double"), [Code::ProviderUnavailable]);
    assert_eq!(pin(&dir, "Double"), entry);
    let built = build_with(&dir, &ten, Some(&replies(&[double()])), SynthOptions::default());
    assert_eq!(status(&built, "Double"), Status::Built(Source::Synthesized));
    assert_eq!(built.report.summary.lock_hits, 3);
}

/// A watchdog stop during a recheck is the goal's failure and no verdict: no synthesis follows and the entry stays.
#[test]
fn a_watchdog_stop_in_a_recheck_fails_the_goal() {
    #[derive(Debug)]
    struct Jumping(AtomicU64);
    impl Clock for Jumping {
        fn now(&self) -> Duration {
            Duration::from_secs(self.0.fetch_add(1000, Ordering::SeqCst))
        }
    }
    let dir = seeded("recheck-watchdog", sum());
    let entry = pin(&dir, "Double");
    let text = changed(&[(DOUBLE_EXAMPLE, "        - Double(2) == 4\n        - Double(5) == 10\n")]);
    let input = BuildInput {
        mode: Mode::Build,
        program: &program(&text),
        source: &text,
        project: &dir,
        file: FILE,
        backend: Some(&PanicProvider),
        options: SynthOptions::default(),
        run: Options {
            clock: Arc::new(Jumping(AtomicU64::new(0))),
            ..Options::default()
        },
    };
    let report = build(&input, &mut || panic!("a provider was contacted"));
    let double = report.goals.iter().find(|g| g.goal == "Double").expect("goal");
    assert_eq!(double.diagnostics[0].code, Code::Timeout);
    assert_eq!(pin(&dir, "Double"), entry);
}

/// Examples with `given` stubs are part of the proof and of the recheck. An added one that crosses the whole-run cap
/// sends the goal to synthesis like one that fails, and keeps the entry when that gives nothing (R-ART-22).
#[test]
fn a_recheck_reads_given_stubs_and_a_run_limit_goes_on_to_synthesis() {
    let alert = |cases: &[(i64, usize)]| {
        let examples = cases.iter().map(|(n, count)| {
            format!("        - Alert({n}) == {count} given:\n            notify(\"alerts\", \"{{}}\", \"fixture\") == true\n")
        });
        format!(
            "language: velme/0.5\ngoal Alert(n: Number) -> Number:\n    effects send\n    plan: \"Notify and count.\"\n    examples:\n{}",
            examples.collect::<String>()
        )
    };
    let notify = |count: usize| {
        json!({"kind":"builtin","name":"length","args":[{"kind":"map",
            "list":{"kind":"list","of":number(),"items":vec![literal(1); count]},
            "fn":{"param":"x","body":outbound_effect("notify", &["alerts", "{}", "fixture"])}}]})
    };
    let body = json!({"kind":"if","cond":{"kind":"binary","op":"eq","left":input(),"right":literal(9)},
        "then":notify(501),"else":notify(2)});
    let dir = project("recheck-given");
    let first = build_with(
        &dir,
        &alert(&[(1, 2)]),
        Some(&outbound_replies([body])),
        SynthOptions::default(),
    );
    assert_eq!(
        status(&first, "Alert"),
        Status::Built(Source::Synthesized),
        "{:?}",
        first.report
    );
    let text = alert(&[(1, 2), (3, 2)]);
    let built = build_with(&dir, &text, Some(&PanicProvider), SynthOptions::default());
    assert_eq!(
        status(&built, "Alert"),
        Status::Built(Source::Reverified),
        "{:?}",
        built.report
    );
    assert_ne!(built.report.goals[0].omitted_inputs, 0);

    let entry = pin(&dir, "Alert");
    let script = Scripted::replies(["nope"]);
    let options = SynthOptions {
        max_retries: 0,
        ..SynthOptions::default()
    };
    let capped = build_with(&dir, &alert(&[(1, 2), (3, 2), (9, 501)]), Some(&script), options);
    assert_eq!(codes(&capped, "Alert"), [Code::SynthesisFailed]);
    assert_eq!(script.requests().len(), 1);
    assert!(script.requests()[0].attempts.is_empty());
    assert_eq!(pin(&dir, "Alert"), entry);
}

// Approval bytes are independent of the source header. The CLI's pre_send_approval_bytes_and_hash
// and send_approval_v1_golden_freezes_wire_order_and_resolved_grant pin both encodings.
#[test]
fn older_header_locks_and_keys() {
    let mut golden = std::collections::BTreeMap::new();
    for (case, header, effects) in [
        ("default", "", ""),
        ("03", "language: velme/0.3\n", ""),
        ("04", "language: velme/0.4\n", ""),
        ("05", "language: velme/0.5\n", ""),
        ("send", "language: velme/0.5\n", "    effects send\n"),
    ] {
        let text = format!(
            "{header}goal Child(n: Number) -> Number:
    plan: \"Return n.\"
    check:
        - result == n

goal Parent(n: Number) -> Number:
{effects}    call:
        child = Child(n)
    plan: \"Return child.\"
    check:
        - result == n
"
        );
        let dir = project(&format!("older-{case}"));
        let provider = outbound_replies([input(), json!({"kind":"local","name":"child"})]);
        let built = build_with(&dir, &text, Some(&provider), SynthOptions::default());
        assert_eq!(
            status(&built, "Parent"),
            Status::Built(Source::Synthesized),
            "{:?}",
            built.report
        );
        let lock = Lock::read(&dir).expect("read").expect("lock");
        let mut row = json!({"lock":fs::read_to_string(dir.join("velme.lock")).expect("lock text")});
        for entry in lock.entries() {
            let manifest = velme_runtime::Store::new(&dir)
                .get(entry.artifact)
                .expect("artifact")
                .manifest;
            row[&manifest.goal] = json!([manifest.contract_key, manifest.synthesis_key]);
        }
        golden.insert(case, row);
    }
    let bytes = serde_json::to_string_pretty(&golden).expect("golden") + "\n";
    assert_eq!(bytes, include_str!("older-locks.json"));
}

#[test]
fn example_generated_candidate_and_invocation_use_the_owning_goals_catalog() {
    use velme_check::{Membership, check_literals, predicate_versions};
    use velme_interp::{Budget, Limits};
    use velme_ir::Versions;

    for (header, expected) in [
        (
            "0.5",
            Versions {
                ir: "0.4",
                builtins: "0.5",
            },
        ),
        (
            "0.6",
            Versions {
                ir: "0.5",
                builtins: "0.6",
            },
        ),
    ] {
        let source = format!(
            r#"language: velme/{header}
type Age = Number where value != 13
goal Alert(n: Age) -> Boolean:
    effects send
    plan: "Return true."
    examples:
        - Alert(12) == true
"#
        );
        let p = program(&source);
        let id = goal_id(&p, "Alert");
        let key = velme_ir::contract_key(&p, id).expect("key");
        let example = predicate_versions(|| assert!(check_literals(&p, &source).is_empty()));
        let generated = predicate_versions(|| {
            let cases = velme_synth::test_inputs(&p, id, &source, key, &[]).expect("generate");
            assert!(!cases.inputs.is_empty());
        });
        let membership = Membership::new(&p, &source).expect("membership");
        let invocation = predicate_versions(|| {
            let args = [velme_builtins::Value::Number(velme_builtins::Number::from(12i64))];
            membership
                .inputs(&p.goals[id.0], &args, Budget::new(Limits::SYSTEM))
                .0
                .expect("input");
        });
        assert_eq!(invocation, [expected]);
        assert_eq!(example, [expected]);
        assert!(!generated.is_empty());
        assert!(generated.iter().all(|pair| *pair == expected));

        let goal = &p.goals[id.0];
        let edited = predicate_versions(|| {
            let literals = velme_synth::draft::Literals::new(&p, goal, &source).expect("literals");
            literals.write(&goal.params[0].ty, &json!(12)).expect("draft input");
        });
        assert_eq!(edited, [expected]);

        let probe = predicate_versions(|| {
            velme_synth::probe_domain(&p, &membership, velme_sema::hir::DomainId(0)).expect("probe");
        });
        assert!(!probe.is_empty());
        let pure = if header == "0.5" { "0.4" } else { "0.6" };
        assert!(probe.iter().all(|pair| pair.ir == expected.ir && pair.builtins == pure));
    }
}

/// P16c cause A (arch F2, review-b 1 and 2): a record value re-read on the way through a build keeps a
/// `$serde_json::private::Number` key as a key; plain serde_json made a number of it, or an internal error.
#[test]
fn p16c_arch_f2_a_reserved_json_key_is_never_read_back_as_a_number() {
    const KEY: &str = "$serde_json::private::Number";
    let text = |args: &str, given: &str| {
        format!(
            "language: velme/0.6\n\n\
             type Code = Text where value != \"no\"\n\n\
             type R:\n    n as \"{KEY}\": Code\n\n\
             goal G(r: R) -> Text:\n{effects}    plan: \"Return r.n.\"\n    examples:\n{args}{given}",
            effects = if given.is_empty() { "" } else { "    effects fetch\n" },
        )
    };
    let stub = " given:\n            fetch_text(\"https://a.example/x\") == \"z\"\n";
    let example = |value: &str| format!("        - G(R(n: \"{value}\")) == \"{value}\"");
    let field = json!({"body": {"kind": "field", "of": {"kind": "input", "name": "r"}, "field": "n"}}).to_string();
    let wrong = json!({"body": {"kind": "literal", "type": {"t": "Text"}, "value": "zz"}}).to_string();
    for (name, given) in [("plain", ""), ("stubbed", stub)] {
        for value in ["abc", "5"] {
            let examples = if given.is_empty() {
                format!("{}\n", example(value))
            } else {
                example(value)
            };
            let source = text(&examples, given);
            let script = Scripted::replies([field.clone()]);
            let dir = project(&format!("p16c_reserved_{name}_{value}"));
            let built = build_with(&dir, &source, Some(&script), SynthOptions::default());
            assert!(
                matches!(status(&built, "G"), Status::Built(_)),
                "{:?}",
                diagnostics(&built, "G")
            );

            // A failing body names the input by its own JSON, never as a number.
            let script = Scripted::replies([wrong.clone(), wrong.clone(), wrong.clone()]);
            let dir = project(&format!("p16c_reserved_wrong_{name}_{value}"));
            let built = build_with(&dir, &source, Some(&script), SynthOptions::default());
            let shown = format!("{:?}", diagnostics(&built, "G"));
            assert!(!shown.contains("VL0607") && !shown.contains("Internal"), "{shown}");
            assert!(!shown.contains(r#""r":5"#), "{shown}");
        }
        // The note on an input outside its domain shows that input as the record it is.
        let examples = if given.is_empty() {
            format!("{}\n", example("no"))
        } else {
            example("no")
        };
        let script = Scripted::replies([field.clone(), field.clone(), field.clone()]);
        let dir = project(&format!("p16c_reserved_outside_{name}"));
        let built = build_with(&dir, &text(&examples, given), Some(&script), SynthOptions::default());
        let shown = format!("{:?}", diagnostics(&built, "G"));
        let input = format!(r#"input: {{\"r\":{{\"{KEY}\":\"no\"}}}}"#);
        assert!(shown.contains(&input), "{shown}");
    }
}

#[test]
fn ac_blt_59_json_pieces_in_checks() {
    let text = r#"language: velme/0.6
goal Split(s: Text) -> List<Text>?:
    plan: "Split."
    check:
        - result == json_items(s)
        - json_field(s, "type") == nothing
    examples:
        - Split('[ {"type":"count","value":3}, {"type":"label","value":"ok"} ]') == ['{"type":"count","value":3}', '{"type":"label","value":"ok"}']
"#;
    let dir = project("json-check");
    let provider =
        outbound_replies([json!({"kind":"builtin","name":"json_items","args":[{"kind":"input","name":"s"}]})]);
    let built = build_with(&dir, text, Some(&provider), SynthOptions::default());
    assert_eq!(
        status(&built, "Split"),
        Status::Built(Source::Synthesized),
        "{:?}",
        built.report
    );
}

/// The retry's list of callable built-ins is the goal's own catalog (R-SYNTH-49, R-SYNTH-92).
#[test]
fn p16d1_a_retry_lists_the_06_json_readers() {
    let text = "language: velme/0.6\ngoal Split(s: Text) -> List<Text>?:\n    plan: \"Split.\"\n";
    let call = |name: &str| json!({"kind":"builtin","name":name,"args":[{"kind":"input","name":"s"}]});
    let dir = project("json-retry");
    let provider = outbound_replies([call("json_itemz"), call("json_items")]);
    let built = build_with(&dir, text, Some(&provider), SynthOptions::default());
    assert_eq!(
        status(&built, "Split"),
        Status::Built(Source::Synthesized),
        "{:?}",
        built.report
    );
    let retry = velme_ir::to_canonical_string(&provider.requests()[1]).expect("canonical request");
    let (_, listed) = retry
        .split_once("names only a built-in of the list: ")
        .expect("the hint");
    let listed = listed.split('"').next().expect("one line");
    assert!(
        listed.contains("json_items") && listed.contains("json_field"),
        "{listed}"
    );
}
