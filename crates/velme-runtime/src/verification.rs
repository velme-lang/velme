//! Per-case verification effect sources. No filesystem, network, clock or random source is opened here.

use crate::clock::Watchdog;
use crate::sched::{Options, run_example_bindings};
use crate::{Backend, EntryError, Registry};
use serde_json::json;
use std::sync::{Arc, Mutex};
use velme_builtins::effect::{
    EffectHandler, EffectOutcome, EffectStub, InvocationStep, StopCheck, effect_call as call,
};
use velme_builtins::execution::{Error, Failure};
use velme_builtins::{EFFECT_OPERATIONS, Number, Shape, Value, send};
use velme_check::{GoalChecks, calls};
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::{decode_value, display_value, encode_value, validate_calls};
use velme_runtime_core::lock::Pins;
use velme_runtime_core::locked::load;
use velme_runtime_core::store::ArtifactReader;
use velme_sema::hir::{GoalId, GoalKind, Program, Type, TypeId};
use velme_synth::{SendTrace, Stream, VerificationEffects, draw_value, verification_seed as seed};

/// The example's answers are shared by the entire invocation tree, including `now_ms` and `fresh_seed`.
#[derive(Debug)]
struct GivenHandler(Vec<EffectStub>);

impl EffectHandler for GivenHandler {
    fn perform_with_stop(
        &self,
        _: &[InvocationStep],
        _: u64,
        op: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        let result = if stopped() {
            Err(Error::RunStopped.into())
        } else {
            let given = self.0.iter().find(|s| s.op == op && s.args == args);
            if let Some(stub) = given {
                sized(op, args, stub.result.clone())
            } else if op == velme_builtins::TODAY
                && let Some(Value::Number(reading)) = self
                    .0
                    .iter()
                    .find(|s| s.op == velme_builtins::NOW_MS)
                    .map(|s| &s.result)
            {
                crate::effects::today(*reading)
            } else {
                Err(Error::EffectNotGiven { call: call(op, args) }.into())
            }
        };
        EffectOutcome {
            result,
            retries: 0,
            proxied: false,
        }
    }
}

#[derive(Debug)]
struct GeneratedHandler {
    program: Arc<Program>,
    source: VerificationEffects,
}

fn result_type(program: &Program, shape: Shape) -> Result<Type, Diagnostic> {
    Ok(match shape {
        Shape::Number => Type::Number,
        Shape::Date => Type::Date,
        Shape::Text => Type::Text,
        Shape::Boolean => Type::Boolean,
        Shape::List(inner) => Type::List(Box::new(result_type(program, *inner)?)),
        Shape::Optional(inner) => Type::Optional(Box::new(result_type(program, *inner)?)),
        Shape::Record(name) => Type::Record(TypeId(
            program
                .types
                .iter()
                .position(|r| r.name == name)
                .ok_or_else(Diagnostic::internal_error)?,
        )),
        _ => return Err(Diagnostic::internal_error()),
    })
}

