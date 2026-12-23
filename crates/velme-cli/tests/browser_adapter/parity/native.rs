//! Native Tokio references for the injected RFC 0008 §5 cases (AC-RUN-67).

use super::*;
use serde::Serialize;
use std::sync::Mutex;
use velme_builtins::Value as RuntimeValue;
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_builtins::send::{self, Method};
use velme_diagnostics::render::{JsonDiagnostic, LineIndex};
use velme_runtime::{GoalRun, Grants, Options, ProjectConfig, Registry, decode_inputs, run_goal};
use velme_runtime_core::report::{CallJson, Envelope, JSON_FORMAT, JsonResult};
use velme_runtime_core::send::{Route, SendConfig, Substitution, operands};

pub(super) fn reports(dir: &Path, case: &Case<'_>) -> [String; 2] {
    let text = |key: &str| case.header[key].as_str().expect("case field");
    let (path, goal) = (text("path"), text("goal"));
    let source = std::str::from_utf8(&case.files.source).expect("source");
    let program = program(source);
    let id = goal_id(&program, goal);
    let lock = Lock::parse(std::str::from_utf8(&case.files.lock).expect("lock text")).expect("lock");
    let registry = Registry::load(&program, id, path, &lock, &Store::new(dir)).expect("locked artifacts");
    let inputs = decode_inputs(&program, id, Some(&case.input), &[]).expect("inputs");
    let config = ProjectConfig::parse(
        std::str::from_utf8(case.files.config.as_deref().expect("config")).expect("TOML"),
        "velme.toml",
    )
    .expect("project config");
    let trace = case.header["trace"] == true;
    [Options::default(), Options::default().with_jobs(1)].map(|mut options| {
        let root = tempfile::tempdir_in(dir).expect("native file root");
        for (path, contents) in &case.store {
            let file = root.path().join(path);
            fs::create_dir_all(file.parent().expect("file parent")).expect("data directory");
            fs::write(file, contents).expect("seed native file");
        }
        let log = velme_runtime_core::trust::Observations::default();
        let grants = Grants::new(config.effects.clone(), root.path().to_owned()).with_evidence(Some(log.clone()));
        options.evidence = Some(log.clone());
        options = options.with_effects(Arc::new(grants), MAX_SEED, case.utc);
        options.clock = Arc::new(Fixed);
        options.wall_clock = Arc::new(Fixed);
        options.keep_events = trace;
        let probe = &case.header["probe"];
        if goal == "Caps" {
            options.test_limits = (
                probe["fuel"].as_u64().expect("fuel"),
                probe["retained"].as_u64().expect("retained bytes"),
            );
        }
        let preview = (case.header["preview"] == true).then(|| {
            let host = Arc::new(PreviewHost {
                config: config.send.clone(),
                requests: Mutex::default(),
            });
            options.effects = host.clone();
            options.preview_send_limit = Some(
                config
                    .effects
                    .limits
                    .get("send_max_ops")
                    .copied()
                    .unwrap_or(send::MAX_OPS),
            );
            options.commit_writes = false;
            host
        });
        let mut trust = options.locked_trust(
            &program.goals[id.0],
            &registry.get(id).expect("root").manifest.compiler_version,
        );
        let run = run_goal(&program, id, source, &registry, inputs.clone(), options);
        if velme_runtime_core::run_record::transitive_effects(&program, id)
            .iter()
            .all(|effect| *effect == "read")
        {
            log.finish(&mut trust);
        } else {
            trust.effects = None;
            trust.grants = None;
        }
        if goal == "Rollback" {
            assert!(run.had_staged_files, "the first call must stage a write");
            for (path, contents) in &case.store {
                assert_eq!(
                    &fs::read_to_string(root.path().join(path)).expect("after rollback"),
                    contents
                );
            }
        }
        if goal == "Caps" {
            assert!(matches!(
                run.stopped_by.as_ref().map(|stop| stop.0.as_str()),
                Some("max_run_output_bytes" | "max_run_fuel")
            ));
        }
        failed_report(
            path,
            source,
            goal,
            &run,
            trace,
            preview.as_deref(),
            preview.is_none().then_some(&trust),
        )
    })
}

