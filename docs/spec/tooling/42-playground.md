# 42 — Playground

**Status:** v0.3 · **Area:** WEB
**Read when:** building or verifying a browser host release or the playground UI.
**Depends on:** [SPEC](../SPEC.md), [32-artifacts-cache](../runtime/32-artifacts-cache.md)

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

| ID | Acceptance criterion |
|---|---|
| AC-WEB-01 | G8 rejects a missing or incorrect memory maximum or stack pointer before staging. Verify the generated manifest against the release assets and the nonempty locked gallery against the tree. Missing entries, files or digests and mismatches fail the gate. Check the Worker and its manifest digest against the production source and verify the parity driver is absent. In Chromium, send each of `utc`, `seed`, `timeout`, `stress`, `progress`, `expected` and `rejectAt` separately on Inspect and Accept to the staged entry and require `malformed_protocol`. Run the pinned entry in Chromium and natively. Exercise a gallery fixture whose run and trace pass at `Main(4)` but whose example at `Main(5)` fails. Require VL0502, refused publication and a byte-identical previous release. Require exact report bytes and equal projected traces (AC-RUN-67). Missing inputs, a missing runner, a timeout or a nonzero exit fail the gate. Print the complete size table and write it as JSON beside the manifest. A gzip total above 1,750,000 B fails before publication. Publish only the verified buffers and reports. Mutating any staged asset, manifest or size report after verification must fail publication and leave the previous release byte-identical. Reject changed assets or unexpected files in the private generation. Exercise rollback on a failed fallback rename. |
| AC-WEB-02 | Verify all four locked gallery entries (`double_then_add_one`, `pricing`, `eligibility`, `csv_report`) before publication. In Chromium select `double_then_add_one`. Reject invalid manifests, more than 20 projects, projects over 4 MiB of assets and violations of §2 admission limits before activation. Check and run the example, show 9 and display its lock and trace through scoped host data. After editing, require one automatic Check after 700 ms and discard stale results. Round-trip a fragment link and require the untrusted project to remain idle until user action. Fail on console errors or CSP violations. |
| AC-WEB-03 | In Chromium exercise manual paste authoring (R-WEB-11, R-WEB-12, R-WEB-13, D-304) on a two-goal dependency-ordered project. Require build disclosure before Copy, fresh-gesture Copy with selectable text-box fallback when clipboard access is refused, refused reply showing the screened reason with retry prompt and resume of the current goal, refusal of stale or duplicate submissions, explicit switch from direct to paste cancelling the direct build, cancellation and edit discarding any staged generation, a verified two-goal paste build publishing one generation with Lock added/changed marks and Revert, zero Fetch and zero provider-port traffic during paste, and zero console errors or CSP violations. |
| AC-WEB-04 | Lint direct store writes. Require typed per-kind events with opaque Text IDs and canonical decimal strings. Refuse unknown or malformed events before reduction. Serialize edits and completions in arrival order, discard stale and duplicate events and start a fresh epoch on reset. Replay the redacted, versioned in-memory sequence to identical state after evicting oldest whole events into a checkpoint within 1,000 events and 256 KiB including the checkpoint (RFC 0008 §7). |
| AC-WEB-05 | In Chromium open each pinned demo from the home list and require the state Worker to start only then and to end when the demo is left (R-WEB-03). Require a step to commit its next state and intents together, an editor edit to leave a step unharmed, a ninth waiting event to be refused with a visible status line while the build and execution lane is untouched, a step past 100 ms to end the Worker, drop that demo's queue, keep the committed state and apply no intents and the next event to restart from the committed state, three consecutive failures to disable the demo until the page reloads while a commit between failures keeps it enabled and leaving and reopening it keeps the count (two failures, reopen, one failure disables it), a selector queued behind another step to be refused, a reply that arrives after Start over to be discarded, and intents never to take focus from the editor. Run every check again against a variant of the shipped Stage 1 code (inside the controller, served with a manifest and bootstrap that pin the variant) that breaks the rule it names and require it to fail. Require no axe violations in either demo and no console errors or CSP violations. |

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

