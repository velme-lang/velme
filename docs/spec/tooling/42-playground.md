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
| AC-WEB-06 | In Chromium verify the pinned shell handshake. Refuse a demo handshake and an unpinned or effectful closure. Inject a forged shell table at shell restart during Build and separately during execution, each with an active demo. Require shell refusal only, normal completion in the other lanes, no provider port attached to the shell and zero shell provider traffic. Require shell progress during Build, demo timeout and demo exit, and other lanes to survive shell termination. Hold one step, queue eight, visibly refuse the ninth waiting event and drain in order. Vary each fence field alone and require no stale commit. Stall initial and restart handshakes with empty and full queues. Check the startup deadline, overflow, settlement, failure counts and ignored late readiness. Exclude shell entries from the gallery and demos. |
| AC-WEB-07 | Subscribe twice and submit reentrantly. Require the initial snapshot and exactly one immutable snapshot per commit in the same order for both subscribers. Hold a shell reply across an edit. Require synchronous host dispatch to return with the revision advanced and the old result invalidated. Deliver the old completion before releasing the shell and require no stale result. Cancel a waiting submission and then, in a separate run, the active one. Require only the survivor to commit once despite late replies and timers. Refused validation or host commit, duplicate delivery and disposal during evaluation publish nothing for the affected work and execute no intents. Reject direct writes and dispatch bypasses in lint fixtures. |
| AC-WEB-08 | Shadow redacted sessions and seeded sequences under a shared outcome schedule. Require equal admissions, terminal outcomes, state (including unchanged fields), ordered intents, refusals and replay after each event. Exercise duplicate, stale, reordered and reentrant events, reset mid-step, overflow, cancellation, timeout, Worker fault and restart. An injected timeout retains both comparison records while live TypeScript proceeds. An unexpected timeout fails parity. At each replay cap evict two counted failures, then cross the disable threshold after a non-counting refusal. Compare recovery state through fallback and further eviction. Require mutants changing one field, admitting a forbidden intent, skipping a fence or publishing twice each to fail. On every compiler, binding, lock or runtime change run the full retained locked corpus. Fail on a missing corpus, omitted case or missing current run evidence for any case. |
| AC-WEB-09 | In shadow compare admitted field changes at the domain boundaries and across all 36 Settings combinations with `reduceSettings`, the pinned Worker goal and native locked execution. Require identical records and zero intents. At validated admission require both paths to refuse malformed input (including size `"016"`) before reduction or goal invocation. At host reset require both to preserve committed settings and discard outstanding changes without a reset goal. Compare Worker bytes with 1,000 seeded native steps and 100 of those with `velme run --locked --json` (D-307). |
| AC-WEB-10 | Fuzz the Stage 3 validator before cutover. Under a test-only panel policy accept permitted local focus and scroll in order up to the count limit. Reject unknown, excessive, stale and cross-panel intents, trusted styling and consent targets. Append a forbidden intent to a valid prefix within the count limit. Require atomic refusal with the previous record, no publication or applied prefix and untouched trusted controls. Under the production Settings policy accept the empty list and refuse every nonempty list, including the positive controls. |
| AC-WEB-11 | In Chromium after cutover hold a Settings reply across `gallery` and separately across `open`, requiring one commit each. Require rapid changes to distinct fields to survive an edit, reset to retain committed settings and discard late work, and timeout or fault to keep prior settings with visible recovery and restart from their bytes. Verify the disable threshold across resets and a commit breaking the streak. On a third refused commit with eight waiting changes, settle all eight as superseded without fallback. Reach disablement also by startup failures alone. Require announced fallback only on a new action. Check, Run and Build stay usable. Verify release links, no persistence and defaults on reload. Fail shipment on missing shell evidence or exceeded size, reference latency or resource limits. |
| AC-WEB-12 | In shadow compare the TypeScript split clamp with native and Worker results for every whole percentage from 0 through 100 starting at 30, 55 and 70. After cutover require live drag and keyboard preview, one submission per gesture, overlapping gestures in order, rollback to the last commit on refusal or fault and reset retaining the committed split. Check cancellation, focus loss, suspension and disposal, editor and Check availability, isolated failure streaks and fallback on a new action only. Reject missing Layout evidence. |
| AC-WEB-13 | In shadow compare all 36 tab selections (6 stored tabs by 6 choices) with the TypeScript reducer, native and Worker results. After cutover hold a selection's reply across each host-required move of R-WEB-04, with the selection made before the move and after it. Require the later action to show and one commit per selection. Require display, focus and ARIA state before the reply, one submission per held key, and return on refusal, fault and overflow with one notice and without losing focus, to the newest selection still waiting when there is one. When a fault stops another record's change and a waiting tab, require both facts in the announcement. Check that a tab action cancels a queued Run's move even when its selection fails, silent reset, phone Code during an automatic check, and no Code beside active paste consent on a phone, including a page narrowed during it and a diagnostic jump. Require isolated failure streaks and fallback on a new action only. Reject missing Panel evidence. |
| AC-WEB-14 | In shadow compare the boundary selectors (`s0`, `s9`, `s10`, the largest u64), their repeats and a seeded sequence with the TypeScript reducer, native and Worker results. Refuse every malformed selector on both sides, and a table that lists payloads for this event or drops the catalog of another. After cutover hold a selection's reply across an edit, a new check, a verified build, a lock revert, a reset, `gallery` and `open`, and require no highlight, no editor movement and no counted failure. Require the highlight, editor and status line before the reply, one submission per held key, and F8 going on after a click and after a failure. Require return on refusal, fault and overflow with one notice and without losing focus, to the newest selection still waiting when there is one. When a fault stops several records' changes, require the announcement to name each. Show no Build problem of another revision or project. Require isolated failure streaks and fallback on a new action only. Reject missing Selection evidence. |
| AC-WEB-15 | Require R-WEB-16's signature to be equal for a project that is unlocked, locked, stale or missing its artifacts, or whose lock is malformed, and absent after a source or config error. Cover each type kind, a goal without parameters, source order against names that sort otherwise, and purity through a child, a `choose` arm and a loop body. Require `null`, with the rest of the report as it would be, when it doesn't fit, and a report for conditions near the source limit. `velme check --json` keeps its bytes. In Chromium require it from the production Worker. |
| AC-WEB-16 | In Chromium fill the form for each kind of R-WEB-17 by keyboard and require the exact JSON text it sends. Round-trip that text through the JSON view. Keep JSON the form can't show, with its reason and unchanged bytes. Require text that isn't a number to keep its field beside its refusal. Require an unset required value to be left out, `null` distinct from empty Text and a number's token kept. Require a record and a row the form creates to hold each optional field as `null`, clearing "no value" and then the field to keep `null` until a value is entered, and JSON that already lacks an optional field to keep its bytes. Paste CSV with reordered columns, and refuse an unknown, a missing and a repeated column by name with nothing changed. Show each refusal beside the field its input path names and in the results. Require the form after selecting a gallery card with no other action, no check after opening a link or an import, and the JSON with its reason for a source error, a missing goal and a `null` signature, the input text unchanged throughout (D-379). |
| AC-WEB-17 | In Chromium open an app link of a project built in the page. Require one check and no run until Run is pressed, the host's statements in the trusted frame, the form and the result in the labelled area outside it, and no key, input or result sent. Refuse a missing goal, a goal with an effect in its call tree, an unlocked or stale one, and a failed check, each without a form and with "See how it works". Offer the link only where R-WEB-18 allows it. |
| AC-WEB-18 | Require a link of a project built in the page to open in a fresh page with no key and run to the same result, and one of an edited gallery project to carry its artifacts. Require an older link without artifacts to open. Refuse a malformed, repeated or oversized artifact entry, and require a check to report a changed artifact of a current goal as `VL0703`. Require an app link to round-trip its goal, project and artifacts byte for byte, and to be refused when any one character is changed or it is cut. Require a link, an app link and an import whose `id` the gallery lacks to open, run and be shared again without a gallery link. Refuse an `id` with an empty, `.` or `..` part. Require a link of either kind to keep a run goal that isn't the gallery's, and never to start a live preview. Require the Lock panel to call an opened link's or import's goal locked and not tested until a build in the page. Require `locked` to equal the goals whose artifacts Run loads for a project that is unlocked, partly locked, stale, missing an artifact, or has a damaged one, through a child, a `choose` arm and a loop body, `null` before the signature when it doesn't fit, and `velme check --json` to keep its bytes. Require the app link offered only as R-WEB-18 allows, each refusal with its reason, and the offer to follow the project while the dialog is open. |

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
between editor and pane is resizable. Panes do not dock or detach. Preview the divider locally from the displayed
position until pointer release or key-up. Pointer cancellation, lost capture and blur also submit once. While
another gesture or submission is pending, keep the latest preview. When idle show the latest committed split,
including after overflow, refusal, supersession or failure. Reset, page suspension and disposal abandon the active
gesture without submitting (D-364). The top bar shows the project title, a
modified marker, Check, Run, Build, Share, a Reset menu, settings and a shortcuts ("?") dialog. The status bar
shows the current operation and its elapsed time, the revision the visible results belong to, and the release
id. Below 768 px the page
is one column with a bottom tab bar (Code, Check, Run, Trace, Lock, Preview), a Run button that stays visible and
inputs of at least 16 px. Settings hold only theme (light, dark, system), font and font size.