impl GeneratedHandler {
    fn draw(&self, path: &[InvocationStep], ordinal: u64, op: &str, args: &[Value]) -> Result<Value, Diagnostic> {
        let VerificationEffects::Generated { contract_key, case, .. } = &self.source else {
            return Err(Diagnostic::internal_error());
        };
        if op == "fresh_seed" {
            let run_seed = seed(&json!({"case": case, "contract_key": contract_key}))? & ((1 << 53) - 1);
            return crate::effects::fresh_seed(run_seed, path, ordinal)
                .map(|n| Value::Number(n.into()))
                .ok_or_else(Diagnostic::internal_error);
        }
        let args = args
            .iter()
            .map(|v| {
                encode_value(v)
                    .ok()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(Diagnostic::internal_error)?;
        let stream_op = if op == velme_builtins::TODAY {
            velme_builtins::NOW_MS
        } else {
            op
        };
        let mut stream = Stream::new(seed(
            &json!({"args": args, "case": case, "contract_key": contract_key, "op": stream_op}),
        )?);
        if stream_op == velme_builtins::NOW_MS {
            let reading = Number::from(stream.below(4_102_444_800_001));
            return if op == velme_builtins::TODAY {
                crate::effects::today(reading).map_err(|_| Diagnostic::internal_error())
            } else {
                Ok(Value::Number(reading))
            };
        }
        let operation = EFFECT_OPERATIONS
            .iter()
            .find(|o| o.name == op)
            .ok_or_else(Diagnostic::internal_error)?;
        let ty = result_type(&self.program, operation.signature.output)?;
        let mut drawn = draw_value(&self.program, &ty, &mut stream)?;
        if op == "list_files" {
            let items = drawn.as_array_mut().ok_or_else(Diagnostic::internal_error)?;
            items.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
            items.dedup();
        }
        if op == "fetch" {
            for header in drawn
                .get_mut("headers")
                .and_then(|v| v.as_array_mut())
                .ok_or_else(Diagnostic::internal_error)?
            {
                let field = header.get_mut("name").ok_or_else(Diagnostic::internal_error)?;
                let name = field
                    .as_str()
                    .ok_or_else(Diagnostic::internal_error)?
                    .to_ascii_lowercase();
                *field = name.into();
            }
            const STATUSES: [u16; 16] = [
                200, 201, 204, 301, 302, 304, 400, 401, 403, 404, 410, 429, 500, 502, 503, 504,
            ];
            let status = STATUSES
                .get(stream.below(16) as usize)
                .ok_or_else(Diagnostic::internal_error)?;
            *drawn.get_mut("status").ok_or_else(Diagnostic::internal_error)? = (*status).into();
        }
        decode_value(&drawn, &ty, &self.program).map_err(|_| Diagnostic::internal_error())
    }
}

impl EffectHandler for GeneratedHandler {
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        op: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        let result = if stopped() {
            Err(Error::RunStopped.into())
        } else {
            self.draw(path, ordinal, op, args)
                .map_err(|diagnostic| {
                    Failure::from(Error::Internal(Box::new(Diagnostic::internal_error().with_note(
                        format!(
                            "generating the verification result for `{}` failed: {}",
                            call(op, args),
                            diagnostic.message
                        ),
                    ))))
                })
                .and_then(|v| sized(op, args, v))
        };
        if let (Ok(value), VerificationEffects::Generated { results, .. }) = (&result, &self.source)
            && let Ok(mut results) = results.lock()
        {
            let answer = EffectStub {
                op: op.to_owned(),
                args: args.to_vec(),
                result: value.clone(),
            };
            results.push(answer);
        }
        EffectOutcome {
            result,
            retries: 0,
            proxied: false,
        }
    }
}

fn sized(op: &str, args: &[Value], value: Value) -> Result<Value, Failure> {
    let (key, bytes) = match (op, &value) {
        ("read_text", Value::Text(text)) => ("read_max_bytes", text.len()),
        ("list_files", Value::List(items)) => (
            "read_max_bytes",
            items
                .iter()
                .filter_map(|v| match v {
                    Value::Text(text) => Some(text.len()),
                    _ => None,
                })
                .sum(),
        ),
        ("fetch_text", Value::Text(text)) => ("fetch_max_bytes", text.len()),
        ("fetch", Value::Record(record)) => {
            let body = record.fields.iter().find(|(name, _)| name == "body");
            let bytes = match body {
                Some((_, Value::Text(text))) => text.len(),
                _ => 0,
            };
            ("fetch_max_bytes", bytes)
        }
        _ => return Ok(value),
    };
    let ceiling = crate::EffectConfig::ceilings()
        .limits
        .get(key)
        .copied()
        .unwrap_or_default();
    if bytes as u64 > ceiling {
        let target = args.first().map(display_value).unwrap_or_default();
        let action = if key == "read_max_bytes" { "read" } else { "fetch" };
        return Err(Error::effect_failed(action, &target, &format!("the result exceeds `{key}`"), None).into());
    }
    Ok(value)
}

#[derive(Debug)]
struct SendHandler {
    other: Arc<dyn EffectHandler>,
    given: bool,
    trace: Arc<Mutex<SendTrace>>,
}

impl EffectHandler for SendHandler {
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        op: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        let Some(operation) = send::OPERATIONS.iter().find(|entry| entry.name == op) else {
            return self.other.perform_with_stop(path, ordinal, op, args, stopped);
        };
        let refused = |reason| Error::out_of_scope(op, "send fixture", reason, None);
        let result = (|| {
            if stopped() {
                return Err(Error::RunStopped.into());
            }
            {
                let mut trace = self
                    .trace
                    .lock()
                    .map_err(|_| Error::Internal(Box::new(Diagnostic::internal_error())))?;
                trace.reached.insert(operation.name);
            }
            let texts: Option<Vec<&str>> = args
                .iter()
                .map(|arg| match arg {
                    Value::Text(text) => Some(text.as_ref()),
                    _ => None,
                })
                .collect();
            let texts = texts.ok_or_else(|| refused("The operands must be Text."))?;
            send::operands(op, &texts).map_err(|(_, reason)| refused(reason))?;
            if !self.given {
                return Err(Error::SendOmission.into());
            }
            let value = self.other.perform_with_stop(path, ordinal, op, args, stopped).result?;
            if !send::result_fits(op, &value) {
                return Err(refused("The outbound fixture result does not fit its operation.").into());
            }
            if path.is_empty() {
                self.trace
                    .lock()
                    .map_err(|_| Error::Internal(Box::new(Diagnostic::internal_error())))?
                    .root
                    .insert(operation.name);
            }
            Ok(value)
        })();
        EffectOutcome {
            result,
            retries: 0,
            proxied: false,
        }
    }
}

