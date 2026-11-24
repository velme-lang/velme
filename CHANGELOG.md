# Changelog

All notable changes to Velme are recorded here, in the [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) format.
Versions follow semver (`delivery/52` §5). Version bumps that change a fingerprint input note "invalidates locks: yes/no"
(R-REL-07).

## [Unreleased]

### Added

- Notation grammar `2` reads `def` for local recursion: annotated functions lead the body and lower to one `letfn` (`notation-15` for a missing annotation, `notation-6` for a name taken by a call form); the prompt's notation reference changes, so every `notation` build's `synthesis_key` changes (R-SYNTH-69 to R-SYNTH-71, D-182, D-195).
- Builtins `decode_json` (the IR `decode` node, also written `decode_json(e, T)` in the notation), `encode_json` (canonical JSON, sorted keys), `split`, `to_number` and `header`, and the prelude records `OutputFile`, `HttpResponse` and `HttpHeader` (`VL0203` for a user type of those names). The WASM backend declines goals that use them until it emits them; the interpreter runs them.

## [0.3.0-alpha.1] - 2026-11-16

Coordinated language break to `velme/0.3`, IR `0.3`, builtins `0.3`, notation grammar `2` (R-REL-14, D-185). Invalidates locks: yes.

This release introduces effects, call loops, gates, and recursion ([RFC 0002](rfc/0002-effects-loops-recursion.md)).

### Added

- `effects`, `for`, `when`, `choose`, and `otherwise` leave the reserved list and become keywords (`VL0101` when used as names; D-185).
- IR `0.3` schema (`ir-0.3.json`), builtins `0.3`, notation grammar `2`.
- Language specification mirror `language/spec/0.3/` published byte-identical to `docs/spec/language/` (AC-REL-06). `language/spec/0.2/` remains frozen as released.

### Changed

- Supported language version is `velme/0.3` only; headerless files default to `0.3`.
- A `language: velme/0.1` or `language: velme/0.2` header, or `project.language` setting of `"velme/0.1"` or `"velme/0.2"`, is rejected with migration help (`VL0106` / `VL0902`).
  - Migration: in source files, change the header to `language: velme/0.3` (or omit the header); in `velme.toml`, change `project.language = "velme/0.3"` (or omit the setting); rebuild the lockfile with `velme build <file>` or `velme run --build <file>`.
- Existing `0.2` locks are stale and invalidated under 0.3.
- In-repo fixtures and examples re-blessed under 0.3 without provider calls.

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
