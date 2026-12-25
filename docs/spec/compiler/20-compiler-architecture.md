# 20 — Compiler Architecture

**Status:** v0.3 · **Area:** CMP
**Read when:** creating or wiring a crate, deciding where code belongs, adding a compiler phase, or changing how diagnostics are produced or rendered.
**Depends on:** [SPEC](../SPEC.md), [21-ir](21-ir.md), [22-spellbook-synthesis](22-spellbook-synthesis.md), [90-errors-glossary](../reference/90-errors-glossary.md)

## 1. Purpose & boundaries

Defines the Rust workspace, the compiler phases and what each consumes and produces, the diagnostics pipeline, and the
public compiler API that the CLI, a future LSP and the playground share. Syntax is owned by
[language/10](../language/10-syntax-grammar.md); type rules by [language/11](../language/11-types.md); IR shape by
[21-ir](21-ir.md); execution by [runtime/30](../runtime/30-execution-vibevm.md).

## 2. Workspace crates (D-15)

| Crate | Responsibility | May depend on (workspace) |
|---|---|---|
| `velme-diagnostics` | `Diagnostic` type, `VLnnnn` code enum, labels/spans, ariadne + JSON renderers | — |
| `velme-syntax` | indentation-aware lexer, Chumsky parser, AST with spans, literal parsing | `diagnostics` |
| `velme-builtins` | built-in catalog: names, signatures, pure Rust implementations, `builtins_version`; the cost table (D-54); the effect operation catalog (part of `builtins_version`); the execution types both backends share: `Limits`, `Spent`, `Interrupt`, `Error`, `Failure` and the wording of their diagnostics, and the `EffectHandler` trait with its value types (D-114, D-184) | `diagnostics` |
| `velme-sema` | name resolution, type checking, narrowing, call-graph build + cycle check → typed semantic model (HIR) | `syntax`, `builtins`, `diagnostics` |
| `velme-ir` | IR types, JSON Schema (schemars), canonical JSON, validator, lowering HIR → IR for compiler-owned parts | `sema`, `builtins`, `diagnostics` |
| `velme-check` | lowering of `check`/`examples` and domain predicates to IR; predicate evaluation on the interpreter, source-literal checks, membership walk called only by `velme-runtime-core`, failure reports (D-80, D-164) | `ir`, `interp`, `sema`, `builtins`, `diagnostics` |
| `velme-interp` | reference interpreter for IR (fuel-metered; pure but for `effect` nodes, which it performs only through the `EffectHandler` it is given, `runtime/30` R-RUN-05); re-exports the execution types of `velme-builtins` (D-114) | `ir`, `builtins`, `diagnostics` |
| `velme-synth` | Spellbook: `SynthProvider` trait, providers, prompt builder, retry loop, verification pipeline, test-input generator and declaration-local scarcity probe (D-164); drafting: asking for a program, reading the drafted one and assembling its confirmed items ([23-drafting](23-drafting.md)); domain predicates evaluated via `velme-check` | `ir`, `check`, `interp`, `sema`, `builtins` (the catalog for `SynthRequest.builtins`, D-98), `diagnostics` |
| `velme-wasm` | IR → core WASM emitter, Wasmtime sandbox host (M7); its effect imports call the `EffectHandler` it is given (`runtime/31` §6.3, D-184) | `ir`, `builtins`, `diagnostics` |
| `velme-runtime-core` | Portable build orchestration, registry validation, lock and artifact codecs, exclusive invocation of the membership walk, wave planning and ordered accounting, budgets, traces and run record data, interpreter execution, verification and its given and generated effect handlers, portable host ports (`runtime/30` §4.1, §8.1) | `ir`, `check`, `interp`, `synth`, `sema`, `builtins`, `diagnostics` |
| `velme-web` | Private (`publish = false`) portable browser adapter, locked handles and canonical Check and Run reports (RFC 0008 §2, D-295) | `runtime-core`, `builtins`, `diagnostics`, `ir`, `sema`, `synth`, `syntax` |
| `velme-runtime` | VibeVM native facade for `velme-runtime-core`, Tokio and Wasmtime execution, storage, lockfile and record/replay I/O, physical effects and staged file publication | `runtime-core`, `ir`, `check`, `interp`, `wasm`, `synth`, `sema` (its API takes `hir::Program`, §6, D-80), `builtins` (budget caps, D-77), `diagnostics` |
| `velme-cli` | binary `velme`: argument parsing, config, rendering, exit codes | any of the above |
| `velme-test-support` | golden runner, fixture loaders, scripted provider helpers, the typed valid-IR generator and differential harness (D-118) (dev-dependency only) | any library crate |