pub(crate) fn options(program: &Arc<Program>, original: &Options, source: &VerificationEffects) -> Options {
    let mut options = original.clone();
    let (source, trace) = match source {
        VerificationEffects::Send { source, trace, .. } => {
            options = options.with_jobs(1);
            (source.as_ref(), Some(Arc::clone(trace)))
        }
        _ if program.version().features().send => (source, Some(Arc::default())),
        _ => (source, None),
    };
    let mut handler: Arc<dyn EffectHandler> = match source {
        VerificationEffects::Given(stubs) => Arc::new(GivenHandler(stubs.clone())),
        VerificationEffects::Generated { .. } => Arc::new(GeneratedHandler {
            program: Arc::clone(program),
            source: source.clone(),
        }),
        VerificationEffects::Send { .. } => return options,
    };
    if let Some(trace) = trace {
        handler = Arc::new(SendHandler {
            other: handler,
            given: matches!(source, VerificationEffects::Given(_)),
            trace,
        });
    }
    options.effects = handler;
    options.effect_limits = crate::effects::EffectLimits::ceilings();
    options.writes = None;
    options
}

/// Checks source examples for contradictions (R-CHK-17), using any current locked children. An unavailable lock
/// or callee leaves its bindings unbound. This wrapper reports source diagnostics only.
pub(crate) fn example_contradictions(
    program: &Arc<Program>,
    source: &str,
    file: &str,
    lock: Option<&Pins>,
    store: &dyn ArtifactReader,
    run: &Options,
    command: Option<&Arc<Watchdog>>,
) -> Vec<Diagnostic> {
    example_contradictions_by_goal(
        program,
        source,
        file,
        lock,
        store,
        run,
        command,
        &mut Default::default(),
    )
    .into_iter()
    .map(|(_, diagnostic)| diagnostic)
    .collect()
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
    let mut registry = None;
    let mut diagnostics = Vec::new();
    for (index, target) in program
        .goals
        .iter()
        .enumerate()
        .filter(|(_, goal)| !goal.examples.is_empty())
    {
        if command.is_some_and(|watchdog| watchdog.timed_out()) {
            break;
        }
        let id = GoalId(index);
        let checks = match GoalChecks::new(program, id, source) {
            Ok(checks) => checks.watched(command.map(Watchdog::interrupt)),
            Err(diagnostic) if command.is_some() && diagnostic.code == Code::InternalError => {
                return vec![(id, diagnostic)];
            }
            Err(diagnostic) => {
                diagnostics.push((id, diagnostic));
                continue;
            }
        };
        let mut wiring = None;
        let mut abort = None;
        let found = checks.example_contradictions(|example| {
            if target.kind == GoalKind::Leaf || abort.is_some() || command.is_some_and(|watchdog| watchdog.timed_out())
            {
                return Vec::new();
            }
            let ir =
                wiring.get_or_insert_with(|| calls(program, id).and_then(|calls| validate_calls(program, id, calls)));
            let ir = match ir {
                Ok(ir) => ir,
                Err(diagnostic) => {
                    if command.is_some() && diagnostic.code == Code::InternalError {
                        abort = Some(diagnostic.clone());
                    }
                    return Vec::new();
                }
            };
            let registry = registry.get_or_insert_with(|| {
                let start = std::time::Instant::now();
                let loaded = program
                    .goals
                    .iter()
                    .enumerate()
                    .filter_map(|(index, goal)| {
                        let id = GoalId(index);
                        match load(program, id, file, lock?, store) {
                            Ok(locked) => Some(Ok((id, locked))),
                            Err(EntryError::Internal) if command.is_some() => Some(Err(Diagnostic::internal_error())),
                            Err(error) if command.is_some() => {
                                loads.failures.push((id, error.diagnostic(&goal.name, goal.span)));
                                None
                            }
                            Err(_) => None,
                        }
                    })
                    .collect::<Result<_, _>>()
                    .map(Registry::of);
                loads.time += start.elapsed();
                loaded
            });
            let registry = match registry {
                Ok(registry) => registry,
                Err(diagnostic) => {
                    abort = Some(diagnostic.clone());
                    return Vec::new();
                }
            };
            let effects = VerificationEffects::Given(example.stubs.clone());
            let mut options = options(program, run, &effects);
            options.backend = Backend::Interp;
            let watchdog = command.map(|command| Watchdog::within(&options, command));
            let values = std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        run_example_bindings(
                            program,
                            id,
                            source,
                            registry,
                            example.args.clone(),
                            options,
                            ir.clone(),
                            watchdog.clone(),
                        )
                    })
                    .join()
                    .unwrap_or_else(|_| Err(Diagnostic::internal_error()))
            });
            let values = match values {
                Ok(values) => values,
                Err(diagnostic) => {
                    if command.is_some() {
                        abort = Some(diagnostic);
                    }
                    Vec::new()
                }
            };
            if abort.is_none() && watchdog.is_some_and(|watchdog| watchdog.timed_out()) {
                abort = Some(Failure::from(Error::Interrupted).diagnostic(&target.name, target.span));
            }
            values
        });
        if command.is_some()
            && let Some(diagnostic) = found.iter().find(|d| d.code == Code::InternalError)
        {
            return vec![(id, diagnostic.clone())];
        }
        if let Some(diagnostic) = abort {
            return vec![(id, diagnostic)];
        }
        diagnostics.extend(found.into_iter().map(|diagnostic| (id, diagnostic)));
        if let Some(Err(diagnostic)) = wiring {
            diagnostics.push((id, diagnostic));
        }
    }
    diagnostics
}

