# 40 — Command-Line Interface

**Status:** v0.3 · **Area:** CLI
**Read when:** adding or changing a `velme` command, flag, config key, environment variable, exit code or output format.
**Depends on:** [SPEC](../SPEC.md), [11-types](../language/11-types.md) (JSON mapping), [30-execution-vibevm](../runtime/30-execution-vibevm.md), [32-artifacts-cache](../runtime/32-artifacts-cache.md), [90-errors-glossary](../reference/90-errors-glossary.md)

## 1. Purpose & boundaries

Defines the `velme` binary: its commands, flags, configuration, input/output formats and how results and failures are
shown. The CLI is a thin shell over library APIs (INV-9): it parses arguments, loads config, calls `velme-sema`,
`velme-synth` and `velme-runtime`, and renders. It owns no language semantics.

**R-CLI-01** `velme-cli` contains no parsing, typing, synthesis or execution logic; every command is a call into a core
crate that the IDE, playground or a build server could make identically.
**R-CLI-02** Every command works offline when it needs no synthesis (`check`, `explain`, `artifact`, and `run`/`test`
against a current lock) under INV-7. A `run` or `trace` whose goal's call subtree declares live `fetch` (0.3) or
live `send` (0.5) needs the network for those effects. `build` and `test` perform no effect (D-178, D-277).

## 2. Commands

| Command | Does | Synthesizes? | Writes |
|---|---|---|---|
| `velme check FILE` | parse, name/type check, call-graph check, example consistency checks (R-CHK-17), validate locked IR if present | never | nothing |
| `velme build FILE` | `check`, then check composite examples as in R-CHK-17 and synthesize + verify every goal whose lock entry is missing or stale, after trying the locked implementation when only examples or checks were added (`runtime/32` R-ART-31) | yes, stale goals only | `.velme/artifacts/`, `velme.lock` |
| `velme run FILE --goal G [input]` | execute `G` with the locked artifacts; a stale/missing goal is `VL0702`/`VL0701` with a hint to run `velme build` (R-ART-16) | only with `--build` | artifacts/lock if it built; from 0.3, the files a successful run saves (R-CLI-27) and a `--record` file (R-CLI-32) |
| `velme test FILE [--goal G] [--mutants\|--shortcuts]` | run every `examples:` item, then the generated-input check suite (`compiler/22`), for leaf and composite goals alike, through the verifier `build` uses (R-CLI-04, D-107); with `--mutants`, analyze the current locked bodies (R-CLI-36); with `--shortcuts`, try a few simple answers against the checks and examples (R-CLI-42) | only with `--build` | artifacts/lock if it built |
| `velme explain FILE --goal G` | render the call DAG as plain-language steps (§3.4) | never | nothing |
| `velme trace FILE --goal G [input]` | `run` with the full execution trace printed (`runtime/30`) | as `run` | as `run` |
| `velme artifact FILE --goal G` | show the locked artifact: hash, manifest lines, then the IR as pretty JSON (R-CLI-22, D-107) | never | nothing |
| `velme gc` | delete artifact files under `.velme/artifacts/` (and leftover temp files) not referenced by the project's `velme.lock` (R-ART-12, R-CLI-23) | never | `.velme/artifacts/` |
| `velme cache clean` | delete the user-level WASM module cache directory if it exists (`runtime/31` R-SBX-13, D-48; R-CLI-24) | never | the user cache directory |
| `velme allow [FILE] [--yes] [--unattended LABEL:METHOD]...` | show the effect grant, limits, options and bindings of FILE's project, else the current directory's, and record the approved grant and selected unattended pairs (R-CLI-31, R-CLI-37) | never | the user-level `approvals.toml` |
| `velme allow [FILE] --revoke` | remove the project's saved approval and unattended pairs (R-CLI-31) | never | the user-level `approvals.toml` |

**R-CLI-03** There is no separate `velme lock` command: `build` (or `run`/`test`/`trace` with `--build`) is the only
writer of `velme.lock` (D-12). Without `--build`, those commands never synthesize — no surprise LLM cost (D-28).
**R-CLI-04** `--locked` forbids synthesis and any write to the lock; a missing or changed lock entry fails with `VL0702
LockStale` naming the goal, while an artifact file that is missing or damaged is `VL0701` or `VL0703` (`runtime/32`
R-ART-10, D-106). `build --locked` re-verifies every lock hit as `build` does, with no provider call; a goal that
no longer passes its examples or checks fails with `VL0702` and the cause "no longer passes its examples". A whole-run
cap during verification reports `VL0611` (R-RUN-31, D-260). In either case, nothing is dropped or written.
Lock entries for goals no longer in the source are ignored, not an error. On `test`, `--locked`
only forbids `--build` and any write; the verification runs as always (D-107). A generated input that fails by a runtime failure is reported as that failure, with its own code and exit code, and a failed check as `VL0501`; `VL0503` is a build's alone. CI is expected to run `velme test --locked` (D-46), not only `velme run --locked`: when
`build` accepts a goal's artifact from the store unchanged (no synthesis needed) and whenever `velme test --locked`
runs, Velme re-runs that goal's `examples:` and generated-input suite before trusting it (D-46, `runtime/32` R-ART-14);
`velme run` never does — it relies on hash verification, IR validation and the manifest cross-check (`runtime/32`
R-ART-10) only.
**R-CLI-14** `--build` together with `--locked` is a usage error, `VL0902` inside the normal `--json` envelope, exit `64`,
rather than silently ignoring `--build` (the flags table already notes the combination); nothing is built or run. Any other
bad flag or flag value is `VL0902` in the same way (D-108).
**R-CLI-38** Manual continuation (D-298, R-SYNTH-87). On `build --provider paste` and delegated `--build` commands, prompt in dependency
order. On terminal stdin, read until a line containing only `:end`. EOF before it leaves that reply pending.
With both submission flags read one reply to EOF, up to 128 KiB. Empty input or no explicit submission on
redirected stdin leaves the goal pending (exit 2). Show the prompt and token in human output and as
`summary.paste` fields `goal`, `prompt`, `continuation` in JSON. Recompute scope before accepting a reply.
Refuse stale tokens before validation. Keep verified lock entries across pending builds. Rejection retries the
same goal within the ordinary attempt limit. Bind the ordered screened cause identities and run-cap state
to the token so repetition and exhaustion count all attempts (R-SYNTH-11, R-SYNTH-31, R-SYNTH-37).
For each notation or validator rule failure, include its line and column when known.
Bind earlier terminally failed goal names and diagnostic codes too. Resume reports those failures and skips
their attempts while independent goals continue. No token contains a prompt, reply text or a digest of that text.
Check source and bounded, no-follow lock generation again after reading and immediately before lock replacement.
Refuse a stale submission with `VL0902` (exit 64) without replacing the lock. An unreadable lock or reply file gives
`VL0901` with its path. A reply over 128 KiB or token over 16 KiB gives `VL0902`. R-CLI-05 and locked mode
still construct no provider. Both submission flags together require an unlocked, online paste build.
Reject `run --build` or `trace --build` with both `--input -` and `--paste-reply -` as `VL0902` before reading either stream.
Pending JSON keeps top-level `failed` and per-goal `pending` with `VL0408`, including delegated builds and builds
with an earlier independent failure. Exit 2 remains subject to mixed-failure precedence (R-CLI-16).

The opaque token begins with `v1.`. Bind the version and canonical fields with a domain-separated BLAKE3
checksum. Reject unknown versions or malformed state with `VL0902` and help to restart. Check the history
against the current dependency order. Only earlier synthesis-eligible goals ending in `VL0403` or `VL0611`
can be retained. Recheck the complete prompt scope before reading a submission. Stateless checks detect
stale or accidentally altered state but cannot authenticate plausible history or caller-chosen locations.
Replay against identical state is allowed (D-298). Native builds serialize the final generation check and
rename by locking `.velme/.gitignore`. Create it if absent as in R-SYNTH-23 and preserve existing bytes.
Open without following links and require a regular file, otherwise report `VL0901` without publishing.
Advance the generation only after successful replacement. External editors
that ignore the advisory lock can still race the final check and replacement.

**R-CLI-05** `--offline` forbids network access and constructs no provider at all, including the local `ollama`
and `external` ones (D-41). When a build needs synthesis, a stale goal fails with `VL0404 ProviderUnavailable`
instead of attempting a request. From 0.3, a `run` or `trace` under `--offline` whose goal's call subtree declares
`fetch` is `VL0802` ("`fetch` can't be used with `--offline`"), and no goal runs (D-173). With `--offline` no contact of any kind happens: a goal that isn't fresh in the lock, and isn't settled by a recheck of its locked artifact (`runtime/32` R-ART-31), is
`VL0404` with the offline wording (`reference/90`), and the store is not consulted, since computing a store key can need
contact with the provider (`ollama` and `external` resolve their identity over the network, `compiler/22` R-SYNTH-25).
`replay` and `scripted` count as providers like the rest. With `--locked` and `--offline` together, `--locked` is checked
first, so a stale goal is `VL0702` (D-106).
**R-CLI-20** A source file's project root is the directory of the nearest `velme.toml` upward from the file, or the
file's own directory when there is none (D-82). `velme.lock` and `.velme/` (`runtime/32` §4) live in the project root.
The file's path is resolved first (`..`, links, and the case of each name as stored on disk), and the lock's `file`
field is that on-disk path from the root with `/` separators, so every spelling of one file names one lock entry. A name
on that path that isn't UTF-8 is `VL0901`: the lock records the path as text.
**R-CLI-06** `--goal` names must match a declared goal exactly; otherwise `VL0903 GoalNotFound` with the nearest
spelling suggestion.

### 2.1 Global flags

