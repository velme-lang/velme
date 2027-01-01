//! The emitter on the golden IR and the examples (`runtime/31` §4, §10): every leaf goal becomes a module that
//! validates under the R-SBX-07 feature set and has the R-SBX-03 interface. What a module computes is the
//! differential suite's to prove (R-SBX-15); nothing here runs one.

use std::collections::{BTreeSet, HashSet};

use velme_builtins::limits::MAX_LIST_SIZE;
use velme_builtins::memory::{list_bytes, value_bytes};
use velme_builtins::{BUILTINS_VERSION, CATALOG, Number, Value};
use velme_ir::{Goal, IR_VERSION, Node, ReservedKeys, ValidIr, from_json_str, to_canonical_string};
use velme_test_support::wired_goal;
use velme_test_support::{goal_id, program, read, repo, valid_ir};
use wasm_encoder::{
    CodeSection, Function, FunctionSection, HeapType, Instruction, MemorySection, MemoryType, TagKind, TagSection,
    TagType, TypeSection, ValType,
};
use wasmparser::{Parser, Payload, Validator, WasmFeatures};

use crate::abi::{self, Import, LIST_PREFIX, Reason};
use crate::runtime::Rt;
use crate::ty::{Ty, Types};
use crate::validate::{FEATURES, validate};
use crate::{EmitError, emit};

use velme_test_support::differential;
pub(super) use velme_test_support::differential::{EXAMPLES, documents};

/// The IR of every leaf goal of the golden set and of the examples, validated, with a name for messages. A composite
/// goal's tail stays on the interpreter (R-SBX-17).
pub(super) fn corpus() -> Vec<(String, ValidIr)> {
    differential::corpus()
        .into_iter()
        .map(|leaf| (leaf.name, leaf.ir))
        .collect()
}

/// What a module imports, as `module.name`, and exports, in section order.
fn interface(bytes: &[u8]) -> (Vec<String>, Vec<String>) {
    let (mut imports, mut exports) = (Vec::new(), Vec::new());
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.expect("a module") {
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import.expect("an import");
                    imports.push(format!("{}.{}", import.module, import.name));
                }
            }
            Payload::ExportSection(section) => {
                for export in section {
                    exports.push(export.expect("an export").name.to_owned());
                }
            }
            _ => {}
        }
    }
    (imports, exports)
}

/// A module that validates, with the exports of R-SBX-03 and the imports of `runtime/31` §5, and nothing else.
fn assert_module(name: &str, ir: &ValidIr) -> Vec<u8> {
    let module = emit(ir).unwrap_or_else(|e| panic!("{name}: {e:?}"));
    // `emit` has validated it; this is the same check, where a failure says which goal.
    validate(module.bytes()).unwrap_or_else(|e| panic!("{name}: {e}"));
    let (imports, exports) = interface(module.bytes());
    let whitelist: Vec<String> = Import::ALL
        .iter()
        .filter(|i| {
            (!i.name().starts_with("effect_") && !matches!(i, Import::MapWork | Import::ScanWork))
                || imports.contains(&format!("{}.{}", abi::IMPORT_MODULE, i.name()))
        })
        .map(|i| format!("{}.{}", abi::IMPORT_MODULE, i.name()))
        .collect();
    assert_eq!(imports, whitelist, "{name}");
    let expected = [
        abi::MEMORY,
        abi::ALLOC,
        abi::RUN,
        abi::FUEL_LEFT,
        abi::MEMORY_LEFT,
        abi::REASON,
        abi::DEPTH_LEFT,
        abi::HEAP,
    ];
    assert_eq!(exports, expected, "{name}");
    module.bytes().to_vec()
}

#[test]
fn ac_sbx_06_every_golden_and_example_leaf_validates() {
    let corpus = corpus();
    // The five golden leaves, two of them with local functions, and the examples' fifteen.
    assert!(corpus.len() >= 20, "{} leaf goals", corpus.len());
    let letfn = corpus
        .iter()
        .filter(|(_, ir)| matches!(ir.goal().body, Node::LetFn { .. }))
        .count();
    assert_eq!(letfn, 2);
    for (name, ir) in &corpus {
        assert_module(name, ir);
    }
}

/// Each function of the module `bytes`, by index, with the functions it calls: an import has none. A module that
/// calls through a table or makes a tail call fails here, since no emitted one does.
fn call_graph(bytes: &[u8]) -> Vec<BTreeSet<u32>> {
    let mut graph = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.expect("a module") {
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import.expect("an import");
                    assert!(matches!(import.ty, wasmparser::TypeRef::Func(_)), "{}", import.name);
                    graph.push(BTreeSet::new());
                }
            }
            Payload::CodeSectionEntry(body) => {
                let mut callees = BTreeSet::new();
                for operator in body.get_operators_reader().expect("a body") {
                    match operator.expect("an operator") {
                        wasmparser::Operator::Call { function_index } => {
                            callees.insert(function_index);
                        }
                        wasmparser::Operator::CallIndirect { .. }
                        | wasmparser::Operator::ReturnCall { .. }
                        | wasmparser::Operator::ReturnCallIndirect { .. } => panic!("a call the emitter never makes"),
                        _ => {}
                    }
                }
                graph.push(callees);
            }
            _ => {}
        }
    }
    graph
}

/// The bodies of the functions the module `bytes` defines, by index after the imports.
fn bodies(bytes: &[u8]) -> Vec<&[u8]> {
    Parser::new(0)
        .parse_all(bytes)
        .filter_map(|payload| match payload.expect("a module") {
            Payload::CodeSectionEntry(body) => {
                let range = body.range();
                bytes.get(usize::try_from(range.start).ok()?..usize::try_from(range.end).ok()?)
            }
            _ => None,
        })
        .collect()
}

