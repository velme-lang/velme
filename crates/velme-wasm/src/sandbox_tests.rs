//! The sandbox on emitted modules and on modules no emitter makes (`runtime/31` §5-§7, §10): what a leaf gives on
//! WASM, the whitelist, the limits and their backstops, the order a trap is read in, and the cache. The comparison
//! with the interpreter over the whole corpus is the differential suite's (R-SBX-15).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use velme_builtins::execution::{Error, Failure, Interrupt, Limits};
use velme_builtins::limits::{MAX_FUEL, MAX_LIST_SIZE, MAX_MEMORY, MAX_RECURSION_DEPTH, SCRATCH_STACK_BYTES};
use velme_builtins::{BUILTINS_VERSION, Number, TEXT_BLOCK_BYTES, Value};
use velme_diagnostics::{Code, Span};
use velme_ir::limits::{MAX_COLLECTION_NESTING, MAX_DEPTH};
use velme_ir::{Goal, IR_VERSION, ReservedKeys, decode_str, encode_value, from_json_str};
use velme_test_support::calls;
use velme_test_support::{example_cases, goal_id, interpret, program, read, repo, valid_ir};
use wasm_encoder::BlockType::Empty;
use wasm_encoder::{EntityType, ImportSection, Instruction as I, TypeSection};

use crate::abi::{self, Import, RESULT, Reason};
use crate::cache::Refused;
#[cfg(unix)]
use crate::cache::Unusable;
use crate::code::{Assembly, Func, G_DEPTH, G_FUEL, G_REASON, V, mem};
use crate::kept::{Lru, MAX_KEPT, MAX_KEPT_BYTES};
use crate::runtime::{self, Rt};
use crate::sandbox::{BYTE_INSTRUCTIONS, MEMORY_MOVES, SUM_ITEM_INSTRUCTIONS, list_error, memory_limit};
use crate::tests::{
    EVERYTHING, EXAMPLES, binary, builtin, collection, document, documents, everything, field, input, item, local,
    nothing_goal, number, unary,
};
use crate::{
    Backstop, CacheDir, EmitError, FUEL_ALLOWANCE, FUEL_FACTOR, LoadError, MAX_WASM_RUNS, MEMORY_FACTOR, Module,
    Modules, Program, Run, Sandbox, UNIT_INSTRUCTIONS, backstop_fuel, emit,
};

/// A watchdog that never stops the run.
pub(super) fn unwatched() -> Interrupt {
    Interrupt::new(|| false)
}

pub(super) fn sandbox() -> Sandbox {
    Sandbox::new(None).expect("a sandbox")
}

/// `dir` as the cache of a project that is this crate's directory, which no scratch directory is inside (T-11).
fn cache_dir(dir: &Path) -> CacheDir {
    CacheDir::new(dir.to_path_buf(), Path::new(env!("CARGO_MANIFEST_DIR"))).expect("outside the project")
}

/// A goal `G` of the given signature, written as `x: Number, y: Number -> Number`, with `body`; `types` are the
/// IR's record types.
fn goal(signature: &str, types: &str, body: &str) -> Module {
    let (params, output) = signature.split_once("->").expect("a signature");
    let declared = "type Item:\n    k: Number\n    name: Text\n\ntype Tag:\n    name: Text?\n    items: List<Item>\n";
    let source = format!(
        "language: velme/0.3\n\n{declared}\ngoal G({}) -> {}:\n    plan: \"x\"\n",
        params.trim(),
        output.trim()
    );
    let inputs: Vec<String> = params
        .split(", ")
        .map(|param| {
            let (name, ty) = param.split_once(':').expect("a parameter");
            format!(r#"["{}", {}]"#, name.trim(), ty_ir(ty))
        })
        .collect();
    let ir = format!(
        r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "G", "types": {{{types}}},
            "domains": {{}}, "inputs": [{}], "output": {}, "body": {body}}}"#,
        inputs.join(", "),
        ty_ir(output)
    );
    emit(&valid_ir(&program(&source), &ir)).expect("a module")
}

/// A type as the IR writes it.
fn ty_ir(ty: &str) -> String {
    let ty = ty.trim();
    if let Some(inner) = ty.strip_suffix('?') {
        return format!(r#"{{"t": "Optional", "of": {}}}"#, ty_ir(inner));
    }
    if let Some(inner) = ty.strip_prefix("List<").and_then(|rest| rest.strip_suffix('>')) {
        return format!(r#"{{"t": "List", "of": {}}}"#, ty_ir(inner));
    }
    match ty {
        "Number" | "Text" | "Boolean" | "Nothing" => format!(r#"{{"t": "{ty}"}}"#),
        name => format!(r#"{{"t": "Record", "name": "{name}"}}"#),
    }
}

const ITEM: &str = r#""Item": {"fields": [["k", {"t": "Number"}], ["name", {"t": "Text"}]]}"#;
const TAG: &str = r#""Tag": {"fields": [["name", {"t": "Optional", "of": {"t": "Text"}}],
    ["items", {"t": "List", "of": {"t": "Record", "name": "Item"}}]]}"#;

fn num(n: i64) -> Value {
    Value::Number(n.into())
}

pub(super) fn run(module: &Module, inputs: &[Value], limits: Limits) -> Run {
    sandbox().load(module).expect("loads").run(inputs, limits, &unwatched())
}

/// A module with the whole interface of an emitted one (R-SBX-03) whose `velme_run` is `body`, which leaves an
/// `i32`: what the emitter never makes.
fn hostile(body: impl FnOnce(&mut Func)) -> Vec<u8> {
    let mut assembly = Assembly::default();
    runtime::define(&mut assembly);
    let mut f = Func::new(&[V::I32], &[V::I32]);
    body(&mut f);
    let run = assembly.push(f);
    assembly.finish(&[], Rt::Alloc.index(), run).expect("a module")
}

/// Runs the hostile module `bytes` as if it were the goal `like`, on `inputs`.
fn run_hostile(bytes: &[u8], like: &Module, inputs: &[Value], limits: Limits) -> Run {
    let program = sandbox().load_bytes(bytes, like).expect("loads");
    program.run(inputs, limits, &unwatched())
}

fn internal() -> Result<Value, Failure> {
    Err(velme_builtins::Error::Internal.into())
}

/// A directory of this test's own, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("velme-wasm-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The cached files of `dir`.
fn cached_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries.map(|entry| entry.expect("an entry").path()).collect();
    files.sort();
    files
}

// ---- the corpus ----

/// Each golden leaf on the cases of `tests/golden/ir/run/`, against what the interpreter's own snapshot of those
/// cases holds, fuel and memory included; and each leaf of the examples on its `examples`. No run comes near its
/// backstop.
#[test]
fn r_sbx_15_golden_and_example_leaves_give_their_outputs_on_wasm() {
    let sandbox = sandbox();
    let limits = Limits::SYSTEM;
    let quarter = |name: &str, run: &Run| {
        assert_eq!(run.backstop, None, "{name}");
        assert!(run.wasmtime_fuel.within_a_quarter(), "{name}: {run:?}");
    };
    let source = read(&repo("tests/golden/ir/goals.velme"));
    let golden = program(&source);
    let mut leaves = 0;
    for path in documents(&repo("tests/golden/ir/accept")) {
        let text = read(&path);
        let name = path.file_name().and_then(|n| n.to_str()).expect("a file name");
        let parsed: Goal = from_json_str(&text, ReservedKeys::for_language(golden.version())).expect("an IR document");
        let id = goal_id(&golden, &parsed.goal);
        if !calls(&golden, id).expect("a checked goal").is_empty() {
            continue;
        }
        leaves += 1;
        let loaded = sandbox
            .load(&emit(&valid_ir(&golden, &text)).expect("emits"))
            .expect("loads");
        let cases: serde_json::Value = from_json_str(
            &read(&repo(&format!("tests/golden/ir/run/{name}"))),
            ReservedKeys::for_language(golden.version()),
        )
        .expect("cases");
        let mut out = String::new();
        for case in cases.as_array().expect("a list of cases") {
            let params = golden.goals[id.0].params.iter();
            let inputs: Vec<Value> = params
                .map(|p| decode_str(&case["inputs"][&p.name].to_string(), &p.ty, &golden).expect("decodes"))
                .collect();
            let run = loaded.run_with_effects(
                &inputs,
                limits,
                &unwatched(),
                (
                    Some(Arc::new(velme_test_support::differential::RecordingEffects::default())),
                    Vec::new(),
                ),
            );
            quarter(name, &run);
            let value = encode_value(run.result.as_ref().expect("runs")).expect("encodes");
            let (fuel, memory) = (run.spent.fuel, run.spent.memory);
            out.push_str(&format!(
                "{} -> {value} (fuel {fuel}, memory {memory})\n",
                case["inputs"]
            ));
        }
        let snapshot = read(&repo(&format!(
            "crates/velme-interp/tests/snapshots/interp__golden_ir_runs@{name}.snap"
        )));
        let expected = snapshot.splitn(3, "---\n").nth(2).expect("a snapshot body");
        assert_eq!(out.trim_end(), expected.trim_end(), "{name}");
    }
    assert!(leaves >= 3, "{leaves} golden leaves");

    let mut examples = 0;
    for (source, ir) in EXAMPLES {
        let text = read(&repo(source));
        let checked = program(&text);
        for path in documents(&repo(ir)) {
            let document = read(&path);
            let parsed: Goal =
                from_json_str(&document, ReservedKeys::for_language(checked.version())).expect("an IR document");
            let id = goal_id(&checked, &parsed.goal);
            if !calls(&checked, id).expect("a checked goal").is_empty() {
                continue;
            }
            let loaded = sandbox
                .load(&emit(&valid_ir(&checked, &document)).expect("emits"))
                .expect("loads");
            for (inputs, expected) in example_cases(&checked, &text, id) {
                let run = loaded.run(&inputs, limits, &unwatched());
                quarter(source, &run);
                assert_eq!(run.result, Ok(expected), "{source} {}", parsed.goal);
                examples += 1;
            }
        }
    }
    assert!(examples >= 10, "{examples} examples");
}

#[test]
fn every_node_kind_and_builtin_runs_within_a_quarter_of_the_backstop() {
    let ir = valid_ir(&program(EVERYTHING), &everything());
    let items = |items: &[(i64, &str)]| {
        let items = items.iter().map(|(k, name)| {
            Value::record(
                "Item",
                vec![("k".to_owned(), num(*k)), ("name".to_owned(), Value::text(name))],
            )
        });
        Value::list(items.collect())
    };
    let numbers = |xs: &[i64]| Value::list(xs.iter().copied().map(num).collect());
    let loaded = sandbox().load(&emit(&ir).expect("emits")).expect("loads");
    for inputs in [
        [
            numbers(&[1, 2, 3, -4]),
            items(&[(3, "c"), (1, "a"), (2, "b")]),
            Value::text("tail"),
            num(2),
        ],
        [numbers(&[]), items(&[]), Value::text(""), Value::Nothing],
        [
            numbers(&[3, 3, 0]),
            items(&[(3, "c")]),
            Value::text("héllo"),
            Value::Nothing,
        ],
    ] {
        let run = loaded.run(&inputs, Limits::SYSTEM, &unwatched());
        assert_eq!(run.backstop, None);
        assert!(run.wasmtime_fuel.within_a_quarter(), "{run:?}");
        // Whatever it gives, it is a value or a failure of the language, never the backend's.
        assert_ne!(run.result, internal(), "{inputs:?}");
        // The same run again, in a fresh store, is the same run (INV-3).
        assert_eq!(loaded.run(&inputs, Limits::SYSTEM, &unwatched()), run);
    }
}

#[test]
fn values_of_every_layout_cross_the_boundary_both_ways() {
    // R-SBX-03, §3: the host writes every input with its prefixes, optionals boxed, and reads the same back. With
    // no memory at all, too: an input is nobody's charge (D-53).
    let item = |k: i64, name: &str| {
        Value::record(
            "Item",
            vec![("k".to_owned(), num(k)), ("name".to_owned(), Value::text(name))],
        )
    };
    let tag = |name: Value, items: Vec<Value>| {
        let fields = vec![("name".to_owned(), name), ("items".to_owned(), Value::list(items))];
        Value::record_of("Tag", fields, &[true, false])
    };
    let types = format!("{ITEM}, {TAG}");
    let types = types.as_str();
    let big = Number::parse("-79228162514264337593543950335").expect("a number");
    let cases: Vec<(&str, &str, Vec<Value>)> = vec![
        ("x: Number -> Number", "", vec![num(7), Value::Number(big), num(0)]),
        (
            "x: Boolean -> Boolean",
            "",
            vec![Value::Boolean(true), Value::Boolean(false)],
        ),
        (
            "x: Text -> Text",
            "",
            vec![Value::text(""), Value::text("héllo wörld, nine bytes and more")],
        ),
        ("x: Number? -> Number?", "", vec![Value::Nothing, num(3)]),
        (
            "x: Text? -> Text?",
            "",
            vec![Value::Nothing, Value::text(""), Value::text("a")],
        ),
        ("x: Item -> Item", ITEM, vec![item(1, "a")]),
        ("x: Item? -> Item?", ITEM, vec![Value::Nothing, item(2, "bb")]),
        (
            "x: Tag -> Tag",
            types,
            vec![
                tag(Value::Nothing, vec![]),
                tag(Value::text("t"), vec![item(1, "a"), item(2, "")]),
            ],
        ),
        (
            "x: List<Number?> -> List<Number?>",
            "",
            vec![
                Value::list_of(vec![], true),
                Value::list_of(vec![num(1), Value::Nothing, num(2)], true),
            ],
        ),
        (
            "x: List<List<Text>> -> List<List<Text>>",
            "",
            vec![Value::list(vec![
                Value::list(vec![]),
                Value::list(vec![Value::text("a"), Value::text("")]),
            ])],
        ),
        (
            "x: List<Item?> -> List<Item?>",
            ITEM,
            vec![Value::list_of(vec![Value::Nothing, item(1, "a")], true)],
        ),
        (
            "x: List<Tag>? -> List<Tag>?",
            types,
            vec![
                Value::Nothing,
                Value::list(vec![tag(Value::text("t"), vec![item(1, "a")])]),
            ],
        ),
    ];
    let sandbox = sandbox();
    for (signature, types, values) in cases {
        let loaded = sandbox.load(&goal(signature, types, &input("x"))).expect("loads");
        for value in values {
            for memory in [0, MAX_MEMORY] {
                let run = loaded.run(std::slice::from_ref(&value), Limits { fuel: 10, memory }, &unwatched());
                assert_eq!(run.result, Ok(value.clone()), "{signature}");
                assert_eq!(
                    (run.spent.fuel, run.spent.memory, run.backstop),
                    (1, 0, None),
                    "{signature}"
                );
            }
        }
    }
}

#[test]
fn a_list_of_nothing_is_read_back_as_its_length() {
    let nothing = r#"{"kind": "literal", "type": {"t": "Nothing"}, "value": null}"#;
    let body = collection("map", &builtin("range", &[&input("x")]), "v", nothing);
    let source = "language: velme/0.3\n\ngoal G(x: Number) -> List<Nothing>:\n    plan: \"x\"\n";
    let ir = format!(
        r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "G", "types": {{}},
            "domains": {{}}, "inputs": [["x", {{"t": "Number"}}]], "output": {{"t": "List", "of": {{"t": "Nothing"}}}},
            "body": {body}}}"#
    );
    let module = emit(&valid_ir(&program(source), &ir)).expect("a module");
    let run = run(&module, &[num(3)], Limits::SYSTEM);
    assert_eq!(run.result, Ok(Value::list(vec![Value::Nothing; 3])));
}

/// Two goals whose modules have the same bytes share what they were compiled to, never their signature: each program
/// reads its own output type (R-SBX-03).
#[test]
fn modules_with_the_same_bytes_keep_their_own_signatures() {
    let text = goal("t: Text -> Text", "", &input("t"));
    let list = goal("xs: List<Number> -> List<Number>", "", &input("xs"));
    assert_eq!(text.bytes(), list.bytes());
    let sandbox = sandbox();
    let text = sandbox.load(&text).expect("loads");
    let list = sandbox.load(&list).expect("loads");
    let numbers = Value::list(vec![num(1), num(2)]);
    let run = |program: &Program, input: &Value| {
        program
            .run(std::slice::from_ref(input), Limits::SYSTEM, &unwatched())
            .result
    };
    assert_eq!(run(&text, &Value::text("ab")), Ok(Value::text("ab")));
    assert_eq!(run(&list, &numbers), Ok(numbers));
}

