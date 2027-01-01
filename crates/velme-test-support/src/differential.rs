//! The differential harness (`runtime/31` R-SBX-15, `delivery/51` §2, D-118): a leaf goal body run on the interpreter
//! and on WASM through the runtime's seam, which must give the same value or the same full diagnostic (code, message
//! and notes), and the same fuel and memory, with no run near a quarter of its Wasmtime fuel backstop, at its limits
//! or at the figures it spent. The corpus is the golden IR, the examples and the goals of [`crate::generate`].

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_builtins::execution::{Error, Failure};

use velme_builtins::Value;
use velme_builtins::execution::{Interrupt, Limits, Spent};
use velme_check::calls;
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::{CallNode, Goal, Origin, Request, ReservedKeys, ValidIr, decode_str, encode_value, from_json_str};
/// The shared WASM backend used by differential callers.
pub use velme_runtime::Wasm;
use velme_runtime::{Backend, Collecting, Policy, RecordPolicy, eval_leaf};
use velme_sema::hir::{GoalId, Program};
use velme_wasm::backstop_fuel;

use crate::{example_cases, goal_id, program, read, repo, valid_ir};

/// The pure examples, each with where the hand-written IR of its goals is: a directory of `<Goal>.json`, or one file. The
/// one list, which every suite that runs the examples' IR reads.
pub const EXAMPLES: [(&str, &str); 18] = [
    ("examples/beginner/add.velme", "tests/fixtures/run/add.json"),
    ("examples/beginner/hello.velme", "tests/fixtures/run/hello.ir"),
    ("examples/beginner/find_badge.velme", "tests/fixtures/run/find_badge.ir"),
    (
        "examples/beginner/double_then_add_one.velme",
        "tests/fixtures/run/double_then_add_one.ir",
    ),
    (
        "examples/intermediate/player_summary.velme",
        "tests/fixtures/run/player_summary.ir",
    ),
    (
        "examples/games/level_summary.velme",
        "tests/fixtures/run/level_summary.ir",
    ),
    (
        "examples/professional/order_total.velme",
        "tests/fixtures/run/order_total.ir",
    ),
    (
        "examples/professional/loan_payment.velme",
        "tests/fixtures/run/loan_payment.ir",
    ),
    ("examples/professional/pricing.velme", "tests/fixtures/run/pricing.ir"),
    (
        "examples/professional/eligibility.velme",
        "tests/fixtures/run/eligibility.ir",
    ),
    (
        "examples/professional/csv_report.velme",
        "tests/fixtures/run/csv_report.ir",
    ),
    (
        "examples/workshop/registration.velme",
        "tests/fixtures/run/registration.ir",
    ),
    // The playground state demos (RFC 0008 §7, D-305, D-307), re-blessed like every other example.
    ("examples/playground/cart.velme", "tests/fixtures/run/cart.ir"),
    ("examples/playground/form.velme", "tests/fixtures/run/form.ir"),
    ("examples/shell/layout.velme", "tests/fixtures/run/layout.ir"),
    ("examples/shell/panel.velme", "tests/fixtures/run/panel.ir"),
    ("examples/shell/selection.velme", "tests/fixtures/run/selection.ir"),
    ("examples/shell/settings.velme", "tests/fixtures/run/settings.ir"),
];