#[derive(Default)]
pub(crate) struct PreflightLoads {
    pub(crate) time: std::time::Duration,
    pub(crate) failures: Vec<(GoalId, Diagnostic)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use velme_ir::Fingerprint;

    fn generated() -> GeneratedHandler {
        GeneratedHandler {
            program: Arc::new(velme_test_support::program(
                "goal Draw() -> HttpResponse:\n    effects clock, random, read, fetch, write\n    plan: \"Draw.\"\n",
            )),
            source: VerificationEffects::Generated {
                contract_key: Fingerprint::of_bytes(b"effect-golden"),
                case: 3,
                results: Arc::new(Mutex::new(Vec::new())),
            },
        }
    }

    #[test]
    fn outbound_runtime_fixture_rejects_unexposed_response_headers() {
        let args = ["alerts", "DELETE", "{}", ""].map(Value::text).to_vec();
        for (name, allowed) in [("set-cookie", false), ("content-type", true)] {
            let header = Value::record(
                "HttpHeader",
                vec![
                    ("name".to_owned(), Value::text(name)),
                    ("value".to_owned(), Value::text("x")),
                ],
            );
            let result = Value::record(
                "HttpResponse",
                vec![
                    (
                        "status".to_owned(),
                        Value::Number(velme_builtins::Number::parse("200").expect("status")),
                    ),
                    ("headers".to_owned(), Value::list(vec![header])),
                    ("body".to_owned(), Value::text("")),
                ],
            );
            let handler = SendHandler {
                other: Arc::new(GivenHandler(vec![EffectStub {
                    op: send::REQUEST.to_owned(),
                    args: args.clone(),
                    result: result.clone(),
                }])),
                given: true,
                trace: Arc::default(),
            };
            let answer = handler.perform(&[], 0, send::REQUEST, &args);
            if allowed {
                assert_eq!(answer.expect("allowed fixture"), result);
            } else {
                assert_eq!(
                    answer
                        .expect_err("unexposed header")
                        .diagnostic("test", velme_diagnostics::Span::default())
                        .code,
                    Code::EffectOutOfScope
                );
            }
        }
    }