/// A sandbox keeps at most `MAX_KEPT` compiled modules, the least recently used dropped first, and a dropped one is
/// compiled again and runs as before.
#[test]
fn the_modules_kept_in_memory_are_bounded() {
    // `-x` wrapped `k` times in `abs` or `neg`, by the bits of `k`: different code for each `k`, all of it small.
    let copies = |k: usize| {
        let mut body = unary("neg", &input("x"));
        for bit in 0..usize::BITS - k.leading_zeros() {
            body = if k >> bit & 1 == 1 {
                builtin("abs", &[&body])
            } else {
                unary("neg", &body)
            };
        }
        goal("x: Number -> Number", "", &body)
    };
    let sandbox = sandbox();
    let first = copies(1);
    sandbox.load(&first).expect("loads");
    // The rest from eight threads, to compile them sooner: `first` stays the least recently used either way.
    std::thread::scope(|scope| {
        for start in 0..8 {
            let (sandbox, copies) = (&sandbox, &copies);
            scope.spawn(move || {
                for k in (2 + start..=MAX_KEPT + 1).step_by(8) {
                    sandbox.load(&copies(k)).expect("loads");
                }
            });
        }
    });
    assert_eq!(sandbox.linked(), MAX_KEPT);
    assert!(!sandbox.is_kept(first.bytes()), "the least recently used is dropped");
    let again = sandbox.load(&first).expect("loads again");
    assert_eq!(sandbox.linked(), MAX_KEPT);
    assert!(sandbox.is_kept(first.bytes()));
    // One more: now some other module is the least recently used, and `first`, just loaded, stays.
    let last = copies(MAX_KEPT + 2);
    sandbox.load(&last).expect("loads");
    assert_eq!(sandbox.linked(), MAX_KEPT);
    assert!(sandbox.is_kept(first.bytes()) && sandbox.is_kept(last.bytes()));
    let run = again.run(&[num(7)], Limits::SYSTEM, &unwatched());
    assert_eq!(run.result, Ok(num(7)));
}

/// A run that failed in the host before `velme_run` says it never started, so the runtime may run the goal on the
/// interpreter; one that started says so whatever its outcome (D-121).
#[test]
fn a_run_says_whether_the_module_started() {
    let module = goal(
        "x: Number, y: Number -> Number",
        "",
        &binary("div", &input("x"), &input("y")),
    );
    assert!(run(&module, &[num(1), num(2)], Limits::SYSTEM).started);
    assert!(run(&module, &[num(1), num(0)], Limits::SYSTEM).started);
    // Inputs that are not the goal's can't be written into its memory.
    let unstarted = run(&module, &[Value::text("a"), num(0)], Limits::SYSTEM);
    assert!(!unstarted.started);
    assert_eq!(unstarted.result, internal());
}

// ---- the whitelist ----

/// A module that imports the whitelist and then `module.name`.
fn importing(module: &str, name: &str) -> Vec<u8> {
    let mut bytes = wasm_encoder::Module::new();
    let mut types = TypeSection::new();
    types.ty().function([], []);
    bytes.section(&types);
    let mut imports = ImportSection::new();
    imports.import(module, name, EntityType::Function(0));
    bytes.section(&imports);
    bytes.finish()
}

fn refused(sandbox: &Sandbox, module: &str, name: &str) {
    let like = goal("x: Number -> Number", "", &input("x"));
    let error = sandbox
        .load_bytes(&importing(module, name), &like)
        .expect_err("refused");
    let import = format!("{module}.{name}");
    assert_eq!(error, LoadError::Denied { import: import.clone() });
    assert_eq!(error.code(), Code::CapabilityDenied);
    let diagnostic = error.diagnostic("G", Span::new(0, 1));
    assert_eq!(diagnostic.code, Code::CapabilityDenied);
    assert!(
        diagnostic.message.contains(&format!("`{import}`")),
        "{}",
        diagnostic.message
    );
}

#[test]
fn ac_sbx_02_a_module_importing_wasi_is_refused_by_name_and_never_compiled() {
    let scratch = Scratch::new("whitelist");
    let cache = scratch.0.join("wasm");
    let sandbox = Sandbox::new(Some(cache_dir(&cache))).expect("a sandbox");
    refused(&sandbox, "wasi_snapshot_preview1", "fd_write");
    // Nothing was compiled: a compiled module is kept.
    assert_eq!(cached_files(&cache), Vec::<PathBuf>::new());
    // A module the emitter made is compiled, and kept where there is a disk cache (Unix only, D-120).
    sandbox
        .load(&goal("x: Number -> Number", "", &input("x")))
        .expect("loads");
    assert_eq!(cached_files(&cache).len(), usize::from(cfg!(unix)));
}

/// `VL0801`'s human and JSON rendering (R-QA-05, D-140): no emitted module imports outside the whitelist, so the
/// refusal is reached through the private loader, as the runtime reports it for the goal's declaration.
#[test]
fn vl0801_a_module_importing_outside_the_whitelist() {
    let file = "game.velme";
    let source = "language: velme/0.3\n\ngoal G(x: Number) -> Number:\n    plan: \"Return x.\"\n";
    let span = program(source).goals[0].span;
    let like = goal("x: Number -> Number", "", &input("x"));
    let error = sandbox()
        .load_bytes(&importing("wasi_snapshot_preview1", "fd_write"), &like)
        .expect_err("refused");
    let diagnostics = [error.diagnostic("G", span)];
    let human = velme_diagnostics::render::render_human(&diagnostics, file, Some(source), false);
    let lines = velme_diagnostics::render::LineIndex::new(source);
    let json: Vec<_> = diagnostics
        .iter()
        .map(|d| velme_diagnostics::render::JsonDiagnostic::new(d, file, &lines))
        .collect();
    insta::assert_snapshot!("vl0801_human", human);
    insta::assert_snapshot!(
        "vl0801_json",
        serde_json::to_string_pretty(&json).expect("diagnostics serialize")
    );
}

/// A module read from the disk cache is a hit, one compiled a miss, and one kept in memory neither: the counts `-v`
/// shows (D-137). Off Unix there is no disk cache, so every module is compiled (D-120).
#[test]
fn d_137_the_module_cache_counts_its_hits_and_misses() {
    let scratch = Scratch::new("counts");
    let cache = scratch.0.join("wasm");
    let module = goal("x: Number -> Number", "", &input("x"));
    let first = Sandbox::new(Some(cache_dir(&cache))).expect("a sandbox");
    assert_eq!(first.cache_counts(), (0, 0));
    first.load(&module).expect("loads");
    first.load(&module).expect("loads");
    assert_eq!(first.cache_counts(), (0, 1), "the second load is kept in memory");
    let second = Sandbox::new(Some(cache_dir(&cache))).expect("a sandbox");
    second.load(&module).expect("loads");
    let hit = usize::from(cfg!(unix));
    assert_eq!(second.cache_counts(), (hit, 1 - hit));
    let none = Sandbox::new(None).expect("a sandbox");
    none.load(&module).expect("loads");
    assert_eq!(none.cache_counts(), (0, 1));
}

#[test]
fn ac_sec_01_only_the_whitelist_is_linked() {
    // AC-SBX-02. A name the whitelist lacks under its own module, a whitelisted name under another module, and a
    // future import of `runtime/31` §5 are all outside it.
    let sandbox = sandbox();
    for (module, name) in [
        (abi::IMPORT_MODULE, "log"),
        (abi::IMPORT_MODULE, "now"),
        (abi::IMPORT_MODULE, "call"),
        (abi::IMPORT_MODULE, "text_chars"),
        ("env", Import::NumAdd.name()),
        ("wasi_snapshot_preview1", "clock_time_get"),
        ("", ""),
    ] {
        refused(&sandbox, module, name);
    }
    // A whitelisted import with another signature is no capability, and no module either.
    let like = goal("x: Number -> Number", "", &input("x"));
    let mistyped = importing(abi::IMPORT_MODULE, Import::NumAdd.name());
    assert!(matches!(
        sandbox.load_bytes(&mistyped, &like),
        Err(LoadError::Internal(_))
    ));
    // Bytes that are no module at all never reach the scan.
    assert!(matches!(
        sandbox.load_bytes(b"\0asm", &like),
        Err(LoadError::Internal(_))
    ));
    assert_eq!(
        Import::ALL.len(),
        31,
        "fifteen scalar, fourteen effect, and two internal metering imports"
    );
}

#[test]
fn r_sbx_07_a_module_with_a_start_section_is_refused_before_it_compiles() {
    // A valid module whose start function would run when it is instantiated, before the call of `velme_run`.
    let mut module = wasm_encoder::Module::new();
    let mut types = TypeSection::new();
    types.ty().function([], []);
    module.section(&types);
    let mut functions = wasm_encoder::FunctionSection::new();
    functions.function(0);
    module.section(&functions);
    module.section(&wasm_encoder::StartSection { function_index: 0 });
    let mut code = wasm_encoder::CodeSection::new();
    let mut function = wasm_encoder::Function::new([]);
    function.instruction(&I::End);
    code.function(&function);
    module.section(&code);
    let bytes = module.finish();
    let like = goal("x: Number -> Number", "", &input("x"));
    let sandbox = sandbox();
    let Err(LoadError::Internal(why)) = sandbox.load_bytes(&bytes, &like) else {
        panic!("a start section is refused");
    };
    assert!(why.contains("start function"), "{why}");
    assert!(!sandbox.is_kept(&bytes));
    assert_eq!(sandbox.linked(), 0);
}

// ---- failures and limits ----

#[test]
fn ac_sbx_05_division_by_zero_is_vl0602_on_wasm() {
    let module = goal(
        "x: Number, y: Number -> Number",
        "",
        &binary("div", &input("x"), &input("y")),
    );
    let done = run(&module, &[num(1), num(0)], Limits::SYSTEM);
    let failure = done.result.expect_err("no answer");
    assert_eq!(failure.code(), Code::ArithmeticError);
    // The import's own error, with its operands (R-SBX-06).
    assert!(matches!(
        &failure.error,
        Error::Builtin(velme_builtins::Error::Arithmetic { op }) if op.as_str() == "divide 1 by 0"
    ));
    assert_eq!(
        failure.diagnostic("G", Span::new(0, 1)).message,
        "`G` tried to divide 1 by 0, which has no answer."
    );
    // The node and its two inputs.
    assert_eq!((done.spent.fuel, done.backstop), (3, None));
    assert_eq!(
        run(&module, &[num(1), num(4)], Limits::SYSTEM).result,
        Ok(Value::Number(Number::parse("0.25").expect("a number")))
    );
}

#[test]
fn ac_sbx_01_add_sub_and_compare_are_the_interpreters_inline_and_through_the_import() {
    // D-126: the common case is emitted, everything else calls the import, and both give the interpreter's bits,
    // its failures and its fuel. The values sit on each side of every condition: one scale or two, a magnitude
    // below or at 2^62 and 2^63, above 2^64, at the top of the range, and sums that end in a zero at a scale.
    let values = [
        "0",
        "1",
        "-1",
        "7",
        "-10",
        "0.5",
        "-0.5",
        "1.5",
        "2.25",
        "-2.75",
        "0.1",
        "9.9",
        "12.34",
        "-99.99",
        "4611686018427387903",
        "4611686018427387904",
        "-4611686018427387903",
        "-4611686018427387904",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775808",
        "18446744073709551616",
        "461168601842738790.3",
        "-461168601842738790.3",
        "79228162514264337593543950335",
        "-79228162514264337593543950335",
        "0.0000000000000000000000000001",
        "-0.0000000000000000000000000001",
    ]
    .map(|text| Number::parse(text).expect("a number"));
    let pairs = Pairs::load();
    for x in values {
        for y in values {
            pairs.check(x, y);
        }
    }
    // The other callers of the emitted functions: `sum` adds, `minimum`, `maximum` and `sort_by` compare.
    let list = |numbers: &[Number]| Value::list(numbers.iter().copied().map(Value::Number).collect());
    let mut lists: Vec<Value> = values.windows(3).map(list).collect();
    lists.push(list(&values));
    let edge = ["0.5", "0.5", "4611686018427387904"].map(|text| Number::parse(text).expect("a number"));
    lists.push(list(&edge));
    let sorted = format!(
        r#"{{"kind": "sort_by", "list": {}, "key": {{"param": "v", "body": {}}}, "descending": false}}"#,
        input("xs"),
        local("v")
    );
    for (signature, body) in [
        ("xs: List<Number> -> Number", builtin("sum", &[&input("xs")])),
        ("xs: List<Number> -> Number?", builtin("minimum", &[&input("xs")])),
        ("xs: List<Number> -> Number?", builtin("maximum", &[&input("xs")])),
        ("xs: List<Number> -> List<Number>", sorted),
    ] {
        let ir = goal_ir(signature, &body);
        let program = sandbox().load(&emit(&ir).expect("emits")).expect("loads");
        for xs in &lists {
            let done = program.run(std::slice::from_ref(xs), Limits::SYSTEM, &unwatched());
            assert_eq!(done.backstop, None, "{body} of {xs:?}");
            let interpreted = interpret(&ir, vec![xs.clone()], Limits::SYSTEM);
            assert_eq!(
                done.result.map(|value| (value, done.spent)),
                interpreted,
                "{body} of {xs:?}"
            );
        }
    }
}

/// The goals `x + y`, `x - y` and `x < y`, `<=`, `>`, `>=` of two numbers, loaded.
struct Pairs {
    add: Program,
    sub: Program,
    compares: [Program; 4],
}

impl Pairs {
    fn load() -> Pairs {
        let sandbox = sandbox();
        let module = |op: &str, output: &str| {
            let signature = format!("x: Number, y: Number -> {output}");
            let module = goal(&signature, "", &binary(op, &input("x"), &input("y")));
            sandbox.load(&module).expect("loads")
        };
        Pairs {
            add: module("add", "Number"),
            sub: module("sub", "Number"),
            compares: ["lt", "le", "gt", "ge"].map(|op| module(op, "Boolean")),
        }
    }

    /// Checks that `x` and `y` give the bits, the failure and the fuel of `velme-builtins` (D-126).
    fn check(&self, x: Number, y: Number) {
        let inputs = [Value::Number(x), Value::Number(y)];
        let number = |result: Result<Number, velme_builtins::Error>| result.map(Value::Number).map_err(Error::Builtin);
        for (program, expected) in [(&self.add, x.checked_add(y)), (&self.sub, x.checked_sub(y))] {
            let done = program.run(&inputs, Limits::SYSTEM, &unwatched());
            let got = done.result.map_err(|failure| failure.error);
            assert_eq!(got, number(expected), "{x} and {y}");
            assert_eq!((done.spent.fuel, done.backstop), (3, None), "{x} and {y}");
        }
        let wanted = [x < y, x <= y, x > y, x >= y];
        for (program, want) in self.compares.iter().zip(wanted) {
            let done = program.run(&inputs, Limits::SYSTEM, &unwatched());
            assert_eq!(done.result, Ok(Value::Boolean(want)), "{x} and {y}");
            assert_eq!((done.spent.fuel, done.backstop), (3, None), "{x} and {y}");
        }
    }
}

/// The number `±coefficient / 10^scale`, if it is one.
fn decimal(coefficient: u128, scale: u32, negative: bool) -> Option<Number> {
    let digits = format!("{coefficient:0>width$}", width = scale as usize + 1);
    let (whole, fraction) = digits.split_at(digits.len() - scale as usize);
    let sign = if negative { "-" } else { "" };
    let point = if scale == 0 { "" } else { "." };
    Number::parse(&format!("{sign}{whole}{point}{fraction}"))
}

/// A coefficient near each bound of the emitted common case (2^62, 2^63) and of a slot's `lo` (2^64), or any.
fn coefficient() -> impl proptest::strategy::Strategy<Value = u128> {
    use proptest::prelude::*;
    let near = |bit: u32| (1u128 << bit) - 3..=(1u128 << bit) + 3;
    prop_oneof![4 => 0u128..1 << 20, 2 => near(62), 2 => near(63), 1 => near(64), 2 => 0u128..1 << 96]
}