/// The probe programs of `examples/probe/` (P5), each with where its hand-written IR is. They declare effects, which the
/// suites that read [`EXAMPLES`] run without a handler, so they have their own list: the examples test of `velme-cli`
/// builds and tests both.
pub const PROBES: [(&str, &str); 13] = [
    (
        "examples/probe/renewals_date/renewals_date.velme",
        "tests/fixtures/run/probe_renewals_date.ir",
    ),
    (
        "examples/probe/invoice_due/invoice_due.velme",
        "tests/fixtures/run/probe_invoice_due.ir",
    ),
    (
        "examples/probe/expenses_text/expenses_text.velme",
        "tests/fixtures/run/probe_expenses_text.ir",
    ),
    (
        "examples/probe/gradebook_text/gradebook_text.velme",
        "tests/fixtures/run/probe_gradebook_text.ir",
    ),
    (
        "examples/probe/renewals_text/renewals_text.velme",
        "tests/fixtures/run/probe_renewals_text.ir",
    ),
    (
        "examples/probe/bom_rollup_map/bom_rollup_map.velme",
        "tests/fixtures/run/probe_bom_rollup_map.ir",
    ),
    (
        "examples/probe/customer_totals/customer_totals.velme",
        "tests/fixtures/run/probe_customer_totals.ir",
    ),
    (
        "examples/probe/invoices/invoices.velme",
        "tests/fixtures/run/probe_invoices.ir",
    ),
    (
        "examples/probe/bom_rollup/bom_rollup.velme",
        "tests/fixtures/run/probe_bom_rollup.ir",
    ),
    (
        "examples/probe/expenses/expenses.velme",
        "tests/fixtures/run/probe_expenses.ir",
    ),
    (
        "examples/probe/gradebook/gradebook.velme",
        "tests/fixtures/run/probe_gradebook.ir",
    ),
    (
        "examples/probe/renewals/renewals.velme",
        "tests/fixtures/run/probe_renewals.ir",
    ),
    (
        "examples/probe/price_alert/price_alert.velme",
        "tests/fixtures/run/probe_price_alert.ir",
    ),
];

/// One leaf goal of the corpus and the inputs it is run on.
pub struct Leaf {
    /// Where its IR is, for messages.
    pub name: String,
    /// The checked program it is a goal of.
    pub program: Program,
    /// The goal.
    pub goal: GoalId,
    /// Its IR, validated.
    pub ir: ValidIr,
    /// Each case's inputs, one per input in declared order.
    pub cases: Vec<Vec<Value>>,
}

/// The `.json` files of `path`, or `path` itself if it is one, in name order.
pub fn documents(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        return vec![path.to_owned()];
    }
    let mut files: Vec<_> = std::fs::read_dir(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    files
}

/// Every leaf of the golden IR, on the cases of `tests/golden/ir/run/`, and every leaf of the examples, on its
/// `examples:`. A composite goal's tail is the interpreter's (R-SBX-17), so only leaves are here.
pub fn corpus() -> Vec<Leaf> {
    let mut leaves = Vec::new();
    let text = read(&repo("tests/golden/ir/goals.velme"));
    let golden = program(&text);
    for path in documents(&repo("tests/golden/ir/accept")) {
        let document = read(&path);
        let parsed: Goal = from_json_str(&document, ReservedKeys::Ordinary).expect("an IR document");
        let id = goal_id(&golden, &parsed.goal);
        if !calls(&golden, id).expect("a checked goal").is_empty() {
            continue;
        }
        let file = path.file_name().and_then(|n| n.to_str()).expect("a file name");
        let cases: serde_json::Value = from_json_str(
            &read(&repo(&format!("tests/golden/ir/run/{file}"))),
            ReservedKeys::Ordinary,
        )
        .expect("the golden cases");
        let params = &golden.goals[id.0].params;
        let cases = cases
            .as_array()
            .expect("a list of cases")
            .iter()
            .map(|case| {
                params
                    .iter()
                    .map(|p| decode_str(&case["inputs"][&p.name].to_string(), &p.ty, &golden).expect("decodes"))
                    .collect()
            })
            .collect();
        leaves.push(Leaf {
            name: path.display().to_string(),
            program: golden.clone(),
            goal: id,
            ir: valid_ir(&golden, &document),
            cases,
        });
    }
    for (source, ir) in EXAMPLES {
        let text = read(&repo(source));
        let checked = program(&text);
        for path in documents(&repo(ir)) {
            let document = read(&path);
            let parsed: Goal = from_json_str(&document, ReservedKeys::Ordinary).expect("an IR document");
            let id = goal_id(&checked, &parsed.goal);
            if !calls(&checked, id).expect("a checked goal").is_empty() {
                continue;
            }
            let cases = example_cases(&checked, &text, id)
                .into_iter()
                .map(|(inputs, _)| inputs)
                .collect();
            leaves.push(Leaf {
                name: format!("{source}: {}", parsed.goal),
                program: checked.clone(),
                goal: id,
                ir: valid_ir(&checked, &document),
                cases,
            });
        }
    }
    leaves
}

