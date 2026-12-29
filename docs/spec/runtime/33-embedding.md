# 33 — Embedding locked pure goals

**Status:** v0.5 (RFC 0009, accepted 2026-12-18) · **Area:** EMB
**Read when:** building or verifying the shared embedding core, generated bindings or a host binding (Node, browser,
native, Svelte).
**Depends on:** [SPEC](../SPEC.md), [30-execution-vibevm](30-execution-vibevm.md), [32-artifacts-cache](32-artifacts-cache.md),
[42-playground](../tooling/42-playground.md)

## 1. Contract

A host binding loads a `velme.lock` with its source and artifacts, verifies the selected closure exactly as a locked
`velme run` does (INV-8) and runs selected pure goals in-process through `velme-runtime-core`, under the INV-5
ceilings, which a host may only lower. Effectful goals are refused, so a binding adds no authority (INV-4). The
normative design is [RFC 0009](../../../rfc/0009-embedding.md) §Design 1–9, with decisions D-323, D-328 and
D-334–D-342 and D-345–D-347 (`reference/92`).

D-346 and D-348 expose the factory, Decimal API and shared types at `@velme/runtime` and reserve `@velme/runtime/generated` for generated modules.

### API data (only under `velme/0.6`)

Use descriptor and codec version 2 (D-409). Older files retain version 1 bytes. Extend the
version 1 grammar as follows, including record-domain fields and recursively referenced map
values. Only record fields take a third member. Keep root parameters as pairs.

```text
descriptor = ["velme-bindings/2",2,path,sourceHash,lockHash,
              seq(pin),seq(root),seq(node),seq(event)]
type       = existing-type | "Instant" | ["map",key,type]
key        = "Text" | "Date"
field      = [name,type] | [name,type,jsonKey]
```

Require exact tag arity. Include the third member exactly for an explicit JSON key, even `""`.
Verify against the independently produced R-ART-26 signature. An unsupported descriptor gives
`stale_binding`.

Until P16j lands, refuse a selected signature using any of these at any depth with `unsupported_type`.
Expose a read-only host map and encode in R-TYP-41 key order. Reject malformed and repeated decoded
keys before converting to a host dictionary. `__proto__`, `$serde_json::private::Number` and
the empty string are ordinary Text keys. Use a checked string in R-TYP-45 output
form for `Instant`. TypeScript fields retain their Velme names. Use their effective JSON keys on
the wire and require every declared member, including optional fields (R-TYP-23).

### Domain values (D-336, D-346, D-351, D-353)

RFC 0009 §3's branded decimal strings describe exact decimal text on the wire, emitted as an unquoted
canonical token. The host value is the runtime `Decimal` object returned by `decimal(text)`.
Every domain exports `t_<hex>`, `c_<hex>`, `base_<hex>` and typed codecs. The `base_` prefix belongs to
generated infrastructure. A module keeps each scalar base (primitive Text or authentic Decimal) in a
private WeakMap keyed by frozen opaque values. Each record domain has a private WeakSet of immutable
records. Its accessor returns a frozen shallow field view that keeps the record's existing children
(`base_(r).child === r.child`). Loads share identities only within the same generated module.

A record constructor accepts a plain structural field bag at its outer level (`c_<hex>({ ...fields })`).
The view can also serve as the field bag to construct a different record domain explicitly.
Constructors check representation and require an authentic value of the declared domain at every nested
nominal position, including inside lists and optional values. Accessors and encoders require authentic values.
Standalone decoding creates fresh identities from canonical base bytes. None of these operations carries
trust or proves membership. Ordered Text choices remain descriptor data. Each call uses R-RUN-26–28
for entry and output membership. General events accept a constrained record as state when the returned
state has the identical nominal type. Stage 1 retains its plain record subset.

Under D-338 a TypeScript failure result has `ok: false` and a `failure` discriminated by `kind`. A host failure
carries a literal `reason`. A language failure carries ordered `diagnostics` with the native JSON fields `code`,
`message`, `severity`, `file`, `span`, `labels`, `notes` and optional `help` and `input` (R-CLI-07). A generated
validation diagnostic instead carries `code` (`VL0902`), `message` and a value `path` rooted at `$`, with dotted fields
and bracketed zero-based indices.