Keep the user's selected tab (initially Check) separate from the latest host requirement (D-366). The later action
wins. Show the tab of a click or navigation key at once and submit it once to the locked `Panel` record (R-WEB-03).
Arrows count from the visible tab. Preview each tab while a key is held and submit only the last, at key-up or blur.
Give each requirement an increasing id, which keeps counting across reset. A selection carries the id it was made
under. Its commit always updates the selected tab and clears the requirement unless a newer one exists. A new
requirement drops the local preview in the same dispatch. Clicking the stored tab submits nothing, unless a
requirement covers it or a selection is pending.

If the latest selection is refused, fails, is superseded or overflows the queue, return to the newest selection
still waiting, which stays the preview, or without one to the panel that would otherwise show. Announce once
"Panel wasn't changed. Your previous panel is open again." If one fault stopped another record's change too, that
message comes first in the same announcement. A waiting selection that commits never moves the pane to an older
choice. An unsuccessful selection that a newer action replaced never moves the pane or announces. Reset, page
suspension and disposal abandon the preview and a held key silently.

Only the following actions set the requirement, synchronously:

- Open, gallery and reset require Code. The gallery shows no project pane. Opening a live demo then requires Preview.
- Starting Run requires Run once per press, at the first preflight. Restarting the preflight after an edit and
  handing off to execution leave the pane alone.
  A tab action while Run is queued cancels only that press's panel move, at the action and even if its
  selection later fails.