/// Two scales, mostly one.
fn scales() -> impl proptest::strategy::Strategy<Value = (u32, u32)> {
    use proptest::prelude::*;
    prop_oneof![3 => (0u32..=28).prop_map(|s| (s, s)), 1 => (0u32..=28, 0u32..=28)]
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(512))]

    /// Pairs biased to the edges of the common case, mostly of one scale: the bits, failures and fuel of
    /// `velme-builtins` whichever path a pair takes (D-126).
    #[test]
    fn ac_sbx_01_add_sub_and_compare_are_the_interpreters_on_any_pair(
        a in coefficient(),
        b in coefficient(),
        scales in scales(),
        signs in (proptest::bool::ANY, proptest::bool::ANY),
    ) {
        let (Some(x), Some(y)) = (decimal(a, scales.0, signs.0), decimal(b, scales.1, signs.1)) else {
            return Ok(());
        };
        PAIRS.with(|pairs| pairs.check(x, y));
    }
}

thread_local! {
    /// The goals of [`Pairs`], loaded once for the proptest's cases.
    static PAIRS: Pairs = Pairs::load();
}

#[test]
fn ac_sbx_01_the_common_case_calls_no_import() {
    // D-126: a regression where the emitted path is never taken fails here, not only in the perf gate.
    let calls = |body: &str, output: &str| {
        let signature = format!("x: Number -> {output}");
        let done = run(&goal(&signature, "", body), &[num(0)], Limits::SYSTEM);
        assert!(done.result.is_ok(), "{body}");
        done.imports
    };
    let none = [0; Import::ALL.len()];
    let once = |import: Import| {
        let mut calls = none;
        calls[import.index() as usize] = 1;
        calls
    };
    let pair = |op: &str, x: &str, y: &str| binary(op, &number(x), &number(y));
    assert_eq!(calls(&pair("add", "1", "2"), "Number"), none);
    assert_eq!(calls(&pair("sub", "0.35", "0.12"), "Number"), none);
    assert_eq!(calls(&pair("lt", "1.5", "-2.5"), "Boolean"), none);
    // A sum at a scale that ends in a zero, and a magnitude of 2^62.
    assert_eq!(calls(&pair("add", "0.5", "0.5"), "Number"), once(Import::NumAdd));
    assert_eq!(
        calls(&pair("add", "4611686018427387904", "1"), "Number"),
        once(Import::NumAdd)
    );
    // Two scales.
    assert_eq!(calls(&pair("sub", "0.5", "0.25"), "Number"), once(Import::NumSub));
    assert_eq!(calls(&pair("gt", "0.5", "0.25"), "Boolean"), once(Import::NumCmp));
}

#[test]
fn r_blt_07_a_failure_names_the_items_being_visited() {
    // `map(xs, v -> map(xs, w -> v / w))`: the inner list's item first (R-SBX-19).
    let inner = collection("map", &input("xs"), "w", &binary("div", &local("v"), &local("w")));
    let body = collection("map", &input("xs"), "v", &inner);
    let module = goal("xs: List<Number> -> List<List<Number>>", "", &body);
    let xs = Value::list(vec![num(1), num(2), num(0), num(4)]);
    let failure = run(&module, &[xs], Limits::SYSTEM).result.expect_err("no answer");
    assert_eq!(failure.elements, vec![2, 0]);
    let notes = failure.diagnostic("G", Span::new(0, 1)).notes;
    assert_eq!(notes.len(), 2, "{notes:?}");
}

/// The IR and source of a goal `G` as [`goal`] makes them, for the interpreter.
pub(super) fn goal_ir(signature: &str, body: &str) -> velme_ir::ValidIr {
    let (params, output) = signature.split_once("->").expect("a signature");
    let source = format!(
        "language: velme/0.3\n\ngoal G({}) -> {}:\n    plan: \"x\"\n",
        params.trim(),
        output.trim()
    );
    let inputs: Vec<String> = params
        .split(", ")
        .map(|param| {
            let (name, ty) = param.split_once(':').expect("a parameter");
            format!(r#"["{}", {}]"#, name.trim(), ty_ir(ty))
        })
        .collect();
    let ir = format!(
        r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "G", "types": {{}},
            "domains": {{}}, "inputs": [{}], "output": {}, "body": {body}}}"#,
        inputs.join(", "),
        ty_ir(output)
    );
    valid_ir(&program(&source), &ir)
}

/// `sum(map(range(x), v -> v * v))`.
fn squares_body() -> String {
    let squared = binary("mul", &local("v"), &local("v"));
    builtin(
        "sum",
        &[&collection("map", &builtin("range", &[&input("x")]), "v", &squared)],
    )
}

fn squares() -> Module {
    goal("x: Number -> Number", "", &squares_body())
}

#[test]
fn ac_sbx_03_an_expensive_leaf_stops_with_vl0601_at_its_fuel() {
    // The figures are the interpreter's (AC-RDM-07, INV-3).
    let ir = goal_ir("x: Number -> Number", &squares_body());
    let loaded = sandbox().load(&emit(&ir).expect("emits")).expect("loads");
    let interpreted = |limits| interpret(&ir, vec![num(1000)], limits);
    let full = loaded.run(&[num(1000)], Limits::SYSTEM, &unwatched());
    let (value, spent) = interpreted(Limits::SYSTEM).expect("runs");
    assert_eq!((full.result.clone(), full.spent), (Ok(value), spent));
    for fuel in [0, 1, 2, 1000, full.spent.fuel - 1] {
        let limits = Limits { fuel, ..Limits::SYSTEM };
        let stopped = loaded.run(&[num(1000)], limits, &unwatched());
        let failure = stopped.result.expect_err("out of fuel");
        assert_eq!(Err(failure.clone()), interpreted(limits));
        assert_eq!(failure.error, Error::OutOfFuel { max_fuel: fuel });
        assert_eq!(failure.code(), Code::BudgetExceeded);
        // The deterministic limit, not the backstop behind it: all of the fuel, and no more (R-SBX-05).
        assert_eq!((stopped.spent.fuel, stopped.backstop), (fuel, None));
    }
    // Exactly enough is enough.
    let limits = Limits {
        fuel: full.spent.fuel,
        ..Limits::SYSTEM
    };
    let enough = loaded.run(&[num(1000)], limits, &unwatched());
    assert_eq!((enough.result, enough.spent), (full.result, full.spent));
    // Out of fuel inside the lambda says at which item, and out of fuel for an item's own unit is the `map`'s
    // failure (R-BLT-07), wherever the interpreter says so: here, halfway through the list.
    let stopped_at = |fuel| {
        let limits = Limits { fuel, ..Limits::SYSTEM };
        let stopped = loaded.run(&[num(1000)], limits, &unwatched());
        let failure = stopped.result.expect_err("stops");
        assert_eq!(Err(failure.clone()), interpreted(limits), "{fuel}");
        failure.elements
    };
    let middle = full.spent.fuel / 2;
    let places: Vec<Vec<usize>> = (middle..middle + 8).map(stopped_at).collect();
    assert!(places.iter().any(Vec::is_empty), "{places:?}");
    assert!(places.iter().any(|at| at.len() == 1), "{places:?}");
}

#[test]
fn ac_sbx_04_a_leaf_past_max_memory_stops_with_vl0604_at_its_memory() {
    // The figures are the interpreter's (INV-3).
    let ir = goal_ir("x: Number -> List<Number>", &builtin("range", &[&input("x")]));
    let loaded = sandbox().load(&emit(&ir).expect("emits")).expect("loads");
    let interpreted = |limits| interpret(&ir, vec![num(1000)], limits);
    let full = loaded.run(&[num(1000)], Limits::SYSTEM, &unwatched());
    let (value, spent) = interpreted(Limits::SYSTEM).expect("runs");
    assert_eq!((full.result.clone(), full.spent), (Ok(value), spent));
    for memory in [0, 8, full.spent.memory - 1] {
        let limits = Limits {
            memory,
            ..Limits::SYSTEM
        };
        let stopped = loaded.run(&[num(1000)], limits, &unwatched());
        let failure = stopped.result.expect_err("out of memory");
        assert_eq!(Err(failure.clone()), interpreted(limits));
        assert_eq!(failure.error, Error::OutOfMemory { max_memory: memory });
        assert_eq!(failure.code(), Code::MemoryLimitExceeded);
        assert_eq!((stopped.spent.memory, stopped.backstop), (memory, None));
    }
    let limits = Limits {
        memory: full.spent.memory,
        ..Limits::SYSTEM
    };
    let enough = loaded.run(&[num(1000)], limits, &unwatched());
    assert_eq!((enough.result, enough.spent), (full.result, full.spent));
    // A list past `max_list_size` is its own failure, before any memory (AC-SEC-07's list-size half).
    let too_long = loaded.run(&[num(10_001)], Limits::SYSTEM, &unwatched());
    let failure = too_long.result.expect_err("too long");
    assert_eq!(Err(failure.clone()), interpret(&ir, vec![num(10_001)], Limits::SYSTEM));
    assert_eq!(failure.code(), Code::SizeLimitExceeded);
}

#[test]
fn backstop_disabled_by_memory_factor_production_budget_stops_unpaid_work() {
    let like = goal("x: Number -> Number", "", &input("x"));
    // A loop that never pays: Wasmtime's fuel ends it, as `VL0601`.
    let spinning = hostile(|f| {
        f.ops([I::Loop(Empty), I::Br(0), I::End, I::I32Const(0)]);
    });
    let limits = Limits {
        fuel: 5,
        ..Limits::SYSTEM
    };
    // Finding: backstop disabled by MEMORY_FACTOR. Fail before executing if the production bound inflates.
    assert_eq!(MEMORY_FACTOR, 8);
    let given = backstop_fuel(5, memory_limit(limits.memory, 16, 0));
    assert!(given < 700_000_000, "production budget {given}");
    assert_eq!(given, 685_309_952);
    let spun = run_hostile(&spinning, &like, &[num(1)], limits);
    assert_eq!(spun.result, Err(Error::OutOfFuel { max_fuel: 5 }.into()));
    assert_eq!(spun.backstop, Some(Backstop::Fuel));
    assert_eq!((spun.wasmtime_fuel.given, spun.wasmtime_fuel.used), (given, given));
    assert_eq!(spun.spent.fuel, 0);
    // Memory that is never charged: the resource limiter refuses it, as `VL0604` (reason 4).
    let hoarding = hostile(|f| {
        f.ops([I::Loop(Empty), I::I64Const(1 << 20), I::Call(Rt::Bump.index()), I::Drop]);
        f.ops([I::Br(0), I::End, I::I32Const(0)]);
    });
    let limits = Limits {
        memory: 1 << 20,
        ..Limits::SYSTEM
    };
    let hoarded = run_hostile(&hoarding, &like, &[num(1)], limits);
    assert_eq!(hoarded.result, Err(Error::OutOfMemory { max_memory: 1 << 20 }.into()));
    assert_eq!((hoarded.backstop, hoarded.spent.memory), (Some(Backstop::Memory), 0));
}

/// The setup before `velme_run` has Wasmtime fuel of its own, not the run's backstop: a `velme_alloc` that never
/// returns stops there, before the module starts and before the watchdog is asked, as `VL0607` (R-SBX-07).
#[test]
fn r_sbx_07_the_setup_runs_on_fuel_of_its_own() {
    let mut assembly = Assembly::default();
    runtime::define(&mut assembly);
    let mut spin = Func::new(&[V::I32], &[V::I32]);
    spin.ops([I::Loop(Empty), I::Br(0), I::End, I::I32Const(0)]);
    let alloc = assembly.push(spin);
    let mut f = Func::new(&[V::I32], &[V::I32]);
    f.op(I::LocalGet(0));
    let run = assembly.push(f);
    let bytes = assembly.finish(&[], alloc, run).expect("a module");
    let like = goal("x: Number -> Number", "", &input("x"));
    let stuck = run_hostile(&bytes, &like, &[num(1)], Limits::SYSTEM);
    assert!(!stuck.started);
    assert_eq!(stuck.result, internal());
}

#[test]
fn the_memory_a_run_may_have_is_its_limit_in_pages_under_4_gib() {
    use crate::code::PAGE_BYTES;
    let limit = |max_memory, inputs, data| crate::sandbox::memory_limit(max_memory, inputs, data);
    let fixed = u64::from(abi::SCRATCH_BYTES) + (1 << 20);
    assert_eq!(limit(0, 0, 0), fixed.next_multiple_of(PAGE_BYTES));
    assert_eq!(
        limit(MAX_MEMORY, 24, 16),
        (MAX_MEMORY + 24 + 16 + fixed).next_multiple_of(PAGE_BYTES)
    );
    assert_eq!(limit(1, 0, 0) % PAGE_BYTES, 0);
    // Saturating, and one page under 4 GiB at most.
    assert_eq!(limit(u64::MAX, u32::MAX, u32::MAX), (1 << 32) - PAGE_BYTES);
    assert_eq!(limit(1 << 40, 0, 0), (1 << 32) - PAGE_BYTES);
}

// ---- R-SBX-11: a trap, and a module that lies ----

/// Sets `velme_reason` to `reason` and the fuel left to `fuel_left`.
fn claim(f: &mut Func, reason: i32, fuel_left: i64) {
    f.ops([I::I32Const(reason), I::GlobalSet(G_REASON)]);
    f.ops([I::I64Const(fuel_left), I::GlobalSet(G_FUEL)]);
}

/// The address of the first frame of the scratch stack, right above the base frame (R-SBX-19).
const BOTTOM: i32 = abi::BASE_FRAME_BYTES.cast_signed();

/// Makes `frame` the top frame, as a push leaves it.
fn top_frame(f: &mut Func, frame: i32) {
    f.ops([
        I::I32Const(abi::BASE_TOP.cast_signed()),
        I::I32Const(frame),
        I::I32Store(mem(0, 2)),
    ]);
}

/// Writes the header of a frame at `frame`: its visiting index and its link.
fn frame_header(f: &mut Func, frame: i32, visiting: i32, link: i32) {
    f.ops([
        I::I32Const(frame),
        I::I32Const(visiting),
        I::I32Store(mem(abi::FRAME_VISITING, 2)),
    ]);
    f.ops([
        I::I32Const(frame),
        I::I32Const(link),
        I::I32Store(mem(abi::FRAME_LINK, 2)),
    ]);
}

/// Stops as an honest run out of fuel does, its global at 0, so the host walks the frames for the items.
fn out_of_fuel(f: &mut Func) {
    claim(f, Reason::OutOfFuel.code(), 0);
    f.ops([I::Unreachable, I::I32Const(0)]);
}

/// Calls `to_text` on 1 with `ptr` and returns the result slot.
fn to_text_at(f: &mut Func, ptr: i32) {
    f.ops([
        I::I64Const(1),
        I::I64Const(0),
        I::I32Const(ptr),
        I::Call(Import::ToText.index()),
    ]);
    f.ops([I::Drop, I::I32Const(RESULT.cast_signed())]);
}

