# 42 — Playground

**Status:** v0.3 · **Area:** WEB
**Read when:** building or verifying the playground UI: layout, check and run, gallery, build, paste, shares, the run form, app links and drafts.
**Depends on:** [SPEC](../SPEC.md), [32-artifacts-cache](../runtime/32-artifacts-cache.md), [23-drafting](../compiler/23-drafting.md)

The release and Worker rules are in [43-browser-release](43-browser-release.md) (R-WEB-01, R-WEB-02, AC-WEB-01), and the state
rules in [44-playground-state](44-playground-state.md) (R-WEB-03, AC-WEB-04 to AC-WEB-14). The rest of `WEB` is here.

## 1. Playground UX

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

While a draft is open its view replaces the tabs and pane (R-WEB-20). A verified build then requires Run, not Lock: the page chooses the Run tab over the Lock requirement.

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
the limit. A countdown appears in the last 10 seconds of the 30-second Check, Run and Preview limit (`tooling/43` §2) and of
the provider build deadline (RFC 0008 §4). A drafting operation (R-WEB-19) has a Check's limits, Cancel and
outcomes. The user cannot raise these limits. The first load shows download progress for the runtime in bytes.

**R-WEB-09** **Gallery and reset.** A first visit opens the gallery: one card per project with its title, one
line on what it teaches and the panels it exercises, plus a secondary "Start empty". Selecting a card opens a
volatile copy (`tooling/43` §2 limits) and starts one check, so the form shows at once (D-379). The first opened project shows a dismissible three-step hint (run, edit, check),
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
earlier single `project.json`, and checks every entry path (D-332). An opened link or import is an untrusted project under the admission limits of `tooling/43` §2: its lock is verified as any loaded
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
| Flat map, `velme/0.6` only | Two columns, key and value. |
| `Instant`, `velme/0.6` only | Text input with a Now button. |

Anything nested deeper is a JSON field for that value alone. A `where` type has its base's control and shows its
condition. Conditions and closed-set members are untrusted text, shown through `safe()` (R-WEB-16), and the member sent
is the exact one. A required value left unset is left out of the JSON, so the decoder names it. A record or a table row
the form creates starts each optional field as "no value" (`null`), an optional value stays `null` after "no value" is
cleared until one is entered, a cleared optional `Number`, `Date` or closed set is `null`, and JSON that already lacks
an optional value keeps its bytes. A refused Run shows each diagnostic beside the field its input path names (R-CLI-07)
as well as in the results. Labels are the source names, under R-WEB-15.
Only under `velme/0.6`, label fields with their effective JSON keys and match CSV headers by those keys.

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

**R-WEB-19** **Draft (D-322, D-377).** A draft (`compiler/23`) waits in the page's memory, outside the project. Only
confirming an item writes it into the source, and nothing confirms more than one item at a time.

The execution Worker answers four drafting operations. None runs a goal, needs a ticket or sees a project, a lock or a key.
Request and answer are JSON text, so numbers keep every digit (R-DRAFT-17), and this is a message between parts of one release:

| Request | Answer |
|---|---|
| `excerpt`: `file` | `excerpt` (R-DRAFT-18) |
| `prompt`: `description`, `excerpt`?, `signature`? | `prompt` (R-DRAFT-19), or `errors` |
| `read`: `reply`, `sample`?, `signature`? | `read`: the `draft`, and `assembled` with no item; or `refused`: its `refusals` and the `retry` text (R-DRAFT-21) |
| `assemble`: `from` (what `read` takes), `confirmed`, `edits`, `added`? (R-DRAFT-23) | `assembled` (R-DRAFT-13), or `errors` (R-DRAFT-14) |

- One runs at a time, in the slot of a Check, with its limits on message size, memory and time (R-WEB-08, `tooling/43` §2).
  One that runs out of memory or stack ends as stopped at the limit, and the Worker is replaced. The Worker reads the reply again to
  assemble. A typical reply is read in a few milliseconds.
- An accepted reply opens a new volatile project whose source is the header alone. The page asks first as for any other
  project (R-WEB-09). A refused reply changes nothing. An open draft counts as a modification. Another project, a link
  or an import drops it. The project runs the draft's root goal while that goal is confirmed, and `Main` otherwise.