- A check reporting problems requires Check, except that an automatic check never moves the user off Code,
  including Code selected but not yet committed.
- A verified build requires Lock.
- On a phone, starting Paste from Code or with a selection pending requires Lock. Jumping to a diagnostic
  requires Code.

At 768 px and wider display Code as Check without changing either value. Tab selection, roving focus, panel
labels and navigation follow the visible tab. If a host move or a return removes or hides the focused control,
focus the newly visible tab. Otherwise leave focus alone. A diagnostic jump focuses the editor at the problem (R-WEB-15).
Only an active paste build replaces the tabs and pane with the host's paste panel. Below 768 px it hides Code
whatever the selection or requirement, also when the page narrows during the build, and a diagnostic jump then does
nothing: it sets no requirement and moves no focus. When the build ends the rules above decide the panel again. No
tab value, committed or previewed, grants authority or decides whether the paste panel shows.

**R-WEB-05** **Trusted frame.** Host facts (check verdicts, lock state, trace verdicts, Build disclosure and
approval) render inside one host-owned visual frame whose style no program, gallery or provider text can set.
Run output, Preview requests and pasted replies render as text outside that frame. Preview items carry a
persistent "nothing was sent" banner and no send action.

**R-WEB-06** **Editor.** CodeMirror 6, loaded lazily, with highlighting, problem underlines and gutter markers
from the current check, and no language server. Its styles must satisfy the page CSP: first a shadow root with
constructable stylesheets, else exact `style-src-elem` hashes; relaxing `style-src` needs a new decision.
Shortcuts: Ctrl/Cmd+Enter runs, Ctrl/Cmd+Shift+Enter checks, F8 and Shift+F8 move to the next and previous
problem of the current check, Escape in the results pane cancels the active operation, and Escape followed by Tab
leaves the editor. No shortcut uses a key the browser owns (reload, save, close, history). The "?" dialog lists every
shortcut. No alternative keymaps ship in v1.

F8 goes on from the row the editor last reached and wraps around. From a row of another list, or after the list
changed, it starts at the first problem and Shift+F8 at the last. A held key moves at each repeat and selects its
last row once, at key-up or window blur. An edit, a new check, a reset or suspending the page ends the hold without
selecting. F8 never waits for a selection to commit, and goes on from the same place after one fails (D-368).

