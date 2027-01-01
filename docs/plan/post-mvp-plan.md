# Velme — post-MVP plan

**Goal:** make Velme able to state a rule's valid inputs and cheap enough per goal to beat a "model writes Python
plus tests" baseline on real business logic, then prove it on the P1 benchmark.
**Read when:** starting or finishing a phase. Read **only the phase you are working on**. Phase status is public
through git, as in the MVP plan (R-REL-12, D-66).

**Why:** real rules have input limits (a term of 1 to 600 months, a product type from a fixed list) that v0.1 can't
state, so synthesis checks correct code on values the rule never accepts. And IR JSON replies are several times the
size of the same logic in a familiar language, with a large reply schema in every request.

---

### P0 — Synthesis replies (part 1 of P0)

**Read:** `compiler/22` §3.2, §4, §4.1, §5, §10; `compiler/21` §1, §3, §6, §7; `SPEC` INV-1; D-44, D-93, D-97,
D-103, D-104.
**Slices:**
- **S0** spec commit: D-152 (reply notation, experimental), INV-1 reworded, D-44 revised to the measured saving,
  R-SYNTH-36 compact fixes, R-SYNTH-23 log `velme-synth-log/2`, rejected alternatives (replies in Velme syntax,
  several goals per request).
- **P0a** compact replies fixed: the contract names `body` by its alias, earlier replies are shown as received,
  aliases are disjoint from canonical names, template wording is provider-neutral, a `Malformed` reply keeps its
  reason (a closed id; all `Malformed` attempts are one cause); tests feed a compact reply under the alias, a reply
  under the canonical `body` key (a failed attempt with a clear `VL0401` cause, D-153), and a compact retry turn.
- **P0b** synth log v2: `cause`, `stop_reason`, the reply's shape (content block kinds and top-level keys, IR keys
  only) and cache-read and cache-write tokens; never plan or reply text (R-SYNTH-23).
- **P0c** agent bridge, dev tooling only: `cargo xtask render-prompt` renders the exact provider request for a goal
  with no network; `tools/agent-bridge` is an `external` backend that answers from an answers folder and queues the
  rest as `pending` (R-SYNTH-41), so a coding agent can stand in for the provider; a runbook.
- **P0d** reply notation, experimental (`reply_format = "notation"`): a Python-shaped subset defined by its lowering
  table to `compiler/21` §3 nodes, parsed by a total, fuzzed module in `velme-synth` before the unchanged validator,
  with spans for retry messages, empty-list types from context, and the grammar version in `prompt_version`. Tested
  offline on the 10 goals of the loan example written by hand.
- **P0e** experiment, through the agent bridge: 3 builds with IR JSON against 3 with the notation on the loan example,
  scored per goal; report. Pass: first-attempt acceptance no worse than IR JSON minus one goal, notation output at
  most 40% of IR JSON's, projected cost per 10-goal build at most $0.11 with caching.

**Order:** S0 → P0a → P0b → P0c → P0d → P0e. P0b's log format gets an architect review before commit (public
contract); P0d's grammar and lowering get one before commit. Every review of the IR or a reply format judges token cost
(input per request, output per goal) as well as correctness.
**Exit:** `cargo xtask verify` green; the P0e report committed with a pass or fail against its bar.
**User verifies:** the P0e report; then one live confirmation run (≤ $1) before the notation becomes the default.

### P0 — Input domains (part 2 of P0)

Planned after an architect review of two owner decisions (domains in IR 0.2, conditions beyond simple bounds):
`velme/0.2` only, domain types in syntax, semantics, IR 0.2 and the validator, `VL0504` output checks, the input
generator, prompt and request field; `pow`; the notation as default if P0e passes; then the pilot reruns.

### P1 — Real-goals benchmark (go/no-go)

Answers: does choosing Velme for its guarantees (checks run by the runtime, a validated sandbox, reproducible
builds) cost correctness or LLM spend against the obvious alternative of a model writing Python?
A live, manual run, never part of `cargo xtask verify` (D-13); the harness lives in `benchmark/p1/`, outside the CLI,
and the results are committed as a report.

**Pilot (done).** DMN 0087 on Sonnet against B2 below. On v0.1 it was a no-go: no Velme build succeeded
([PILOT.md](../../benchmark/p1/PILOT.md)), which led to both parts of P0. Rerun unchanged on `velme/0.2` with input
domains, it was a go: 200/200 held-out cases in 3 of 3 trials at $0.13 per trial, against B2's $0.11 and $0.25
([RERUN.md](../../benchmark/p1/RERUN.md)).

