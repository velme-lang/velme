# 32 — Artifacts, Fingerprints, Lockfile & Cache

**Status:** v0.3 · **Area:** ART
**Read when:** computing a fingerprint, reading/writing an artifact or `velme.lock`, deciding whether synthesis is needed, or touching the WASM/derived caches or Coach.
**Depends on:** [SPEC](../SPEC.md), [compiler/21](../compiler/21-ir.md), [compiler/22](../compiler/22-spellbook-synthesis.md), [30-execution-vibevm](30-execution-vibevm.md)

## 1. Purpose & boundaries

An **artifact** is a verified IR goal plus the manifest that says how it was produced. Artifacts are content-addressed
and immutable (INV-8). `velme.lock` pins which artifact each goal uses, which is what makes runs reproducible even
though LLM output is not (D-12). This file owns identities, formats and staleness; producing artifacts is
[compiler/22](../compiler/22-spellbook-synthesis.md), running them is [30](30-execution-vibevm.md).

## 2. Identities (D-11, D-21)

All hashes are BLAKE3 over canonical JSON (21 R-IR-21), written `b3:<hex>`.

| Identity | Hash of | Used for |
|---|---|---|
| `signature` | goal name, param names + types, output type, declared effects (R-ART-30), every reachable record type and full domain declaration (R-ART-26) | `Call.goal_signature`; parents' keys |
| `contract_key` | normalized goal source (signature, plan per D-21, `call` bindings, checks, examples with their `given` stubs, budget) + child `signature`s + `language_version` + the compatibility units of `ir_version` and `builtins_version` (D-55, D-85) | lock staleness (§5); generated-input seed (22 §7) |
| `synthesis_key` | `contract_key` + provider `input_version` (`prompt_version` + options hash, `compiler/22` R-SYNTH-40, or the external `input_version`, R-SYNTH-40) + compiler `MAJOR.MINOR` + provider id + model id (Ollama `<model>@<digest>`, external `<backend>@<backend_version>`; `compiler/22` §3) | artifact-store lookup; replay fixture name |
| `artifact` | the canonical artifact document (§3) | store address, lock pin |
| `execution_id` | `artifact` + children's `execution_id`s in binding order (for a conditional block, every arm's lines in source order, `otherwise` last) | exact tree identity; shown as `artifact_id` in traces |

**R-ART-01** Nothing is cached, looked up or pinned by goal name alone (INV-8).
**R-ART-02** Child **signatures**, not child artifacts, enter a parent's keys (D-11): regenerating `CalculateScore`
leaves `BuildPlayerSummary`'s keys and artifact unchanged; only its `execution_id` changes.
**R-ART-22** When `velme build` changes a child's artifact, it re-runs every ancestor composite's `examples` and
`check`s against the new children, with no LLM call (D-55). An ancestor that now fails is stale and goes through
ordinary synthesis (`compiler/22`); its diagnostic names the child that changed. If recovery finds no verified
replacement after the locked artifact failed an example or check or crossed the whole-run cap (`VL0611`, D-261), the
build drops the ancestor entry in the same lock write as the rebuilt child. A watchdog stop or internal error on the
recheck fails the goal and keeps the entry (INV-3). Goals above a dropped entry are blocked and keep theirs;
`velme run` fails on them naming the goal with no entry (`VL0702`, R-ART-16, D-100). A goal whose own contract
changed and whose synthesis failed keeps its stale entry. Re-verification never performs an effect and needs no
grant: examples answer effects from their `given` stubs and generated inputs from generated results
(`compiler/22` R-SYNTH-72–74), so it keeps INV-7.
A leaf goal's lock hit is checked the same way: its examples, checks and generated inputs run again against the locked
IR with no provider call, and a leaf that fails is stale and goes through ordinary synthesis (D-100). An unchanged,
passing project still makes no provider call (AC-RDM-08). A capped leaf pin stays when recovery exhausts its retries
with `VL0611` or when the build has no provider backend (D-261). In either case the goal fails with `VL0611`.
Because every build re-verifies every locked leaf, a fully
locked build on a slow machine can stop with `VL0603` (the watchdog); the goal fails and its lock entry is kept. Under `--offline` a lock hit that fails re-verification also keeps its entry (D-106).
**R-ART-31** Recheck when only examples or checks were added (D-386). When a goal's entry is stale and its `signature` is
the current one, `velme build` works out whether the source only gained examples, checks or both at the end of their
lists. It builds the R-ART-23 document of the current goal without its last examples and checks and compares the hash
with the entry's `contract_key`. It tries leaving out one to eight of them together, the fewest first. A match proves
that nothing else the key covers changed. A child's plan and behaviour aren't covered; the verification below, with the
current children, decides those. With more than eight added, or any other change, the goal goes to ordinary synthesis. So does
one whose artifact is missing, damaged or fails an R-ART-10 check, made here against the entry's own keys.