- Each item is **waiting**, **confirmed** or **rejected**. A goal is confirmed after the goals it calls, a check or an example
  after its goal; otherwise the refusal names the missing goals. Undo returns an item to waiting. Undoing or rejecting a
  confirmed goal returns every confirmed item that rests on it to waiting: its checks and examples, the goals that call
  it, and theirs. Resetting the project returns every item to waiting, and undoing the reset brings them back. Any later
  step on the draft ends that undo, as an edit does.
- Only an example's values can be edited, each given as JSON text of at most 120 levels and with no lone surrogate. An
  edit is kept while its example waits and enters the source only while the example is confirmed.
- A step counts only once its source was assembled. After an error, a stop or a change of project the draft and the source
  stay as they were. The new source is written as an edit, so it gets a new revision and an automatic check, and
  outdates locks as typing does. A confirmed item with a diagnostic stays confirmed.
- When the source isn't the text assembled last, the user changed it. A step that would write it is then refused with one
  fixed sentence, until that text is back. The editor's own undo doesn't go back past that text. A step is also refused
  while a build runs.
- The host makes no prompt and no disclosure while the source has a goal of the draft that isn't confirmed, or that has
  no confirmed example. The refusal names those goals.
- An item that isn't confirmed, and any other part of the reply or the sample, never enters the source, a link, a
  download, a lock, a build request, a state event or storage. Every string of a draft is untrusted text (R-WEB-05, R-DRAFT-09).

**R-WEB-20** **Draft page (D-322, D-377, D-383).** The first screen has "Describe what you need" above the gallery: a
description, an optional UTF-8 sample file whose excerpt (R-DRAFT-18) is shown, can be edited and removed, and says
whether the file goes on. An excerpt left alone is sent byte for byte, and an edited one keeps its two facts
(R-DRAFT-18). Characters that don't show are named beside the box, never written into it. The description and excerpt
stay in page memory while the page lives and are stored nowhere.

- Before the copy, the page says what is sent (the description, the excerpt, fixed instructions), that it sends nothing
  itself and the assistant's own terms apply, the prompt's size and its exact text. The paste steps of R-WEB-13 follow.
  An edit of the description or excerpt retires the prompt and its Copy button.
- A refused reply keeps the pasted text, lists each refusal's code or rule and line in the page's words and offers "Copy
  retry prompt". For `no-program` it says first that the assistant may have declined and that its reason is in the chat.
  A text with a lone surrogate is refused before the Worker is asked, and so is a request over its message limit; each
  error of asking has its own sentence with its limit.
- A drafting request shows a status line with its seconds, Cancel and the countdown, then its outcome (R-WEB-08). The
  line and Cancel stay above the tabs while the view is away.
- The draft view replaces the tabs and pane, with "Show results" there and "Back to the draft" above the tabs. It is
  page state and no `Panel` value. Below 768 px it hides Code. Check and Run show the results, and a paste build's panel
  wins. The advice of a first visit isn't shown over an open draft, and isn't dismissed by it.
- "Goal" is explained in one visible sentence under the view's heading, "A goal is one job for Velme: what goes in, and
  what should come out.", with "The main goal uses the others as steps." when there are several. The main goal's card
  says in text that it is the main goal.
- There is one card for each item, in the draft's order, with everything it confirms: a goal's plan in full, inputs,
  result, calls and every type it reaches; an example's values and "Is this right?"; a check in words the host makes
  from the parsed condition (R-DRAFT-17). A part the host has no words for shows the item's source instead. Each card
  has its state in text, Undo, its source, warnings, marks and diagnostics, and says which goal to confirm first.
  Nothing confirms more than one item.
- "Change" edits an example's values with the run form's controls (R-WEB-17) and sends them as JSON text. No two open
  changes share a control. A refused value shows beside its input, and what no input can show, such as JSON that isn't
  one object with exactly the goal's values, beside its box; nothing typed is dropped. An edited example says so and can
  return to the drafted values.
- A change that isn't saved is kept while the draft is open, per item, also while the view is away. A reset, a rejection
  of its item and the end of the draft drop it.
- "Build" is offered once every goal in the source is confirmed with an example of it and no change is open; until then
  the view says what is left, or which example has a change that isn't saved.