**Corpus:** 8 programs. External sources make it hard to say the corpus was cherry-picked.
- *DMN TCK* (compliance-level-3), the OMG decision-model conformance suite: `0087-chapter-11-example` (loan
  origination, the pilot), `0020-vacation-days` (overlapping age and service thresholds), `0014-loan-comparison`
  (ranking lender products by monthly payment: lists, `sort_by`, `pow`).
- *Our own, in the domains business-logic authors ask about:* order pricing (tiers, stacked discounts, coupon caps),
  VAT and shipping by region and weight band, insurance quote (base rate, risk loadings, caps), invoice validation
  (line totals, tax, rounding to the cent, reasons for rejection), refund policy (days since purchase, item state).

**Oracle and held-out tests:** expected outputs come from a reference neither arm sees: for DMN, the model run in
Drools, checked against the TCK's own cases; for our programs, a hand-written Python oracle, written before either arm
runs. 200 generated inputs per program, weighted to land on and next to every boundary in the rules. Values compare as
exact decimals; a float in the baseline counts as a failure and is reported in its own column.

**Arms,** all from the same plain-English rules and visible examples, same model, same retry budget (3):
- **Velme:** `velme build`, then `velme run` over the held-out inputs.
- **B1, one-shot Python:** one request returns one function. The floor.
- **B2, Python plus tests in a loop:** the model writes the function and pytest tests from the examples, runs them,
  and fixes up to 3 times. The bar: beating only B1 proves nothing.

Models: Haiku and Sonnet decide.