On a match the build verifies the locked IR under the current contract with its current children: every example, check and
generated input. If it is accepted, the build stores a new artifact with the same IR and pins it. Its manifest has the
new `contract_key` and `verification`, the current `compiler_version`, and the old `provider`, `backend`,
`model_version` and `prompt_version`; `synthesis_key` is computed from them (R-ART-25). If the store would refuse to read
the new artifact back, for example because it is past the size cap (R-ART-10), the locked implementation can't be used
and ordinary synthesis follows. The goal counts as a lock hit,
and its callers are verified again as after any changed child (R-ART-22). If an example, a check or a run limit rejects
it, ordinary synthesis follows. The provider is told nothing about the recheck, and the stale entry stays if synthesis
fails (R-ART-22). A watchdog stop or an internal error fails the goal and keeps the entry. The recheck comes before the
identity step and contacts nothing, so it needs no provider and also runs under `--offline`. Wired goals never need it.
`--locked`, `run` and `test` report the entry as stale, as for any other change.

`compiler_version` names the compiler that verified and stored the artifact, which after a recheck may not be the one
that lowered the model's reply. `provider`, `model_version` and `prompt_version` name who wrote the IR; that model may
not have seen the examples and checks added since. Through any chain of rechecks the plan, calls, signature and budget
are the ones it was given. `synthesis_key` is a lookup key computed from these fields, not a claim that this synthesis
ran.
**R-ART-03** A verified artifact stays valid when only the prompt, compiler patch/minor, provider or model changes:
those enter `synthesis_key` (cache reuse) but not `contract_key` (validity). Switching models never forces
re-synthesis of a locked project.
**R-ART-04** Compiler patch versions never enter any key; `compiler_version` is recorded in the manifest only.
**R-ART-23** `contract_key` hashes `{signature, plan, calls, checks, examples, budget, language_version,
ir_compatibility, builtins_compatibility}` (D-81), the last two each version's compatibility unit — MAJOR, or
MAJOR.MINOR while MAJOR is 0 (D-85). Only under `velme/0.6` use IR `0.5` and builtins `0.6` for every goal,
including `send`. Check the stored unit against the goal (R-IR-40). Other goals retain IR `0.4`
and their effect-selected builtins (R-BLT-09, D-281), keys, locks and approvals. Only under `velme/0.6` the document
also has `declarations`: the normalized declaration (R-ART-26’s node, keys and field types included) of every record
and domain that a constructor or `decode` target in a check or a `when`/`choose` condition reaches, nested ones too, and the signature
doesn't; ordered by type name and omitted when empty (D-410). Source enters as span-free structure, so layout and comments never change it; a
quantifier variable is its nesting depth, a number literal its R-TYP-08 value, an operator or quantifier its surface
spelling, a record by its type and field names; `calls` hold each binding, callee name, callee `signature` and
arguments; a gate block holds its `form`, its arms in source order and its `otherwise` arm, each condition normalized as
checks are; a `for` binding holds its list path as written, not its item name (an argument reads the item as `item`; D-194); `examples` include each example's `given` stubs as source-ordered `{args, op, result}` normalized like literals, with `given` omitted when empty (R-ART-30, D-203);
`budget` is the effective limits, system caps included: `max_fuel`, `max_memory`, `max_goal_calls`,
`max_call_depth`, `max_list_size`, `max_output_bytes`, `max_run_fuel`, `max_run_output_bytes`, `max_recursion_depth` and `scratch_stack_bytes`
(`SCRATCH_STACK_BYTES`, which decides where `VL0610` fires) (0.3, D-181, D-182, D-185, D-188). The document is built field by field, never from a Rust
type's derived serialization, and a hard-coded golden key pins it: changing it invalidates every lock.

