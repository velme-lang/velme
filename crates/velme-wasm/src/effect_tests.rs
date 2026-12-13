//! Effect ABI boundaries and offline differential cases (D-204).
use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_builtins::execution::{Error, Failure, Interrupt, Limits};
use velme_builtins::{BUILTINS_VERSION, EFFECT_OPERATIONS, Value};
use velme_ir::{IR_VERSION, ValidIr};
use velme_test_support::differential::{
    EventPolicy as Policy, RecordingEffects, collecting, compare, differential, effect_backend, interpreted_effects,
    interpreted_within, real_effect_handler, rendered,
};
use velme_test_support::{goal_id, program, valid_ir};
use wasm_encoder::Instruction as I;

use crate::abi::{FRAME_MARSHAL, Import, RESULT};
use crate::code::{Assembly, Func, V, mem};
use crate::runtime::{self, Rt};
use crate::{LoadError, Module, Sandbox, emit};

fn leaf(op: &str, arg: &str) -> (velme_test_support::Program, ValidIr) {
    let operation = EFFECT_OPERATIONS.iter().find(|o| o.name == op).expect("catalog");
    let output = match op {
        "today" => ("Date", json!({"t":"Date"})),
        "now_ms" | "fresh_seed" => ("Number", json!({"t":"Number"})),
        "list_files" => ("List<Text>", json!({"t":"List","of":{"t":"Text"}})),
        "fetch" => ("HttpResponse", json!({"t":"Record","name":"HttpResponse"})),
        _ => ("Text?", json!({"t":"Optional","of":{"t":"Text"}})),
    };
    let language = if op == "today" { "language: velme/0.4\n\n" } else { "" };
    let p = program(&format!(
        "{language}goal G() -> {}:\n    effects {}\n    plan: \"Effect.\"\n",
        output.0, operation.capability
    ));
    let id = goal_id(&p, "G");
    let (types, domains) = velme_ir::goal_tables(&p, id).expect("tables");
    let args: Vec<Json> = if operation.signature.params.is_empty() {
        Vec::new()
    } else {
        vec![json!({"kind":"literal","type":{"t":"Text"},"value":arg})]
    };
    let document = json!({"effects":[operation.capability],"ir_version":IR_VERSION,"builtins_version":BUILTINS_VERSION,"goal":"G","types":types,"domains":domains,"inputs":[],"output":output.1,"body":{"kind":"effect","op":op,"args":args}});
    let ir = valid_ir(&p, &document.to_string());
    (p, ir)
}

fn hostile(body: impl FnOnce(&mut Func)) -> Vec<u8> {
    let mut assembly = Assembly::default();
    runtime::define(&mut assembly);
    let mut f = Func::new(&[V::I32], &[V::I32]);
    body(&mut f);
    let run = assembly.push(f);
    assembly.finish(&[], Rt::Alloc.index(), run).expect("module")
}

fn stage(f: &mut Func) {
    f.ops([
        I::I32Const(FRAME_MARSHAL as i32),
        I::I32Const(RESULT as i32 + 64),
        I::I32Store(mem(0, 2)),
        I::I32Const(FRAME_MARSHAL as i32 + 4),
        I::I32Const(0),
        I::I32Store(mem(0, 2)),
        I::I32Const(FRAME_MARSHAL as i32),
    ]);
    f.call(Import::EffectReadText.index());
}

fn run(bytes: &[u8], like: &Module, handler: Arc<RecordingEffects>) -> crate::Run {
    Sandbox::new(None)
        .expect("sandbox")
        .load_bytes(bytes, like)
        .expect("load")
        .run_with_effects(
            &[],
            Limits::SYSTEM,
            &Interrupt::new(|| false),
            (Some(handler), Vec::new()),
        )
}

#[test]
fn backends_use_only_the_supplied_handler() {
    let wasm = effect_backend();
    for op in [
        "now_ms",
        "today",
        "fresh_seed",
        "read_text",
        "list_files",
        "fetch_text",
        "fetch",
    ] {
        let (p, ir) = leaf(op, "case:0");
        let _ = differential(&wasm, &p, goal_id(&p, "G"), &ir, &[]).expect(op);
    }
}

#[test]
fn effect_results_failures_charges_paths_and_ordinals_match() {
    let wasm = effect_backend();
    for op in ["read_text", "list_files", "fetch_text", "fetch"] {
        for selector in 0..=7 {
            let (p, ir) = leaf(op, &format!("case:{selector}"));
            let _ = differential(&wasm, &p, goal_id(&p, "G"), &ir, &[]).expect(op);
            let _ = compare(
                &wasm,
                &p,
                goal_id(&p, "G"),
                &ir,
                &[],
                Limits {
                    fuel: 0,
                    ..Limits::SYSTEM
                },
            )
            .expect("entry failure");
        }
    }
}

