# Velme — Specification Index

**Velme** is an intent-driven programming language that a child can start with and a professional can choose
deliberately. A program declares typed **goals**; each goal states its intent in a natural-language `plan`, the other
goals it may use in a `call` block, and executable `check` assertions. An LLM (**Spellbook**) synthesizes a typed
**Velme IR** implementation from the plan; a deterministic validator, a reference interpreter and a sandboxed runtime
(**VibeVM**) decide whether that implementation is accepted and run it.

> **Velme is a language and compiler first; the LLM is a synthesis backend, not the language runtime.**

- **Implementation:** Rust workspace — Chumsky parser, serde IR + JSON Schema, reference interpreter, Tokio DAG
  scheduler, Wasmtime sandbox (WASM backend after the interpreter is stable).
- **Surface (velme/0.3 through velme/0.6):** `type` (records and input domains with `one of`/`where`), `goal`, optional
  `effects` and `budget`, `call` (with `for`, `when`/`otherwise` and `choose`), `plan`, `check`, `examples` (with
  `given:`); `velme/0.4` adds the `Date` type and `today()` (D-236–237); older `velme/0.2` and `velme/0.1` headers are
  rejected (D-160, D-185).
- **Works offline:** with a committed lockfile, `velme check/run/test` need no network and no account (INV-7), except a `run` or `trace` whose goals declare live `fetch` or live `send` (R-CLI-02, D-277).
- **Open core:** language, compiler, runtime, CLI and spec are open source; hosted services are separate products.

---

## 1. How to use this spec

`SPEC.md` is the only file meant to be read every time. Everything else is loaded on demand.
Each child file states what it is for in its first five lines, so you can route without reading the body.

### Routing table

| If you are working on… | Read |
|---|---|
| Anything at all | this file (invariants, principles, decisions index) |
| Lexer, indentation, grammar, literals, file header | `language/10` |
| Types, records, nullability, `Number` semantics, equality, JSON mapping | `language/11` |
| `goal` / `effects` / `call` / `plan` / `examples` / `budget`, call rules, `for`/`when`/`choose`, `given:`, the call DAG | `language/12` |
| The `check` assertion language | `language/13` |
| Built-in functions, `random`, JSON builtins, the effect operation catalog, builtins versioning | `language/14` |
| Crate layout, compiler phases, diagnostics, error reporting | `compiler/20` |
| Velme IR nodes, JSON schema, IR validation | `compiler/21` |
| Spellbook: provider trait, prompt contract, retry, verification pipeline, test inputs | `compiler/22` |
| Drafting: the prompt, the sample excerpt and the retry message, then reading the reply: extraction, draft rules, items, marks, the literal writer, assembling confirmed items | `compiler/23` |
| Interpreter semantics, DAG scheduler, failure semantics, determinism, trace | `runtime/30` |
| WASM backend, Wasmtime sandbox, fuel/epoch/memory limits, host functions | `runtime/31` |
| Fingerprints, artifacts, manifest, lockfile, cache layout, Coach (Future) | `runtime/32` |
| Host bindings, descriptors and wire types | `runtime/33` |
| CLI commands, input/output format, explain, trace, exit codes | `tooling/40` |
| Capability model, effect grants and approval, threat model, secrets, learner privacy | `tooling/41` |
| Playground UX: layout, check and run, gallery, build, paste, shares, the run form and app links | `tooling/42` |
| Browser host release identity, locked gallery pins, size baseline, static release and Worker confinement | `tooling/43` |
| Playground state ownership, live preview demos and shell records | `tooling/44` |
| Sequencing, MVP scope, what is not MVP, success criteria | `delivery/50` |
| Tests, golden files, fuzzing, differential testing, benchmarks, quality gates | `delivery/51` |
| Repo layout, CI, releases, distribution, license, governance, RFCs | `delivery/52` |
| Error codes, failure kinds, reserved words, glossary | `reference/90` |
| What an accepted, locked goal guarantees, what it doesn't, and what that rests on | `reference/91` |
| Why a design choice was made; open questions for the owner | `reference/92` |

### Identifier scheme