/// Whether some function of `graph` calls itself, through others or directly.
fn recurses(graph: &[BTreeSet<u32>]) -> bool {
    // 0 unseen, 1 on the path being walked, 2 done: a call to a function on the path is a cycle.
    fn walk(graph: &[BTreeSet<u32>], state: &mut [u8], f: usize) -> bool {
        state[f] = 1;
        for &callee in &graph[f] {
            let callee = callee as usize;
            if state[callee] == 1 || (state[callee] == 0 && walk(graph, state, callee)) {
                return true;
            }
        }
        state[f] = 2;
        false
    }
    let mut state = vec![0; graph.len()];
    (0..graph.len()).any(|f| state[f] == 0 && walk(graph, &mut state, f))
}

/// No emitted function calls itself, directly or through others, but through `apply`, whose depth the module
/// counts: so a module's stack depth is a function of its IR and `max_recursion_depth` alone, and the same on every
/// host (`runtime/31` §6, D-113, D-184).
#[test]
fn emitted_code_recurses_only_through_apply() {
    let everything = valid_ir(&program(EVERYTHING), &everything());
    let mut corpus = corpus();
    corpus.push(("Everything".to_owned(), everything));
    for (name, ir) in &corpus {
        let module = emit(ir).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let mut graph = call_graph(module.bytes());
        let imports = interface(module.bytes()).0.len();
        assert!(graph.len() > imports, "{name}");
        // A group's functions are reserved right after `velme_run`; with the calls to them gone, nothing recurses.
        let functions = match &ir.goal().body {
            Node::LetFn { fns, .. } => fns.len(),
            _ => 0,
        };
        let first = imports + Rt::ALL.len() + 1;
        let local = u32::try_from(first).expect("fits")..u32::try_from(first + functions).expect("fits");
        if functions > 0 {
            assert!(recurses(&graph), "{name}");
        }
        for callees in &mut graph {
            callees.retain(|callee| !local.contains(callee));
        }
        assert!(!recurses(&graph), "{name}");
    }
    // The check itself sees a cycle.
    let cycle = [BTreeSet::from([1]), BTreeSet::from([2]), BTreeSet::from([1])];
    assert!(recurses(&cycle));
    assert!(recurses(&[BTreeSet::from([0])]));
    assert!(!recurses(&[
        BTreeSet::from([1, 2]),
        BTreeSet::from([2]),
        BTreeSet::new()
    ]));
}

#[test]
fn emission_is_deterministic() {
    // The same IR read twice gives the same bytes: a module is a pure function of its IR (R-SBX-03, CC-DET-01).
    for ((name, first), (_, second)) in corpus().iter().zip(&corpus()) {
        assert_eq!(emit(first), emit(second), "{name}");
    }
    let (program, document) = (program(EVERYTHING), everything());
    let (first, second) = (valid_ir(&program, &document), valid_ir(&program, &document));
    assert_eq!(emit(&first), emit(&second));
}

/// A goal's module is the module of its canonical text, parsed and validated again: what the emitter reads beyond the
/// document is derived from it by the validator, so modules kept by the IR's fingerprint are the ones it would emit
/// (R-SBX-13, D-133).
#[test]
fn d_133_a_module_is_that_of_its_canonical_text() {
    let mut leaves: Vec<_> = differential::corpus()
        .into_iter()
        .map(|leaf| (leaf.name, leaf.program, leaf.ir))
        .collect();
    let everything_program = program(EVERYTHING);
    let everything = valid_ir(&everything_program, &everything());
    leaves.push(("Everything".to_owned(), everything_program, everything));
    for (name, program, ir) in &leaves {
        let canonical = to_canonical_string(ir.goal()).expect("a canonical form");
        let again = valid_ir(program, &canonical);
        assert_eq!(again.fingerprint(), ir.fingerprint(), "{name}");
        assert_eq!(emit(&again), emit(ir), "{name}");
    }
}

/// The `validate` fuzz target's corpus on stable, with the golden IR as `ac_ir_06_*` replays it (AC-IR-06,
/// R-SBX-01): whatever IR the validator accepts, against any goal of the golden program, emits a module, a decline or `NotLeaf`, and never panics or reports a backend bug.
#[test]
fn ac_ir_06_the_validate_corpus_emits_without_panic() {
    let program = program(&read(&repo("tests/golden/ir/goals.velme")));
    let composite: Goal = from_json_str(
        &read(&repo("tests/golden/ir/accept/player_summary.json")),
        ReservedKeys::Reject,
    )
    .expect("its IR");
    let (mut replayed, mut emitted) = (0, 0);
    let dirs = [
        "fuzz/corpus/validate",
        "tests/golden/ir/accept",
        "tests/golden/ir/reject",
    ];
    for path in dirs
        .iter()
        .flat_map(|dir| std::fs::read_dir(repo(dir)).expect("a corpus"))
    {
        let bytes = std::fs::read(path.expect("an entry").path()).expect("a corpus file");
        if bytes.starts_with(b"Date") {
            let generated = velme_test_support::generate::generate_from_bytes(&bytes).leaf();
            emit(&generated.ir).expect("generated Date IR emits WASM");
            emitted += 1;
        }
        let text = String::from_utf8_lossy(&bytes);
        for ir in differential::validated(&program, &composite.calls, &text) {
            let module = emit(&ir);
            assert!(!matches!(module, Err(EmitError::Internal(_))), "{module:?}");
            emitted += 1;
        }
        replayed += 1;
    }
    assert!(replayed > 20 && emitted > 0, "{replayed}, {emitted}");
}

pub(super) const EVERYTHING: &str = r#"language: velme/0.3

type Item:
    k: Number
    name: Text

goal Everything(xs: List<Number>, items: List<Item>, s: Text, n: Number?) -> Item:
    plan: "Something of everything."
"#;