Only under `velme/0.6` normalize an executable map literal as an array of key/value pairs in source
order. Evaluating `{"a": 1 / 0, "b": at([1], 2)}` can expose the first failure. Normalize a finished
map value, including a pure example argument, in R-TYP-41 key order. Keep JSON in a stub’s Text
argument as that exact Text. An Instant value
uses R-TYP-45’s canonical UTC form. An Instant literal in an expression keeps its Text node (R-TYP-37).

**R-ART-26** Only under `velme/0.6` include explicit JSON keys in field declarations per R-IR-43,
including record domains. Follow map values for reachability. Hash decoded Text values so that
changing the quote delimiter alone cannot change the contract.
Under `velme/0.6` a declaration reached only through a goal's checks or `when`/`choose` conditions enters its
contract document (R-ART-23, D-410). Declarations reached through domain conditions retain the signature
reachability rules below.
For binding verification produce this signature independently of the version 2 descriptor
(runtime/33, D-409). Preserve even an explicit empty key in the field triple.

A signature includes each reachable domain's **full declaration**, not just its base or the IR's
extracted constraints. Include the name, base, ordered closed-set members or complete normalized condition AST,
and a record domain's fields with their types. Use R-ART-23's span-free HIR normalization and canonical JSON:
comments/whitespace do not count, member/field/operand order does, and Number spelling normalizes by R-TYP-08.
The signature document has members `domains`, `effects`, `goal`, `inputs`, `output`, `types` in that canonical key
order; `effects` is R-ART-30's, omitted when empty.
`domains` is an array of normalized full domain-declaration nodes in type-name order; it is omitted when no domain is
reachable, so a domain-free signature, and the keys built on it, keep their D1 values (R-ART-27, D-165). It is not the
artifact IR's extracted `domains` object. A declaration node is `{"name", "base" | "fields", "one_of" | "where"}`:
`base` is `{"t":"Number"}` or `{"t":"Text"}`; a record domain has `fields` (`[name, IRType]` pairs or, only under `velme/0.6` for an explicit JSON key, R-IR-43’s `[name, IRType, key]` tuples) and no `base`, and
its underlying record never appears in `types`; `one_of` lists the members in order; `where` is the condition's
normalized AST, which keeps the surface `is_whole` node, never its `floor` lowering. `inputs` keeps parameter declaration order as `[name, IRType]` pairs; a
domain parameter is e.g. `["age", {"t":"Domain","name":"Age"}]`, recursively under List/Optional.
`output` and record-field types use the same Domain references. Existing `goal`/`types` shapes are unchanged; `types` also includes records reached through condition constructors.
Reachability follows parameters, output, record fields, List and optional items, domain bases, and every type
named by a record constructor in a domain condition, transitively. Each declaration
appears once, in type-name order; referenced declarations are included transitively. Thus tightening even a residual
condition changes the goal signature, its contract key, and its callers' keys through child signatures. A simple
base erasure cannot preserve these keys (D-151, D-158; resolves Q-17's key question).

For R-SYNTH-65, the declaration hash is BLAKE3 of the canonical JSON object
`{"declaration": D, "dependencies": [D1, ...]}`, where `D` is that normalized full type-declaration HIR node and
`dependencies` contains its transitively referenced declarations once each, excluding itself, in type-name order,
using the same normalization; a plain-record dependency is `{"name", "fields"}`. It contains no goal source, model,
prompt, artifact, goal budget or version field. Dependencies also include types named by record constructors inside the condition and their transitive
references; collect each name once, excluding the root even if constructor references form a cycle. Thus changing
a field contract or constructor-referenced declaration changes the record domain's probe seed.

**R-ART-27** The move to language `velme/0.3`, IR `0.3`, builtins `0.3`, notation grammar `2` and CLI
`0.3.0-alpha.1` invalidates `0.2` locks once through the existing version/key checks (D-185), as the move to `0.2`
did `0.1` locks; do not accept an old pin as a fresh `0.3` artifact or silently rewrite it on `run`.
P4b re-blesses in-repo fixtures without provider calls. Subsequent unchanged `0.3` builds retain their keys and pins;
this is one coordinated compatibility break, not a separate invalidation for each effects, loops or recursion slice.

The move to IR `0.4`, builtins `0.4` and notation grammar `3` (now `4`) in release `0.4.0-alpha.1` invalidates `0.3` locks once, even while the source header remains `velme/0.3`; the stale-lock diagnostic names the IR and builtins changes. Re-bless in-repo fixtures without provider calls, and never silently upgrade a lock on `run` (D-217, R-REL-15). Text/CSV's additions entered `0.4` before its tag and invalidate no `0.4` lock (D-232); the grammar move re-keys only `synthesis_key`.

## 3. Artifact document & manifest

```json
{
  "manifest": {
    "format": "velme-artifact/1",
    "goal": "FindBadge", "kind": "leaf",
    "signature": "b3:…", "contract_key": "b3:…", "synthesis_key": "b3:…",
    "language_version": "0.3", "compiler_version": "0.3.0-alpha.1", "ir_version": "0.3",
    "builtins_version": "0.3", "prompt_version": "leaf-v1+b3:…",
    "provider": "anthropic", "model_version": "<provider-reported id>",
    "children": [],
    "verification": { "examples": 3, "generated_inputs": 61, "input_set": "b3:…", "max_fuel_observed": 412 }
  },
  "ir": { /* IR goal, 21 §2 */ }
}
```

**R-ART-28** `verification.input_set` is the fingerprint of the goal's whole input set, examples included: `b3:` and the
BLAKE3 of the canonical JSON array of strings, each string one input's canonical JSON text, in the order the inputs are
checked (`compiler/22` R-SYNTH-15, R-SYNTH-18). An example with `given` stubs contributes instead the canonical JSON
text of `{"given": […], "inputs": …}`, its stubs and its input (`compiler/22` R-SYNTH-72), each `given` element
`{"args": […], "op": "…", "result": …}` in source order (canonical JSON, D-21); an example without stubs
and a generated input keep the plain input text. `inputs` is a JSON object value, not a nested string; values use
language/11 §10's JSON mapping (records without type names, `nothing` as `null`, canonical numbers; D-203).

**R-ART-29** Every artifact manifest gains `effects`, the goal's sorted declared capabilities as in its IR
(`compiler/21` R-IR-27), omitted when empty, and keeps `"format": "velme-artifact/1"` (R-ART-24, D-173). A pure goal's
manifest is therefore unchanged in shape. The manifest's `effects` is a record, checked on load (R-ART-10), never the
authority: the runtime takes a goal's effects from its source and validated IR, never from the manifest (D-46, D-199).
**R-ART-30** Effects in keys (D-173, D-178). The sorted effect set is a signature member, `effects`, omitted when
empty (the D-165 pattern), so it enters the goal's `contract_key` and, through child signatures, its callers' keys. An
example's `given` stubs enter `contract_key` as part of `examples`. Effect config never enters any key: `[effects]`,
`[effects.limits]`, `[effects.options]` and `[effects.record]` change what a run may reach and record, never which
artifact is valid (INV-8, D-175).

**R-ART-05** The artifact document is deterministic: no timestamps, hostnames, usernames, token counts or retry
counts (those go to the local synth log, 22 R-SYNTH-23). Two machines accepting the same IR with the same compiler
version produce the same `artifact` hash; the manifest records `compiler_version`, so another compiler version gives
another hash (D-86).
**R-ART-24** `format` is `"velme-artifact/1"`, the artifact format; a manifest without it or with another value is no
artifact this build reads, and is rejected like any document that is no artifact (R-ART-10, D-86). `kind` is `leaf`,
`composite` or `wired`, the artifact's own spelling. The optional `effects` member (R-ART-29) is added within
`velme-artifact/1`.
**R-ART-06** `stdlib_version` is `builtins_version` in v0.1 — there is no separate standard library.
**R-ART-07** Wired goals (D-4) produce artifacts too, with `"provider": "compiler"` and no `model_version`, so every
goal resolves through the lock the same way.
**R-ART-21** An `external` artifact records `"provider": "external"`, the backend name as `backend`, `model_version` =
`<backend>@<backend_version>` and `prompt_version` = the external `input_version` (`compiler/22` R-SYNTH-40); an `ollama` artifact records `model_version` =
`<model>@<digest>` (D-41, D-42).
**R-ART-25** The manifest's `prompt_version` records the provider's whole `input_version` — for an LLM provider the
`prompt_version` plus the options and provider recipe identities (`compiler/22` R-SYNTH-40), including the provider
envelope, resolved generation settings, retry-turn construction and hints, not the prompt version alone — so
`synthesis_key` can be recomputed from the manifest (D-97, D-208).
**R-ART-08** `children` lists `{binding, goal, signature}` in source order, mirroring the IR `calls`.

## 4. Local store layout

```
<project>/
  velme.toml                   config (22 §8)
  velme.lock                   pins — commit
  .velme/
    artifacts/b3-<hex>.json   verified artifacts — commit (D-12)
    synth-log.jsonl           local attempt log — ignore
    tmp/                      in-progress artifact writes (R-ART-09) — ignore
```

`<project>` is the project root: the directory of the nearest `velme.toml` upward from the source file, else the file's
own directory (`tooling/40` R-CLI-20, D-82).

**R-ART-09** The store is append-only and write-once: a file is written to a temp name under `.velme/tmp/` and
atomically placed; an existing file with the same name and the same bytes is never rewritten. Write-once protects
content, not names: a regular file whose bytes don't match its name isn't that artifact, so storing the artifact
replaces it whole, atomically; anything else under the name — a link, a directory, an unreadable file — is left alone
and is `VL0901`. An artifact whose canonical JSON R-ART-10 would refuse to read back is not stored. Velme reads and
writes only regular files, never through a symbolic link: a stored file or `velme.lock` is opened without following a
link and without blocking (on Unix), then checked to be a regular file, else `VL0901`; a `.velme`, `.velme/artifacts`
or `.velme/tmp` that is a link is `VL0901` too, checked before use — best effort, since a directory swapped for a link
after that check is not caught.
**R-ART-10** Every load re-hashes the file, re-runs IR validation (21 §6, cached per hash for the process), and
cross-checks the manifest's `goal`, `signature` and `contract_key` against the lock entry and against the key computed
from current source, and its `effects` against the goal's declared effects (D-46, D-199): the manifest's claims are informational, never trusted on their own. A read stops past the
largest artifact, 1 MiB of IR (21 §7) plus 64 KiB for the manifest, and past 16 MiB for `velme.lock`; the document
nests at most 513 JSON levels, the 512 IR may nest (`MAX_JSON_DEPTH`) under the `ir` member. A hash mismatch,
a file past that size, or bytes that hash to their name but aren't the canonical JSON the store writes are
`VL0703 ArtifactCorrupt`; a missing file is `VL0701 ArtifactUnavailable`; a document of another `format` (R-ART-24), a
manifest/lock/computed mismatch or a re-validation failure makes the entry stale (R-ART-14), which `run`, `test`,
`artifact` and `--locked` report as `VL0702` (D-106). So a missing or damaged file is `VL0701`/`VL0703`, and a missing or
changed lock entry is `VL0702`; "stale" only ever means that `build` re-synthesizes, or first rechecks (R-ART-31).
**R-ART-11** Only candidates that passed the full verification pipeline (22 §6) are written. A failed or
timed-out candidate leaves no file.
**R-ART-12** Artifacts not referenced by `velme.lock` may be garbage-collected by a CLI command (tooling/40); nothing is
deleted implicitly.

## 5. `velme.lock` (D-12)

```toml
# Generated by `velme build`. Commit this file. Do not edit by hand.
version  = 1
language = "0.3"

[[goal]]
file          = "player.velme"
name          = "BuildPlayerSummary"
signature     = "b3:3a9e…"
contract_key  = "b3:77c0…"
artifact      = "b3:c41d…"

[[goal]]
file          = "player.velme"
name          = "CalculateScore"
signature     = "b3:5f1c…"
contract_key  = "b3:09ab…"
artifact      = "b3:e2f7…"
```

**R-ART-13** Entries are sorted by (`file`, `name`); the file is rewritten byte-deterministically, so an unchanged
build produces no diff.
**R-ART-14** An entry is **stale** when its `contract_key` differs from the one computed from current source, when its
artifact is missing/corrupt, or when the R-ART-10 cross-check finds the manifest's `goal`/`signature`/`contract_key`
disagreeing with the lock entry, or its `effects` with the goal's declared effects, or fails re-validation (D-46,
D-199). A missing or corrupt artifact file makes it stale for `build` only, which then re-synthesizes; everywhere else that file is `VL0701`/`VL0703` (R-ART-10). The CLI names the cause by comparing key components
("the plan changed", "`Player` gained a field", "the `effects` line changed", "built for language 0.2, file says 0.3",
"the stored artifact doesn't match its own lock entry"). The artifact records no type that only checks or `when`/`choose` conditions
name (D-410), so where R-ART-23's document holds `declarations` and nothing recorded differs, it says the contract
changed.
**R-ART-15** `velme build` re-synthesizes only stale or missing goals (post-order, 22 R-SYNTH-01), updates their entries
and prunes entries for deleted goals. A goal that is stale only because examples or checks were added is first rechecked
with its locked implementation, and re-synthesized only if that fails (R-ART-31, D-386). `--locked` performs no synthesis and fails with `VL0702 LockStale` listing every
goal whose entry is missing or changed, or whose locked artifact no longer passes its examples (re-verified as `build`
does, with nothing dropped or written), and its cause; a missing or damaged artifact file is `VL0701`/`VL0703` instead,
and entries for deleted goals are ignored (D-106). CI runs with `--locked`.
**R-ART-16** `velme run`/`velme test` never synthesize implicitly unless the user passes `--build`; by default a stale or
missing lock entry is `VL0702`, and a missing or damaged artifact file `VL0701`/`VL0703`, each with a hint to run `velme build`
(D-106). (Keeps "run" free of surprise LLM cost.)
This includes `velme run` reaching an ancestor entry dropped after a child rebuild and a capped recheck (R-ART-22,
D-261).