## 3. Playground UX

These rules fix the playground's behaviour for P7p1b, P7p2a, P7p2b and P7p4. Visual detail (spacing, colour
values, icons) is left to the build. Every panel reads host snapshots (R-WEB-02); none of these rules lets
program output or provider text supply markup, links, styles or trusted labels.

**R-WEB-04** **Layout.** At 768 px and wider the page has a top bar, an editor with file tabs on the left, one
tabbed results pane on the right (Check, Run, Trace, Lock, Preview, in that order) and a status bar. The split
between editor and pane is resizable; panes do not dock or detach. The top bar shows the project title, a
modified marker, Check, Run, Build, Share, a Reset menu, settings and a shortcuts ("?") dialog. The status bar
shows the current operation and its elapsed time, the revision the visible results belong to, and the release
id. The pane switches to Check when a check reports problems and to Run when a run starts. Below 768 px the page
is one column with a bottom tab bar (Code, Check, Run, Trace, Lock, Preview), a Run button that stays visible and
inputs of at least 16 px. Settings hold only theme (light, dark, system), font and font size.

**R-WEB-05** **Trusted frame.** Host facts (check verdicts, lock state, trace verdicts, Build disclosure and
approval) render inside one host-owned visual frame whose style no program, gallery or provider text can set.
Run output, Preview requests and pasted replies render as text outside that frame. Preview items carry a
persistent "nothing was sent" banner and no send action.

**R-WEB-06** **Editor.** CodeMirror 6, loaded lazily, with highlighting, problem underlines and gutter markers
from the current check, and no language server. Its styles must satisfy the page CSP: first a shadow root with
constructable stylesheets, else exact `style-src-elem` hashes; relaxing `style-src` needs a new decision.
Shortcuts: Ctrl/Cmd+Enter runs, Ctrl/Cmd+Shift+Enter checks, F8 and Shift+F8 move to the next and previous
problem, Escape in the results pane cancels the active operation, and Escape followed by Tab leaves the editor.
No shortcut uses a key the browser owns (reload, save, close, history). The "?" dialog lists every shortcut.
No alternative keymaps ship in v1.

**R-WEB-07** **Check and Run.** A check starts 700 ms after the last edit. A check that is running when the
text changes runs to completion; its result is discarded as stale and a check of the newest revision follows.
Run is always enabled: it cancels a running automatic check, checks the current revision and then runs it.
Each new check or run clears the previous results of its kind before showing new ones; results of an older
revision are never shown as current. A finished check shows its revision, wall-clock time and duration, and
"No problems" when it found none. Each diagnostic shows its code, severity, message and location; selecting it
moves the editor there. Run output is capped; past the cap a row states how many lines were hidden. The Run panel
holds the run input, a JSON object edited as text and prefilled from the gallery pin (`{}` for a new project);
Run uses the text current when it is pressed (an empty field means `{}`), decoded as `velme run` decodes it, and a malformed or mistyped
input refuses the run with its diagnostic and no result (D-331). Editing the input never starts a check.

**R-WEB-08** **Cancel and limits.** While an operation runs, its button becomes Cancel. Every operation ends
with a status line naming its outcome: finished, problems found, stopped by the user after N s, or stopped at
the limit. A countdown appears in the last 10 seconds of the 30-second Check, Run and Preview limit (§2) and of
the provider build deadline (RFC 0008 §4). The user cannot raise these limits. The first load shows download
progress for the runtime in bytes.

**R-WEB-09** **Gallery and reset.** A first visit opens the gallery: one card per project with its title, one
line on what it teaches and the panels it exercises, plus a secondary "Start empty". Selecting a card opens a
volatile copy (§2 limits). The first opened project shows a dismissible three-step hint (run, edit, check),
shown once per page load and never stored. The Reset menu offers "Reset this file" and "Reset project to the
gallery original"; each is undoable for 10 seconds. Switching project, opening a share link or leaving the page
while modified asks first, in the page and through `beforeunload`. Nothing about the project, its edits or
preferences is persisted in the browser (D-37, R-WEB-03).

