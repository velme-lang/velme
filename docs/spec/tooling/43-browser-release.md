# 43 — Browser release

**Status:** v0.3 · **Area:** WEB
**Read when:** building, staging or publishing the browser host release, or changing its Workers, caps or size budget.
**Depends on:** [SPEC](../SPEC.md), [32-artifacts-cache](../runtime/32-artifacts-cache.md), [42-playground](42-playground.md)

## 1. Browser host release

**R-WEB-01** The P7b release manifest identifies the runtime by the SHA-256 hash of the built WASM. Use that
release id as the Worker build id. Record the compiler revision and SHA-256 digest of every release asset.
Stage and hash the production Worker entries only, listed by role in the manifest `workers` set (`build` and
`execution` share `worker.mjs`; `state` is the role-fixed `state-worker.mjs`, D-305). Keep the parity driver out of
the release. The production
Worker binds UTC, monotonic time and 53-bit entropy to browser sources. Its Inspect and Accept messages
reject parity controls with `malformed_protocol`.
Include the four checked-in pins in `tests/browser/gallery.json`: beginner `double_then_add_one` first
(`Main`, `x=4`), then professional `pricing`, `eligibility` and `csv_report`. Each pins the teaching line (`lesson`), applicable `panels`, goal, input,
source, directory lock, selected artifact closure and SHA-256 digests of all files. Before publication,
run each pinned invocation and `velme test --locked` with only that project's pinned files. A failure
blocks publication and leaves the previous release intact.
The Stage 1 state table `state-table.json` (`velme-state-table/1`, D-307) is a release asset with its digest in the
manifest, generated from the checked-in state pin `tests/browser/state.json` for `examples/playground/` (R-WEB-03).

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
before publication. The state Worker entry, state table and in-tree state binding count in that sum; the binding
and demo pane ship inside the controller, so `typescript_adapter` counts them (D-309). Report the state Worker entry
plus the binding and demo pane, built alone by `playground/vite.measure.mjs` (never deployed), separately as **Stage 1
incremental size**; above 15,000 B it fails the gate (D-305, D-309). Raising the budget needs a new decision with
its reason.

## 2. Static release and Worker confinement

**R-WEB-02** Serve the static site from the protected release origin. Revalidate the bootstrap and manifest.
Browser floor (D-312): Chrome and Edge 114+, Firefox 135+, Safari 18.4+. The live preview needs `JSON.parse` source-text
access and shows a plain "too old" status without it; Check, Run, Build and paste also work where
`navigator.userActivation` is missing, through a trusted-click fallback for consent grants.
Use immutable content-hashed site assets and serve WASM, glue and the Worker under `/releases/<release_id>/`
with immutable URLs bound to their contents (R-WEB-01). Include the compressed page controller in the runtime
total as `typescript_adapter`. Gate the other site assets separately at 108,500 B summed gzip (D-302). Verify the entire site
including Pages `_headers` before exchanging generations.

The protected, revalidated bootstrap requires browser-enforced SHA-256 subresource integrity for the
controller and any additional executable entry points (D-300). Pin the exact deployment manifest bytes
in the bootstrap and verify their digest before decoding. Check the controller digest against the manifest.
Expose all four pinned gallery entries from R-WEB-01. Validate and render each teaching line and panel list from the verified manifest.
Only the verified snapshot supplies gallery, provider and state metadata. Never refetch those fields.
The outer publication record binds the final bootstrap and site manifest digests. When provider evidence
is supplied, publish the original file as revalidated `/evidence.json` and bind its exact SHA-256 in the
record. At publication require every entry to be at most 30 days old and dated no later than publication
(R-REL-21, D-303). Neither the bootstrap nor the site manifest digest belongs
inside the site manifest. The WASM SHA-256 remains the runtime and Worker build id (R-WEB-01).
The executable site assets are exactly the controller and the lazily loaded editor chunk; any other chunk fails the
gate (D-309, Q-52).

The controller is also `window.velme`, the browser gates' test surface over the production bytes (D-310). It grants
nothing the UI does not: Build approval and a paste start spend a single-use grant that `grant()` mints only while
the page has user activation, so the click that asks mints it and the queued work spends it later; without one
they are refused with `user_activation` (shown as "Build cancelled").

Verify the exact WASM bytes transferred to each Worker. Instantiate only those bytes. URL-loaded modules
rely on protected immutable publication and the release and protocol handshake. Check the Worker and glue
source identities independently of the WASM release id. Complete both handshakes before sending any project
or IR. Refuse a mismatch and retain committed data on startup failure. A separate script fetch cannot
authenticate a Worker.

Disable SPA fallback with an inert top-level `404.html`. Apply nosniff and a revalidating catch-all policy including
unknown paths, errors and canonical HTML destinations. Detach inherited headers before replacing them for
immutable assets and Worker responses. Enforce one effective CSP and cache policy per response, at most
100 Pages rules and 2,000 characters per rule before publication.

The page uses `default-src 'none'`, same-origin scripts, styles, fonts,
images and Workers, and `'none'` for object-src, base-uri, frame-ancestors and form-action. Restrict connect-src
to the release origin until a provider tuple has release-bound evidence, adding only evidenced provider origins on the
document response (R-SEC-22, D-303). Each Worker response enforces
`default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'`.
Forbid inline, blob and data scripts and generic eval. Keep provider authority on the page. Escape controls
and render untrusted values only as text, never as markup, links, styles or trusted labels.

Use separate build and execution Workers with independent WASM instances, registries and locks. Admit one
active operation across both, with at most one pending report per instance. The Stage 1 state Worker is outside
that admission: its own lane admits one step in flight and a FIFO of at most 8 events per demo, refuses overflow
with a status line and has its own memory bound (D-306, INV-5). Enforce message, depth, project,
stack and allocation caps independently. Terminate the owner on cancellation or after 30 seconds of Check,
Run or Preview. Keep the current project, latest committed report and file snapshots in page memory. Restart
from those snapshots on a fresh submission without publishing interrupted work. Ignore stale replies by
instance, revision, request id and file generation (AC-SEC-22, RFC 0008 §6).

## Acceptance criteria

| ID | Acceptance criterion |
|---|---|
| AC-WEB-01 | G8 rejects a missing or incorrect memory maximum or stack pointer before staging. Verify the generated manifest against the release assets and the nonempty locked gallery against the tree. Missing entries, files or digests and mismatches fail the gate. Check the Worker and its manifest digest against the production source and verify the parity driver is absent. In Chromium, send each of `utc`, `seed`, `timeout`, `stress`, `progress`, `expected` and `rejectAt` separately on Inspect and Accept to the staged entry and require `malformed_protocol`. Run the pinned entry in Chromium and natively. Exercise a gallery fixture whose run and trace pass at `Main(4)` but whose example at `Main(5)` fails. Require VL0502, refused publication and a byte-identical previous release. Require exact report bytes and equal projected traces (AC-RUN-67). Missing inputs, a missing runner, a timeout or a nonzero exit fail the gate. Print the complete size table and write it as JSON beside the manifest. A gzip total above 1,750,000 B fails before publication. Publish only the verified buffers and reports. Mutating any staged asset, manifest or size report after verification must fail publication and leave the previous release byte-identical. Reject changed assets or unexpected files in the private generation. Exercise rollback on a failed fallback rename. |