#[test]
fn effect_take_requires_one_staged_result_and_exact_heap_destination() {
    let (_, ir) = leaf("read_text", "");
    let like = emit(&ir).expect("emit");
    // P4p architect finding 2: an aligned live value at heap_start is not the just-allocated result.
    for kind in 0..9 {
        let bytes = hostile(|f| {
            let size = f.local(V::I32);
            let dst = f.local(V::I32);
            let live = f.local(V::I32);
            if kind == 8 {
                f.op(I::I64Const(16));
                f.call(Rt::Bump.index());
                f.ops([I::LocalTee(live), I::I64Const(42), I::I64Store(mem(0, 3))]);
            }
            if kind != 0 {
                stage(f);
                f.op(I::LocalSet(size));
            }
            match kind {
                1 => {
                    stage(f);
                    f.op(I::Drop);
                }
                2 => {} // A normal return with a result staged is corrupt.
                _ => {
                    f.ops([I::LocalGet(size), I::I64ExtendI32U]);
                    f.call(Rt::Bump.index());
                    f.op(I::LocalSet(dst));
                    match kind {
                        3 => f.ops([I::LocalGet(dst), I::I32Const(1), I::I32Add]),
                        4 => f.op(I::I32Const(0)),
                        5 => f.op(I::I32Const(i32::MAX - 7)),
                        8 => f.op(I::LocalGet(live)),
                        _ => f.op(I::LocalGet(dst)),
                    }
                    f.op(I::LocalGet(size));
                    if kind == 6 {
                        f.ops([I::I32Const(8), I::I32Add]);
                    }
                    f.call(Import::EffectTake.index());
                    f.op(I::Drop);
                    if kind == 7 {
                        f.ops([I::LocalGet(dst), I::LocalGet(size)]);
                        f.call(Import::EffectTake.index());
                        f.op(I::Drop);
                    }
                }
            }
            f.op(I::I32Const(RESULT as i32));
        });
        let handler = Arc::new(RecordingEffects::default());
        let outcome = run(&bytes, &like, handler.clone());
        assert_eq!(
            outcome.result,
            Err(velme_builtins::Error::Internal.into()),
            "kind {kind}"
        );
        assert_eq!(handler.log().len(), usize::from(kind != 0), "kind {kind}");
        assert_eq!(outcome.backstop, None);
    }
}

#[test]
fn malformed_argument_slots_never_call_the_handler() {
    let (_, ir) = leaf("read_text", "");
    let like = emit(&ir).expect("emit");
    for kind in 0..5 {
        let bytes = hostile(|f| {
            let slot = FRAME_MARSHAL as i32;
            f.ops([
                I::I32Const(slot),
                I::I32Const(if kind == 2 { -1 } else { RESULT as i32 + 64 }),
                I::I32Store(mem(0, 2)),
                I::I32Const(slot + 4),
                I::I32Const(if kind == 3 { -1 } else { 1 }),
                I::I32Store(mem(0, 2)),
            ]);
            f.ops([
                I::I32Const(RESULT as i32 + 64),
                I::I32Const(255),
                I::I32Store8(mem(0, 0)),
            ]);
            f.op(I::I32Const(match kind {
                0 => -1,
                1 => slot + 1,
                _ => slot,
            }));
            f.call(Import::EffectReadText.index());
            f.op(I::Drop);
            f.op(I::I32Const(RESULT as i32));
        });
        let handler = Arc::new(RecordingEffects::default());
        assert_eq!(
            run(&bytes, &like, handler.clone()).result,
            Err(velme_builtins::Error::Internal.into())
        );
        assert!(handler.log().is_empty());
    }
}

#[test]
fn p4p_arch_finding_1_cache_hits_do_not_validate_again() {
    let sandbox = Sandbox::new(None).expect("sandbox");
    let (_, ir) = leaf("read_text", "case:0");
    let module = emit(&ir).expect("emit");
    sandbox.load(&module).expect("first load");
    assert_eq!(sandbox.validation_count(), 1);
    let counts = sandbox.cache_counts();
    sandbox.load(&module).expect("cache hit");
    assert_eq!(sandbox.cache_counts(), counts);
    assert_eq!(sandbox.validation_count(), 1, "cached bytes were already validated");
}