    #[test]
    fn ac_synth_116_today_uses_the_generated_clock_reading() {
        let handler = GeneratedHandler {
            program: Arc::new(velme_test_support::program(
                "language: velme/0.4\ngoal Draw() -> Date:\n    effects clock\n    plan: \"Draw a date.\"\n",
            )),
            ..generated()
        };
        let date = handler.perform(&[], 0, "today", &[]).expect("date draw");
        let reading = handler.perform(&[], 1, "now_ms", &[]).expect("clock draw");
        let Value::Number(reading) = reading else {
            panic!("now_ms must return a Number");
        };
        assert_eq!(date, crate::effects::today(reading).expect("UTC day of reading"));
    }

    #[test]
    fn p4o_r1_f4_draw_recording_appends_without_sorting_or_deduplicating() {
        let handler = generated();
        for _ in 0..1000 {
            handler.perform(&[], 0, "now_ms", &[]).expect("draw");
        }
        let VerificationEffects::Generated { results, .. } = &handler.source else {
            panic!("generated")
        };
        assert_eq!(results.lock().expect("results").len(), 1000);
        let shared = Arc::clone(&handler.program);
        for _ in 0..100 {
            let _options = options(&shared, &Options::default(), &handler.source);
            assert_eq!(Arc::strong_count(&shared), 3, "each case shares the same Program");
        }
    }

    #[test]
    fn p4o_r1_f5_failed_draw_reports_an_internal_error_with_context() {
        let mut handler = generated();
        Arc::make_mut(&mut handler.program)
            .types
            .retain(|ty| ty.name != "HttpResponse");
        let failure = handler
            .perform(&[], 0, "fetch", &[Value::text("x")])
            .expect_err("missing record");
        let diagnostic = failure.diagnostic("Draw", Default::default());
        assert_eq!(diagnostic.code, velme_diagnostics::Code::InternalError);
        assert_eq!(diagnostic.message, Diagnostic::internal_error().message);
        assert!(
            diagnostic
                .notes
                .iter()
                .any(|note| note.contains("generating the verification result for `fetch(\"x\")` failed"))
        );
        assert!(!format!("{diagnostic:?}").contains("later slice"));
    }

    fn assert_stable_generated_results() {
        let handler = Arc::new(generated());
        let args = vec![Value::text("x")];
        for op in ["now_ms", "fresh_seed", "read_text", "list_files", "fetch", "fetch_text"] {
            let expected = handler
                .perform(
                    &[],
                    0,
                    op,
                    if op == "now_ms" || op == "fresh_seed" {
                        &[]
                    } else {
                        &args
                    },
                )
                .expect("draw");
            let joins: Vec<_> = (0_u64..100)
                .map(|i| {
                    let handler = Arc::clone(&handler);
                    let args = args.clone();
                    std::thread::spawn(move || {
                        // A deterministic pseudo-random delay changes arrival order without changing the case.
                        std::thread::sleep(std::time::Duration::from_micros(
                            i.wrapping_mul(6_364_136_223_846_793_005_u64).wrapping_add(1) % 1000,
                        ));
                        handler
                            .perform(
                                &[],
                                0,
                                op,
                                if op == "now_ms" || op == "fresh_seed" {
                                    &[]
                                } else {
                                    &args
                                },
                            )
                            .expect("draw")
                    })
                })
                .collect();
            for join in joins {
                assert_eq!(expected, join.join().expect("thread"));
            }
            if op == "list_files" {
                let Value::List(items) = expected else { panic!("list") };
                assert!(items.windows(2).all(
                    |pair| matches!((&pair[0],&pair[1]),(Value::Text(a),Value::Text(b)) if a.as_bytes()<b.as_bytes())
                ));
            }
        }
        for case in 0..100 {
            let mut handler = generated();
            if let VerificationEffects::Generated { case: index, .. } = &mut handler.source {
                *index = case;
            }
            let response = handler.perform(&[], 0, "fetch", &args).expect("fetch");
            let Value::Record(response) = response else {
                panic!("response")
            };
            let status = response
                .fields
                .iter()
                .find(|(n, _)| n == "status")
                .expect("status")
                .1
                .clone();
            assert!(
                [
                    200_u64, 201, 204, 301, 302, 304, 400, 401, 403, 404, 410, 429, 500, 502, 503, 504
                ]
                .iter()
                .any(|n| status == Value::Number((*n).into()))
            );
            let Value::List(headers) = &response.fields.iter().find(|(n, _)| n == "headers").expect("headers").1 else {
                panic!("headers")
            };
            for header in headers.iter() {
                let Value::Record(header) = header else {
                    panic!("header")
                };
                let Value::Text(name) = &header.fields.iter().find(|(n, _)| n == "name").expect("name").1 else {
                    panic!("name")
                };
                assert_eq!(name.as_ref(), name.to_ascii_lowercase());
            }
        }
        assert_ne!(
            handler.perform(&[], 0, "fresh_seed", &[]).expect("seed"),
            handler
                .perform(&[InvocationStep::Binding("child".into())], 0, "fresh_seed", &[])
                .expect("seed")
        );
    }

