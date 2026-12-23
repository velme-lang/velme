# 50 — Roadmap, MVP Scope & Success Criteria

**Status:** v0.3 · **Area:** RDM
**Read when:** deciding what to build next, whether something is in the MVP, or what "done" means for v0.1.
**Depends on:** [SPEC](../SPEC.md), [51-testing-quality](51-testing-quality.md), all language/compiler/runtime specs (each owns its `AC-*`)

## 1. Purpose & boundaries

Sequences the v0.1 build into phases M0–M8 (D-16), fixes the MVP scope and exclusions, and defines the MVP success
criteria. `docs/plan/mvp-plan.md` breaks the phases into buildable steps; phase status is the git state (`mN-*`
branch, `mN-verified` tag; D-66). This file is the stable definition both follow.

**R-RDM-01** Build only the current phase. Don't scaffold later phases; `Future` items are never built in v0.1.
**R-RDM-02** Each phase ends at a Stop & Verify Gate with its exit criteria green and its `AC-*` ids covered by
tests (R-QA-01), before the next phase starts. Every `AC-*` id in the spec is owned by exactly one phase's exit criteria
in §2 (a criterion split across backends names each part); the coverage audit (`delivery/51` §5) uses that ownership.
Criteria added after the MVP name their phase instead: in their own row ("Tested by D4"), or, for the criteria RFC 0002
adds for 0.3 (AC-SYN-21+, AC-GOAL-19+, AC-TYP-33, AC-CHK-17, AC-BLT-20+, AC-IR-22+, AC-SYNTH-74+, AC-RUN-18+,
AC-SBX-10+, AC-ART-17+, AC-SEC-10+, AC-CLI-31+), phase P4 of `docs/plan`, never the M-phase whose `AC-X-*` the id would
otherwise match.
**R-RDM-03** Every phase is testable without the phases after it: before M5 there is no LLM — IR is hand-written in
fixtures, installed into the store and `velme.lock` by a `velme-test-support` helper (D-16), so `velme run` works from
M3; before M7 the interpreter is the only backend.

## 2. Phases

Leaf execution comes before the DAG runtime (F-15, D-16).

| Phase | Goal | Scope | Specs touched | Deliverable | Exit criteria |
|---|---|---|---|---|---|
| **M0** | Repository & gate | Cargo workspace with the D-15 crates as empty libs, pinned toolchain, `cargo xtask verify`, CI skeleton, license files, `README`, `CONTRIBUTING.md` (D-65) | `delivery/51`, `delivery/52` | `cargo xtask verify` green | AC-REL-01, AC-REL-02, AC-QA-01, AC-QA-03, AC-CMP-01 |
| **M1** | Syntax | indentation-aware lexer, Chumsky parser for the whole v0.1 grammar incl. literals, `examples`, `budget`, header; AST with spans; diagnostics crate + ariadne rendering; parser golden corpus | `language/10`, `compiler/20`, `reference/90` | `velme check` reports parse errors | AC-SYN-*, AC-ERR-*, `VL01xx` golden tests, AC-CLI-01 (parse part) |
| **M2** | Semantics | name resolution, type checking incl. check DSL narrowing, call rules, cycle detection, wired goals (D-4) | `language/11..14`, `compiler/20` | `velme check` fully validates a program | AC-TYP-*, AC-GOAL-* (static), AC-CHK-* (typing), AC-CMP-03, AC-CMP-04, AC-RDM-04, AC-RDM-05 |
| **M3** | IR, interpreter, checks, store & lock | IR types + JSON Schema + validator; JSON input mapping (D-77); builtins incl. `random`/`range`; reference interpreter for leaf goals; check and example evaluation; fingerprints (D-11, D-21), content-addressed store + manifest, `velme.lock` read/write and staleness (D-12); fixture installer in `velme-test-support` | `compiler/21`, `language/13..14`, `runtime/30`, `runtime/32` | `velme run`/`velme test` on a leaf goal with fixture IR from the lock | AC-IR-*, AC-BLT-*, AC-CHK-* (eval), AC-ART-04, AC-ART-06, AC-ART-08, AC-ART-12, AC-CMP-02, AC-SEC-04, AC-RDM-06 |
| **M4** | DAG runtime | composite goals, wave scheduling on Tokio, deterministic failure (D-9), budgets (fuel in interpreter, calls, depth, sizes), trace, `run`/`trace`/`explain` | `runtime/30`, `tooling/40` | `velme run multi_goal.velme` | AC-RUN-*, AC-RDM-02, AC-RDM-03, AC-RDM-09 (interpreter), AC-CLI-06/07, AC-QA-05 |
| **M5** | Spellbook | `SynthProvider` trait, `anthropic`/`ollama`/`external`/`replay`/`scripted`, external protocol, prompt contract, structured output, retry with diagnostics, verification pipeline, generated test inputs | `compiler/22`, `tooling/41` | plan → runnable goal via `velme build`; a second build makes no provider call | AC-SYNTH-* except AC-SYNTH-08 (M6), AC-ART-01/02/03/09/10, AC-CMP-05, AC-CMP-06, AC-CMP-08, AC-SEC-02/03/05/06/09, AC-QA-02, AC-REL-03, AC-REL-05, AC-RDM-01, AC-RDM-08 |
| **M6** | CLI completion | `--locked`/`--offline`, `artifact` command, config file, input/output mapping (D-23), exit codes, cache commands, synth log (R-SYNTH-23) | `runtime/32`, `tooling/40`, `compiler/22` | `velme run --locked --offline` on a cloned project | AC-ART-05, AC-ART-07, AC-ART-11, AC-BLT-10, AC-SYNTH-08, AC-CLI-* (except 06/07), AC-SEC-08 |
| **M7** | WASM backend | IR → core WASM for leaf goals, `wasmparser` validation, Wasmtime with fuel + epoch + `ResourceLimiter`, host-function allowlist, differential tests vs interpreter | `runtime/31`, `delivery/51` | `velme run --backend wasm` equals interpreter | AC-SBX-*, AC-SEC-01/07, AC-RDM-07, AC-RDM-09 (WASM), AC-BLT-01/04, AC-TYP-06/15, AC-QA-05, AC-CHK-11 (WASM halves, D-118), AC-QA-06 |
| **M8** | MVP gate | all success criteria end-to-end, examples tree, fuzz smoke, perf targets, security baseline, docs, release dry run | all | `v0.1.0-alpha` release candidate (the dry run builds `0.1.0`; tagged `0.1.0-alpha.1` after the gate, D-146) | §5 all green; `delivery/51` §6 targets met; AC-CMP-07, AC-QA-04, AC-QA-07, AC-REL-04 |