**Metrics:** held-out pass rate (boundary and random cases apart), $ and tokens per program, provider calls, wall
time, goals that never built.
**Go:** on Haiku and Sonnet, Velme's held-out pass rate is at least B2's and its cost at most 1.5× B2's; or, with
pass rates equal, it fails fewer boundary cases. **No-go:** stop and rethink before any launch work.
**Slices:**
- **P1a** harness for a corpus: one folder per program under `benchmark/p1/`, every script takes `--program`; the B1
  arm (B2's first prompt without the tests instruction, one call, no feedback); scoring pooled per model and per
  program, boundary and random cases apart, floats apart; prompt caching on for every arm, with the uncached cost
  reported beside it; offline tests.
- **P1b** DMN `0020` and `0014`: requirements, signatures, examples, `.velme` source, Drools oracle checked on the
  TCK's cases, 200 held-out inputs each.
- **P1c** order pricing, VAT and shipping, insurance quote; **P1d** invoice validation, refund policy: requirements and
  examples, then a Python oracle written from the requirements alone by a different model family than the ones under
  test. Each requirements file is read by the owner before its held-out inputs are fixed.
- **P1e** live runs: 5 trials per program, arm and model (≤ $30), then `benchmark/p1/REPORT.md`.

Held-out inputs stay inside each program's stated input ranges. The go bar pools each model over all programs and
trials; a Velme build that fails counts as 0/200 for that trial. A program Velme can't fully express stays in, and the
gap goes in the report's list of missing features.
**Order:** P1a → P1b → P1c → P1d → P1e.
**User verifies:** the P1 report.

### P8 — Launch kit (D-311, D-313)

Everything the launch for professionals needs: the project site `velme.dev`, the playground on `play.velme.dev`,
install from release binaries, and worked business examples, then the public P7p gate.

- **P8a: rename.** `site/` becomes `playground/` (xtask gates, CI, release workflow, lint, docs). No behaviour change;
  the release gate and the browser gates stay green.
- **P8b: install from release binaries.** `install.sh` (macOS, Linux) and `install.ps1` (Windows) pick the target,
  download it from the GitHub release, verify `SHA256SUMS` (and the sigstore bundle when `cosign` is present) and
  install to `~/.velme/bin`. The README points at the latest release, binary install first, `cargo install` second.
  CI runs the scripts against the latest release on Linux, macOS and Windows.
- **P8c1: site scaffold.** `website/` as a static SvelteKit site (`adapter-static`) with mdsvex pages, Shiki
  highlighting with a Velme grammar and a Pagefind search index: landing page, install, a five-minute quickstart
  (first goal, check, run), sidebar, table of contents and previous/next links. Its build and a link check join
  `cargo xtask verify` and CI.
- **P8c2: guide and reference.** A hand-written guide (goals, checks, input domains, effects, secrets, `send`, locks
  and offline builds); reference pages for builtins and diagnostic codes generated from the code tables at build
  time, so they cannot drift; "Open in playground" links.
- **P8d: business examples.** Pricing (tiered discount and tax), eligibility (rules over input domains) and a CSV report
  (group and totals) in `examples/professional/`, each with checks, lock and replay fixtures, a site page and a
  playground gallery entry (gallery pins re-blessed).
- **P8e: deploy.** Two Cloudflare Pages projects deployed from GitHub Actions with `wrangler pages deploy`: the site on
  each push to `main`, the playground from the release gate's verified output on a release tag. Then the items held
  for the public gate: live `_headers` behaviour, published evidence bytes and their hash, the 30-day evidence age
  checked at publish, a keyless preflight from the real origin, and a latency reference run.
- **P8f: provider evidence republish (after launch).** A manual workflow re-runs the release gate on an existing
  release's verified artifacts with the committed evidence file (D-315), checks its digests and age, and redeploys
  play.velme.dev and the site; the evidence is collected from the live origin. Needs the D-37 policy before any
  provider is enabled publicly.

**Order:** P8a → P8b → P8c1 → P8c2 → P8d → P8e → P8f (after launch).
**User verifies:** `velme.dev` and `play.velme.dev` live, a fresh install from the script on each OS, the three
examples built and run. The public P7p gate also needs the D-37 consent and retention policy, a VoiceOver pass
(R-WEB-15) and an answer to Q-52.
After checking both live domains, retire the old `velme.dev` GitHub Pages repo by hand.

### P9 — Embedding core and visible Velme (D-323, D-328)

The shared base for Velme-owned view state, the TypeScript embedding and forms from a goal's signature: one
reusable way to load a locked pure goal, run it and type its values in TypeScript. Starts by showing professionals
the Velme that already runs the playground.

- **P9i: run input and a runnable download (D-331, D-332).** The Run panel gets an editable JSON input, prefilled from the gallery pin, that Run
  passes to the project goal through the existing worker decoder; a bad input refuses the run with its
  diagnostic. The input travels in share links and the .zip, and a gallery reset restores the pin. The download becomes a
  folder the CLI runs unchanged (D-332).
- **P9a: show the source.** Each part of the playground run by Velme (today the cart and form demos) links to its
  `.velme` source, lock and tests in the public repo, and a velme.dev page "The playground runs on Velme" lists them.
  Every later migrated record adds its own link in its slice.
- **P9b: embedding RFC (D-323).** One contract for running a locked pure goal from Node, the browser and native code:
  lock verification (INV-8), exact values, purity, INV-5 limits, failures, generated schemas, and the TypeScript and
  Svelte API surfaces (D-328).
- **P9c: reusable core.** Extract locked pure-goal admission and execution from `velme-web`'s state adapter into the
  shared core; the Stage 1 demos move onto it unchanged. Same inputs give the same canonical results and failures
  natively and in the browser; effectful or mismatched closures are refused.
- **P9d: generated types** (D-339, D-340, D-344..D-347), in three slices:
  - **P9d1: generator and identity (D-345).** Policy file, core descriptor with the golden vectors, load-time
    expectation checks (`refused` vs `stale_binding` ordering), and `velme bindings`. A changed lock, field, domain
    or payload fails stale bindings before they run.
  - **P9d2: generated TypeScript (D-346).** `bindings.mjs`/`.d.mts`, `loadLocked`, checked constructors and exact
    codecs, event types; Node and browser parity; the carried `countSubtree` depth fix.
  - **P9d3: trust block (D-344, D-347).** `goalResult.trust` in `velme-cli/1` and in embedded load and call results
    (moved from P12d).
- **P9e: optional values and domains** at the embedding boundary, **P9e1** optional values and admission, **P9e2** nominal domains and membership parity with native runs.

**Order:** P9i → P9a → P9b → P9c → P9d1 → P9d2 → P9d3 → P9e1 → P9e2.
**User verifies:** `double_then_add_one` run with `{"x": 5}` gives 11; the playground's demo links and the velme.dev page; one locked goal run from Node and from the
browser with identical output.

### P10 — First Velme-owned playground state (D-326, D-327, D-329, D-330)

The playground's settings record (`theme`, `font`, `size`) owned by a locked Velme goal through the Svelte adapter.

- **P10a: reducer split.** Settings leave the TypeScript reducer as a view record; host lifecycle, provenance and
  report state stay in the host. Stage 0 replay and ordering tests unchanged.
- **P10b: shell-lane spec.** Event ordering, per-record fences, recovery, replay, the shell gate (D-330), and the
  RFC 0008 §7 corrections (Stage 2 scope per D-326, volatile settings per D-329, `filter` removed from the initial
  event list, Q-44 wording per D-323).
- **P10c: shell Worker (D-327).** A separately pinned Worker instance with its own handshake identity and lifetime;
  a demo timeout, a running build or a forged shell table can't affect another lane or reach the provider.
- **P10d: Svelte adapter (D-328).** An in-tree readable-store adapter committing through the Stage 0 dispatcher;
  reentrant dispatch, refused validation, cancellation and disposal publish exactly the permitted snapshots.
- **P10e: shadow harness.** The TypeScript reducer and the Velme goal run side by side on recorded and generated event
  sequences; any difference in state, intents, refusals or replay fails, and seeded mutants are caught.
- **P10f: settings goal in shadow mode.** A pinned `Settings` record and goal with no intents, agreeing with the
  TypeScript reducer and native locked runs on all 36 combinations, resets and malformed input.
- **P10g: intent-policy fuzzing.** Disallowed intents, trusted styling and consent targets are refused before
  publication, previous state kept.
- **P10h: cutover.** Settings owned by Velme through the adapter: rapid changes, reset, Worker restart and failure
  work, nothing persists, Check/Run/Build unaffected; the settings panel links to its Velme source (P9a).

**Order:** P10a → P10b → P10c → P10d → P10e → P10f → P10g → P10h.
**User verifies:** change settings in the playground with the shadow report clean; force a goal failure and see the
previous settings kept; the source link opens the settings program.

### P11 — More Velme-owned view state (D-293 stages 3–5)

- **P11a: split pane,** with live drag feedback kept local.
- **P11b1: panel navigation in TypeScript,** separating user selection from host-required moves (R-WEB-04, D-366).
- **P11b2: locked Panel record** for user tab selection (D-366).
- **P11c1: diagnostic selection in TypeScript,** with host-minted selectors invalidated on edit, report replacement and
  reset, one visible selection across the lists, and F8 from the row the editor last reached (D-368).
- **P11c2: locked Selection record** for the selected row (D-368).
- **P11d: trace and lock selection:** not built (D-370). Those rows only expand and collapse, already by keyboard.
- **P11e: read-only lifecycle mirror:** not built (D-371). The page draws running work straight from host state.
- **P11f: `@velme/svelte`** extracted and published once a second application uses it.

**Order:** P11a → P11b1 → P11b2 → P11c1 → P11c2; P11f when a second consumer exists.

### P12 — Check strength and stated trust (Q-53, Q-54, Q-55)

Accepted means "passed your checks and examples", so a weak check is the main way a wrong implementation gets locked.
This phase finds weak checks before the lock and states exactly what a locked result does and doesn't promise.

- **P12a: what "accepted" says.** One spec page in three parts: what an accepted, locked goal guarantees, what it
  doesn't (a `plan`'s meaning is the model's reading, checked only through checks and examples; a bounded input set
  is evidence, not proof), and what it rests on (validator, check lowering, input generator, interpreter as
  reference, WASM emitter and Wasmtime, lock loader). It ends with a recipe anyone can follow: fresh clone,
  `velme test --locked`, `velme artifact` to read the IR. Routed from SPEC.md and linked from the README and site.