    pub(super) fn registry(program: &Program, bodies: &[(&str, Option<serde_json::Value>)]) -> crate::Registry {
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
                    crate::locked::LockedGoal {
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
        crate::Registry::of(goals)
    }

    #[test]
    fn p4o_r1_f1_composite_missing_given_keeps_call_across_attempts() {
        use velme_synth::{ChildRunner, Outcome, Session, SynthOptions, Task, synthesize};
        use velme_test_support::{goal_id, program};
        let source = "goal Read() -> Text?:\n    effects read\n    plan: \"Read.\"\n    examples:\n        - Read() == \"answer\"\n\ngoal Parent() -> Text?:\n    effects read\n    call:\n        result = Read()\n";
        let p = Arc::new(program(source));
        // Verify each child revision through its composite parent, so scheduler chaining is exercised on both attempts.
        struct Composite<'a> {
            program: &'a Arc<Program>,
            source: &'a str,
        }
        impl ChildRunner for Composite<'_> {
            fn run(
                &self,
                candidate: &velme_ir::ValidIr,
                inputs: Vec<Value>,
                effects: &VerificationEffects,
            ) -> Result<velme_check::Invocation, Vec<Diagnostic>> {
                let body = serde_json::to_value(candidate.goal()).expect("candidate")["body"].clone();
                let registry = registry(self.program, &[("Read", Some(body)), ("Parent", None)]);
                let options = options(self.program, &Options::default(), effects);
                crate::build::invoke_registry(
                    self.program,
                    goal_id(self.program, "Parent"),
                    self.source,
                    &registry,
                    &options,
                    inputs,
                )
                .map(|(mut invocation, _)| {
                    invocation.bindings.clear();
                    invocation
                })
            }
            fn admit(&self, _: &[velme_synth::TestInput]) -> Result<(), Diagnostic> {
                Ok(())
            }
        }
        let provider = velme_synth::Scripted::replies([
            json!({"body":{"kind":"effect","op":"read_text","args":[{"kind":"literal","type":{"t":"Text"},"value":"a"}]}}).to_string(),
            json!({"body":{"kind":"effect","op":"read_text","args":[{"kind":"literal","type":{"t":"Text"},"value":"b"}]}}).to_string(),
            json!({"body":{"kind":"literal","type":{"t":"Text"},"value":"answer"}}).to_string(),
        ]);
        let goal = goal_id(&p, "Read");
        let task = Task {
            program: &p,
            goal,
            source,
            contract_key: velme_ir::contract_key(&p, goal).expect("key"),
            synthesis_key: Fingerprint::of_bytes(b"attempts"),
            feedback: vec![],
        };
        let mut session = Session::new(SynthOptions {
            max_retries: 2,
            reply_format: velme_synth::ReplyFormat::IrJson,
            ..SynthOptions::default()
        });
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        let outcome = runtime.block_on(synthesize(
            &mut session,
            &provider,
            &task,
            &Composite { program: &p, source },
        ));
        assert!(
            matches!(outcome, Outcome::Built(_)),
            "calls: {}, {outcome:#?}",
            provider.calls()
        );
        assert_eq!(provider.calls(), 3);
        let requests = provider.requests();
        let feedback = serde_json::to_string(&requests[2]).expect("feedback");
        assert!(feedback.contains("Parent") && feedback.contains("Read"));
        assert!(
            feedback.contains(r#"read_text(\"a\")"#) && feedback.contains(r#"read_text(\"b\")"#),
            "{feedback}"
        );
    }