**R-WEB-07** **Check and Run.** A check starts 700 ms after the last edit. A check that is running when the
text changes runs to completion; its result is discarded as stale and a check of the newest revision follows.
Run is always enabled: it cancels a running automatic check, checks the current revision and then runs it.
Each new check or run clears the previous results of its kind before showing new ones; results of an older
revision are never shown as current. A finished check shows its revision, wall-clock time and duration, and
"No problems" when it found none. Each diagnostic shows its code, severity, message and location; selecting it
moves the editor there and highlights its row, in one selection shared by the Check, Run, Preview and Build lists.
If a selection fails, the highlight returns to the previous row and one notice says so: "The highlighted problem
wasn't changed. The editor stays where it is." (R-WEB-03).
A diagnostic with no place in the open file (no span, D-111's no-place span, or another file) is text without a
location: it can't be selected, has no mark in the editor, and F8 and the count skip it. An edit, a newer report of
the same list, a published build, a lock revert, a reset and a project switch retire a row at once. Editing the input
retires Run and Preview rows only. Build problems show only while that build is current (D-368). Run output is capped;
past the cap a row states how many lines were hidden. The Run panel holds the run input, a JSON object edited as text
and prefilled from the gallery pin (`{}` for a new project); Run uses the text current when it is pressed (an empty
field means `{}`), decoded as `velme run` decodes it, and a malformed or mistyped input refuses the run with its
diagnostic and no result (D-331). Editing the input never starts a check.

**R-WEB-08** **Cancel and limits.** While an operation runs, its button becomes Cancel. Every operation ends
with a status line naming its outcome: finished, problems found, stopped by the user after N s, or stopped at
the limit. A countdown appears in the last 10 seconds of the 30-second Check, Run and Preview limit (§2) and of
the provider build deadline (RFC 0008 §4). The user cannot raise these limits. The first load shows download
progress for the runtime in bytes.

**R-WEB-09** **Gallery and reset.** A first visit opens the gallery: one card per project with its title, one
line on what it teaches and the panels it exercises, plus a secondary "Start empty". Selecting a card opens a
volatile copy (§2 limits) and starts one check, so the form shows at once (D-379). The first opened project shows a dismissible three-step hint (run, edit, check),
shown once per page load and never stored. The Reset menu offers "Reset this file" and "Reset project to the
gallery original" or, for a project the gallery doesn't have, "Reset project to how it was opened"; each is undoable for 10 seconds. Switching project, opening a share link or leaving the page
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

**R-WEB-14** **Share links (D-301, D-376, D-380).** "Copy link" encodes the volatile project into the URL fragment only,
as `#project=` and the base64url (no padding) of the raw-deflated UTF-8 JSON object

`{"release", "id", "source", "lock", "input", "goal", "artifacts"}`

- `release`, `id`, `source` and `lock` are required strings, and `input`, `goal` and `artifacts` are optional. The JSON is
  at most 4 MiB before compression, and the reader stops inflating there. A reader ignores a member it doesn't know, so a
  member that changes what the program does needs a new prefix.
- `artifacts` is a list of `["b3:<64 hex>", text]` pairs in key order: each artifact the page holds whose key occurs in the
  lock text, once. One it doesn't hold is left out, and a check or Run then reports `VL0701`. The Worker uses an artifact
  only after its load checks pass (R-ART-10, INV-8). One that nothing loads has no effect. An entry that isn't such a
  pair, repeats a key or has a text over 1,114,112 UTF-8 bytes refuses the link. With the member, only the link's
  artifacts are used. A link without it is an older one and opens with the gallery project's own artifacts.
- `goal` is the run goal. Without it the gallery project's goal is used, or `Main` when there is none.
- `id` is the source's path, and its last part is the `file` of the lock's entries. A link or import whose `id` this
  release's gallery doesn't have still opens: its own files are then the original that Reset returns to, and `velme.lock`
  is beside the source. An `id` that isn't a valid source path ending in `.velme` refuses it. Only an unmodified project
  that this release's gallery has, with its own run goal, encodes as its gallery id alone.

The run input is project data and travels with the files (D-331); never put a key, provider reply, run result or trace in a
link. Above 8 KiB the dialog warns that chat apps may truncate the link and offers "Download project (.zip)"; Import accepts
that file. The download is a folder `velme run --locked` runs unchanged: source, `velme.lock`, the held `.velme/artifacts/`,
`input.json` and `playground.json` with the `release`, `id` and `goal`; Import reads `goal` as in a link, also accepts the
earlier single `project.json`, and checks every entry path (D-332). An opened link or import is an untrusted project under §2 admission limits: its lock is verified as any loaded
lock, and nothing checks automatically, runs or builds until the user acts, except the one check of an app link (R-WEB-18).
An opened `#project=` or `#app=` link or an import never starts a live preview, whatever its `id`. A link from another
release opens with a notice naming both releases. The app view names neither: one that can't run says it was made with
another version of Velme, and "See how it works" shows the notice (R-WEB-18). The disclosure states that a link carries the program and the values now
in the run input into browser history and anywhere it is pasted.

The hashes prove that a shared project's source, lock and artifacts belong together, not that a goal passes its examples
(D-46). For an opened link or import, the page calls a goal "locked", never "verified", "tested" or "checked by Velme",
until a build in this page has verified it. `id`, `goal` and `release` are the author's claims: the trusted frame never
presents the project as a gallery project or as Velme's.

**R-WEB-15** **Accessibility.** Meet WCAG 2.2 AA. Use landmarks, ARIA tabs for the results pane and bottom bar,
one polite live region carrying only status lines, keyboard navigation of diagnostics, trace and lock rows,
visible focus, text or shape beside every colour signal, and `prefers-reduced-motion` and
`prefers-color-scheme`. The selected diagnostic has a side bar and `aria-current="true"`, and scrolls into view
without taking focus. A polite status line says "Problem 2 of 5: " and the message as escaped plain text on one line,
cut at 200 characters, once per click or key release, and drops it with the selection. When a new report removes the
focused row and the panel stays, focus moves to the visible tab (D-368). The P7p1b gate runs axe with zero violations
on every panel and records one VoiceOver pass.

**R-WEB-16** **Signature (D-375).** The Worker's check report carries the signature of every goal whenever the
program analyses without errors, whether its lock is absent, stale, malformed or failing. An error in the source or
the config leaves the member out. It belongs to the check's revision like the rest of the report. It is display data and never
authority: only the Worker's decoder decides at Run what an input may be. The optional top-level member is

`"signature": {"goals": [[name, [[parameter, TYPE], …], TYPE, pure], …], "types": [NODE, …]}`

- `TYPE` is the binding descriptor's (RFC 0009 §6): a name such as `"Number"`, `["ref", name]`, `["list", TYPE]` or
  `["optional", TYPE]`. Goals, parameters and fields are in source order.
- `NODE` is `[name, "record", [[field, TYPE], …]]`, `[name, "oneOf", [member, …]]` with members in declaration
  order, or `[name, "where", base, condition]`. `base` is `TYPE` or `["record", fields]`, and `condition` is the source
  text, where the descriptor has a hash. Nodes are in name order, each type once, so the size is linear in the source.
- `pure` is true only when neither the goal nor any goal it can call, in any arm or loop body, declares an effect.

The signature shares the report's working memory, charged before it is built. When it doesn't fit, the member is `null`
and the rest of the report arrives as it would without it, so `null` means too big and an absent member means an error.
`velme check --json` never has the member. Condition text and `oneOf` members are untrusted: they can hold comments,
newlines and bidi controls. Render them, like every name, as text through the page's `safe()`, which escapes the
characters R-CLI-17 lists (R-WEB-02).

**R-WEB-17** **Form (D-331, D-375).** The Run panel shows the run goal's input as a form made from its signature
(R-WEB-16), with the JSON text one switch away. The JSON text is always the value sent. The form only edits it.
JSON the form can't show without losing something (malformed, a duplicate or unknown field, a value of another type)
stays as JSON with the reason. One exception: a JSON string where a `Number` belongs is shown in that field as its text,
so a refused `abc` keeps its field with the refusal beside it. The JSON keeps the string until that field is edited. The
form never drops or rewrites a value silently.

The form needs the signature of a current check (D-379). Selecting a gallery card starts one check. An opened share link,
one that only names a gallery project included, or an import checks nothing (R-WEB-14): the panel shows the JSON text and
"Check to show the form". While the source or config has an error, the run goal is missing or the signature is `null`, the
panel shows the JSON text with the reason. None of these changes the input text.

| Type | Control |
|---|---|
| `Number` | A text field. Its exact token is sent, never through a JavaScript number. Text that isn't a JSON number is sent as a JSON string, so the decoder refuses it. |
| `Text` | A text field, which can be read from a UTF-8 file under the run input's size cap. A closed set is a list in declaration order. |
| `Boolean` | Yes and No, neither preselected. |
| `Date` | A picker and Today, which fills in the browser's local date as a value. |
| `T?` | `T`'s control, which can also be "no value" (`null`), distinct from empty Text. |
| record | A group of its fields in order. |
| `List` of flat records | A table. It also takes pasted or opened CSV whose header names the fields. An unknown, missing or repeated column is refused by name and changes nothing. |
| `List` of scalars | A table of one column. |

Anything nested deeper is a JSON field for that value alone. A `where` type has its base's control and shows its
condition. Conditions and closed-set members are untrusted text, shown through `safe()` (R-WEB-16), and the member sent
is the exact one. A required value left unset is left out of the JSON, so the decoder names it. A record or a table row
the form creates starts each optional field as "no value" (`null`), an optional value stays `null` after "no value" is
cleared until one is entered, a cleared optional `Number`, `Date` or closed set is `null`, and JSON that already lacks
an optional value keeps its bytes. A refused Run shows each diagnostic beside the field its input path names (R-CLI-07)
as well as in the results. Labels are the source names, under R-WEB-15.

**R-WEB-18** **App link (D-375, D-376).** An app link names one goal of a shared project. It is offered only when that
goal and everything it calls is pure and locked. It opens only the form, Run and the result. The host's statements, that
the app runs in this browser, that nothing is sent and that Velme didn't write it, stay in the trusted frame of
R-WEB-05. The form and the result are in a separate labelled area outside that frame, so the program's text never sits
in the host's voice. A list of flat records is a table, a record of scalars a list of its fields, Text is shown escaped with a
download of the exact value, any other single value is shown as its text (`No value` for a missing one), and anything else
is JSON. A table shows at most 200 rows, and Text or JSON at most 200 lines, with the number hidden. Opening one does one check, to verify the lock and get the signature. That is the one exception to
R-WEB-14. It never builds, and runs only when Run is pressed. A failed check, a missing goal or one that isn't pure and
locked shows a refusal and "See how it works", which opens the project, and never a form.

An app link is `#app=` and the base64url of the raw deflate of the same object as R-WEB-14's followed by the CRC-32 (as in
ZIP) of those deflated bytes, four bytes, least significant first. `goal` and `artifacts` are required. The page refuses the
link before inflating it when the base64url isn't canonical (no padding, zero unused bits) or the CRC-32 differs, so no
single changed character opens. The checksum detects accidents, not forgery: a link's author can write anything, so the
opened project is untrusted as in R-WEB-14. The link always carries the whole project, a gallery project's too.

