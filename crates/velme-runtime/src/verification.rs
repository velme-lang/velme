//! Native adapters for per-case verification.

use crate::clock::Watchdog;
use crate::sched::Options;
use std::sync::Arc;
use velme_diagnostics::Diagnostic;
pub(crate) use velme_runtime_core::verification::PreflightLoads;
use velme_runtime_core::{lock::Pins, store::ArtifactReader};
use velme_sema::hir::{GoalId, Program};
use velme_synth::VerificationEffects;
pub(crate) fn example_contradictions(
    program: &Arc<Program>,
    source: &str,
    file: &str,
    lock: Option<&Pins>,
    store: &dyn ArtifactReader,
    run: &Options,
    command: Option<&Arc<Watchdog>>,
) -> Vec<Diagnostic> {
    velme_runtime_core::verification::example_contradictions(
        &run.executor(),
        program,
        source,
        file,
        lock,
        store,
        &run.portable(),
        command,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn example_contradictions_by_goal(
    program: &Arc<Program>,
    source: &str,
    file: &str,
    lock: Option<&Pins>,
    store: &dyn ArtifactReader,
    run: &Options,
    command: Option<&Arc<Watchdog>>,
    loads: &mut PreflightLoads,
) -> Vec<(GoalId, Diagnostic)> {
    velme_runtime_core::verification::example_contradictions_by_goal(
        &run.executor(),
        program,
        source,
        file,
        lock,
        store,
        &run.portable(),
        command,
        loads,
    )
}

pub(crate) fn options(program: &Arc<Program>, original: &Options, source: &VerificationEffects) -> Options {
    let checked = velme_runtime_core::verification::options(program, &original.portable(), source);
    Options {
        jobs: checked.jobs,
        effects: checked.effects,
        effect_limits: checked.effect_limits,
        preview_send_limit: None,
        live_send: None,
        writes: None,
        ..original.clone()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use velme_builtins::{
        Value,
        effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck},
    };
    pub(crate) fn registry(program: &Program, bodies: &[(&str, Option<serde_json::Value>)]) -> crate::Registry {
        use velme_ir::Fingerprint;
        use velme_test_support::{fixture_manifest, goal_id, valid_ir, wired_goal};
        let goals = bodies
            .iter()
            .map(|(name, body)| {
                let id = goal_id(program, name);
                let mut shell = serde_json::to_value(wired_goal(program, id).expect("shell")).expect("json");
                if let Some(body) = body {
                    shell["body"] = body.clone();
                }
                let ir = valid_ir(program, &shell.to_string());
                (
                    id,
                    velme_runtime_core::locked::LockedGoal {
                        artifact: Fingerprint::of_bytes(name.as_bytes()),
                        manifest: serde_json::from_value(
                            serde_json::to_value(fixture_manifest(program, &ir)).expect("manifest json"),
                        )
                        .expect("manifest"),
                        ir,
                    },
                )
            })
            .collect();
        velme_runtime_core::Registry::of(goals).into()
    }

    #[test]
    fn ac_synth_81_p4o_r1_f7_e1_goldens_and_delayed_composite_scheduler() {
        use serde_json::json;
        use velme_builtins::Number;
        use velme_ir::{Fingerprint, encode_value};
        use velme_test_support::{goal_id, program};

        let source = "goal Mid(n: Number) -> Number:\n    effects random\n    plan: \"Draw a seed.\"\n\ngoal Parent(xs: List<Number>) -> List<Number>:\n    effects random\n    call:\n        result = for x in xs: Mid(x)\n";
        let program = Arc::new(program(source));
        let source_effects = VerificationEffects::Generated {
            contract_key: Fingerprint::of_bytes(b""),
            case: 0,
            results: Arc::default(),
        };
        // E1: V1's empty-bytes key and case 0, using each operation's own stream for args ["x"].
        let handler = options(&program, &Options::default(), &source_effects).effects;
        let fetch = handler.perform(&[], 0, "fetch", &[Value::text("x")]).expect("fetch");
        let files = handler
            .perform(&[], 0, "list_files", &[Value::text("x")])
            .expect("files");
        assert_eq!(
            encode_value(&fetch).expect("json"),
            r#"{"status":201,"headers":[{"name":"ohwajjq","value":"rmée"}],"body":"étysjg🙂 qbuxrb"}"#
        );
        assert_eq!(
            encode_value(&files).expect("json"),
            r#"["mgf rkibAqcog🙂wp","nnqobs🙂pfs","o0sdzegAqjski","tk"]"#
        );

        let registry = registry(
            &program,
            &[
                ("Mid", Some(json!({"kind":"effect","op":"fresh_seed","args":[]}))),
                ("Parent", None),
            ],
        );
        let inputs = vec![Value::list((1_i64..=3).map(|n| Value::from(Number::from(n))).collect())];
        let mut expected = None;
        let mut jitter = 0x91e1_0da5_u64;
        for _ in 0..100 {
            jitter ^= jitter << 13;
            jitter ^= jitter >> 7;
            jitter ^= jitter << 17;
            let run = options(
                &program,
                &Options {
                    jobs: 4,
                    test_delay_mid: 1 + jitter % 5,
                    ..Options::default()
                },
                &source_effects,
            );
            let (invocation, _) = crate::build::invoke_registry(
                &program,
                goal_id(&program, "Parent"),
                source,
                &registry,
                &run,
                inputs.clone(),
            )
            .expect("composite");
            let Value::List(values) = &invocation.result else {
                panic!("list")
            };
            assert_eq!(values.len(), 3);
            assert_ne!(values[0], values[1], "fresh_seed keeps each child's path");
            if let Some(expected) = &expected {
                assert_eq!(&invocation.result, expected);
            } else {
                expected = Some(invocation.result);
            }
        }
        build_and_test_never_use_real_effects();
    }

    fn build_and_test_never_use_real_effects() {
        use crate::{BuildInput, Lock, Mode, Registry, Status, Store, build, test_goal};
        use velme_synth::{Scripted, SynthOptions};
        use velme_test_support::{goal_id, program};
        #[derive(Debug)]
        struct NoIo;
        impl EffectHandler for NoIo {
            fn perform_with_stop(
                &self,
                _: &[InvocationStep],
                _: u64,
                _: &str,
                _: &[Value],
                _: &StopCheck<'_>,
            ) -> EffectOutcome {
                panic!("verification used a real handler")
            }
        }
        struct Temp(std::path::PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Temp(std::env::temp_dir().join(format!("velme-p4o-no-io-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).expect("directory");
        let source = "goal Draw() -> Number:\n    effects clock, random, read, fetch, write\n    plan: \"Draw.\"\n    examples:\n        - Draw() == 7 given:\n            now_ms() == 7\n";
        let p = program(source);
        let backend = Scripted::replies([json!({"body":{"kind":"effect","op":"now_ms","args":[]}}).to_string()]);
        let run = Options {
            effects: Arc::new(NoIo),
            ..Options::default()
        };
        let report = build(
            &BuildInput {
                program: &p,
                source,
                project: &dir.0,
                file: "draw.velme",
                mode: Mode::Build,
                backend: Some(&backend),
                options: SynthOptions {
                    reply_format: velme_synth::ReplyFormat::IrJson,
                    ..SynthOptions::default()
                },
                run: run.clone(),
            },
            &mut || {},
        );
        assert!(
            report.goals.iter().all(|g| matches!(g.status, Status::Built(_))),
            "{report:#?}"
        );
        let goal = goal_id(&p, "Draw");
        let lock = Lock::read(&dir.0).expect("read lock").expect("lock");
        let registry = Registry::load(&p, goal, "draw.velme", &lock, &Store::new(&dir.0)).expect("registry");
        test_goal(&p, goal, source, &registry, &run).expect("test with synthetic answers only");
        assert!(std::fs::read_dir(&dir.0).expect("project").all(|entry| {
            matches!(
                entry.expect("entry").file_name().to_str(),
                Some(".velme" | "velme.lock")
            )
        }));
    }
}

#[cfg(test)]
mod wasm_tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
    use super::*;
    use crate::{Backend, Wasm, test_goal};
    use serde_json::json;
    use velme_builtins::{Value, effect::EffectStub};
    use velme_ir::decode_value;
    use velme_test_support::{goal_id, program};

    #[test]
    fn ac_sbx_39_send_fixture_results_use_the_same_response_model_on_both_backends() {
        let source = "language: velme/0.5\n\ngoal Reply() -> HttpResponse:\n    effects send\n    plan: \"Request.\"\n";
        let p = Arc::new(program(source));
        let id = goal_id(&p, "Reply");
        let args = ["events", "POST", "{}", "{}"];
        let body = json!({"kind":"effect","op":"request","args":args.map(|text|
            json!({"kind":"literal","type":{"t":"Text"},"value":text}))});
        let registry = super::tests::registry(&p, &[("Reply", Some(body))]);
        let wasm = Arc::new(Wasm::new(None));
        for (status, body, header, valid) in [
            (204, "body", "ok", false),
            (304, "body", "ok", false),
            (200, "body", "bad\x01value", false),
            (200, "body", "bad\x7fvalue", false),
            (204, "", "good\tvalue", true),
            (304, "", "good\tvalue", true),
        ] {
            // Install the typed stub directly so the evaluator sees cases rejected earlier by sema.
            let response = decode_value(
                &json!({"status": status, "body": body,
                "headers":[{"name":"content-type","value":header}]}),
                &p.goals[id.0].output,
                &p,
            )
            .expect("typed fixture response");
            let fixture = VerificationEffects::Given(vec![EffectStub {
                op: "request".into(),
                args: args.map(Value::text).to_vec(),
                result: response,
            }]);
            for backend in [Backend::Interp, Backend::Wasm(wasm.clone())] {
                let original = Options {
                    backend,
                    ..Options::default()
                };
                let opts = super::options(&p, &original, &fixture);
                let outcome = crate::build::invoke_registry(&p, id, source, &registry, &opts, Vec::new());
                if valid {
                    assert!(outcome.is_ok(), "{:?}", outcome.err());
                } else {
                    let diagnostics = outcome.err().expect("invalid normalized fixture");
                    assert_eq!(diagnostics[0].code.as_str(), "VL0803");
                    assert!(
                        format!("{diagnostics:?}").contains("fixture result does not fit"),
                        "{diagnostics:?}"
                    );
                }
            }
        }
        assert!(wasm.cache_counts().1 > 0, "fixture call compiled to WASM");
    }

    #[test]
    fn ac_sbx_36_today_matches_live_given_and_generated_clock_reads() {
        // P6d3 R1: compare full Dates derived from the clock reading returned by the same run.
        let source = r#"language: velme/0.4

type ClockRead:
    first: Date
    ms: Number
    last: Date

goal Day(n: Number) -> ClockRead:
    effects clock
    plan: "Day."
    check:
        - result.first == result.last
        - result.first == add_days(date(1970, 1, 1), floor(result.ms / 86400000))
    examples:
        - Day(1) == ClockRead(first: "1969-12-31", ms: -1, last: "1969-12-31") given:
            now_ms() == -1
"#;
        let p = program(source);
        let id = goal_id(&p, "Day");
        let today = json!({"kind":"effect","op":"today","args":[]});
        let now = json!({"kind":"effect","op":"now_ms","args":[]});
        let local = |name: &str| json!({"kind":"local","name":name});
        let body = json!({"kind":"let","bind":[["first",today],["reading",now],["last",today]],
            "body":{"kind":"record","type":"ClockRead","fields":{
                "first":local("first"),"ms":local("reading"),"last":local("last")}}});
        let registry = super::tests::registry(&p, &[("Day", Some(body))]);
        let wasm = Arc::new(Wasm::new(None));
        let grants = Arc::new(crate::Grants::new(
            crate::EffectConfig {
                clock: true,
                ..Default::default()
            },
            ".".into(),
        ));
        let reading = 1_773_964_799_999_u64;
        let day_number = i64::try_from(reading / 86_400_000).expect("day number");
        let expected = Value::Date(velme_builtins::Date::from_day_number(day_number).expect("UTC date"));
        let mut results = Vec::new();
        for backend in [Backend::Interp, Backend::Wasm(wasm.clone())] {
            let options = Options {
                backend,
                ..Options::default()
            }
            .with_effects(grants.clone(), 7, reading);
            let (invocation, _) =
                crate::build::invoke_registry(&p, id, source, &registry, &options, vec![Value::Number(1_i64.into())])
                    .expect("live clock");
            assert_eq!(
                invocation.result,
                Value::record(
                    "ClockRead",
                    vec![
                        ("first".into(), expected.clone()),
                        ("ms".into(), Value::Number(reading.into())),
                        ("last".into(), expected.clone()),
                    ]
                ),
            );
            let tested = test_goal(&p, id, source, &registry, &options).expect("given and generated clock");
            assert_eq!(tested.examples, 1);
            assert!(tested.generated_inputs > 0);
            results.push(tested);
        }
        assert_eq!(results[0], results[1]);
        assert!(wasm.cache_counts().1 > 0, "today compiled to WASM");
    }

    #[test]
    fn ac_sbx_23_examples_generated_cases_and_missing_stubs_match_on_wasm() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};

        #[derive(Debug)]
        struct UnexpectedEffects(Arc<AtomicUsize>);
        impl EffectHandler for UnexpectedEffects {
            fn perform_with_stop(
                &self,
                _: &[InvocationStep],
                _: u64,
                _: &str,
                _: &[Value],
                _: &StopCheck<'_>,
            ) -> EffectOutcome {
                self.0.fetch_add(1, Ordering::SeqCst);
                EffectOutcome {
                    result: Ok(Value::Number(0_i64.into())),
                    retries: 0,
                    proxied: false,
                }
            }
        }

        let source = "goal Draw(n: Number) -> Number:\n    effects random\n    plan: \"Draw.\"\n    check:\n        - result >= 0\n    examples:\n        - Draw(1) == 7 given:\n            fresh_seed() == 7\n";
        let p = program(source);
        let id = goal_id(&p, "Draw");
        let registry = super::tests::registry(
            &p,
            &[("Draw", Some(json!({"kind":"effect","op":"fresh_seed","args":[]})))],
        );
        let wasm = Arc::new(Wasm::new(None));
        let performed = Arc::new(AtomicUsize::new(0));
        let mut results = Vec::new();
        for backend in [Backend::Interp, Backend::Wasm(wasm.clone())] {
            let options = Options {
                backend,
                effects: Arc::new(UnexpectedEffects(performed.clone())),
                ..Options::default()
            };
            let tested = test_goal(&p, id, source, &registry, &options).expect("synthetic verification");
            assert_eq!(tested.examples, 1);
            assert!(tested.generated_inputs > 0);
            results.push(tested);
            let missing = VerificationEffects::Given(Vec::new());
            let options = super::options(&Arc::new(p.clone()), &options, &missing);
            let failed =
                crate::build::invoke_registry(&p, id, source, &registry, &options, vec![Value::Number(1_i64.into())])
                    .err()
                    .expect("missing stub");
            assert_eq!(failed[0].code, velme_diagnostics::Code::EffectNotGiven);
            // P4p R1 finding 6: examples, generated draws and missing stubs never reach the supplied real handler.
            assert_eq!(performed.load(Ordering::SeqCst), 0);
        }
        assert_eq!(results[0], results[1]);
        assert!(wasm.cache_counts().1 > 0, "verification really compiled WASM");
    }
}
