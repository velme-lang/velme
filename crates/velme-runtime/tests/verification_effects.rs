//! Verification uses per-case synthetic answers, never real I/O (P4o, D-203).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use serde_json::{Value as Json, json};
use std::path::Path;
use std::sync::Arc;
use velme_builtins::Value;
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_diagnostics::Code;
use velme_runtime::{BuildInput, BuildReport, Lock, Mode, Options, Registry, Status, Store, build, test_goal};
use velme_synth::{Scripted, SynthBackend, SynthOptions};
use velme_test_support::{goal_id, program};

struct Directory(std::path::PathBuf);
impl Directory {
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn directory() -> std::io::Result<Directory> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "verification-effects-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path)?;
    Ok(Directory(path))
}

#[derive(Debug)]
struct PanicEffects;
impl EffectHandler for PanicEffects {
    fn perform_with_stop(
        &self,
        _: &[InvocationStep],
        _: u64,
        _: &str,
        _: &[Value],
        _: &StopCheck<'_>,
    ) -> EffectOutcome {
        panic!("real effect source used by verification")
    }
}
fn options() -> Options {
    Options {
        effects: Arc::new(PanicEffects),
        ..Options::default()
    }
}
fn build_at(dir: &Path, source: &str, backend: Option<&dyn SynthBackend>, run: Options) -> BuildReport {
    let p = program(source);
    build(
        &BuildInput {
            program: &p,
            source,
            project: dir,
            file: "given.velme",
            mode: Mode::Build,
            backend,
            options: SynthOptions {
                reply_format: velme_synth::ReplyFormat::IrJson,
                ..SynthOptions::default()
            },
            run,
        },
        &mut || {},
    )
}
fn passed(report: &BuildReport) {
    for goal in &report.goals {
        assert!(matches!(goal.status, Status::Built(_)), "{goal:#?}");
    }
}
fn test_at(
    dir: &Path,
    source: &str,
    name: &str,
    run: &Options,
) -> Result<velme_runtime::Tested, Vec<velme_diagnostics::Diagnostic>> {
    let p = program(source);
    let goal = goal_id(&p, name);
    let lock = Lock::read(dir).expect("lock read").expect("lock");
    let registry = Registry::load(&p, goal, "given.velme", &lock, &Store::new(dir)).expect("registry");
    test_goal(&p, goal, source, &registry, run)
}
fn effect(op: &str, args: Vec<Json>) -> Json {
    json!({"kind":"effect", "op":op, "args":args})
}
fn text(value: &str) -> Json {
    json!({"kind":"literal", "type":{"t":"Text"}, "value":value})
}
fn script(bodies: Vec<Json>) -> Scripted {
    Scripted::replies(bodies.into_iter().map(|body| json!({"body":body}).to_string()))
}

#[test]
fn ac_goal_35_missing_clock_and_unused_stub() {
    let source =
        "goal Stamp() -> Number:\n    effects clock\n    plan: \"Time.\"\n    examples:\n        - Stamp() == 7\n";
    let dir = directory().expect("directory");
    // Install a valid artifact directly, so `test` reports VL0505 itself.
    let p = program(source);
    velme_test_support::install(dir.path(), "given.velme", &p,
        &json!({"ir_version":"0.4", "builtins_version":"0.4", "goal":"Stamp", "effects":["clock"], "types":{}, "domains":{}, "inputs":[], "output":{"t":"Number"}, "body":effect("now_ms",vec![])}).to_string());
    let errors = test_at(dir.path(), source, "Stamp", &options()).expect_err("missing stub");
    assert_eq!(errors[0].code, Code::EffectNotGiven);
    insta::assert_snapshot!(
        "VL0505_human",
        velme_diagnostics::render::render_human(&errors, "given.velme", Some(source), false)
    );
    let lines = velme_diagnostics::render::LineIndex::new(source);
    let json: Vec<_> = errors
        .iter()
        .map(|d| velme_diagnostics::render::JsonDiagnostic::new(d, "given.velme", &lines))
        .collect();
    insta::assert_snapshot!("VL0505_json", serde_json::to_string_pretty(&json).expect("json"));
    assert!(errors[0].message.contains("`now_ms()`"));
    let source = source.replace("== 7\n", "== 7 given:\n            now_ms() == 99\n");
    let dir = directory().expect("directory");
    let provider = script(vec![json!({"kind":"literal","type":{"t":"Number"},"value":7})]);
    passed(&build_at(dir.path(), &source, Some(&provider), options()));
    test_at(dir.path(), &source, "Stamp", &options()).expect("unused answer is fine");
}