"Copy app link" is in the Share dialog beside "Copy link", for the run goal. It is offered only while the project has a
check of its current source and lock whose status is `ok`, whose `locked` has the goal and whose signature marks it pure.
Otherwise the dialog says why: check first, the check failed, the run goal is missing, build first, the goal has effects, or
the project is too big. Sharing never starts a check; a Check button stands beside the first reason. The 4 MiB cap and the
8 KiB warning apply to each link.

An app link runs only while the language, IR and built-ins versions its artifacts were built for are current (R-ART-27).
After that it opens to the refusal. When the link's `release` isn't the page's, the refusal says "This app was made with
another version of Velme and needs to be built again." The dialog says "This link may stop running after a Velme update."

`"locked": [goal, …]` is a second optional browser-only member of the check report, present exactly when `signature` is, in
source order: the goals whose pin and artifact, and those of every goal they can call, in any arm or loop body, passed in
this check every test Run's load makes (R-ART-10). A check with status `ok` doesn't prove that a goal is locked, since it
skips a goal whose pin is absent or stale. `locked` says nothing about memory: a check frees each artifact and Run keeps the
whole call tree, so Run can still stop at the browser's limit (R-WEB-08). An absent or malformed lock gives `[]`. It is
charged like the signature. When both don't fit, `locked` is `null` and the signature stays. When the signature alone
doesn't fit, both are `null`. Like the signature it is display data, never authority: Run loads and verifies again.
`velme check --json` never has it.