#[test]
fn ac_sbx_16_import_capabilities_are_scanned_before_the_bytes_cache() {
    let sandbox = Sandbox::new(None).expect("sandbox");
    // P6d3 L2: today has the same capability gate as the other clock import.
    for op in [
        "now_ms",
        "today",
        "fresh_seed",
        "read_text",
        "list_files",
        "fetch_text",
        "fetch",
    ] {
        let (_, ir) = leaf(op, "case:0");
        let mut module = emit(&ir).expect("emit");
        let mut denied = module.clone();
        denied.effects.clear();
        let counts = sandbox.cache_counts();
        assert!(matches!(sandbox.load(&denied), Err(LoadError::Denied { .. })));
        assert_eq!(sandbox.cache_counts(), counts, "refused before compilation");
        sandbox.load(&module).expect("permitted");
        module.effects.clear();
        assert!(
            matches!(sandbox.load(&module), Err(LoadError::Denied { import }) if import == format!("velme.effect_{op}")),
            "{op}"
        );
    }
    let (_, ir) = leaf("read_text", "");
    let mut module = emit(&ir).expect("emit");
    module.effects = vec!["clock".into()];
    let bytes = hostile(|f| {
        f.ops([I::I32Const(0), I::I32Const(0)]);
        f.call(Import::EffectTake.index());
    });
    assert!(
        matches!(sandbox.load_bytes(&bytes, &module), Err(LoadError::Denied { import }) if import == "velme.effect_take")
    );
}

#[test]
fn ac_sbx_36_today_requires_clock_before_wasm_compilation() {
    let (_, ir) = leaf("today", "");
    let mut module = emit(&ir).expect("emits");
    let sandbox = Sandbox::new(None).expect("sandbox");
    let counts = sandbox.cache_counts();
    module.effects.clear();
    let Err(denied) = sandbox.load(&module) else {
        panic!("today without clock loaded");
    };
    assert!(matches!(&denied, LoadError::Denied { import } if import == "velme.effect_today"));
    assert_eq!(
        denied.diagnostic("G", velme_diagnostics::Span::new(0, 1)).code.as_str(),
        "VL0801"
    );
    assert_eq!(sandbox.cache_counts(), counts);
    module.effects.push("clock".into());
    let loaded = sandbox.load(&module).expect("clock permits today");
    let handler = Arc::new(RecordingEffects::default());
    let (expected, spent) = interpreted_effects(&ir, &*handler);
    assert!(matches!(expected, Ok(Value::Date(_))));
    let outcome = loaded.run_with_effects(
        &[],
        Limits::SYSTEM,
        &crate::sandbox_tests::unwatched(),
        (Some(handler), Vec::new()),
    );
    assert_eq!(outcome.result, expected);
    assert_eq!(outcome.spent, spent);
    assert_eq!(outcome.imports[Import::EffectToday.index() as usize], 1);
}

#[derive(Debug)]
struct Failing(Mutex<Option<Failure>>);
impl EffectHandler for Failing {
    fn perform_with_stop(
        &self,
        _: &[InvocationStep],
        _: u64,
        _: &str,
        _: &[Value],
        _: &StopCheck<'_>,
    ) -> EffectOutcome {
        EffectOutcome {
            result: Err(self.0.lock().expect("failure").clone().expect("failure")),
            retries: 0,
            proxied: false,
        }
    }
}

#[test]
fn handler_failures_cross_unchanged_with_item_notes() {
    let (_, ir) = leaf("now_ms", "");
    let loaded = Sandbox::new(None)
        .expect("sandbox")
        .load(&emit(&ir).expect("emit"))
        .expect("load");
    for error in [
        Error::EffectNotGiven {
            call: "now_ms()".into(),
        },
        Error::EffectUnavailable {
            operation: "now_ms".into(),
        },
        Error::effect_failed("fetch", "a", "failure", None),
        Error::EffectLimitExceeded {
            cap_ms: 1,
            ceiling: "1ms".into(),
        },
        Error::out_of_scope("read", "a", "floor", None),
        Error::RunStopped,
    ] {
        let failure = Failure {
            error,
            elements: vec![2, 1],
        };
        let handler = Arc::new(Failing(Mutex::new(Some(failure.clone()))));
        let outcome = loaded.run_with_effects(
            &[],
            Limits::SYSTEM,
            &Interrupt::new(|| false),
            (Some(handler), Vec::new()),
        );
        assert_eq!(outcome.result, Err(failure));
        assert_eq!(outcome.spent.fuel, 1);
        assert_eq!(outcome.backstop, None);
    }
}