/// What a leaf body gave on one backend: its value or its failure's full diagnostic, and the fuel and memory spent.
pub type Outcome = (Result<Value, Diagnostic>, Spent);

/// The leaf `goal` of `program`, whose IR is `ir`, run on `inputs` within `limits` on both backends: the outcome if
/// they are the same, value and diagnostic and fuel and memory, and the WASM run came nowhere near its backstops;
/// otherwise what differs.
pub fn compare(
    wasm: &Arc<Wasm>,
    program: &Program,
    goal: GoalId,
    ir: &ValidIr,
    inputs: &[Value],
    limits: Limits,
) -> Result<Outcome, String> {
    let target = &program.goals[goal.0];
    let interpreted_log = Arc::new(RecordingEffects::default());
    let compiled_log = Arc::new(RecordingEffects::default());
    // What each run collects, as the scheduler collects it, under every policy (AC-SBX-17, AC-SBX-18).
    let interpreted_handler = collecting(&interpreted_log);
    let compiled_handler = collecting(&compiled_log);
    let path = vec![InvocationStep::Binding("leaf".into()), InvocationStep::Index(3)];
    let (interpreted, compiled) = if ir.goal().effects.is_empty() {
        let on = |backend: &Backend| eval_leaf(backend, target, ir, inputs.to_vec(), limits, None);
        (on(&Backend::Interp), on(&Backend::Wasm(Arc::clone(wasm))))
    } else {
        let (value, spent) = velme_interp::run_measured_with_effects(
            ir,
            inputs.to_vec(),
            Vec::new(),
            velme_interp::Budget::new(limits),
            Some(&*interpreted_handler),
            &path,
        );
        let interpreted = (value.map_err(|f| f.diagnostic(&target.name, target.span)), spent);
        let run = wasm
            .run_with_effects(
                ir,
                inputs,
                limits,
                &Interrupt::new(|| false),
                (Some(compiled_handler.clone()), path.clone()),
            )
            .map_err(|e| format!("wasm didn't run it: {e:?}"))?;
        let compiled = (
            run.result.map_err(|f| f.diagnostic(&target.name, target.span)),
            run.spent,
        );
        (interpreted, compiled)
    };
    if interpreted_log.log() != compiled_log.log() {
        return Err(format!(
            "effect logs differ: {:?} vs {:?}",
            interpreted_log.log(),
            compiled_log.log()
        ));
    }
    // The `effects[]` each run collected, rendered under each policy: failure events and the calls that made no event
    // included (D-205 (29)).
    let (interpreted_events, compiled_events) = (rendered(&interpreted_handler), rendered(&compiled_handler));
    if interpreted_events != compiled_events {
        return Err(format!(
            "effects[] differ: {interpreted_events:?} vs {compiled_events:?}"
        ));
    }
    let shown = |(result, spent): &Outcome| {
        let result = match result {
            Ok(value) => encode_value(value).unwrap_or_else(|_| format!("{value:?}")),
            Err(diagnostic) => format!("{diagnostic:?}"),
        };
        format!("{result} (fuel {}, memory {})", spent.fuel, spent.memory)
    };
    // Record equality ignores JSON keys, so the encoded results are compared too (P16c).
    let wire = |(result, _): &Outcome| result.as_ref().ok().map(|value| encode_value(value).ok());
    if interpreted != compiled || wire(&interpreted) != wire(&compiled) {
        return Err(format!("interp: {}\n  wasm: {}", shown(&interpreted), shown(&compiled)));
    }
    let run = wasm
        .run_with_effects(
            ir,
            inputs,
            limits,
            &Interrupt::new(|| false),
            (Some(Arc::new(RecordingEffects::default())), path),
        )
        .map_err(|unrun| format!("wasm didn't run it: {unrun:?}"))?;
    if run.backstop.is_some() || !run.wasmtime_fuel.within_a_quarter() {
        return Err(format!("the backstops: {:?}, {:?}", run.backstop, run.wasmtime_fuel));
    }
    // Terminal sizing can use initial fuel it never charges; paid work is already covered by K (D-234).
    let spent = backstop_fuel(run.spent.fuel, run.spent.memory)
        .saturating_add(run.wasmtime_fuel.map_allowance)
        .saturating_add(run.wasmtime_fuel.terminal_scan_work);
    if run.wasmtime_fuel.used > spent / 4 {
        return Err(format!(
            "{:?} over a quarter of {spent}, the backstop of {:?}",
            run.wasmtime_fuel, run.spent
        ));
    }
    Ok(interpreted)
}

