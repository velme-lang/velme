# Changelog

All notable changes to Velme are recorded here, in the [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) format.
Versions follow semver (`delivery/52` §5). Version bumps that change a fingerprint input note "invalidates locks: yes/no"
(R-REL-07).

## [Unreleased]

- Improve notation guidance for grouping and map forms.

- IR 0.4 and builtins 0.4 add body-only `Map`/`Entry` types, `group_by`, `to_map`, `map_lit`, and map readers with per-overload availability. This compatibility-unit bump invalidates locks: yes; rebuild existing locks. Source remains `velme/0.3`. Node evaluation follows in P6m2.

## [0.3.1-alpha.1] - 2026-12-06

Patch release: synthesis prompt quality (D-208–D-212). Language, IR, builtins and notation grammar unchanged; invalidates locks: no.

- Retry hints: notation-9 `next` without `if`, notation-1 literal `\n` bodies (D-211, appended to the generic hint when the rejected character does not start `\n`), `NAME :` in a call by callee (record, function or built-in hint; D-210); a body with no real line break that notation rejects for any reason and holds literal `\n` in a `#` comment is rejected as notation-1 at that `\` with the literal-`\n` hint (accepted bodies stay accepted); synthesis recipe `recipe-6`; invalidates locks: no.

- anthropic default request timeout 360 s (was 180 s; D-212); transport-only; invalidates locks: no.

- Notation prompt names `list[T]` and `Type(field=value)` record spelling; retry hints for notation-6/-9/-13; anthropic default `max_output_tokens` 16000 (D-210); invalidates locks: no.

- synthesis recipe: provider envelope, retry turns and hints now key `input_version`; re-keys `synthesis_key` once (store misses once); invalidates locks: no. Validator, checker and interpreter diagnostic wording remains outside the recipe key (D-209).

## [0.3.0-alpha.1] - 2026-12-05

Coordinated language break to `velme/0.3`, IR `0.3`, builtins `0.3`, notation grammar `2` (R-REL-14, D-185). Invalidates locks: yes.

This release introduces effects, call loops, conditional calls, local recursion, and JSON and text builtins ([RFC 0002](rfc/0002-effects-loops-recursion.md)): a goal can read and write files within granted folders, fetch from granted hosts, read the clock and draw random numbers, with each grant approved once per project and every run recordable and replayable.

### Added

- `effects`, `for`, `when`, `choose`, and `otherwise` leave the reserved list and become keywords (`VL0101` when used as names; D-185).
- IR `0.3` schema (`ir-0.3.json`), builtins `0.3`, notation grammar `2`.
- Language specification mirror `language/spec/0.3/` published byte-identical to `docs/spec/language/` (AC-REL-06). `language/spec/0.2/` remains frozen as released.
- Conditional calls: `when` / `otherwise` / `choose` blocks in a goal body, a name bound in a block without `otherwise` typed `T?`, arms that bind different names `VL0311`, lowered to an IR gate node; traces list gates with the arm taken and the calls not taken; synthesis renders gate blocks (D-192, D-193).
- Call loops: `for x in list: Goal(...)` runs one call per item concurrently and reports the lowest failing index (D-9, D-194); traces and the CLI show each call's `index`.
- Run-wide limits: `max_goal_calls` (10 000, root included), per-goal `calls=` budgets for subtrees with `for`, `max_run_fuel` and `max_run_output_bytes` (256 MiB), reported as one `VL0611` that outranks every other failure (a subtree with no `for` is still checked statically, `VL0605`); a stopped run's trace keeps the root event and `stopped_by`, and `-v` prints `run limit: <key>` (D-187, D-191).
- Local recursion: notation grammar `2` reads leading `def` functions with annotated parameters and result, lowered to one IR `letfn` group with `apply` calls; at most 256 frames per invocation and a 16 MiB scratch stack, both `VL0610` (D-182, D-195, D-196). Every `notation` build's `synthesis_key` changes (R-SYNTH-69 to R-SYNTH-71); new notation errors `notation-15` (missing annotation) and `notation-6` (a `def` named like a form or reusing a name).
- Builtins `decode_json` (the IR `decode` node, also written `decode_json(e, T)` in the notation), `encode_json` (canonical JSON, sorted keys), `split`, `to_number` (strict number grammar) and `header`, and the prelude records `OutputFile`, `HttpResponse` and `HttpHeader` (`VL0203` for a user type of those names). Both backends run them.
- Effects: an `effects` line first in a goal body declares `read`, `write`, `fetch`, `clock` or `random` (`VL0310` unknown or repeated, `VL0309` when a caller doesn't declare its callee's effects); the operations `read_text`, `list_files`, `write`, `fetch`, `fetch_text`, `now_ms` and `fresh_seed` on the interpreter and as WASM imports. Effects are part of the signature, `contract_key` and manifest (D-199).
- Grants and approval: `[effects]` grants, `[effects.limits]`, `[effects.options]` and `[effects.record]` in `velme.toml`; a grant is approved once per project root (`velme allow`, a terminal prompt, `--yes`), or for one run with `--allow-effects`; `VL0802` before any goal runs when a grant is missing or `--offline` meets `fetch` (D-200).
- File effects are sandboxed to their grants on every platform: no-follow walks from each grant root, protected names (`velme.toml`, `velme.lock`, `.velme`) refused under Unicode case folding, Windows device names and reserved characters refused on every OS (`VL0803`); writes are staged, de-duplicated (`VL0612`) and committed in two phases only when the run succeeds; `Saved` lines and `results[].saved` list what was written.
- `fetch`: HTTPS only (plain HTTP to a granted loopback port), host grants with `*.host` for subdomains, cloud metadata addresses refused before and after DNS, redirects, proxies from the environment, retries with deterministic backoff, size and time limits (`VL0608` for a failed or timed-out fetch, `VL0609` when the run's `fetch_max_wait` runs out). Only `Host` and `User-Agent: velme/<version>` are sent. The client sits behind the default `fetch` feature of `velme-cli` (AC-REL-03).
- `--seed` for `random`; one `now_ms` per run, read after `--build`.
- Examples with effects: `given:` stubs answer an example's effect operations (`VL0505` for a call with no stub); generated test cases draw effect results deterministically. Build, test and re-verification never perform a real effect (D-178).
- Run records and replay: `velme run|trace --record RUN.json` writes a `velme-run/1` record of the run's effect events (`[effects.record]` keeps results in full, as digests, or not at all); `--replay RUN.json` re-executes it with the recorded results, performs no effect I/O and commits no write; a divergence is `VL0607`, a different IR or builtins version `VL0904` (D-205).
- Six use-case programs in `examples/probe/` (expenses, invoices, price alert, bill-of-materials rollup, grade book, renewals) using effects, loops and recursion, run for real by the test suite.

### Changed

- Supported language version is `velme/0.3` only; headerless files default to `0.3`.
- A `language: velme/0.1` or `language: velme/0.2` header, or `project.language` setting of `"velme/0.1"` or `"velme/0.2"`, is rejected with migration help (`VL0106` / `VL0902`).
  - Migration: in source files, change the header to `language: velme/0.3` (or omit the header); in `velme.toml`, change `project.language = "velme/0.3"` (or omit the setting); rebuild the lockfile with `velme build <file>` or `velme run --build <file>`.
- Existing `0.2` locks are stale and invalidated under 0.3.
- In-repo fixtures and examples re-blessed under 0.3 without provider calls.
- A run stopped by the 300 s watchdog performs no further effect or call and reports `VL0603`; waits on a fetch don't count toward it (D-207, amends D-51 and D-181).
- Write limits count distinct staged files (D-206).
- Trace events for effects appear only when a run keeps a trace or a record (R-RUN-38).

### Security

- Dependency updates: wasmtime 49.0.6 (RUSTSEC-2026-0566 to -0571), then wasmtime 51.0.1 and wasmparser 0.263 (RUSTSEC-2026-0633 to -0648); pin-project-lite moved off a yanked release.

## [0.2.0-alpha.1] - 2026-11-03

Coordinated language break to `velme/0.2`, IR `0.2`, request `0.2` and builtins `0.2` (R-REL-14, D-160, D-168). Invalidates locks: yes.

This release brings input domains ([RFC 0001](rfc/0001-input-domains.md)) and the `pow` built-in.

### Added

- Input domains: `type Name = Base where <condition>` and record domains `type Name where <cond>:` with deep predicate checking, test value generator, scarcity probing, and diagnostics `VL0209`, `VL0210`, and `VL0504`.
- IR `0.2` schema and prompt request `0.2` capturing input domain constraints and declarations.
- Builtins `0.2`: value built-in `pow(x, n)` computing $x^n$ exactly with single half-to-even rounding (R-TYP-04), variable fuel based on bit length of $|n|$, integer-valued $|n| \le 1000$, and overflow or zero-base negative-exponent `VL0602` error (D-168).
- Example `examples/professional/loan_payment.velme` demonstrating loan installment calculation with input domains, check, and `pow`.

### Changed

- Synthesis defaults to reply format `notation` across every provider, `external` included (D-169).
- Supported language version is `velme/0.2` only; headerless files default to `0.2`.
- A `language: velme/0.1` header or `project.language = "velme/0.1"` config setting is rejected with migration help (`VL0106` / `VL0902`).
  - Migration: in source files, change the first line to `language: velme/0.2` (or omit the header); in `velme.toml`, change `project.language = "velme/0.2"` (or omit the setting); rebuild the lockfile with `velme build <file>` or `velme run --build <file>`.
- Existing `0.1` locks are stale and invalidated under 0.2.
- The `external` backend protocol moved from `/v1/describe` and `/v1/synthesize` to `/v2/describe` and `/v2/synthesize`, with request `0.2` carrying `domains` and `declarations` (R-SYNTH-61). A third-party backend that serves only `/v1` stops working; until it serves `/v2` the failure shows as a transport or 4xx `VL0406`.

### Removed

- Support for `velme/0.1` headers, IR `0.1` schemas, and builtins `0.1`.
- `reply_format = "compact"` (D-170): use `notation`, the default; `compact` is now an unknown value (`VL0902`), with help naming `notation` and `ir-json`. `prompt_version` changes once, so synthesis keys change.

### Security

- Dependency updates for RUSTSEC-2026-0378, -0379, -0381..0383, -0386 and -0422..0424: wasmtime 49.0.5, tokio 1.54.1, rustls-webpki 0.103.16, webpki-roots and webpki-root-certs 1.0.11.

## [0.1.0-alpha.1] - 2026-10-02

The first release, with language `velme/0.1`, IR `0.1` and builtins `0.1` (D-146). Invalidates locks: no (the keys
hold only the compiler's MAJOR.MINOR; committed artifacts are re-blessed with the new `compiler_version`).

### Added

- The workspace and `cargo xtask verify`, the one local gate, with the crate layering check and the coverage audit
  (M0).
- `velme check`: parsing with error recovery, name and type checking, the call graph and its cycles, with friendly
  diagnostics (`VLnnnn` codes) in text and in a `--json` envelope (M1, M2).
- The Velme IR, its JSON Schema and canonical JSON; the IR validator; decimal `Number`, the builtins and `random`; the
  reference interpreter with checks and examples; content-addressed artifacts and `velme.lock` (M3).
- The VibeVM runtime: goals that don't depend on each other run in parallel with results in source order, fuel, call,
  depth and size budgets, `velme trace` and `velme explain` (M4).
- `velme build`: synthesis through the `anthropic`, `ollama` and `external` providers, with retries fed by
  diagnostics, verification against each goal's examples and generated inputs, and the `replay` provider for
  offline builds; an unchanged goal is never synthesized again (M5).
- `--locked` and `--offline`, `velme artifact`, `velme gc`, `velme cache clean`, `velme.toml` and the user config,
  `--input`/`--arg`, stable exit codes and the local synth log (M6).
- The WASM backend in a Wasmtime sandbox with no files, network or clock, chosen with `--backend interp|wasm|auto`
  and checked against the interpreter by a differential test and fuzzing (M7).
- `-v` phase timings; notes about a bug in Velme's WASM backend in the `--json` envelope's `notices[]` (M8).
- Every example commits its `velme.lock` and `.velme/artifacts`, so `velme run` and `velme test --locked` work on the
  examples with no API key; the README has a quick start (M8).
