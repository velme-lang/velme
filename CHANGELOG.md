# Changelog

All notable changes to Velme are recorded here, in the [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) format.
Versions follow semver (`delivery/52` §5). Version bumps that change a fingerprint input note "invalidates locks: yes/no"
(R-REL-07).

## [Unreleased]

## [0.5.1-alpha.1] - 2026-12-28

Describe a rule in your own words, confirm what comes back item by item, and share the result as a form anyone can run.
Models also get a goal right more often, because more ordinary Python is accepted in a body. The language stays
`velme/0.5`, IR `0.4` and builtins `0.5`; notation grammar `7`, synthesis recipe `recipe-11`. Invalidates locks: no.

### Added

- Describe, draft, confirm in the playground: write what a program should do, optionally with a sample file, and paste a
  model's draft. Only the goals, checks and examples you confirm enter the program (D-322, R-WEB-19).
- After a build, the playground asks about up to three inputs that no example covers, so you can confirm or correct the
  answer (D-385, D-387).
- Run as app: a goal's signature becomes a form, a shared link carries the locked program and runs for whoever opens it,
  and an app link shows only the form (R-WEB-22). The Run panel takes your own JSON input (D-331, D-332).
- `velme bindings` writes typed JavaScript and TypeScript bindings for the pure goals of a locked program, with optional
  values and domains ([RFC 0009](rfc/0009-embedding.md)). The runtime package they import isn't on npm yet.
- A build that only gains examples or checks rechecks the locked implementation instead of asking a model (D-386).
- `--json` results carry `trust`: what was checked, by which compiler and model, and under which limits (R-CLI-40).
- An agent skill, `skills/velme/SKILL.md` (Agent Skills format), that teaches a coding agent to write, check, build and
  test goals, and not to reach a pass by weakening examples or checks.
- `velme test` and `velme build` say when a check wasn't tested by any case, for example an `if` whose condition was never
  true, and when a goal has no check and no example. `--json` lists them in `results[].weak_checks` (D-373, R-CLI-41).
- `velme test --shortcuts` tries a few simple answers against each goal's checks and examples, such as a table of the
  examples with one answer for everything else, and shows an input where a passing one differs from the accepted
  implementation. `--json` lists them in `results[].shortcuts` (D-374, R-CLI-42).
- Under `--json`, a `VL0902` about one value of a run's input carries its path as `input`, such as
  `["order", "items", 2, "qty"]` (R-CLI-07).

### Changed

- A goal's body can use more ordinary Python: a name bound again, branches that assign, `//` and `%`, two-argument `min`
  and `max`, joined lists ([RFC 0010](rfc/0010-list-join-text-slice.md) part 1), and an optional after `if x is None`
  (D-384, D-388, R-SYNTH-89).
- A goal's retries stop early only when two attempts in a row break the same rule at the same place (R-SYNTH-37).
- The playground's settings, layout, tabs and selection run on locked Velme programs, with links to their source (D-333).

### Fixed

- `VL0207` on a call such as `maximum(xs)` no longer suggests an `is not empty` check that fails the same way.
- The usage text lists `velme allow` and every flag that `velme check`, `run` and `trace` take for locks and effects.

### Security

- Dependency update: wasmtime 51.0.2 (RUSTSEC-2026-0691 to -0693).

## [0.5.0-alpha.1] - 2026-12-17

The `velme/0.5` header adds outbound actions with `send` ([RFC 0007](rfc/0007-outbound-action.md)); builtins `0.5`
apply only to `velme/0.5` files. IR stays `0.4`, notation grammar `5`, the synthesis recipe is unchanged.
Invalidates locks: no.

This release also brings authenticated fetch ([RFC 0006](rfc/0006-secrets-authenticated-fetch.md)), locked mutation
testing, the browser playground ([RFC 0008](rfc/0008-browser-host-playground.md)), the velme.dev site and installers.

### Added

- `send` under `velme/0.5`: `post_json`, `notify`, `put_json`, `patch_json`, `delete` and `request` (returning
  `HttpResponse`) to labels granted in `[effects.send]` (HTTPS origin, typed path template, method set, optional
  credential binding). `velme allow` approves them; live runs ask for consent, dispatch through a screened
  preview and print an outbound report; send goals compile to WASM. Runs with a send root record `velme-run/3`
  and replay offline; `/1` and `/2` records stay readable.
- `velme test --mutants`: locked mutation testing of each goal's own body against its locked suite, with branch
  coverage of the original body in human and `--json` output (D-257–D-259).
- The browser playground: builds with your own provider key or by pasting a reply, verified gallery examples,
  dry-run Preview with granted fetch fixtures, and live preview demos, from one content-addressed static release.
- Added a searchable static site with installation instructions and a five-minute quickstart (R-REL-17).
- Install verified release binaries with `install.sh` or `install.ps1` (R-REL-16). Invalidates locks: no.
- The playground source moved from `site/` to `playground/`.
- Projects can declare named fetch credential bindings in `[effects.fetch_auth]` (RFC 0006).
  `velme allow` shows them and records them in the approval hash. Fetch runs in those projects require saved approval.
  `--allow-effects` returns `VL0802` when a binding is configured.