P7p also covers playground state ownership (R-WEB-03).

## 4. Playground state

**R-WEB-03** **State ownership.** Playground state follows D-293, D-305–309 and D-326–330 (RFC 0008 §7). Trusted facts and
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

  Each live preview links to its source, tests and lock at the release tag (D-333). The Settings record
  links to its source, tests and lock from the Settings panel (D-333).
  Layout, Panel and Selection have no in-app link (D-372). The project site's playground source page lists their source,
  tests and lock.

- **Stage 2** (D-326). There is no tutorial or gallery filter to migrate. Either feature, if added, still requires
  shadow parity against its TypeScript reducer on a corpus and generated events before replacement.

### Stage 3 shell lane (R-WEB-03, P10–P11c)

**Ownership.** The first shell record is `Settings` (`theme`, `font`, `size`, D-326). The second is
`Layout` (`split`, D-364). The third is `Panel` (`selected`, D-366). The fourth is
`Selection` (`row`, D-368). All four use the same table, Worker and FIFO. Their locked pure goals admit no intents,
including persistence. All live only in page memory (R-WEB-09, D-329). Persistence would need a separately
approved preferences schema with retention and deletion rules under D-37 and an amendment to R-WEB-09. A persisted replay log is a separate open question (Q-51). The settings panel links to the program's
source, tests and lock at the release tag (D-333). Shell programs never appear in the gallery or demo list.

**Worker** (D-323, D-327, S5, S8). After mount start a dedicated, independently terminable shell Worker over
the release interpreter with the Worker CSP of R-WEB-02, no network and no provider port. Keep the host usable
during startup. Pin the shell entry and a separate shell program table in the verified release. Require the shell
role, release, instance and table digest in its own handshake. Apply the D-307 pin, schema, initial state, event
table, intent policy and cap checks to the shell table. Revalidate and test the entire locked pure closure
before publication as for Stage 1. Refuse a swapped role, table, binding or closure before taking events.
Only the host's fixed table maps a typed kind to a goal. No user lock or edited source grants shell provenance.
Shell startup, queue, memory, cancellation and termination are independent of demo activation, exit and faults
and of the execution and build lane (AC-WEB-06).

**Startup** (D-360, D-363). Bound each start and restart to 30 seconds from initiation through pin checks,
handshake and warm-up. After checking identity and before readiness, run one untimed step per enabled record
on its canonical initial state. Do not arm the 100 ms watchdog or consume a submission sequence. Validate and
discard the reply without committing, publishing, logging or settling a submission. A fault, refusal or invalid
reply fails the start. While starting, admit up to eight waiting events under the same FIFO and overflow
rule as below. Post none until ready. On expiry or startup error invalidate the attempt, terminate any instance,
settle all waiting events as superseded and count one startup failure per enabled shell record, even with no
submission. No event counts again for that failure. Report unavailability and use the recovery rule below.
After startup failure only a new submission for an enabled record starts another attempt. Ignore late readiness
and expired attempts' timers. A host-aborted start does not count as a failure.

**Order and fences** (D-355). Stage 0 `dispatch` stays synchronous (D-327). Editor input, pointer capture,
focus, invalidation, host-required panel changes and operation control never wait on a goal. Admit validated
events in dispatcher order, one evaluation in flight for the shell, at most eight waiting in one FIFO. Refuse
the ninth waiting event with visible status. Never merge discrete actions. At the head, take the record's
latest committed canonical bytes, including any preceding commit. Each stateless step echoes release, Worker
instance, shell epoch, record identity, committed record generation and event sequence. Match all six to the
outstanding step and current host state before committing. A commit advances only its record's generation.
A record that names project results binds them through its host-minted selector, checked when it is submitted and
each time it is drawn, never in the step fence (D-368). An edit invalidates affected results synchronously and
leaves settings alone. Discard duplicates and late replies. The shell epoch survives `gallery` and `open` even as the
Stage 0 epoch advances. Keep queued and active shell changes across both and dispatch a valid commit under the current
Stage 0 epoch. Reset advances both epochs synchronously, supersedes queued and outstanding old work and preserves
committed settings, split, selected tab and selected row (P7p3 reading, D-356). The Code requirement covers the tab
without a goal (R-WEB-04, D-366). The row then names nothing (D-368). Suspending the page supersedes shell work like a
reset, without a Stage 0 reset and without counting a failure.