#[test]
fn ac_sbx_19_argument_floor_caps_and_the_complete_staged_result_protocol() {
    malformed_argument_slots_never_call_the_handler();
    effect_take_requires_one_staged_result_and_exact_heap_destination();
    for (op, cap) in [
        ("read_text", 1024),
        ("list_files", 1024),
        ("fetch", 2048),
        ("fetch_text", 2048),
    ] {
        let (p, ir) = leaf(op, &"x".repeat(cap + 1));
        let handler = real_effect_handler();
        let (interpreted, spent) = interpreted_effects(&ir, handler.as_ref());
        let result = Sandbox::new(None)
            .expect("sandbox")
            .load(&emit(&ir).expect("emit"))
            .expect("load")
            .run_with_effects(
                &[],
                Limits::SYSTEM,
                &Interrupt::new(|| false),
                (Some(handler), Vec::new()),
            );
        assert_eq!(result.result, interpreted, "{op}");
        assert_eq!(result.spent, spent);
        let failure = result.result.expect_err("floor cap");
        assert_eq!(
            failure.diagnostic(&p.goals[0].name, Default::default()).code.as_str(),
            "VL0803"
        );
        assert!(failure.diagnostic("G", Default::default()).message.contains("at most"));
    }
}

#[test]
fn nested_effects_keep_ordinals_and_frame_notes_on_mid_body_failures() {
    let p = program("goal G() -> List<List<Text?>>:\n    effects read\n    plan: \"Read in order.\"\n");
    let id = goal_id(&p, "G");
    let wasm = effect_backend();
    let text = json!({"t":"Text"});
    let optional = json!({"t":"Optional", "of":text});
    for selector in 0..=7 {
        let items: Vec<_> = [0, selector, 0]
            .into_iter()
            .map(|n| json!({"kind":"literal", "type":text, "value":format!("case:{n}")}))
            .collect();
        let inner = json!({"kind":"map", "list":{"kind":"list", "of":text, "items":items},
            "fn":{"param":"arg", "body":{"kind":"effect", "op":"read_text", "args":[{"kind":"local", "name":"arg"}]}}});
        let body = json!({"kind":"map", "list":{"kind":"list", "of":text, "items":[{"kind":"literal", "type":text, "value":"outer"}]}, "fn":{"param":"outer", "body":inner}});
        let ir = valid_ir(&p, &json!({"ir_version":IR_VERSION, "builtins_version":BUILTINS_VERSION, "goal":"G", "effects":["read"], "types":{}, "domains":{}, "inputs":[],
            "output":{"t":"List", "of":{"t":"List", "of":optional}}, "body":body}).to_string());
        let _ = differential(&wasm, &p, id, &ir, &[]).expect("nested differential");
        let handler = Arc::new(RecordingEffects::default());
        let run = Sandbox::new(None)
            .expect("sandbox")
            .load(&emit(&ir).expect("emit"))
            .expect("load")
            .run_with_effects(
                &[],
                Limits::SYSTEM,
                &Interrupt::new(|| false),
                (Some(handler.clone()), vec![InvocationStep::Binding("nested".into())]),
            );
        let log = handler.log();
        assert_eq!(log[0].1, 0);
        assert_eq!(log[1].1, 1);
        assert!(
            log.iter()
                .all(|call| call.0 == [InvocationStep::Binding("nested".into())])
        );
        if matches!(selector, 1 | 2 | 3 | 6 | 7) {
            assert_eq!(log.len(), 2, "a failed handler call is the last operation");
            assert_eq!(run.result.expect_err("failure").elements, [1, 0]);
        } else {
            assert_eq!(log.len(), 3, "effect_take does not consume an ordinal");
            assert_eq!(log[2].1, 2);
            assert!(run.result.is_ok());
        }
    }
}

/// What one backend gave for the leaf `ir` with the handler `selector` picks: its value or diagnostic code, and the
/// `effects[]` it would show under `policy`.
fn traced(
    backend_is_wasm: bool,
    op: &str,
    selector: u8,
    limits: Limits,
    policy: Policy,
) -> (Result<Value, velme_diagnostics::Code>, Vec<Json>) {
    let (p, ir) = leaf(op, &format!("case:{selector}"));
    let target = &p.goals[goal_id(&p, "G").0];
    let log = Arc::new(RecordingEffects::default());
    let handler = collecting(&log);
    let path = vec![InvocationStep::Binding("leaf".into()), InvocationStep::Index(3)];
    let result = if backend_is_wasm {
        effect_backend()
            .run_with_effects(
                &ir,
                &[],
                limits,
                &Interrupt::new(|| false),
                (Some(handler.clone()), path),
            )
            .expect("wasm ran it")
            .result
    } else {
        interpreted_within(&ir, &*handler, limits, &path).0
    };
    if limits.fuel == 0 {
        assert!(log.log().is_empty(), "{op}: handler reached without entry fuel");
    }
    let result = result.map_err(|f| f.diagnostic(&target.name, target.span).code);
    let index = match policy {
        Policy::Full => 0,
        Policy::Digest => 1,
        Policy::None => 2,
    };
    (result, rendered(&handler).swap_remove(index))
}