#[test]
fn r_sbx_11_a_trap_the_module_does_not_explain_is_vl0607() {
    let like = goal("x: Number -> Number", "", &input("x"));
    let limits = Limits {
        fuel: 100,
        memory: 1 << 16,
    };
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("unreachable with reason 0", hostile(|f| f.op(I::Unreachable))),
        (
            "reason 3",
            hostile(|f| {
                f.ops([
                    I::I32Const(Reason::Internal.code()),
                    I::Call(Rt::Fail.index()),
                    I::I32Const(0),
                ])
            }),
        ),
        (
            "out of fuel with fuel left",
            hostile(|f| {
                claim(f, Reason::OutOfFuel.code(), 1);
                f.op(I::Unreachable);
            }),
        ),
        (
            "out of memory with memory left",
            hostile(|f| {
                f.ops([
                    I::I32Const(Reason::OutOfMemory.code()),
                    I::Call(Rt::Fail.index()),
                    I::I32Const(0),
                ]);
            }),
        ),
        (
            "a reason outside 0..17",
            hostile(|f| {
                claim(f, 18, 0);
                f.op(I::Unreachable);
            }),
        ),
        (
            "a reason after a normal return",
            hostile(|f| {
                claim(f, Reason::OutOfFuel.code(), 0);
                f.op(I::I32Const(RESULT.cast_signed()));
            }),
        ),
        (
            "more fuel left than it was given",
            hostile(|f| {
                claim(f, 0, 101);
                f.op(I::I32Const(RESULT.cast_signed()));
            }),
        ),
        (
            "fuel left read as signed",
            hostile(|f| {
                claim(f, 0, -1);
                f.op(I::I32Const(RESULT.cast_signed()));
            }),
        ),
        (
            "an integer division by zero",
            hostile(|f| f.ops([I::I32Const(1), I::I32Const(0), I::I32DivU])),
        ),
        (
            "a load outside the memory",
            hostile(|f| f.ops([I::I32Const(-8), I::I32Load(mem(0, 2))])),
        ),
        ("a result outside the memory", hostile(|f| f.op(I::I32Const(-8)))),
        (
            "a result that is not the result slot",
            hostile(|f| f.op(I::I32Const(8))),
        ),
        (
            "a number that is not canonical",
            hostile(|f| {
                // A scale of 1 on the coefficient 10: 1.0, which is written 1.
                f.ops([
                    I::I32Const(RESULT.cast_signed()),
                    I::I64Const(10),
                    I::I64Store(mem(0, 3)),
                ]);
                f.ops([
                    I::I32Const(RESULT.cast_signed()),
                    I::I64Const(1 << 32),
                    I::I64Store(mem(8, 3)),
                ]);
                f.op(I::I32Const(RESULT.cast_signed()));
            }),
        ),
        (
            "an import given a number that is not canonical",
            hostile(|f| {
                f.ops([I::I64Const(10), I::I64Const(1 << 32), I::Call(Import::NumNeg.index())]);
                f.ops([I::Drop, I::Drop, I::I32Const(RESULT.cast_signed())]);
            }),
        ),
        (
            "a text written outside the marshalling bytes",
            hostile(|f| {
                f.ops([I::I64Const(1), I::I64Const(0), I::I32Const(RESULT.cast_signed())]);
                f.ops([
                    I::Call(Import::ToText.index()),
                    I::Drop,
                    I::I32Const(RESULT.cast_signed()),
                ]);
            }),
        ),
        (
            "a visiting index above the list limit",
            hostile(|f| {
                let above = i32::try_from(MAX_LIST_SIZE + 1).expect("fits");
                top_frame(f, BOTTOM);
                f.ops([
                    I::I32Const(BOTTOM + abi::FRAME_VISITING.cast_signed()),
                    I::I32Const(above),
                ]);
                f.ops([I::I32Store(mem(0, 2)), I::I64Const(0), I::GlobalSet(G_FUEL)]);
                f.ops([
                    I::I32Const(Reason::OutOfFuel.code()),
                    I::Call(Rt::Fail.index()),
                    I::I32Const(0),
                ]);
            }),
        ),
    ];
    // The frame walk of R-SBX-19 refuses a chain no push makes (R-SBX-11, D-184).
    let end = abi::SCRATCH_BYTES.cast_signed();
    let chains: Vec<(&str, Vec<u8>)> = vec![
        (
            "a top frame inside the base frame",
            hostile(|f| {
                top_frame(f, 8);
                out_of_fuel(f);
            }),
        ),
        (
            "a top frame past the scratch stack",
            hostile(|f| {
                top_frame(f, end);
                out_of_fuel(f);
            }),
        ),
        (
            "a top frame without room for its header",
            hostile(|f| {
                top_frame(f, end - 8);
                out_of_fuel(f);
            }),
        ),
        (
            "a link to itself",
            hostile(|f| {
                frame_header(f, BOTTOM, 1, BOTTOM);
                top_frame(f, BOTTOM);
                out_of_fuel(f);
            }),
        ),
        (
            "a link above its frame",
            hostile(|f| {
                frame_header(f, BOTTOM + 64, 1, BOTTOM + 128);
                frame_header(f, BOTTOM + 128, 1, BOTTOM + 64);
                top_frame(f, BOTTOM + 64);
                out_of_fuel(f);
            }),
        ),
        (
            "a link into the base frame",
            hostile(|f| {
                frame_header(f, BOTTOM, 1, 40);
                top_frame(f, BOTTOM);
                out_of_fuel(f);
            }),
        ),
        (
            "a link outside the memory",
            hostile(|f| {
                frame_header(f, BOTTOM, 1, -64);
                top_frame(f, BOTTOM);
                out_of_fuel(f);
            }),
        ),
        (
            "a text written into a frame no push left open",
            hostile(|f| to_text_at(f, BOTTOM + abi::FRAME_MARSHAL.cast_signed())),
        ),
        (
            "a text written into a frame below a broken link",
            hostile(|f| {
                frame_header(f, BOTTOM + 64, 0, BOTTOM + 64);
                top_frame(f, BOTTOM + 64);
                to_text_at(f, BOTTOM + abi::FRAME_MARSHAL.cast_signed());
            }),
        ),
        (
            "a text written into a frame's header",
            hostile(|f| {
                frame_header(f, BOTTOM, 0, 0);
                top_frame(f, BOTTOM);
                to_text_at(f, BOTTOM + 8);
            }),
        ),
    ];
    for (what, bytes) in cases.into_iter().chain(chains) {
        let done = run_hostile(&bytes, &like, &[num(1)], limits);
        assert_eq!(done.result, internal(), "{what}");
        assert_eq!(done.backstop, None, "{what}");
    }
    // The honest forms of the same: a limit the module hit, with its global at 0.
    let honest = hostile(|f| {
        f.ops([I::I64Const(0), I::GlobalSet(G_FUEL)]);
        f.ops([
            I::I32Const(Reason::OutOfFuel.code()),
            I::Call(Rt::Fail.index()),
            I::I32Const(0),
        ]);
    });
    let done = run_hostile(&honest, &like, &[num(1)], limits);
    assert_eq!(done.result, Err(Error::OutOfFuel { max_fuel: 100 }.into()));
    assert_eq!((done.spent.fuel, done.backstop), (100, None));
}

/// AC-SBX-11: the host sets `velme_depth_left` to `max_recursion_depth` before `velme_run`; a trap with reason 5, an
/// `apply` that found no frame left and so left the global at 0, is the interpreter's `VL0610`, as reason 6 is; a
/// reason 5 with frames left, or a reason outside 0..17, is `VL0607` (R-SBX-03, R-SBX-11).
#[test]
fn ac_sbx_11_the_host_gives_the_depth_and_reads_reasons_5_and_6_as_vl0610() {
    let like = goal("x: Number -> Number", "", &input("x"));
    let limits = Limits {
        fuel: 100,
        memory: 1 << 16,
    };
    let given = hostile(|f| {
        let result = RESULT.cast_signed();
        f.ops([I::I32Const(result), I::GlobalGet(G_DEPTH), I::I64ExtendI32U]);
        f.ops([I::I64Store(mem(0, 3)), I::I32Const(result), I::I64Const(0)]);
        f.ops([I::I64Store(mem(8, 3)), I::I32Const(result)]);
    });
    let depth = i64::try_from(MAX_RECURSION_DEPTH).expect("fits");
    assert_eq!(run_hostile(&given, &like, &[num(1)], limits).result, Ok(num(depth)));
    let trap = |reason: Reason, depth_left: i32| {
        hostile(move |f| {
            f.ops([I::I32Const(depth_left), I::GlobalSet(G_DEPTH)]);
            f.ops([I::I32Const(reason.code()), I::Call(Rt::Fail.index()), I::I32Const(0)]);
        })
    };
    let too_deep = Error::TooDeep {
        max_depth: MAX_RECURSION_DEPTH,
    };
    let scratch_full = Error::ScratchFull {
        max_bytes: SCRATCH_STACK_BYTES,
    };
    for (reason, depth_left, expected) in [
        (Reason::TooDeep, 0, Err(too_deep.into())),
        (Reason::ScratchFull, 3, Err(scratch_full.into())),
        (Reason::TooDeep, 3, internal()),
    ] {
        let done = run_hostile(&trap(reason, depth_left), &like, &[num(1)], limits);
        assert_eq!(
            (done.result, done.backstop),
            (expected, None),
            "{reason:?} {depth_left}"
        );
    }
    let failure = run_hostile(&trap(Reason::TooDeep, 0), &like, &[num(1)], limits)
        .result
        .expect_err("too deep");
    assert_eq!(failure.code(), Code::NestingTooDeep);
    for unknown in [-1, 18, i32::MAX] {
        let bytes = hostile(|f| {
            claim(f, unknown, 0);
            f.op(I::Unreachable);
        });
        assert_eq!(
            run_hostile(&bytes, &like, &[num(1)], limits).result,
            internal(),
            "{unknown}"
        );
    }
}

#[test]
fn ac_sbx_11_forged_date_traps_are_vl0607() {
    // P6d3 M1: a Date reason requires well-formed operands that actually fail with an arithmetic error.
    let like = goal("x: Number -> Number", "", &input("x"));
    let limits = Limits {
        fuel: 100,
        memory: 1 << 16,
    };
    let cases: [(Reason, &[i64]); 5] = [
        (Reason::InvalidDate, &[2000, 0, 2, 0, 29, 0]),
        (Reason::InvalidAddDays, &[2_932_897, 0, 1, 0]),
        (Reason::InvalidAddMonths, &[0, 0, 15, (1 << 62) | (1 << 32)]),
        (Reason::InvalidAddYears, &[0, 0, 1, 0]),
        (Reason::InvalidDate, &[]),
    ];
    for (reason, words) in cases {
        let bytes = hostile(|f| {
            if words.is_empty() {
                top_frame(f, i32::MAX);
            }
            for (index, &word) in words.iter().enumerate() {
                let offset = abi::FRAME_MARSHAL + u32::try_from(index * 8).expect("word offset fits");
                f.ops([I::I32Const(0), I::I64Const(word), I::I64Store(mem(offset, 3))]);
            }
            claim(f, reason.code(), 0);
            f.op(I::Unreachable);
        });
        let done = run_hostile(&bytes, &like, &[num(1)], limits);
        assert_eq!((done.result, done.backstop), (internal(), None), "{reason:?} {words:?}");
    }
}

/// D-198: reason 7 is `split` by an empty separator, `VL0602` with the interpreter's message; reason 8 is a list past
/// `max_list_size`, `VL0606` naming the item count the module wrote into the top frame's marshalling bytes. A count
/// not above the limit is `VL0607`: the module claimed a failure that didn't happen (R-SBX-11).
#[test]
fn ac_sbx_11_the_host_reads_reasons_7_and_8_as_the_interpreter_words_them() {
    let like = goal("x: Number -> Number", "", &input("x"));
    let limits = Limits {
        fuel: 100,
        memory: 1 << 16,
    };
    let separator = hostile(|f| {
        f.ops([
            I::I32Const(Reason::EmptySeparator.code()),
            I::Call(Rt::Fail.index()),
            I::I32Const(0),
        ]);
    });
    let failure = run_hostile(&separator, &like, &[num(1)], limits)
        .result
        .expect_err("an empty separator");
    assert_eq!(
        Err::<Value, _>(failure.clone()),
        Err(velme_builtins::Error::empty_separator().into())
    );
    assert_eq!(failure.code(), Code::ArithmeticError);
    let too_long = |count: i64, capped: i64| {
        hostile(move |f| {
            // No frame is open, so the top frame is the base frame at 0 (BASE_TOP holds 0).
            f.ops([
                I::I32Const(0),
                I::I64Const(count),
                I::I64Store(mem(abi::FRAME_MARSHAL, 3)),
                I::I32Const(0),
                I::I64Const(capped),
                I::I64Store(mem(abi::FRAME_MARSHAL + 8, 3)),
            ]);
            f.ops([
                I::I32Const(Reason::ListTooLong.code()),
                I::Call(Rt::Fail.index()),
                I::I32Const(0),
            ]);
        })
    };
    let past = i64::try_from(MAX_LIST_SIZE).expect("fits") + 1;
    let failure = run_hostile(&too_long(past, 0), &like, &[num(1)], limits)
        .result
        .expect_err("past the limit");
    assert_eq!(failure.code(), Code::SizeLimitExceeded);
    let length = Number::from(MAX_LIST_SIZE + 1);
    assert_eq!(
        Err::<Value, _>(failure),
        Err(velme_builtins::Error::ListTooLong { length }.into())
    );
    let failure = run_hostile(&too_long(past, 1), &like, &[num(1)], limits)
        .result
        .expect_err("capped count");
    assert_eq!(
        failure.error,
        velme_builtins::execution::Error::Builtin(velme_builtins::Error::ListCountCapped {
            max: velme_builtins::limits::MAX_LIST_SIZE
        })
    );
    for (count, capped) in [(past - 1, 0), (0, 0), (-1, 0), (past, 2), (past + 1, 1), (past, -1)] {
        let done = run_hostile(&too_long(count, capped), &like, &[num(1)], limits);
        assert_eq!((done.result, done.backstop), (internal(), None), "{count}, {capped}");
    }
}

/// Review finding (P4h fix 1): `velme_depth_left` is checked like the other `left` globals. Below 0 or above
/// `max_recursion_depth` after any run, or a normal return that hasn't given back every frame an `apply` took, is
/// `VL0607`; a trap out of fuel in the middle of a recursion, its depth anywhere in between, is the module's
/// `VL0601` (R-SBX-03, R-SBX-11).
#[test]
fn r_sbx_11_a_depth_left_out_of_range_or_unbalanced_on_return_is_vl0607() {
    let like = goal("x: Number -> Number", "", &input("x"));
    let limits = Limits {
        fuel: 100,
        memory: 1 << 16,
    };
    let depth = i32::try_from(MAX_RECURSION_DEPTH).expect("fits");
    // Returns 0 with `velme_depth_left` at `left`.
    let returns = |left: i32| {
        hostile(move |f| {
            f.ops([I::I32Const(left), I::GlobalSet(G_DEPTH)]);
            let result = RESULT.cast_signed();
            f.ops([I::I32Const(result), I::I64Const(0), I::I64Store(mem(0, 3))]);
            f.ops([I::I32Const(result), I::I64Const(0), I::I64Store(mem(8, 3))]);
            f.op(I::I32Const(result));
        })
    };
    for left in [-5, 0, depth - 1, depth + 1, 1000] {
        let done = run_hostile(&returns(left), &like, &[num(1)], limits);
        assert_eq!(done.result, internal(), "{left}");
    }
    assert_eq!(
        run_hostile(&returns(depth), &like, &[num(1)], limits).result,
        Ok(num(0))
    );
    // Out of fuel with `left` frames left.
    let stops = |left: i32| {
        hostile(move |f| {
            f.ops([I::I32Const(left), I::GlobalSet(G_DEPTH)]);
            out_of_fuel(f);
        })
    };
    for left in [-1, depth + 1] {
        assert_eq!(
            run_hostile(&stops(left), &like, &[num(1)], limits).result,
            internal(),
            "{left}"
        );
    }
    for left in [0, 100, depth] {
        let done = run_hostile(&stops(left), &like, &[num(1)], limits);
        assert_eq!(done.result, Err(Error::OutOfFuel { max_fuel: 100 }.into()), "{left}");
    }
}

/// The frame walk of R-SBX-19: the items from the top frame down its links, innermost first, a frame visiting no
/// element naming none, and past the innermost 8 a note of how many more (D-196). `to_text` writes into the
/// marshalling bytes of the base frame or of any frame on the chain.
#[test]
fn r_sbx_19_the_host_walks_the_frames_from_the_top_through_their_links() {
    let like = goal("x: Number -> Number", "", &input("x"));
    let limits = Limits {
        fuel: 100,
        memory: 1 << 16,
    };
    let chain = |f: &mut Func| {
        for k in 0..10 {
            let link = if k == 0 { 0 } else { BOTTOM + 64 * (k - 1) };
            frame_header(f, BOTTOM + 64 * k, if k == 4 { 0 } else { k + 1 }, link);
        }
        top_frame(f, BOTTOM + 64 * 9);
    };
    let stopped = hostile(|f| {
        chain(f);
        out_of_fuel(f);
    });
    let failure = run_hostile(&stopped, &like, &[num(1)], limits)
        .result
        .expect_err("out of fuel");
    assert_eq!(failure.error, Error::OutOfFuel { max_fuel: 100 });
    assert_eq!(failure.elements, vec![9, 8, 7, 6, 5, 3, 2, 1, 0]);
    let notes = failure.diagnostic("G", Span::new(0, 1)).notes;
    let items = notes
        .iter()
        .filter(|note| note.starts_with("this happened at item"))
        .count();
    assert_eq!(items, 8, "{notes:?}");
    assert_eq!(notes.last().map(String::as_str), Some("and 1 more enclosing list"));
    for ptr in [abi::FRAME_MARSHAL.cast_signed(), BOTTOM + 64 * 9 + 16, BOTTOM + 16] {
        let written = hostile(|f| {
            chain(f);
            to_text_at(f, ptr);
        });
        let done = run_hostile(&written, &like, &[num(1)], limits);
        assert_eq!(done.result, Ok(num(0)), "{ptr}");
    }
}