/// [`compare`] at the system limits, then with one unit of fuel and one byte of memory less than that run spent,
/// so each deterministic limit stops both backends at the same point with the same figures (INV-3, D-118): the run
/// one unit of fuel short fails with `VL0601`, the one a byte of memory short with `VL0604`. The outcome within the
/// system limits, if all agree.
pub fn differential(
    wasm: &Arc<Wasm>,
    program: &Program,
    goal: GoalId,
    ir: &ValidIr,
    inputs: &[Value],
) -> Result<Outcome, String> {
    let outcome = compare(wasm, program, goal, ir, inputs, Limits::SYSTEM)?;
    let spent = outcome.1;
    let short = [
        spent
            .fuel
            .checked_sub(1)
            .map(|fuel| (Limits { fuel, ..Limits::SYSTEM }, Code::BudgetExceeded)),
        spent.memory.checked_sub(1).map(|memory| {
            let limits = Limits {
                memory,
                ..Limits::SYSTEM
            };
            (limits, Code::MemoryLimitExceeded)
        }),
    ];
    for (limits, code) in short.into_iter().flatten() {
        let (result, _) =
            compare(wasm, program, goal, ir, inputs, limits).map_err(|e| format!("within {limits:?}: {e}"))?;
        match result {
            Err(diagnostic) if diagnostic.code == code => {}
            other => return Err(format!("within {limits:?}: expected {code:?}, got {other:?}")),
        }
    }
    Ok(outcome)
}

/// Every IR `text` validates to, against each goal of `program` and each origin: the replay of the `validate` fuzz
/// target (AC-IR-06). `composite` is the call section of `BuildPlayerSummary`, the one composite goal of the golden
/// program, so its joined and compared calls are exercised too; the other goals have none.
pub fn validated<'a>(
    program: &'a Program,
    composite: &'a [CallNode],
    text: &'a str,
) -> impl Iterator<Item = ValidIr> + 'a {
    program.goals.iter().enumerate().flat_map(move |(goal, declared)| {
        let calls = if declared.name == "BuildPlayerSummary" {
            composite
        } else {
            &[]
        };
        [Origin::Candidate, Origin::Complete]
            .into_iter()
            .filter_map(move |origin| {
                let request = Request {
                    program,
                    goal: GoalId(goal),
                    calls,
                    origin,
                };
                velme_ir::validate(text, &request).ok()
            })
    })
}

/// A deterministic effect call, including the outcome before backend result charging.
pub type EffectCall = (Vec<InvocationStep>, u64, String, Vec<Value>, Result<Value, Failure>);

/// A collecting wrapper round `log` that keeps events under `full`, `digest` and `none`.
pub fn collecting(log: &Arc<RecordingEffects>) -> Arc<Collecting> {
    let policies = [Policy::Full, Policy::Digest, Policy::None]
        .map(|p| RecordPolicy { read: p, fetch: p })
        .to_vec();
    Arc::new(Collecting::new(log.clone(), policies))
}

/// The `effects[]` JSON `handler` collected, under each policy in the order of [`collecting`].
pub fn rendered(handler: &Collecting) -> Vec<Vec<serde_json::Value>> {
    handler
        .events()
        .iter()
        .map(|events| events.iter().map(|e| e.to_json().expect("an event encodes")).collect())
        .collect()
}

/// Offline differential source keyed on ordinal, operation and canonical arguments (D-204).
#[derive(Debug, Default)]
pub struct RecordingEffects {
    calls: Mutex<Vec<EffectCall>>,
}