#[test]
fn ac_sbx_17_read_and_fetch_events_are_identical_on_both_backends_for_every_operation() {
    for policy in [Policy::Full, Policy::Digest, Policy::None] {
        // P6d3 L2: today leaves the same empty event stream as now_ms under all policies.
        for op in [
            "now_ms",
            "today",
            "fresh_seed",
            "read_text",
            "list_files",
            "fetch_text",
            "fetch",
        ] {
            // Selector 0 answers with a value, 4 with `nothing` for the operations that can.
            for selector in [0, 4] {
                let interpreted = traced(false, op, selector, Limits::SYSTEM, policy);
                let compiled = traced(true, op, selector, Limits::SYSTEM, policy);
                assert_eq!(interpreted, compiled, "{op} case {selector} under {policy:?}");
                // Clock and random have no events; every read and fetch has exactly one, at the leaf's path.
                let events = &interpreted.1;
                if matches!(op, "now_ms" | "today" | "fresh_seed") {
                    assert!(events.is_empty(), "{op}");
                } else {
                    assert_eq!(events.len(), 1, "{op}");
                    assert_eq!(events[0]["path"], json!(["leaf", 3]));
                    assert_eq!(events[0]["ordinal"], 0);
                    assert_eq!(events[0]["op"], op);
                }
            }
        }
    }
}

#[test]
fn ac_sbx_18_failures_mid_body_and_after_the_call_give_identical_events_on_both_backends() {
    for policy in [Policy::Full, Policy::Digest, Policy::None] {
        for op in ["read_text", "list_files", "fetch_text", "fetch"] {
            // VL0608, VL0803, a `RunStopped` answer (VL0611, which has no event) and VL0609: the handler's own failures
            // cross unchanged, and are in the events in full under every policy.
            for (selector, code, event) in [
                (1, velme_diagnostics::Code::EffectFailed, true),
                (2, velme_diagnostics::Code::EffectOutOfScope, true),
                (3, velme_diagnostics::Code::RunLimitExceeded, false),
                (6, velme_diagnostics::Code::EffectLimitExceeded, true),
            ] {
                let interpreted = traced(false, op, selector, Limits::SYSTEM, policy);
                let compiled = traced(true, op, selector, Limits::SYSTEM, policy);
                assert_eq!(interpreted, compiled, "{op} case {selector} under {policy:?}");
                assert_eq!(interpreted.0, Err(code), "{op} case {selector}");
                assert_eq!(interpreted.1.len(), usize::from(event), "{op} case {selector}");
                if event {
                    assert_eq!(interpreted.1[0]["failure"]["code"], code.as_str());
                    assert!(interpreted.1[0].get("result").is_none() && interpreted.1[0].get("digest").is_none());
                }
            }
            // Fuel or memory running out on a large result, after the handler answered: the goal's own failure, and the
            // event keeps the handler's result (D-205 (4)).
            for (limits, code) in [
                (
                    Limits {
                        fuel: 20,
                        ..Limits::SYSTEM
                    },
                    velme_diagnostics::Code::BudgetExceeded,
                ),
                (
                    Limits {
                        memory: 64,
                        ..Limits::SYSTEM
                    },
                    velme_diagnostics::Code::MemoryLimitExceeded,
                ),
            ] {
                let interpreted = traced(false, op, 5, limits, policy);
                let compiled = traced(true, op, 5, limits, policy);
                assert_eq!(
                    interpreted, compiled,
                    "{op} large result within {limits:?} under {policy:?}"
                );
                assert_eq!(interpreted.0, Err(code), "{op} {limits:?}");
                assert_eq!(interpreted.1.len(), 1, "{op} {limits:?}: the handler was called");
                assert!(interpreted.1[0].get("failure").is_none());
            }
        }
        // P6d3 L2: entry fuel too small for the call, including today, leaves the handler untouched.
        for op in ["read_text", "list_files", "fetch_text", "fetch", "today"] {
            let entry = Limits {
                fuel: 0,
                ..Limits::SYSTEM
            };
            let (interpreted, compiled) = (traced(false, op, 0, entry, policy), traced(true, op, 0, entry, policy));
            assert_eq!(interpreted, compiled);
            assert_eq!(
                interpreted,
                (Err(velme_diagnostics::Code::BudgetExceeded), vec![]),
                "{op}"
            );
        }
    }
}

