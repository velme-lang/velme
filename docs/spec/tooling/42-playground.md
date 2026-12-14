# 42 — Playground

**Status:** v0.3 · **Area:** WEB
**Read when:** building or verifying a browser host release.
**Depends on:** [SPEC](../SPEC.md), [32-artifacts-cache](../runtime/32-artifacts-cache.md)

## 1. Browser host release

**R-WEB-01** The P7b release manifest identifies the runtime by the SHA-256 hash of the built WASM. Use that
release id as the Worker build id. Record the compiler revision and SHA-256 digest of every release asset.
Include the checked-in gallery pin for `examples/beginner/double_then_add_one.velme`, its
`examples/beginner/velme.lock`, the selected `.velme` artifact closure and all their digests, and the
`Main` input `x=4`.

Measure the built WASM, browser glue, Worker entry scripts and in-tree TypeScript adapter individually with
`gzip -n -9`. Record the adapter as `absent-in-P7b` until P7p. Report each compressed byte count and their sum
as **full-runtime size, info only**. There is no size budget at this gate.

| ID | Acceptance criterion |
|---|---|
| AC-WEB-01 | G8 verifies the generated manifest against the release assets and the nonempty locked gallery against the tree. Missing entries, files or digests and mismatches fail the gate. Run the pinned entry in Chromium and natively. Require exact report bytes and equal projected traces (AC-RUN-67). Missing inputs, a missing runner, a timeout or a nonzero exit fail the gate. Print the complete size table and write it as JSON beside the manifest. |

P7p covers Pages, CSP and Worker confinement (R-WEB-02) and state (R-WEB-03).
