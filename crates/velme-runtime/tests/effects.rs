//! Effect handler and interpreter metering tests.
use velme_builtins::Value;
use velme_builtins::effect::InvocationStep;
use velme_interp::{Budget, Error, Limits, run_measured_with_effects};
use velme_runtime::StubEffectHandler;

#[test]
fn p4l_review_1_arch_f2_default_handler_denies_every_operation() {
    let options = velme_runtime::Options::default();
    for operation in ["now_ms", "fresh_seed", "read_text", "write_text", "fetch"] {
        let error = options
            .effects
            .perform(&[], 0, operation, &[])
            .expect_err("default must deny");
        assert!(matches!(error.error, Error::EffectUnavailable { .. }));
    }
}

#[test]
fn ac_ir_24_effect_is_seen_before_result_fuel_and_memory_are_charged() {
    let program = velme_test_support::program(
        "language: velme/0.3\n\ngoal Read() -> Text?:\n    effects read\n    plan: \"Read a file.\"\n",
    );
    let ir = velme_test_support::valid_ir(
        &program,
        r#"{
        "ir_version":"0.4", "builtins_version":"0.4", "goal":"Read", "effects":["read"],
        "types":{}, "domains":{}, "inputs":[], "output":{"t":"Optional","of":{"t":"Text"}},
        "body":{"kind":"effect","op":"read_text","args":[{"kind":"literal","type":{"t":"Text"},"value":"data"}]}
    }"#,
    );
    let value = Value::text(&"x".repeat(65));
    let handler = StubEffectHandler::new(Ok(value.clone()));
    let path = [InvocationStep::Binding("child".into()), InvocationStep::Index(2)];
    let budget = |fuel, memory| Budget::new(Limits { fuel, memory });

    // The effect node and its literal use one unit each; the returned 65 bytes need two more.
    let (result, spent) = run_measured_with_effects(&ir, vec![], vec![], budget(2, 1000), Some(&handler), &path);
    assert!(matches!(result.unwrap_err().error, Error::OutOfFuel { .. }));
    assert_eq!(spent.memory, 0);
    let calls = handler.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, path);
    assert_eq!(calls[0].ordinal, 0);
    assert_eq!(calls[0].operation, "read_text");
    assert_eq!(calls[0].args, [Value::text("data")]);

    let (result, spent) = run_measured_with_effects(&ir, vec![], vec![], budget(4, 1000), Some(&handler), &path);
    assert_eq!(result.unwrap(), value);
    assert_eq!(spent.fuel, 4);
    assert!(spent.memory > 0);
    let (result, _) = run_measured_with_effects(&ir, vec![], vec![], budget(4, 1), Some(&handler), &path);
    assert!(matches!(result.unwrap_err().error, Error::OutOfMemory { .. }));
    assert_eq!(handler.calls().len(), 3);
}

#[test]
fn ac_ir_24_fetch_header_items_add_fuel_after_the_call() {
    let program = velme_test_support::program(
        "language: velme/0.3\n\ngoal Fetch() -> HttpResponse:\n    effects fetch\n    plan: \"Fetch.\"\n",
    );
    let ir = velme_test_support::valid_ir(
        &program,
        r#"{
        "ir_version":"0.4", "builtins_version":"0.4", "goal":"Fetch", "effects":["fetch"],
        "types":{
            "HttpHeader":{"fields":[["name",{"t":"Text"}],["value",{"t":"Text"}]]},
            "HttpResponse":{"fields":[["status",{"t":"Number"}],["headers",{"t":"List","of":{"t":"Record","name":"HttpHeader"}}],["body",{"t":"Text"}]]}
        }, "domains":{}, "inputs":[], "output":{"t":"Record","name":"HttpResponse"},
        "body":{"kind":"effect","op":"fetch","args":[{"kind":"literal","type":{"t":"Text"},"value":"https://example.com"}]}
    }"#,
    );
    let header = Value::record(
        "HttpHeader",
        vec![("name".into(), Value::text("a")), ("value".into(), Value::text("b"))],
    );
    let response = Value::record(
        "HttpResponse",
        vec![
            ("status".into(), Value::Number(200_i64.into())),
            ("headers".into(), Value::list(vec![header.clone(), header])),
            ("body".into(), Value::text("body")),
        ],
    );
    let handler = StubEffectHandler::new(Ok(response.clone()));
    let budget = |fuel| Budget::new(Limits { fuel, memory: 10000 });
    let (result, _) = run_measured_with_effects(&ir, vec![], vec![], budget(4), Some(&handler), &[]);
    assert!(matches!(result.unwrap_err().error, Error::OutOfFuel { .. }));
    assert_eq!(handler.calls().len(), 1);
    let (result, spent) = run_measured_with_effects(&ir, vec![], vec![], budget(5), Some(&handler), &[]);
    assert_eq!(result.unwrap(), response);
    assert_eq!(spent.fuel, 5);
}