**R-CMP-01** Crate dependencies follow the table and INV-9. A dependency not listed there is an architecture change
(stop and raise it). Enforced by a `cargo xtask deps` check (or `cargo-deny` bans) in the gate.
**R-CMP-02** No library crate depends on `velme-cli`, `clap`, a terminal library or an LLM vendor SDK. Vendor codecs
and native vendor transport live only in `velme-synth` behind the `SynthProvider` trait (INV-7). The page controller
may attach credentials and perform the HTTP exchange only as pinned by the provider manifest (RFC 0008 §4). The
native `fetch` handler in `velme-runtime` reuses the HTTPS client used by `velme-synth` (RFC 0002 §6, T-6, R-REL-03).
**R-CMP-03** Terminal I/O, environment reads and exit codes belong to `velme-cli`. Browser gestures and display
belong to the page. Libraries return values and diagnostics. For `fetch` under `fetch_proxy = "env"`, the CLI reads
`HTTPS_PROXY`/`NO_PROXY` and passes the proxy settings into the runtime's fetch handler (`tooling/40` R-CLI-30).
**R-CMP-04** A new crate needs a real API or ownership boundary; a module inside an existing crate is the default.

```
            diagnostics
                 ▲
   ┌─────────────┼───────────────┐
 syntax      builtins            │
   ▲             ▲               │
   └──── sema ───┘               │
          ▲                      │
          ir ◄───────────────────┘
          ▲   ▲    ▲
     interp   │   wasm
      ▲  ▲    │     ▲
      │  check      │
      │   ▲         │
      synth         │
        ▲           │
        └─ runtime ─┘
              ▲
             cli
```

## 3. Phases

| # | Phase | Input | Output | Crate | Can call an LLM? |
|---|---|---|---|---|---|
| 1 | Lex | source text | tokens incl. `INDENT`/`DEDENT`, block scalars | `syntax` | no |
| 2 | Parse | tokens | AST, every node with a `Span` (file id, byte range) | `syntax` | no |
| 3 | Resolve | AST | symbol tables (types, goals, bindings), version header resolved | `sema` | no |
| 4 | Type-check | resolved AST | typed HIR: goal signatures with their effects, typed call bindings (gate blocks and `for` included), typed checks/examples with their `given` stubs, budgets | `sema` | no |
| 5 | Call graph | HIR | goal DAG (acyclic, VL0304), transitive effect sets (VL0309), per-goal binding DAG and waves | `sema` | no |
| 6 | Classify | HIR + graph | per goal: `leaf` / `composite` / `wired` (D-4) | `sema` | no |
| 7 | Synthesis request | HIR of one goal + child signatures | `SynthRequest` (22 §3) | `synth` | — |
| 8 | Synthesize | `SynthRequest` | candidate IR JSON (cache/lock first) | `synth` | **yes** (only phase) |
| 9 | Validate | candidate IR | validated IR or `VL0401`/`VL0402` diagnostics | `ir` | no |
| 10 | Verify | validated IR + checks + examples | accepted artifact or `VL0503` | `synth` + `interp` + `check` | no |
| 11 | Backend | accepted IR | interpreter plan or WASM module (M7) | `interp` / `wasm` | no |