pub(super) fn number(n: &str) -> String {
    format!(r#"{{"kind": "literal", "type": {{"t": "Number"}}, "value": {n}}}"#)
}

pub(super) fn input(name: &str) -> String {
    format!(r#"{{"kind": "input", "name": "{name}"}}"#)
}

pub(super) fn local(name: &str) -> String {
    format!(r#"{{"kind": "local", "name": "{name}"}}"#)
}

pub(super) fn binary(op: &str, left: &str, right: &str) -> String {
    format!(r#"{{"kind": "binary", "op": "{op}", "left": {left}, "right": {right}}}"#)
}

pub(super) fn unary(op: &str, arg: &str) -> String {
    format!(r#"{{"kind": "unary", "op": "{op}", "arg": {arg}}}"#)
}

pub(super) fn builtin(name: &str, args: &[&str]) -> String {
    format!(
        r#"{{"kind": "builtin", "name": "{name}", "args": [{}]}}"#,
        args.join(", ")
    )
}

pub(super) fn collection(kind: &str, list: &str, param: &str, body: &str) -> String {
    format!(r#"{{"kind": "{kind}", "list": {list}, "fn": {{"param": "{param}", "body": {body}}}}}"#)
}

pub(super) fn field(of: &str, name: &str) -> String {
    format!(r#"{{"kind": "field", "of": {of}, "field": "{name}"}}"#)
}

pub(super) fn conditional(cond: &str, then: &str, otherwise: &str) -> String {
    format!(r#"{{"kind": "if", "cond": {cond}, "then": {then}, "else": {otherwise}}}"#)
}

pub(super) fn unwrap_or(of: &str, default: &str) -> String {
    format!(r#"{{"kind": "unwrap_or", "of": {of}, "default": {default}}}"#)
}

pub(super) fn numbers(items: &[&str]) -> String {
    format!(
        r#"{{"kind": "list", "of": {{"t": "Number"}}, "items": [{}]}}"#,
        items.join(", ")
    )
}

pub(super) fn item(k: &str, name: &str) -> String {
    format!(r#"{{"kind": "record", "type": "Item", "fields": {{"k": {k}, "name": {name}}}}}"#)
}

/// The IR document of the goal of [`EVERYTHING`] with `body`.
pub(super) fn document(body: &str) -> String {
    let number = r#"{"t": "Number"}"#;
    let item = r#"{"t": "Record", "name": "Item"}"#;
    format!(
        r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "Everything",
            "types": {{"Item": {{"fields": [["k", {number}], ["name", {{"t": "Text"}}]]}}}},
            "domains": {{}}, "inputs": [["xs", {{"t": "List", "of": {number}}}], ["items", {{"t": "List", "of": {item}}}],
                ["s", {{"t": "Text"}}], ["n", {{"t": "Optional", "of": {number}}}]],
            "output": {item}, "body": {body}}}"#
    )
}

/// The IR of a goal of [`EVERYTHING`] whose body has every node kind a body may hold, every operator and every
/// value built-in.
pub(super) fn everything() -> String {
    let zero = number("0");
    let bindings = [
        (
            "groups",
            format!(
                r#"{{"kind":"group_by","list":{},"fn":{{"param":"x","body":{}}}}}"#,
                input("xs"),
                local("x")
            ),
        ),
        (
            "mapped",
            format!(
                r#"{{"kind":"to_map","list":{},"fn":{{"param":"x","key":{},"value":{}}}}}"#,
                input("xs"),
                local("x"),
                local("x")
            ),
        ),
        (
            "literal",
            format!(
                r#"{{"kind":"map_lit","key":{{"t":"Number"}},"value":{{"t":"Number"}},"entries":[[{},{}]]}}"#,
                zero, zero
            ),
        ),
        ("map_get", builtin("get", &[&local("mapped"), &zero])),
        ("map_keys", builtin("keys", &[&local("mapped")])),
        ("map_values", builtin("values", &[&local("mapped")])),
        ("map_entries", builtin("entries", &[&local("mapped")])),
        (
            "a",
            collection("map", &input("xs"), "v", &binary("add", &local("v"), &number("1"))),
        ),
        (
            "b",
            collection(
                "filter",
                &local("a"),
                "w",
                &binary(
                    "or",
                    &binary(
                        "and",
                        &binary("gt", &local("w"), &number("1")),
                        &unary("not", &binary("eq", &local("w"), &number("2"))),
                    ),
                    &binary("le", &local("w"), &zero),
                ),
            ),
        ),
        (
            "c",
            collection(
                "find",
                &input("items"),
                "i",
                &binary("ge", &field(&local("i"), "k"), &unwrap_or(&input("n"), &zero)),
            ),
        ),
        (
            "d",
            collection("all", &input("xs"), "p", &binary("ne", &local("p"), &zero)),
        ),
        (
            "e",
            collection(
                "any",
                &input("xs"),
                "q",
                &binary("lt", &local("q"), &unary("neg", &local("q"))),
            ),
        ),
        (
            "f",
            format!(
                r#"{{"kind": "reduce", "list": {}, "init": {zero}, "fn": {{"acc": "acc", "param": "r", "body": {}}}}}"#,
                local("b"),
                binary(
                    "sub",
                    &binary("mul", &local("acc"), &local("r")),
                    &binary("div", &local("acc"), &number("1"))
                )
            ),
        ),
        (
            "g",
            format!(
                r#"{{"kind": "sort_by", "list": {}, "key": {{"param": "t", "body": {}}}, "descending": true}}"#,
                input("items"),
                field(&local("t"), "k")
            ),
        ),
        (
            "h",
            conditional(
                &binary(
                    "and",
                    &unary("is_empty", &local("c")),
                    &binary("and", &local("d"), &local("e")),
                ),
                &numbers(&[&number("1"), &builtin("length", &[&local("g")])]),
                &builtin("range", &[&number("3")]),
            ),
        ),
        (
            "text",
            builtin(
                "concat",
                &[&builtin("to_text", &[&builtin("sum", &[&local("h")])]), &input("s")],
            ),
        ),
        (
            "l",
            builtin(
                "split",
                &[
                    &input("s"),
                    r#"{"kind": "literal", "type": {"t": "Text"}, "value": ","}"#,
                ],
            ),
        ),
        (
            "m",
            format!(
                r#"{{"kind": "decode", "text": {}, "as": {{"t": "List", "of": {{"t": "Text"}}}}}}"#,
                builtin("encode_json", &[&local("l")])
            ),
        ),
        (
            "j",
            binary(
                "add",
                &binary(
                    "add",
                    &builtin("length", &[&input("xs")]),
                    &builtin("length", &[&input("s")]),
                ),
                &binary(
                    "add",
                    &builtin(
                        "abs",
                        &[&builtin(
                            "floor",
                            &[&builtin(
                                "ceil",
                                &[&builtin(
                                    "round",
                                    &[&builtin(
                                        "clamp",
                                        &[&builtin("pow", &[&local("f"), &number("1")]), &zero, &number("9")],
                                    )],
                                )],
                            )],
                        )],
                    ),
                    &binary(
                        "add",
                        &builtin("random", &[&number("1"), &number("2")]),
                        &binary(
                            "add",
                            &builtin("length", &[&unwrap_or(&local("m"), &local("l"))]),
                            &unwrap_or(&builtin("to_number", &[&input("s")]), &zero),
                        ),
                    ),
                ),
            ),
        ),
        (
            "k",
            conditional(
                &binary(
                    "and",
                    &builtin("contains", &[&input("xs"), &number("3")]),
                    &builtin("is_empty", &[&input("s")]),
                ),
                &builtin("maximum", &[&input("xs")]),
                &builtin("minimum", &[&input("xs")]),
            ),
        ),
    ];
    let bind: Vec<String> = bindings
        .iter()
        .map(|(name, value)| format!(r#"["{name}", {value}]"#))
        .collect();
    let result = item(&unwrap_or(&local("k"), &local("j")), &local("text"));
    document(&format!(
        r#"{{"kind": "let", "bind": [{}], "body": {result}}}"#,
        bind.join(", ")
    ))
}

/// The golden set has no `sort_by` of records nor most built-ins, so one goal holds every node kind, operator and
/// value built-in there is, and the test says so if the catalog grows.
#[test]
fn ac_sbx_06_every_node_kind_and_builtin_validates() {
    let ir = valid_ir(&program(EVERYTHING), &everything());
    let nodes = ir.goal().body.preorder();
    let kinds: HashSet<_> = nodes.iter().map(|node| std::mem::discriminant(*node)).collect();
    // Every kind of `compiler/21` §3 but `call`, which no body may hold (R-IR-02), and `letfn` and `apply`, which
    // only a body's root may hold: the golden `count_ways` and `name_parity` have them
    // (`ac_sbx_06_every_golden_and_example_leaf_validates`).
    assert_eq!(kinds.len(), 23);
    let operators: BTreeSet<String> = nodes
        .iter()
        .filter_map(|node| match node {
            Node::BinaryOp { op, .. } => to_canonical_string(op).ok(),
            Node::UnaryOp { op, .. } => to_canonical_string(op).ok(),
            _ => None,
        })
        .collect();
    assert_eq!(operators.len(), 15, "{operators:?}");
    let called: BTreeSet<&str> = nodes
        .iter()
        .filter_map(|node| match node {
            Node::Builtin { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    let catalog: BTreeSet<&str> = CATALOG
        .iter()
        .filter(|b| b.function.is_some() && b.signatures.iter().any(|s| s.available(false)))
        // `header` takes an `HttpResponse`, a prelude record `EVERYTHING`'s signature doesn't reach (R-IR-01); it is
        // emitted in `r_sbx_08_the_json_and_text_nodes_are_emitted`.
        .filter(|b| {
            !matches!(
                b.name,
                "header"
                    | "trim"
                    | "lower"
                    | "upper"
                    | "replace"
                    | "starts_with"
                    | "ends_with"
                    | "join"
                    | "split_csv"
                    | "parse_number"
                    | "at"
                    | "slice"
                    | "to_fixed"
            )
        })
        .map(|b| b.name)
        .collect();
    assert_eq!(called, catalog);
    assert_module("Everything", &ir);
}

/// A body at the validator's limits still fits one function: locals are reused, so neither a deep expression nor a
/// long list runs into a validator's limit on them.
#[test]
fn ac_sbx_06_a_deep_body_and_a_long_list_validate() {
    let program = program(EVERYTHING);
    let item = |k: &str| item(k, &input("s"));
    let mut deep = number("1");
    for _ in 0..velme_ir::limits::MAX_DEPTH - 3 {
        deep = binary("add", &number("1"), &deep);
    }
    assert_module("deep", &valid_ir(&program, &document(&item(&deep))));
    let items: Vec<String> = (0..velme_ir::limits::MAX_LIST_ITEMS)
        .map(|i| item(&number(&i.to_string())))
        .collect();
    let long = unwrap_or(
        &collection(
            "find",
            &format!(
                r#"{{"kind": "list", "of": {{"t": "Record", "name": "Item"}}, "items": [{}]}}"#,
                items.join(", ")
            ),
            "i",
            &binary("gt", &field(&local("i"), "k"), &number("5")),
        ),
        &item(&number("0")),
    );
    assert_module("long", &valid_ir(&program, &document(&long)));
}

/// A module of one function `() -> ()` whose body is `body`, by hand: what the emitter never makes.
fn hand_made(locals: &[ValType], body: &[Instruction<'_>]) -> Vec<u8> {
    hand_made_with(&[], false, locals, body)
}

/// A linear memory of one page.
fn memory(memory64: bool) -> MemoryType {
    MemoryType {
        minimum: 1,
        maximum: None,
        memory64,
        shared: false,
        page_size_log2: None,
    }
}

/// [`hand_made`], with `memories` and, if `tag`, one exception tag of no values.
fn hand_made_with(memories: &[MemoryType], tag: bool, locals: &[ValType], body: &[Instruction<'_>]) -> Vec<u8> {
    let mut module = wasm_encoder::Module::new();
    let mut types = TypeSection::new();
    types.ty().function([], []);
    module.section(&types);
    let mut functions = FunctionSection::new();
    functions.function(0);
    module.section(&functions);
    if !memories.is_empty() {
        let mut section = MemorySection::new();
        for memory in memories {
            section.memory(*memory);
        }
        module.section(&section);
    }
    if tag {
        let mut tags = TagSection::new();
        tags.tag(TagType {
            kind: TagKind::Exception,
            func_type_idx: 0,
        });
        module.section(&tags);
    }
    let mut function = Function::new_with_locals_types(locals.iter().copied());
    for instruction in body {
        function.instruction(instruction);
    }
    function.instruction(&Instruction::End);
    let mut code = CodeSection::new();
    code.function(&function);
    module.section(&code);
    module.finish()
}

// The float half of AC-SBX-05; its other half, a division by zero trapping with `VL0602`, needs a module to run.
#[test]
fn ac_sbx_05_a_float_instruction_is_rejected_by_validation() {
    use Instruction as I;
    // The same shape without a float is a module, so it is the float that is refused.
    assert_eq!(validate(&hand_made(&[], &[I::I64Const(1), I::Drop])), Ok(()));
    let floats: [&[I<'_>]; 4] = [
        &[I::F32Const(1.0.into()), I::Drop],
        &[I::F64Const(1.0.into()), I::Drop],
        &[I::I64Const(1), I::F64ConvertI64S, I::Drop],
        &[I::I32Const(0), I::F32Load(crate::code::mem(0, 2)), I::Drop],
    ];
    for body in floats {
        let error = validate(&hand_made(&[], body)).expect_err("a float operation");
        assert!(error.contains("floating-point"), "{error}");
    }
    // A float type with no operation on it is refused too.
    for float in [ValType::F32, ValType::F64] {
        let error = validate(&hand_made(&[float], &[])).expect_err("a float local");
        assert!(error.contains("floating-point"), "{error}");
    }
}

/// R-SBX-07 is exactly its feature set: what it leaves out is refused, not only floats. No module here has a float,
/// and each is a module once its one feature is on, so it is that feature that is refused.
#[test]
fn ac_sbx_06_features_outside_the_set_are_rejected() {
    use Instruction as I;
    let atomic = [
        I::I32Const(0),
        I::I32Const(0),
        I::MemoryAtomicNotify(crate::code::mem(0, 2)),
        I::Drop,
    ];
    let outside: [(&str, WasmFeatures, Vec<u8>); 10] = [
        (
            "sign extension",
            WasmFeatures::SIGN_EXTENSION,
            hand_made(&[], &[I::I32Const(0), I::I32Extend8S, I::Drop]),
        ),
        (
            "tail calls",
            WasmFeatures::TAIL_CALL,
            hand_made(&[], &[I::ReturnCall(0)]),
        ),
        (
            "threads",
            WasmFeatures::THREADS,
            hand_made_with(&[memory(false)], false, &[], &atomic),
        ),
        (
            "a second memory",
            WasmFeatures::MULTI_MEMORY,
            hand_made_with(&[memory(false), memory(false)], false, &[], &[]),
        ),
        (
            "memory64",
            WasmFeatures::MEMORY64,
            hand_made_with(&[memory(true)], false, &[], &[]),
        ),
        (
            "a reference-type instruction",
            WasmFeatures::REFERENCE_TYPES,
            hand_made(&[], &[I::RefNull(HeapType::FUNC), I::Drop]),
        ),
        (
            "a reference-type local",
            WasmFeatures::REFERENCE_TYPES,
            hand_made(&[ValType::FUNCREF], &[]),
        ),
        (
            "exceptions",
            WasmFeatures::EXCEPTIONS,
            hand_made_with(&[], true, &[], &[I::Throw(0)]),
        ),
        (
            "legacy exceptions",
            WasmFeatures::EXCEPTIONS.union(WasmFeatures::LEGACY_EXCEPTIONS),
            hand_made(&[], &[I::Try(wasm_encoder::BlockType::Empty), I::End]),
        ),
        ("SIMD", WasmFeatures::SIMD, hand_made(&[ValType::V128], &[])),
    ];
    for (name, feature, module) in &outside {
        let with = Validator::new_with_features(FEATURES.union(*feature)).validate_all(module);
        assert!(with.is_ok(), "{name}: {:?}", with.err());
        assert!(validate(module).is_err(), "{name}");
    }
}

#[test]
fn a_composite_goal_is_not_a_leaf() {
    // Its calls stay with the host's scheduler (R-SBX-17), which runs its tail on the interpreter and never asks
    // for a module of it: not one of the declines of R-SBX-02.
    let program = program(&read(&repo("examples/beginner/double_then_add_one.velme")));
    let wired = wired_goal(&program, goal_id(&program, "Main")).expect("a wired goal");
    let ir = valid_ir(&program, &to_canonical_string(&wired).expect("IR"));
    assert_eq!(emit(&ir), Err(EmitError::NotLeaf));
}

/// A program whose record `Wide` holds `depth` levels of records of 100 fields, 100 numbers at the bottom, and a
/// goal `Count` taking `input`; with the IR of a body that gives a number.
fn wide(depth: usize, input: &str) -> (String, String) {
    let mut source = "language: velme/0.3\n".to_owned();
    let mut types = Vec::new();
    for level in 0..depth {
        let name = if level + 1 == depth {
            "Wide".to_owned()
        } else {
            format!("Level{level}")
        };
        let (field_source, field_ir) = match level.checked_sub(1) {
            Some(below) => (
                format!("Level{below}"),
                format!(r#"{{"t": "Record", "name": "Level{below}"}}"#),
            ),
            None => ("Number".to_owned(), r#"{"t": "Number"}"#.to_owned()),
        };
        source.push_str(&format!("\ntype {name}:\n"));
        let mut listed = Vec::new();
        for i in 0..100 {
            source.push_str(&format!("    f{i}: {field_source}\n"));
            listed.push(format!(r#"["f{i}", {field_ir}]"#));
        }
        types.push(format!(r#""{name}": {{"fields": [{}]}}"#, listed.join(", ")));
    }
    let (param, ty) = match input {
        "Wide" => ("Wide", r#"{"t": "Record", "name": "Wide"}"#),
        _ => ("List<Wide>", r#"{"t": "List", "of": {"t": "Record", "name": "Wide"}}"#),
    };
    source.push_str(&format!(
        "\ngoal Count(book: {param}) -> Number:\n    plan: \"How many numbers.\"\n"
    ));
    let document = format!(
        r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "Count",
            "types": {{{}}}, "domains": {{}}, "inputs": [["book", {ty}]], "output": {{"t": "Number"}}, "body": {}}}"#,
        types.join(", "),
        number("20000")
    );
    (source, document)
}

#[test]
fn a_record_is_declined_only_when_no_address_reaches_its_slot() {
    // 100 numbers, a hundred of those, and a hundred of those: a slot of 16 MB, far wider than a scratch frame.
    // No frame holds a record, so it is a module.
    let (source, document) = wide(3, "Wide");
    assert_module("wide", &valid_ir(&program(&source), &document));
    // Two levels more is 160 GB, past any address of a 32-bit memory.
    let (source, document) = wide(5, "Wide");
    let too_wide = Err(EmitError::Declined("a record type too wide for one memory"));
    assert_eq!(emit(&valid_ir(&program(&source), &document)), too_wide);
    // A goal that never lays the record out is a module still: a list is a pointer, and the body doesn't read it.
    let (source, document) = wide(5, "List<Wide>");
    assert_module("unused", &valid_ir(&program(&source), &document));
}

/// The IR document of a goal `G(xs: List<Number>)` giving `output`, and its source.
pub(super) fn nothing_goal(output: &str, output_ir: &str, body: &str) -> ValidIr {
    let source = format!("language: velme/0.3\n\ngoal G(xs: List<Number>) -> {output}:\n    plan: \"Nothing much.\"\n");
    let document = format!(
        r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "G", "types": {{}},
            "domains": {{}}, "inputs": [["xs", {{"t": "List", "of": {{"t": "Number"}}}}]], "output": {output_ir}, "body": {body}}}"#
    );
    valid_ir(&program(&source), &document)
}

#[test]
fn date_literal_emits_a_wasm_module() {
    let source = "language: velme/0.4\n\ngoal G() -> Date:\n    plan: \"Return a day.\"\n";
    let document = format!(
        r#"{{"ir_version":"{IR_VERSION}","builtins_version":"{BUILTINS_VERSION}","goal":"G",
            "effects":[],"types":{{}},"domains":{{}},"inputs":[],"output":{{"t":"Date"}},
            "body":{{"kind":"literal","type":{{"t":"Date"}},"value":"2026-03-20"}}}}"#
    );
    assert!(emit(&valid_ir(&program(source), &document)).is_ok());
}

#[test]
fn a_list_of_nothing_is_a_module_however_it_is_made() {
    // Its items take no slot and no bytes on either backend (`runtime/30` §7.1), so a `map` to `nothing` and a
    // `list` node of `Nothing` are the same list.
    let nothing = r#"{"kind": "literal", "type": {"t": "Nothing"}, "value": null}"#;
    let list = r#"{"t": "List", "of": {"t": "Nothing"}}"#;
    let mapped = collection("map", &input("xs"), "x", nothing);
    assert_module("map", &nothing_goal("List<Nothing>", list, &mapped));
    let node = format!(r#"{{"kind": "list", "of": {{"t": "Nothing"}}, "items": [{nothing}, {nothing}]}}"#);
    assert_module("list", &nothing_goal("List<Nothing>", list, &node));
    let literal = format!(r#"{{"kind": "literal", "type": {list}, "value": [null, null]}}"#);
    assert_module("literal", &nothing_goal("List<Nothing>", list, &literal));
    // A `Nothing?` has no slot: `find` over such a list is still declined.
    let found = unary(
        "is_empty",
        &collection(
            "find",
            &mapped,
            "y",
            r#"{"kind": "literal", "type": {"t": "Boolean"}, "value": true}"#,
        ),
    );
    assert_eq!(
        emit(&nothing_goal("Boolean", r#"{"t": "Boolean"}"#, &found)),
        Err(EmitError::Declined("a type that holds Nothing"))
    );
}

/// Only the used effect operation is imported, alongside the pure whitelist (D-204).
#[test]
fn effect_nodes_import_only_used_operations() {
    let golden = program(&read(&repo("tests/golden/ir/goals.velme")));
    let ir = valid_ir(&golden, &read(&repo("tests/golden/ir/accept/effect.json")));
    let module = emit(&ir).expect("an effect module");
    let imports: Vec<_> = wasmparser::Parser::new(0)
        .parse_all(module.bytes())
        .filter_map(|p| match p.expect("valid") {
            wasmparser::Payload::ImportSection(s) => Some(
                s.into_imports()
                    .map(|i| i.expect("import").name.to_owned())
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .filter(|n| n.starts_with("effect_"))
        .collect();
    assert_eq!(imports, ["effect_now_ms"]);
}

/// R-SBX-08, D-184: `decode` and the builtins `encode_json`, `split`, `to_number` and `header` are emitted, never
/// declined, so `auto` runs such a goal on WASM.
#[test]
fn r_sbx_08_the_json_and_text_nodes_are_emitted() {
    let text = r#"{"kind": "input", "name": "raw"}"#;
    let source = "language: velme/0.3\n\ntype T:\n    n: Number\n\n\
                  goal D(raw: Text) -> T?:\n    plan: \"Decode.\"\n\n\
                  goal S(raw: Text) -> List<Text>:\n    plan: \"Split.\"\n\n\
                  goal N(raw: Text) -> Number?:\n    plan: \"Parse.\"\n\n\
                  goal E(t: T) -> Text:\n    plan: \"Encode.\"\n\n\
                  goal H(r: HttpResponse) -> Text?:\n    plan: \"Header.\"\n";
    let program = program(source);
    let document = |goal: &str, inputs: &str, output: &str, body: &str| {
        let types = match goal {
            "D" | "E" => r#""T": {"fields": [["n", {"t": "Number"}]]}"#,
            "H" => {
                r#""HttpResponse": {"fields": [["status", {"t": "Number"}], ["headers", {"t": "List", "of":
                {"t": "Record", "name": "HttpHeader"}}], ["body", {"t": "Text"}]]},
                "HttpHeader": {"fields": [["name", {"t": "Text"}], ["value", {"t": "Text"}]]}"#
            }
            _ => "",
        };
        valid_ir(
            &program,
            &format!(
                r#"{{"effects": [], "ir_version": "{IR_VERSION}", "builtins_version": "{BUILTINS_VERSION}", "goal": "{goal}",
                    "types": {{{types}}}, "domains": {{}}, "inputs": {inputs}, "output": {output}, "body": {body}}}"#
            ),
        )
    };
    let raw = r#"[["raw", {"t": "Text"}]]"#;
    let optional = |of: &str| format!(r#"{{"t": "Optional", "of": {of}}}"#);
    let decode = format!(r#"{{"kind": "decode", "text": {text}, "as": {{"t": "Record", "name": "T"}}}}"#);
    assert_module(
        "D",
        &document("D", raw, &optional(r#"{"t": "Record", "name": "T"}"#), &decode),
    );
    let split = builtin(
        "split",
        &[text, r#"{"kind": "literal", "type": {"t": "Text"}, "value": ","}"#],
    );
    let splits = assert_module(
        "S",
        &document("S", raw, r#"{"t": "List", "of": {"t": "Text"}}"#, &split),
    );
    let number = builtin("to_number", &[text]);
    let numbers = assert_module("N", &document("N", raw, &optional(r#"{"t": "Number"}"#), &number));
    // A runtime function no exported one reaches keeps its index, with `unreachable` for its body: the JSON runtime
    // is in a module that calls it and nowhere else (D-133's kept bytes).
    let split = Rt::Split.index() as usize - Import::ALL.len();
    assert_eq!(
        bodies(&numbers)[split],
        [0x00, 0x00, 0x0b],
        "no locals, unreachable, end"
    );
    assert!(bodies(&splits)[split].len() > 3);
    assert!(numbers.len() < splits.len());
    let record = r#"[["t", {"t": "Record", "name": "T"}]]"#;
    let encode = builtin("encode_json", &[text.replace("raw", "t").as_str()]);
    assert_module("E", &document("E", record, r#"{"t": "Text"}"#, &encode));
    let response = r#"[["r", {"t": "Record", "name": "HttpResponse"}]]"#;
    let header = builtin(
        "header",
        &[
            &text.replace("raw", "r"),
            r#"{"kind": "literal", "type": {"t": "Text"}, "value": "x"}"#,
        ],
    );
    assert_module("H", &document("H", response, &optional(r#"{"t": "Text"}"#), &header));
}

/// R-SBX-19 (a): a value takes no more linear memory than it is charged. A `T?` is one pointer, so a list of
/// absent ones fits the 8 bytes each is charged, whatever `T` is, and a present `Number?` its 24.
#[test]
fn r_sbx_19_an_optional_takes_no_more_than_it_is_charged() {
    let ir = valid_ir(&program(EVERYTHING), &everything());
    let types = Types::new(ir.goal()).expect("types");
    let count = usize::try_from(MAX_LIST_SIZE).expect("a count");
    let charged = list_bytes(&vec![Value::Nothing; count], true);
    assert_eq!(charged, 16 + 8 * MAX_LIST_SIZE);
    let inner = [
        Ty::Number,
        Ty::Boolean,
        Ty::Text,
        Ty::List(Box::new(Ty::Number)),
        Ty::Record(0),
    ];
    for of in inner {
        let slot = types.slot(&Ty::Optional(Box::new(of.clone()))).expect("a slot");
        let allocated = u64::from(LIST_PREFIX) + u64::from(slot) * MAX_LIST_SIZE;
        assert!(allocated <= charged, "{of:?}: {allocated} bytes for {charged} charged");
    }
    let slot = |ty: &Ty| u64::from(types.slot(ty).expect("a slot"));
    let present = Value::Number(Number::ZERO);
    let optional = Ty::Optional(Box::new(Ty::Number));
    assert_eq!(
        u64::from(LIST_PREFIX) + slot(&optional) + slot(&Ty::Number),
        list_bytes(std::slice::from_ref(&present), true) - 16 + u64::from(LIST_PREFIX)
    );
    assert_eq!(slot(&optional) + slot(&Ty::Number), 8 + value_bytes(&present));
}

#[test]
fn a_module_says_what_its_data_segment_takes() {
    // The host adds it, with the scratch stack, to what a run's memory may grow to (`runtime/31` §6, D-90).
    let ir = valid_ir(&program(EVERYTHING), &document(&item(&number("1"), &input("s"))));
    assert_eq!(emit(&ir).expect("a module").data_bytes(), 0);
    let text = r#"{"kind": "literal", "type": {"t": "Text"}, "value": "nine bytes"}"#;
    let ir = valid_ir(&program(EVERYTHING), &document(&item(&number("1"), text)));
    assert_eq!(emit(&ir).expect("a module").data_bytes(), 16);
}

#[test]
fn t_15_scan_work_is_only_imported_by_text_sizing_calls() {
    use crate::sandbox_tests::goal_ir;

    for (name, output, args, scans) in [
        ("split", "List<Text>", vec![input("s"), input("p")], true),
        ("split_csv", "List<Text>", vec![input("s")], true),
        ("contains", "Boolean", vec![input("s"), input("p")], false),
        ("trim", "Text", vec![input("s")], false),
    ] {
        let body = builtin(name, &args.iter().map(String::as_str).collect::<Vec<_>>());
        let ir = goal_ir(&format!("s: Text, p: Text -> {output}"), &body);
        let module = emit(&ir).expect("emits");
        validate(module.bytes()).expect("valid import signatures");
        assert_eq!(
            interface(module.bytes()).0.contains(&"velme.scan_work".to_owned()),
            scans,
            "{name}"
        );
    }
}

#[test]
fn reasons_and_imports_keep_their_numbers() {
    // The host reads a reason by its code and links an import by its index's name (R-SBX-11, `runtime/31` §5).
    // 5 is an `apply` past `max_recursion_depth` and 6 a full scratch stack (D-184); 7 `split` by an empty separator
    // and 8 a list past `max_list_size` (D-198).
    let codes: Vec<i32> = Reason::ALL.iter().map(|reason| reason.code()).collect();
    assert_eq!(codes, (0..=17).collect::<Vec<_>>());
    for reason in Reason::ALL {
        assert_eq!(Reason::from_code(reason.code()), Some(reason));
    }
    for unknown in [-1, 18, i32::MAX] {
        assert_eq!(Reason::from_code(unknown), None);
    }
    for (index, import) in Import::ALL.into_iter().enumerate() {
        assert_eq!(import.index() as usize, index);
    }
    let names: BTreeSet<&str> = Import::ALL.iter().map(|i| i.name()).collect();
    assert_eq!(names.len(), Import::ALL.len());
}

#[test]
fn ac_blt_16_to_19_pow_backend_parity() {
    use crate::sandbox_tests::{goal_ir, run};
    use velme_builtins::execution::Limits;
    use velme_diagnostics::Code;
    use velme_test_support::interpret;

    let ir = goal_ir(
        "x: Number, n: Number -> Number",
        &builtin("pow", &[&input("x"), &input("n")]),
    );
    let module = emit(&ir).expect("emits");

    let val = |s: &str| Value::Number(Number::parse(s).expect("a number"));

    let check_parity = |x: &str, n: &str| {
        let wasm_run = run(&module, &[val(x), val(n)], Limits::SYSTEM);
        let interpreted = interpret(&ir, vec![val(x), val(n)], Limits::SYSTEM);
        assert_eq!(
            wasm_run.result.as_ref().map(|v| (v.clone(), wasm_run.spent)),
            interpreted.as_ref().cloned(),
            "pow({x}, {n}) parity mismatch between wasm and interpreter"
        );
    };

    let check_error = |x: &str, n: &str| {
        let wasm_run = run(&module, &[val(x), val(n)], Limits::SYSTEM);
        let interpreted = interpret(&ir, vec![val(x), val(n)], Limits::SYSTEM);
        assert_eq!(
            wasm_run.result.as_ref().map(|v| (v.clone(), wasm_run.spent)),
            interpreted.as_ref().cloned(),
            "pow({x}, {n}) error parity mismatch between wasm and interpreter"
        );
        assert_eq!(
            wasm_run.result.expect_err("should fail").code(),
            Code::ArithmeticError,
            "pow({x}, {n}) should fail with ArithmeticError (VL0602)"
        );
    };

    // AC-BLT-16 & AC-BLT-19: value and fuel at n = 0, 1, 1000, -1000
    check_parity("2", "0");
    check_parity("2", "1");
    check_parity("2", "10");
    check_parity("2", "-2");
    check_parity("0", "0");
    check_parity("1", "1000");
    check_parity("1", "-1000");

    // AC-BLT-17: one-rounding cases and half-to-even ties
    check_parity("1.000000000000005", "3");
    check_parity("1.000000000000004", "-2");
    check_parity("0.5", "29");
    check_parity("2", "-29");

    // AC-BLT-18: errors for pow(2, 1.5), pow(2, 1001), pow(0, -1), pow(10, 29), pow(2, -9223372036854775808)
    check_error("2", "1.5");
    check_error("2", "1001");
    check_error("0", "-1");
    check_error("10", "29");
    check_error("2", "-9223372036854775808");
    check_error("2", "1000");
}

#[test]
fn text_addition_emits() {
    let source = "language: velme/0.3\ngoal Join(a: Text, b: Text) -> Text:\n    plan: \"Join texts.\"\n";
    let program = program(source);
    let document = format!(
        r#"{{"effects":[],"ir_version":"{}","builtins_version":"{}","goal":"Join","types":{{}},"domains":{{}},"inputs":[["a",{{"t":"Text"}}],["b",{{"t":"Text"}}]],"output":{{"t":"Text"}},"body":{}}}"#,
        velme_ir::IR_VERSION,
        velme_builtins::BUILTINS_VERSION,
        binary("add", &input("a"), &input("b"))
    );
    let ir = valid_ir(&program, &document);
    assert_module("Text addition", &ir);
}

#[test]
fn text_csv_goldens_emit() {
    let program = program(&read(&repo("tests/golden/ir/goals.velme")));
    for name in [
        "blt_37", "blt_38", "blt_39", "blt_40", "blt_41", "blt_42", "blt_43", "blt_44", "blt_45", "ir_34", "ir_35",
        "ir_36", "ir_37", "run_53", "run_54",
    ] {
        let ir = valid_ir(&program, &read(&repo(&format!("tests/golden/ir/text_csv/{name}.json"))));
        assert_module(name, &ir);
    }
}