- A build that fails or is cancelled stays in the draft view, which shows its status and its problems there, the
  problems outside the trusted frame.
- "Keep my program, drop the draft" asks once, then stops a running request and ends the draft. The source, lock, input, run goal and revision stay,
  and a reset's undo brings no draft back (D-383). After a change by hand the view says so.
- Every string of a draft is shown as escaped text. The items' content is outside the trusted frame and the page's words
  and buttons are inside it (R-WEB-05). Focus moves to the view's heading when a draft opens and stays on a card after
  a step, unless the user has moved it elsewhere. A shortcut that removes the view from under the focus moves it to the
  selected tab. Each outcome is announced once (R-WEB-15).

**R-WEB-21** **Questions and failed checks as data (D-385).** The Workers give the page what it asks after a build. These
are messages between parts of one release, and every value in them is JSON text, so numbers keep every digit.

- The execution Worker answers a request for questions about a locked project: the frame of a locked run whose header has
  `questions`, a number from 1 to 3, and whose input section is empty or a JSON array of the inputs already asked about.
  It admits and verifies the project as for a run (R-WEB-08) and answers `{"questions": […]}` (R-RUN-45). It leaves
  no ticket and runs nothing live. A missing or stale lock gives the report a run gives. The request goes with no other
  mode. An asked input that no longer fits the goal is ignored.
- When a candidate fails because a check is false (`VL0501`), the build Worker adds `failed_check` to the prompt that
  follows the attempt, and to the build result of a goal that ends failed, for the last attempt that failed that way:
  the goal, the check's place in the goal from 0, the inputs, the result, and whether the input was generated or is an
  example's. It is absent after any other failure and for a goal whose call closure has any effect. It is never part of a
  prompt, a request, a log, a manifest, a lock or the CLI's output.
- Each goal in the build result has `weak_checks` as R-CLI-41 defines it: absent when its checks weren't looked at, and
  empty when nothing is weak. An entry for part of a check also has `check`, the check's place in the goal, and `part`,
  the part's place in the check (R-CHK-18), both from 0.

**R-WEB-22** **Questions after a build (D-385, D-386).** After a verified build the page says what was never tested, asks
about answers no example covers, and turns what the user says into examples.

- **Hidden characters.** If an input or answer holds a character that shows as nothing (R-DRAFT-11), the page says
  “It holds characters that show as nothing.” once beside the values in a question, a step, a failed check or an
  added example. A corrected step uses the answer now shown.
- **Untested checks.** The Run and Lock panels name each finding of `weak_checks` after any verified build, a gallery
  project's included: the goal and the check, in the draft's words while its cards match the source and else in the
  source's text. It is a notice, never an error, and goes with its revision.
- **Questions.** While a draft is open, its main goal confirmed and its source unedited, the page asks the execution
  Worker for questions (R-WEB-21) and shows them one at a time above the run form, which stays usable: the inputs, the
  answer, and "Yes", "No, correct it" and "Not sure". A draft gets three in all, its corrections included, and no input
  is asked about twice. Any action that needs the Worker stops the search. One that failed or was stopped leaves one
  line, and finding nothing leaves none. The questions go with the build they are about, not with a step on the draft
  that leaves the source as it is. If a question is open and a verified build leaves the source and locked implementation
  unchanged, the page keeps the question and any correction, even one still being typed, without searching again.
- **Yes** is held in the page until the last question, so the verified program stays usable. "Save my answers" then adds
  every held answer as an example (R-DRAFT-23) and builds. The page says first that nothing needs to be pasted. If the
  program doesn't pass with them after all, the paste panel says why it asks for a reply.
- **No** opens the answer in the run form's controls (R-WEB-17). The page then lists what the run asked of its other
  goals and how many steps it left out, and asks "Is one of these wrong?". Each can be corrected, or none, and a
  corrected step or answer can be changed again or taken back until the build starts. Any change to an answer while a
  save waits for its turn takes that save back. The corrected answers and the held ones become examples, the build
  starts and the questions left are dropped. If an answer contradicts the program, no build starts and the draft view
  shows it.
- **Added examples** are cards of their goal in the draft view, "Example 1 you added to Total", with "Remove" and their
  diagnostics. They go when their goal goes, and are kept or dropped with the rest of the draft.