| Prefix | Meaning | Defined in |
|---|---|---|
| `INV-n` | architectural invariant | this file |
| `P-n` | design principle | this file |
| `D-n` | design decision (the *why* behind a rule) | `reference/92` |
| `Q-n` | open question for the project owner | `reference/92` |
| `R-<AREA>-nn` | binding rule | the owning child file |
| `AC-<AREA>-nn` | testable acceptance criterion | the owning child file |
| `VLnnnn` | stable diagnostic / error code | `reference/90` |
| `CC-*` | code convention | `docs/code-conventions.md` |

Areas: `SYN` 10 · `TYP` 11 · `GOAL` 12 · `CHK` 13 · `BLT` 14 · `CMP` 20 · `IR` 21 · `SYNTH` 22 · `DRAFT` 23 ·
`RUN` 30 · `SBX` 31 · `ART` 32 · `CLI` 40 · `SEC` 41 · `RDM` 50 · `QA` 51 · `REL` 52 · `ERR` 90.

### Status tags

`velme/0.6` — accepted, implementation pending in P16 (D-390–414). Only an explicit
`language: velme/0.6` selects these rules. Earlier files retain their behavior, IR, builtins,
generated cases, requests, prompts, keys and locks.

`v0.1` — build now · `v0.3` — built in P4 (RFC 0002: effects, loops, conditional calls, local recursion) ·
`v0.4` — built in P6 ([RFC 0003](../../rfc/0003-maps-and-group.md), [0004](../../rfc/0004-text-and-csv.md),
[0005](../../rfc/0005-dates.md)) ·
`v0.1-ready` — reserved (keyword, IR field, schema slot) in v0.1, feature deferred · `Future` — do not build, do not
contradict. These scope tags remain work labels, not the accepted language/IR version: D-160 set those to 0.2 and
D-185 set them to 0.3; D-217 sets IR and builtins to 0.4, and D-237 adds the `velme/0.4` header beside `velme/0.3`. D1 performs the coordinated tree-wide tag rename.

---

## 2. Architectural invariants

These hold for the life of the language. A change that breaks one is an architecture decision, not a patch.

| ID | Invariant |
|---|---|
| **INV-1** | The LLM never produces executable code. It produces Velme IR, as JSON or a reply notation that `velme-synth` lowers deterministically to IR before the validator (D-152), and nothing executes until that IR passes the deterministic validator (`compiler/21`). The validator — not the prompt — is the trust boundary. A drafted program (D-381) is untrusted text: it is never locked, lowered or run, and becomes source only item by item, as the user confirms each one. |
| **INV-2** | `check` assertions are evaluated by the runtime with deterministic semantics; an LLM never decides whether a result passes. |
| **INV-3** | Same source + same inputs + same locked artifacts + same effect results (the run seed and clock included) ⇒ same result and same trace, on every backend. A goal whose call subtree declares no effects is pure: same inputs ⇒ same result. The reference interpreter defines the semantics; any other backend must match it. |
| **INV-4** | Goals have no ambient authority. A goal uses only its inputs, its declared calls, whitelisted built-ins and host functions, and the effects its signature declares (`effects`) and the project grants in `velme.toml`, within the user's approval. The runtime refuses any other effect, and build and test perform none. |
| **INV-5** | Every execution is bounded: per-invocation fuel, memory, recursion depth, scratch stack, list size and output size; whole-run goal calls, call depth, fuel, retained output bytes and the trace's rendered value bytes; per-capability effect operations, bytes, files and fetch time, each configurable up to a fixed ceiling; and a wall-clock watchdog. Limits the source decides are checked statically; the rest are metered deterministically at run time, except fetch time. |
| **INV-6** | The set of possible calls is fixed by source before synthesis, and the goal graph is acyclic. A goal calls only goals named in its own `call` block: as a binding, once per item of a `for`, or in the `when`/`choose` arm its source condition selects. Synthesized IR cannot add, remove, reorder or select calls (D-5). |
| **INV-7** | The language core works without a network or an account when artifacts are locked. Synthesis providers sit behind one provider-neutral trait; no vendor type or SDK leaks into core crates. |
| **INV-8** | Artifacts are content-addressed and immutable; nothing is cached or looked up by goal name alone. Every artifact records the language, compiler, IR, builtins, prompt and model versions that produced it. |
| **INV-9** | Crate dependencies flow one way: `syntax → sema → ir → (interp, wasm) → runtime → cli`, with checks between the interpreter and their users: `sema → ir → interp → check → (synth, runtime)` (D-80) (`diagnostics` and `builtins` are leaf crates any layer may use); core crates never depend on the CLI or on a concrete LLM provider (`compiler/20`). |
| **INV-10** | Diagnostic codes are stable: once released, an `VLnnnn` code is never reused for a different meaning. |