**R-WEB-10** **Stale lock.** When an edit leaves goals without a valid lock entry, Run's refusal names those
goals and offers one action, "Build N goals", and the Lock panel marks the same goals "needs build". The action
opens the Build chooser: direct provider when a key is present and an enabled tuple exists (R-SEC-22),
otherwise paste.

**R-WEB-11** **Build disclosure.** Before the authorizing gesture the Build dialog shows the provider and model,
the goals in scope, the classes of data sent (plan, types, checks, examples), the output-token cap, the request
size, that charges are billed to the user's key by the provider with no estimate from the playground, and an
expandable read-only view of the exact request text. The key field lives in this dialog, with the notice that
the key stays in this tab's memory and goes only to the named provider on Build; "Forget key" is beside it.
Paste uses the same disclosure before the gesture that copies the prompt.

**R-WEB-12** **Build result.** A verified build publishes a complete verified generation with native lock content (R-ART-15); any failed goal publishes nothing (RFC 0008 §1). The Lock panel marks
entries added or changed against the previous lock, and "Revert to previous lock" restores that lock until the
next build or project switch. The page keeps at most one previous lock in memory for this.

**R-WEB-13** **Paste.** Paste runs in a side panel, one goal at a time, with progress ("goal 2 of 3") and three
numbered steps: Copy prompt, paste it into your assistant, paste the reply. Copy needs a fresh gesture and falls
back to a selectable text box when clipboard access is refused. A refused reply shows the screened reason and
"Copy retry prompt". Cancel, an edit or a failure discards the staged generation (RFC 0008 §4).

**R-WEB-14** **Share links (D-301).** "Copy link" encodes the volatile project (files and lock, deflate then
base64url) with the release id into the URL fragment only; an unmodified gallery project encodes only its
gallery id. The run input is project data and travels with the files (D-331); never put a key, provider reply,
run result or trace in a link. Above 8 KiB the dialog warns that
chat apps may truncate the link and offers "Download project (.zip)"; Import accepts that file. The download is a
folder `velme run --locked` runs unchanged: source, `velme.lock`, the held `.velme/artifacts/`, `input.json` and
`playground.json`; Import also accepts the earlier single `project.json`, and checks every entry path (D-332). An opened link
or import is an untrusted project under §2 admission limits: its lock is verified as any loaded lock, and
nothing checks automatically, runs or builds until the user acts. A link from another release opens with a
notice naming both releases. The disclosure states that a link carries the program into browser history and
anywhere it is pasted.

**R-WEB-15** **Accessibility.** Meet WCAG 2.2 AA. Use landmarks, ARIA tabs for the results pane and bottom bar,
one polite live region carrying only status lines, keyboard navigation of diagnostics, trace and lock rows,
visible focus, text or shape beside every colour signal, and `prefers-reduced-motion` and
`prefers-color-scheme`. The P7p1b gate runs axe with zero violations on every panel and records one VoiceOver
pass.

P7p also covers playground state ownership (R-WEB-03).

## 4. Playground state

**R-WEB-03** **State ownership.** Playground state follows D-293, D-305 and D-306 (RFC 0008 §7). Trusted facts and
every authority decision stay in host Rust and host-owned components; Velme state refers to them only through
host-minted opaque selectors (`s<decimal>`) and returns only allowlisted local intents.

- **Stage 0** (P7p3). Every store write goes through one serial dispatcher applying the pure reducer to typed
  per-kind events with opaque Text ids and canonical decimal numbers. Host tables stay host-owned and reach the
  page as read-only views. Replay runs from an in-memory, redacted, versioned log (AC-WEB-04).