    #[test]
    fn ac_synth_81_p4o_r1_f7_e1_goldens_and_delayed_composite_scheduler() {
        use velme_test_support::{goal_id, program};
        assert_stable_generated_results();
        let mut handler = generated();
        // E1: V1's empty-bytes key and case 0, using each operation's own stream for args ["x"].
        handler.source = VerificationEffects::Generated {
            contract_key: Fingerprint::of_bytes(b""),
            case: 0,
            results: Arc::default(),
        };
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
        let source = "goal Mid(n: Number) -> Number:\n    effects random\n    plan: \"Draw a seed.\"\n\ngoal Parent(xs: List<Number>) -> List<Number>:\n    effects random\n    call:\n        result = for x in xs: Mid(x)\n";
        let program = Arc::new(program(source));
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
            let source_effects = VerificationEffects::Generated {
                contract_key: Fingerprint::of_bytes(b""),
                case: 0,
                results: Arc::default(),
            };
            let options = options(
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
                &options,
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

    #[test]
    fn given_is_exact_reusable_and_missing_calls_are_pasteable() {
        let answer = Value::list(vec![Value::text("z"), Value::text("a"), Value::text("a")]);
        let handler = GivenHandler(vec![EffectStub {
            op: "list_files".into(),
            args: vec![Value::text("x")],
            result: answer.clone(),
        }]);
        for ordinal in 0..3 {
            assert_eq!(
                handler
                    .perform(&[], ordinal, "list_files", &[Value::text("x")])
                    .expect("answer"),
                answer
            );
        }
        let argument = format!("{}\u{1b}\n\"", "x".repeat(1024));
        let error = handler
            .perform(&[], 0, "read_text", &[Value::text(&argument)])
            .expect_err("missing");
        let diagnostic = error.diagnostic("Read", Default::default());
        assert_eq!(diagnostic.code, velme_diagnostics::Code::EffectNotGiven);
        assert!(diagnostic.message.contains(&"x".repeat(1024)));
        assert!(diagnostic.message.contains("\\u{1b}\\n\\\""));
        let stopped = handler
            .perform_with_stop(&[], 0, "read_text", &[], &|| true)
            .result
            .expect_err("stop");
        assert_eq!(stopped.code(), velme_diagnostics::Code::RunLimitExceeded);
    }

    #[test]
    fn verification_resolves_all_nine_ceilings_and_enforces_result_sizes() {
        let config = crate::EffectConfig::ceilings();
        assert_eq!(config.limits.len(), 9);
        for (key, expected) in [
            ("read_max_bytes", 64 << 20),
            ("read_max_ops", 10000),
            ("fetch_max_bytes", 64 << 20),
            ("fetch_max_ops", 10000),
            ("fetch_timeout", 120000),
            ("fetch_max_wait", 3600000),
            ("fetch_retries", 5),
            ("write_max_files", 100000),
            ("write_max_bytes", 1 << 30),
        ] {
            assert_eq!(config.limits[key], expected);
        }
        let oversized = Value::text(&"x".repeat((64 << 20) + 1));
        for op in ["read_text", "fetch_text", "list_files", "fetch"] {
            let value = match op {
                "list_files" => Value::list(vec![oversized.clone()]),
                "fetch" => Value::record("HttpResponse", vec![("body".into(), oversized.clone())]),
                _ => oversized.clone(),
            };
            let error = sized(op, &[Value::text("x")], value).expect_err("cap");
            assert_eq!(error.code(), velme_diagnostics::Code::EffectFailed);
            assert!(error.diagnostic("Read", Default::default()).message.contains(
                if matches!(op, "read_text" | "list_files") {
                    "read_max_bytes"
                } else {
                    "fetch_max_bytes"
                }
            ));
        }
    }
}

#[cfg(test)]
mod wasm_tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
    use super::*;
    use crate::{Backend, Wasm, test_goal};
    use serde_json::json;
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