## 3. Design principles

| ID | Principle |
|---|---|
| **P-1** | **Language first** — the spec defines Velme; the implementation and the LLM never silently become the definition. |
| **P-2** | **Progressive disclosure** — one semantic model from the first beginner goal to professional code; advanced features add to it, never replace it. |
| **P-3** | **Reject rather than guess** — prefer a simple rule with a friendly diagnostic over clever inference (e.g. call bindings in source order, `language/12` §3). |
| **P-4** | **Interpreter first** — the reference interpreter stabilizes semantics; WASM is an optimization backend. |
| **P-5** | **Small core first** — recursion inside a goal, loops and conditionals over calls, and effects came in 0.3 (RFC 0002) after the straight-line DAG was stable. Generics and modules still wait. |
| **P-6** | **Friendly words, stable codes** — human messages are written for a learner; codes and JSON output are for tools. |
| **P-7** | **Open core** — nothing in the language, compiler or runtime depends on a hosted service. |

---

## 4. Scope

| Area | v0.1 | v0.3 (RFC 0002) | v0.4 (RFC 0003–0006) | v0.1-ready (reserved) | Future |
|---|---|---|---|---|---|
| Declarations | `type`, `goal`, `call`, `plan`, `check`, `examples`, `budget` | `effects` line; `when`/`otherwise` and `choose` conditional calls; `for` call loops; `given:` stubs in examples (D-173, D-178, D-180–181) | — | `pure`, `import`, `module` keywords | modules/packages |
| Types | `Number`, `Text`, `Boolean`, `Nothing`, `T?`, `List<T>`, records; named closed Text sets and Number/Text/record `where` domains (D-151, D-163–164) | prelude records `OutputFile`, `HttpResponse`, `HttpHeader` (D-183) | text builtins (`trim`, ASCII `lower`/`upper`, `replace`, `starts_with`/`ends_with`, Text `contains`, `join`), `split_csv`, `parse_number`, `round` places and modes, `to_fixed` (D-224–229); under `velme/0.4` `Date` with day/month arithmetic and explicit numeric patterns (D-236–245) | — | enums, tuples, generics, ADTs, binary `Float` (D-36); `Duration`, `DateTime` (D-242, Q-42) |
| Maps | — | — | body-only (D-213) | — | — |
| Control | straight-line call DAG; collection primitives and expression `if` inside IR (`compiler/21` R-IR-06) | conditional calls, `for` over calls, local recursive functions inside IR (`letfn`/`apply`, D-182) | list index `at` and `slice` (D-227) | — | `fallback`/`retry`/optional calls (Q-40) |
| Effects | none: every goal is pure | `clock`, `random`, `read`, `fetch`, `write`; project grants, user approval, limits with fixed ceilings, staged writes (D-173–177) | `today()` under `clock` (D-240); host-attached credentials for approved `fetch` grants (RFC 0006) | — | other HTTP methods, stdout, processes, a live clock (Q-37); WASI |
| Synthesis | `anthropic` + local `ollama` providers, `external` backend for human/tool-written IR, structured IR output, retry with diagnostics, replay provider | prompt Effects section; notation grammar 2 with `def`; effect results stubbed or generated, never performed (D-178) | notation grammar 5: dict forms (D-217); text methods, subscripts, f-strings, `+` on Text (D-230–231); `timedelta`, `relativedelta`, `(b - a).days`, `strptime`/`strftime` (D-241) | provider routing fields in manifest | multiple agents, fine-tuning |
| Execution | reference interpreter, parallel DAG scheduler, budgets, trace | run-wide call and fuel metering with monotone verdicts; scratch stack; effect recording and replay (D-179, D-181–182) | — | — | distributed execution |
| Backend | core-WASM for leaf goals via Wasmtime (last MVP phase) | every new node on WASM: local functions, emitted JSON, effect host imports (D-184) | — | — | Component Model + WIT |
| Artifacts | local content-addressed store + `velme.lock` | manifest `effects` | — | remote store fields | Redis/object storage/PostgreSQL, Coach, hot swap |
| Tooling | CLI: `check build run test explain trace artifact` | `velme allow`; `--allow-effects`, `--seed`, `--record`, `--replay`/`--live` | — | — | playground, LSP, Tree-sitter grammar, VS Code |