- **Stage 1** (P7p4). Release-authored cart and form demos in `examples/playground/` run as pure, effect-free,
  locked goals in a dedicated role-fixed state Worker over the release runtime WASM, with no provider port and the
  Worker CSP of R-WEB-02. The state table pins each demo's source, lock and artifacts, its sema-generated record
  schema, canonical initial state, event-to-goal table, intent allowlist (kinds `focus` and `scroll`, listed
  targets, at most 4 per step) and caps (D-307). Each step is stateless and fenced by release, instance, epoch,
  revision, event and generation; the Worker refuses unpinned or effectful artifacts (`not_pinned`), state over
  64 KiB or 1,000 items per list (`invalid_state`), intents outside the allowlist (`invalid_intent`), more than
  200,000 fuel (`fuel`) and malformed frames (`malformed_protocol`), and commits next state and intents together
  or neither. Before publication the release revalidates the demos with `velme check --locked` and
  `velme test --locked` with synthesis disabled; a user's valid lock confers no state provenance.
- **Stage 1 integration** (P7p4b). The home list offers each demo from the verified state table (no second copy of
  its bytes ships). Opening one shows its pinned source in the editor and, in the Preview tab, a **live preview**: a
  host-authored pane, outside the trusted frame (R-WEB-05), that shows Velme values only as text. The live preview is
  not the dry run of D-294, which stays below it under its own heading and still sends nothing; the live preview
  runs the pinned goals of the release, not the edited source, and says so while the source is modified. The state
  Worker starts when a demo opens and ends when it is left, and starts again lazily on the next event after a
  timeout. Each demo has its own lane (D-306): one step in flight, at most 8 waiting (the ninth is refused with a
  status line) and no wait on the Check, Run or Build lane. Steps are fenced on the page epoch, a demo-scoped
  revision (restarted by Start over, never moved by editor edits) and the demo's committed generation, so a stale
  reply is discarded and an edit never discards a step. Stage 0 holds only each demo's generation, revision and
  status (`demo_activate`, `demo_step`, `demo_commit`, `demo_failed{code}`, `demo_reset`); state bytes, intents and
  the queue are host data, and the state is never parsed and re-serialised in JavaScript (display text is read from
  it, payloads are built as Velme canonical text). A step over 100 ms ends the state Worker (the handshake is not
  timed, and each start runs one untimed warm-up step per demo before the Worker takes steps), drops that demo's
  queue, keeps the committed state, applies no intents and records a timeout in the status line. The 100 ms bounds
  the page-observed round trip from post to reply; at expiry the page yields once, so a reply already queued wins
  (D-308). **Disable rule:** a failed step (timeout, Worker fault, refusal, or a commit Stage 0 does not apply,
  as `malformed_protocol`) counts one for that demo for the page load, across leaving, reopening, Start over and
  resets; only a commit of that demo sets the count to 0; the third consecutive failure disables the demo until the
  page reloads, including after it is left and reopened, so isolated timeouts on a slow device never disable it
  (D-308). Selectors are host-minted `s<decimal>` ids kept
  per demo in a table of at most 64; one names a row only for the commit it selects, is refused when it is queued
  behind another step, and `selected` renders as no selection once the rows move. Intents apply in order through a
  closed map from the allowlisted targets (`cart.add:<sku>`, `cart.line:<selector>`, `cart.total`,
  `form.field:<name>`, `form.errors`, `cart.lines`) to elements of the demo's own pane, never a query built from the
  target text; the last focus wins, and focus moves only for a trusted gesture made inside the pane while focus is
  still there (or on the page body because the control that held it was replaced), so it never leaves the editor
  (WCAG 3.2.1, 3.2.2). The pane shows each number as the state's own Velme text, and the cart's total is a field its
  goals keep, never computed by the page. The demo pane and binding ship inside the controller and count, with the
  state Worker entry, in the Stage 1 line (D-309). Latency over a fixed seeded sequence (100 warm-up and 1,000 measured events per demo) is
  measured in a dedicated headless Chromium and written beside `size.json` with the CPU model, OS family, architecture
  and Chromium, plus the first step after each of ten fresh starts (reported, never enforced, D-308); nearest-rank
  p95 above 4 ms or p99 above 8 ms fails only when `VELME_LATENCY_REFERENCE=1` names the reference machine (D-130),
  and is reported everywhere else (AC-WEB-05).

  Each live preview links to its source, tests and lock at the release tag (D-333). Each later record whose
  state Velme manages adds its own links.