#[test]
fn r_sbx_04_a_result_that_is_not_a_value_is_vl0607() {
    let like = goal("xs: List<Number> -> List<Number>", "", &input("xs"));
    let result = RESULT.cast_signed();
    // The list at `ptr` of `len` items, as the result: `ptr` and `len` in the result slot, and for a list the host
    // would otherwise read, the size of `len` numbers before it.
    let list = |ptr: i32, len: i32| {
        hostile(move |f| {
            if ptr >= 8 {
                let size = 16 + 16 * i64::from(len);
                f.ops([I::I32Const(ptr - 8), I::I64Const(size), I::I64Store(mem(0, 3))]);
            }
            f.ops([I::I32Const(result), I::I32Const(ptr), I::I32Store(mem(0, 2))]);
            f.ops([I::I32Const(result), I::I32Const(len), I::I32Store(mem(4, 2))]);
            f.op(I::I32Const(result));
        })
    };
    let xs = Value::list(vec![num(1), num(2)]);
    let run = |bytes: &[u8]| run_hostile(bytes, &like, std::slice::from_ref(&xs), Limits::SYSTEM).result;
    let frame = (abi::FRAME_AREA + 64).cast_signed();
    // A length above `max_list_size` whose items and size are there to read, items outside the memory, an address
    // with no room for the size before it, and a list whose size prefix is not its size.
    assert_eq!(run(&list(frame, 10_001)), internal());
    assert_eq!(run(&list(-64, 2)), internal());
    assert_eq!(run(&list(0, 0)), internal());
    let wrong = hostile(|f| {
        f.ops([I::I32Const(frame - 8), I::I64Const(16), I::I64Store(mem(0, 3))]);
        f.ops([I::I32Const(result), I::I32Const(frame), I::I32Store(mem(0, 2))]);
        f.ops([I::I32Const(result), I::I32Const(1), I::I32Store(mem(4, 2))]);
        f.op(I::I32Const(result));
    });
    assert_eq!(run(&wrong), internal());
    // At `max_list_size`, the same list is read.
    assert_eq!(run(&list(frame, 10_000)), Ok(Value::list(vec![num(0); 10_000])));
    // The input list itself, which the host wrote, is one: the first input's slot holds its address and length.
    let echo = hostile(|f| {
        f.ops([
            I::I32Const(result),
            I::LocalGet(0),
            I::I64Load(mem(0, 3)),
            I::I64Store(mem(0, 3)),
        ]);
        f.op(I::I32Const(result));
    });
    assert_eq!(run(&echo), Ok(xs.clone()));
}

#[test]
fn r_sbx_11_decoding_stops_at_what_a_run_could_have_made() {
    // A list of `max_list_size` lists, every one of them the input list: far more than the run was charged for or
    // given, so the host stops reading (R-SBX-11). The memory claims the outer list's true size, so only the
    // budget stops it.
    let body = format!(
        r#"{{"kind": "list", "of": {{"t": "List", "of": {{"t": "Number"}}}}, "items": [{}]}}"#,
        input("xs")
    );
    let like = goal("xs: List<Number> -> List<List<Number>>", "", &body);
    let result = RESULT.cast_signed();
    let area = (abi::BASE_FRAME_BYTES + abi::FRAME_AREA).cast_signed();
    let count = i32::try_from(MAX_LIST_SIZE).expect("fits");
    let aliased = hostile(|f| {
        let i = f.local(V::I32);
        f.ops([I::I32Const(0), I::LocalSet(i), I::Block(Empty), I::Loop(Empty)]);
        f.ops([I::LocalGet(i), I::I32Const(count), I::I32GeU, I::BrIf(1)]);
        f.ops([I::I32Const(area), I::LocalGet(i), I::I32Const(8), I::I32Mul, I::I32Add]);
        f.ops([I::LocalGet(0), I::I64Load(mem(0, 3)), I::I64Store(mem(0, 3))]);
        f.ops([
            I::LocalGet(i),
            I::I32Const(1),
            I::I32Add,
            I::LocalSet(i),
            I::Br(0),
            I::End,
            I::End,
        ]);
        let size = 16 + i64::from(count) * (16 + 16 * 1000);
        f.ops([I::I32Const(area - 8), I::I64Const(size), I::I64Store(mem(0, 3))]);
        f.ops([I::I32Const(result), I::I32Const(area), I::I32Store(mem(0, 2))]);
        f.ops([I::I32Const(result), I::I32Const(count), I::I32Store(mem(4, 2))]);
        f.op(I::I32Const(result));
    });
    let xs = Value::list((0..1000).map(num).collect());
    let limits = Limits {
        fuel: MAX_FUEL,
        memory: 1 << 16,
    };
    assert_eq!(run_hostile(&aliased, &like, &[xs], limits).result, internal());
}

#[test]
fn r_sbx_11_lists_of_nothing_are_read_back_only_as_far_as_a_run_paid_for_them() {
    // `max_list_size` lists of `Nothing` of every length up to it: 16 bytes each, but 5·10⁷ items for the host to
    // make, and the module paid for none. Each length is made once, and only as far as the fuel spent, the inputs'
    // and the literals' lists of `Nothing` go (R-SBX-11, D-120).
    let like = goal(
        "x: Number -> List<List<Nothing>>",
        "",
        r#"{"kind": "list", "of": {"t": "List", "of": {"t": "Nothing"}}, "items": []}"#,
    );
    let result = RESULT.cast_signed();
    let area = (abi::BASE_FRAME_BYTES + abi::FRAME_AREA).cast_signed();
    let shared = result + 64;
    let count = i32::try_from(MAX_LIST_SIZE).expect("fits");
    let lengths = hostile(|f| {
        let i = f.local(V::I32);
        f.ops([I::I32Const(shared - 8), I::I64Const(16), I::I64Store(mem(0, 3))]);
        f.ops([I::I32Const(0), I::LocalSet(i), I::Block(Empty), I::Loop(Empty)]);
        f.ops([I::LocalGet(i), I::I32Const(count), I::I32GeU, I::BrIf(1)]);
        f.ops([I::I32Const(area), I::LocalGet(i), I::I32Const(8), I::I32Mul, I::I32Add]);
        f.ops([I::I32Const(shared), I::I32Store(mem(0, 2))]);
        f.ops([I::I32Const(area), I::LocalGet(i), I::I32Const(8), I::I32Mul, I::I32Add]);
        f.ops([I::LocalGet(i), I::I32Store(mem(4, 2))]);
        f.ops([
            I::LocalGet(i),
            I::I32Const(1),
            I::I32Add,
            I::LocalSet(i),
            I::Br(0),
            I::End,
            I::End,
        ]);
        let size = 16 + 16 * i64::from(count);
        f.ops([I::I32Const(area - 8), I::I64Const(size), I::I64Store(mem(0, 3))]);
        f.ops([I::I32Const(result), I::I32Const(area), I::I32Store(mem(0, 2))]);
        f.ops([I::I32Const(result), I::I32Const(count), I::I32Store(mem(4, 2))]);
        f.op(I::I32Const(result));
    });
    let limits = Limits {
        fuel: MAX_FUEL,
        memory: 1 << 20,
    };
    assert_eq!(run_hostile(&lengths, &like, &[num(1)], limits).result, internal());

    // A run that makes such lists pays for their items, and gets them back: here as the interpreter does.
    let nothing = r#"{"kind": "literal", "type": {"t": "Nothing"}, "value": null}"#;
    let inner = collection("map", &builtin("range", &[&local("i")]), "v", nothing);
    let body = collection("map", &builtin("range", &[&input("x")]), "i", &inner);
    let ir = goal_ir("x: Number -> List<List<Nothing>>", &body);
    let loaded = sandbox().load(&emit(&ir).expect("emits")).expect("loads");
    let made = loaded.run(&[num(200)], Limits::SYSTEM, &unwatched());
    let (value, spent) = interpret(&ir, vec![num(200)], Limits::SYSTEM).expect("runs");
    assert_eq!((made.result, made.spent), (Ok(value), spent));
    // So does one that returns its input's, or a literal's, which it did not pay for.
    let echo = goal_ir("xs: List<Nothing> -> List<Nothing>", &input("xs"));
    let xs = Value::list(vec![Value::Nothing; 5000]);
    let echoed = run(&emit(&echo).expect("emits"), std::slice::from_ref(&xs), Limits::SYSTEM);
    assert_eq!(echoed.result, Ok(xs));
    let literal = r#"{"kind": "literal", "type": {"t": "List", "of": {"t": "Nothing"}}, "value": [null, null, null]}"#;
    let literal = goal_ir("x: Number -> List<Nothing>", literal);
    let constant = run(&emit(&literal).expect("emits"), &[num(1)], Limits::SYSTEM);
    assert_eq!(constant.result, Ok(Value::list(vec![Value::Nothing; 3])));
}

/// A module whose `velme_run` calls itself until its stack runs out, run as `x: Number -> Number`.
fn stack_exhausting() -> Vec<u8> {
    let mut assembly = Assembly::default();
    runtime::define(&mut assembly);
    let run = assembly.reserve();
    let mut f = Func::new(&[V::I32], &[V::I32]);
    f.ops([I::LocalGet(0), I::Call(run)]);
    assembly.define(run, f);
    assembly.finish(&[], Rt::Alloc.index(), run).expect("a module")
}

/// The limits a stack-exhausting module runs out of stack within, not of fuel.
fn stack_limits() -> Limits {
    Limits {
        fuel: MAX_FUEL,
        ..Limits::SYSTEM
    }
}

/// A body whose expressions are at `MAX_DEPTH`, and the inputs it runs on.
fn deepest_body() -> (Module, [Value; 4]) {
    let mut deep = number("1");
    for _ in 0..MAX_DEPTH - 3 {
        deep = binary("add", &number("1"), &deep);
    }
    let module = emit(&valid_ir(&program(EVERYTHING), &document(&item(&deep, &input("s"))))).expect("emits");
    let inputs = [
        Value::list(vec![]),
        Value::list(vec![]),
        Value::text("s"),
        Value::Nothing,
    ];
    (module, inputs)
}

#[test]
fn a_module_that_uses_all_its_stack_is_vl0607_and_nothing_worse() {
    // `runtime/31` §6: the WASM stack is 4 MiB on every host, and running out of it is a trap, not the end of the
    // thread's own stack. Wasmtime's fuel would stop it later.
    let like = goal("x: Number -> Number", "", &input("x"));
    let done = run_hostile(&stack_exhausting(), &like, &[num(1)], stack_limits());
    assert_eq!((done.result, done.backstop), (internal(), None));
}

#[test]
fn the_deepest_body_the_validator_allows_runs_within_the_stack() {
    // `runtime/31` §6: expressions at `MAX_DEPTH`, and collection nodes at `MAX_COLLECTION_NESTING` inside them.
    let (module, inputs) = deepest_body();
    let Ok(Value::Record(record)) = run(&module, &inputs, Limits::SYSTEM).result else {
        panic!("a record");
    };
    assert_eq!(record.get("k"), Some(&num(i64::try_from(MAX_DEPTH - 2).expect("fits"))));

    // `sum(map(xs, a -> sum(map(xs, b -> … a + b …))))`, one `map` in the lambda of the last, as deep as they go.
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let depth = MAX_COLLECTION_NESTING;
    let mut body = binary("add", &local(names[depth - 1]), &local(names[0]));
    for name in names[..depth].iter().rev() {
        body = builtin("sum", &[&collection("map", &input("xs"), name, &body)]);
    }
    let module = goal("xs: List<Number> -> Number", "", &body);
    let xs = Value::list(vec![num(1), num(2), num(3)]);
    let expected = 3i64.pow(u32::try_from(depth).expect("fits") - 1) * 6 * 2;
    assert_eq!(run(&module, &[xs], Limits::SYSTEM).result, Ok(num(expected)));
}

// ---- the fuel backstop ----

#[test]
fn the_fuel_backstop_covers_every_runtime_function() {
    // D-115: K is 4 × the most instructions one paid unit covers, and A is 4 × what runs unpaid. A body's length
    // bounds what it runs between two turns of a loop in it, so a body that outgrows what the constants assume
    // fails here.
    let (add, cmp) = (Rt::NumAdd.instructions(), Rt::NumCmp.instructions());
    // The metering call adds two local gets and a call immediately before MapSort (D-222).
    let mut total = 3;
    let mut date_total = 0;
    for rt in Rt::ALL {
        let body = rt.instructions();
        total += body;
        match rt {
            // A unit pays for a block of bytes, one turn of the loop each.
            Rt::TextEq | Rt::TextChars => assert!(body <= BYTE_INSTRUCTIONS, "{rt:?}: {body}"),
            // Paid after its work, a unit for each item, and a turn adds once (D-126).
            Rt::Sum => assert!(body + add <= SUM_ITEM_INSTRUCTIONS, "{rt:?}: {body} + {add}"),
            // `n·⌈log2(n+1)⌉` units for `n` turns to number the items, at most `⌈log2 n⌉` passes, and in each pass
            // at most `n` runs and `n` items merged: under three turns a unit, a turn comparing once.
            Rt::Sort => assert!(3 * (body + cmp) <= UNIT_INSTRUCTIONS, "{rt:?}: {body} + {cmp}"),
            Rt::MapCmp => assert!(body <= BYTE_INSTRUCTIONS, "{rt:?}: {body}"),
            Rt::MapSort | Rt::MapFind => assert!(
                3 * (body + Rt::MapCmp.instructions()) <= UNIT_INSTRUCTIONS,
                "{rt:?}: {body}"
            ),
            // A unit an item: one turn each, comparing once.
            Rt::Range => assert!(body <= UNIT_INSTRUCTIONS, "{rt:?}: {body}"),
            Rt::Extreme => assert!(body + cmp <= UNIT_INSTRUCTIONS, "{rt:?}: {body} + {cmp}"),
            // No loop: run once for a node, an element or a pair that has paid its unit.
            Rt::Fail
            | Rt::Tick
            | Rt::ChargeFuel
            | Rt::ChargeMemory
            | Rt::Afford
            | Rt::Bump
            | Rt::SatAdd
            | Rt::TextBytes
            | Rt::Blocks
            | Rt::NumAdd
            | Rt::NumSub
            | Rt::NumCmp
            | Rt::Concat
            | Rt::ToText
            | Rt::Pow
            | Rt::Push
            | Rt::PushMap
            | Rt::Pop
            | Rt::Grow
            | Rt::Shrink
            | Rt::TooLong
            | Rt::Word
            | Rt::Alloc => {}
            // Loops whose turns a body's length doesn't bound: measured below, a byte at a time.
            Rt::ToNumber
            | Rt::Escape
            | Rt::Split
            | Rt::Space
            | Rt::JsonString
            | Rt::JsonNumber
            | Rt::Skip
            | Rt::Extent
            | Rt::Reverse
            | Rt::Search
            | Rt::TrimBounds
            | Rt::Trim
            | Rt::Lower
            | Rt::Upper
            | Rt::Replace
            | Rt::StartsWith
            | Rt::EndsWith
            | Rt::TextContains
            | Rt::TextIdentity
            | Rt::Join
            | Rt::CsvScan
            | Rt::SplitCsv
            | Rt::LenientNumber
            | Rt::ParseNumber
            | Rt::Bound
            | Rt::Index
            | Rt::SliceBounds
            | Rt::DivTen
            | Rt::RoundPlaces
            | Rt::ToFixed => {}
            Rt::DateInteger
            | Rt::DateNumber
            | Rt::DateCivil
            | Rt::DateDay
            | Rt::DateMonthLength
            | Rt::DateCheckedDay
            | Rt::DateReadDigits
            | Rt::DateReadIso
            | Rt::DateWriteDigits
            | Rt::DateWriteIso
            | Rt::DateConstruct
            | Rt::DateAddDays
            | Rt::DateAddMonths
            | Rt::DateAddYears
            | Rt::DateMonthsBetween => {
                // Track Date helper sizes with repetition for patterned parsing and ISO writes.
                let calls = match rt {
                    Rt::DateReadDigits => 4 * 3 * 4,
                    Rt::DateWriteDigits => 10,
                    _ => 4,
                };
                date_total += calls * body;
                total -= body;
            }
        }
    }
    // `decode`, `encode_json`, `split` and `to_number` run in each byte's unit what their worst texts make them: a
    // few tight loops a byte, an escape's longer path, the hash and the comparison of a member name in each pass of
    // `decode`. Their figures, measured, are within `BYTE_INSTRUCTIONS` a byte (review finding P4j r1 F2: they were
    // bounded by body lengths, `Extent` once for each list around a byte and a name compared with every field).
    let measured: Vec<(&str, u64)> = decode_costs()
        .into_iter()
        .chain(split_costs())
        .chain(encode_costs())
        .chain(text_csv::costs())
        .collect();
    let worst = measured.iter().map(|(_, cost)| *cost).max().unwrap_or(0);
    assert!(worst <= BYTE_INSTRUCTIONS, "{measured:?}");
    // Tight: the worst within 16 instructions a byte of the constant.
    assert!(worst + 16 > BYTE_INSTRUCTIONS, "{measured:?}");
    // The Date parity tests' per-run `check()` bounds actual emitted work, including a maximum-token format
    // and fully escaped JSON. The separate subtotal here tracks the Date runtime helper bodies.
    assert!(total <= UNIT_INSTRUCTIONS, "{total}");
    assert!(date_total <= UNIT_INSTRUCTIONS, "{date_total}");
    assert_eq!(UNIT_INSTRUCTIONS, TEXT_BLOCK_BYTES * BYTE_INSTRUCTIONS);
    assert_eq!(FUEL_FACTOR, 4 * UNIT_INSTRUCTIONS);
    assert_eq!(FUEL_ALLOWANCE, 4 * (MAX_LIST_SIZE * SUM_ITEM_INSTRUCTIONS + 1024));
    // D-120/D-222: bulk copies only; terminal map comparisons get their own bounded grant.
    assert_eq!(MEMORY_MOVES, 2);
    assert_eq!(MEMORY_FACTOR, 4 * MEMORY_MOVES);
    assert_eq!(backstop_fuel(0, 0), FUEL_ALLOWANCE);
    assert_eq!(
        backstop_fuel(10, 1 << 16),
        10 * FUEL_FACTOR + FUEL_ALLOWANCE + MEMORY_FACTOR * (1 << 16)
    );
    assert_eq!(backstop_fuel(u64::MAX, 0), u64::MAX);
    assert_eq!(backstop_fuel(0, u64::MAX), u64::MAX);
}