## 3. MVP scope

| Area | Item | Phase | Status |
|---|---|---|---|
| Language | `type`, `goal`, `plan`, `check`, `call` | M1–M2 | v0.1 |
| Language | `List<T>`, `T?`, `Number`/`Text`/`Boolean`/`Nothing`, records | M1–M2 | v0.1 |
| Language | `examples:` (D-7), `budget` (D-8), `language:` header | M1–M3 | v0.1 |
| Compiler | parser, AST, symbol resolution, type checking | M1–M2 | v0.1 |
| Compiler | call graph, cycle detection | M2 | v0.1 |
| Compiler | Velme IR, IR validation | M3 | v0.1 |
| Compiler | body-only maps and `group_by` on interpreter and WASM | P6 | v0.4 (D-213; [RFC 0003](../../../rfc/0003-maps-and-group.md)) |
| Compiler | text builtins, `split_csv`, `parse_number`, list `at`/`slice`, `round` places and modes, `to_fixed`; notation grammar 4 (text methods, subscripts, f-strings, `+` on Text) on interpreter and WASM | P6 | v0.4 (D-224–232; [RFC 0004](../../../rfc/0004-text-and-csv.md)) |
| Compiler | `language: velme/0.4` beside `velme/0.3` with one `language_version` feature gate; `Date` (JSON, source literals by expected type, `.year`/`.month`/`.day`, ordering), Date builtins with explicit numeric patterns, `today()`; notation grammar 5 (`timedelta`, `relativedelta`, `(b - a).days`, `strptime`/`strftime`) on interpreter and WASM | P6 | v0.4 (D-236–245; [RFC 0005](../../../rfc/0005-dates.md)) |
| AI | real providers `anthropic` + `ollama` (D-41), structured IR output, retry with diagnostics | M5 | v0.1 |
| AI | `external` backend protocol for human/tool-written IR (D-42) | M5 | v0.1 |
| AI | replay + scripted providers (D-13) | M5 | v0.1 |
| Runtime | reference interpreter | M3 | v0.1 |
| Runtime | composite-goal DAG executor, parallel waves | M4 | v0.1 |
| Runtime | CPU (fuel), memory, call, depth, size budgets | M4, M7 | v0.1 |
| Runtime | WASM backend for leaf goals, Wasmtime sandbox | M7 | v0.1 |
| Validation | deterministic check DSL, generated test values, check runner | M3, M5 | v0.1 |
| Validation | artifact cache + lockfile (D-12) | M3 (`--locked`/`--offline`: M6) | v0.1 |
| DevEx | CLI, source errors, execution trace, IR view (`artifact`), local telemetry | M1–M6 | v0.1 |