- **P12b: vacuous-check notice (Q-53).** `velme test` and synthesis report a check that could not have failed on any
  example or generated input: an implication whose condition never held, an `all`/`any` over a list that was always
  empty. A notice, not an error, in `notices[]`.
- **P12c: shortcut probe (Q-54).** The compiler builds a few shortcut implementations from the goal's signature and
  examples (a lookup of the examples with a constant fallback, the identity where types allow, the zero or empty
  value) and runs them against the checks on the generated inputs; any that pass are reported as "your checks don't
  pin this goal down". Shares the D-254 mutant machinery; never contacts a provider.
- **P12d: trust block (Q-55): moved into P9d (D-344).** Each result in the `--json` envelope, and each embedded `loadLocked`/call result,
  carries one additive object: whether examples were re-run, the compiler that locked the goal, whether validation
  came from a cache, the effective limits when a host lowered them, and the effects and grants used.
- **P12e: agent skill.** A public `skills/velme/SKILL.md` in the Agent Skills format: the check, build, test loop;
  habits from other languages that fail (floats against exact decimals, undeclared effects); which example to copy
  for each kind of task; and one hard rule: never reach a pass by deleting examples, weakening checks or raising
  budgets, and say which goal is still failing instead.

**Order:** P12a → P12b → P12c → P12e (P12d built in P9d, D-344).
**User verifies:** a goal whose only check is `all` over an always-empty list gets the notice; a goal checked only by
its examples gets a shortcut reported; `velme test --json` shows the trust block; an agent given only the skill
writes a goal that passes `velme test`.

### Phase A — Describe, draft, confirm, run as app (P13, P14; D-322, D-375 to D-378)

A person who can't write a `.velme` file gets from "here is my chore" to a locked program they can use and share.
P13 makes a built goal usable without JSON. P14 drafts the source, one confirmed item at a time, and edits example
values with P13's form. Both phases are playground only, for pure goals.

- **Done when:** at least 5 of 8 non-coders reach a correct locked program for their own chore in 30 minutes, unaided.
- **Offline proxy:** the P5 programs in pure form, drafted from `requirements.md` alone, pass at least 95% of held-out
  cases with Haiku.