`velme/0.5` adds `send` (D-281). Only `velme/0.6` adds API field names and keys, single quotes,
maps in signatures and JSON, `Instant`, JSON pieces, optional-field modes, Text index and slice and
list concatenation (R-SYN-29–32, R-TYP-39–45, R-BLT-40–48, R-IR-40–44, R-SYNTH-90–94).
Regular expressions and locale formatting remain deferred (`language/14` R-BLT-03). Full MVP list and exclusions: `delivery/50`.

## 5. Components

| Component | Crate | Owner spec | Status |
|---|---|---|---|
| Syntax (lexer, parser, AST, spans) | `velme-syntax` | `language/10` | v0.1 |
| Diagnostics (codes, rendering) | `velme-diagnostics` | `compiler/20`, `reference/90` | v0.1 |
| Semantic analysis (names, types, call graph) | `velme-sema` | `language/11..13`, `compiler/20` | v0.1 |
| Velme IR + schema + validator | `velme-ir` | `compiler/21` | v0.1 |
| Check DSL lowering + evaluation | `velme-check` | `language/13` | v0.1 |
| Built-ins | `velme-builtins` | `language/14` | v0.1 |
| Reference interpreter | `velme-interp` | `runtime/30` | v0.1 |
| Spellbook (synthesis, providers, verification) | `velme-synth` | `compiler/22` | v0.1 |
| VibeVM (scheduler, budgets, trace, artifact store) | `velme-runtime` | `runtime/30`, `runtime/32` | v0.1 |
| WASM backend + Wasmtime sandbox | `velme-wasm` | `runtime/31` | v0.1 (last MVP phase) |
| CLI | `velme-cli` (binary `velme`) | `tooling/40` | v0.1 |
| Test support (fixtures, golden runner) | `velme-test-support` | `delivery/51` | v0.1 |
| Coach, Playground, Velme Cloud | — | `runtime/32` §Future, `delivery/50` | Future |

## 6. Architecture decisions (summary)