#[test]
fn the_fuel_backstop_counts_every_byte_a_bulk_copy_moves() {
    // Wasmtime charges a unit of its fuel per byte `memory.copy` moves, and checks its fuel and the epoch after it
    // (D-120): a hundred copies of a page, paid for by nothing, use at least that many units.
    let like = goal("x: Number -> Number", "", &input("x"));
    let page = i32::try_from(crate::code::PAGE_BYTES).expect("fits");
    let copies = hostile(|f| {
        for _ in 0..100 {
            f.ops([
                I::I32Const(0),
                I::I32Const(page),
                I::I32Const(page),
                crate::runtime::COPY,
            ]);
        }
        f.ops([
            I::I32Const(1),
            I::GlobalSet(G_REASON),
            I::I64Const(0),
            I::GlobalSet(G_FUEL),
        ]);
        f.op(I::Unreachable);
        f.op(I::I32Const(0));
    });
    let run = run_hostile(&copies, &like, &[num(1)], Limits::SYSTEM);
    assert_eq!(run.result, Err(Error::OutOfFuel { max_fuel: MAX_FUEL }.into()));
    assert!(run.wasmtime_fuel.used >= 100 * crate::code::PAGE_BYTES, "{run:?}");
}

#[test]
fn the_costliest_units_stay_within_a_quarter_of_the_backstop() {
    // The work one unit pays for at its most: a text compared a byte at a time, the characters of a text counted,
    // a full list summed before it is paid, and a full list sorted (R-SBX-15's bound, where it is tightest).
    let sandbox = sandbox();
    let quarter = |module: &Module, inputs: &[Value]| {
        let run = sandbox
            .load(module)
            .expect("loads")
            .run(inputs, Limits::SYSTEM, &unwatched());
        assert!(run.result.is_ok(), "{run:?}");
        assert_eq!(run.backstop, None);
        assert!(run.wasmtime_fuel.within_a_quarter(), "{run:?}");
        run
    };
    let long = Value::text(&"ab".repeat(30_000));
    let texts = goal(
        "x: Text, y: Text -> Boolean",
        "",
        &binary("eq", &input("x"), &input("y")),
    );
    quarter(&texts, &[long.clone(), long.clone()]);
    let chars = goal("x: Text -> Number", "", &builtin("length", &[&input("x")]));
    quarter(&chars, &[long]);
    let full = Value::list((0..10_000).map(num).collect());
    let sum = goal("xs: List<Number> -> Number", "", &builtin("sum", &[&input("xs")]));
    // A sum is charged after its work, so with no fuel it is all unpaid: what A allows for (D-115).
    let unpaid = sandbox.load(&sum).expect("loads").run(
        std::slice::from_ref(&full),
        Limits {
            fuel: 1,
            ..Limits::SYSTEM
        },
        &unwatched(),
    );
    assert_eq!(unpaid.result.as_ref().expect_err("stops").code(), Code::BudgetExceeded);
    assert_eq!(unpaid.backstop, None);
    assert!(unpaid.wasmtime_fuel.within_a_quarter(), "{unpaid:?}");
    quarter(&sum, std::slice::from_ref(&full));
    let key = binary("sub", &number("0"), &local("v"));
    let sort = format!(
        r#"{{"kind": "sort_by", "list": {}, "key": {{"param": "v", "body": {key}}}, "descending": false}}"#,
        input("xs")
    );
    quarter(&goal("xs: List<Number> -> List<Number>", "", &sort), &[full]);
}

/// A goal `G(xs: List<W>, a: W, b: W)` giving `output` by `body`, where the record `W` has `width` numbers.
fn wide_goal(width: usize, output: &str, body: &str) -> velme_ir::ValidIr {
    let fields: Vec<String> = (0..width).map(|i| format!("f{i}")).collect();
    let declared: String = fields.iter().map(|f| format!("    {f}: Number\n")).collect();
    let source = format!(
        "language: velme/0.3\n\ntype W:\n{declared}\ngoal G(xs: List<W>, a: W, b: W) -> {output}:\n    plan: \"x\"\n"
    );
    let listed: Vec<String> = fields
        .iter()
        .map(|f| format!(r#"["{f}", {{"t": "Number"}}]"#))
        .collect();
    let w = r#"{"t": "Record", "name": "W"}"#;
    let ir = format!(
        r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "G",
            "types": {{"W": {{"fields": [{}]}}}},
            "domains": {{}}, "inputs": [["xs", {{"t": "List", "of": {w}}}], ["a", {w}], ["b", {w}]], "output": {}, "body": {body}}}"#,
        listed.join(", "),
        ty_ir(output)
    );
    valid_ir(&program(&source), &ir)
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(16))]

    /// Very wide records compared, sorted, filtered and rebuilt: every byte they take is copied, and Wasmtime charges
    /// each (D-120), yet no run comes near a quarter of its backstop, and each gives what the interpreter gives.
    #[test]
    fn r_sbx_15_wide_records_stay_within_a_quarter_of_the_backstop(
        width in 1usize..=256,
        len in 0usize..=40,
        seed in 0i64..1000,
        same in proptest::bool::ANY,
    ) {
        let record = |shift: i64| {
            let fields = (0..width).map(|i| {
                let i = i64::try_from(i).expect("fits");
                (format!("f{i}"), num((seed + shift + 7 * i) % 5 - 2))
            });
            Value::record("W", fields.collect())
        };
        let xs = Value::list((0..len).map(|j| record(i64::try_from(j).expect("fits") * 31)).collect());
        let a = record(0);
        let b = if same { record(0) } else { record(1) };
        let w = |name: &str| field(&local("w"), name);
        let last = format!("f{}", width - 1);
        let rebuilt = format!(
            r#"{{"kind": "record", "type": "W", "fields": {{{}}}}}"#,
            (0..width).map(|i| format!(r#""f{i}": {}"#, w(&format!("f{i}")))).collect::<Vec<_>>().join(", ")
        );
        let sorted = format!(
            r#"{{"kind": "sort_by", "list": {}, "key": {{"param": "w", "body": {}}}, "descending": true}}"#,
            input("xs"),
            w(&last)
        );
        let equal = binary("and", &binary("eq", &input("a"), &input("b")), &binary("eq", &input("xs"), &input("xs")));
        for (output, body) in [
            ("Boolean", equal),
            ("List<W>", sorted),
            ("List<W>", collection("filter", &input("xs"), "w", &binary("ge", &w("f0"), &number("0")))),
            ("List<W>", collection("map", &input("xs"), "w", &rebuilt)),
        ] {
            let ir = wide_goal(width, output, &body);
            let inputs = vec![xs.clone(), a.clone(), b.clone()];
            let run = run(&emit(&ir).expect("emits"), &inputs, Limits::SYSTEM);
            proptest::prop_assert_eq!(run.backstop, None);
            proptest::prop_assert!(run.wasmtime_fuel.within_a_quarter(), "{:?}", run.wasmtime_fuel);
            let interpreted = interpret(&ir, inputs, Limits::SYSTEM);
            proptest::prop_assert_eq!(run.result.map(|value| (value, run.spent)), interpreted);
        }
    }
}

// ---- the watchdog ----

#[test]
fn ac_sbx_08_a_run_past_its_wall_clock_is_vl0603() {
    // The injected clock: a number the test moves, and a watchdog that reads it (D-51, D-115).
    let now = Arc::new(AtomicU64::new(0));
    let max_wall_clock = 1_000;
    let clock = Arc::clone(&now);
    let watchdog = Interrupt::new(move || clock.load(Ordering::SeqCst) > max_wall_clock);
    let loaded = sandbox().load(&squares()).expect("loads");
    let in_time = loaded.run(&[num(100)], Limits::SYSTEM, &watchdog);
    assert_eq!(in_time.result, Ok(num(328_350)));
    now.store(max_wall_clock + 1, Ordering::SeqCst);
    let late = loaded.run(&[num(100)], Limits::SYSTEM, &watchdog);
    let failure = late.result.expect_err("stopped");
    // `VL0603`, the one outcome that is not reproducible (D-10): no limit of the run's own was hit.
    assert_eq!(failure.error, Error::Interrupted);
    assert_eq!(failure.code(), Code::Timeout);
    assert_eq!(late.backstop, None);
    assert!(late.spent.fuel < in_time.spent.fuel);
}

#[test]
fn ac_sbx_08_the_watchdog_is_asked_at_every_tick_until_it_stops_the_module() {
    // A module that never ends and never pays, with fuel without end: only the watchdog stops it. It is asked when
    // the run starts and then at each tick of the engine's own ticker; here it gives in the third time.
    let like = goal("x: Number -> Number", "", &input("x"));
    let spinning = hostile(|f| f.ops([I::Loop(Empty), I::Br(0), I::End, I::I32Const(0)]));
    let asked = Arc::new(AtomicU64::new(0));
    let count = Arc::clone(&asked);
    let watchdog = Interrupt::new(move || count.fetch_add(1, Ordering::SeqCst) >= 2);
    let limits = Limits {
        fuel: u64::MAX,
        ..Limits::SYSTEM
    };
    let program = sandbox().load_bytes(&spinning, &like).expect("loads");
    let stopped = program.run(&[num(1)], limits, &watchdog);
    assert_eq!(stopped.result, Err(Error::Interrupted.into()));
    assert_eq!(stopped.backstop, None);
    assert_eq!(asked.load(Ordering::SeqCst), 3);
}

#[test]
fn ac_sbx_08_a_watchdog_out_of_time_during_the_hosts_setup_is_vl0603_not_vl0607() {
    // The epoch passes its deadline while the host instantiates the module and writes its inputs, as it does when the
    // ticker fires then: the watchdog is first asked at the call, so the run started and is stopped by it there.
    let asked = Arc::new(AtomicU64::new(0));
    let count = Arc::clone(&asked);
    let watchdog = Interrupt::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        true
    });
    let program = sandbox().load(&squares()).expect("loads").with_ticks_before_call(2);
    let late = program.run(&[num(100)], Limits::SYSTEM, &watchdog);
    assert!(late.started);
    let failure = late.result.expect_err("stopped");
    assert_eq!(failure.code(), Code::Timeout);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

// ---- the cache ----

#[cfg(unix)]
#[test]
fn ac_sbx_07_deleting_the_cache_changes_nothing_and_the_file_comes_back() {
    let scratch = Scratch::new("cache");
    let cache = scratch.0.join("velme").join("wasm");
    let sandbox = Sandbox::new(Some(cache_dir(&cache))).expect("a sandbox");
    let module = squares();
    let once = |sandbox: &Sandbox| {
        sandbox
            .load(&module)
            .expect("loads")
            .run(&[num(100)], Limits::SYSTEM, &unwatched())
    };
    // The next run is another process, with a sandbox of its own: one sandbox compiles a module once.
    let next = || Sandbox::new(Some(cache_dir(&cache))).expect("a sandbox");
    let first = once(&sandbox);
    assert_eq!(first.result, Ok(num(328_350)));
    let files = cached_files(&cache);
    assert_eq!(files.len(), 1, "{files:?}");
    // `<BLAKE3 of the module>-<compatibility hash>.cwasm` (R-SBX-13), and nothing temporary left behind.
    let name = files[0].file_name().and_then(|n| n.to_str()).expect("a name");
    let hash = blake3::hash(module.bytes()).to_hex();
    assert!(
        name.starts_with(&format!("{hash}-")) && name.ends_with(".cwasm"),
        "{name}"
    );
    assert_eq!(name.len(), 64 + 1 + 16 + ".cwasm".len());
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| std::fs::metadata(path).expect("there").permissions().mode() & 0o777;
        assert_eq!(mode(&cache), 0o700);
        assert_eq!(mode(&files[0]), 0o600);
    }
    // Loaded from the file the second time: it is not written again.
    let written = std::fs::metadata(&files[0])
        .expect("the file")
        .modified()
        .expect("a time");
    assert_eq!(once(&sandbox), first);
    assert_eq!(once(&next()), first);
    assert_eq!(
        std::fs::metadata(&files[0])
            .expect("the file")
            .modified()
            .expect("a time"),
        written
    );

    std::fs::remove_dir_all(&cache).expect("deletes");
    assert_eq!(once(&next()), first);
    assert_eq!(cached_files(&cache), files);

    // A file that does not load is deleted and the module compiled again (R-SBX-14).
    std::fs::write(&files[0], b"not a compiled module").expect("writes");
    assert_eq!(once(&next()), first);
    assert_eq!(cached_files(&cache), files);
    assert_ne!(std::fs::read(&files[0]).expect("reads"), b"not a compiled module");
    // Another module is another file.
    sandbox
        .load(&goal("x: Number -> Number", "", &input("x")))
        .expect("loads");
    assert_eq!(cached_files(&cache).len(), 2);
    // With no directory, nothing is written anywhere.
    assert_eq!(once(&Sandbox::new(None).expect("a sandbox")), first);
    assert_eq!(cached_files(&cache).len(), 2);
    assert_eq!(sandbox.cache_off(), None);
}

/// Off Unix there is no disk cache in v0.1 (D-120): a directory given is never written, and the runtime can say so.
#[cfg(not(unix))]
#[test]
fn ac_sbx_07_there_is_no_disk_cache_off_unix() {
    let scratch = Scratch::new("cache");
    let cache = scratch.0.join("velme").join("wasm");
    let sandbox = Sandbox::new(Some(cache_dir(&cache))).expect("a sandbox");
    let run = sandbox
        .load(&squares())
        .expect("loads")
        .run(&[num(100)], Limits::SYSTEM, &unwatched());
    assert_eq!(run.result, Ok(num(328_350)));
    assert_eq!(cached_files(&cache), Vec::<PathBuf>::new());
    assert!(sandbox.cache_off().is_some());
}