- Live fetch attaches approved credentials and refuses reflected values. Runs with fetch credential bindings write
  `velme-run/2` records with binding metadata only. Both record formats remain readable, and live replay checks
  the binding map before resolving credentials. Invalidates locks: no.
- Fetch rejects oversized response headers with `VL0608` before following a redirect or retrying, including for
  intermediate responses (R-SEC-18). Invalidates locks: no.
- Build verification and `velme test` now count root-check fuel toward `max_run_fuel`, matching `velme run`.
  Verification that crosses the cap stops with `VL0611` (D-260).
- Unlocked builds can recover from `VL0611` with another candidate. After a child rebuild, a capped ancestor pin
  is removed if no replacement verifies (D-261).

## [0.4.0-alpha.1] - 2026-12-11

Language, IR and builtins move to `0.4`, notation grammar to `5`, with a new synthesis recipe (R-REL-15, D-217). Invalidates locks: yes.

This release brings maps and grouping ([RFC 0003](rfc/0003-maps-and-group.md)), text and CSV ([RFC 0004](rfc/0004-text-and-csv.md)) and dates ([RFC 0005](rfc/0005-dates.md)), and checks that a goal's examples agree with its checks before any provider request.

### Added

- `velme/0.4` header beside `velme/0.3`: a headerless file and `velme/0.3` stay 0.3 and keep their contract keys; `velme/0.4` adds `Date` and reserves `Map` and `Date` as names (D-237). `language/spec/0.4/` mirror published; `0.3/` stays frozen at `v0.3.1-alpha.1`.
- Maps and grouping: body-only `Map`/`Entry` types; `group_by`, `to_map` and map literals keep first-appearance key order; `get`, `keys`, `values`, `entries`, `length` and `contains` on maps, with insertion-ordered values and canonical key equality (2.5 equals 2.50). Map equality is rejected at build time except against a literal nothing. Both backends, same values, fuel, memory and diagnostics (D-213–D-222).
- Text and CSV: `trim`, ASCII `lower`/`upper`, `replace`, `starts_with`/`ends_with`, Text `contains`, `join`, `split_csv` (quoted fields, CRLF), lenient `parse_number`, list `at`/`slice`, `round` with places and decimal modes, `to_fixed`, `to_text(Text)` and `+` on Text (D-224–D-235).
- Dates: the `Date` type (0001-01-01 to 9999-12-31, `YYYY-MM-DD` in JSON and in source literals where a Date is expected), `.year`/`.month`/`.day`, ordering; `date`, `parse_date`/`format_date` with explicit numeric patterns, `add_days`/`add_months`/`add_years` clamping to month end, `days_between`/`months_between`/`years_between`, `weekday` (Monday 0), `end_of_month`, and Date overloads of `minimum`, `maximum`, `sort_by` and `to_text`; `today()` is a `clock` operation on the run's single UTC reading, recorded and replayed, and `given:` stubs answer it (D-236–D-249). Instant, Duration and DateTime are deferred (D-242).
- Reply notation grammars 3–5: dict literals and comprehensions, `group_by(xs, lambda x: k)`, `m.get`/`.keys()`/`.values()`/`.items()`; text methods, `sep.join`, subscripts and slices, f-strings and `+` on Text; `date(...)`, `timedelta`/`relativedelta` arithmetic, `(b - a).days`, `date.today()`, `strptime`/`strftime` and `.isoformat()`. Each grammar adds targeted retry hints (Python forms with no Velme equivalent name the Velme spelling); a `\r` in a Text literal gets a `\u000D` hint on retry (D-253).
- Example/check consistency: `velme check` evaluates each leaf goal's checks with `result` set to each example's expected value, and rejects examples with equal inputs and different expected values, as `VL0506` (exit 1); a check that runs out of fuel there is `VL0601` (exit 3). `velme build` runs the same validation for composite goals, resolving call bindings from locked callees, before the first provider request (R-CHK-17, D-250).
- Rebuild notice: replacing a lock entry whose signature is unchanged lists up to five verification inputs whose answers changed, replaying the old and new artifacts offline under one 500 ms / 1,000,000-fuel allowance per build, on stderr or in `notices[]` (R-CLI-35, D-252).
- Probe programs using maps, Text/CSV and Dates (`bom_rollup_map`, `customer_totals`, `expenses_text`, `gradebook_text`, `renewals_text`, `renewals_date`, `invoice_due`) with committed locks, run by the test suite without provider calls.

### Changed

- IR `0.4` schema (`ir-0.4.json` replaces `ir-0.3.json`), builtins `0.4`, notation grammar `5`, new synthesis recipe. Existing `0.3` locks are stale: the stale-lock diagnostic names the IR and builtins change. Rebuild with `velme build <file>` or `velme run --build <file>`; sources need no change.
- In-repo fixtures and examples re-blessed under 0.4 without provider calls.
- `split` and `split_csv` stop counting at `max_list_size` + 1, and `VL0606` says "more than N items" (D-233).
- Synthesis prompt: map, Text and Date lines; Date guidance sits after the prompt cache breakpoint, so a goal that uses no Date pays nothing for it.

### Security

- Dependency update: serde_json 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650).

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