JavaScript has no incremental own-key API, so enumeration precedes accounting for host values whose keys
the caller already holds in host memory. The runtime charges the key count before any per-key work.
Use intrinsic typed-array byte lengths and buffers, and admit collection counts before inspecting items,
reading arrays by bounded own indices from their own length descriptor without invoking caller iterators.

| Failure kind | Fields |
|---|---|
| `refused` | Native diagnostics or reason `busy`, `cancelled`, `disposed`, `unsupported_type`, `malformed_frame` or `invalid_input`. Only generated typed validation (`invalid_input`) and standalone frame decoding (`malformed_frame`) may attach a value diagnostic. Host failures carry no invented language code. |
| `limit` | Native diagnostics or reason `deadline` or `resource_limit`. A stopped call (`VL0611`) includes its stopped `trace`. |
| `runtime_error` | Native diagnostics or reason `transport`. |
| `stale_binding` | `identities.expected` holds the supplied digest and `identities.actual` the verified digest. No language code, host reason or program handle. |

### Operation evidence (D-347, D-349, D-350, D-352)

Every load and call result, success or failure, carries `trust`. A call carries the six-field object of
tooling/40 R-CLI-40. A load carries an array of those objects in requested root order, even for one root.
Before root selection, every host checks the supplied snapshot against `snapshot_bytes`, the individual
section limits and the message and live-memory limits. A failure at this step carries one unavailable
observation regardless of the requested root count.
Root selection becomes available only when the host admits the requested root count and reserves the
minimum ordered unavailable-evidence reply within both `message_bytes` and `live_bytes`, including space
for the host to construct the observations if the worker retires. A load that fails before selection
carries one unavailable observation. After selection, every failed load, including a policy rejection,
carries one per requested root in order. An unavailable observation has all six fields null.

Native, Node and browser hosts return unavailable observations for
busy or disposed handles and whenever the host retires a load or call through cancellation, disposal,
a host deadline or worker retirement, even after admission. Preserve admitted evidence for deterministic
execution failures and language watchdog diagnostics, subject to the membership rule in R-CLI-40.
Reserve a compact call failure with the established evidence. If the complete reply exceeds the
negotiated limits or generated output conversion exhausts its budget, return `resource_limit` with
that evidence. A load whose full failure exceeds the reply limit uses the compact `resource_limit`
reply with the unavailable observations reserved at selection.
Pure admission and calls
report false for example reruns and direct validation, the manifest compiler version and empty effect and
grant arrays. Effective limits include `snapshot_bytes`, `message_bytes`, `live_bytes`, `frames`, `load_ms`,
`max_run_fuel`, `max_run_output_bytes`, `run_ms`, `max_goal_calls`, and the root's `max_fuel` and `max_memory` (bytes) after
source and host reductions. Constructors and standalone codecs have no trust field.

### Svelte adapter (D-328, D-342, D-389)

The private in-tree `@velme/svelte` adapter exposes a readable snapshot, asynchronous typed per-kind submission with a
cancellable result, and disposal. Components receive no writer, goal selector, Worker handle or canonical
bytes. Each host owns loading, workers, fences, commit policy, recovery, rendering, intents and pending and
failure status. The host supplies immutable nested values for the initial snapshot and every commit.
The store freezes the root.

Each subscription receives the current snapshot immediately and one per commit, including equal values.
Finish a delivery in registration order before publishing a reentrant commit. Report subscriber errors
and continue. Skip registrations removed before their turn. A new registration receives the current
snapshot once even when added during delivery.

The port accepts every event kind in the adapter's input type. It must never commit synchronously inside
`submit`. The adapter throws back to the port on such a commit and publishes nothing for it. A synchronous
submission error rejects the returned result and leaves cancellation harmless. Each submission exposes a
fresh promise and a cancellation function that returns nothing. Forward cancellation at most once, only
while the result is pending and the adapter is live. The port ties cancellation to that request alone.