- **Not in Phase A:** a hosted key, live effects, accounts or stored projects, a general app builder or custom layout,
  XLSX, a `velme draft` command, new language features.

**Baseline study (owner; skipped for now, 2026-12-24: P14a doesn't wait for it).** 5 to 8 adults who don't program, on the released
playground, each with an assistant they already use. Same script after P14 with 8 new people:

1. *Before:* ask for a small chore with clear inputs and one answer (a quote, a late fee, who is eligible, a total from
   a list). Say that the tool is being tested, not them, that they can stop at any time, and what is written down: no
   name, no recording without a yes.
2. *Start (30 minutes):* open the playground. "Get this tool to do your chore. Think aloud. I can't help, but tell me
   when you would have given up."
3. *Observe:* the time and place of each stop, each wrong turn, each message they misread, and every example they
   accepted without working out the answer.
4. *Check:* they work out ten new cases by hand, some at the edges of their own rules, then run them. The program is
   correct only if all ten match.
5. *Ask:* "What did the tool promise you? What would make it wrong? Would you use it next week?"

Record per person: reached a locked program or where they stopped, correct or not, minutes, paste round trips, wrong
examples accepted.

### P13 — Run as app

A form made from a goal's signature, shared by link, running the locked goal with no key.

- **P13a: signature for forms.** Spec first: the form and app-link rules in `tooling/42`. The Worker returns a goal's
  typed signature for any project that checks, locked or not: parameters, records, closed Text sets, domains, optional
  values and the result, in source order, reusing the binding descriptor's type projection.
  **Read:** R-TYP-09, D-151, D-163, D-164, D-336, D-345, D-351, R-WEB-02, R-WEB-07, `runtime/33` §1.
- **P13b: the form.** In the Run panel, with the JSON text one switch away and always the value that is sent. Number is
  a text field so decimals stay exact; closed Text is a list to choose from; `Date` has a picker and a Today button; an
  optional value can be left empty; a record is a group; a list of records is a table that also takes pasted or opened
  CSV; Text can be read from a file. Deeper nesting falls back to JSON. Bad input shows its diagnostic beside the field.
  **Read:** D-331, R-WEB-04, R-WEB-05, R-WEB-07, R-WEB-15, R-CLI-07, `language/11` JSON mapping, P13a's rules.
- **P13c: shares that run.** Today a link leaves out the artifacts of a project built in the page, so whoever opens it
  must build again. A link carries the artifacts its lock names, verified on open like any loaded lock (INV-8). Older
  links still open. An app link names its goal and is offered only when that goal and everything it calls is pure and
  locked.
  **Read:** D-375, D-376, D-301, D-332, D-37, R-WEB-02, R-WEB-14, R-ART-15, INV-4, INV-8.
- **P13d: app view.** An app link opens only the form, a Run button and the result (a table for a list of records, a
  download for Text), inside the host's frame, which says who runs it, that nothing is sent and that the author is not
  Velme. "See how it works" opens the project. Nothing runs until Run is pressed.
  **Read:** D-376, R-WEB-04, R-WEB-05, R-WEB-08, R-WEB-09, R-WEB-14, R-WEB-15, D-312, P13a's rules.

**Order:** P13a → P13b → P13c → P13d.
**User verifies:** open `eligibility`, fill in the form and run it; edit and build a project, copy its app link, open it
in a private window with no key and get the same result; change one byte of the link and see it refused.

### P14 — Describe, draft, confirm (D-322)

- **P14a: drafting contract (D-381, D-382).** Spec first, then a portable module in `velme-synth`, in two slices:
  - **P14a1: reading a draft.** A reply holding `velme/0.4` source; a reader that runs the full `velme check` and the
    draft rules, and splits the source into items (types with their goal, each check, each example) with ids, calls,
    conditions and marks; screened refusals; a writer from a JSON value to a Velme literal; and one function that
    assembles source from the confirmed items and their edits. A draft has one goal where possible and at most three,
    and declares no effects. The item shape gets an architect review before the commit.
  - **P14a2: asking for a draft.** A prompt from a description, an optional sample excerpt, an optional fixed signature
    and the syntax a goal needs. It asks for file contents and today's date as inputs, and for examples on both sides of
    each threshold. The retry message, the size caps and the prompt's own version. Its sample program is tested through
    P14a1's reader, and its size is measured and capped in the spec.
  **Read:** D-381, D-382, D-322, D-375, D-377, D-256, D-298, D-271, R-SYNTH-87, R-SEC-12, `language/10` §4,
  `language/12`, INV-1, INV-9.
- **P14b: authoring benchmark.** The P5 programs in pure form, each with a fixed top signature. The drafter sees only the
  requirements and that signature. The program's oracle stands in for the user: it confirms a drafted example or corrects
  its answer, and never sees a held-out case. Offline replay first, then one live run with Haiku and Sonnet under a
  spending cap. A miss is fixed in P14a's prompt before any page is built on it. The runner reads each draft under its own
  time limit (R-DRAFT-06).
  **Read:** D-378, `benchmark/p5/README.md`, `benchmark/p5/REPORT.md`, P14a's rules.
- **P14c: confirmation.** The draft waits in page memory, outside the project. Only confirming an item writes it into the
  source; rejecting it and undoing are per item, and editing is of an example's values only (D-377, R-DRAFT-14). A goal
  can't be built before at least one of its examples is confirmed. An unconfirmed item never enters the source, a
  link, a download or a build prompt.
  The page holds the reply, sample, items, confirmed ids and edits as plain data, and the Worker reads the reply again to
  assemble; a cheaper second read without the domain passes may be added then.
  **Read:** D-322, D-377, D-37, D-293, R-WEB-02, R-WEB-05, R-WEB-09, R-WEB-14, P14a's rules.
- **P14d: the page.** "Describe what you need" on the first screen, an optional sample file whose excerpt is shown and
  can be edited before it is copied, the disclosure, the existing paste steps, then one card per item: the goal in its
  plan's words, examples as form values with "Is this right?", checks in words the host derives from the parsed check.
  The build follows with the same paste panel, and ends at P13's form. "Keep my program, drop the draft" ends the draft and leaves
  the source as it is (D-383): after a change by hand no other step is open.
  **Read:** D-377, D-383, R-WEB-04, R-WEB-05, R-WEB-10 to R-WEB-15, R-SEC-12, R-SYNTH-87, P13b's and P14c's rules.
- **P14e: questions after the build.** The build summary shows weak-check notices (D-373). Then up to three questions:
  an input that takes a branch no example takes, with the program's answer. "Yes" adds it as an example; a corrected
  answer adds that and asks for a rebuild.
  A build that fails because a drafted check is false for an input its types allow shows that input and the check, and
  offers to drop the check or to say what the answer should be: no retry can fix it (2 of 5 failed builds in P14b).
  D-385 says whose branches and how a correction reaches a goal below the main one. In three slices:
  - **P14e1: recheck (D-386).** A build tries the locked implementation first when only examples or checks were added.
    **Read:** D-386, R-SYNTH-02, R-SYNTH-46, R-ART-14, R-ART-15, R-ART-22, R-ART-23, R-ART-25.
  - **P14e2: finding the questions.** Portable: branches seen across the goals a run uses, the inputs to ask about, the
    steps of a run, the examples added to a draft, and the failing input and check of a failed build, as Worker answers.
    **Read:** D-385, D-257, D-259, R-RUN-40, R-SYNTH-48, R-DRAFT-13, R-WEB-19.
  - **P14e3: the page.** Weak-check notices, the questions, the steps, and what a failed check offers.
    **Read:** D-373, D-377, D-385, R-CHK-18, R-CLI-41, R-WEB-12, R-WEB-20.
- **P14f: words.** README and site say "examples you wrote or confirmed"; `reference/91` says what a confirmed draft does
  and doesn't promise; a guide page from chore to shared app.
  **Read:** `reference/91`, D-322, R-REL-12.

- **P14h: accept more ordinary Python (built before P14g).** The notation stays Python-shaped text that is parsed and
  lowered to IR, never run. Grammar 6 lowers the forms today's retry hints already tell the model how to rewrite, where Python and
  Velme mean the same for every input: a binding that repeats an earlier name, branches that assign the same names, `%` and `//`
  (Python's result on negatives), two-argument `min` and `max`, `"\r"`, `next` without `if`, a function's name in `reduce`, a
  record written `Type(field: value)`, and a body escaped twice. What could differ stays refused: truthiness, `int`, `float`,
  sets, tuples. The hint for `int()` stops suggesting `floor(x)`, which is wrong below zero. Two lists join with `+`, lowered to
  existing IR (RFC 0010 part 1, D-384). No lock changes. Loops are not built: free Python cut output as much on goals without a loop.
  **Read:** R-SYNTH-50 to R-SYNTH-59, D-152, D-157, D-211, D-253, RFC 0010.
- **P14g: small models recover from a failed build (D-378 (3)).** Haiku builds 71% of goals at once and 96% after retries. Measure
  first, one change at a time, on P14b's benchmark, which now keeps every rejected reply: a shorter prompt that starts with what
  differs from Python and builds text with f-strings, not nested `concat`; up to three findings a retry, with the right form
  beside each notation error and its token cost; an early stop only for the same rule at the same place; then a retry from
  scratch when two attempts fail the same way; and in the drafting prompt, one goal when its plan can say it all and a split
  only when it can't. That last one is judged on held-out cases and on how many items the user confirms, with enough trials
  to tell them apart: a first test on Haiku ("Write it as one goal", 40 trials) built 35 of 40 as before, passed 88.4% against
  89.5%, and asked for 13 confirmations a draft against 19. Keep only what measurably helps, also on Sonnet. Then measure the 95% bar again with 5 trials a program. Handing a stuck goal to a stronger model is a
  design choice of its own (opt-in: it changes cost and who built the goal), decided only if the bar is still missed.
  **Read:** D-378, `benchmark/p5/DRAFT_REPORT.md`, R-SYNTH-11, R-SYNTH-31, R-SYNTH-37, AC-SYNTH-28.
- **P14i: narrowing after `is None` (after the P14 gate; owner, 2026-12-26).** The notation lets a body use an optional value
  directly once `x is None` is ruled out (`if x is None: return ...`, then `x`), as ordinary Python does; today that is a type
  error and a retry. IR and R-IR-05 stay: the lowering inserts `unwrap_or` with a default that is never read. Binding `x` again ends
  the narrowing. A doubled `\\n` in a body that is escaped twice throughout reads as a line break in its Text; a body that
  mixes both forms stays refused. Details in D-388.
  - **P14i1: a tested optional.** Grammar 7: the type pass that finds list `+` also finds the uses to unwrap, for names, field paths,
    named tests and lists whose `None`s a comprehension dropped. No accepted body changes its IR.
  - **P14i2: the doubled `\\n`, and the prompt.** After P14i1: the escapes, then the prompt and the retry hint stop saying that a
    test doesn't narrow. The new prompt is measured on Haiku.
  **Read:** D-388, D-384, R-SYNTH-50 to R-SYNTH-59, R-SYNTH-89, R-IR-05, R-RUN-40, R-RUN-45.

**Order:** P14a1 → P14a2 → P14b → P14c → P14d → P14e1 → P14e2 → P14e3 → P14f → P14h → P14g → P14i1 → P14i2, then the study with 8 new people.
**User verifies:** describe a late-fee rule, paste the reply, correct one wrong example, confirm the rest, build, share
the app link and run it in a private window; reject an item and find it nowhere in the source, link or download; read
P14b's report.

### P15 — A multi-step form app on the Svelte adapter (D-328, D-342, D-389)

**Goal:** an ordinary Svelte page outside the playground runs a locked Velme program that decides the steps of a workshop sign-up
form. The language, the IR, the playground's budgets and its release pins don't change.

| Step | Asks | Rule |
|---|---|---|
| Attendance | Name; in person or online | Both needed; online skips Equipment and clears its answer |
| Equipment | Bring my own or borrow a kit | Needed in person |
| Team | Solo or join a team; team name | A team name only when joining; solo clears it |
| Review | Shows the answers | Back returns to Team |

- **P15a: the shared adapter.** `packages/svelte/` (`@velme/svelte`, private) holds the ordered readable store and typed submission
  now in `playground/adapter.ts`; the playground uses it with its component-facing interface, `ShellLane`, fences and fallback
  unchanged. The package knows nothing of a record, a worker or a release. Its rules and AC-EMB-17 go into `runtime/33`.
- **P15b: the program.** `examples/workshop/`: goals to advance, go back and start over, with an example for every branch, locked and
  runnable from the CLI; the bindings policy and generated types; the same results native, in Node and in the browser (AC-EMB-18).
- **P15c: the page.** `apps/workshop/`: a static build that loads the locked program, one step at a time, typed text kept on a
  failure and a restart from the last committed state; its own size limits, asset integrity and CSP (AC-EMB-19).
- **P15d: the browser gate.** Both routes by keyboard, phone width, labels and focus, double clicks, a stopped worker and late
  replies, each check seen to fail on a broken build (AC-EMB-20); how to run the app, in its README.

**Read:** D-293, D-323, D-328, D-331, D-342, D-389, `runtime/33`, R-WEB-03 (Publication).
**Order:** P15a → P15b → P15c → P15d. Each slice adds its own checks to `cargo xtask verify`.
**User verifies:** run the app locally, sign up in person and online, go back, change an answer that skips a step and see its
answer cleared, and start over.

### P16 — API-shaped data, velme/0.6 (RFC 0011, D-390 to D-414)

**Goal:** accept API records, dictionaries and timestamps under one explicit header. Keep existing
programs, requests and locks unchanged.

- **P16a: specification.** Language and runtime rules, decisions, acceptance rows and the `0.6/` mirror.
  Freeze `0.5/` (AC-REL-06).
- **P16b: Selection.** The header, per-file IR and builtins, `ir-0.5.json` and golden comparisons of older keys,
  prompts, requests and locks (AC-SYN-28, AC-BLT-56, AC-IR-44, AC-SYNTH-141, AC-ART-30).
- **P16c: Fields and Text.** Word fields, JSON keys through every codec, single quotes and the field lint
  (AC-SYN-29, AC-SYN-30, AC-SYN-31, AC-SYN-32, AC-TYP-39, AC-IR-45, AC-SYNTH-142, AC-SBX-40, AC-ART-31).
- **P16d1: JSON.** Absent fields, `"omit_nothing"`, `json_items` and `json_field` with notation and prompt lines.
  Interpreter and WASM at each budget and one short (AC-BLT-57, AC-BLT-58, AC-BLT-59, AC-BLT-60, AC-SYNTH-143,
  AC-RUN-69, AC-RUN-70, AC-SBX-41).
- **P16d2: Text and lists.** Text index and slice and list `concat` with notation and prompt lines on both engines
  (AC-BLT-61, AC-SYNTH-144, AC-RUN-71, AC-SBX-42).
- **P16e: Maps in the interpreter.** Types, literals, checks, JSON and order at every boundary (AC-SYN-33,
  AC-TYP-40, AC-TYP-41, AC-TYP-42, AC-TYP-43, AC-CHK-25, AC-BLT-62, AC-BLT-63, AC-IR-46, AC-IR-47, AC-RUN-72, AC-ART-32).
- **P16f: Maps on both engines.** Equality, metering, scratch, exhaustion order, WASM boundaries and differential
  runs with shuffled members (AC-TYP-44, AC-IR-48, AC-RUN-73, AC-RUN-74, AC-SBX-43).
- **P16g: Maps in synthesis.** Generated inputs, stub data exclusions, notation, hints and prompt (AC-SYNTH-145,
  AC-SYNTH-146, AC-SYNTH-147).
- **P16l: Every possible input.** Whole generation of small input sets under `velme/0.6`, and the report for every
  version (D-413; AC-SYNTH-151, AC-SYNTH-152, AC-CLI-63). Before the first `0.6` tag. `every_input` is a public format:
  architecture review before the commit. Verify again any `velme/0.6` lock of a goal with a small input set.
- **P16m: Smaller counterexamples.** The search, its message and `shrunk` (D-414; AC-SYNTH-153, AC-SYNTH-154,
  AC-SYNTH-155, AC-SYNTH-156, AC-CLI-64). `shrunk` is a public format: architecture review before the commit. Leave the
  search out of the browser build if it would pass the runtime budget.
- **P16h: Instants.** Type, JSON, literals, ordering and `now()` on both engines (AC-TYP-45, AC-TYP-46, AC-GOAL-40,
  AC-CHK-26, AC-BLT-64, AC-IR-49, AC-SBX-44, AC-ART-33).
- **P16i: Instant operations.** Builtins, generated inputs, notation, hints, prompt and measured token costs for
  whole requests (AC-BLT-65, AC-BLT-66, AC-BLT-67, AC-IR-50, AC-SYNTH-148, AC-SYNTH-149, AC-SYNTH-150, AC-SBX-45).
- **P16j: Hosts.** Bindings, playground form and drafting from a JSON sample (AC-EMB-21, AC-EMB-22, AC-WEB-23,
  AC-DRAFT-24).
- **P16k: Measurement.** Four locked probes, guide pages, P5 live trials and report (AC-QA-16, AC-QA-17, AC-QA-18).
  For each locked probe shuffle object members at every depth of typed inputs. Require identical results,
  traces without timing fields and fuel across permutations and on native and WASM.

**Read:** D-384, D-390–414, `language/10–14`, `compiler/21` R-IR-40–44, `compiler/22` §7 and R-SYNTH-90–95,
R-CLI-43 and R-CLI-44,
`compiler/23`, `runtime/30` R-RUN-04 and R-RUN-39, `runtime/31` §3, `runtime/32` R-ART-23 and R-ART-26,
`runtime/33`, R-WEB-17, `delivery/51–52` and `reference/90`.
**Order:** P16a → P16b → P16c → P16d1 → P16d2 → P16e → P16f → P16g → P16l → P16h → P16i → P16j → P16k.
P16m has no deadline and can go anywhere after P16l.
Keep maps out of usable signatures until P16f, when equality, metering and both engines agree.
From P16b every slice reports browser runtime bytes against 1,750,000. Stop and ask the owner before
exceeding it (D-401). Live browser `GET` and the schedule recipe follow in a separate phase.
**User verifies:** run the locked `rates_period` probe twice with the same rates in different member orders.
Compare the best day, trace and fuel. Run `payment_events` with an absent optional field, inspect the
`stale_issues` digest in key order and paste `form_export` data with spaces in its headers.