#[test]
fn verification_clock_panic_returns_vl0607() {
    #[derive(Debug)]
    struct PanicClock;

    impl velme_runtime::Clock for PanicClock {
        fn now(&self) -> std::time::Duration {
            panic!("verification clock panic");
        }
    }

    let source = "goal Draw() -> Number:\n    plan: \"Draw.\"\n    examples:\n        - Draw() == 7\n";
    let dir = directory().expect("directory");
    let provider = script(vec![json!({"kind":"literal","type":{"t":"Number"},"value":7})]);
    passed(&build_at(dir.path(), source, Some(&provider), options()));
    let run = Options {
        clock: Arc::new(PanicClock),
        ..options()
    };
    let errors = test_at(dir.path(), source, "Draw", &run).expect_err("verification clock panic must return VL0607");
    assert_eq!(
        errors.iter().map(|error| error.code).collect::<Vec<_>>(),
        [Code::InternalError]
    );
}

#[test]
fn ac_synth_80_parent_answers_children_and_missing_calls_retry_with_stubs() {
    let source = "goal Read() -> Text?:\n    effects fetch\n    plan: \"Fetch.\"\n\ngoal Parent() -> Text?:\n    effects fetch\n    call:\n        result = Read()\n    examples:\n        - Parent() == \"answer\" given:\n            fetch_text(\"https://a.example/x\") == \"answer\"\n            fetch_text(\"unused\") == nothing\n";
    let dir = directory().expect("directory");
    let provider = script(vec![effect("fetch_text", vec![text("https://a.example/x")])]);
    passed(&build_at(dir.path(), source, Some(&provider), options()));
    test_at(dir.path(), source, "Parent", &options()).expect("parent's answers reach children");
    for (operation, args, expected, capabilities, call) in [
        (
            "fetch_text",
            vec![text("https://a.example/x")],
            "nothing",
            "fetch",
            "fetch_text(\"https://a.example/x\")",
        ),
        ("now_ms", vec![], "7", "clock, fetch", "now_ms()"),
    ] {
        let source = format!(
            "goal Missing() -> {}:\n    effects {capabilities}\n    plan: \"Try.\"\n    examples:\n        - Missing() == {expected} given:\n            fetch_text(\"unused\") == nothing\n",
            if operation == "now_ms" { "Number" } else { "Text?" }
        );
        let dir = directory().expect("directory");
        let provider = script(vec![effect(operation, args.clone()), effect(operation, args)]);
        let report = build_at(dir.path(), &source, Some(&provider), options());
        assert_eq!(provider.calls(), 2, "{report:#?}");
        let failure = &report.goals[0];
        assert_eq!(failure.status, Status::Failed);
        let diagnostics = failure
            .diagnostics
            .iter()
            .map(|d| format!("{} {:?}", d.message, d.notes))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            diagnostics.contains("VL0505") && diagnostics.contains(call),
            "{diagnostics}"
        );
        let requests = provider.requests();
        let feedback = serde_json::to_string(&requests[1]).expect("request");
        assert!(
            feedback.contains("VL0505") || feedback.contains("doesn't say what"),
            "{feedback}"
        );
        assert!(feedback.contains("unused") && feedback.contains("given"));
    }
}

// AC-ART-23 and AC-SEC-15: builds, duplicate builds and tests use no grants or real handler; writes remain values.
#[test]
fn ac_art_23_all_capabilities_reverify_without_io_or_write_staging() {
    reverify_without_io_or_write_staging();
}