fn failed_report(
    path: &str,
    source: &str,
    goal: &str,
    run: &GoalRun,
    trace: bool,
    preview: Option<&PreviewHost>,
    trust: Option<&velme_runtime_core::trust::Trust>,
) -> String {
    let lines = LineIndex::new(source);
    let failure = run.outcome.as_ref().expect_err("expected failed run");
    assert!(run.saved.is_empty());
    let result: JsonResult<'_, (), (), (), Preview> = JsonResult {
        trust,
        goal: goal.to_owned(),
        status: "failed",
        diagnostics: failure
            .diagnostics()
            .iter()
            .map(|d| JsonDiagnostic::new(d, path, &lines))
            .collect(),
        calls: run
            .calls
            .iter()
            .map(|call| CallJson::of(call, &str::to_owned))
            .collect(),
        trace: trace.then(|| run.trace(path)),
        outbound_preview: preview.map(|host| host.report(run)),
        result: None,
        artifact: None,
        mutation: None,
        branch_coverage: None,
        shortcuts: None,
        weak_checks: None,
        saved: vec![],
        outbound: None,
        historical_send: None,
        local_publication: None,
    };
    Envelope {
        format: JSON_FORMAT,
        status: "failed",
        results: vec![result],
        diagnostics: vec![],
        notices: vec![],
        summary: None,
    }
    .encode(usize::MAX)
    .expect("native report")
}

// Ordered only exercises public notify and request. Capture the native scheduler's
// actual prefix and prepare each route without a transport or the browser adapter.
#[derive(Debug)]
struct PreviewHost {
    config: SendConfig,
    requests: Mutex<Vec<Prepared>>,
}

#[derive(Debug, Serialize)]
struct Prepared {
    encounter_index: usize,
    invocation: Vec<Value>,
    ordinal: u64,
    mode: &'static str,
    label: String,
    method: Method,
    origin: String,
    template: String,
    substitutions: BTreeMap<String, Substitution>,
    public_path: String,
    private_route_verified: bool,
    media_type: &'static str,
    body_bytes: usize,
    body: String,
}

#[derive(Serialize)]
struct Preview {
    requests: Vec<Prepared>,
    data_access: [(); 0],
    local_files_staged: bool,
    prepared_count: usize,
    incomplete: bool,
    truncated: bool,
    would_write: [(); 0],
}

impl PreviewHost {
    fn report(&self, run: &GoalRun) -> Preview {
        let requests = std::mem::take(&mut *self.requests.lock().expect("request log"));
        assert!(run.staged_files().expect("no conflict").is_empty());
        Preview {
            prepared_count: requests.len(),
            requests,
            data_access: [],
            local_files_staged: run.had_staged_files,
            incomplete: run.outcome.is_err(),
            truncated: false,
            would_write: [],
        }
    }
}

impl EffectHandler for PreviewHost {
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        op: &str,
        args: &[RuntimeValue],
        stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        assert!(!stopped());
        let (label, method, route, body) = operands(op, args).expect("send operands");
        let body = body.expect("send body");
        let destination = &self.config.destinations[label];
        let Route::Public(public_path) = self.config.prepare_route(label, method, route).expect("route") else {
            panic!("expected a public destination");
        };
        let (mode, media_type, result) = match op {
            send::NOTIFY => ("staged", "text/plain; charset=utf-8", Ok(RuntimeValue::Boolean(true))),
            send::REQUEST => (
                "immediate",
                "application/json",
                Err(velme_builtins::execution::Error::PreviewImmediate.into()),
            ),
            _ => panic!("unexpected operation {op}"),
        };
        let mut requests = self.requests.lock().expect("request log");
        let encounter_index = requests.len();
        requests.push(Prepared {
            encounter_index,
            invocation: path
                .iter()
                .map(|step| match step {
                    InvocationStep::Binding(name) => json!(name),
                    InvocationStep::Index(index) => json!(index),
                })
                .collect(),
            ordinal,
            mode,
            label: label.to_owned(),
            method,
            origin: destination.origin().to_owned(),
            template: destination.path().to_owned(),
            substitutions: destination.substitutions(route).expect("substitutions"),
            public_path,
            private_route_verified: false,
            media_type,
            body_bytes: body.len(),
            body: body.to_owned(),
        });
        EffectOutcome {
            result,
            retries: 0,
            proxied: false,
        }
    }
}
