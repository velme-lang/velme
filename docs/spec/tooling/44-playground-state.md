# 44 — Playground state

**Status:** v0.3 · **Area:** WEB
**Read when:** changing the playground's state ownership, the live preview demos or the shell records.
**Depends on:** [SPEC](../SPEC.md), [42-playground](42-playground.md), [43-browser-release](43-browser-release.md)

## 1. Playground state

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

## Acceptance criteria

| ID | Acceptance criterion |
|---|---|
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
