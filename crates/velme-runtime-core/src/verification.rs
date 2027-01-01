//! Per-case verification effect sources. No filesystem, network, clock or random source is opened here.

use crate::clock::Watchdog;
use crate::lock::Pins;
use crate::locked::load;
use crate::sched::{GoalRun, Options, VerificationMeter, generated_outside, run_example_bindings};
use crate::store::ArtifactReader;
use crate::wave::WaveExecutor;
use crate::{EntryError, Registry};
use serde_json::json;
use std::sync::{Arc, Mutex};
use velme_builtins::effect::{
    EffectHandler, EffectOutcome, EffectStub, InvocationStep, StopCheck, effect_call as call,
};
use velme_builtins::execution::{Error, Failure};
use velme_builtins::{EFFECT_OPERATIONS, Number, Shape, Value, send};
use velme_check::{GoalChecks, Invocation, Membership, Refused, calls};
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::{decode_value, display_value, encode_value, validate_calls};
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
            let given = self
                .0
                .iter()
                .find(|s| s.op == op && given_args_match(op, &s.args, args));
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

fn given_args_match(op: &str, supplied: &[Value], args: &[Value]) -> bool {
    match (op, supplied, args) {
        ("fetch" | "fetch_text", [Value::Text(supplied)], [Value::Text(url)]) => {
            crate::fetch::fixture_request_identity(supplied) == crate::fetch::fixture_request_identity(url)
        }
        _ => supplied == args,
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
                encode_value(v).ok().and_then(|s| {
                    velme_ir::from_json_str::<serde_json::Value>(
                        &s,
                        velme_ir::ReservedKeys::for_language(self.program.version()),
                    )
                    .ok()
                })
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

#[derive(Debug)]
struct Observed(Arc<dyn EffectHandler>, crate::trust::Observations);

impl EffectHandler for Observed {
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        op: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        self.1.effect(op, "stubbed");
        self.0.perform_with_stop(path, ordinal, op, args, stopped)
    }
}

/// Creates run options for verification with synthetic effects and isolated publication.
pub fn options(program: &Arc<Program>, original: &Options, source: &VerificationEffects) -> Options {
    let mut options = original.clone();
    let (source, trace) = match source {
        VerificationEffects::Send { source, trace, .. } => {
            options.jobs = 1;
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
        VerificationEffects::Send { .. } => Arc::new(GivenHandler(Vec::new())),
    };
    if let Some(trace) = trace {
        handler = Arc::new(SendHandler {
            other: handler,
            given: matches!(source, VerificationEffects::Given(_)),
            trace,
        });
    }
    if let Some(log) = &original.evidence {
        handler = Arc::new(Observed(handler, log.clone()));
    }
    options.effects = handler;
    options.effect_limits = crate::effects::EffectLimits::ceilings();
    options.writes = None;
    options.live_send = None;
    options.preview_send_limit = None;
    options.leaf = Arc::new(crate::leaf::Interpreter);
    options
}

/// Checks source examples for contradictions (R-CHK-17), using any current locked children. An unavailable lock
/// or callee leaves its bindings unbound. This wrapper reports source diagnostics only.
#[allow(clippy::too_many_arguments)]
pub fn example_contradictions<E: WaveExecutor>(
    executor: &Arc<E>,
    program: &Arc<Program>,
    source: &str,
    file: &str,
    lock: Option<&Pins>,
    store: &dyn ArtifactReader,
    run: &Options,
    command: Option<&Arc<Watchdog>>,
) -> Vec<Diagnostic> {
    example_contradictions_by_goal(
        executor,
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
/// Checks example contradictions and keeps each diagnostic associated with its goal.
pub fn example_contradictions_by_goal<E: WaveExecutor>(
    executor: &Arc<E>,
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
                let start = run.timing_clock.now();
                let loaded = program
                    .goals
                    .iter()
                    .enumerate()
                    .filter_map(|(index, goal)| {
                        let id = GoalId(index);
                        match load(program, id, file, lock?, store) {
                            Ok(locked) => {
                                if command.is_some() {
                                    loads.versions.insert(id, locked.manifest.compiler_version.clone());
                                }
                                Some(Ok((id, locked)))
                            }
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
                loads.time += run.timing_clock.now().saturating_sub(start);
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
            let options = options(program, run, &effects);
            let watchdog = command.map(|command| Watchdog::within(&options, command));
            let values = run_example_bindings(
                executor,
                program,
                id,
                source,
                registry,
                example.args.clone(),
                options,
                ir.clone(),
                watchdog.clone(),
            );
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
/// Example preflight results and the time spent checking them.
pub struct PreflightLoads {
    /// Validated manifests retained on a mutant preflight failure (D-347).
    pub versions: std::collections::BTreeMap<GoalId, String>,
    /// Time spent in the example preflight.
    pub time: std::time::Duration,
    /// Contradictions with their owning goal IDs.
    pub failures: Vec<(GoalId, Diagnostic)>,
}

/// Converts a scheduled run into the observation consumed by checks.
pub fn verification_invocation<T: Send>(
    program: &Program,
    goal: GoalId,
    run: impl FnOnce() -> Result<(GoalRun, T), Vec<Diagnostic>> + Send,
) -> Result<(Invocation, T), Vec<Diagnostic>> {
    let internal = || vec![Diagnostic::internal_error()];
    let (run, extra) = run()?;
    let result = run.result()?;
    // One value per name, in the order the checks' scope has them (`Goal::names`): a block's name is its taken arm's
    // line, or `nothing` when no arm ran (R-GOAL-28, R-RUN-29); a `for` binding's, the list (R-RUN-30).
    let target = program.goals.get(goal.0).ok_or_else(internal)?;
    if run.bindings.len() != target.names().count() {
        return Err(internal());
    }
    Ok((
        Invocation {
            inputs: run.inputs.iter().map(|(_, v)| v.clone()).collect(),
            bindings: run.bindings.clone(),
            result,
            fuel: run.fuel,
            memory: run.memory,
        },
        extra,
    ))
}

/// Runs a verification input through the supplied wave executor with only synthetic effects.
#[allow(clippy::too_many_arguments)]
pub fn verify_run<E: WaveExecutor>(
    executor: &Arc<E>,
    program: &Arc<Program>,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    original: &Options,
    inputs: Vec<Value>,
    effects: &VerificationEffects,
) -> Result<(Invocation, Option<velme_synth::CheckMeter>), Vec<Diagnostic>> {
    let options = options(program, original, effects);
    invoke_registry(executor, program, goal, source, registry, &options, inputs).and_then(check_meter)
}

/// Carries the shared run budget into the verification checks.
pub fn check_meter(
    (invocation, meter): (Invocation, VerificationMeter),
) -> Result<(Invocation, Option<velme_synth::CheckMeter>), Vec<Diagnostic>> {
    let interrupt = meter.interrupt().ok_or_else(|| vec![Diagnostic::internal_error()])?;
    Ok((
        invocation,
        Some(velme_synth::CheckMeter {
            interrupt,
            charge: Box::new(move |fuel, checks_passed| meter.finish_root_checks(fuel, checks_passed)),
        }),
    ))
}

/// Applies the scheduler’s input membership and fuel limits before synthesis.
pub fn admit(
    program: &Program,
    source: &str,
    goal: GoalId,
    inputs: &[velme_synth::TestInput],
    options: &Options,
) -> Result<(), Diagnostic> {
    let target = program.goals.get(goal.0).ok_or_else(Diagnostic::internal_error)?;
    let membership = Membership::new(program, source)?;
    // Watched like the scheduler's entry walk, so a pow-heavy predicate ends in `VL0603` (D-168).
    let watchdog = Arc::new(Watchdog::start(options));
    for test in inputs {
        let budget = velme_interp::Budget::new(crate::leaf::limits(target)).watched(Some(watchdog.interrupt()));
        let (walked, _) = membership.inputs(target, &test.args, budget);
        let refusal = match walked {
            Err((_, Refused::Outside(outside))) => generated_outside(&outside),
            Err((param, refused)) => refused.input_diagnostic(target, param),
            Ok(_) => continue,
        };
        let plain = target
            .params
            .iter()
            .zip(&test.args)
            .map(|(param, value)| {
                let value = velme_ir::encode_value(value)
                    .ok()
                    .and_then(|json| {
                        velme_ir::from_json_str::<serde_json::Value>(
                            &json,
                            velme_ir::ReservedKeys::for_language(program.version()),
                        )
                        .ok()
                    })
                    .ok_or_else(Diagnostic::internal_error)?;
                Ok((param.name.clone(), value))
            })
            .collect::<Result<serde_json::Map<_, _>, Diagnostic>>()?;
        let plain = velme_ir::to_canonical_string(&serde_json::Value::Object(plain))
            .map_err(|_| Diagnostic::internal_error())?;
        return Err(refusal.with_note(format!("input: {plain}")));
    }
    Ok(())
}

/// One invocation of `goal` on `inputs` through the scheduler, with the artifacts of `registry` for it and its children, its
/// checks left to the caller: how verification runs a goal, in `velme build` and `velme test` alike (`compiler/22`
/// R-SYNTH-14, D-98, D-107).
pub fn invoke_registry<E: WaveExecutor>(
    executor: &Arc<E>,
    program: &Program,
    goal: GoalId,
    source: &str,
    registry: &Registry,
    options: &Options,
    inputs: Vec<Value>,
) -> Result<(Invocation, VerificationMeter), Vec<Diagnostic>> {
    verification_invocation(program, goal, || {
        Ok(crate::sched::run_goal_metered(
            executor,
            program,
            goal,
            source,
            registry,
            inputs,
            options.clone(),
        ))
    })
    .and_then(|(invocation, meter)| {
        meter
            .map(|meter| (invocation, meter))
            .ok_or_else(|| vec![Diagnostic::internal_error()])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use velme_ir::Fingerprint;

    fn test_options() -> Options {
        #[derive(Debug)]
        struct Fixed;
        impl crate::clock::Clock for Fixed {
            fn now(&self) -> std::time::Duration {
                std::time::Duration::ZERO
            }
        }
        Options::new(Arc::new(Fixed), Arc::new(Fixed), Arc::new(velme_synth::SystemWallClock))
    }

    #[test]
    fn nested_send_fixture_does_not_reuse_the_live_handler() {
        let program = Arc::new(velme_test_support::program(
            "goal Draw() -> Text:\n    plan: \"Draw.\"\n",
        ));
        let send = |source| VerificationEffects::Send {
            source: Box::new(source),
            trace: Arc::default(),
            index: 0,
        };
        let mut original = test_options();
        original.effects = Arc::new(GivenHandler(vec![EffectStub {
            op: "fresh_seed".to_owned(),
            args: Vec::new(),
            result: Value::Number(Number::from(42_i64)),
        }]));
        assert!(original.effects.perform(&[], 0, "fresh_seed", &[]).is_ok());
        let fixture = send(send(VerificationEffects::Given(Vec::new())));
        let options = options(&program, &original, &fixture);
        let outcome = options.effects.perform_with_stop(&[], 0, "fresh_seed", &[], &|| false);
        assert!(outcome.result.is_err());
    }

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
            let _options = options(&shared, &test_options(), &handler.source);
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
                let options = options(self.program, &test_options(), effects);
                invoke_registry(
                    &Arc::new(crate::wave::SerialWaveExecutor),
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
        use crate::wave::WaveExecutor;
        let outcome = crate::wave::SerialWaveExecutor
            .run(
                1,
                synthesize(&mut session, &provider, &task, &Composite { program: &p, source }),
            )
            .expect("scripted synthesis completes without waiting");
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
    fn generated_effects_are_stable_in_serial_composite_waves() {
        use velme_test_support::{goal_id, program};
        assert_stable_generated_results();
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
        for jobs in [1, 4] {
            let source_effects = VerificationEffects::Generated {
                contract_key: Fingerprint::of_bytes(b""),
                case: 0,
                results: Arc::default(),
            };
            let options = options(&program, &Options { jobs, ..test_options() }, &source_effects);
            let (invocation, _) = invoke_registry(
                &Arc::new(crate::wave::SerialWaveExecutor),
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