**R-CMP-05** Phases 1–6 are pure functions of source text (+ builtins version). They never touch the network, the
artifact store or the clock. `velme check` runs phases 1–6 only and therefore never calls an LLM.
**R-CMP-06** The typed HIR is the only thing Spellbook consumes. Synthesis never re-parses source or reads the AST; the
prompt is built from HIR types, signatures, plan text, checks and examples (22 §3). Drafting
([23-drafting](23-drafting.md)) is not synthesis: it reads and checks source through `velme_sema::analyze`, the same way
`velme check` does, and never the AST.
**R-CMP-07** For `wired` goals (D-4) phases 7–8 are skipped; phase 9 validates the compiler-produced IR like any other.
**R-CMP-08** For `composite` goals the compiler emits the call section (`Call` nodes, compiler-only per D-5) and asks
Spellbook only for the tail; the two are joined before phase 9.
**R-CMP-09** Every phase is keyed per goal. A change to one goal invalidates only that goal's HIR-derived fingerprint
and the synthesis keys that include its **signature** (D-11): editing a leaf's plan does not re-synthesize its parents.
**R-CMP-10** Phases 1–5 recover and continue after errors so one run reports as many independent diagnostics as
possible (Chumsky recovery, poisoned types that suppress cascades). Phases 7+ run only if 1–6 produced no errors.

## 4. Typed semantic model (HIR)

The HIR is the stable contract between front end and back ends:

| Item | Contents |
|---|---|
| `Program` | language version, types, goals (in source order), file id |
| `RecordType` | name, ordered fields `(name, Type)`, span |
| `Type` | `Number`, `Text`, `Boolean`, `Nothing`, `Optional(T)`, `List(T)`, `Record(TypeId)` |
| `Goal` | name, params, output type, kind (`leaf`/`composite`/`wired`), `effects` (sorted capabilities, `language/12` R-GOAL-24), `plan` (normalized, D-21), `call` bindings, `checks`, `examples`, `budget`, spans |
| `Binding` | name, callee `GoalId`, typed args (references to inputs or earlier bindings), result type, wave number; for a `for` binding the list it iterates and the item name; for a binding in a gate arm, its block, arm and typed condition (`compiler/21` R-IR-29–30) |
| `Check` / `Example` | typed expression tree over inputs, bindings and `result` (language/13); an example also holds its typed `given` stubs (`language/10` R-SYN-28) |

**R-CMP-11** HIR carries resolved ids, not names; spans survive into HIR so later phases (verification, runtime check
failures) can point back at source.
**R-CMP-12** HIR is `serde`-serializable for golden tests (`tests/golden/sema/*.hir.json`) and for the `velme build
--emit hir` debug view.

## 5. Diagnostics (P-6, INV-10)

**R-CMP-13** Every user-facing error is a `Diagnostic { code: VLnnnn, severity, message, labels: [(Span, text)],
notes, help }`. The code enum lives in `velme-diagnostics` only; codes are never retyped as strings elsewhere (CC-*).
**R-CMP-14** Messages are written for a learner: say what went wrong in plain words, point at the source, and suggest
the fix (`help:`). Jargon (DAG, IR, fuel) appears only in notes or in `--verbose`.
**R-CMP-15** Two renderers: `human` (ariadne, colour when a TTY) and `json` (one object per diagnostic: `code`,
`severity`, `message`, `file`, `span`, `labels`, `notes`, `help`, laid out as in `tooling/40` R-CLI-08, D-68). The
JSON shape is versioned and additive-only; tools and the playground depend on it.
**R-CMP-16** Diagnostics are emitted sorted by (file, start offset, code) so output is deterministic (INV-3).
**R-CMP-17** Runtime failures (`VL05xx` except the source diagnostic `VL0506`, and `VL06xx`) reuse the same
`Diagnostic` type, with the check or call span as the primary label and the offending values as notes (runtime/30 §6).

Example (human renderer):

```
Error: This call gives CalculateScore a Text, but it needs a Player.  [VL0204]
    ╭─[ player.velme:14:32 ]
    │
 14 │         score = CalculateScore("hello")
    │                                ───┬───
    │                                   ╰───── here
    │
    │ Help: pass the `player` input instead
────╯
```

The first line ends with the code (AC-ERR-03, D-72); past 20 diagnostics the rest are counted as "…and N more"
(`language/10` R-SYN-17).

## 6. Public compiler API

The API is the same for CLI, LSP and playground. Sketch (names normative, signatures indicative):

