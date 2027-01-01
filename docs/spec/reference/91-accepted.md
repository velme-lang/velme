# 91 — What "Accepted" Means

**Status:** Reference, informative · **Area:** none (adds no rules)
**Read when:** deciding how far to trust an accepted, locked goal, reviewing a lock, or explaining to someone what
Velme promises and what it doesn't.
**Depends on:** [SPEC](../SPEC.md), [22-spellbook-synthesis](../compiler/22-spellbook-synthesis.md), [32-artifacts-cache](../runtime/32-artifacts-cache.md), [40-cli](../tooling/40-cli.md)

A model, a tool or a person proposes an implementation of a goal. Velme accepts it when it passes a fixed set of
tests, then records it in `velme.lock`. In one sentence: **accepted means it passed your checks and examples on a
known, limited set of inputs, inside known limits.** It doesn't mean the implementation is proven right.

This page restates rules that live elsewhere and names each one by its id. If the two disagree, the owning rule wins.

| Word | Meaning here |
|---|---|
| **IR** | the implementation, as a small typed JSON program. The model never supplies executable code (INV-1) |
| **artifact** | the file holding one goal's IR and a description of how it was built, the manifest |
| **lock** | `velme.lock`: for each goal, the hash of its artifact and a key computed from its source |
| **generated input** | a test input Velme makes up from the goal's parameter types, besides examples you wrote or confirmed |

## 1. What it guarantees

The guarantees hold at different moments. Keep them apart: a goal passing its tests once is not the same as a goal being
tested each time it runs.

### 1.1 When `velme build` accepts a goal

`build` stores an implementation only after all of this passed (R-SYNTH-16, R-ART-11):

- The IR passed the validator: known operations only, matching types, no call or effect the source didn't declare
  (INV-1, INV-6, R-SEC-03, `compiler/22` §6 steps 1–7).
- Every example gave exactly the expected answer (`compiler/22` §6 step 8d).
- Every `check` held on every example and every generated input, and every answer was inside its declared type and
  domain (`compiler/22` §6 steps 8c and 9). Generated cases that reach a valid `send` are left out; see Effects in §2
  (R-SYNTH-73).
- Every one of those cases finished inside the goal's limits (`compiler/22` §6 step 8b, INV-5).
- The runtime decided pass or fail. No model has a say (INV-2).

A goal that calls others is tested with their accepted implementations, not stand-ins (R-SYNTH-14). When a build changes
one of them, it tests the callers again (R-ART-22). The caller's lock entry doesn't record which implementation of the
called goal it was tested with (R-ART-02), so after merging locks, or after a build that stopped with an error,
`velme run` can combine two that were never tested together. `velme test` tests the pair you have.

### 1.2 Every time the goal runs

`velme run` doesn't repeat the examples or the generated inputs (R-CLI-04). It does this instead:

- **Before running,** it hashes the artifact again, validates the IR again, and compares the manifest with the lock and
  with the current source (R-ART-10). A damaged file is `VL0703`, a missing file `VL0701`, and a goal whose source no
  longer matches its lock is `VL0702` (R-ART-14, R-ART-16). It never asks a model for a replacement unless you pass
  `--build`.
- **On the input you give,** it checks the declared domains. An input outside them is refused before the goal's body
  starts (R-RUN-28).
- **On each answer,** it checks the output domain, then every `check` of that goal, for called goals too (R-RUN-26,
  R-CHK-05). An answer that breaks a check is reported as a failure, not returned as the result.
- **Throughout,** the limits on work, memory and calls apply (INV-5), and a goal can use only the effects it declares and
  the project grants. `fetch`, `send`, `write` and reads outside the project also need your approval (INV-4, R-SEC-15).

The same source, input, locked artifacts, project settings and effect results give the same result on any machine with
the same Velme version (INV-3, R-ART-18). The version matters because a lock can stay valid across Velme updates
(R-ART-03), so a bug fix in Velme can change an answer. A goal with no effects has no effect results to match
(R-RUN-13). The exception is the wall-clock timeout, `VL0603`, which can differ between runs (R-RUN-14).

### 1.3 When you run `velme test` or `velme build`

`velme test` runs every example and the generated inputs again on the locked implementation, and evaluates the checks
again (R-CLI-04). The generated inputs depend only on the goal's contract, so everyone gets the same ones (R-SYNTH-17).
This is the step that lets you confirm a lock someone else committed. `velme build` repeats it too
for every goal whose lock entry is current (R-ART-22); with `--locked` it writes nothing (R-CLI-04).

## 2. What it doesn't guarantee

- **That the plan was understood.** The implementation follows the model's reading of your `plan`. Velme never compares
  the two. A misreading is caught only if a check or an example contradicts it.