**Settings events** (D-356). Admit one typed field change (`set_theme`, `set_font` or `set_size`).
Never fill omitted fields from the displayed store. Change only that field on the committed record at the
head of the queue. For the Stage 0 `reduceSettings` oracle and host fallback, construct the complete `settings`
event at that point. Accept only `system`/`light`/`dark`, `monospace`/`Menlo`/`Courier` and canonical decimal
`16`/`18`/`20`/`24` respectively. Start at `system`, `monospace`, `16`. Project reset leaves all three intact.

**Layout event** (D-364). Start at 55. Admit `set_split` with a whole percentage from 0 through 100.
The goal clamps to 30 through 70. The host independently rejects any other successor. Retain the Stage 0
`split` reducer as the shadow oracle and host fallback.

**Panel event** (D-366). Start at `Check`. Admit `set_panel` with one of `Code`, `Check`, `Run`, `Trace`, `Lock` or
`Preview`. The goal stores that tab. The host independently rejects any other successor. The submission also carries
the requirement id of R-WEB-04, which stays in the host and never reaches the goal. `gallery` and `open` keep pending
selections, which commit underneath the new requirement. Retain the Stage 0 `select` reducer as the shadow oracle
and host fallback. The page alone announces an unsuccessful selection, since only it knows which action was the latest.

**Selection event** (D-368). Start at the empty text, which selects nothing. Admit `select_row` with `s` and a
canonical decimal u64 (`s0`, no leading zero, sign, space or other digit script). This grammar, checked in Rust and
in TypeScript, replaces the payload catalog for this event alone. Refuse a table that lists payloads for it or
that drops the catalog of any other event. Only the warm-up step sends the empty text. The goal stores the
selector. The host independently rejects any other successor. Which row comes next is the host's to decide.

The page moves the editor, the highlight and the status line at once and submits once, checking that the selector
names a row then and again each time it draws it. Retiring a row leaves a step in flight alone: an edit, a new
report, a published build, a lock revert, `gallery` and `open` let it commit, and its selector then shows nothing,
moves nothing and counts no failure. Reset and suspension supersede it silently like any other step. If the
latest selection fails while its row is live, the highlight returns to the newest selection still waiting, else
to the committed row, with one notice. The editor and F8 stay where they are. If its row is gone there is no
notice, but a real fault still counts. An older failure moves nothing. Retain the Stage 0 `select_row` reducer as
the shadow oracle and host fallback.

**Selected row** (D-368). When it stores a report the host mints one range of selectors for the rows with a place,
from a counter that never repeats in a page load, and binds the range to its list (`check`, `run`, `preview` or
`build`), epoch, report and revision. A selector names a row only while Stage 0 names that report. A forged,
malformed or retired one names nothing. Restarting a Worker, changing tab and suspending the page retire nothing.
Stage 0 stores the committed selector in `row` and may hold a retired one. Choosing the committed row again moves the
editor and submits nothing, unless another selection is still waiting. Nothing that starts, cancels, approves or
publishes work reads the row, its preview or its range (S1, S3, INV-4).

**Publication** (D-328, S7, AC-WEB-07). The in-tree Svelte adapter exposes asynchronous per-kind submission
and a derived readable store typed from the locked program. Keep canonical bytes in the host. Supply each
subscriber an immutable current snapshot immediately and one per successful record commit, including an
unchanged value. Finish notifying subscribers in order before publishing a reentrant submission. No public
writer or arbitrary goal selection. Pending and failure status are separate host data.

Before any publication the host checks the fence, canonical encoding, types, permitted field changes, caps
and the entire ordered intent list against the owning panel's closed policy (kind, count, exact local target
and ownership). Recheck ownership immediately before use. Accept state and intents together in one synchronous
Stage 0 commit. Only the host renders and applies accepted intents, once in order. A refusal, stale reply,
cancellation or failed commit publishes no record and applies no intents. Trusted styling, facts, consent and
operation controls remain host-only (S1–S4, AC-WEB-10).

**Cancellation** (D-361). Settle each submission exactly once. Cancelling a waiting submission
removes just that entry, including during startup. Cancelling the active step invalidates its fence and disarms
its watchdog before terminating the instance. Settle only that submission as cancelled. Retain all other
entries in FIFO order and restart immediately for surviving work. Ignore replies and timer callbacks for
retired attempts or steps. Disposal supersedes all unsettled work, releases resources and ends publication.