| Decision | Choice | Ref |
|---|---|---|
| LLM output boundary | typed Velme IR 0.4 or, only under `velme/0.6`, 0.5 (JSON, or reply notation lowered to IR); compiler-owned domains and `effects`, body annotations use bases | INV-1, `compiler/21`, D-152, D-158, D-163, D-173 |
| Language version | `velme/0.3` (default) through `velme/0.5` retain IR `0.4` and builtins `0.4` (`0.5` with transitive `send`). Only `velme/0.6` selects IR `0.5` and builtins `0.6` | D-237, D-281, D-400, `delivery/52` |
| Input domains | full HIR predicates, recursive runtime membership and deterministic domain generation/probe | D-151, D-162–164, `language/11`, `compiler/22`, `runtime/30` |
| Implementation language | Rust (stable toolchain pinned) | `compiler/20` |
| Parser | Chumsky + hand-written indentation-aware lexer; Tree-sitter later, sharing the golden corpus | D-25 |
| Semantics owner | reference interpreter; WASM must match (differential tests) | P-4, `delivery/51` |
| `Number` | exact decimal (28 fractional digits), not configurable | D-36 |
| Randomness | SplitMix64-based `random(seed, index)`; the seed is an input or, under the `random` effect, `fresh_seed()` derived from the recorded run seed | D-22, D-173 |
| Composite goals | call DAG compiled from source, with `for` loops and `when`/`choose` arms over calls; LLM synthesizes only the final combination | D-5, D-180, D-181 |
| Effects | declared per goal (transitively), granted in `velme.toml`, approved by the user for `fetch`, `write` and outside `read`; files written only as returned `OutputFile`s after the whole run succeeds; build and test perform none | INV-4, D-173–179 |
| Run bounds | per-invocation budgets plus run-wide `max_goal_calls` (10 000), `max_run_fuel` and `max_run_output_bytes` (256 MiB) metered with monotone verdicts, one code `VL0611` for any of them; a 300 s watchdog; local recursion at most 256 frames; a 16 MiB scratch stack | INV-5, D-181, D-182 |
| Cache key for synthesis | child *signatures*, not child implementations | D-11 |
| Reproducibility | `velme.lock` + `.velme/artifacts/` content-addressed store | D-12 |
| Hashing | BLAKE3 over canonical JSON | D-21 |
| Tests without an LLM | `replay` + `scripted` providers; live LLM tests opt-in only | D-13 |
| MVP providers | Anthropic and Ollama (structured output, model configurable); `external` protocol for human/tool-written IR | D-14, D-41, D-42, D-45 |
| Runtime | Tokio scheduler; Wasmtime fuel + epoch + `ResourceLimiter` | `runtime/30..31` |
| Error codes | `VL` + 4 digits, grouped by phase | D-17 |
| License | MIT OR Apache-2.0 code, CC BY 4.0 spec/docs, trademark kept separate | D-38, `delivery/52` |

## 7. Source of truth

| Artifact | Owner |
|---|---|
| Language semantics | this spec tree (D1 published `language/spec/0.2/` at `0.2.0-alpha.1`; P4a creates `language/spec/0.3/` for `0.3.0-alpha.1`, and `0.2/` stays frozen as released; `language/spec/0.6/` holds the upcoming language 0.6 and `0.5/` and earlier are frozen, `delivery/52`) |
| Accepted implementation of a goal | the locked IR artifact (`runtime/32`) |
| Whether a result passes | runtime membership and check evaluation (`velme-check`, invoked by `velme-runtime`; INV-2, INV-9) |
| Diagnostic codes | `reference/90` |

---

## 8. File tree

```
docs/spec/
  SPEC.md                         this file
  language/
    10-syntax-grammar.md          lexing, indentation, EBNF, literals, header, keywords
    11-types.md                   type system, records, nullability, Number, equality, JSON mapping
    12-goals-calls.md             goal/plan/call/examples/budget, call rules, DAG and waves
    13-check-dsl.md               assertion language: grammar, scope, narrowing, lowering
    14-builtins.md                built-in catalog, random, builtins version
  compiler/
    20-compiler-architecture.md   crates, phases, diagnostics pipeline
    21-ir.md                      IR nodes, JSON schema, validation rules, IR versioning
    22-spellbook-synthesis.md     provider trait, prompt contract, retry, verification, test inputs
    23-drafting.md                asking for a draft, reading it, its items, assembling the confirmed ones
  runtime/
    30-execution-vibevm.md        interpreter, DAG scheduler, failures, determinism, trace, budgets
    31-wasm-sandbox.md            WASM backend, Wasmtime limits, host functions, Component Model path
    32-artifacts-cache.md         fingerprints, manifest, lockfile, cache layout, Coach (Future)
    33-embedding.md               locked pure goals from Node, the browser and native hosts (RFC 0009)
  tooling/
    40-cli.md                     commands, I/O formats, explain, trace, exit codes
    41-security-privacy.md        capabilities, threat model, secrets, learner privacy
  delivery/
    50-roadmap.md                 phases, MVP scope, exclusions, success criteria
    51-testing-quality.md         test layers, golden/fuzz/differential, benches, gates
    52-repo-release-governance.md repo layout, CI, releases, distribution, license, RFCs
  reference/
    90-errors-glossary.md         VL codes, failure kinds, reserved words, glossary
    91-accepted.md                what "accepted" guarantees, what it doesn't, how to check it (informative)
    92-decisions-questions.md     design review: decisions D-n, open questions Q-n
```
