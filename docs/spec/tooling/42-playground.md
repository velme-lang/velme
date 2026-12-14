# 42 — Playground

**Status:** v0.3 · **Area:** WEB
**Read when:** building or verifying a browser host release.
**Depends on:** [SPEC](../SPEC.md), [32-artifacts-cache](../runtime/32-artifacts-cache.md)

## 1. Browser host release

**R-WEB-01** The P7b release manifest identifies the runtime by the SHA-256 hash of the built WASM. Use that
release id as the Worker build id. Record the compiler revision and SHA-256 digest of every release asset.
Stage and hash the production Worker entry only. Keep the parity driver out of the release. The production
Worker binds UTC, monotonic time and 53-bit entropy to browser sources. Its Inspect and Accept messages
reject parity controls with `malformed_protocol`.
Include the checked-in gallery pin for `examples/beginner/double_then_add_one.velme`, its
`examples/beginner/velme.lock`, the selected `.velme` artifact closure and all their digests, and the
`Main` input `x=4`. Before publication, run `velme test --locked` on the pinned source with that lock and
artifact closure. A failure blocks publication and leaves the previous release intact.

Build the parity, production and portable-graph WASM targets in separate Cargo target directories.
Before staging the production module, check its memory maximum against the linker limit of 128 MiB
(2,048 WASM pages) and its initial stack pointer against the stack size of 2 MiB.

Write the WASM, glue and Worker from the verified buffers served to Chromium into a private generation.
Re-hash both the staged assets and the generation against the original manifest. Check the exact bytes
of the manifest and size report in both directories. Refuse publication on a mismatch and leave the
previous release intact. Rename the verified generation into `target/browser-release`. When replacing
an existing release, use atomic directory exchange on Linux and Apple platforms. Elsewhere, move the
previous release aside and restore it if the final rename fails.

Measure the built WASM, browser glue, Worker entry scripts and in-tree TypeScript adapter individually with
`gzip -n -9`. Record the adapter as `absent-in-P7b` until P7p. Report each compressed byte count and their sum
as **full-runtime size** with its budget. The sum must not exceed 1,750,000 B (D-299); a larger sum fails the gate
before publication. Raising the budget needs a new decision with its reason.

| ID | Acceptance criterion |
|---|---|
| AC-WEB-01 | G8 rejects a missing or incorrect memory maximum or stack pointer before staging. Verify the generated manifest against the release assets and the nonempty locked gallery against the tree. Missing entries, files or digests and mismatches fail the gate. Check the Worker and its manifest digest against the production source and verify the parity driver is absent. In Chromium, send each of `utc`, `seed`, `timeout`, `stress`, `progress`, `expected` and `rejectAt` separately on Inspect and Accept to the staged entry and require `malformed_protocol`. Run the pinned entry in Chromium and natively. Exercise a gallery fixture whose run and trace pass at `Main(4)` but whose example at `Main(5)` fails. Require VL0502, refused publication and a byte-identical previous release. Require exact report bytes and equal projected traces (AC-RUN-67). Missing inputs, a missing runner, a timeout or a nonzero exit fail the gate. Print the complete size table and write it as JSON beside the manifest. A gzip total above 1,750,000 B fails before publication. Publish only the verified buffers and reports. Mutating any staged asset, manifest or size report after verification must fail publication and leave the previous release byte-identical. Reject changed assets or unexpected files in the private generation. Exercise rollback on a failed fallback rename. |

P7p covers Pages, CSP and Worker confinement (R-WEB-02) and state (R-WEB-03).