#[test]
fn ac_sbx_09_a_cwasm_under_the_project_is_never_read() {
    // T-11: a cloned project ships compiled modules where a cache might be looked for, under the very name the
    // cache would use. The cache is the user's directory, and only a file directly in it is ever loaded.
    let scratch = Scratch::new("planted");
    let user = scratch.0.join("user-cache").join("velme").join("wasm");
    let project = scratch.0.join("project");
    let sandbox = Sandbox::new(Some(cache_dir(&user))).expect("a sandbox");
    let module = squares();
    let cache = sandbox.cache().expect("a cache");
    let name = cache.path(module.bytes());
    let name = name.file_name().expect("a name");
    let garbage = b"\x7fELF not a module Velme compiled".as_slice();
    let mut planted = Vec::new();
    for dir in [
        project.join(".velme"),
        project.join(".velme").join("cache").join("wasm"),
    ] {
        std::fs::create_dir_all(&dir).expect("a directory");
        for file in [dir.join(name), dir.join("module.cwasm")] {
            std::fs::write(&file, garbage).expect("plants");
            planted.push(file);
        }
    }
    // The goal compiles from its IR and runs, from inside the project too.
    let done = sandbox
        .load(&module)
        .expect("loads")
        .run(&[num(100)], Limits::SYSTEM, &unwatched());
    assert_eq!(done.result, Ok(num(328_350)));

    // The loader refuses every path outside the configured directory before it touches the disk: the files are
    // neither loaded nor deleted as ones that failed to load.
    let outside = [
        planted.clone(),
        vec![
            user.join("deeper").join(name),
            user.join("..").join("wasm").join(name),
            user.join(name).join(".."),
            user.with_file_name("other").join(name),
            user.join("module.json"),
            user.clone(),
            PathBuf::from(name),
        ],
    ]
    .concat();
    for path in &outside {
        assert_eq!(cache.read(path), Err(Refused::Outside), "{}", path.display());
    }
    #[cfg(unix)]
    {
        let real = cached_files(&user).remove(0);
        assert_eq!(real.file_name(), Some(name));
        assert!(cache.read(&real).expect("reads").is_some());
        assert_eq!(cache.read(&user.join("absent.cwasm")), Ok(None));
    }
    for file in &planted {
        assert_eq!(std::fs::read(file).expect("still there"), garbage, "{}", file.display());
    }
    assert_eq!(cached_files(&project.join(".velme")).len(), 3);
}

/// R-SBX-20: a directory that is a symbolic link, or open to its group or to others, is refused on its open handle
/// and never changed; a file that is a symbolic link is refused. Either turns the disk cache off for the process,
/// and the goal still runs, compiled.
#[cfg(unix)]
#[test]
fn r_sbx_20_a_cache_that_is_not_the_users_alone_is_not_used() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let scratch = Scratch::new("refused");
    let module = squares();
    let expected = Ok(num(328_350));
    let runs = |sandbox: &Sandbox| {
        let run = sandbox.load(&module).expect("loads");
        run.run(&[num(100)], Limits::SYSTEM, &unwatched()).result
    };
    let mode = |path: &Path| std::fs::symlink_metadata(path).expect("there").permissions().mode() & 0o777;

    // A file in the cache that is a symbolic link, to a planted module under the very name the cache uses.
    let user = scratch.0.join("user");
    let sandbox = Sandbox::new(Some(cache_dir(&user))).expect("a sandbox");
    let cache = sandbox.cache().expect("a cache");
    let planted = scratch.0.join("planted.cwasm");
    std::fs::write(&planted, b"not a module").expect("plants");
    std::fs::create_dir_all(&user).expect("a directory");
    std::fs::set_permissions(&user, std::fs::Permissions::from_mode(0o700)).expect("closes");
    let path = cache.path(module.bytes());
    symlink(&planted, &path).expect("links");
    assert_eq!(cache.read(&path), Err(Refused::Unusable(Unusable::File)));
    assert_eq!(runs(&sandbox), expected);
    assert!(
        std::fs::symlink_metadata(&path)
            .expect("there")
            .file_type()
            .is_symlink()
    );
    assert!(sandbox.cache_off().is_some_and(|note| note.contains("symbolic link")));
    // Off for the process: the link gone, the cache is still not used.
    std::fs::remove_file(&path).expect("unlinks");
    assert_eq!(runs(&sandbox), expected);
    assert_eq!(cached_files(&user), Vec::<PathBuf>::new());

    // A directory that is a symbolic link, to one that would pass.
    let target = scratch.0.join("target");
    std::fs::create_dir_all(&target).expect("a directory");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).expect("closes");
    let link = scratch.0.join("link");
    symlink(&target, &link).expect("links");
    let linked = Sandbox::new(Some(cache_dir(&link))).expect("a sandbox");
    let through = linked.cache().expect("a cache");
    let name = path.file_name().expect("a name");
    assert_eq!(
        through.read(&link.join(name)),
        Err(Refused::Unusable(Unusable::Directory))
    );
    assert_eq!(runs(&linked), expected);
    assert_eq!(cached_files(&target), Vec::<PathBuf>::new());

    // A directory its group, or others, can reach: refused, and left as it is.
    for open in [0o777, 0o750, 0o710, 0o701] {
        let dir = scratch.0.join(format!("open-{open:o}"));
        std::fs::create_dir_all(&dir).expect("a directory");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(open)).expect("opens");
        let opened = Sandbox::new(Some(cache_dir(&dir))).expect("a sandbox");
        let cache = opened.cache().expect("a cache");
        assert_eq!(cache.read(&dir.join(name)), Err(Refused::Unusable(Unusable::Open)));
        assert_eq!(runs(&opened), expected);
        assert_eq!(cached_files(&dir), Vec::<PathBuf>::new());
        assert_eq!(mode(&dir), open);
        assert!(
            opened
                .cache_off()
                .is_some_and(|note| note.contains(&dir.display().to_string()))
        );
    }
}

/// T-11: a cache directory is checked to lie outside the project when it is given, and again each time it is opened,
/// before and after it is made. One whose path is moved into the project in between, by a symbolic link where a
/// directory was missing, is not made, read or written there, and turns the disk cache off; the goal still runs.
#[cfg(unix)]
#[test]
fn t_11_a_cache_directory_moved_into_the_project_is_not_used() {
    use std::os::unix::fs::symlink;
    let scratch = Scratch::new("moved");
    let project = scratch.0.join("project");
    std::fs::create_dir_all(&project).expect("a project");
    let dir = scratch.0.join("later").join("velme").join("wasm");
    let checked = CacheDir::new(dir.clone(), &project).expect("outside the project, for now");
    assert_eq!(checked.path(), dir);
    symlink(&project, scratch.0.join("later")).expect("links");
    let inside = Unusable::Misplaced(crate::Misplaced::Inside);
    assert_eq!(checked.unmade(), Err(inside));
    let sandbox = Sandbox::new(Some(checked.clone())).expect("a sandbox");
    let run = sandbox.load(&squares()).expect("loads");
    assert_eq!(
        run.run(&[num(100)], Limits::SYSTEM, &unwatched()).result,
        Ok(num(328_350))
    );
    assert!(
        sandbox
            .cache_off()
            .is_some_and(|note| note.contains("it is inside the project")),
        "{:?}",
        sandbox.cache_off()
    );
    assert_eq!(std::fs::read_dir(&project).expect("the project").count(), 0);
    // Made already, as by a swap between the checks: refused on the resolved whole path.
    std::fs::create_dir_all(&dir).expect("made through the link");
    assert_eq!(checked.made(), Err(inside));
    // The checks when it is given: a relative path, a `.` or `..` component, a path inside the project, and a link to
    // nowhere, which making the directory would follow.
    use crate::Misplaced::{Dots, Inside, Relative, Unresolved};
    let new = |dir: PathBuf| CacheDir::new(dir, &project).map(|_| ());
    assert_eq!(new(PathBuf::from("velme/wasm")), Err(Relative));
    assert_eq!(new(scratch.0.join("nope/../later/velme/wasm")), Err(Dots));
    assert_eq!(new(scratch.0.join("other/./wasm")), Err(Dots));
    assert_eq!(new(scratch.0.join("later/wasm")), Err(Inside));
    assert_eq!(new(project.join(".velme")), Err(Inside));
    symlink(project.join("missing"), scratch.0.join("dangling")).expect("links");
    assert_eq!(new(scratch.0.join("dangling/velme/wasm")), Err(Unresolved));
    assert_eq!(new(scratch.0.join("other/velme/wasm")), Ok(()));
    assert!(!scratch.0.join("nope").exists() && !scratch.0.join("other").exists());
}

/// R-SBX-20's owner rule, which a test run by one user cannot set up on disk: what `fstat` of the open handle says
/// decides.
#[cfg(unix)]
#[test]
fn r_sbx_20_the_owner_and_the_mode_decide_on_the_handle() {
    use rustix::fs::{FileType, Mode};
    let me = 501;
    let dir = |mode, owner| crate::cache::verdict(FileType::Directory, Mode::from_bits_truncate(mode), owner, me, true);
    let file =
        |mode, owner| crate::cache::verdict(FileType::RegularFile, Mode::from_bits_truncate(mode), owner, me, false);
    assert_eq!(dir(0o700, me), Ok(()));
    assert_eq!(dir(0o500, me), Ok(()));
    assert_eq!(dir(0o700, 0), Err(Unusable::Owner));
    assert_eq!(dir(0o700, 502), Err(Unusable::Owner));
    for open in [0o770, 0o707, 0o710, 0o701, 0o740, 0o704] {
        assert_eq!(dir(open, me), Err(Unusable::Open), "{open:o}");
    }
    let not_a_dir = crate::cache::verdict(FileType::Symlink, Mode::from_bits_truncate(0o700), me, me, true);
    assert_eq!(not_a_dir, Err(Unusable::Directory));
    assert_eq!(file(0o600, me), Ok(()));
    assert_eq!(file(0o644, me), Ok(()));
    assert_eq!(file(0o600, 0), Err(Unusable::File));
    assert_eq!(file(0o620, me), Err(Unusable::File));
    assert_eq!(file(0o602, me), Err(Unusable::File));
    for kind in [FileType::Symlink, FileType::Fifo, FileType::Directory] {
        let wrong = crate::cache::verdict(kind, Mode::from_bits_truncate(0o600), me, me, false);
        assert_eq!(wrong, Err(Unusable::File), "{kind:?}");
    }
}

/// A loaded module is its own: programs and the sandbox can be used from any thread.
#[test]
fn a_program_runs_from_many_threads_at_once() {
    fn shared<T: Send + Sync>() {}
    shared::<Sandbox>();
    shared::<Program>();
    let loaded = sandbox().load(&squares()).expect("loads");
    let first = loaded.run(&[num(100)], Limits::SYSTEM, &unwatched());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| assert_eq!(loaded.run(&[num(100)], Limits::SYSTEM, &unwatched()), first));
        }
    });
}

// ---- what a process keeps between runs (D-133) ----

/// Each IR is emitted once a process, a decline too, and the module kept is the one [`emit`] gives; at most
/// `MAX_KEPT` are kept, the least recently used dropped first (R-SBX-13, D-133).
#[test]
fn d_133_each_ir_is_emitted_once_a_process() {
    let modules = Modules::new();
    let ir = goal_ir("x: Number -> Number", &squares_body());
    let first = modules.emit(&ir).expect("emits");
    assert_eq!(*first, emit(&ir).expect("emits"));
    assert!(Arc::ptr_eq(&first, &modules.emit(&ir).expect("emits")), "emitted again");
    // The same IR validated again has the same hash, so its module is the one kept.
    let same = goal_ir("x: Number -> Number", &squares_body());
    assert!(Arc::ptr_eq(&first, &modules.emit(&same).expect("emits")));
    let nothing = r#"{"kind": "literal", "type": {"t": "Nothing"}, "value": null}"#;
    let found = unary(
        "is_empty",
        &collection(
            "find",
            &collection("map", &input("xs"), "x", nothing),
            "y",
            r#"{"kind": "literal", "type": {"t": "Boolean"}, "value": true}"#,
        ),
    );
    let declined = nothing_goal("Boolean", r#"{"t": "Boolean"}"#, &found);
    let why = Err(EmitError::Declined("a type that holds Nothing"));
    assert_eq!(modules.emit(&declined), why);
    assert_eq!(modules.emit(&declined), why);
    assert_eq!(modules.len(), 2);
    for k in 0..MAX_KEPT {
        let k = i64::try_from(k).expect("fits");
        let body = binary(
            "add",
            &input("x"),
            &format!(r#"{{"kind": "literal", "type": {{"t": "Number"}}, "value": {k}}}"#),
        );
        modules.emit(&goal_ir("x: Number -> Number", &body)).expect("emits");
    }
    assert_eq!(modules.len(), MAX_KEPT);
}

/// What is kept is bounded by its bytes too, whatever their count: the least recently used are dropped until a new
/// one fits, and one larger than the bound alone is kept alone (D-133).
#[test]
fn d_133_what_a_process_keeps_is_bounded_by_its_bytes() {
    let mut kept = Lru::default();
    let third = MAX_KEPT_BYTES / 3;
    for k in 0..3_u8 {
        assert_eq!(kept.keep(k, k, third), k);
    }
    assert_eq!(kept.len(), 3);
    assert_eq!(kept.get(&0), Some(0));
    kept.keep(3, 3, third);
    assert_eq!(kept.len(), 3);
    assert!(!kept.contains(&1), "the least recently used is dropped");
    assert!(kept.contains(&0) && kept.contains(&2) && kept.contains(&3));
    kept.keep(4, 4, MAX_KEPT_BYTES + 1);
    assert_eq!(kept.len(), 1);
    assert!(kept.contains(&4));
    kept.keep(5, 5, 1);
    assert_eq!(kept.len(), 1, "nothing fits beside it");
    assert!(kept.contains(&5));
}

/// The run threads are kept and reused, at most `MAX_WASM_RUNS` of them, and nothing of a run is left on one for the
/// next: a run that ran out of fuel, one the watchdog stopped and one that trapped leave the next run on the same
/// thread what it is on a fresh sandbox, its fuel, memory and Wasmtime fuel too (D-133, D-120).
#[test]
fn d_133_run_threads_are_reused_and_keep_nothing_of_a_run() {
    let fresh = run(&squares(), &[num(100)], Limits::SYSTEM);
    assert_eq!(fresh.result, Ok(num(328_350)));
    let sandbox = sandbox();
    assert_eq!(sandbox.idle_threads(), 0, "made when a run asks");
    let loaded = sandbox.load(&squares()).expect("loads");
    assert_eq!(loaded.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh);
    assert_eq!(sandbox.idle_threads(), 1);
    let starved = Limits {
        fuel: 10,
        ..Limits::SYSTEM
    };
    let short = loaded.run(&[num(100)], starved, &unwatched());
    assert_eq!(
        short.result.expect_err("out of fuel").error,
        Error::OutOfFuel { max_fuel: 10 }
    );
    assert_eq!(loaded.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh);
    let stopped = loaded.run(&[num(100)], Limits::SYSTEM, &Interrupt::new(|| true));
    assert_eq!(stopped.result.expect_err("stopped").error, Error::Interrupted);
    assert_eq!(loaded.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh);
    let like = goal("x: Number -> Number", "", &input("x"));
    let trapping = sandbox
        .load_bytes(&hostile(|f| f.ops([I::Unreachable, I::I32Const(0)])), &like)
        .expect("loads");
    assert_eq!(trapping.run(&[num(1)], Limits::SYSTEM, &unwatched()).result, internal());
    assert_eq!(loaded.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh);
    assert_eq!(sandbox.idle_threads(), 1, "one thread served every run in turn");
    std::thread::scope(|scope| {
        for _ in 0..2 * MAX_WASM_RUNS {
            scope.spawn(|| assert_eq!(loaded.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh));
        }
    });
    assert!((1..=MAX_WASM_RUNS).contains(&sandbox.idle_threads()));
}

/// A run that used all its stack, the deepest body the validator allows, twice, and a load outside the memory each
/// give on a reused thread what they give on a fresh sandbox, and leave the next run what it is on one (D-133,
/// `runtime/31` §6).
#[test]
fn d_133_a_reused_thread_keeps_nothing_of_a_run_at_its_stack_or_memory_edge() {
    let like = goal("x: Number -> Number", "", &input("x"));
    let exhausting = stack_exhausting();
    let out_of_bounds = hostile(|f| f.ops([I::I32Const(-8), I::I32Load(mem(0, 2))]));
    let (deepest, deep_inputs) = deepest_body();
    let fresh = run(&squares(), &[num(100)], Limits::SYSTEM);
    let fresh_exhausted = run_hostile(&exhausting, &like, &[num(1)], stack_limits());
    let fresh_deepest = run(&deepest, &deep_inputs, Limits::SYSTEM);
    let fresh_out = run_hostile(&out_of_bounds, &like, &[num(1)], Limits::SYSTEM);
    assert_eq!(fresh_exhausted.result, internal());
    assert!(fresh_deepest.result.is_ok());
    assert_eq!(fresh_out.result, internal());

    let sandbox = sandbox();
    let squares = sandbox.load(&squares()).expect("loads");
    let exhausting = sandbox.load_bytes(&exhausting, &like).expect("loads");
    let deepest = sandbox.load(&deepest).expect("loads");
    let out_of_bounds = sandbox.load_bytes(&out_of_bounds, &like).expect("loads");
    assert_eq!(squares.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh);
    assert_eq!(exhausting.run(&[num(1)], stack_limits(), &unwatched()), fresh_exhausted);
    assert_eq!(squares.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh);
    for _ in 0..2 {
        assert_eq!(deepest.run(&deep_inputs, Limits::SYSTEM, &unwatched()), fresh_deepest);
    }
    assert_eq!(squares.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh);
    assert_eq!(out_of_bounds.run(&[num(1)], Limits::SYSTEM, &unwatched()), fresh_out);
    assert_eq!(squares.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh);
    assert_eq!(sandbox.idle_threads(), 1, "one thread served every run in turn");
}

/// A kept thread that has ended is not the run's failure: the run is handed to a new thread instead, and gives what it
/// gives on a fresh sandbox (D-133).
#[test]
fn d_133_a_kept_thread_that_ended_is_replaced() {
    let fresh = run(&squares(), &[num(100)], Limits::SYSTEM);
    let sandbox = sandbox();
    let loaded = sandbox.load(&squares()).expect("loads");
    sandbox.keep_ended_thread();
    assert_eq!(sandbox.idle_threads(), 1);
    assert_eq!(loaded.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh);
    assert_eq!(sandbox.idle_threads(), 1, "the new thread is kept in its place");
    assert_eq!(loaded.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh);
}

/// A host panic on a run thread goes on in the caller's thread, never as `VL0607`, and that thread is not kept: the
/// next run gets another and gives what it gives on a fresh sandbox (D-120 (4), D-133).
#[test]
fn d_133_a_host_panic_goes_on_in_the_caller_and_its_thread_is_not_kept() {
    let sandbox = sandbox();
    let loaded = sandbox.load(&squares()).expect("loads");
    let fresh = loaded.run(&[num(100)], Limits::SYSTEM, &unwatched());
    assert_eq!(sandbox.idle_threads(), 1);
    // The watchdog is host code, asked on the run thread when `velme_run` is called.
    let panicking = Interrupt::new(|| panic!("a host bug"));
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        loaded.run(&[num(100)], Limits::SYSTEM, &panicking)
    }));
    let panic = caught.expect_err("the panic goes on");
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"a host bug"));
    assert_eq!(sandbox.idle_threads(), 0, "the thread that panicked is not kept");
    assert_eq!(loaded.run(&[num(100)], Limits::SYSTEM, &unwatched()), fresh);
    assert_eq!(sandbox.idle_threads(), 1);
}