## 4. Not in the MVP

| Excluded | Status | Note |
|---|---|---|
| Recursion between goals (self or mutual) | rejected (RFC 0002) | rejected `VL0304` (R-GOAL-11); recursion inside a goal (`letfn`) came in 0.3 (D-182) |
| Loops, `when`/`choose` conditional calls | 0.3 | RFC 0002 (D-180, D-181) |
| Reading files, HTTPS GET and saving files inside goals | 0.3 | declared and granted effects, RFC 0002 (INV-4, D-173, D-174) |
| Databases, other HTTP methods, processes, secrets inside goals | Future | Q-36, Q-37 |
| Project site `velme.dev` (install, quickstart, guide, reference, examples) with the playground on its own origin `play.velme.dev` | Future | D-311; after the P7p gate, before the public P7p gate |
| Playground with secrets and live `fetch`/`send` in the browser | Future | D-311, D-269; before the launch for non-coders |
| User-defined effects | Future | 0.3 has five built-in capabilities (D-173) |
| Automatic production hot swap | Future | Coach, `runtime/32` |
| Multiple LLM agents, fine-tuning | Future | provider trait allows later |
| Package ecosystem, modules/imports | Future | D-18 single file; design: Q-16 |
| Full Component Model composition / WIT | Future | `runtime/31` |
| Distributed execution, remote artifact store | Future | `runtime/32` |
| Mathematical proof of checks | Future | checks are properties, not proofs |
| Maps in signatures, record fields, examples, checks and JSON I/O; map JSON encode/decode | Future | D-213, Q-36 |
| Map update, merge, `count_by`, sorting, composite/Boolean/optional keys, local-function memoization | Future | D-216, D-219; use `concat` for composite Text keys |
| Text index and slice, padding and alignment, thousands grouping, locale formats, Unicode case mapping and normalization, regular expressions, a CSV writer, multi-line CSV records, other delimiters, `parse_number` with grouping | Future | R-BLT-03, RFC 0004 §8 |
| Enums, tuples, generics, binary `Float` | Future | D-36 |
| `DateTime`, `Instant`, `Duration`, named time zones, Date domains, month and day names, two-digit years, ISO weeks, business calendars, layout guessing | Future | D-242, D-245, Q-42; design in RFC 0005 §9 |
| Untyped beginner parameters | Future | D-3 |

## 5. MVP success criteria

**R-RDM-04** The MVP gate passes only when each criterion below passes reliably: 20 consecutive runs of its test in the
replay/scripted configuration, each in a fresh process, counted by `cargo xtask gate` (D-130), plus one live run per
synthesis criterion (AC-RDM-01, AC-RDM-02, AC-RDM-08). The live run is a manual gate step through the CLI, never part of
`cargo xtask verify` (D-13); its transcripts, model version and lock go in the gate report and are not committed
(D-148).

| ID | Criterion | Program / check | Phase |
|---|---|---|---|
| AC-RDM-01 | **Simple goal** — synthesized from plan, passes its check | `goal Add(a: Number, b: Number) -> Number:` `plan: "Add a and b."` `check: - result == a + b` | M5 |
| AC-RDM-02 | **Goal composition** — wired composite goal runs with no synthesis for `Main` | see below | M4 |
| AC-RDM-03 | **Parallel calls** — three independent children run concurrently (overlapping spans in trace), result and trace order identical to sequential execution | a composite with three independent heavy children (D-138) | M4 |
| AC-RDM-04 | **Type mismatch** — invalid call rejected before execution | `CalculateScore("hello")` → `VL0204` | M2 |
| AC-RDM-05 | **Cycle** — `A → B → A` fails compilation | → `VL0304` naming the cycle | M2 |
| AC-RDM-06 | **Check failure** — shows the exact failed assertion and the values | → `VL0501` with expected/got | M3 |
| AC-RDM-07 | **Timeout** — deliberately expensive program terminated | fuel → `VL0601`; watchdog → `VL0603` | M4 (interp), M7 (WASM) |
| AC-RDM-08 | **Cache** — unchanged source performs zero synthesis | provider call count = 0 on second `build`; the build still re-verifies every locked goal, so on a slow machine it can stop with `VL0603`, keeping the entry (`runtime/32` R-ART-22) | M5 |
| AC-RDM-09 | **Reproducibility** — same source + inputs + lock + seed ⇒ byte-identical result and trace (excluding durations, `runtime/30` §8), interpreter and WASM | 100 runs, both backends | M4 (interpreter), M7 (WASM) |