- **A failed check** (`failed_check`) shows in the paste panel under the retry prompt, and in the draft view after a
  build that failed: the check, the inputs, the answer, and that either the check or this attempt may be wrong. With an
  unedited draft it offers "Drop this check" and, for a generated input, "Say what the answer should be", which adds an
  example. In the paste panel each says first that it ends the paste build and goes back to the draft.
- Names, values and source text show as escaped text outside the trusted frame, with every digit, and the page's words
  and buttons are inside it (R-WEB-05). Inputs, answers and corrections stay in page memory: never in the state, a log,
  storage or a link, except as the examples the user added to the source.

P7p also covers playground state ownership (R-WEB-03).

## Acceptance criteria

| ID | Acceptance criterion |
|---|---|
| AC-WEB-02 | Verify all four locked gallery entries (`double_then_add_one`, `pricing`, `eligibility`, `csv_report`) before publication. In Chromium select `double_then_add_one`. Reject invalid manifests, more than 20 projects, projects over 4 MiB of assets and violations of §2 admission limits before activation. Check and run the example, show 9 and display its lock and trace through scoped host data. After editing, require one automatic Check after 700 ms and discard stale results. Round-trip a fragment link and require the untrusted project to remain idle until user action. Fail on console errors or CSP violations. |
| AC-WEB-03 | In Chromium exercise manual paste authoring (R-WEB-11, R-WEB-12, R-WEB-13, D-304) on a two-goal dependency-ordered project. Require build disclosure before Copy, fresh-gesture Copy with selectable text-box fallback when clipboard access is refused, refused reply showing the screened reason with retry prompt and resume of the current goal, refusal of stale or duplicate submissions, explicit switch from direct to paste cancelling the direct build, cancellation and edit discarding any staged generation, a verified two-goal paste build publishing one generation with Lock added/changed marks and Revert, zero Fetch and zero provider-port traffic during paste, and zero console errors or CSP violations. |
| AC-WEB-15 | Require R-WEB-16's signature to be equal for a project that is unlocked, locked, stale or missing its artifacts, or whose lock is malformed, and absent after a source or config error. Cover each type kind, a goal without parameters, source order against names that sort otherwise, and purity through a child, a `choose` arm and a loop body. Require `null`, with the rest of the report as it would be, when it doesn't fit, and a report for conditions near the source limit. `velme check --json` keeps its bytes. In Chromium require it from the production Worker. |
| AC-WEB-16 | In Chromium fill the form for each kind of R-WEB-17 by keyboard and require the exact JSON text it sends. Round-trip that text through the JSON view. Keep JSON the form can't show, with its reason and unchanged bytes. Require text that isn't a number to keep its field beside its refusal. Require an unset required value to be left out, `null` distinct from empty Text and a number's token kept. Require a record and a row the form creates to hold each optional field as `null`, clearing "no value" and then the field to keep `null` until a value is entered, and JSON that already lacks an optional field to keep its bytes. Paste CSV with reordered columns, and refuse an unknown, a missing and a repeated column by name with nothing changed. Show each refusal beside the field its input path names and in the results. Require the form after selecting a gallery card with no other action, no check after opening a link or an import, and the JSON with its reason for a source error, a missing goal and a `null` signature, the input text unchanged throughout (D-379). |
| AC-WEB-17 | In Chromium open an app link of a project built in the page. Require one check and no run until Run is pressed, the host's statements in the trusted frame, the form and the result in the labelled area outside it, and no key, input or result sent. Refuse a missing goal, a goal with an effect in its call tree, an unlocked or stale one, and a failed check, each without a form and with "See how it works". Offer the link only where R-WEB-18 allows it. |
| AC-WEB-18 | Require a link of a project built in the page to open in a fresh page with no key and run to the same result, and one of an edited gallery project to carry its artifacts. Require an older link without artifacts to open. Refuse a malformed, repeated or oversized artifact entry, and require a check to report a changed artifact of a current goal as `VL0703`. Require an app link to round-trip its goal, project and artifacts byte for byte, and to be refused when any one character is changed or it is cut. Require a link, an app link and an import whose `id` the gallery lacks to open, run and be shared again without a gallery link. Refuse an `id` with an empty, `.` or `..` part. Require a link of either kind to keep a run goal that isn't the gallery's, and never to start a live preview. Require the Lock panel to call an opened link's or import's goal locked and not tested until a build in the page. Require `locked` to equal the goals whose artifacts Run loads for a project that is unlocked, partly locked, stale, missing an artifact, or has a damaged one, through a child, a `choose` arm and a loop body, `null` before the signature when it doesn't fit, and `velme check --json` to keep its bytes. Require the app link offered only as R-WEB-18 allows, each refusal with its reason, and the offer to follow the project while the dialog is open. |
| AC-WEB-19 | Require each request of R-WEB-19 to give its answer, with every digit of a number, and a malformed, oversized or misdirected one to be refused. In Chromium read a reply, confirm, edit, reject and undo items, and require the source after each step, what rests on a goal to go with it, and an unmet goal to be named. Plant a marker in every item and goal name, the prose, a comment and the sample, and require those of unconfirmed items to be absent from the source, the page, a link, a ZIP, the build prompt, every Worker message but the drafting ones, and storage. Require the run goal to be `Main` unless the root goal is confirmed. Refuse a paste and a direct build, naming the goal, before any prompt until it and an example of it are confirmed. Refuse a value the Worker can't read beside its input. Require a hand edit to be kept, steps to be refused until it is undone, the editor's undo to bring back nothing a step took out, a reset and its undo to take the draft along, a step on the draft to end that undo, leaving to ask, and another project to drop the draft. Stop a request at the time limit, at the memory limit and by the user, and require the same draft and source, and the next step to work. |
| AC-WEB-20 | In Chromium at 1440 and 390 px, by the visible controls only: describe with a sample and an edited excerpt, require the disclosure before Copy, the text box when the clipboard is refused, the prompt retired by an edit, a refused reply with its retry prompt, a declined reply and a broken character. Confirm a two-goal draft item by item, correct an example with every digit, require a refused value beside its input, a diagnostic on its card, and a rejected example in neither source nor link. Keep a hand edit with "Keep my program". Require a paste build to end on the form and run, one card to work by keyboard with the focus kept on it, a request to show its countdown and stop on Cancel, and no console error or CSP violation. Require words for every built-in, operator and kind of R-DRAFT-17, different for different groupings, and none for an unknown part. Require a sample with Windows line ends to be shown and sent as it is, two changes of one goal to keep their own controls and what was typed, no Build while one is open, a failed and a cancelled build to say so in the view, the focus to stay where the user put it, "goal" explained for one goal and for two, and no first-visit advice over a draft. |
| AC-WEB-21 | The execution Worker answers a frame with `questions` with questions and no ticket, gives one more when the last is in the asked inputs, refuses it with another mode, another number or a broken list, and gives the report of a run for a stale or missing lock. After a false check, for an example's and for a generated input, the next prompt and the failed build have the goal, the check's place, the inputs and the result with every digit; no other failure and no goal with an effect has them, and the prompt's bytes are the native ones. The build result has a goal's weak checks with their places, an empty list for a goal without any, and no list for a failed goal. |
| AC-WEB-22 | In Chromium at 1440 and 390 px, by the visible controls only: build a drafted program, say yes to its questions, save, and require a verified build with no prompt and the examples in the source and on cards that Remove takes out. Correct an answer and a step of its run, require both examples in the source and the rebuild, and require no more than three questions in all and none asked twice. Require a contradicting answer to start no build and to be named on its card, and saved answers the program fails to lead to a prompt that says why. Require a run to stop the search and leave its line, a draft step that leaves the source alone to keep it, and no search without a confirmed main goal. Take back a correction, a corrected step and a save that waits for a run, and require nothing of them on the next question or in the source. After a false check require its words, input and answer, each way out to end the paste build and go back to the draft, and the facts alone without a draft. Require the untested-check notice with and without a draft. Work a question by keyboard, and require escaped names and values, every digit, no asked value or answer in a link, storage, the console or a Worker message but the execution Worker's, no console error or CSP violation and no accessibility finding. |
| AC-WEB-23 | Under `velme/0.6` edit a flat map as key/value rows, fill an Instant with Now and paste a CSV headed `First name` into `first_name as "First name"`. The label and header agree (R-WEB-17). |