#[test]
fn ac_ir_24_scheduler_passes_handler_and_per_invocation_ordinals() {
    use std::sync::Arc;
    use velme_runtime::{Lock, Options, Registry, Store, run_goal};
    let source = "language: velme/0.3\n\ngoal Now() -> Number:\n    effects clock\n    plan: \"Read the clock.\"\n";
    let program = velme_test_support::program(source);
    let project = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("effect_handler_scheduler");
    let _ = std::fs::remove_dir_all(&project);
    std::fs::create_dir_all(&project).unwrap();
    let ir = r#"{
        "ir_version":"0.4", "builtins_version":"0.4", "goal":"Now", "effects":["clock"],
        "types":{}, "domains":{}, "inputs":[], "output":{"t":"Number"},
        "body":{"kind":"binary", "op":"add", "left":{"kind":"effect","op":"now_ms","args":[]},
                "right":{"kind":"effect","op":"now_ms","args":[]}}
    }"#;
    velme_test_support::install(&project, "test.velme", &program, ir);
    let goal = velme_test_support::goal_id(&program, "Now");
    let lock = Lock::require(&project).unwrap();
    let registry = Registry::load(&program, goal, "test.velme", &lock, &Store::new(&project)).unwrap();
    let handler = Arc::new(StubEffectHandler::new(Ok(Value::Number(4_i64.into()))));
    let options = Options {
        effects: handler.clone(),
        ..Options::default()
    };
    let run = run_goal(&program, goal, source, &registry, vec![], options);
    assert_eq!(run.result().unwrap(), Value::Number(8_i64.into()));
    let calls = handler.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!((calls[0].ordinal, calls[1].ordinal), (0, 1));
    assert!(calls.iter().all(|call| call.path.is_empty()));
}

#[test]
fn p4l_arch_f3_scheduler_passes_owned_binding_and_iteration_path_to_handler() {
    use std::sync::Arc;
    use velme_runtime::{Lock, Options, Registry, Store, run_goal};
    use velme_test_support::ir_json::{local, number, numbers};
    let source = "language: velme/0.3\n\ngoal Work(n: Number) -> Number:\n    effects clock\n    plan: \"Read clock.\"\n\ngoal Main(xs: List<Number>) -> List<Number>:\n    effects clock\n    call:\n        ys = for x in xs: Work(x)\n    plan: \"Return ys.\"\n";
    let program = velme_test_support::program(source);
    let project = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("effect_handler_paths");
    let _ = std::fs::remove_dir_all(&project);
    std::fs::create_dir_all(&project).unwrap();
    for (goal, inputs, output, body) in [
        (
            "Work",
            serde_json::json!([["n", number()]]),
            number(),
            serde_json::json!({"kind":"effect","op":"now_ms","args":[]}),
        ),
        ("Main", serde_json::json!([["xs", numbers()]]), numbers(), local("ys")),
    ] {
        let id = velme_test_support::goal_id(&program, goal);
        let calls = velme_check::calls(&program, id).expect("calls");
        let ir = serde_json::json!({"ir_version":"0.4", "builtins_version":"0.4", "goal":goal, "effects":["clock"],
            "types":{}, "domains":{}, "inputs":inputs, "output":output, "calls":calls, "body":body});
        velme_test_support::install(&project, "test.velme", &program, &ir.to_string());
    }
    let id = velme_test_support::goal_id(&program, "Main");
    let lock = Lock::require(&project).unwrap();
    let registry = Registry::load(&program, id, "test.velme", &lock, &Store::new(&project)).unwrap();
    let handler = Arc::new(StubEffectHandler::new(Ok(Value::Number(4_i64.into()))));
    let options = Options {
        effects: handler.clone(),
        ..Options::default()
    };
    let run = run_goal(
        &program,
        id,
        source,
        &registry,
        vec![Value::list(vec![
            Value::Number(1_i64.into()),
            Value::Number(2_i64.into()),
        ])],
        options,
    );
    assert!(run.result().is_ok());
    let calls = handler.calls();
    for index in 0..2 {
        assert!(calls.iter().any(|call| call.path
            == [InvocationStep::Binding("ys".into()), InvocationStep::Index(index)]
            && call.ordinal == 0));
    }
    assert_eq!(calls.len(), 2);
}

#[test]
fn clock_and_random_check_the_grant_on_every_handler_call() {
    use std::sync::Arc;
    use velme_builtins::effect::EffectHandler;
    use velme_runtime::{EffectConfig, Grants, RealEffectHandler};
    for granted in [false, true] {
        let config = EffectConfig {
            clock: granted,
            random: granted,
            ..EffectConfig::default()
        };
        let handler = RealEffectHandler::new(Arc::new(Grants::new(config, std::path::PathBuf::from("."))), 7, 11);
        for ordinal in 0..2 {
            for op in ["now_ms", "fresh_seed"] {
                let result = handler.perform(&[], ordinal, op, &[]);
                if granted {
                    assert!(matches!(result, Ok(Value::Number(_))));
                } else {
                    // P4p architect finding 4: scalar grant refusals use the closed VL0803 reason and help.
                    let diagnostic = result
                        .expect_err("no grant")
                        .diagnostic("G", velme_diagnostics::Span::default());
                    let capability = if op == "now_ms" { "clock" } else { "random" };
                    assert_eq!(diagnostic.code.as_str(), "VL0803");
                    assert_eq!(
                        diagnostic.help.as_deref(),
                        Some(format!("Set `{capability} = true` under `[effects]`").as_str())
                    );
                    assert_eq!(
                        diagnostic.message,
                        format!(
                            "`G` tried to use `{capability}`, which this project doesn't allow: `{capability}` isn't granted in `velme.toml`."
                        )
                    );
                }
            }
        }
    }
}