**Recovery** (D-327). A step timeout or Worker fault terminates that instance. Settle its waiting queue as
superseded (D-357). Restart on the next request from each record's committed canonical bytes.
Never retry the failed event or run its intents. Name the affected record in a learner-readable message (“Settings weren’t changed. Your
previous settings are still active.”) and keep a structured failure code. A commit clears the message only if it was
submitted after the failure, and choosing the tab or row already stored removes only that record's part (D-368).
Charge a step timeout, Worker fault, refused step or refused commit only to the in-flight record. Startup failures
follow the separate rule above. Overflow, cancellation and supersession do not count. Resets and restarts preserve the
count.
Only a successful Velme commit of that record clears it. At three consecutive failures disable that record's
Velme path until reload and announce the host fallback (D-357).
Before draining the queue, remove and settle all waiting submissions for the disabled record as superseded,
even on a refused commit. Disablement alone leaves other records' work in order. Never pass pending work to
fallback. Only a new explicit action may use it. Keep essential tabs, editing, cancellation, warnings and
trusted panels usable throughout. For tabs the threshold takes precedence: a tab shows at once and can be selected
again after each failure, and works without the Worker from the first action after the third failure (D-357).

**Replay** (AC-WEB-04). Extend the versioned, redacted Stage 0 log in dispatcher order (D-358).
Log record id, event sequence, program identity (release and shell table digest) and terminal outcome. Log a
startup failure by attempt and affected record even without an event. A commit carries the allowlisted
projection. Only a Velme commit clears its record's streak. Distinguish host fallback commits, which leave
the record disabled. Count startup failure, step timeout, Worker fault, step refusal and commit refusal once
each. Admission refusal (including overflow), cancellation and supersession never count. Log no candidate data
on failure. Replay applies commits in publication order and reproduces failure streaks and disablement from
outcomes without running goals, timers or intents. Advance each record's projection, program identity, streak
and disabled flag alongside lifecycle state when evicting oldest whole entries. Replay and checkpoint both
the selected tab, the host requirement and its id (D-366). A panel commit's projection is the tab and the id
it was made under. An automatic check's completion records whether the page showed Code, counting an uncommitted
selection. It affects only the host requirement. Replay and checkpoint the selected row, and project a Selection
commit, as its selector alone, never as diagnostic text (D-368).
Refuse a log of another version. The one in-memory log, checkpoint included, stays within 1,000 events and 256 KiB. No
persistence, export or analytics.

**Shadow and cutover** (D-326, AC-WEB-08–14). Until cutover only TypeScript drives the UI. Compare the same
validated starting record and normalized sequence against the locked goal after every event. Keep both
comparison records, status and intents separate from live TypeScript publication.

The harness supplies both paths the same recorded or seeded schedule of admissions and terminal outcomes
(D-362). Check actual admission and completion against the schedule independently. Inject external
failures at the scheduled boundary on both paths. Apply `reduceSettings` to the comparison record only on a
scheduled successful field commit. On timeout, for example, both comparison records keep their prior value
and count the failure even if live TypeScript accepted the edit. Never use an unexpected Worker failure to
adjust the oracle. Fail on any unscheduled refusal, failure, missing commit or extra publication.

Require parity, refusal tests, Stage 3 intent-policy fuzzing and the shell gate before switching ownership.
Retain the locked corpus and rerun it on compiler, binding, lock or runtime changes.

**Shell gate** (D-330). Count each deployed shell asset once toward D-299, including bindings already inside
the controller. Report shell bindings measured alone, shell Worker entry and pinned shell program data
separately and summed (`gzip -n -9`, D-309 method). Set and record the incremental ceiling from the first
measurement. D-363 re-measures it once for warm-up at 9,095 bytes (9,083 measured plus 12).
D-365 re-measures it once for Layout at 10,764 bytes (10,752 measured plus 12).
D-367 re-measures it once for Panel at 11,788 bytes (11,776 measured plus 12).
D-369 re-measures it once for Selection at 12,597 bytes (12,585 measured plus 12).
Missing evidence, an unset ceiling or exceeding either size limit blocks shipment of the first
migration and later releases. D-299, D-302, D-305 and D-309 are unchanged.

Apply the Stage 1 reference procedure per record from encoding through validated host commit
(D-359). Enforce nearest-rank p95 ≤ 4 ms and p99 ≤ 8 ms on the reference machine before shipment.
Report other machines and first interaction separately for information only. For Settings, also report
the download interval for the Wasm module, shell table and Worker, shell readiness measured from page
navigation to the warm-up reply, queue wait until Worker dispatch and time from commit through two
animation frames as a paint estimate. These four measurements are informational.
Enforce 200,000 fuel per step including scheduling and membership, 64 KiB canonical state,
1,000 items per list and the D-308 100 ms post-to-reply watchdog with one yield at expiry. Measure peak
aggregate memory with all four Workers active before confirming the proposed 128 MiB shell linear-memory
ceiling. Require an enforced memory ceiling before cutover.