fn send_leaf(body: Json, output: &str) -> ValidIr {
    let p = program(&format!(
        "language: velme/0.5\ngoal G() -> {output}:\n    effects send\n    plan: \"Prepare a request.\"\n"
    ));
    let (types, domains) = velme_ir::goal_tables(&p, goal_id(&p, "G")).expect("tables");
    let (ty, base) = (
        output
            .strip_prefix("List<")
            .and_then(|item| item.strip_suffix('>'))
            .unwrap_or(output),
        output.starts_with("List<"),
    );
    let ty = if base {
        json!({"t":"List","of":{"t":ty}})
    } else {
        json!({"t":ty})
    };
    valid_ir(&p, &json!({"effects":["send"],"ir_version":IR_VERSION,"builtins_version":"0.5","goal":"G","types":types,"domains":domains,"inputs":[],"output":ty,"body":body}).to_string())
}

fn send_call(op: &str, args: &[&str]) -> Json {
    let args: Vec<_> = args
        .iter()
        .map(|text| json!({"kind":"literal","type":{"t":"Text"},"value":text}))
        .collect();
    json!({"kind":"effect","op":op,"args":args})
}

#[test]
fn all_six_send_imports_require_the_goals_validated_send_capability() {
    use velme_builtins::send::{DELETE, NOTIFY, PATCH_JSON, POST_JSON, PUT_JSON, REQUEST};

    let sandbox = Sandbox::new(None).expect("sandbox");
    for (op, args) in [
        (POST_JSON, &["events", "{}", "null"][..]),
        (NOTIFY, &["events", "{}", "hello"]),
        (PUT_JSON, &["events", "{}", "null"]),
        (PATCH_JSON, &["events", "{}", "null"]),
        (DELETE, &["events", "{}"]),
        (REQUEST, &["events", "POST", "{}", "null"]),
    ] {
        let effect = send_call(op, args);
        let (body, output) = if op == REQUEST {
            (json!({"kind":"field","of":effect,"field":"body"}), "Text")
        } else {
            (effect, "Boolean")
        };
        let mut module = emit(&send_leaf(body, output)).expect("emit");
        sandbox.load(&module).expect("declared send admits the import");
        module.effects.clear();
        let counts = sandbox.cache_counts();
        if op == REQUEST {
            assert!(matches!(sandbox.load(&module), Err(LoadError::Denied { .. })));
            // A read grant admits effect_take, so the request import itself must be refused.
            module.effects.push("read".into());
        }
        assert!(
            matches!(sandbox.load(&module), Err(LoadError::Denied { import }) if import == format!("velme.effect_{op}")),
            "{op} must be refused even when the code is already cached"
        );
        assert_eq!(sandbox.cache_counts(), counts);
    }
}

fn request_slots(f: &mut Func, bad: Option<usize>) {
    for (index, text) in ["events", "POST", "{}", "{\"id\":3}"].into_iter().enumerate() {
        let slot = FRAME_MARSHAL as i32 + index as i32 * 8;
        let ptr = RESULT as i32 + 64 + index as i32 * 16;
        for (offset, byte) in text.bytes().enumerate() {
            let byte = if bad == Some(2) && index == 3 { 255 } else { byte };
            f.ops([
                I::I32Const(ptr + offset as i32),
                I::I32Const(i32::from(byte)),
                I::I32Store8(mem(0, 0)),
            ]);
        }
        f.ops([
            I::I32Const(slot),
            I::I32Const(if bad == Some(1) && index == 3 { -1 } else { ptr }),
            I::I32Store(mem(0, 2)),
            I::I32Const(slot + 4),
            I::I32Const(text.len() as i32),
            I::I32Store(mem(0, 2)),
            I::I32Const(if bad == Some(0) && index == 3 { slot - 8 } else { slot }),
        ]);
    }
    f.call(Import::EffectRequest.index());
}

#[derive(Debug)]
struct SendProbe {
    seen: Mutex<Vec<(u64, String, Vec<usize>)>>,
    limit: usize,
    body_limit: Option<u64>,
}