// ---- what `decode` and `split` run, per paid unit ----

/// A goal `G(raw: Text) -> T?` whose body is `decode(raw, T)`, with `types` declared in the source as `source` and
/// in the IR as `ir`.
fn decoding(source: &str, ir: &str, ty: &str) -> Module {
    let program = program(&format!(
        "language: velme/0.3\n\n{source}\ngoal G(raw: Text) -> {ty}?:\n    plan: \"x\"\n"
    ));
    let document = format!(
        r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "G", "types": {{{ir}}},
            "domains": {{}}, "inputs": [["raw", {{"t": "Text"}}]], "output": {{"t": "Optional", "of": {as_ir}}},
            "body": {{"kind": "decode", "text": {{"kind": "input", "name": "raw"}}, "as": {as_ir}}}}}"#,
        as_ir = ty_ir(ty)
    );
    emit(&valid_ir(&program, &document)).expect("a module")
}

/// The Wasmtime fuel `module` used on `raw` for each byte of what its Velme fuel paid, 64 bytes a unit.
fn per_byte(module: &Module, raw: &str, present: bool) -> u64 {
    let limits = Limits {
        fuel: MAX_FUEL,
        memory: MAX_MEMORY,
    };
    let done = run(module, &[Value::text(raw)], limits);
    let result = done.result.as_ref().expect("runs");
    assert_eq!(*result != Value::Nothing, present, "{}", &raw[..raw.len().min(200)]);
    done.wasmtime_fuel.used.div_ceil(done.spent.fuel * TEXT_BLOCK_BYTES)
}

/// The Wasmtime fuel `decode` uses for each byte paid, on the texts that cost it the most: long strings, plain,
/// escaped or both; space; numbers; unknown members, deep, escaped or many; 31 levels of lists, the most a source
/// line declares; and a 400-field record whose names share a 60-byte prefix, with repeated unknown members of that
/// prefix, its names escaped, and lists of it.
fn decode_costs() -> Vec<(&'static str, u64)> {
    const DEEP: usize = 31;
    let mut costs = Vec::new();
    let n = 1 << 20;
    let text = decoding("", "", "Text");
    let plain = format!("\"{}\"", "a".repeat(n));
    costs.push(("plain text", per_byte(&text, &plain, true)));
    let escaped = format!("\"{}\"", "\\u00e9".repeat(n / 6));
    costs.push(("escaped text", per_byte(&text, &escaped, true)));
    let pairs = format!("\"{}\"", "\\ud83d\\ude00".repeat(n / 12));
    costs.push(("surrogates", per_byte(&text, &pairs, true)));
    let short = format!("\"{}\"", "\\n".repeat(n / 2));
    costs.push(("short escapes", per_byte(&text, &short, true)));
    let mixed = format!("\"{}\"", "a\\n".repeat(n / 3));
    costs.push(("mixed", per_byte(&text, &mixed, true)));
    let quoted = format!("\"{}\"", "\\\"".repeat(n / 2));
    costs.push(("quoted", per_byte(&text, &quoted, true)));
    let spaced = format!("{}\"a\"{}", " ".repeat(n / 2), " ".repeat(n / 2));
    costs.push(("space", per_byte(&text, &spaced, true)));
    let numbers = decoding("", "", "List<Number>");
    let list = format!("[{}1]", "1,".repeat(9_999));
    costs.push(("numbers", per_byte(&numbers, &list, true)));
    let digits = format!("[1{}]", "0".repeat(n));
    costs.push(("digits", per_byte(&numbers, &digits, false)));
    let record = decoding(
        "type T:\n    n: Number\n",
        r#""T": {"fields": [["n", {"t": "Number"}]]}"#,
        "T",
    );
    let unknown = format!(
        r#"{{"x": [{}"{}"{}], "n": 1}}"#,
        "[{\"y\":".repeat(500),
        "s".repeat(n),
        "}]".repeat(500)
    );
    costs.push(("unknown", per_byte(&record, &unknown, true)));
    let unknown_escapes = format!(r#"{{"x": "{}", "n": 1}}"#, "\\n".repeat(n / 2));
    costs.push(("unknown escapes", per_byte(&record, &unknown_escapes, true)));
    let unknown_words = format!(r#"{{"x": [{}null], "n": 1}}"#, "true, ".repeat(n / 6));
    costs.push(("unknown words", per_byte(&record, &unknown_words, true)));
    let unknown_numbers = format!(r#"{{"x": [{}1], "n": 1}}"#, "-1.5e-3,".repeat(n / 8));
    costs.push(("unknown numbers", per_byte(&record, &unknown_numbers, true)));
    let unknown_keys_escaped = format!(r#"{{{}"n": 1}}"#, r#""\u0078": 1, "#.repeat(n / 14));
    costs.push(("unknown escaped keys", per_byte(&record, &unknown_keys_escaped, true)));
    let mut deep_ty = "Number".to_owned();
    for _ in 0..DEEP {
        deep_ty = format!("List<{deep_ty}>");
    }
    let deep = decoding("", "", &deep_ty);
    let nested = format!("{}{}1{}", "[".repeat(DEEP), "1,".repeat(9_999), "]".repeat(DEEP));
    costs.push(("deep numbers", per_byte(&deep, &nested, true)));
    let nested_text = format!("{}\"{}\"{}", "[".repeat(DEEP - 1), "a".repeat(n), "]".repeat(DEEP - 1));
    let deep_text = decoding(
        "",
        "",
        &deep_ty
            .replace("Number", "Text")
            .replacen("List<", "", 1)
            .replacen('>', "", 1),
    );
    costs.push(("deep text", per_byte(&deep_text, &nested_text, true)));
    let prefix = "f".repeat(60);
    let names: Vec<String> = (0..400).map(|i| format!("{prefix}_{i:03}")).collect();
    let source: String = names.iter().map(|name| format!("    {name}: Number\n")).collect();
    let ir: Vec<String> = names
        .iter()
        .map(|name| format!(r#"["{name}", {{"t": "Number"}}]"#))
        .collect();
    let wide = decoding(
        &format!("type W:\n{source}"),
        &format!(r#""W": {{"fields": [{}]}}"#, ir.join(", ")),
        "W",
    );
    let members: Vec<String> = names.iter().map(|name| format!(r#""{name}": 1"#)).collect();
    let unknown_keys = format!(r#""{prefix}_zzz": 1, "#).repeat(n / 70);
    let wide_text = format!("{{{unknown_keys}{}}}", members.join(", "));
    costs.push(("wide", per_byte(&wide, &wide_text, true)));
    let last = format!(
        "{{{}{}}}",
        format!(r#""{}": 1, "#, names[399]).repeat(0),
        members.join(", ")
    );
    costs.push(("wide known", per_byte(&wide, &last, true)));
    let escaped_members: Vec<String> = names
        .iter()
        .map(|name| format!(r#""\u0066{}": 1"#, &name[1..]))
        .collect();
    let escaped_known = format!("{{{}}}", escaped_members.join(", "));
    costs.push(("wide escaped known", per_byte(&wide, &escaped_known, true)));
    let spelled = |name: &str| name.bytes().map(|b| format!("\\u{b:04x}")).collect::<String>();
    let all_escaped: Vec<String> = names.iter().map(|name| format!(r#""{}": 1"#, spelled(name))).collect();
    let all_escaped = format!("{{{}}}", all_escaped.join(", "));
    costs.push(("wide all escaped", per_byte(&wide, &all_escaped, true)));
    let colliding = format!(r#""{}": 1, "#, spelled(&format!("{prefix}_zzz"))).repeat(n / 400);
    let colliding = format!("{{{colliding}{}}}", members.join(", "));
    costs.push(("wide escaped unknown", per_byte(&wide, &colliding, true)));
    let mixed_u = format!("\"{}\"", "a\\u00e9".repeat(n / 7));
    costs.push(("mixed u", per_byte(&text, &mixed_u, true)));
    let rows = decoding(
        &format!("type W:\n{source}"),
        &format!(r#""W": {{"fields": [{}]}}"#, ir.join(", ")),
        "List<W>",
    );
    let rows_text = format!("[{}]", vec![format!("{{{}}}", members.join(", ")); 50].join(", "));
    costs.push(("wide rows", per_byte(&rows, &rows_text, true)));
    costs
}

/// The same for `split`: one-byte separators found often or never, and separators with long partial matches.
fn split_costs() -> Vec<(&'static str, u64)> {
    let mut costs = Vec::new();
    let split = goal(
        "s: Text, t: Text -> List<Text>",
        "",
        &builtin("split", &[&input("s"), &input("t")]),
    );
    let limits = Limits {
        fuel: MAX_FUEL,
        memory: MAX_MEMORY,
    };
    for (what, text, sep) in [
        (
            "split often",
            format!("{},", "a".repeat(100)).repeat(9_000),
            ",".to_owned(),
        ),
        ("split never", "a".repeat(1 << 20), ",".to_owned()),
        ("split two", "a".repeat(1 << 20), "ab".to_owned()),
        ("split periodic", "ab".repeat(1 << 19), "aab".to_owned()),
        ("split long", "a".repeat(1 << 20), format!("{}b", "a".repeat(99))),
    ] {
        let done = run(&split, &[Value::text(&text), Value::text(&sep)], limits);
        assert!(done.result.is_ok());
        costs.push((
            what,
            done.wasmtime_fuel.used.div_ceil(done.spent.fuel * TEXT_BLOCK_BYTES),
        ));
    }
    costs
}

/// The same for `encode_json` and `to_number`: text plain or escaped, numbers, and long numbers' texts.
fn encode_costs() -> Vec<(&'static str, u64)> {
    let mut costs = Vec::new();
    let limits = Limits {
        fuel: MAX_FUEL,
        memory: MAX_MEMORY,
    };
    let per = |module: &Module, input: Value| {
        let done = run(module, &[input], limits);
        assert!(done.result.is_ok(), "{:?}", done.result);
        done.wasmtime_fuel.used.div_ceil(done.spent.fuel * TEXT_BLOCK_BYTES)
    };
    let text = goal("s: Text -> Text", "", &builtin("encode_json", &[&input("s")]));
    let n = 1 << 20;
    costs.push(("encode plain", per(&text, Value::text(&"a".repeat(n)))));
    costs.push(("encode newlines", per(&text, Value::text(&"\n".repeat(n)))));
    costs.push(("encode controls", per(&text, Value::text(&"\u{1}".repeat(n)))));
    costs.push(("encode quotes", per(&text, Value::text(&"\"".repeat(n)))));
    let numbers = goal("xs: List<Number> -> Text", "", &builtin("encode_json", &[&input("xs")]));
    let xs = Value::list((0..10_000).map(|i| Value::Number(Number::from(i * 7919_u64))).collect());
    costs.push(("encode numbers", per(&numbers, xs)));
    let to_number = goal("s: Text -> Number?", "", &builtin("to_number", &[&input("s")]));
    costs.push(("to_number digits", per(&to_number, Value::text(&"1".repeat(n)))));
    costs.push((
        "to_number zeros",
        per(&to_number, Value::text(&format!("1.{}", "0".repeat(n)))),
    ));
    costs
}

mod dates;
mod maps;

mod text_csv;

#[test]
fn ac_sbx_41_a_capped_count_must_be_the_first_excess_item() {
    for limit in [1, 2] {
        for length in [0, limit, limit + 2] {
            assert_eq!(list_error(length, 1, limit), None);
        }
        assert_eq!(
            list_error(limit + 1, 1, limit),
            Some(velme_builtins::Error::ListCountCapped { max: limit })
        );
    }
}

/// `json_items` stops at the comma past a small limit, marshalling the count and flag the host reads (R-BLT-48).
#[test]
fn ac_sbx_41_json_items_marshals_the_first_excess_count() {
    let generated = velme_test_support::generate::generate_from_bytes(b"Json\0");
    let leaf = generated.leaf();
    for (limit, text) in [(1, "[0,1,2]"), (1, "[0,]"), (2, "[0,1,2]")] {
        crate::TEST_LIMIT.set(limit);
        let module = emit(&leaf.ir).expect("module");
        let loaded = Sandbox::new(None).expect("sandbox").load(&module).expect("loads");
        let run = loaded.invoke(
            &[Value::text(text)],
            Limits::SYSTEM,
            &Interrupt::new(|| false),
            (None, Vec::new()),
        );
        let failure = run.result.expect_err("over limit");
        assert_eq!(
            failure.error,
            Error::Builtin(velme_builtins::Error::ListCountCapped { max: u64::from(limit) })
        );
        assert_eq!(
            failure.diagnostic("G", Span::new(0, 1)).notes,
            [format!(
                "it asked for a list of more than {limit} items; at most {limit} are allowed"
            )]
        );
        assert_eq!(run.spent.fuel, 4 + u64::from(limit));
    }
    crate::TEST_LIMIT.set(abi::LIST_ITEMS);
}