#[test]
fn ac_sec_15_build_and_test_need_no_grant_and_perform_no_effect() {
    reverify_without_io_or_write_staging();
}

fn reverify_without_io_or_write_staging() {
    let source = "goal Download() -> Text?:\n    effects fetch, read, clock, random\n    plan: \"Fetch.\"\n    examples:\n        - Download() == \"answer\" given:\n            fetch_text(\"https://a.example/x\") == \"answer\"\n\ngoal Save() -> OutputFile:\n    effects fetch, read, clock, random, write\n    call:\n        data = Download()\n    plan: \"An output value.\"\n";
    let dir = directory().expect("directory");
    let provider = script(vec![
        effect("fetch_text", vec![text("https://a.example/x")]),
        json!({"kind":"record","type":"OutputFile","fields":{"path":text("../outside.txt"),"text":text("no real effect secret")}}),
    ]);
    passed(&build_at(dir.path(), source, Some(&provider), options()));
    let before = std::fs::read(dir.path().join("velme.lock")).expect("lock");
    passed(&build_at(dir.path(), source, None, options()));
    assert_eq!(before, std::fs::read(dir.path().join("velme.lock")).expect("lock"));
    test_at(dir.path(), source, "Download", &options()).expect("test without real handler");
    test_at(dir.path(), source, "Save", &options()).expect("write floor is inert");
    assert!(!dir.path().join("outside.txt").exists());
    assert!(!dir.path().join("../outside.txt").exists());
    assert_eq!(provider.calls(), 2);
    assert!(
        provider
            .requests()
            .iter()
            .all(|r| !serde_json::to_string(r).expect("request").contains("REAL_IO_SENTINEL"))
    );
}

#[test]
fn ac_synth_86_one_example_can_read_300_times_and_project_limits_do_not_change_verdict() {
    let items: Vec<_> = (0..300)
        .map(|i| effect("read_text", vec![text(&format!("file{i}"))]))
        .collect();
    let expected = vec!["nothing"; 300].join(", ");
    let stubs = (0..300)
        .map(|i| format!("            read_text(\"file{i}\") == nothing\n"))
        .collect::<String>();
    let source = format!(
        "goal Reads() -> List<Text?>:\n    effects read\n    plan: \"Read all.\"\n    examples:\n        - Reads() == [{expected}] given:\n{stubs}"
    );
    let dir = directory().expect("directory");
    let provider = script(vec![
        json!({"kind":"list", "of":{"t":"Optional","of":{"t":"Text"}},"items":items}),
    ]);
    let key = velme_ir::contract_key(&program(&source), goal_id(&program(&source), "Reads")).expect("key");
    passed(&build_at(dir.path(), &source, Some(&provider), options()));
    std::fs::write(dir.path().join("velme.toml"), "[effects.limits]\nread_max_ops = 1\n").expect("project limits");
    let config =
        velme_runtime::ProjectConfig::parse("[effects.limits]\nread_max_ops = 1\n", "velme.toml").expect("config");
    let mut limited = options();
    limited.effect_limits = velme_runtime::EffectLimits::of(&config.effects);
    passed(&build_at(dir.path(), &source, None, limited.clone()));
    test_at(dir.path(), &source, "Reads", &limited).expect("each case has ceiling counters");
    assert_eq!(
        key,
        velme_ir::contract_key(&program(&source), goal_id(&program(&source), "Reads")).expect("key")
    );
}

#[test]
fn generated_counterexamples_and_retry_feedback_show_draws_and_help() {
    let source = "goal Time() -> Number:\n    effects clock\n    plan: \"Time.\"\n    check:\n        - result < 0\n";
    let dir = directory().expect("directory");
    let provider = script(vec![effect("now_ms", vec![]), effect("now_ms", vec![])]);
    let report = build_at(dir.path(), source, Some(&provider), options());
    assert_eq!(report.goals[0].status, Status::Failed);
    let message = &report.goals[0].diagnostics[0].message;
    assert!(
        message.contains("generated:\nnow_ms() ==") && message.contains("`given:`") && message.contains("`if`"),
        "{message}"
    );
    let requests = provider.requests();
    let retry = serde_json::to_string(&requests[1]).expect("feedback");
    assert!(
        retry.contains("generated:")
            && retry.contains("now_ms() ==")
            && retry.contains("`given:`")
            && retry.contains("`if`")
    );
}