- **That it is right on inputs nobody tried.** The test set is your examples plus generated inputs, at most 64 in
  total; with 64 or more examples, all of them run and nothing is generated (R-SYNTH-18). The generator works from
  types and domains and doesn't search for the thresholds in your plan, so write an example on each side of every
  threshold. Passing is evidence, not proof (`compiler/22` §7).
  There is one exception. When a goal with no effects has so few possible inputs that all of them were tested, its line
  says `(every possible input)` (R-CLI-43). Its checks then hold for every input it accepts, within the same limits. That
  still doesn't show that the plan was understood or that the checks say enough.
- **That your checks say enough.** `check` and `examples` are both optional. With no check, a generated input only shows
  that the goal finished with an answer of the right type and domain. A check can also hold without testing anything:
  `if A then B` holds whenever `A` is false (R-CHK-11), and `every` holds on an empty list (AC-CHK-05). `velme test` and
  `velme build` print a notice when that happened in every case, and for a goal with no check and no example (R-CLI-41).
  If at least one case completed, no notice means only that each part of your checks was tested at least once, not that the
  checks are strong: `language/13` §6.4 lists forms that read stronger than they are. If every case was left out for reaching
  a `send`, nothing was tested, and the notice that counts the omitted cases says so (R-SYNTH-73).
  `velme test --mutants` makes small changes to a goal's own IR and lists those that no test noticed (R-CLI-36). An
  empty list isn't proof that the checks are strong: it tries at most 64 single edits per goal, changes a number only to
  zero (or zero to one), never to a nearby one such as 6 to 5, and has none to try on a wired goal (R-IR-39).
  `velme test --shortcuts` tries a few simple answers that ignore your plan: a table of your examples with one answer for
  everything else, an input returned unchanged, and a zero or empty value (R-CLI-42). One that passes with other answers
  than the accepted implementation shows that your checks and examples would have accepted either. None passing isn't
  proof: it tries only these three kinds, and none on a wired goal (R-SYNTH-88).
- **That a run will succeed.** An untested input can still break a check, divide by zero or reach a limit. The run then
  fails with a code instead of returning the answer.

### Cases to know about

- **Effects** (`read`, `fetch`, `write`, `send`, the clock, randomness). Build and test never perform one (R-SYNTH-74).
  Examples use the answers you write under `given:` (R-SYNTH-72) and generated cases use made-up ones (R-SYNTH-73). So
  acceptance says nothing about what a real server or file will return. A generated case that reaches a valid `send` is
  left out and counted in the report (R-SYNTH-73). In a real run, a request already sent can't be taken back if a later
  check fails (`tooling/41` T-29). Tests use the highest limits Velme allows on effects, not the ones in your
  `velme.toml`, so a goal that passes can still reach your project's limit in a real run (R-SYNTH-74).
- **Wired goals,** whose `result` comes straight from a call. The compiler writes their IR and no model is involved
  (R-ART-07). They pass the same tests, but if one has no check or example of its own, nothing tests that you connected
  the right goals. `velme test` and `velme build` print a notice for such a goal (R-CLI-41).
- **`--locked`.** It forbids asking a model and writing the lock; it isn't itself a test (R-CLI-04). `run --locked`
  repeats no examples, while `test` runs the same tests with or without it. Use `velme test --locked` in CI.
- **No signature.** Artifacts and locks carry hashes. A hash shows that a file matches the lock, not who wrote either
  one. Someone who can change both can commit a matching pair with a different implementation. `velme run` accepts
  that pair without repeating your tests; only the protections in §1.2 still apply. `velme test --locked` runs your
  tests on it (R-CLI-04, `tooling/41` T-12), but an implementation that passes them is accepted.
  The manifest's model name and test counts are likewise only claims (R-ART-10), and the named model may not have seen
  every example: some may have been added since (R-ART-31). Review changes to the lock and
  artifacts as you review code.

### A confirmed draft

The playground can draft a program from a description (`compiler/23`, D-322).

It does promise:

- No goal, check or example of the draft enters the source until you confirm that item. Nothing confirms more than one
  at a time (D-322, R-WEB-19). The page writes the language header itself, and a type enters with the first confirmed
  goal that reaches it (R-DRAFT-13).
- An item you haven't confirmed, or have rejected, isn't in the source, so it isn't in a link, a download or a build
  prompt made from it (R-WEB-19, R-DRAFT-13).
- Once confirmed, an item is an ordinary goal, check or example, and acceptance works as in §1. A goal needs a
  confirmed example before it can be built (D-377, R-DRAFT-16).

It doesn't promise:

- That the draft says what your description meant. Confirming is your own reading, and Velme doesn't compare the two. A
  wrong example you confirm is what the implementation must match.
- That nothing is missing. The draft can leave out a rule you never saw a card for.
- That marks and warnings catch problems. They are hints and refuse nothing (R-DRAFT-04, R-DRAFT-11).
- That the questions after a build are proof. They are at most three, about branches no example takes, from a bounded
  search, so being asked nothing shows nothing (R-WEB-22, R-RUN-45). "Yes" makes the program's own answer an example, so
  it is only as good as your judgement. When nothing changed but up to eight examples or checks added at the end of a
  goal's lists, `build` first rechecks the locked implementation against all examples and checks (R-ART-31).

## 3. What it rests on

If one of these parts has a bug, the guarantees above are weaker than they read.

| Part | What you rely on it for | What keeps it honest |
|---|---|---|
| Parser and type checker (`velme-syntax`, `velme-sema`) | reading your source, checks and examples as you wrote them | they are fixed and involve no model; tests against this spec |
| Validator (`velme-ir`) | refusing IR that is malformed or reaches outside its goal | it runs before anything executes and again on load (INV-1, R-ART-10) |
| Check lowering (`velme-check`) | turning each `check` into the condition you wrote | it is fixed and involves no model; lowered checks are validated too (R-CHK-11) |
| Input generator (`velme-synth`) | trying a useful spread of inputs | it is frozen per language version, with published expected values (R-SYNTH-48, R-SYNTH-18) |
| Interpreter (`velme-interp`) | running every build test; its behaviour defines the language (INV-3, R-SYNTH-14) | tests against this spec. No second definition overrules it |
| WASM emitter (`velme-wasm`) and Wasmtime | giving the interpreter's answer when you choose `--backend wasm` or `auto` | tests compare both on results, failures and limits (R-SBX-15). That is evidence too, and code both share, such as `Number` multiplication and division (R-SBX-06), can be wrong in both |
| Runtime (`velme-runtime-core`) | running every case, and applying checks, domains and limits | tests against this spec |
| Lock loader (`velme-runtime-core`) | running the artifact the lock names, for the source you have | the hash, validation and manifest comparison on each load (R-ART-10) |

The interpreter is the default backend (R-SBX-02). Checks always run on it, whichever backend runs the goal (R-CHK-11).
You also rely on the `velme` program you installed and the machine it runs on.

## 4. Check it yourself

You need Git and Rust, but no model, account or API key. The first `cargo run` downloads and compiles Velme's
dependencies, so it takes a few minutes.

**1. Get a fresh copy.**

```sh
git clone https://github.com/velme-lang/velme.git
cd velme
```

**2. Read the goal.** Open `examples/professional/eligibility.velme`. Its check says when the answer is `"Eligible"`. It
doesn't say which reason to give otherwise: only the examples do.

**3. Repeat the tests on the locked implementation.**

```sh
cargo run -p velme-cli -- test examples/professional/eligibility.velme --locked --offline
```

```text
Eligibility  ✓ 4 examples, 60 generated inputs
```

**4. Read the implementation that was accepted.**

```sh
cargo run -p velme-cli -- artifact examples/professional/eligibility.velme --goal Eligibility
```

You see the artifact's hash, the same one `examples/professional/velme.lock` lists for `Eligibility`. Then comes the
manifest: `provider` and `model_version` say who claims to have written it (here, by hand for the examples), and
`verification` repeats the test counts. Last is the IR. Its `body` is a chain of `if` nodes: paused, then under six
months, then overdue, then `"Eligible"`. Compare that order with the plan; no tool does this for you.

**5. See how closely the tests hold it.**

```sh
cargo run -p velme-cli -- test examples/professional/eligibility.velme --mutants
```

The report should include these lines:

```text
  Mutations that passed every test: 0
  Branch coverage: 6/6 outcomes
```

The tests caught every small change it tried. A different answer can still pass:

```sh
cargo run -p velme-cli -- test examples/professional/eligibility.velme --shortcuts
```

```text
  Passed: a table of your 4 examples that answers `"Account paused"` for everything else
    Your checks and examples accept it, so your checks don't pin this goal down.
```

This is the gap you read in step 2. The check only says when the answer is `"Eligible"`, so the wrong reason passes on
every input that isn't an example. A check that gives the reason for each case would reject it. Another example
wouldn't: the table would include it.

**6. Damage it.** Change one letter inside the artifact file, `examples/professional/.velme/artifacts/b3-<hash>.json`,
and repeat step 3. It fails with `VL0703`. Undo the edit, change a word of the plan instead, and it fails with `VL0702`.