impl EffectHandler for SendProbe {
    fn perform_send(
        &self,
        call: velme_builtins::send::Call<'_>,
        stopped: &StopCheck<'_>,
        charge: &mut dyn FnMut(u64) -> Result<(), Failure>,
    ) -> Result<Value, Failure> {
        assert!(!stopped());
        let mut seen = self.seen.lock().expect("seen");
        seen.push((
            call.ordinal,
            call.operation.to_owned(),
            call.operands
                .iter()
                .filter_map(|operand| match operand {
                    velme_builtins::send::Operand::Text(_) => None,
                    velme_builtins::send::Operand::Overlong(len) => Some(*len),
                })
                .collect(),
        ));
        if seen.len() > self.limit {
            return Err(Error::RunStopped.into());
        }
        drop(seen);
        let args = call.validate(self.body_limit, charge)?;
        self.perform_with_stop(call.path, call.ordinal, call.operation, &args, stopped)
            .result
    }

    fn perform_with_stop(
        &self,
        _path: &[InvocationStep],
        _ordinal: u64,
        op: &str,
        args: &[Value],
        _: &StopCheck<'_>,
    ) -> EffectOutcome {
        let result = if op == "request" {
            assert_eq!(args, ["events", "POST", "{}", "{\"id\":3}"].map(Value::text));
            Value::record(
                "HttpResponse",
                vec![
                    ("status".into(), Value::Number(201_i64.into())),
                    ("headers".into(), Value::list(Vec::new())),
                    ("body".into(), Value::text("fixture-body")),
                ],
            )
        } else {
            assert_eq!(args.first(), Some(&Value::text("events")));
            assert_eq!(args.get(1), Some(&Value::text("{}")));
            Value::Boolean(true)
        };
        EffectOutcome {
            result: Ok(result),
            retries: 0,
            proxied: false,
        }
    }
}

#[test]
fn configured_send_body_limit_precedes_operand_fuel_on_both_backends() {
    use velme_builtins::send::{CAPABILITY, POST_JSON};
    use velme_diagnostics::{Code, Span};

    let mut operands = vec![send_call(POST_JSON, &["events", "{}", "{}"])];
    operands.push(send_call(POST_JSON, &["events", "{}", "{  "]));
    let ir = send_leaf(
        json!({"kind":"list","of":{"t":"Boolean"},"items":operands}),
        "List<Boolean>",
    );
    let probe = SendProbe {
        seen: Mutex::default(),
        limit: 1,
        body_limit: None,
    };
    let (result, spent) = interpreted_effects(&ir, &probe);
    assert_eq!(
        result.expect_err("stop before operand fuel").code(),
        Code::RunLimitExceeded
    );
    let limits = Limits {
        fuel: spent.fuel,
        ..Limits::SYSTEM
    };

    let probe = || SendProbe {
        seen: Mutex::default(),
        limit: 2,
        body_limit: Some(2),
    };
    let interp = probe();
    let wasm = Arc::new(probe());
    let (interpreted, _) = interpreted_within(&ir, &interp, limits, &[]);
    let wasm_result = Sandbox::new(None)
        .expect("sandbox")
        .load(&emit(&ir).expect("emit"))
        .expect("load")
        .run_with_effects(&[], limits, &Interrupt::new(|| false), (Some(wasm.clone()), Vec::new()));
    let failure = Failure::from(Error::out_of_scope(
        CAPABILITY,
        "send operands",
        "the body exceeds send_max_bytes",
        None,
    ));
    let diagnostic = |failure: Failure| failure.diagnostic("G", Span::default());
    for (result, probe) in [(interpreted, &interp), (wasm_result.result, wasm.as_ref())] {
        assert_eq!(
            diagnostic(result.expect_err("body size refusal")),
            diagnostic(failure.clone())
        );
        assert_eq!(
            probe
                .seen
                .lock()
                .expect("ordinals")
                .iter()
                .map(|entry| entry.0)
                .collect::<Vec<_>>(),
            [0, 1]
        );
    }
}