| Flag | Default | Meaning |
|---|---|---|
| `--json` | off | machine-readable output on stdout: envelope, diagnostics, result value, trace (schema in §3.2) |
| `--color auto\|always\|never` | `auto` | ANSI colour, decided for each stream by its own state: `auto` disables colour on a stream that is not a TTY, or when `NO_COLOR` is set (R-CLI-28) |
| `--provider NAME` | `velme.toml` → `anthropic` | synthesis provider: `anthropic`, `ollama`, `external`, `paste`, `replay`, `scripted` (test builds only) |
| `--paste-reply FILE` | absent | one manual reply, `-` for stdin, incompatible with `--input -` when reading stdin (R-CLI-38) |
| `--continuation TOKEN` | absent | scope issued with the prompt, required with `--paste-reply` |
| `--model ID` | `VELME_MODEL` / `velme.toml` | model id for `anthropic` / `ollama`; never a code constant (D-14); when `allowed_models` is set, a model outside it is `VL0405` (R-CLI-26, D-50) |
| `--external-url URL` | `VELME_EXTERNAL_URL` / user config | the base URL of the `external` backend's service (`compiler/22` §3.2, D-101); see R-CLI-13 |
| `--ollama-url URL` | `VELME_OLLAMA_URL` / user config | the base URL of the Ollama server; same source and URL rules as `--external-url` (R-CLI-13) |
| `--locked` | off | see R-CLI-04 |
| `--mutants` | off | `test` only: report mutations and branch coverage, with current locks on the interpreter (R-CLI-36) |
| `--shortcuts` | off | `test` only: report simple answers that the checks and examples accept, with current locks on the interpreter (R-CLI-42); not with `--mutants` |
| `--offline` | off | see R-CLI-05 |
| `--build` | off | let `run`/`test`/`trace` synthesize stale goals and update the lock first (D-28); together with `--locked` is a usage error (R-CLI-14); the provider flags (`--provider`, `--model`, `--external-url`, `--ollama-url`) are valid only on `build` or together with `--build` (R-CLI-21) |
| `--jobs N` | available CPUs | worker count for the DAG scheduler (`runtime/30` R-RUN-07); results are identical for every value, including 1 (INV-3) |
| `--backend interp\|wasm\|auto` | `interp` on every platform for v0.1: none passed D-134's flip test at M8e, since `velme test` under `auto` is still slower than the interpreter on small programs (D-122, D-134) | execution backend for leaf goal bodies in `run`/`test`/`trace` (`runtime/31` R-SBX-02, R-SBX-17); output is byte-identical (INV-3), apart from the always-printed note of a leaf `auto` ran on the interpreter because of a bug in Velme (D-123), which `--json` puts in `notices[]` (D-136); a flag only, with no `velme.toml` key; any other value is `VL0902` (R-CLI-21, D-117). A run on which a backstop fired (R-SBX-12) is a bug in Velme and is outside this rule; its note is given as R-SBX-12 says. On a run with neither kind of bug, `notices[]` is byte-identical across backends. |
| `--config PATH` | nearest `velme.toml` upward from `FILE` | alternative project config: it supplies settings only and does not move the project root (R-CLI-25) |
| `--allow-effects` | off | `run`/`trace`: approve the project's effect grant, limits and options for this run only, without recording it, when it has no fetch bindings; with `--replay`, only together with `--live` (R-CLI-31, 0.3) |
| `--seed N` | the operating system's RNG, masked to 53 bits | `run`/`trace`: the run seed from which `fresh_seed()` derives its results (`random`, D-173), a whole number from 0 to 2⁵³ − 1 (9 007 199 254 740 991), else `VL0902` (D-201); taken, like the clock, when execution starts, after any `--build`; recorded in the trace and in a `--record` file; not with `--replay`, whose record supplies the seed (0.3) |
| `--record RUN.json` | off | `run`/`trace`: write a `velme-run/1`, `velme-run/2` or `velme-run/3` record; not with `--replay`, which writes nothing (R-CLI-32, 0.3) |
| `--replay RUN.json` | off | `run`/`trace`: re-execute a recorded run with its recorded effect results (R-CLI-33, 0.3) |
| `--live` | off | only with `--replay`: perform the reads and fetches again and require the recorded digests (R-CLI-34, 0.3) |
| `--yes` | off | `allow` only: record the approval without asking; required when standard input is not a terminal (R-CLI-31, 0.3) |
| `-q` / `-v` | normal | `-q` drops progress lines only, never diagnostics, results or the R-SEC-12 notice; `-v` adds, after everything else on stderr, one `timing: <phase> <ms>` line for each phase the command ran, in the order `parse` (parsing the file), `check`, `build` (`velme build`, `--build`), `load` (reading the lock and loading locked artifacts), `run` (`run`, `trace`), `test`. `<ms>` is milliseconds to one decimal, with a `.` as the decimal point, summed when a phase repeats. Then, if the command made the WASM backend, it adds `module cache: <h> hit(s), <m> miss(es)`, using "hit" and "miss" when the count is 1. A hit is a compiled module read from the disk cache (R-SBX-13, R-SBX-14). A miss is a module compiled, including when there is no disk cache, it is turned off (R-SBX-20, D-120) or its file can't be used. A module reused in memory (D-133) is neither. Like timings, the counts may vary between runs and with `--jobs`, and are outside INV-3 and R-SBX-18. After a run stopped by a whole-run cap (`VL0611`), it adds `run limit: <key>`, the key reached first, the same string as the trace's `stopped_by` (the key, or `calls:<Goal>` for a goal's `calls=` budget), which like timings may vary between runs (`runtime/30` R-RUN-31, D-187). These lines go on stderr only, also under `--json`; never on stdout, in the envelope or in a trace (D-137). `-q` never drops a bug note (D-136). |

### 2.2 Recording and replay (0.3, D-179)

**R-CLI-32** `velme run|trace --record RUN.json` writes `velme-run/1`, `velme-run/2` or `velme-run/3` as specified by `runtime/30` R-RUN-37–38. Before the run, `VL0902` refuses a path resolving to `velme.toml`, `velme.lock`, the source file, under `.velme`, or reaching the user secret store, approval store, or its lock or update files (D-263, D-271). The user destinations are checked by resolved path and file identity, including aliases, before the run and again at record commit. At commit a symbolic link in the open directory is refused if the ambient parent no longer identifies that directory (R-SEC-20). The record is written after goal commit, atomically, with mode `0600` on Unix. D-290 limits serialized UTF-8 to 512 MiB including the trailing newline. Exceeding the limit while streaming to the temporary file is a write failure. A write failure or a record suppressed because preparation refused sensitive material or a clear field would persist a credential reports `VL0901` after results and keeps the run's nonzero exit, else exits 64. A publication failure or suppression preserves any existing record and already committed goal outputs. On success stderr says `Recorded RUN.json`, even under `-q`.
**R-CLI-33** `velme run|trace --replay RUN.json` re-executes using recorded results and limits, without effect I/O or writes. It reads no secret store and needs no current effect grant or approval. The entry goal defaults to the recorded goal; an explicit different `--goal` is `VL0904` naming the recorded goal. Validation, divergence and stopped, timeout and commit outcomes follow R-RUN-38. For each of the three record formats, an opened handle or actual read above the bound fails before decoding with `VL0904`, exit 64, and “This record exceeds the 512 MiB replay limit.” Under `--json`, a replayed send root presents D-288 `approval`, `local_publication`, optional `gate_closure` and `requests` as historical claims under `results[].historical_send`. Each request has the live delivery summary fields `state`, `authority`, optional `attempt_index` and `encounter_index` (D-291). The record file retains the full receipts with its original substitutions marker.
**R-CLI-34** `--replay RUN.json --live` repeats successful reads and fetches that keep only a result digest under `digest` or `none`, and compares their result digests. It reuses full results and recorded failures. A transitive `send` root or a record with send activity is refused with `VL0904` before approval or credential lookup. A `velme-run/3` record with an unused send grant is eligible for live replay of reads and GETs in a root with no transitive `send`. Compare the full recorded grant. If at least one GET repeats, resolve every effective fetch binding under R-RUN-41. Live replay resolves no send bindings. Record validation, config comparison and typed-input validation precede approval (R-RUN-38). A changed binding gives `VL0904` at config comparison. After approval, a provably impossible fetch event gives `VL0904` naming the invocation path and operation (D-272). This precedes offline refusal (`VL0802`), credential preflight (`VL0804`, `VL0901`, `VL0902`), and execution-stage divergence (`VL0607`, `VL0904`) or recorded stops (`VL0603`, `VL0611`). A key the recorded approval document lacks (a record from another release) compares at the replaying release's default, and a difference that remains names the recorded Velme version in the `VL0904` note.

## 3. Inputs, outputs and learner-facing output

### 3.1 Inputs (D-23)

`--input FILE.json` (or `--input -` for stdin) supplies one JSON object keyed by parameter name; `--arg name=<json>`
may repeat and overrides keys from `--input`. The JSON↔type mapping is the single mapping in `language/11`.

**R-CLI-07** Missing, extra, or mistyped arguments fail before execution with `VL0902 InvalidInput`, naming the
parameter, the expected Velme type and the JSON received. Input JSON above 16 MiB, or nested deeper than the IR
expression-depth limit (`compiler/21` R-IR-17, 128), is rejected with `VL0902` before decoding starts (T-9).
A `VL0902` about one value of the input carries its path in JSON as `input`, such as `["order", "items", 2, "qty"]`: the
parameter first, a name for each field and a zero-based number for each list item. A missing or unknown field ends the
path with its name. A value outside its domain has the path of that value. Every other diagnostic lacks the member, such
as one about the whole input document. The message and the human output don't change.

#### Generated bindings (R-CLI-39, D-345)

`velme bindings FILE --policy POLICY.json --out DIR` verifies the locked program offline. The policy is a strict
UTF-8 JSON object containing ordered `roots` and optional `events` tuples `[kind, goal, state, payload]`, with
`null` for no payload. Duplicate keys, roots or kinds and unknown fields are invalid. Event state must be a named
record. Each event must target a selected root with the matching signature (RFC 0009 §§2, 6).

The first unknown root gets the native goal-not-found diagnostic (RFC 0009 §2). When the policy cannot be
read or parsed, `results` is empty. The module exports `bindings` with `format` (`velme-bindings/1`), `body`
(the escaped canonical JSON string), `digest` and `slots` (ordered index/name pairs). Readers encode the body
as UTF-8 and prepend its byte length as four little-endian bytes before hashing (RFC 0009 §6).

Generated modules import the v1 registration protocol from `@velme/runtime/generated` (D-348).
D-346 uses the lowercase hexadecimal encoding of the source name's UTF-8 bytes for `<hex>`, independent of
declaration order and without case folding. Generated exports and methods use these spellings.

| Spelling | Meaning |
|---|---|
| `g_<hex>` | Method on `program.goals` |
| `i_<hex>` | Goal input type and checked constructor |
| `t_<hex>` | Nominal record, scalar domain or constrained-record domain type |
| `c_<hex>` | Checked constructor for the corresponding record or domain |
| `base_<hex>` | Domain accessor returning the scalar base or a frozen view of the constrained record's fields |
| `e_<hex>` | Event type and checked constructor for that kind |
| `encode_` or `decode_` followed by the `i_`, `t_` or `e_` name | Canonical input, record, domain or event codec |
| `encode_g_<hex>`, `decode_g_<hex>` | Canonical goal output codecs |
| `Program`, `Event`, `bindings` | Program type, event union and descriptor |

For `Number`, including a numeric domain's base, generated APIs use authentic runtime `Decimal` objects
on the host. Codecs preserve exact decimal text as an unquoted canonical token on the wire
(`runtime/33`, D-336, D-346, D-351).

Each output target (`DIR/bindings.mjs` and `DIR/bindings.d.mts`) must be missing or a regular file.
Any other target, including a live or dangling symbolic link, fails with `VL0902` (exit 64) before either
file is replaced. The command writes all temporary files before any rename. On success it atomically replaces
each file (at most 32 MiB each). Both carry the same digest (D-346). Failure leaves existing output unchanged.
Invalid policy and unsupported selected types use `VL0902` (exit 64), identifying the first
unsupported goal and type path when applicable (R-CLI-08, R-CLI-10, R-CLI-16). Under `--json`, R-CLI-15 applies
with one result per selected root in order. On failure, roots without their own diagnostic have status `skipped`.
Success adds `bindings` to `velme-cli/1` with exactly `format`
(`velme-bindings/1`), `digest` (64 lowercase hexadecimal digits) and `files`, the owned files written, in order (`bindings.mjs`, `bindings.d.mts`).

### 3.2 Output

Human mode prints the result as pretty JSON using the same mapping. `--json` prints one versioned envelope (D-49):

```json
{
  "format": "velme-cli/1",
  "status": "ok",
  "results": [
    {
      "goal": "BuildPlayerSummary", "status": "ok",
      "diagnostics": [], "result": { /* … */ }, "trace"?: { /* … */ },
      "calls"?: [ { "binding": "score", "goal": "CalculateScore", "status": "ok" } ]
    }
  ],
  "diagnostics": [],
  "notices": [],
  "summary"?: { /* build only, R-SYNTH-21 */ }
}
```

**R-CLI-08** Diagnostics carry `code`, `severity`, `message`, `file`, `span` (`start`/`end` byte offsets and 1-based
`line`/`column`, the column counted in Unicode scalar values, D-68), `labels[]` (each a `span` and `text`), `notes[]`,
`help?` and `input?` (the part of the run's input it is about, R-CLI-07). The human message and the JSON `message` are
the same text.
**R-CLI-19** Every path shown to the user or written to a file — a diagnostic's `file`, a trace entry, and the lock's
`file` field (`runtime/32` §5) — is project-relative with `/` separators on every platform, including Windows; the
same project built on different OSes produces byte-identical `velme.lock`, diagnostics and traces. The one exception
is a file outside the project: a diagnostic about the user-level config carries its absolute path, and one about a
`--config` file the path as it was given, both still with `/` separators, so a tool can open the file (D-111).
**R-CLI-15** The top-level `status` is the worst of the per-goal `status` values in `results[]`, each one of
`ok | failed | pending | blocked | skipped` (`pending` = `VL0408`, `blocked` = `VL0409 SynthesisBlocked`), and is
`failed` whenever the top-level `diagnostics[]` holds an error: that array carries the diagnostics that belong to the
file rather than to one goal, such as syntax errors and an unreadable file (D-72); `notices[]` carries, as plain strings
and instead of stderr, the R-SEC-12 notice lines in the order they were given, then the always-printed bug notes of the
WASM backend (`runtime/31` R-SBX-02, R-SBX-12, D-123, D-136): a leaf `auto` ran on the interpreter because of a bug in
Velme, or a backstop that fired. The bug notes are sorted by their UTF-8 bytes, with no repeats, and each ends with the
`VL0607` report link. Between the two stand the notices about one goal each, goal by goal in source order: the count of
generated inputs its verification omitted (R-SYNTH-73), then its weak checks (R-CLI-41). Rebuild notices also appear in `notices[]` (R-CLI-35). Notice text is for display and is not a contract: a consumer must not parse it, and a non-empty
`notices[]` does not by itself mean a provider was contacted. `--verbose` notes and `-v` timings never appear in
`notices[]`. A JSON Schema, `docs/schemas/velme-cli-1.schema.json`, is this envelope's contract; M6b writes it from the
envelope as it stands, and because it is a public contract it gets an architect review. The golden suite is every
`--json` snapshot test in `velme-cli`, each validated against the schema (AC-CLI-12), so the schema and the real output
cannot drift apart (D-108).

**R-CLI-40** Operation evidence (D-344, D-347, D-349, D-350, D-352). Emit `trust` on every command's `results[]` entries,
including failures, never on child summaries or file diagnostics. It remains optional in the `velme-cli/1`
schema for older producers. The six fields are nullable. Null means unavailable and an empty array means
known absence.

- `examples_rerun` is false on locked run and trace. Test and build report whether verification ran,
  failures included, or null without applicable examples.
- `compiler_version` is the locking manifest string. `validation_cached` is true only for an actual
  hash-keyed IR validation hit, false for direct validation. Unobserved manifest and validation data are null.
- `effective_limits` is an extensible map of integer ceilings after source and host reductions, including
  on failed executions. A missing key means the ceiling is inapplicable or unavailable. It implies neither
  zero nor an unlimited budget. Consumers may encounter additional keys. This is a subset of R-RUN-31.
  Never infer evidence from the order concurrent limits fired.
  - For the requested invocation, `max_fuel` is in fuel units, `max_memory` in bytes and `max_goal_calls`
    counts calls. For the enclosing run, `max_run_fuel` is in fuel units, `max_run_output_bytes` in bytes
    and `run_ms` in milliseconds.
  - For runs with effect limits, `read_max_ops` and `fetch_max_ops` count operations, `write_max_files`
    counts distinct files and `write_max_bytes` bounds staged bytes. `fetch_max_wait` bounds total wait
    in milliseconds, even when configured in bare seconds (R-CLI-30). `send_max_ops` counts operations
    when a send handler or preview supplies a ceiling.
  - Embedded loads and calls also report the instance ceilings `snapshot_bytes`, `message_bytes` and
    `live_bytes` in bytes, `frames` as a frame count and `load_ms` in milliseconds (runtime/33).
- `effects` contains `operation:mode` strings and `grants` contains `capability:configured entry:mode` strings.
  Operation and capability names start with a lowercase ASCII letter followed by lowercase ASCII letters,
  digits or underscores. Mode is `live`, `replayed` or `stubbed`. Split grants at the first and last colon,
  preserving the entire nonempty middle substring. In `fetch:example.org:8443:live` the entry is
  `example.org:8443`. Include all matching configured entries across the subtree, including overlapping
  reads, send destination labels and every admitted live fetch hop. Boolean grants use `true`.
  On replay of a fetch, report all matches when the recorded `fetch_redirects` is `"none"`. Otherwise
  grants are null because records omit redirect history, even when `--live` repeats the fetch.
  Offline replay and tests exercise no live grants.
- If a stop can change observed membership with scheduling, both sets are null. This includes a watchdog
  stop, a divergent live replay that halts siblings and a recorded stop applied after evaluation.
  Keep evidence established by deterministic failures. This includes the reserved compact failure
  when an embedded reply or generated output conversion exceeds its budget. Host retirement returns
  all-null evidence. Failed loads use the root selection and reservation rules in runtime/33 §1.
  Commands without execution observations may report null fields.
- Never include credentials, bindings or argument values. Apply the envelope's credential matching
  (R-CLI-17) to the compiler version and every identifier. If masking would expose a binding name or
  break the encoding, publish null for the entire affected field (D-350). After redaction, deduplicate
  each remaining array by exact string equality and sort in ascending UTF-8 byte order.

The locked browser Run and Trace reports also carry this evidence for AC-RUN-67. Their virtual file reads
use the accepted roots. When a browser goal can exercise other virtual authorities the adapter has no
complete observation of membership and reports null sets. Stage 1 frames remain unchanged.

**R-CLI-35** When a build replaces a lock entry whose signature is unchanged, it lists the verification inputs whose
answers changed between the old and new entries. The list is a notice on stderr, or a plain string in `notices[]`
under `--json` (R-CLI-15, Q-30). All comparisons in the build share an allowance of 500 ms and 1,000,000 fuel.
Preparing the historical call graph counts toward the deadline. The notice lists affected comparisons as unavailable
when that graph cannot be validated or replay does not finish. The list may vary with system load. The notice does
not affect the build result. There is no `--accept-changes` flag. A recheck (`runtime/32` R-ART-31) keeps the
implementation and gives no notice.

**R-CLI-41** Weak checks (D-373). `velme test`, and every `velme build` that verifies a goal, report what the goal's checks
never tested. This covers a new artifact, one from the store and a current lock verified again. There is one report for
each weak part (`language/13` R-CHK-18), and one for a goal with no `check` and no `examples` of its own, planned or
wired. Only a goal whose verification was accepted is reported. It is a notice, never an error: the status, the exit
code, retries, artifacts and locks don't change.

- Under `--json`, `results[].weak_checks[]` holds one `{kind, span}` for each, in source order. `span` has the shape of
  R-CLI-08 and is the source to change: a check part, or the goal's name for a whole-goal finding. An entry may gain
  optional properties. The field is present on every accepted `test` or `build` result, and empty when nothing is weak. It
  is absent when the checks weren't looked at: a failed goal, `--mutants`, `--shortcuts`, a run or trace entry, a goal
  with checks but no completed case, or an older Velme. A goal with neither a check nor an example is reported even with no completed case.
- `kind` is `condition_never_true`, `list_always_empty` or `no_check_or_example`. Unlike the closed enums of D-111, this set is
  open: a later version may add kinds, and a consumer ignores an entry whose kind it doesn't know. `notices[]` holds the
  same reports as text (R-CLI-15).
- Human output puts one `note:` line for each under the goal's `✓` line, and `-q` drops both together. The line
  quotes the part, on one line without its comments and cut like a long text value (`runtime/30` R-RUN-20), after any
  credential is masked (R-CLI-17).
- `test --build` reports each weak check once. With `--goal`, `results[]` holds only the goal tested, so the weak checks of
  the other goals it built are in `notices[]` only. The same holds for `run --build` and `trace --build`, whose
  `results[]` entry is the run's. When the build stops them, `results[]` holds the build's own entries, with
  `weak_checks` as `velme build` gives them. `test --mutants` and `test --shortcuts` report none (R-CLI-36, R-CLI-42).
- The report is the same for every `--jobs` value and backend (INV-3).

```text
Pick  ✓ 0 examples, 64 generated inputs
  note: Pick: this check wasn't tested by any case: `every x in result has x > 0` (line 9). The list was empty in all 64 cases. Add an example where it isn't.
```

**R-CLI-42** `velme test --shortcuts` tries a few simple answers against each selected goal's checks and examples
(`compiler/22` R-SYNTH-88, D-374). It has the contract of `--mutants` (R-CLI-36) for locks, accepted flags, refused
modes, watchdogs, failures, exit codes and `-v` timings, with `--shortcuts` named in the messages and help. The two flags
together are `VL0902`, exit 64, before reading locks. A completed probe exits 0 whatever passes. It calls no provider,
performs no live effect and writes nothing.

- Under `--json`, a completed probe adds `results[].shortcuts` to every result:
  `{examples, generated_inputs, tried: [{kind, parameter?}], passed: [{kind, parameter?, fallback?, differs?}]}`. The two
  counts are of completed cases. `tried` and `passed` are in the order of R-SYNTH-88. `kind` and `parameter` together
  identify an entry, and no two entries of `tried` share them. `tried` is empty for a wired goal, when no case completed, and
  when no shortcut could be tried on the goal. The field is absent when the probe didn't run or didn't complete.
- `kind` is `example_table`, `input` or `zero`. Like `weak_checks[].kind`, this set is open: a later version may add
  kinds, and a consumer ignores an entry whose kind it doesn't know. An entry may gain optional properties.
- `parameter` names the parameter, for `input` only. `fallback` is a table's constant, where `null` is the value `nothing`. It
  is always present on `example_table`, and absent on `input` and `zero`.
- `differs` is `{case: {kind, index}, inputs, accepted, shortcut}`, the first case where the answers differ. `case` has the
  shape it has in `mutation`, `inputs` that of a trace's `inputs`, and values are whole. The answers the goal's effects got are
  not included. It is absent when the answers were the same in every completed case.
- A goal has at most two entries more than it has parameters, each with inputs of at most 256 KiB (R-SYNTH-18) and answers of
  at most `max_output_bytes`. There is no cap on the total.
- Human output, also under `-q`, gives each goal its case counts, the number of shortcuts tried, and each passing one in
  words. If its answers differ somewhere, the inputs and both answers of the first such case follow. If they don't, the
  report says the goal is that simple or the test inputs are too narrow. When none passed, it says that this isn't proof. When
  none was tried, it says why. Values are cut (`runtime/30` R-RUN-20) and escaped (R-CLI-17) as in other displays.
- `weak_checks`, `mutation` and `branch_coverage` are absent. The output is the same for every `--jobs` value (INV-3).

```text
Double  ✓ 2 examples, 62 generated inputs
  Shortcuts tried: 3
  Passed: a table of your 2 examples that answers `2` for everything else
    Your checks and examples accept it, so your checks don't pin this goal down.
    On generated input 1 (`n = 0`), the accepted implementation answers `0`, but the shortcut answers `2`.
    Add a check that rejects this answer. Another example won't help: the table would include it.
```

**R-CLI-43** Every possible input (D-413). An accepted `velme test` or `velme build` result says so when its cases were all
the inputs the goal accepts. Every one of these must hold:

- the goal has possible inputs (`compiler/22` R-SYNTH-94), at least one, and each was an example's or a generated input of
  this verification, compared as in R-SYNTH-18, and completed and passed;
- its call subtree declares no effects;
- it has at least one `check` of its own.

It applies to every language version: an older file's inputs don't change, and it gets the line when they happen to
cover everything. When generation didn't work out the possible inputs (an older file, or 64 or more examples), do it only
for this report, after the goal is accepted, with a separate allowance the size of R-SYNTH-67's generation total. If that or any budget
runs out, there is no line, no error and no other change. The report
is worked out on each run and never stored in a manifest or the lock. It changes no status, exit code, retry or key, and is the
same for every `--jobs` value and backend (INV-3).

- Human output adds `(every possible input)` to the goal's `✓` line, after the counts. `-q` drops it with that line.
- Under `--json` the result has `every_input: true`. The member is absent otherwise, never `false`: absence means only that
  Velme doesn't make the claim. It is absent wherever `weak_checks` is (R-CLI-41), so for a failed goal, `--mutants`,
  `--shortcuts`, and run and trace entries. The playground doesn't show it.

```text
Discount  ✓ 2 examples, 4 generated inputs (every possible input)
```

**R-CLI-44** A smaller failing input (D-414). When `compiler/22` R-SYNTH-95 finds one, the diagnostic keeps its code, message,
input and values, and adds the smaller input after them and, last, a line to complete:

```text
Smallest failing input found: items = [Item(price: -1, quantity: 1)]
To keep this case, add it to `examples:` with the answer you expect:
  - Total([Item(price: -1, quantity: 1)]) == ...
```

- The first line names each parameter and shows its value as other displays do (`runtime/30` R-RUN-20). The example calls the goal
  being tested, even when a goal it calls failed. It is Velme source for the file's language version, with values whole:
  `nothing`, R-TYP-08 decimals, quoted dates and instants, double-quoted Text, constructors with field names (never JSON keys) in
  declaration order, and maps in R-TYP-41 key order, separated by `, ` and `: `. In Text, `"`, `\`, a line feed and a tab use
  their short escapes, and other characters that don't show use `\u{…}` in lowercase hexadecimal without leading zeros.
- `...` isn't valid source, so an answer must be written. Leave out the last two lines when the example line, from `- ` to
  `...`, is over 1 024 Unicode scalar values, or when masking a credential would change it.
- Nothing is added to the source or the lock. With no smaller input the diagnostic is what it was.
- Under `--json` the first line is appended to `notes[]`, and the other two to `help`, after any help already there and a line
  feed. No other member changes, and the diagnostic's `input` stays what R-CLI-07 says: it never holds a counterexample. The
  diagnostic gains an optional `shrunk`: one `{name, value}` per parameter in signature order, both required, the value whole as
  R-TYP-23 writes it and never marked `truncated`. It is absent when no smaller input was found. Credentials are masked in all
  of these (R-CLI-17).

**R-CLI-27** A `results[]` entry describes the goal that was asked for. When that goal calls others, the entry may also
hold `calls[]`: one `{binding, goal, status}` per child call, in source order (D-9), with `status` as above, plus an
optional `index` for a `for` iteration (0.3). A binding of a gate arm not taken is not a call and has no entry
(`runtime/30` R-RUN-29); the human output may still print it as "not taken". `binding` is not unique within
`calls[]`: after a condition's value error every line of the block is a `skipped` call, and arms share their names, so
an entry is told apart by its position and `goal` (D-192). After a run stopped by a whole-run cap
(`VL0611`), `calls[]` is omitted, since which calls ran depends on timing (`runtime/30` R-RUN-31). Child results
and traces are not repeated there; the human output lists the same calls (§3.3). From 0.3, a successful run whose
goal declares `write` lists each file it saved, `Saved out/paris.txt`, in human output (kept under `-q`, like the
result), and `--json` adds them as `results[].saved`, an array of `{"path": …}` objects, an addition within
`velme-cli/1` (D-174, D-201), both in canonical staging order (`runtime/30` R-RUN-33), never completion order; a run
that fails saves nothing and lists nothing, except after a rename failed part-way, when the files already renamed are
listed on the failed result (`runtime/30` R-RUN-34). Published files also stay listed when subsequent outbound dispatch fails (R-CLI-37). A failed run of a goal declaring `random` adds the line
`run seed N (rerun with --seed N)` to stderr after its diagnostics, `-q` or not (D-201). The schema documents each 0.3 addition
as an optional member, added by the slice that emits it: `index` (P4d), `results[].saved` (P4m), and the trace's
`gates[]` (P4c), `stopped` and `stopped_by` (P4d), `run_seed` (P4m, present when the run's goal declares `random`, which by `VL0309` it does whenever a goal it calls does, and below 2⁵³, D-201) `now_ms` (P4q, present when the run's goal declares `clock`) and `effects[]` (P4q) (`runtime/30` R-RUN-19). The enum values (`goalStatus`, `severity`, `kind`, the trace `version`) are closed within `velme-cli/1`: a new value needs
`velme-cli/2` (D-111). `weak_checks[].kind` and the `kind` of a shortcut are the exceptions (R-CLI-41, R-CLI-42). A diagnostic with no place in a source file carries in `file` the file it is about (`velme.toml`,
the user config path, `velme.lock`, or the empty string when there is none) and the span `0,0,1,1`, documented in the
schema as "no place" (D-111). Human output names the same file, or has no file header when there is none. Changes within `velme-cli/1` are additive only, as `runtime/30` R-RUN-19 already requires for the
trace schema; a breaking change ships as `velme-cli/2` (`delivery/52` R-REL-08).

**R-CLI-36** `velme test --mutants` requires current locks and implies `--locked`. Explicit `--locked`,
`--offline` and `--backend interp` are accepted. With `--build`, `--backend wasm` or `--backend auto` it returns
`VL0902` and exits 64 before reading locks or setting up a backend or provider. For either rejected backend the
help is "Use `--backend interp` with `--mutants`, or omit `--backend`". Lock problems keep `VL0701`/`VL0702`/`VL0703`
and their exits. One command-scoped analysis covers all selected goals. Its 300 s watchdog starts at runtime
analysis entry, after the project lock has been read and before artifact loading and replay (D-257). A per-case
watchdog can also abort the analysis. It calls no provider, performs no live effects and persists no candidates.
Either watchdog expiry returns `VL0603` alone, exits 3 and shows no partial report. An observed internal
failure takes precedence and returns `VL0607` with its usual exit. File and command diagnostics stay top level.
Goal-specific lock and baseline failures belong to the failed goal result, as in ordinary locked `test`, with R-CLI-16
precedence and exit codes. A completed analysis exits 0 even if mutants survive. Under `-v`, the lock and
artifact reads are timed as `load` and replay and analysis as `test`.

Human output shows both reports for each goal, including under `-q`: the example and generated-input counts;
surviving mutation paths and operators; counts caught by the contract and stopped during execution, with the
diagnostic codes; untested paths and operators if any; the omitted count when positive; and branch outcomes
covered out of the total, with each uncovered site's path and missing outcome labels. Zero outcomes reads
"no IR body branches". Ordinary `velme test` output is unchanged.

Under `--json`, the optional `results[].mutation` and `results[].branch_coverage` fields appear together on a
completed analysis with successful result and envelope statuses. Both are absent from every result of ordinary
`test` and of a failed analysis. Goal results are in source order. The envelope and `notices[]` are unchanged.
Neither field includes input values, effect payloads or timings. Completed JSON reports are byte-identical across
`--jobs`.

- `mutation` holds `artifact_hash`, `language_version`, `examples`, `generated_inputs`, `attempted`, `invalid`,
  `duplicates`, `omitted`, and four arrays in R-IR-39 candidate order: `survivors`, `untested`,
  `caught_by_contract`, and `stopped_by_runtime`. Every attempted slot is accounted for once by `invalid`,
  `duplicates` or an array entry. An entry holds `path` and `operator`; catches and stops also hold `code` and
  `case: {kind, index}`. The zero-based index refers to the goal's source examples for `example`, or to its
  accepted generated-input sequence for `generated`. `language_version` is the bare manifest version,
  for example `"0.3"`. Contract catches use `VL0501`, `VL0502` or `VL0504`. Runtime stops use a diagnostic code
  of the form `VL` followed by four digits, excluding the command-aborting `VL0603`.
- `branch_coverage` holds `covered`, `total` and `sites`. The total counts every outcome at every site,
  including unreachable sites. The covered count sums the covered outcomes across sites. A body with no sites gives
  `{"covered": 0, "total": 0, "sites": []}`. Each site has `path`, `kind` and a `covered` array of outcome
  strings. Sites stay in frozen path order. The closed kind and outcome vocabularies (D-111, D-259) are
  `if` (then, else), `and` and `or` (rhs, skipped), `unwrap_or` (present, default), and
  `filter`, `find`, `all` and `any` ("true", "false"), with outcomes in the order shown.

Every report `path` is a JSON Pointer under `/body` in the original artifact identified by the sibling
`mutation.artifact_hash` (D-257, D-259).

### 3.3 Sample output (F-2)

```text
$ velme check player.velme
✓ Parsed
✓ Types valid
✓ Call graph valid
✓ IR valid        (3 goals locked)
✓ Checks valid

$ velme run player.velme --goal BuildPlayerSummary --input lina.json
CalculateScore      ✓
FindBadge           ✓
BuildPlayerSummary  ✓

Result:
{
  "name": "Lina",
  "score": 820,
  "badge": "Silver"
}
```

Call lines are listed in source order (D-9), never completion order.

Check failure (D-20), matching the debugging model in `runtime/30`:

```text
BuildPlayerSummary didn't pass its check  [VL0501]

  CalculateScore   ✓ 820
  FindBadge        ✓ "Silver"

  Check:    result.score == score
  Expected: 820
  Got:      8200

  help: the goal's plan produced a different score than CalculateScore gave it.
        Try `velme build player.velme` to rebuild, or make the plan more specific.
```

### 3.4 `explain`

Built from the deterministic DAG only — no LLM. Waves render as "First:", "At the same time:", "Then:",
"Finally:" with each call's goal name turned into words, followed by the child's plan's first sentence; the tail is
"Finally: " and the goal's own plan's first sentence, unquoted (`runtime/30` R-RUN-22 has the rules). Wired goals (D-4)
end with "The answer is <binding>." From 0.3 a conditional block renders as "When …:" and "Otherwise:", and a `for`
binding as "For each c in cities: …" (`runtime/30` R-RUN-22, D-180, D-181).

### 3.5 Friendly-output style guide (P-6)

| Rule | Example |
|---|---|
| Say what happened in plain words first; code in brackets at the end | `I don't know a type called Playr  [VL0201]` |
| Point at the source with a caret span (ariadne), one primary label | — |
| Offer a concrete next step as `help:` | `help: did you mean Player?` |
| No Rust, WASM, IR, fuel or stack jargon in the first line; details go in `-v` or `--json` | "ran out of thinking steps" not "fuel exhausted" |
| Never blame the learner; never "fatal"/"illegal" | "can't" / "doesn't" |
| One diagnostic per root cause; suppress cascades from the same span | — |

**R-CLI-09** Every user-visible message string is composed by the library that detects the problem, starting from
the code's template in `reference/90` §2 (CC-CONST, D-74); the CLI never composes its own error prose.
**R-CLI-17** In human mode, every string Velme did not itself produce is escaped before display (D-47): external
the backend's response-body tail and `{"error"}` reasons (`VL0406`), `{"question"}`/`{"pending"}` text, values computed by synthesized
IR shown in `Got:` lines, trace text, and input echoes. C0/C1 control characters (other than the newline and tab a
layout expects), ESC/ANSI/OSC sequences, and Unicode bidi controls (U+061C, U+200E, U+200F, U+202A–U+202E,
U+2066–U+2069) render as visible escapes such as `\u{1b}`, so no such byte reaches the terminal. `--json` writes the
same characters as `\uXXXX` escapes (JSON itself escapes only C0), so the decoded value is unchanged (D-108). `compiler/22` R-SYNTH-33's cleaning of question/pending text is a separate, additional
length/format rule for that one field, not a substitute for this one.

Credential-bearing data fields are sanitized before escaping, truncation, JSON, trace or stderr. The exact value
and equivalent percent spellings render as `«<name>»` using the binding's secret name, such as `«rates»`.
The scheduler masks a secondary child read failure or `for` list-assembly failure before flattening it into a note.
`run --build` masks buffered build progress and notices with the run's credential snapshot. When secret setup fails
after `--build` built, the build is still reported, and the run's remaining approved secrets are then read only to mask
that report. Human build and rebuild
notices print their fixed wording and goal names before fetch credentials are resolved.
If a run seed or clock value contains a credential, omit that numeric field from traces and omit the seed's rerun
hint. Fixed diagnostic wording is preserved (RFC 0006 §5).

## 4. Exit codes

| Code | Meaning |
|---|---|
| `0` | success (and all checks/examples passed); a completed `test --mutants` succeeds even with survivors (R-CLI-36), and a completed `test --shortcuts` whatever passes (R-CLI-42) |
| `1` | the program is invalid: `VL01xx`–`VL03xx` (from 0.3, `VL0309`–`VL0311` too), or `VL0506` (R-CHK-17) |
| `2` | build could not produce an accepted artifact: `VL04xx`, `VL0503` |
| `3` | execution failed from a check/example failure (`VL0501/0502/0504`, from 0.3 `VL0505`, or `VL0601` during example consistency checks under R-CHK-17) or a runtime failure (`VL06xx` except `VL0607`, from 0.3 `VL0608`–`VL0612` too, `VL0801`, and from 0.3 `VL0802`, `VL0803`, and `VL0804` (D-267)) |
| `4` | artifact/lock problem: `VL07xx` |
| `64` | usage or input error: `VL09xx` (from 0.3, `VL0904` too), bad flags |
| `70` | internal error `VL0607` (a Velme bug — message asks the user to report it; or, under `--backend wasm`, a leaf the WASM backend declines, with no report link, D-123) |

**R-CLI-29** JSON input domain validation follows R-RUN-28 after ordinary JSON/base-type validation. It is deep
through records, lists and present optionals, accepts the unchanged base JSON representation, and rejects a
non-member with `VL0902`, exit 64, before any goal body runs. The diagnostic names the domain and first input path
and carries a predicate's value-error cause when relevant. `VL0504` on a goal output exits 3. `VL0209` and the
`velme check` probe's `VL0210` exit 1; the probe runs without a provider. Predicate budget failures retain their
normal runtime exit mapping. Both interpreter and WASM use these rules.

**R-CLI-10** Exit codes are part of the CLI contract; changing a mapping is a breaking change (`delivery/52` §5).
**R-CLI-16** When goals in one invocation fail with codes from different rows above, the process exit code is decided
by precedence `70 > 64 > 1 > 4 > 2 > 3` (D-49), highest first: an internal error (`70`) always wins, then a usage
error (`64`), then an invalid program (`1`), then an artifact/lock problem (`4`), then a failed build (`2`), then an
execution failure (`3`). `pending` (`VL0408`) keeps exit code `2` — no new exit code is added for it. From 0.3, a run stopped by a run-wide cap
reports `VL0611 RunLimitExceeded`, whichever cap it was (D-187), which outranks every other failure of that run (`runtime/30` R-RUN-31), so its exit code
is `3`. The twelve codes of 0.3 fall in the existing rows, so no exit code is added (D-186).

## 5. Configuration

### 5.1 `velme.toml`

R-CLI-29 also applies to `[project].language`: `"velme/0.3"` (the default, D-185) and `"velme/0.4"` are supported
(D-237). An older
known setting, `"velme/0.1"` or `"velme/0.2"`, is `VL0902`, exit 64, with help "Change `project.language` to
`velme/0.4` and rebuild the lock." This migration help is only for older known versions; newer or unknown settings report the
supported version without advice to downgrade (P-6). The header equivalent remains `VL0106` (R-SYN-15). The setting
is checked only: it never changes how a file is read, so a file without a header is `velme/0.3` under either setting
and a project wanting 0.4 writes the header in each file (D-246).

```toml
[project]
language = "velme/0.3"          # checked only; a file without a header is always 0.3 (D-246)

[synthesis]
provider = "anthropic"          # anthropic | ollama | external | paste | replay (`scripted` is flag-only, D-111)
model = "…"                     # required for anthropic and ollama; no built-in default constant
max_retries = 3                 # 0..=3 (compiler/22 R-SYNTH-11); external defaults to 0 (R-SYNTH-30)
# timeout_secs = 360            # per provider request; the default is per provider: 360 for anthropic, 60 for ollama (D-210, D-212)
max_output_tokens = 16000       # LLM providers only; the default is 16000 for anthropic and 2048 for ollama (D-110, D-210)
max_calls_per_build = 50        # hard stop across the whole build (compiler/22 R-SYNTH-21)
replay_dir = "tests/fixtures/synth"   # replay provider only; relative, inside the project root (R-CLI-18)
# token cost, LLM providers only, except reply_format, which external takes too (compiler/22 §4.1, D-44, D-156)
prompt_cache = true             # anthropic: cache the fixed prompt prefix (R-SYNTH-34)
schema_in_prompt = "summary"    # summary | full (R-SYNTH-35)
reply_format = "notation"       # notation | ir-json (R-SYNTH-36, §4.2)
retry_history = "latest"        # latest | all (R-SYNTH-37)
stop_on_repeat = true           # stop when two attempts in a row share a cause at the same place, for a rule (R-SYNTH-37)
max_prompt_examples = 8         # 0..=64 (R-SYNTH-38)
# retry_model = "…"             # optional model for retries (R-SYNTH-39)

[budget]                        # project defaults; can only tighten system caps (D-8)
cpu = "50ms"
memory = "16mb"
calls = 128
depth = 32

[artifacts]
# dir = ".velme/artifacts"      # not available yet: any value is VL0902 "isn't available yet" (a path outside the project is VL0902 too, R-CLI-18)

[effects]                       # 0.3: what goals may use (R-CLI-30, tooling/41 R-SEC-14)
clock = true
random = true
read = ["data", "/srv/shared/rates"]          # project directories; an absolute entry needs approval
fetch = ["api.example.com", "*.cdn.example.com"]
write = ["out"]

[effects.limits]                # each key has a default and a fixed ceiling (runtime/30 R-RUN-31)
fetch_max_ops = 500

[effects.options]
fetch_redirects = "same-host"

[effects.record]                # what `--record` keeps of each result: full | digest | none (R-CLI-32)
read = "digest"
fetch = "digest"
```

The user-level config is a separate file, read once per command (R-CLI-25). It is not a layer of defaults: it holds the
user's own choices about where plans are sent and what a build may spend, and nothing else (D-105). Its `[synthesis]`
table has exactly these keys, and any other key is `VL0902`:

```toml
[synthesis]
external_url = "https://backend.example.com/velme"  # R-CLI-13
external_ca_file = "/etc/ssl/corp-ca.pem"  # absolute path to a PEM file; added to the bundled roots for `external` only
external_timeout_secs = 30      # external provider only: each request, `describe` included (default 30)
ollama_url = "http://127.0.0.1:11434" # ollama provider only; same rules as external_url (R-CLI-13)
allowed_models = ["claude-…", "llama3.1"]  # optional; a model outside it is VL0405 (R-CLI-26)
max_calls_per_build = 20        # ceiling; a project's own value is clamped down to this, never raised (D-50)
max_retries = 1                 # ceiling
max_output_tokens = 4096        # ceiling
```

A user `max_output_tokens` ceiling that lowers a project's value changes the resolved request, so it re-keys `synthesis_key` (a store miss once); locks use `contract_key` and are unaffected.

`timeout_secs` is the whole request, and the replies are not streamed: it should exceed `max_output_tokens` ÷ the model's output rate, or the timeout (a terminal `VL0404`) ends a runaway before the token limit can (D-212).

`external_ca_file` that is unreadable, or holds no PEM certificate, is `VL0901`; it does not apply to `ollama` or
`anthropic`.

**R-CLI-11** Unknown keys are an error (`VL0902`), not ignored. Precedence for a setting's value: flag > environment >
project `velme.toml` > built-in defaults; the user-level config has no place in that order, because it holds no
defaults. The service URLs (`external_url`, `ollama_url`) are the exception that proves it: they come from flag >
environment > user-level config and never from the project (R-CLI-13). System caps (`runtime/30`) and the user-level
ceilings above (D-50) are not a layer either: they clamp the resolved value afterward and can only tighten it. A project's
`model` is never replaced by the user's config; the user overrides it with `--model` or `VELME_MODEL`, and
`allowed_models` refuses one that isn't allowed (R-CLI-26, D-105). The `[effects*]` tables (R-CLI-30) are read from
the effective project config only (the `--config` file when given, else the project's `velme.toml`); the user narrows
them by approval (R-CLI-31), never by a layer of config, and approval keys on the project root plus that config's hash.
**R-CLI-13** The `external` backend's base URL is read only from `--external-url`, `VELME_EXTERNAL_URL`, or `external_url`
in the user-level config — never from a project's `velme.toml` (`tooling/41` T-10); an `external_url` key there is
`VL0902`. The Ollama server's URL follows the same rule: `--ollama-url`, `VELME_OLLAMA_URL` or `ollama_url` in the
user-level config, never the project's, so that a cloned project cannot choose where plans are sent; an `ollama_url` key in
a project's `velme.toml` is `VL0902`, and with none given the default is `http://127.0.0.1:11434` (D-105). A URL that is not `https` or plain `http` to `localhost`,
127.0.0.0/8 or `[::1]`, that has another scheme or user information, or that does not parse is `VL0902` before any
contact; with no URL the provider is not configured (`VL0405`). The optional bearer token is read only from
`VELME_EXTERNAL_TOKEN` (§5.2). `compiler/22` R-SYNTH-29 defines how the URL and token are used.
**R-CLI-25** Configuration is read and validated by every command that takes a file (`check`, `build`, `run`, `test`,
`explain`, `trace`, `artifact`), so a bad config exits `64` whichever command found it; `gc` and `cache clean` read only
what they need (R-CLI-23). The user-level file is `$XDG_CONFIG_HOME/velme/config.toml`, else
`~/.config/velme/config.toml` on Unix and macOS, and `%APPDATA%\velme\config.toml` on Windows; a missing file is the
same as an empty one. A file that can't be read is `VL0901`. Bad TOML, a wrong type, an out-of-range value or an unknown
key, in either file, is `VL0902` worded "`{key}` in `{file}` should be {expected}, but got {found}." (`reference/90`). `--config
PATH` supplies the project settings only: it does not move the project root (R-CLI-20), and `velme.lock`, `.velme/` and
relative paths keep resolving from the source file's own root (D-105).
**R-CLI-26** When `allowed_models` is set, the resolved model (from the flag, `VELME_MODEL` or the project, and `retry_model`
too) must be in it; if not, the build fails with `VL0405` "The model `{model}` isn't in your allowed models." before any
contact, naming the list. Nothing is swapped for the first allowed model, across providers or otherwise (D-105).
**R-CLI-21** Provider flags (`--provider`, `--model`, `--external-url`, `--ollama-url`) apply only to `build` and to
`run`/`test`/`trace` with `--build`; given anywhere else they are `VL0902`, not ignored. `--backend` takes `interp`,
`wasm` or `auto`, and any other value is `VL0902`; under `--backend wasm` a leaf goal the WASM backend can't run is
`VL0607`, never a silent fallback (`runtime/31` R-SBX-02, D-117, D-121, D-123). The output has no `backend` field, in `velme-cli/1` or in the
trace. The 0.3 effect flags are equally strict, never ignored: `--seed` and `--record` apply only to `run`/`trace`,
`--replay` only to `run`/`trace`, `--live` only with `--replay`, and `--allow-effects` only to `run`/`trace` and, with
`--replay`, only together with `--live`; with `--replay`, `--seed`, `--record`, `--input`, `--arg` and `--build` are refused too (the record supplies
the seed, and replay writes nothing). `--yes` applies only to `allow`, and anywhere else is `VL0902`. Any of them on `check`, `build`, `test`, `explain`, `artifact`, `gc` or `cache`
is `VL0902`. A bad flag is reported like any input error: as a top-level diagnostic in the normal `--json` envelope, exit
`64` (D-108).
**R-CLI-22** `velme artifact FILE --goal G` loads the goal's artifact with the same checks and the same codes as `run`
(`runtime/32` R-ART-10, R-ART-16): a missing lock entry or a changed one is `VL0702`, a missing file `VL0701`, a damaged
one `VL0703`; it never shows a stale artifact. On success it prints the artifact's hash, then the manifest's fields one
`name: value` per line, then the IR as pretty JSON. With `--json` the goal result carries `{"artifact": <hash>, "manifest":
{…}, "ir": {…}}` under a sibling key `artifact`; `result` is only ever a goal's value (D-107, D-111).
**R-CLI-23** `velme gc` takes no file. Its project root is the directory of the nearest `velme.toml` upward from the
current directory, else the current directory itself. It refuses (`VL0901`) when there is no readable `velme.lock`. It
deletes only artifact files under `.velme/artifacts/` that no lock entry names, plus leftover temp files under
`.velme/tmp/`, never the lock, the log or anything else, and prints how many files it removed (D-108). It skips store and temp files modified in the last 10 minutes, so it is safe
beside a running build (D-111). `summary.removed` is a file count for `gc` and `0` or `1` (the directory removed) for
`cache clean`.
**R-CLI-24** `velme cache clean` deletes the user-level WASM module cache directory (`runtime/31` R-SBX-13) if it
exists, and exits `0` when it does not (D-48, D-108).
**R-CLI-28** `--color auto` decides for each output stream by that stream's own state: stdout is coloured when it is a TTY,
stderr when it is a TTY, and `NO_COLOR` set to any value disables both. `always` and `never` apply to both (D-108).
**R-CLI-18** `[artifacts] dir` and `[synthesis] replay_dir` must be relative paths that stay inside the project root
(no leading `/`, no `..` component); an absolute path or one that escapes the project is `VL0902`.

### 5.2 Environment variables

| Variable | Use |
|---|---|
| `VELME_API_KEY` | provider API key (preferred); read only at request time |
| `ANTHROPIC_API_KEY` | fallback for the `anthropic` provider |
| `VELME_MODEL` | model id override |
| `VELME_EXTERNAL_URL` | the `external` backend's base URL (R-CLI-13) |
| `VELME_EXTERNAL_TOKEN` | optional bearer token for the `external` backend, sent as `Authorization: Bearer` to the configured URL only; never logged or recorded (`tooling/41` R-SEC-13) |
| `VELME_LIVE_LLM=1` | reserved for live-provider tests after v0.1, which has none: its live evidence is a manual CLI run (`delivery/51` §2, D-13, D-148); ignored by the CLI itself |
| `VELME_SYNTH_RECORD=1` | with a live provider, records every exchange as replay fixtures in `replay_dir` (`compiler/22` R-SYNTH-43) |
| `VELME_SYNTH_SCRIPT` | path of the `scripted` provider's script file: a JSON array of entries, each a reply document or `{"error": "<variant>"}`, consumed in order across the build. Read, and `--provider scripted` accepted, only by a `velme-cli` built with the `test-provider` Cargo feature, which release builds leave off; elsewhere `scripted` is an unknown provider (`VL0902`) (D-94) |
| `VELME_OLLAMA_URL` | the Ollama server's base URL (R-CLI-13) |
| `NO_COLOR` | disables colour on both streams (R-CLI-28) |
| `HTTPS_PROXY`, `NO_PROXY` | read for `fetch` effects only under `[effects.options] fetch_proxy = "env"`; lowercase `https_proxy`, `no_proxy` also accepted, uppercase wins (R-CLI-30, D-202, `tooling/41` R-SEC-14) |

**R-CLI-12** API keys are accepted only from the environment — never from `velme.toml`, flags or files in the project
(`tooling/41` R-SEC-05). A missing key when synthesis is needed is `VL0405 ProviderNotConfigured` with the variable
name to set.

### 5.3 Effects config and approval (0.3)

**R-CLI-30** The `[effects]`, `[effects.limits]`, `[effects.options]`, `[effects.record]`, `[effects.fetch_auth]` and `[effects.send]` tables of a project's
`velme.toml` configure effects (D-175). Config may widen reach (more paths, hosts, operations, bytes or time), never
change meaning: what an operation returns for a given world is fixed by the language. None of these tables enters
any goal's keys (INV-8), so changing them leaves every lock entry fresh. A bad value in any of them — a wrong type, an
unknown key, an unknown option, a value above its ceiling or below its floor (`fetch_retries` takes 0..5; every other
limit must be at least 1 of its base unit after conversion, 1 byte or 1 ms), or a granted path or host that breaks
`tooling/41` R-SEC-14 — is `VL0902`, exit 64. Grant entries reject control and Unicode format characters; path classification and host syntax follow R-SEC-14 (D-200).
- `[effects]`: `clock` and `random` are Booleans; `read` and `write` list granted directories, `fetch` granted hosts
  (`tooling/41` R-SEC-14).
- `[effects.limits]`: the keys, defaults and ceilings of `runtime/30` R-RUN-31. A size or time is a whole number or a
  string with a unit: a bare number means bytes for a `*_bytes` key and seconds for `fetch_timeout` and
  `fetch_max_wait`; a string carries a unit, `B`, `KiB`, `MiB` or `GiB` for sizes and `ms`, `s` or `min` for times,
  after a whole number and an optional space (`"16 MiB"`, `"500ms"`). A string with no unit or an unknown one
  (`"16MB"`) is `VL0902`, with help listing the units. Diagnostics and `velme allow` show a value in the largest unit
  that keeps it whole (`16 MiB`, `90 s`).
- `[effects.options]`:

  | Key | Default | Values |
  |---|---|---|
  | `read_follow_symlinks` | `false` | `true` follows a link whose target resolves inside a `read` grant |
  | `write_follow_symlinks` | `false` | `true` follows a link whose target resolves inside a `write` grant |
  | `fetch_redirects` | `"same-host"` | `"none"`, `"same-host"`, `"granted-hosts"`; a hop the mode won't follow (any under `none`, another host under `same-host`, a host the grant doesn't admit under `granted-hosts`) is returned as the 3xx response with no request to it; a followed hop is checked against the floor (D-202) |
  | `fetch_max_redirects` | 5 | at most 10 |
  | `fetch_proxy` | `"none"` | `"none"`, `"env"` (honour `HTTPS_PROXY`/`NO_PROXY`; D-202) |

  `NO_PROXY` entries are comma-separated, trimmed and case-insensitive. An entry matches a host exactly or as a domain
  suffix, with an optional leading dot; `*` alone bypasses every host. IP literals match exactly, CIDR is not supported,
  and entry ports are ignored. Uppercase environment variables take precedence over lowercase ones (D-202).
  `HTTPS_PROXY` must be an `http` or `https` proxy URL: another scheme or a value that doesn't parse is `VL0608` at each
  fetch, and an empty value counts as unset (D-202).

- `[effects.record]`: `read` and `fetch`, each `"full"`, `"digest"` (the default) or `"none"` (R-CLI-32, `runtime/30`
  R-RUN-37).

- `[effects.fetch_auth]` binds secret names to exact, non-wildcard `fetch` grant entries (RFC 0006 §1, D-262–D-265).
  A key is ASCII (use an A-label for an IDN), without a trailing dot, escape or user information. A port is
  canonical decimal in 1–65535. Each entry has exactly `secret`, matching `[a-z][a-z0-9_]{0,62}`, and `as`, one of:
  - `"bearer"`, in the Authorization header, with a value matching the RFC 6750 `b64token` syntax.
  - `"header:<Name>"`, where the name is a 1–64 byte RFC 9110 token, compared case-insensitively. Authorization
    is allowed. Reserved names are Host, Content-Length, Transfer-Encoding, Connection, User-Agent, Cookie,
    Accept, Accept-Encoding, TE, Trailer, Upgrade, Keep-Alive, Expect, Via, Forwarded, Proxy-* and X-Forwarded-*.
  - `"query:<param>"`, where the parameter matches `[A-Za-z0-9_.-]{1,64}` and keeps its case.

  A project may have at most 64 bindings and a grant at most one. Several bindings may share a secret name.
  Two bindings may not overlap at the same credential destination (ASCII host case-folded, HTTPS port 443 for a
  bare key, otherwise the explicit port). Invalid tables and bindings are `VL0902`.

- `[effects.send]` declares HTTPS destinations with typed path templates, method sets and optional
  bindings, as specified in [RFC 0007](../../../rfc/0007-outbound-action.md) §2. Its six limits in
  §6 use the same units as the other effect limits and require a nonempty destination map. Invalid
  destinations, bindings and limits are `VL0902`.

**R-CLI-31** Approval (`tooling/41` R-SEC-15, D-173). `velme allow [FILE]` acts on the project of FILE (its nearest
`velme.toml` upward, R-CLI-25), or with no FILE on that of the current directory, as `gc` does. It shows the grant prominently: its hosts,
directories, wildcards spelled out and entries outside the project, and every limit or option that differs from its
default. Before asking, it shows each fetch binding's secret name, effective scheme, host and port, attachment field
and any cleartext fixture permission (RFC 0006 §§4.1, 6). It records the project root and the BLAKE3 derive-key hash, context `"velme 2026 effect approval v1"`, of the canonical JSON (D-21, D-200) of the *resolved* effect config, in
the user-level `approvals.toml`: every `[effects]` capability, and every `[effects.limits]` and `[effects.options]` key
with its default filled in, sizes in bytes and times in milliseconds, grant lists as written (order kept, since
approval shows them in that order), and a `fetch_auth` object only when bindings exist. The object keys are
spelled as in the grants, each entry holds `as` and `secret`, header names are lowercased and query names keep their
case. An absent or empty binding map leaves the existing hash unchanged. The hash excludes secret values and
`[effects.record]` (D-266). So an explicit key equal to its default, or
`"16 MiB"` for `16777216`, hashes the same, while reordered hosts do not; a Velme release that changes a default asks
again, since reach changed. After showing the grant, `velme allow` asks "Allow these effects for {root}? [y/N]" when
standard input is a terminal, and records the approval only on `y` or `yes` (any case); any other answer records
nothing. With `--yes` it records without asking; when standard input is not a terminal, `--yes` is required, and
without it the command is `VL0902` ("`velme allow` needs `--yes` outside a terminal") and records nothing.
`approvals.toml` lives in the user-level config directory, beside `config.toml` (R-CLI-25's location), keyed by the
project's canonical absolute root, and is created readable and writable by its owner only (mode `0600` on Unix);
it is written atomically through checked handles. The store must resolve outside the project. On Unix its directory
is created `0700` and must be owned by the effective user and free of group or other write access. Its ancestors
must be directories owned by the effective user or root and free of group or other write access, except a root-owned
sticky ancestor. The store and its lock must be single-link regular files owned by the effective user and free of
group or other read or write access. On macOS the opened handles for the store, the lock and the directories in
their path must have verifiable extended ACLs without grants. Links in any path component, unsafe access or a
project-local store are `VL0901` naming the store
(D-200, D-271). On Windows an authenticated project is refused with `VL0901` naming the approval store when Velme
cannot verify its owner and write access or cannot establish that its path is free of reparse points. The grant and root in the prompt are escaped under R-CLI-17. A release widening the reach of an unchanged value bumps the hash context. `--allow-effects` approves the
grant for one run only and records nothing when there are no bindings. With a binding it is `VL0802`, with help to
run `velme allow`. An earlier `VL0802` refusal keeps its primary message and includes the same help.
A changed grant, limit or option or an added or changed binding needs approving again. Rotating a
secret value or changing `[effects.record]` leaves approval valid. Before the entry goal runs, a capability its call subtree declares that the effective
grant lacks is `VL0802` and no goal runs: "This project doesn't let goals use `{effect}`." when the project doesn't
grant it, and "Run `velme allow` to let this project use: {list}." when only approval is missing. `clock`, `random`
and `read` with only project entries need no approval.

For a nonempty send map, show the destinations, origins, typed templates, methods, media types,
binding names and placements, and every send limit with its default. Show any granted read and fetch
sources together with the send grants. Explain when immediate requests can leave and that unattended
pairs can send without preview. Make no network calls at approval. `--unattended LABEL:METHOD` is
repeatable and replaces the previously approved pairs. Refuse duplicate or ungranted pairs and use
outside `allow` with `VL0902`. `--yes` approves the displayed grant and pairs. Plain `allow` clears the
pairs. `velme allow --revoke [FILE]` removes the saved grant, including its pairs and route pins.

For send grants, canonicalize destinations by label with origin, template, sorted parameter types
and methods, and normalized binding metadata. Include resolved send limits in bytes and milliseconds.
Hash canonical `{grant, unattended}` with BLAKE3 derive-key context `"velme 2026 send approval v1"`.
Sort methods by uppercase wire spelling and `[label, method]` pairs by label, then wire spelling.
An absent or empty send map retains the prior document and hash context, including for fetch bindings.
Save one TOML string per project in `approvals.toml`. A send v1 value is `send/1:` followed by canonical
JSON with `hash` (the hex grant digest), `unattended` (the sorted pairs), and `pins` (label to hex pin).
The per-user `send_pin_key` is a hex string. Older readers can load unrelated legacy approvals from a
mixed store. An unknown send entry version grants no authority for its project (VL0802 with `allow`
help, D-286). Duplicate pairs or a pin outside the matching grant's private routes make a v1 entry
malformed (VL0901). Widening authority requires a fresh hash context and consent (D-200).
Opt-ins live only in the approval store. In user-level `config.toml`,
`[send] allowed_origins` may set an origin ceiling (D-284, T-14). When set, every project send origin
must be in the list. A project exceeding the ceiling fails with `VL0902`. Each project still requires
saved approval.

At approval, resolve only URL secrets. Verify each URL's origin and fixed prefix per RFC 0007 §2.
Show each route as new, unchanged or changed and ask the user to verify new or changed routes in the
secret store. Atomically store a domain-separated HMAC-SHA-256 pin of the project identity, grant hash,
label and canonical private URL under a random per-user key in the D-271 store. Pins and keys stay out
of project files, displays and records. Changes to a private URL require reapproval. Changes to
bearer or header values at an approved route preserve approval.

**R-CLI-37** Outbound consent (D-276, D-285, [RFC 0007](../../../rfc/0007-outbound-action.md) §3).
Use R-CLI-32–34 and R-RUN-38 for recording and replay. Replay JSON reports prior consent, local publication, any
gate closure and each request's delivery summary under `historical_send` (D-291).
Live `run` and `trace` with transitive `send` require saved approval. `--allow-effects` or a missing
or changed pin fails with `VL0802` and help to run `velme allow`. Refuse an unverifiable store with
`VL0901` and `--input -` with terminal stdin with `VL0902`. Redirected stdin remains usable. Determine
trusted terminal availability at preflight and report a terminal error as `VL0805`. Follow normal
lock and synthesis handling for `--build`.

Use a separate trusted terminal for consent. Print the exact staged batch in order on a terminal
before dispatch. A batch with all pairs opted in skips the staged prompt on a terminal and uses
the unattended allowance. If a pair lacks opt-in, prompt on a terminal and refuse without one.
An immediate request uses its saved pair if present, or asks separately on a terminal. Empty batches
need no consent. Refuse an exhausted unattended allowance, a required consent without a terminal
or a failed or declined prompt with `VL0805` before DNS. Consent shows mode, invocation, encounter index,
method, public route and typed arguments, media type, byte count and complete escaped body or no body.
It also shows the resolved public path or that a private route was verified, and for a batch
whether local files are staged. Immediate consent warns that later checks cannot undo the request. Escape the full
body in a quoted, byte-counted frame with a fixed data prefix on each physical line (R-CLI-17). Flush the display
and prompt, discard queued input and accept only a fresh `y` or `yes` line of at most eight bytes within 60 seconds.
Write, flush or discard failure, EOF, timeout or another answer gives `VL0805`. If the watchdog stops first, report
`VL0603`. Use the controlling terminal under `-q` and `--json` too. Live `--offline` refuses transitive send before
evaluation. Recording live send runs is pending and requests to do so fail preflight with `VL0902`.

Live evaluated send roots report each prepared request in encounter order under `-q` and in `results[].outbound.requests`,
including on failure. Use the preview's invocation, ordinal, encounter index and safe route fields. Include mode,
operation, method, label, full typed substitutions, canonical request digest, authority and delivery state. A checked
2xx is `acknowledged`, any other checked status is `rejected`, an untrustworthy outcome after a possible write is
`unknown`, and an unsent request is `not_sent`. Include checked status for the first two and an attempt index from
zero in actual attempt order. Every evaluated send root includes staged consent in
`outbound.approval`, independently of per-request authority (D-288). Use `not_reached` when evaluation prevented
admission, `not_needed` for an empty batch after successful evaluation, `declined`, `confirmed`, `unattended`,
or `unavailable` with reason `unavailable` (no terminal), `failed` (terminal I/O), `unattended_cap`,
or `watchdog`. Only `unavailable` carries a reason. Report `results[].local_publication` separately as
`not_started`, `committed`, `rolled_back`, or `incomplete` (R-RUN-43). A cleanup failure after commit
retains `saved` and reports “Files were saved. Cleanup did not finish.” On failure mark earlier immediate attempts that reached a
checked response “already sent”. Use “delivery uncertain” and “Delivery to `{label}` is uncertain.” for `unknown`.
For `unknown` and `rejected` writes say “Check the service before running again.” Keep `Saved` lines and `saved`
entries for files published before dispatch failed.

Send trace events carry invocation path, ordinal, operation, mode, method, label, encounter index and the BLAKE3 digest
and byte length of the canonical request tuple (RFC 0007 §7). They omit the request body and substitutions.
Before a digest exists, a handler-level refusal carries only invocation path, ordinal, operation and diagnostic
code. Prepared `VL0805` events preserve the typed reason, and a stopped prepared call carries `stopped: true`
(R-RUN-37).

`run --dry-run` rejects `--build`, `--record`, `--replay` and `--live` with `VL0902`. It can read granted files
and perform ordinary GETs under saved fetch approval, using existing fetch rules and bindings. `--allow-effects`
cannot authorize preview GETs or sends. Under `--offline`, transitive `fetch` is refused before evaluation.
Verify send approval and pins and resolve credentials for the declared capabilities before evaluation. Preview needs
neither a trusted terminal nor unattended opt-ins. Only an evaluated root with transitive `send` emits
`results[].outbound_preview` in JSON or the corresponding human report. List one logical access per approved
GET or read that reached host I/O, including results the host rejected. Policy refusals before access leave no
entry. List accesses in scheduler encounter order with their operation, invocation and ordinal.

Show each screened request with the full consent presentation, including `DELETE`. The zero-based, run-wide
`encounter_index` is assigned when the request is prepared. Keep `invocation` for display and `ordinal` for the
operation within that invocation. A public route has a resolved `public_path` and `private_route_verified: false`.
A verified private route has `public_path: null` and `private_route_verified: true`. `body_bytes` counts the original
UTF-8 bytes. `DELETE` has `body: null`, `media_type: null` and `body_bytes: 0`. A JSON literal null appears as the
string `"null"`. JSON keys and strings are screened after decoding as well as screening the original body and its
percent-decoded view (D-287). The report contains at most 500 requests.

`incomplete` describes evaluation. `local_files_staged` reports whether the run staged prospective writes. At the
first prepared `request`, show it and earlier prepared requests, then stop with `VL0805` and mark the preview
incomplete. The downstream preview is unavailable. Preview never dispatches send requests, publishes files or
writes a recording (R-RUN-43).

## 6. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-CLI-01 | `velme check` on a valid file prints the five ✓ lines and exits 0; on a type error exits 1 with the `VL` code and a source caret. |
| AC-CLI-02 | `velme run --locked` with a current lock performs zero provider calls and no network I/O. |
| AC-CLI-03 | `velme run --locked` with a stale entry exits 4 with `VL0702` naming the goal, and leaves `velme.lock` unchanged. |
| AC-CLI-04 | `--arg` overrides a key from `--input`; a missing record field exits 64 with `VL0902` naming the field and expected type. |
| AC-CLI-05 | `--json` output for a failing check validates against the documented schema and contains the same message text as human mode. |
| AC-CLI-06 | Run output lists calls in source order across 100 repeated runs of a 3-way parallel goal. |
| AC-CLI-07 | `velme explain` output is byte-identical across runs and makes no provider call. |
| AC-CLI-08 | An API key present in the environment never appears in stdout, stderr, `--json`, trace or any file under `.velme/`. |
| AC-CLI-09 | An unknown key in `velme.toml` fails with `VL0902`. |
| AC-CLI-10 | `velme test` runs `examples:` items before generated inputs, for leaf and composite goals alike, and reports each failing example with given/expected/got. |
| AC-CLI-11 | `--build --locked` exits 64 as a usage error and neither builds nor runs anything. |
| AC-CLI-12 | Every `--json` snapshot test in `velme-cli` (the golden suite, R-CLI-15) validates against `docs/schemas/velme-cli-1.schema.json`, which M6b writes. |
| AC-CLI-13 | `velme run --locked` with a stale entry for the goal and a bad `--input` exits with the usage-error code (`64`), not the lock-staleness code (`4`) — R-CLI-16 precedence. |
| AC-CLI-14 | An external backend whose response body contains `\x1b]52;c;…\x07` and a U+202E override renders both visibly (e.g. `\u{1b}`) in human mode and the terminal receives no raw ESC byte; `--json` carries the same characters as `\u001b` and `\u202e` escapes, and the decoded value is unchanged. |
| AC-CLI-15 | `[artifacts] dir = "/etc"` and `replay_dir = "../outside"` each fail with `VL0902`. |
| AC-CLI-16 | Building the same project on a Windows-style and a Linux-style path layout produces byte-identical `velme.lock` `file` fields, using `/` on both. |
| AC-CLI-17 | A user-level `max_calls_per_build` ceiling below a project's `[synthesis] max_calls_per_build` makes the build stop at the ceiling, and the R-SEC-12 notice names both values. |
| AC-CLI-18 | `velme build --locked` on a project whose locked artifact was edited to break one of its examples (hash-consistent) fails with `VL0702` and the cause "no longer passes its examples", makes no provider call, and leaves `velme.lock` and the artifacts unchanged; a lock entry for a deleted goal is ignored and is no error. |
| AC-CLI-19 | `velme build --offline` with a goal that isn't fresh in the lock, and that a recheck (`runtime/32` R-ART-31) doesn't settle, fails with `VL0404` in the offline wording, for `anthropic`, `ollama`, `external`, `replay` and `scripted` alike, with no contact and no store lookup; adding `--locked` makes it `VL0702`. |
| AC-CLI-20 | `velme artifact` prints the hash, the manifest lines and the pretty IR, and with `--json` the `{artifact, manifest, ir}` result; a stale, missing or damaged artifact fails with `VL0702`, `VL0701` or `VL0703` as `run` does. |
| AC-CLI-21 | `velme gc` run from a subdirectory of a project deletes exactly the unreferenced artifact files and temp files and prints the count; with no `velme.lock` it refuses. `velme cache clean` exits 0 with no cache directory present. |
| AC-CLI-22 | An `ollama_url` or `external_url` in a project's `velme.toml`, an unknown key in the user-level file, and a wrong type or out-of-range value in either each fail with `VL0902` and the "should be … but got …" wording; an unreadable config or `external_ca_file` is `VL0901`; a user-level file is found at the R-CLI-25 location for each platform. |
| AC-CLI-23 | A model outside `allowed_models`, from the flag, `VELME_MODEL` or the project, fails with `VL0405` and is never swapped. |
| AC-CLI-24 | `--provider` on `velme check`, an unknown `--backend` value and an invalid flag value each exit 64 with `VL0902`, inside the `--json` envelope when `--json` is given; `-q` removes progress lines but not diagnostics, results or the R-SEC-12 notice. |
| AC-CLI-25 | `--color auto` colours stderr but not stdout when only stderr is a TTY, and neither with `NO_COLOR` set. |
| AC-CLI-26 | `run --json` for a composite goal has one `results[]` entry for the requested goal, with `calls[]` in source order holding `binding`, `goal` and `status`. |
| AC-CLI-27 | Invalid nested JSON domain values exit 64 with `VL0902` and a domain/path/cause before body execution on both backends; valid base JSON values, including optional `null`, pass (R-CLI-29). Tested by D4. |
| AC-CLI-28 | An invalid output domain exits 3 with `VL0504`, also in the JSON diagnostic envelope; membership budget failures keep their normal code and exit (R-CLI-29). Tested by D4. |
| AC-CLI-29 | `velme check` reports `VL0210` and exits 1 without constructing a provider for a scarce domain (R-CLI-29). Tested by D5. |
| AC-CLI-30 | `velme.toml` with `project.language = "velme/0.1"` or `"velme/0.2"` yields `VL0902`, exit 64, with help to change the setting to `velme/0.4` and rebuild the lock (amended P6d1a); `"velme/0.4"` is accepted. Newer unsupported config versions and source headers receive no downgrade help; old headers use `VL0106` (R-CLI-29, R-SYN-15). Tested by D1; the 0.3 form by P4b. |
| AC-CLI-31 | In `[effects.limits]`, a value above its ceiling, a limit below 1 byte or 1 ms after conversion (`"0ms"`), `fetch_retries = 6`, an unknown key, and a string with no unit or an unknown one (`"16MB"`) each fail with `VL0902`, exit 64, the last with help listing the units; `"16 MiB"`, `"500ms"`, `fetch_retries = 0` and bare numbers are accepted, bare numbers as bytes or seconds (R-CLI-30). |
| AC-CLI-32 | An unknown key or option value in `[effects]`, `[effects.options]` or `[effects.record]`, and a granted path with a `..` component or inside `.velme`, each fail with `VL0902`, exit 64 (R-CLI-30). |
| AC-CLI-33 | Changing any value in `[effects]`, `[effects.limits]`, `[effects.options]`, `[effects.record]` or `[effects.fetch_auth]` leaves every lock entry fresh: `velme run --locked` still runs (R-CLI-30). |
| AC-CLI-34 | `velme allow` lists the grant's hosts, directories, spelled-out wildcards, outside entries, and each limit or option that differs from its default in the largest whole unit, and records the grant's hash in `approvals.toml`; it shows the secret name, scheme, host, port, placement and any cleartext permission for each fetch binding. An absent or empty binding map preserves the old hash, a changed binding changes it and a rotated value leaves it unchanged. The next run needs no approval, while a changed grant, limit or option makes it fail with `VL0802` naming `velme allow`, and a changed `[effects.record]` does not (R-CLI-31). |
| AC-CLI-35 | `--allow-effects` lets one run of an unapproved project proceed and leaves `approvals.toml` unchanged, so the next run without it fails with `VL0802`; with a fetch binding the flag fails with `VL0802` and help to run `velme allow` (R-CLI-31). |
| AC-CLI-36 | `velme run --offline` of a goal whose call subtree declares `fetch` fails with `VL0802` ("`fetch` can't be used with `--offline`"), exit 3, before any goal runs; a goal declaring only `clock`, `random` or `read` runs under `--offline` (R-CLI-05). |
| AC-CLI-37 | Two runs with the same `--seed N` give identical `fresh_seed()` results, result and trace; the trace records the run seed (§2.1). |
| AC-CLI-38 | For a run without send grants or transitive send, `velme run --record RUN.json` writes a `velme-run/1` file for absent or empty bindings and a `velme-run/2` file with the canonical binding map for nonempty bindings. The file contains the format, goal, `execution_id`, versions, inputs, the effective effect config, record policy, `run_seed` and `now_ms` when their capabilities are declared, effect events and the outcome code with a result digest; `velme run --replay RUN.json` of either format with `full` payloads gives the same result and trace, performs no effect and writes no file. Record overflow follows the `VL0901` publication-failure path and preserves the previous record and committed outputs (R-CLI-32, R-CLI-33, D-290). |
| AC-CLI-39 | `--replay` fails with `VL0904`, exit 64, on a record with another `execution_id` or an unsupported format, and without `--live` on a record with a `digest` read or fetch payload; with `--live` it re-reads those payloads and, when one changed, fails with `VL0904` naming the first that changed; plain `--replay` applies the recorded limits, not the project's; `--live` after the project's effect config changed is `VL0904`; after validation and approval, a provably impossible live fetch event fails with `VL0904` naming its path and operation, including with `--offline`. If the entry started, `--record` writes the failure outcome when the clear fields are safe. Credential suppression preserves any existing record and already committed outputs. Live replay refuses send roots and records with send activity before approval or binding lookup. A record with only an unused send grant can repeat reads and GETs under D-272; mixed digest-only records are audit-only. Replay refuses oversized records, including a file that grows past the limit after the opened-handle size check, with `VL0904` (exit 64). Send replay JSON presents the D-291 historical summary (R-RUN-38, R-CLI-32, R-CLI-33, R-CLI-34). |
| AC-CLI-40 | A run of a goal declaring `write` prints `Saved <path>` for each file it commits and lists them in `results[].saved` under `--json`, which validates against the `velme-cli/1` schema. This holds when outbound dispatch or postcommit cleanup fails. A failure that prevents or completely rolls back publication saves and lists none. Unresolved recovery follows R-RUN-34 (R-CLI-27, R-CLI-37). |
| AC-CLI-41 | `VL0309`, `VL0310` and `VL0311` exit 1; `VL0505`, `VL0608`–`VL0612`, `VL0802`–`VL0804` exit 3, a run past any run-time-metered whole-run cap reporting `VL0611` and, under `-v`, `run limit: <key>` with the trace's `stopped_by` value (D-187); `VL0904` exits 64 (§4). |
| AC-CLI-42 | `--seed`, `--record`, `--replay`, `--live` and `--allow-effects` on `check`, `build`, `test`, `explain`, `artifact`, `gc` or `cache`, `--live` without `--replay`, `--seed`, `--record`, `--input`, `--arg` or `--build` with `--replay`, and `--allow-effects` with `--replay` but no `--live` each fail with `VL0902`, exit 64, and are never ignored (R-CLI-21). |
| AC-CLI-43 | `velme allow sub/main.velme` run from outside the project approves that file's project and `velme allow` with no FILE the current directory's; on a terminal it prints the grant and any fetch bindings before asking "Allow these effects for {root}? [y/N]", recording nothing on `n` or an empty answer and the grant's hash on `y`; with standard input not a terminal it fails with `VL0902` ("`velme allow` needs `--yes` outside a terminal") and records nothing, while `--yes` records without asking; `approvals.toml` is created in the user-level config directory, keyed by the canonical project root, with mode `0600` on Unix; `--yes` on `run` is `VL0902` (R-CLI-31, R-CLI-21). A store resolving inside the project, or an unverifiable store for a bound fetch project, is refused with `VL0901` naming the path (D-271). |
| AC-CLI-44 | Replacing a lock entry with the same signature lists the verification inputs whose answers changed, omitting unchanged answers. The build succeeds without confirmation and puts the notice in `notices[]` under `--json`. Replacing an entry with a changed signature produces no rebuild notice (R-CLI-35). |
| AC-CLI-45 | `test --mutants` implies `--locked` and accepts explicit `--locked`, `--offline` and `--backend interp`. With `--build`, `--backend wasm` or `--backend auto` it returns `VL0902`, exit 64, before reading locks or setting up a backend or provider, with the interpreter correction for both backends. Lock errors retain their ordinary codes and exits (R-CLI-36). |
| AC-CLI-46 | Human `test --mutants` shows case counts, the mutation verdicts and codes, omissions and branch coverage, including missing outcomes and the no-branch wording, also under `-q`. JSON adds both reports together on successful analysis in the documented shape, order and closed vocabularies, with pointers resolving under `/body` in the original artifact, zero coverage for a body without branch sites, and no input values, effect payloads or timings. Ordinary test output is unchanged and contains neither field (R-CLI-36). |
| AC-CLI-47 | A completed `test --mutants` with survivors exits 0; a watchdog stop exits 3 with `VL0603` alone and neither report field. Completed JSON reports match byte-for-byte at `--jobs 1` and `--jobs 4` (R-CLI-36). |
| AC-CLI-48 | `--record` targeting the user secret store, approval store, or its lock or update files fails with `VL0902` before the goal, even through a followed link, hard link or `..` alias (R-CLI-32, D-271). |
| AC-CLI-49 | A protected destination introduced during the record write is refused with `VL0901` at commit. This includes a symbolic link to the store introduced in an open directory after its ambient parent moves (R-CLI-32, D-271). |
| AC-CLI-50 | Send approval displays mixed data sources, hashes the canonical grant and opt-ins with legacy bytes preserved, refuses forged approval and origins above the user ceiling, and enforces URL pins, rotation and revocation (R-CLI-31, D-271, D-284). |
| AC-CLI-51 | Preview shows approved GETs and reads and the screened expanded destinations and bodies of prepared sends, including DELETE. Offline fetch is refused before evaluation. Preview shows the first prepared immediate request and prior requests, then reports `VL0805` and an incomplete preview. There is no send dispatch or file publication (R-CLI-37). |
| AC-CLI-52 | Live send consent shows the same full safe request as preview, warns before an immediate write and reports local files for a staged batch. A fresh terminal answer or an approved unattended allowance admits the request, and refusal stays unsent. Human and JSON reports preserve prepared encounter order, distinguish send attempt and publication outcomes, and keep saved files under quiet mode and on dispatch failure. Reports agree across job counts (R-CLI-27, R-CLI-37). |
| AC-CLI-53 | Every JSON command emits R-CLI-40 evidence per result, including failed verification and reduced-limit failures. Distinguish locked execution, actual verification and unavailable evidence. Check replay modes, all matching grants and secret exclusion. A dry-run preview exercises no send effect or send grant. |
| AC-CLI-54 | `velme test` and `velme build`, on current locks, with or without `--locked`, `--offline` and `test --build`, list each weak check once: with its kind and span in its goal's `results[].weak_checks`, and as text in `notices[]` in source order. A goal with nothing weak has an empty list. The status, exit code, lock and artifacts are unchanged, and the output validates against the schema (R-CLI-41, R-CLI-15). |
| AC-CLI-55 | Human `test`, `test --build` and `build` print each weak-check notice once, under its goal's `✓` line, and `-q` prints neither (R-CLI-41). |
| AC-CLI-56 | When their build succeeds, `run --build` and `trace --build` carry the weak-check notices and no `weak_checks` field. When it stops, `results[]` holds the build's own entries, with the field on each goal it accepted. When it succeeds and secret setup then fails, the notices are still reported, with the secrets that are set masked (R-CLI-17). Without `--build` they carry neither (R-CLI-41). |
| AC-CLI-57 | `velme test --json` with weak checks is byte-identical on a second run, for `--jobs 1` and `--jobs 4`, and on every backend (R-CLI-41, INV-3). |
| AC-CLI-58 | A failed goal has no `weak_checks` and no weak-check notice while its passing siblings keep theirs, and `test --mutants` has neither (R-CLI-41, R-CLI-36). |
| AC-CLI-59 | `test --shortcuts` implies `--locked`, accepts explicit `--locked`, `--offline`, `--backend interp`, `--goal` and `--jobs`, and writes nothing. With `--build`, `--backend wasm`, `--backend auto` or `--mutants` it returns `VL0902`, exit 64, before reading the source or the lock, with the interpreter help for both backends. A stale lock keeps its code and exit (R-CLI-42). |
| AC-CLI-60 | Human `test --shortcuts` describes each passing shortcut in words, with the first differing case or the same-answers wording, and says when none passed or none was tried and why, also under `-q`. Long values are cut there and whole in JSON. `results[].shortcuts` has the documented shape, gives a `nothing` fallback as `null`, and validates against the schema (R-CLI-42). |
| AC-CLI-61 | A completed `test --shortcuts` exits 0 whatever passes, with no `weak_checks`, `mutation` or `branch_coverage`, and is byte-identical on a second run and at `--jobs 1` and `--jobs 4`. A failing baseline leaves no result with `shortcuts`, and ordinary `test` and `--mutants` never have the field (R-CLI-42, INV-3). |
| AC-CLI-62 | A run refused by the browser Worker or by `velme run --json` gives the same diagnostics, each `VL0902` with the input path of its value: a wrong type at the top and nested, a missing and an unknown field and parameter, a Date that doesn't exist, and a value outside a Number, closed Text and record domain. Input that isn't JSON or isn't a record, and `VL0606`, have none (R-CLI-07). |
| AC-CLI-63 | `velme test` and `velme build` add `(every possible input)` and `every_input: true` for a pure goal with a check whose examples and generated inputs are all its possible inputs: under `velme/0.6`, in an older file whose stages happen to cover them, and when 64 or more examples do alone. Both are absent with one input missing, no check, an effect in the call subtree, a raw count over 256, an infinite parameter type, a failed goal, `--mutants`, `--shortcuts`, run and trace. `-q` drops the text. Running out of the report's own allowance drops both and changes nothing else. The lock and manifest are unchanged and output is the same at `--jobs 1` and `--jobs 4`. The schema accepts only `true`, only on an `ok` result with `weak_checks` (R-CLI-43). |
| AC-CLI-64 | A failed `velme test` and a failed `velme build` show the original input, then the smallest input found and an example line that parses once `...` is replaced by an answer, for a record, a nested list, `nothing` and Text with quotes and hidden characters. A failing called goal still gives an example of the tested goal. Cover a record with a JSON key, a map, a carriage return and U+0000. The line is shown at 1 024 scalar values and left out at 1 025 and when an argument holds a masked credential. JSON keeps the help already there, has no `input`, and has `shrunk` with whole values, absent when nothing smaller failed. The schema refuses an entry without `name` or `value` and a truncated one (R-CLI-44). |