Disposal ends publication and disconnects once. Even if disconnect throws, the port must be asked to
settle every outstanding submission exactly once. Later submissions resolve with the port's disposed
outcome without calling the program.

## 2. Acceptance criteria

| Id | Slice | Observable test |
|---|---|---|
| AC-EMB-01 | P9c | Load a pure root beside an unrelated effectful goal. Refuse a declared effect at the root, in a descendant, in a skipped arm and behind an empty loop. No host operation occurs and no partial handle escapes. |
| AC-EMB-02 | P9c | Remove a lock entry or artifact, corrupt bytes, swap a child, mismatch a manifest, change format and fail IR revalidation. Assert an unknown root precedes a malformed lock. Combine missing artifact A, stale B and a shared child. Check primary and ordered secondary diagnostics once each. Keep AC-ART-11/12 behavior. Mutating caller buffers cannot change an admitted result. |
| AC-EMB-03 | P9c | Run §5's nonempty native, Node and browser corpus and compare canonical successes, failures and projected traces. Include simultaneous wave errors and a run cap that suppresses them. Verify native message, span, notes and help, pure-only guidance, stopped trace without partial results and separate watchdog expiry. |
| AC-EMB-04 | P9c | Exercise just-under, at and over §4 limits with reduced ceilings. Reject host raises, busy calls, cycles and oversized decimals before encoding. Accept a host cap above a tighter child budget. Distinguish static and metered stops. Mutate queued data and verify snapshot isolation. Repeated calls have fresh meters and bounded live bytes. Test timeout, cancellation, duplicate dispose and a late reply. |
| AC-EMB-05 | P9c | Reuse both Stage 1 demos unchanged. Compare the seeded steps and CLI subset in §8. Pin frame bytes including the empty-object payload and release string. Test each resource failure separately for `fuel`, including invocation errors without a stop flag. Exercise every refusal, bad fence, timeout and restart. Verify no state or intent publication on failure. |
| AC-EMB-06 | P9d | Generate twice in clean directories and compare bytes. Reproduce both §6 vectors including the predicate hash. Test UTF-8 sorting while preserving deliberately nonalphabetical roots, parameters, record fields and `oneOf` members. Include a shared domain once and a constructor-only dependency. Omit a child-only record while retaining the child pin. Type-check valid records, goal inputs and per-kind payloads. Reject wrong nominal types, unknown kinds, missing and surplus payloads and attempts to dispatch by name. |
| AC-EMB-07 | P9d | Round-trip exact decimals above JS safe integer precision, negative zero, nested lists, records, Unicode and leap dates. Reject lossy decimals, bad dates, lone surrogates, duplicate, extra and missing keys. Check `9007199254740993.5`, exact exponents, `1e-29`, 2⁹⁶−1 and 2⁹⁶, removable fractional zeros beyond scale 28, JS numbers passed through casts and noncanonical raw frames against native. |
| AC-EMB-08 | P9d | Independently change a valid lock, child pin, field order, domain, entry selection, event mapping, payload and codec version. Change the golden predicate to `value >= 19` and require both digests to change. Old bindings fail before invocation. Regenerate and succeed for supported types. Broken pins still fail admission. A compiler minor or patch change alone preserves identity. |
| AC-EMB-09 | P9d | P9d refused optional and domain types in selected signatures. Under D-351, P9e1 admits optionals recursively and P9e2 admits domains without widening them. Retain their descriptor shapes, including a shared domain and its constructor-only dependency. Admit a primitive root with an unsupported type confined to an unselected child's record. Verify the child pin and omit its private types. The Stage 1 projection stays byte-identical. |
| AC-EMB-10 | P9e | Round-trip present and null optional values in records and lists. Reject omitted nullable fields, undefined and null for a required value. Keep AC-TYP-11/12 distinct across input and source. |
| AC-EMB-11 | P9e | Compare ordered Text choices, scalar predicates, cross-field domains and nested optional items across hosts. Round-trip two distinct Text domains with identical members and two Number domains with identical predicates through nested optional values. Assert base-only wire bytes, native membership charges, first path, cause, no body on invalid input and no own check on invalid output. |
| AC-EMB-12 | P9e | Exhaust fuel and memory during entry input validation, then separately in root and child bodies and output validation. Compare native counters and errors. Budget failures remain limits and never become non-membership. |
| AC-EMB-13 | P9c/P9e | Run the same domain-bearing goal directly and as a child. Compare native and embedded fuel and memory counters for each path at exactly sufficient fuel and one unit below. Include `nothing`, repeated paths and domain-free branches. Reject invalid internal source literals at load in P9c. |
| AC-EMB-14 | P9d | With unchanged source and lock, independently remap an event to a same-signature selected root. Old bindings give `stale_binding`. Map to an unselected reachable child and require `refused`. Neither exposes methods or executes a body. |
| AC-EMB-15 | P9d/P9e | Generate and execute bindings for casing collisions, `Dispose`, `constructor`, `__proto__`, user-defined `Entry` and same-shaped nominal records. Reject forged brands and inherited slots. Round-trip quotes, line breaks and executable-looking strings as inert data in fields, predicates and event names. In P9e reject cross-domain substitutions, copies and casts for both AC-EMB-11 pairs at access and encoding, including nested optional values. |
| AC-EMB-16 | P9d | Compare native, Node and Chromium trust for successful and failed loads and calls. Check ordered roots, reduced failed-call limits, busy, disposed, cancelled, deadline and pre-admission refusals and absence from constructors and codecs. |
| AC-EMB-17 | P15a | Check the readable and submission surface, immediate frozen snapshots, equal and reentrant commits, subscriber errors and unsubscription during delivery. Cancel one submission. Dispose twice with work outstanding, deliver a late commit and submit again. Require one disconnect and settlement through the port, no later publication and no later program call. |
| AC-EMB-18 | P15b | Regenerate the workshop’s roots-only bindings twice and compare with the committed bytes. Type-check the host actions and reject incomplete drafts, unknown kinds and non-Text answers. Compare canonical registrations for both routes, validation errors, skipped answers, Back and StartOver against independent expectations on the locked CLI and through generated goals in Node and Chromium (D-389). |
| AC-EMB-19 | P15c | Build the workshop twice from one staged runtime. Require identical files, a complete digest and size manifest, one runtime copy, separate inclusive gzip limits and enforced page and Worker policies. If a form module fails to load or the form fails to mount, show the load failure and offer a page reload. Refuse changed snapshot or WASM bytes before loading and a bad lock, missing artifact, changed roots or stale bindings before calling. Check both routes in Chromium, field errors, Back and Start over. Ignore overlapping steps, let Start over replace pending work, fence late replies and commit only bounded valid states. Keep typed text on failure and resume from the last commit with no replay, no storage and no answers in any request. Recovery may refetch only the versioned `pure-worker.mjs` and `velme_web.js`, never the snapshot, bindings or WASM (D-389). |
| AC-EMB-20 | P15d | Complete both workshop routes by keyboard in Chromium. Check accessible names, groups, errors, focus, light and dark contrast and phone layouts at 390 and 320 px. Hold replies across repeated input and Start over, including during startup. Recover from a stopped load and a silent call at the 2,000 ms deadline. Require each check to catch its own fault in a rebuilt page (D-389). |
| AC-EMB-21 | P16j | Under `velme/0.6` inspect the versioned descriptor and round-trip read-only nested maps, `__proto__` and `""` in key order. Reject duplicate and malformed Date keys. Check `["velme-bindings/2",2,…]`, recursive `["map","Date",["map","Text","Instant"]]` and `$serde_json::private::Number` as data. Reject a decoded duplicate before conversion. Reject an unsupported descriptor as `stale_binding`. Compare older version 1 bytes unchanged. |
| AC-EMB-22 | P16j | Under `velme/0.6` bind `likes as "+1"` as `likes` and transmit `+1`. Check canonical millisecond UTC strings and reject noncanonical host Instants. For a record with `x as "X": Text?` reject `{}` in binding validation (`invalid_input`, `VL0902`) and accept `{x: null}` on the host, encoded as `{"X":null}`. Verify field pairs and explicit-key triples including `""` on a record domain against an independent signature. Reject wrong arity and a changed key with unchanged source and lock. |
