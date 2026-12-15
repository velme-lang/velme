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
`gzip -n -9`. Report each compressed byte count and their sum
as **full-runtime size** with its budget. The sum must not exceed 1,750,000 B (D-299); a larger sum fails the gate
before publication. Raising the budget needs a new decision with its reason.

| ID | Acceptance criterion |
|---|---|
| AC-WEB-01 | G8 rejects a missing or incorrect memory maximum or stack pointer before staging. Verify the generated manifest against the release assets and the nonempty locked gallery against the tree. Missing entries, files or digests and mismatches fail the gate. Check the Worker and its manifest digest against the production source and verify the parity driver is absent. In Chromium, send each of `utc`, `seed`, `timeout`, `stress`, `progress`, `expected` and `rejectAt` separately on Inspect and Accept to the staged entry and require `malformed_protocol`. Run the pinned entry in Chromium and natively. Exercise a gallery fixture whose run and trace pass at `Main(4)` but whose example at `Main(5)` fails. Require VL0502, refused publication and a byte-identical previous release. Require exact report bytes and equal projected traces (AC-RUN-67). Missing inputs, a missing runner, a timeout or a nonzero exit fail the gate. Print the complete size table and write it as JSON beside the manifest. A gzip total above 1,750,000 B fails before publication. Publish only the verified buffers and reports. Mutating any staged asset, manifest or size report after verification must fail publication and leave the previous release byte-identical. Reject changed assets or unexpected files in the private generation. Exercise rollback on a failed fallback rename. |

## 2. Static release and Worker confinement

**R-WEB-02** Serve the static site from the protected release origin. Revalidate the bootstrap and manifest.
Use immutable content-hashed site assets and serve WASM, glue and the Worker under `/releases/<release_id>/`
with immutable URLs bound to their contents (R-WEB-01). Include the compressed page controller in the runtime
total as `typescript_adapter`. Report other site bytes separately for information only. Verify the entire site
including Pages `_headers` before exchanging generations.

The protected, revalidated bootstrap requires browser-enforced SHA-256 subresource integrity for the
controller and any additional executable entry points (D-300). Pin the exact deployment manifest bytes
in the bootstrap and verify their digest before decoding. Check the controller digest against the manifest.
Only the verified snapshot supplies gallery, provider and state metadata. Never refetch those fields.
The outer publication record binds the final bootstrap and site manifest digests. Neither digest belongs
inside the site manifest. The WASM SHA-256 remains the runtime and Worker build id (R-WEB-01).

Verify the exact WASM bytes transferred to each Worker. Instantiate only those bytes. URL-loaded modules
rely on protected immutable publication and the release and protocol handshake. Check the Worker and glue
source identities independently of the WASM release id. Complete both handshakes before sending any project
or IR. Refuse a mismatch and retain committed data on startup failure. A separate script fetch cannot
authenticate a Worker.

Disable SPA fallback with an inert top-level `404.html`. Apply a revalidating catch-all policy including
unknown paths, errors and canonical HTML destinations. Detach inherited headers before replacing them for
immutable assets and Worker responses. Enforce one effective CSP and cache policy per response, at most
100 Pages rules and 2,000 characters per rule before publication.

The page uses `default-src 'none'`, same-origin scripts, styles, fonts,
images and Workers, and `'none'` for object-src, base-uri, frame-ancestors and form-action. Restrict connect-src
to the release origin until a provider tuple has evidence (R-SEC-22). Each Worker response enforces
`default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'`.
Forbid inline, blob and data scripts and generic eval. Keep provider authority on the page. Escape controls
and render untrusted values only as text, never as markup, links, styles or trusted labels.

Use separate build and execution Workers with independent WASM instances, registries and locks. Admit one
active operation across both, with at most one pending report per instance. Enforce message, depth, project,
stack and allocation caps independently. Terminate the owner on cancellation or after 30 seconds of Check,
Run or Preview. Keep the current project, latest committed report and file snapshots in page memory. Restart
from those snapshots on a fresh submission without publishing interrupted work. Ignore stale replies by
instance, revision, request id and file generation (AC-SEC-22, RFC 0008 §6).

P7p also covers playground state ownership (R-WEB-03).