## 6. Reproducibility & cache tests (AC-RDM-08, AC-RDM-09)

**R-ART-17** Rebuilding with no source change makes zero provider calls (AC-RDM-08).
**R-ART-18** Same source + input + lock + seed + effect results gives the same result on any machine holding the
committed artifacts (AC-RDM-09, INV-3), with no network unless the program fetches (INV-7); a `full` run record
(`runtime/30` R-RUN-38) replays one with no network either.

## 7. Production store (Future)

Hosted services may put a hot index in Redis, artifacts and debug metadata in object storage and project/version
metadata in PostgreSQL. Redis is never the source of truth; the content address and the formats in §3 and §5 do not
change, so local and hosted stores are interchangeable.

## 8. Coach (Future)

Background optimization that proposes a better artifact for an existing goal.

```
local telemetry → slow goal detected → candidate queued → new IR synthesized
  → validate → full verification → differential equivalence → benchmark → proposed lock change
```

**R-ART-19** Optimization safety rule: a candidate is acceptable only if it has the same `contract_key` (same
signature, checks, examples), passes full verification, and produces identical outputs and outcome codes to the
current artifact on the whole verification input set. It must improve a metric (fuel, memory, artifact size) without
regressing correctness; latency alone is never enough.
**R-ART-20** Coach never hot-swaps: it proposes a lock change that the user accepts like any other diff. A/B testing,
traffic sampling, automatic promotion and rollback belong to hosted services, later.