AC-RDM-02 program (legal per D-4 — every goal has a body):

```text
goal Double(x: Number) -> Number:
    plan: "Multiply x by 2."
    check:
        - result == x * 2

goal AddOne(x: Number) -> Number:
    plan: "Add 1 to x."
    check:
        - result == x + 1

goal Main(x: Number) -> Number:
    call:
        doubled = Double(x)
        result = AddOne(doubled)
    plan: |
        Return the result from the second goal.
```

## 6. After the MVP

| Item | Notes |
|---|---|
| P7b — Browser host | G8 verifies locked parity and the release size baseline (AC-RUN-67, AC-WEB-01, `tooling/42`) |
| P7p — Playground | after G8, ship the editor, run button, trace view, goal graph and friendly failures (INV-9, D-37, AC-WEB-02, `tooling/42`) |
| Coach: telemetry → candidate → validate → checks → benchmark → store; later A/B, promotion, rollback | safety rule in `runtime/32` |
| Tree-sitter grammar, LSP, VS Code extension | D-25 corpus parity |
| Further providers, provider routing | trait already neutral |
| Component Model + WIT, typed cross-goal components | v0.2+ |
| Modules | through an RFC (`delivery/52`); conditional calls and effects came in 0.3 (RFC 0002) |
| Remote artifact store (Redis + object storage + PostgreSQL), Velme Cloud | separate private repos |
| User-level `allowed_providers`, restricting which configured providers a project may choose | Q-28, closed for v0.1 without it (D-127) |
| `--offline` rebuilding a wired goal whose children are all fresh | Q-29, a later relaxation; `VL0404` in v0.1 (D-128) |
| `nightly.yml`, `live-llm.yml` and stored benchmark baselines (R-QA-08) | after v0.1.0-alpha (D-132) |
| "Plain goal first" guidance: lock a simple goal, then check the fast one as `result == simple(x)` | guide; the agent skill part is delivered (`skills/velme/SKILL.md`, P12e), as `call:` bindings compared in a check, since a check cannot call a goal (R-CHK-03) |
| Weak-check notices in the playground's build pane | deferred: `velme test` and `velme build` show them (R-CLI-41), but the playground's build summary has no field for them yet |
| Trusted-base table with per-component line counts, regenerated by an `xtask` and dated at each gate | page from P12a |
| "Checked / believed / under no digest" notes for `velme.lock`, the artifact manifest, run records and `velme-bindings/1` | `runtime/32` §5, RFC 0009 §6 |
| Error reference ordered by frequency, as "what you saw / why / what to write", seeded from synthesis logs; a fix column in `reference/90` | the errors table is delivered in the agent skill (P12e), chosen by judgement rather than from logs; the fix column in `reference/90` is not |
| Typed `data` object on each diagnostic holding the message's placeholder values, so retries, the playground and the TS bindings match fields instead of text | additive to `velme-cli/1` (R-CLI-08) |
| Public record of wrong accepts (kinds: wrong implementation locked, stale lock admitted, rule not enforced, wrong explain or trace) with counts, and a "how it was tested" section: agent attack campaigns trying to get a wrong implementation accepted, `cargo-mutants` on the validator and check lowering | `reference/`, `delivery/51` |
| Each `INV-*` tied to its named tests with a "not covered" list, kept honest by `ac-audit` | SPEC.md §2 |
| Limit triage guide: per limit code, the program shapes that hit it and the cure, reused as that code's synthesis retry hint | `runtime/30` |
| `debug_assert` policy: debug-only code never changes a verdict, report or lock; a silent wrong answer needs a real assert; an `xtask` inventory | `docs/code-conventions.md` |
| Seeded scheduler-order test backing `--jobs` determinism (R-RUN-07) | `delivery/51` |

## 7. Acceptance criteria

This file's criteria are AC-RDM-01..09 in §5.
