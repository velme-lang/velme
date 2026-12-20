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
| AC-EMB-09 | P9d | Refuse unsupported optional or domain types in selected signatures without widening them. Retain their descriptor shapes, including a shared domain and its constructor-only dependency. Admit a primitive root with an unsupported type confined to an unselected child's record. Verify the child pin and omit its private types. The Stage 1 projection stays byte-identical. |
| AC-EMB-10 | P9e | Round-trip present and null optional values in records and lists. Reject omitted nullable fields, undefined and null for a required value. Keep AC-TYP-11/12 distinct across input and source. |
| AC-EMB-11 | P9e | Compare ordered Text choices, scalar predicates, cross-field domains and nested optional items across hosts. Round-trip two distinct Text domains with identical members and two Number domains with identical predicates through nested optional values. Assert base-only wire bytes, native membership charges, first path, cause, no body on invalid input and no own check on invalid output. |
| AC-EMB-12 | P9e | Exhaust fuel and memory during entry input validation, then separately in root and child bodies and output validation. Compare native counters and errors. Budget failures remain limits and never become non-membership. |
| AC-EMB-13 | P9c/P9e | Run the same domain-bearing goal directly and as a child. Compare native and embedded fuel and memory counters for each path at exactly sufficient fuel and one unit below. Include `nothing`, repeated paths and domain-free branches. Reject invalid internal source literals at load in P9c. |
| AC-EMB-14 | P9d | With unchanged source and lock, independently remap an event to a same-signature selected root. Old bindings give `stale_binding`. Map to an unselected reachable child and require `refused`. Neither exposes methods or executes a body. |
| AC-EMB-15 | P9d/P9e | Generate and execute bindings for casing collisions, `Dispose`, `constructor`, `__proto__`, user-defined `Entry` and same-shaped nominal records. Reject forged brands and inherited slots. Round-trip quotes, line breaks and executable-looking strings as inert data in fields, predicates and event names. In P9e reject cross-domain substitutions, copies and casts for both AC-EMB-11 pairs at access and encoding, including nested optional values. |