impl RecordingEffects {
    /// The calls in evaluation order, including failures.
    pub fn log(&self) -> Vec<EffectCall> {
        self.calls.lock().expect("effect log").clone()
    }
}

impl EffectHandler for RecordingEffects {
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        op: &str,
        args: &[Value],
        _: &StopCheck<'_>,
    ) -> EffectOutcome {
        let key = format!("{ordinal}:{op}:{args:?}");
        let selector = args
            .first()
            .and_then(|v| {
                if let Value::Text(s) = v {
                    s.strip_prefix("case:")?.parse::<u8>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let text = || Value::text(if selector == 5 { "" } else { &key });
        let result = match selector {
            1 => Err(Error::effect_failed(op, &key, "injected transport failure", None).into()),
            2 => Err(Error::out_of_scope(op, &key, "injected floor refusal", None).into()),
            3 => Err(Error::RunStopped.into()),
            6 => Err(Error::EffectLimitExceeded {
                cap_ms: 1,
                ceiling: "1ms".into(),
            }
            .into()),
            7 => Err(Error::EffectUnavailable { operation: op.into() }.into()),
            4 if matches!(op, "read_text" | "fetch_text") => Ok(Value::Nothing),
            _ => Ok(match op {
                "now_ms" | "fresh_seed" => Value::Number(ordinal.saturating_add(7).into()),
                "today" => Value::Date(velme_builtins::Date::from_day_number(0).expect("epoch date")),
                "list_files" if selector == 5 => Value::list(vec![Value::text("x"); 8192]),
                "list_files" => Value::list(vec![text(), Value::text("héllo")]),
                "fetch" => Value::record(
                    "HttpResponse",
                    vec![
                        ("status".into(), Value::Number(200_i64.into())),
                        (
                            "headers".into(),
                            Value::list(vec![Value::record(
                                "HttpHeader",
                                vec![("name".into(), Value::text("x-test")), ("value".into(), text())],
                            )]),
                        ),
                        (
                            "body".into(),
                            if selector == 5 {
                                Value::text(&"x".repeat(65536))
                            } else {
                                text()
                            },
                        ),
                    ],
                ),
                _ if selector == 5 => Value::text(&"x".repeat(65536)),
                _ => text(),
            }),
        };
        self.calls
            .lock()
            .expect("effect log")
            .push((path.to_vec(), ordinal, op.into(), args.to_vec(), result.clone()));
        EffectOutcome {
            result,
            retries: 0,
            proxied: false,
        }
    }
}

/// A shared WASM backend for differential tests in crates below the runtime.
pub fn effect_backend() -> Arc<Wasm> {
    Arc::new(Wasm::new(None))
}

/// Production floor checks without giving a backend crate a dependency on the runtime.
pub fn real_effect_handler() -> Arc<dyn velme_builtins::effect::EffectHandler> {
    Arc::new(velme_runtime::RealEffectHandler::new(
        Arc::new(velme_runtime::Grants::new(
            velme_runtime::EffectConfig::default(),
            ".".into(),
        )),
        0,
        0,
    ))
}

/// Interpreter-side effect metering for ABI boundary tests in the WASM crate.
pub fn interpreted_effects(
    ir: &ValidIr,
    handler: &dyn velme_builtins::effect::EffectHandler,
) -> (Result<Value, velme_builtins::execution::Failure>, Spent) {
    velme_interp::run_measured_with_effects(
        ir,
        Vec::new(),
        Vec::new(),
        velme_interp::Budget::new(Limits::SYSTEM),
        Some(handler),
        &[],
    )
}

/// [`interpreted_effects`] within `limits` and at the invocation `path`.
pub fn interpreted_within(
    ir: &ValidIr,
    handler: &dyn velme_builtins::effect::EffectHandler,
    limits: Limits,
    path: &[InvocationStep],
) -> (Result<Value, velme_builtins::execution::Failure>, Spent) {
    velme_interp::run_measured_with_effects(
        ir,
        Vec::new(),
        Vec::new(),
        velme_interp::Budget::new(limits),
        Some(handler),
        path,
    )
}

pub use velme_runtime::Policy as EventPolicy;