#[test]
fn ac_sbx_39_send_slots_results_ordinals_and_refusals_match() {
    let staged = [
        send_call("post_json", &["events", "{}", "{}"]),
        send_call("notify", &["events", "{}", "hello"]),
        send_call("put_json", &["events", "{}", "{}"]),
        send_call("patch_json", &["events", "{}", "{}"]),
        send_call("delete", &["events", "{}"]),
    ];
    let request = send_call("request", &["events", "POST", "{}", "{\"id\":3}"]);
    let list = |items: &[Json]| json!({"kind":"list","of":{"t":"Boolean"},"items":items});
    let check = |ir: ValidIr,
                 limit,
                 outcome: Result<Value, (&str, Option<&str>)>,
                 operations: usize,
                 overlong: Option<usize>| {
        let interp = SendProbe {
            seen: Mutex::default(),
            limit,
            body_limit: None,
        };
        let wasm = Arc::new(SendProbe {
            seen: Mutex::default(),
            limit,
            body_limit: None,
        });
        let expected = interpreted_effects(&ir, &interp).0;
        let result = Sandbox::new(None)
            .expect("sandbox")
            .load(&emit(&ir).expect("emit"))
            .expect("load")
            .run_with_effects(
                &[],
                Limits::SYSTEM,
                &Interrupt::new(|| false),
                (Some(wasm.clone()), Vec::new()),
            );
        assert_eq!(result.result, expected);
        let called = interp.seen.into_inner().expect("seen");
        assert_eq!(*wasm.seen.lock().expect("seen"), called);
        assert_eq!(
            called.iter().map(|entry| entry.0).collect::<Vec<_>>(),
            (0..operations as u64).collect::<Vec<_>>()
        );
        assert_eq!(called.last().map(|entry| entry.2.as_slice()), Some(overlong.as_slice()));
        match outcome {
            Ok(value) => assert_eq!(result.result.expect("effect value"), value),
            Err((code, reason)) => {
                let failure = result.result.expect_err("refusal");
                assert_eq!(failure.code().as_str(), code);
                if let Some(reason) = reason {
                    let Error::EffectOutOfScope(scope) = failure.error else {
                        panic!("expected operand refusal");
                    };
                    assert_eq!(scope.reason, reason);
                }
            }
        }
    };
    check(
        send_leaf(list(&staged), "List<Boolean>"),
        5,
        Ok(Value::list(vec![Value::Boolean(true); staged.len()])),
        5,
        None,
    );
    let body = json!({"kind":"field","of":request,"field":"body"});
    let ir = send_leaf(body, "Text");
    check(ir.clone(), 1, Ok(Value::text("fixture-body")), 1, None);
    let like = emit(&ir).expect("valid request module");
    for kind in 0..6 {
        let probe = Arc::new(SendProbe {
            seen: Mutex::default(),
            limit: 2,
            body_limit: None,
        });
        let bad = hostile(|f| {
            request_slots(f, (kind < 3).then_some(kind));
            if kind == 5 {
                f.ops([I::I32Const(0), I::I32Const(0)]);
                f.call(Import::EffectTake.index());
                f.op(I::Drop);
            }
            f.op(I::Drop);
            if kind == 4 {
                request_slots(f, None);
                f.op(I::Drop);
            }
            f.op(I::I32Const(RESULT as i32));
        });
        let result = Sandbox::new(None)
            .expect("sandbox")
            .load_bytes(&bad, &like)
            .expect("load")
            .run_with_effects(
                &[],
                Limits::SYSTEM,
                &Interrupt::new(|| false),
                (Some(probe.clone()), Vec::new()),
            );
        assert_eq!(
            result.result.expect_err("bad slot or stage").code().as_str(),
            "VL0607",
            "{kind}"
        );
        assert_eq!(probe.seen.lock().expect("seen").len(), usize::from(kind >= 3), "{kind}");
    }

    let mut malformed = staged.to_vec();
    malformed.push(send_call("post_json", &["events", "{}", "{"]));
    check(
        send_leaf(list(&malformed), "List<Boolean>"),
        6,
        Err((
            "VL0803",
            Some("The body must be one JSON value with unique object keys."),
        )),
        6,
        None,
    );

    let half = json!({"kind":"literal","type":{"t":"Text"},"value":"x".repeat(32768)});
    let large_body = json!({"kind":"binary","op":"add","left":half,
        "right":{"kind":"literal","type":{"t":"Text"},"value":"x".repeat(32769)}});
    let mut large_json = send_call("post_json", &["events", "{}", ""]);
    large_json["args"][2] = large_body.clone();
    let mut large_text = send_call("notify", &["events", "{}", ""]);
    large_text["args"][2] = large_body;
    for (call, len) in [
        (send_call("delete", &["events", &"x".repeat(4097)]), 4097),
        (large_json, 65537),
        (large_text, 65537),
    ] {
        let mut items = staged.to_vec();
        items.push(call);
        let ir = send_leaf(list(&items), "List<Boolean>");
        check(ir.clone(), 6, Err(("VL0803", None)), 6, Some(len));
        check(ir, 5, Err(("VL0611", None)), 6, Some(len));
    }
}