#[test]
fn missing_given_obeys_stop_on_repeat_false_and_fetch_help_is_typed() {
    let source = "goal Get() -> HttpResponse:\n    effects fetch\n    plan: \"Fetch.\"\n    examples:\n        - Get() == HttpResponse(status: 200, headers: [], body: \"\")\n";
    let dir = directory().expect("directory");
    let p = program(source);
    let provider = script(vec![effect("fetch", vec![text("https://a.example/x")]); 3]);
    let report = build(
        &BuildInput {
            program: &p,
            source,
            project: dir.path(),
            file: "given.velme",
            mode: Mode::Build,
            backend: Some(&provider),
            options: SynthOptions {
                max_retries: 2,
                stop_on_repeat: false,
                reply_format: velme_synth::ReplyFormat::IrJson,
                ..SynthOptions::default()
            },
            run: options(),
        },
        &mut || {},
    );
    assert_eq!(provider.calls(), 3, "{report:#?}");
    let retry = serde_json::to_string(&provider.requests()[1]).expect("request");
    assert!(
        retry.contains("HttpResponse(status: 200, headers: [], body:"),
        "{retry}"
    );
}

#[test]
fn effectful_test_runs_stubs_on_each_backend() {
    use velme_runtime::{Backend, Wasm};
    let source = "goal Stamp() -> Number:\n    effects clock\n    plan: \"Clock.\"\n    examples:\n        - Stamp() == 7 given:\n            now_ms() == 7\n";
    let dir = directory().expect("directory");
    let provider = script(vec![effect("now_ms", vec![])]);
    passed(&build_at(dir.path(), source, Some(&provider), options()));
    let wasm = Arc::new(Wasm::new(None));
    for backend in [Backend::Interp, Backend::Wasm(Arc::clone(&wasm)), Backend::Auto(wasm)] {
        let mut run = options();
        run.backend = backend;
        let tested = test_at(dir.path(), source, "Stamp", &run).expect("stub runs on the selected backend");
        assert_eq!(tested.examples, 1);
        assert_eq!(tested.generated_inputs, 0);
    }
}

#[test]
fn ac_goal_39_clock_stubs_answer_today_in_one_direction() {
    for (op, ty, expected, given, works) in [
        ("today", "Date", "\"2026-03-20\"", "today() == \"2026-03-20\"", true),
        ("today", "Date", "\"2026-03-20\"", "now_ms() == 1773964800000", true),
        // Finding 5: a pre-epoch fractional clock reading belongs to the previous UTC day.
        ("today", "Date", "\"1969-12-31\"", "now_ms() == -0.1", true),
        ("now_ms", "Number", "1773964800000", "today() == \"2026-03-20\"", false),
    ] {
        let source = format!(
            "language: velme/0.4\ngoal Stamp() -> {ty}:\n    effects clock\n    plan: \"Time.\"\n    examples:\n        - Stamp() == {expected} given:\n            {given}\n"
        );
        let dir = directory().expect("directory");
        let ir = json!({
            "ir_version":"0.4", "builtins_version":"0.4", "goal":"Stamp", "effects":["clock"],
            "types":{}, "domains":{}, "inputs":[], "output":{"t":ty}, "body":effect(op,vec![])
        });
        velme_test_support::install(dir.path(), "given.velme", &program(&source), &ir.to_string());
        let result = test_at(dir.path(), &source, "Stamp", &options());
        if works {
            result.expect("stub answers today");
        } else {
            let diags = result.expect_err("the date cannot answer now_ms");
            assert_eq!(diags[0].code, Code::EffectNotGiven);
            assert!(diags[0].message.contains("now_ms()"));
        }
    }
}