## 9. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-ART-01 | Building a golden project twice: the second build makes zero provider calls and leaves `velme.lock` and `.velme/artifacts/` byte-identical — AC-RDM-08. |
| AC-ART-02 | Changing only `CalculateScore`'s plan and rebuilding re-synthesizes `CalculateScore` only; `BuildPlayerSummary`'s lock entry is unchanged. |
| AC-ART-03 | Changing the configured model and rebuilding with an up-to-date lock makes zero provider calls. |
| AC-ART-04 | Adding a field to `Player` marks every goal whose signature reaches `Player` stale, with a cause naming `Player`. |
| AC-ART-05 | `--locked` with one stale goal fails with `VL0702` listing it; no provider is constructed. |
| AC-ART-06 | A tampered artifact file fails with `VL0703`; a deleted one with `VL0701`. |
| AC-ART-07 | Cloning a built project to another OS and running offline gives the same result and trace — AC-RDM-09. One test process cannot show this, so a built fixture project (`velme.lock` and its artifacts) is committed with a golden trace, and CI runs `velme run --locked --offline` on it on every OS of its matrix and compares the trace, durations excluded (D-107). |
| AC-ART-08 | Artifact documents contain no timestamps, usernames or hostnames (schema test). |
| AC-ART-09 | A wired goal gets a lock entry and an artifact with `"provider": "compiler"`. |
| AC-ART-10 | Regenerating `FindBadge` so its behaviour changes, then rebuilding `BuildPlayerSummary`: `BuildPlayerSummary` is re-verified against the new `FindBadge` with no provider call; if it now fails a check, it is re-synthesized with a diagnostic naming `FindBadge` (D-55). |
| AC-ART-11 | Editing a locked goal's IR to break one of its own `examples:` while keeping a hash-consistent artifact file: `velme test --locked` fails on that example (D-46); `velme run` with the same artifact does not detect it (no example re-run). |
| AC-ART-12 | A lock entry whose `contract_key` differs from its artifact's manifest `contract_key` is stale with `VL0702`, even though the artifact file's own hash still matches (D-46). |
| AC-ART-13 | Changing a set, bound, residual predicate, field domain or constructor-referenced declaration changes the goal/callers' signature and contract keys; comments/whitespace and equivalent Number spelling do not (R-ART-26). Tested by D2. |
| AC-ART-14 | A declaration hash includes normalized full source, transitive field and condition-constructor declarations, each once and excluding itself, but no goal/model/budget; changing an unrelated goal does not change it (R-ART-26). Tested by D2. |
| AC-ART-15 | A `0.1` lock is stale under `0.2`, is never silently upgraded by run, and after the coordinated fixture re-bless two unchanged builds reuse the same keys and pins without provider calls (R-ART-27). Tested by D1. |
| AC-ART-16 | Golden signature JSON pins `domains` before `goal`, `inputs`, `output`, `types`, and omits `domains` when no domain is reachable (a domain-free signature keeps its D1 value); full normalized declarations occur once in type-name order, and parameter/field/output types retain Domain references recursively (R-ART-26). Tested by D2. |
| AC-ART-17 | A goal declaring `read` gets a manifest with `"effects": ["read"]` and `"format": "velme-artifact/1"`; a pure goal's manifest has no `effects` member (R-ART-29). |
| AC-ART-18 | Adding `effects fetch` to a child changes its signature, its `contract_key` and its parent's `contract_key`; a golden signature JSON pins `effects` between `domains` and `goal`, and a pure goal's signature has no `effects` member (R-ART-30, R-ART-26). |
| AC-ART-19 | Changing any value in `[effects]`, `[effects.limits]`, `[effects.options]` or `[effects.record]` changes no signature, `contract_key`, `synthesis_key` or lock entry, and a rebuild makes no provider call (R-ART-30). |
| AC-ART-20 | Editing an example's `given` stub value changes the goal's `contract_key`; `verification.input_set` hashes that example as `{"given": […], "inputs": …}` (for example the literal string `{"given":[{"args":["x"],"op":"read_text","result":null}],"inputs":{"p":"x"}}`) and every stub-free example and generated input as its plain input text (R-ART-30, R-ART-28). |
| AC-ART-21 | The hard-coded golden `contract_key` covers `max_run_fuel`, `max_run_output_bytes`, `max_recursion_depth` and `scratch_stack_bytes` in the budget document; changing any of these constants changes it (R-ART-23). |
| AC-ART-22 | A `0.2` lock is stale under `0.3` and is never silently upgraded by run; after the coordinated fixture re-bless two unchanged builds reuse the same keys and pins without provider calls (R-ART-27). |
| AC-ART-23 | Rebuilding a locked project whose goals declare `fetch` and `write`, with no grant and a handler that fails the test on any real I/O, re-verifies every goal from stubs and generated results, writes no file and makes no network call (R-ART-22). |
| AC-ART-24 | An LLM artifact manifest records exactly the provider's resolved `input_version`, including its envelope and retry recipe identity, and recomputing `synthesis_key` from that manifest reproduces the stored key (R-ART-25, D-208). |
| AC-ART-25 | A `0.3` lock is stale under IR and builtins `0.4` even with a `velme/0.3` header, and its diagnostic names both version changes (R-ART-27). |
| AC-ART-26 | Adding an example, a check, or both, that the locked implementation satisfies: `velme build` makes no contact with a panicking provider, needs none, and works under `--offline`. The new pin has the same IR and provenance, the new `contract_key` and `verification`, and a `synthesis_key` recomputable from its manifest. A later `--locked` build passes and the next build changes nothing (R-ART-31). |
| AC-ART-27 | An added passing example together with a changed plan, call, type, child signature or check, an edited, removed or first-inserted example, a removed check, and nine added examples are each synthesized in the ordinary way, though the locked body satisfies the new source; eight added examples are rechecked (R-ART-31). |
| AC-ART-28 | An added example the locked implementation fails is synthesized with the request a project with no lock sends. If synthesis fails or there is no provider, the stale entry stays (R-ART-31, R-ART-22). |
| AC-ART-29 | A stale goal's artifact that is missing, damaged, or whose manifest disagrees with the entry's `goal`, `signature`, `contract_key` or the declared `effects` is never rechecked. One that passes the recheck but whose new artifact is past the size cap is synthesized in the ordinary way, and its entry stays if there is no provider (R-ART-31, R-ART-10). |
| AC-ART-30 | With no header and with each 0.3–0.5 header including 0.5 `send`, compare pre-0.6 contract and synthesis keys, lock and approval bytes to goldens. Reject a mismatched stored unit for a `velme/0.6` goal (R-ART-23). |
| AC-ART-31 | Under `velme/0.6` changing a JSON key that the signature, a check, a `when`/`choose` condition or a `decode` target reaches changes the contract hash, including on a record domain and on a record nested in a `decode` target; one reached only by a check or `when`/`choose` condition leaves the signature unchanged, a check added at the end naming a new type is still an addition (R-ART-31), and a stale entry says the contract changed (D-410). Switching between equivalent quote delimiters leaves it unchanged. Pin separate normalization goldens for an explicitly keyed record-domain field and an implicit pair (R-ART-23, R-ART-26). |
| AC-ART-32 | Under `velme/0.6` reversing the pairs in the expression `{"a": 1 / 0, "b": at([1], 2)}` changes the key. Permuting the entries of `{"a":1,"b":2}` as a completed map or pure example argument preserves the key. Changing the raw Text in `post_json("d","{}",'{"a":1,"b":2}') == true` to `'{"b":2,"a":1}'` changes the key (R-ART-23). |
| AC-ART-33 | Under `velme/0.6` normalize `"2026-03-20T16:05:00+02:00"` as an Instant value to `"2026-03-20T14:05:00.000Z"`. Preserve the original Text node in an expression (R-ART-23). |