```rust
pub struct SourceFile { pub id: FileId, pub path: Utf8PathBuf, pub text: String }

pub fn parse(file: &SourceFile) -> (Option<ast::Program>, Vec<Diagnostic>);            // velme-syntax
pub fn analyze(file: &SourceFile) -> (Option<hir::Program>, Vec<Diagnostic>);          // velme-sema (phases 1–6)
pub fn lower_goal(p: &hir::Program, g: GoalId) -> ir::GoalSkeleton;                     // velme-ir (call section / wired body)
pub fn validate(ir_json: &str, req: &ir::Request) -> Result<ValidIr, Vec<Diagnostic>>; // velme-ir
// Request { program, goal, calls, origin }: text in, since stage 1 is the schema; `calls` is the compiler's call
// section (with child signatures) and `origin` says whether it is joined into a candidate or compared (21 §6).
pub async fn build(p: &hir::Program, opts: BuildOptions, store: &dyn ArtifactStore,
                   backend: Option<&dyn SynthBackend>) -> BuildReport;                  // velme-runtime (D-54)
pub async fn run(p: &hir::Program, lock: &Lockfile, goal: GoalId, input: Value,
                 opts: RunOptions) -> RunOutcome;                                       // velme-runtime
pub fn explain(p: &hir::Program, g: GoalId) -> Explanation;                             // velme-runtime (no LLM)
```

**R-CMP-18** `analyze` is synchronous, allocation-bounded and fast enough for keystroke-level use by an editor
(target: < 50 ms for a 1 000-line file, `delivery/51`).
**R-CMP-19** Everything that can reach a provider takes the provider's `SynthBackend` (`compiler/22` R-SYNTH-25) as an explicit argument; passing `None` (the
`--locked`/offline path) makes synthesis impossible by construction (INV-7). The only permitted network paths are explicit
provider synthesis and native live `fetch` and `send` for declared, authorized effects. Native `run --offline`
refuses a run whose entry goal's subtree declares `fetch` (`VL0802`). Browser execution uses offline fetch fixtures
and prepares outbound requests only in Preview, without runtime DNS or dispatch (R-RUN-44). Only an explicit
synthesis build can use a provider in the browser. Check, build and test never perform runtime effects (`compiler/22` R-SYNTH-74).
**R-CMP-20** The native `build` entry point in `velme-runtime` delegates to `velme-runtime-core`. The core applies
lock and store staleness rules and the `compiler/22` R-SYNTH-02 lookup order: matching lock entry, a recheck of the
locked artifact when only examples or checks were added (`runtime/32` R-ART-31), candidates under the same
synthesis key in store order, then the explicit synthesis backend. Strict locked loads use the exact
referenced artifacts without provider access. The core implements `velme-synth`'s `ChildRunner` using the shared
scheduler. Verification passes the whole candidate and its accepted children through that scheduler and its
verification handlers with no physical effect I/O (D-98, R-SYNTH-74).
The browser store grants publication rights to at most one build. Before publishing, it checks every distinct
source path in the outgoing lock, including paths carried over from earlier builds. Each path must satisfy the
browser source path rules, including the 1 KiB and 32-component limits. Multiple goals may share an exact path.
An invalid path or two distinct paths equal under project path folding cause `VL0901`.

The browser store refuses a canonical lock over 16 MiB or a generation over 32 MiB with `browser_resource_limit`
(RFC 0008 §2, D-295). The generation includes the project header, lock and all retained and staged artifacts
with their headers, counting each artifact address once. The store publishes verified artifacts and the complete
lock together for the active build and revision. Failure, cancellation or a newer revision discards unpublished
work. Native storage and concurrent builds follow `runtime/32`.
Locked mutation verification binds each validated candidate as an ephemeral root in that same scheduler. The
children still come from the locked artifact registry. The candidate has no artifact or cache identity and is never
written to the store or lock (R-SYNTH-86, D-257).

**R-CMP-21** `velme-runtime-core` owns no native I/O. Hosts supply storage and scoped publication, a wave executor,
leaf invocation, clocks, entropy and synthesis retry sleeping. The core owns admission, ordered accounting and
failure selection. Its serial executor runs every
admitted sibling subject to the same run-wide stops and send gates as the native executor.
The browser scheduler shares immutable call names across loop items. It keeps argument storage charged while
the run retains it and reserves the checked size of the wave, including owned names, paths and child storage,
before expanding it. The Worker carries one working-memory reservation from frame decoding through dispatch
and reply encoding. It counts the input backing buffer and WebAssembly copy, retained project, fixture and file
data, and overlapping reply buffers for as long as they coexist. The browser bounds the decoded input stream
before assembling the full frame.
The core's default-off build depends on no native scheduler, filesystem capability or WASM engine, vendor HTTP/TLS
transport, or native random-source implementation (RFC 0008 §1, §5).

## 7. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-CMP-01 | The dependency check fails the gate if any crate adds a dependency outside §2 (e.g. `velme-ir` → `velme-cli`). Its allow-list includes `velme-runtime-core` and private `velme-web` with the edges in §2. |
| AC-CMP-02 | `velme check` on any golden program performs zero network calls and never invokes a provider (asserted with a provider that panics on use); it reads the store only to validate locked IR (`tooling/40` §2). |
| AC-CMP-03 | A file with three independent errors (syntax in one goal, unknown type in another, cycle between two others) reports all three in one run, sorted by position. |
| AC-CMP-04 | `--json` diagnostics (`tooling/40` R-CLI-08) for every golden error file match their snapshots. |
| AC-CMP-05 | Editing only a leaf goal's `plan` changes that goal's synthesis key and no ancestor's (D-11). |
| AC-CMP-06 | A `wired` goal (D-4) builds and runs with no provider configured. |
| AC-CMP-07 | `analyze` on a 1 000-line program from a seeded generator completes in < 50 ms on the reference machine (`delivery/51` §6), asserted by an ignored release-mode test that `cargo xtask gate` runs (D-130, D-131). |
| AC-CMP-08 | `velme-synth`'s public API takes no `&dyn ArtifactStore`; a `cargo xtask deps` check confirms no new dependency edge outside §2 (D-54). |
| AC-CMP-09 | Crate-boundary checks keep draws/probe in `velme-synth`, predicate evaluation and membership implementation in `velme-check`, and membership-walk invocation exclusively in `velme-runtime-core`. The native facade `velme-runtime` delegates to the core. No backend → check or check → synth edge/import is introduced. `velme check` probes without constructing a provider (R-CMP-01, D-164). Tested by D4 (runtime), D5 (probe). |
| AC-CMP-10 | `velme-interp` and `velme-wasm` reach effects only through the `EffectHandler` trait of `velme-builtins`; `cargo xtask deps` finds no edge from either to `velme-runtime` or `velme-check` (INV-9, D-184). |
| AC-CMP-11 | Locked mutation replay executes a replacement root through the scheduler with the original locked children and no artifact or cache identity for the replacement. The replay writes no project, store, lock or cache files (R-CMP-20, R-SYNTH-86). |
| AC-CMP-12 | The locked default-off portable graph builds for native and wasm32-unknown-unknown. The gate rejects forbidden declared and resolved normal/build dependencies, unified native features and production use of named dev exceptions. It checks dev edges separately (R-CMP-21). |
| AC-CMP-13 | The locked browser adapter performs CLI Check’s pure membership analysis and accepts locked Run’s broken-example artifact (AC-ART-11). It applies full-message and working-memory caps and native lock diagnostic precedence. Browser Build accepts multiple goals at one exact path. It rejects a folded collision across successive builds and an over-limit carried path with `VL0901`. Lock and generation size overflows return `browser_resource_limit`. Each refusal preserves the previous generation and permits a retry (R-CMP-20). A refusal during a diagnostic-only artifact read returns `browser_resource_limit`. A handle is issued only for a complete validated closure and is bound to its purpose, validated root, Worker and project revision. Release, reset, cancellation of the pending request, revision change and Worker replacement invalidate it. A late cancel cannot invalidate a newer handle at the same revision. Late and duplicate completions are discarded. A runtime-build mismatch is rejected before any state change, even when both builds share a package version. Check and Run report bytes match the native `velme-cli/1` serializer, with the existing timing exception for traces (RFC 0008 §2, D-294, D-295). AC-RUN-66, AC-RUN-67 and AC-SEC-22 extend this coverage to publication, injected timeouts and Worker termination. |
