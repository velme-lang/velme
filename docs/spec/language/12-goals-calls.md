# 12 — Goals, Calls & the Call DAG

**Status:** v0.3 · **Area:** GOAL
**Read when:** changing goal declarations, `effects`, call-block checking, `for`/`when`/`choose`, the call graph, cycle detection, `budget` or `examples`, deciding what gets synthesized, or writing a plan (§8.4).
**Depends on:** [SPEC](../SPEC.md), [10-syntax-grammar](10-syntax-grammar.md), [11-types](11-types.md), [92-decisions-questions](../reference/92-decisions-questions.md) (D-4, D-5, D-7, D-8, D-9, D-18, D-173, D-178, D-180, D-181, D-240)

## 1. Purpose & boundaries

Defines what a goal is, how goals use other goals, and the static call graph. How the DAG is scheduled at run time is
in [30-execution-vibevm](../runtime/30-execution-vibevm.md); what the LLM receives is in
[22-spellbook-synthesis](../compiler/22-spellbook-synthesis.md); `check` semantics are in [13-check-dsl](13-check-dsl.md).

## 2. Goal anatomy

```text
goal Name(param: Type, ...) -> OutputType:
    effects read, fetch               # optional (§2.1): the effects it may use
    budget cpu=10ms memory=4mb        # optional (§6)
    call:                             # optional: which goals it uses, and with what
        binding = OtherGoal(param)
    plan: |                           # the intent, in plain language
        ...
    check:                            # deterministic assertions on the result
        - ...
    examples:                         # concrete input → expected output
        - Name(...) == ...
```

| Kind | `call` block | `result` binding | `plan` | What is synthesized |
|---|---|---|---|---|
| **Leaf** | none | — | required | the whole body, from inputs (IR, no calls) |
| **Composite** | yes | none | required | only the **tail**: an IR expression over inputs and bindings (D-5) |
| **Wired** | yes | yes | optional (documentation) | nothing — output is the `result` binding (D-4) |

**R-GOAL-01** A goal needs a non-empty `plan`, a `result` binding, or both. Otherwise `VL0307 GoalHasNoBody`
("tell Velme what this goal should do in `plan:`"). Bodiless signature-only goals do not exist in v0.1.

**R-GOAL-02** Goal names are unique in the file (`VL0203`) and share the declaration namespace with types
([11-types](11-types.md) R-TYP-19). Parameters are unique within a goal (`VL0203`).

**R-GOAL-03** A goal with no `effects` line is pure in its whole call subtree (R-GOAL-25): its output depends only on
its inputs and the goals it calls (INV-3, INV-4). `pure` stays reserved, with no meaning (D-8, D-173).

### 2.1 Effects (D-173)

**R-GOAL-24** The `effects` line (`language/10` R-SYN-25) declares the capabilities a goal may use: `clock`, `random`,
`read`, `fetch`, `write` and, under explicit `velme/0.5` or `velme/0.6`, `send`, each with the closed set of operations in `language/14` §6. An unknown or repeated
capability name is `VL0310 InvalidEffects`. A goal's synthesized IR may perform only the operations of its declared
capabilities (`effect` nodes, `compiler/21`; any other is `VL0801`), and a goal that declares `write` saves the
`OutputFile` values in its output (`language/11` R-TYP-34, `runtime/30` R-RUN-33).

**R-GOAL-25** Declaration is **transitive**: a goal's set must contain every effect its `call` children declare.
Otherwise `VL0309 EffectNotDeclared`, with help naming the child and the missing word. So a goal with no `effects` line
is pure in its whole subtree. The same transitive declaration applies to `send`. Live outbound approval and consent follow `tooling/40` R-CLI-31 and R-CLI-37.

**R-GOAL-26** The effect set, sorted in byte order, is a signature member, `effects`, omitted when empty (the D-165
pattern). It therefore enters the goal's `contract_key` and its callers' keys. Each goal's transitive
effect set also selects its catalog version (R-BLT-09). The project's grants, limits and options
in `velme.toml` and the user's approval decide whether the entry goal may run (`tooling/41` R-SEC-14–15, `tooling/40`
R-CLI-30–31); they never enter any goal's keys.

## 3. The `call` block

**R-GOAL-04** A goal may invoke another goal **only** through a binding in its own `call` block (INV-6). Plan text is
never scanned for goal names; since synthesized IR may not contain calls (D-5), a plan saying "call SecretFunction"
cannot cause a call.

| Rule | Violation | Code |
|---|---|---|
| **R-GOAL-05** The callee is a goal declared in this file. | `score = Unknown(x)` | `VL0301 UnknownGoal` |
| **R-GOAL-06** Argument count equals the callee's parameter count. | | `VL0302 CallArityMismatch` |
| **R-GOAL-07** Each argument is assignable to its parameter type (R-TYP-20). Message: "Expected Player, but got Text." (`reference/90`). | `CalculateScore("hello")` | `VL0204 TypeMismatch` |
| **R-GOAL-08** An argument is a path (input, earlier binding, and field accesses on them) or a literal — no arithmetic, no built-ins. Computation belongs in a goal (P-3). A type name used as a callee is also rejected here. | `s = Score(x + 1)` | `VL0303 InvalidCall` |
| **R-GOAL-09** A binding may reference only inputs and bindings defined on **earlier lines**. | `b = Second(a)` above `a = First(x)` | `VL0305 BindingUsedBeforeDefinition` |
| **R-GOAL-10** Binding names are unique and do not reuse a parameter name. | | `VL0306 DuplicateBinding` |
| **R-GOAL-11** The whole-file goal graph is acyclic, including self-calls and mutual recursion. The diagnostic prints the cycle path `A → B → A`. | `value = A(x)` inside `A` | `VL0304 CallCycle` |

**R-GOAL-12** A binding's type is the callee's output type. A binding named `result` makes the goal **wired**; its type
must be assignable to the goal's output (`VL0204`).

**R-GOAL-23** `result` may only name the **last** binding of a `call` block (D-62), or the last binding of every arm
of a final conditional block that has an `otherwise` arm (R-GOAL-28, D-192). Naming an earlier binding `result`,
or using `result` as a call argument (it cannot yet refer to anything), is `VL0101` ("`result` can only name the last
binding") — a plain syntax error, not `VL0104` (`language/10` R-SYN-05). `result` bound in an arm of a block with no
`otherwise` arm is `VL0101` too ("`result` needs an `otherwise:` arm that binds it too"), and so is `result` in a
condition, with its own message ("A condition can't use `result`: the goal hasn't made it yet."), since a learner who
writes `when result.x > 0:` hasn't named a binding (P-6).

**R-GOAL-13** Every binding outside a conditional block, and every binding of the arm a conditional block takes, is
**required**: it executes even if the tail doesn't use it, and if it fails the goal fails
([30-execution-vibevm](../runtime/30-execution-vibevm.md), D-9). A `for` binding makes every one of its calls, and
one failing call fails the goal (R-GOAL-30). Bindings in an arm not taken don't execute and are not calls: the block's `gate` trace entry lists them as
`not_taken` (R-GOAL-14).
`fallback` (Q-40), `retry` and `optional` calls are Future (D-24).

## 4. The call DAG

**R-GOAL-14** For each goal the compiler builds a DAG whose nodes are bindings and whose edges are references between
them. Inputs are wave 0; `wave(b) = 1 + max(wave(d) for each binding d that b references)` (0 if none). The tail, or
the `result` binding, completes the goal. A conditional block (§4.1) is one node: its wave is 1 plus the maximum wave
of everything it references, conditions included. The taken arm runs its bindings in sub-waves by the same rule, and
the bindings of the other arms are listed in the block's `gate` trace entry as `not_taken` (`runtime/30` R-RUN-29). A `for` binding (§4.2) is one node whose calls all
run in its wave.

**R-GOAL-15** Source order does not imply execution order: any binding whose dependencies are complete may run,
concurrently with others (§9). Source order **does** fix the order of traces, explanations and failure selection (D-9).

Parallel (`BuildPlayerSummary`): all three bindings are wave 1.

```text
goal BuildPlayerSummary(player: Player) -> PlayerSummary:
    call:
        score = CalculateScore(player)
        rank = CalculateRank(player)
        badge = FindBadge(player)
    plan: |
        Combine the score, rank, and badge into one player summary.
    check:
        - result.score == score
        - result.rank == rank
        - result.badge == badge
```

Sequential (`BuildReceipt`): `order` wave 1 → `total` wave 2 → `receipt` wave 3.
Mixed (`CreateLevelSummary`, §8.4): `enemies`, `treasures`, `score` wave 1; `difficulty`, `reward` wave 2; tail last.

**R-GOAL-16** `velme explain` renders waves as "First / At the same time / Finally" directly from this DAG, with no LLM
call ([40-cli](../tooling/40-cli.md)). A conditional block renders as "When …: / Otherwise:", and a `for` binding as
"For each c in cities: …".

**R-GOAL-17** Calls are repeated only by `for` (§4.2) and selected only by `when`/`choose` (§4.1), whose conditions are
source; goals never call themselves (R-GOAL-11). Iteration inside a goal is expressed in IR by collection primitives
([14-builtins](14-builtins.md) §4) and local recursive functions (`letfn`/`apply`, `compiler/21` R-IR-31–32), never by
user syntax; local functions never call goals (D-182).

### 4.1 Conditional calls (D-180)

**R-GOAL-27** A `when` block runs its arm when its condition is true, else its optional `otherwise` arm. A `choose`
block runs the first `when` arm whose condition is true, in source order, else its optional `otherwise` arm;
conditions after the first true one are not evaluated (`runtime/30` R-RUN-29). A
condition is a check expression of type `Boolean` (`VL0204`), whose scope is the inputs and the earlier bindings, with
narrowing ([13-check-dsl](13-check-dsl.md) R-CHK-16). It is evaluated at run time on the parent's budget, like call
arguments; a value error in it fails the parent with its own diagnostic, and the block's arms are `skipped`. The
arguments of a `when` arm's bindings, a `for` binding's list path included, are narrowed by that arm's condition being
true, exactly as R-TYP-22 narrows the `then` branch of `if c then …` (arguments are paths, R-GOAL-08): with
`Redeem(c: Coupon)`, `when order.coupon is not empty: c = Redeem(order.coupon)` type-checks. A `choose` arm is narrowed
by its own condition only, never by the earlier conditions being false, and nothing is narrowed in an `otherwise` arm.

**R-GOAL-28** Every arm of one block binds the same names (`VL0311 BranchMismatch`, naming the missing name and the
arm). A name's type is the join of its arms' types (D-163); arms whose types have no join are `VL0204`, naming the
name and the arms (D-192); without an `otherwise` arm it is `T?`, or `T` itself when
`T` is already optional (so `nothing` then means either "no arm taken" or "the child returned nothing"), and passing
it where a non-optional type is expected is `VL0204`, with help suggesting `otherwise:`. An arm holds bindings or `for` bindings; blocks don't
nest. `result` may be bound in every arm of the final block, as each arm's last line, when that block has an
`otherwise` arm, which makes a wired conditional goal (an exception to R-GOAL-23's "last binding"); without an `otherwise` arm, binding `result` is
`VL0101` (R-GOAL-23). A goal's subtree with no `for` is checked statically by `velme check` (each gate block's most
expensive arm); one with a `for` is metered at run time (§6).

### 4.2 `for` bindings (D-181)

**R-GOAL-29** `name = for x in list: Child(…)` calls `Child` once per item of `list`, a path (R-GOAL-08) of type
`List<T>`. `x` is bound, with type `T`, only in that call's arguments; a name already used by an input or binding is
`VL0306`. A `list` whose type is not a `List<T>` is `VL0204` ("Expected a list, but got {found}", R-TYP-20); for a
`List<T>?` bound by a block with no `otherwise` arm, the help suggests adding `otherwise:`. `for` lines don't nest;
nesting goes through a child goal.

**R-GOAL-30** The binding's type is `List<Child output>`, in list order, and `[]` makes no call. Iterations are siblings
in one wave: they run concurrently, and D-9 applies, reporting the lowest failing index. Assembling the result list is
charged to the parent (`runtime/30` R-RUN-30). A goal's subtree with no `for` is checked statically by `velme check`
(each gate block's most expensive arm); one with a `for` is metered at run time (R-RUN-31).

## 5. What is synthesized (D-5)

**R-GOAL-18** Leaf goal: the LLM returns an IR body over the parameters. Composite goal: the LLM returns a tail IR
expression over the parameters and bindings (bindings appear as `Local`s with their types). In both cases the IR may use
whitelisted built-ins, local functions (R-GOAL-17) and the operations of the goal's declared effects (R-GOAL-24), and
must not contain goal calls; the validator rejects them (`VL0402 IRInvalid`). Wired goals
make no LLM request.

**R-GOAL-19** The LLM sees only child **signatures**, never child implementations (D-11).

## 6. `budget` (D-8)

| Key | Unit | Meaning |
|---|---|---|
| `cpu` | `ms` (whole integer only) | fuel allowance for **this goal's own invocation** (converted to fuel by [30-execution-vibevm](../runtime/30-execution-vibevm.md) §7); does not cover its calls, which carry their own budgets |
| `memory` | `kb`, `mb` (1 mb = 2^20 bytes) | memory allowance for this goal's own invocation (bytes allocated, [30-execution-vibevm](../runtime/30-execution-vibevm.md) §7.1) |
| `calls` | none | max goal invocations in this goal's subtree, itself included — a subtree with no `for` is checked statically by `velme check`, counting each gate block's most expensive arm (`VL0605`); one with a `for` is metered at run time, per invocation of this goal (the invocations started in that invocation's subtree, itself included), and crossing it stops the run with `VL0611`, like every run-time-metered whole-run cap ([30-execution-vibevm](../runtime/30-execution-vibevm.md) R-RUN-31, §7; D-187) |
| `depth` | none | max call depth below this goal — checked statically at `velme check` (same) |

**R-GOAL-20** The effective limit for this goal's own invocation is the minimum of the system cap and the declared
value — a `budget` can only tighten its own invocation's caps, never a caller's or a callee's (D-8, revised
2026-09-27; `runtime/30` R-RUN-17). A declared value above the system cap, an unknown key, a wrong or missing unit, a
non-positive count, a value written with a `.` (D-78: budget values are digit-only whole numbers, `_` allowed; even
`10.0` is rejected, and a fractional size is written in `kb`), or a repeated key is `VL0308 InvalidBudget`.

## 7. `examples` (D-7)

**R-GOAL-21** Each item is `Goal(literal, …) == literal`, optionally followed by `given:` stubs (R-GOAL-31), where
`Goal` is the enclosing goal — the only place a goal names itself. Calling any other goal is `VL0303`; argument/expected types follow R-TYP-20 (`VL0204`); arity `VL0302`.

**R-GOAL-22** Examples run before generated inputs during verification
([22-spellbook-synthesis](../compiler/22-spellbook-synthesis.md)) and by `velme test`. A mismatch is
`VL0502 ExampleFailed` showing the call, expected and received values. The goal's checks are also evaluated on every
example input.

**R-GOAL-31** An example's effect results are stated by its `given:` stubs (`language/10` R-SYN-28, D-178); build and
test never perform an effect ([22-spellbook-synthesis](../compiler/22-spellbook-synthesis.md) R-SYNTH-72–74). Each
stub `op(literals) == literal` is typed against the operation catalog (`language/14` §6, `VL0204`); a `fetch` stub's
literal is an `HttpResponse` record. A `request` stub supplies a bounded `HttpResponse` literal exposing only `content-type`, `location` and
`retry-after` headers (D-278, RFC 0007 §§4–5). A nonempty body on a 204 or 304 response, a header value with DEL or
another ASCII control byte except horizontal tab, or a header value with a leading or trailing ASCII space or
horizontal tab is `VL0204`. A staged
`send` stub must supply `true` (`false` is VL0204). Check the fixed operand ceilings and JSON rules in
`language/14` §6 without project configuration. Stubs are taken verbatim (D-203). A name not in the operation catalog is
VL0310, wrong arity VL0302; check name, arity, capability (VL0310), types (VL0204), then duplicates (VL0203).
A stub naming an effect outside the goal's subtree is `VL0310`. Stubs answer by
(operation, arguments) for the whole run tree of that example; a second stub for the same operation and arguments is
`VL0203` ("already given on line N"). An effect the example performs with no stub is
`VL0505 EffectNotGiven`, quoting the exact call so it can be copied; the rule is strict for `now_ms` and `fresh_seed`
too (P-3). Unused stubs are not an error. Stubs are part of the examples, so they enter `contract_key`. One
`fresh_seed()` stub answers every call in the example's tree, so an example sees equal seeds where a real run sees
distinct ones; a goal that needs one value per item derives it with `random(seed, index)` (`language/14` §3).
Under `velme/0.4`, `today() == "2026-03-20"` stubs `today()` (its literal is a Date by `language/11` R-TYP-37). A
`now_ms()` stub alone also answers `today()`, derived by R-BLT-38; a `today()` stub alone does not answer `now_ms()`
(`VL0505` as before). An example stubbing both must make them agree: checked after the duplicate check and reported
as `VL0204` at the later stub ("`today()` is 2026-03-20 but `now_ms()` says 2026-03-21") (D-240).

Under `velme/0.6` only, `given:` also accepts `now() == "2026-03-20T14:05:00Z"` as an Instant stub
for `clock` (R-TYP-37, R-BLT-46).
Only under `velme/0.6` a `now()` stub supplies exact `now_ms()` and the UTC day for `today()`.
A `now_ms()` stub continues to supply `today()` and supplies `now()` only for a whole millisecond in
R-TYP-44’s range. A fractional or out-of-range stub leaves `now()` unanswered (`VL0505`).
A lone `today()` answers neither finer operation. After duplicate checks reject inconsistent clock
stubs with `VL0204` at the later stub, regardless of order (D-407).

## 8. Worked examples

### 8.1 Complete program

```text
type Player:
    name: Text
    jump_height: Number
    score: Number

type PlayerSummary:
    name: Text
    score: Number
    badge: Text

goal CalculateScore(player: Player) -> Number:
    plan: "Return the player's score."
    check:
        - result == player.score

goal FindBadge(player: Player) -> Text:
    plan: |
        Give the player Gold for a score of at least 1000,
        Silver for a score of at least 500, Bronze otherwise.
    check:
        - result == "Gold" or result == "Silver" or result == "Bronze"
    examples:
        - FindBadge(Player(name: "Lina", jump_height: 3, score: 820)) == "Silver"
        - FindBadge(Player(name: "Tom", jump_height: 5, score: 1000)) == "Gold"

goal BuildPlayerSummary(player: Player) -> PlayerSummary:
    call:
        score = CalculateScore(player)
        badge = FindBadge(player)
    plan: |
        Build a player summary using the player's name,
        calculated score, and badge.
    check:
        - result.name == player.name
        - result.score == score
        - result.badge == badge
```

### 8.2 Nullable result (corrects F-3)

```text
goal FindHighestJumpingPlayer(players: List<Player>) -> Player?:
    plan: |
        Look at all the players.
        Find the one whose jump_height is the biggest.
        Return that player.
    check:
        - if players is empty then result is empty
        - if players is not empty then result is not empty
        - if result is not empty then every p in players has result.jump_height >= p.jump_height
```

### 8.3 Wired goal (AC-RDM-02)

```text
goal Double(x: Number) -> Number:
    plan: "Multiply x by 2."
    check:
        - result == x * 2

goal AddOne(x: Number) -> Number:
    plan: "Add 1 to x."
    check:
        - result == x + 1

goal Main(x: Number) -> Number:
    call:
        doubled = Double(x)
        result = AddOne(doubled)
    plan: "Double x, then add one."
    examples:
        - Main(4) == 9
```

`Main` makes no LLM request; its plan is documentation.

### 8.4 Mixed waves (`CreateLevelSummary`)

```text
type Level:
    enemy_count: Number
    treasure_count: Number
    base_score: Number

type LevelSummary:
    score: Number
    difficulty: Text
    reward: Number

goal CountEnemies(level: Level) -> Number:
    plan: "Return the level's enemy_count."
    check:
        - result == level.enemy_count

goal CountTreasures(level: Level) -> Number:
    plan: "Return the level's treasure_count."
    check:
        - result == level.treasure_count

goal CalculateLevelScore(level: Level) -> Number:
    plan: "Return the level's base_score."
    check:
        - result == level.base_score

goal RateDifficulty(enemies: Number, treasures: Number) -> Text:
    plan: |
        Rate the level Hard for at least 10 enemies,
        Medium for at least 5, Easy otherwise.
    examples:
        - RateDifficulty(10, 2) == "Hard"
        - RateDifficulty(5, 2) == "Medium"
        - RateDifficulty(4, 2) == "Easy"

goal CalculateReward(score: Number, treasures: Number) -> Number:
    plan: "The reward is the score plus 50 for every treasure."
    examples:
        - CalculateReward(100, 0) == 100
        - CalculateReward(100, 2) == 200

goal CreateLevelSummary(level: Level) -> LevelSummary:
    call:
        enemies = CountEnemies(level)
        treasures = CountTreasures(level)
        score = CalculateLevelScore(level)
        difficulty = RateDifficulty(enemies, treasures)
        reward = CalculateReward(score, treasures)
    plan: |
        Combine the score, difficulty, and reward into one level summary.
    check:
        - result.score == score
        - result.difficulty == difficulty
        - result.reward == reward
```

`enemies`, `treasures` and `score` depend only on `level` (wave 1); `difficulty` depends on `enemies`/`treasures` and
`reward` depends on `score`/`treasures` (both wave 2); the tail runs last (AC-GOAL-07).

### 8.5 Good and bad plans

Guidance, not a rule: nothing here is enforced. The plan is the one part of a goal that is read but never verified
(INV-2), so it says **what the goal is for**; exact behaviour belongs in `examples` and `check`, which are verified,
and several steps belong in several goals.

| The goal needs… | Put it in |
|---|---|
| its purpose, in the learner's words | `plan`, one to three sentences |
| a rule that decides the result (threshold, tie, edge case) | `examples` at the boundary, or a `check` |
| several steps | smaller goals joined by a `call` block (§3) |

A drafted program (`compiler/23`) prefers one goal all the same, since each goal is another build trip for the person
confirming it.

A plan that has turned into code has step numbers, variable names, "for each … if … then", or names an algorithm, and
grows after each `VL0403`/`VL0407`. It is as long as code and checked by nothing.

**Code written as prose.** Bad: the plan is an algorithm, and nothing checks that it handles ties the way the learner
means.

```text
goal Rank(score: Number, scores: List<Number>) -> Number:
    plan: |
        Set rank to 1. For each s in scores, if s is bigger
        than score, add 1 to rank. Return rank.
```

Good: the plan states the intent; the examples pin ties down and are verified.

```text
goal Rank(score: Number, scores: List<Number>) -> Number:
    plan: |
        The score's place on the leaderboard, highest first.
        Equal scores share a place.
    check:
        - result >= 1
    examples:
        - Rank(100, [70, 90, 90, 100]) == 1
        - Rank(90, [70, 90, 90, 100]) == 2
        - Rank(70, [70, 90, 90, 100]) == 4
```

**Several steps in one plan.** Bad: three rules in one sentence, and a failure can't say which one is wrong. (`Item`
has `price: Number` and `quantity: Number`.)

```text
goal OrderTotal(items: List<Item>) -> Number:
    plan: |
        Add up price times quantity for every item, take 10% off
        if that is over 100, then add 5 for shipping unless the
        total is over 50.
```

Good: one goal per rule, each with its own boundary examples; `OrderTotal` is wired (§8.3) and makes no LLM request.

```text
goal Subtotal(items: List<Item>) -> Number:
    plan: "Add up price times quantity for every item."
    examples:
        - Subtotal([]) == 0
        - Subtotal([Item(price: 10, quantity: 3), Item(price: 5, quantity: 1)]) == 35

goal Discount(total: Number) -> Number:
    plan: "Take 10% off totals over 100."
    examples:
        - Discount(100) == 100
        - Discount(200) == 180

goal Shipping(total: Number) -> Number:
    plan: "Add 5 for shipping unless the total is over 50."
    examples:
        - Shipping(50) == 55
        - Shipping(51) == 51

goal OrderTotal(items: List<Item>) -> Number:
    call:
        subtotal = Subtotal(items)
        discounted = Discount(subtotal)
        result = Shipping(discounted)
    plan: "Price the items, then apply the discount, then shipping."
```

**Too little.** Bad: the result depends on a choice the plan leaves open, so the AI helper asks (`VL0407`) or, worse,
guesses a rule that passes the check.

```text
goal FindBadge(player: Player) -> Text:
    plan: "Give the player a badge."
    check:
        - result == "Gold" or result == "Silver" or result == "Bronze"
```

Good: the thresholds are domain rules, so they are stated in the plan (§8.1), and examples on both sides of each
threshold make them verified. When `VL0407` asks a question, an example like these is the best answer
(compiler/22 R-SYNTH-32).

```text
    examples:
        - FindBadge(Player(name: "Tom", jump_height: 5, score: 1000)) == "Gold"
        - FindBadge(Player(name: "Ana", jump_height: 4, score: 999)) == "Silver"
        - FindBadge(Player(name: "Lina", jump_height: 3, score: 500)) == "Silver"
        - FindBadge(Player(name: "Sam", jump_height: 2, score: 499)) == "Bronze"
```

## 9. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-GOAL-01 | A goal with neither `plan` nor `result` binding yields `VL0307`. |
| AC-GOAL-02 | `score = CalculateScore("hello")` with parameter type `Player` yields `VL0204` "Expected Player, but got Text.", before any synthesis. |
| AC-GOAL-03 | `value = A(x)` inside goal `A` yields `VL0304`; `A → B → A` yields `VL0304` printing that path. |
| AC-GOAL-04 | `b = Second(a)` written above `a = First(x)` yields `VL0305`, even though a topological order exists. |
| AC-GOAL-05 | `s = Score(x + 1)` yields `VL0303`; `s = Score(player.stats)` type-checks. |
| AC-GOAL-06 | A call to an undeclared goal yields `VL0301`; a wrong argument count yields `VL0302`. |
| AC-GOAL-07 | For §8.4 `CreateLevelSummary`, the computed waves are `{enemies, treasures, score}`, `{difficulty, reward}`. |
| AC-GOAL-08 | §8.3 `Main` builds and runs with the `scripted` provider receiving zero requests for `Main` and passes `Main(4) == 9`. |
| AC-GOAL-09 | Synthesized IR for a composite goal that contains a goal call is rejected with `VL0402`. |
| AC-GOAL-10 | `budget cpu=10ms calls=10001` where the system call cap is 10 000 yields `VL0308`; `budget depth=2` lowers the effective depth to 2. |
| AC-GOAL-11 | An example calling a different goal yields `VL0303`; a wrong expected value at run time yields `VL0502` showing expected and received. |
| AC-GOAL-12 | A binding named `result` whose type isn't assignable to the goal's output yields `VL0204`. |
| AC-GOAL-13 | The §8.1 and §8.2 programs pass `velme check` with no diagnostics. |
| AC-GOAL-14 | `budget cpu=1.5ms` (fractional), `budget memory=1.5mb` (fractional; help suggests `memory=1536kb`) and `budget cpu=10s` (wrong unit) each yield `VL0308`. |
| AC-GOAL-15 | Two goals named `Score` in the same file yield `VL0203`; two parameters named `x` on one goal yield `VL0203`. |
| AC-GOAL-16 | Two `call` bindings named `total`, and a binding reusing a parameter's name, each yield `VL0306`. |
| AC-GOAL-17 | `velme test` runs a goal's `examples` before any generated verification input, and evaluates that goal's `check` items on every example's result too; a check failing on an example's input is reported the same way as on a generated one. |
| AC-GOAL-18 | A binding named `result` written before the goal's last binding, or `result` used as a call argument, yields `VL0101` (D-62); a binding named `result` that is the last binding wires the goal (D-4). |
| AC-GOAL-19 | `effects write, fetch` and `effects fetch, write` give the same signature, whose `effects` member is `["fetch", "write"]`, and the same `contract_key`; a goal with no `effects` line has no `effects` member (R-GOAL-26). |
| AC-GOAL-20 | `effects network` yields `VL0310` naming `network` and listing the capabilities of the selected language version, with `send` included from explicit `velme/0.5`; `effects read, read` in `G` yields `VL0310` "`read` is listed twice in `G`'s `effects` line." at the second `read` (R-GOAL-24). |
| AC-GOAL-21 | A goal with no `effects` line whose `call` block calls a child declaring `fetch` yields `VL0309` naming the child and `fetch` (R-GOAL-25). |
| AC-GOAL-22 | Adding `effects clock` to a child changes the `contract_key` of the child and of its caller (R-GOAL-26). |
| AC-GOAL-23 | A `when` condition of type `Number` yields `VL0204` (R-GOAL-27). |
| AC-GOAL-24 | A `when` arm binding `price` with an `otherwise` arm binding `cost` yields `VL0311` naming `price` and the `otherwise` arm (R-GOAL-28). |
| AC-GOAL-25 | A `when` block with no `otherwise` gives its binding of child output `Number` the type `Number?`; passing it to a `Number` parameter yields `VL0204` with help suggesting `otherwise:` (R-GOAL-28). |
| AC-GOAL-26 | For the `language/10` R-SYN-26 example run with `total` = 600, `choose` runs `BigGift` only and `SmallGift` has no `call` event and is listed in the `gate` entry's `not_taken`; with `total` = 50, `gift` is `nothing` (R-GOAL-27). |
| AC-GOAL-27 | A goal whose final `when` block binds `result` in both its arm and its `otherwise` arm is wired and makes no LLM request (R-GOAL-28). |
| AC-GOAL-28 | For the R-SYN-26 example, `total` is wave 1, both conditional blocks are wave 2 and `result` is wave 3 (R-GOAL-14). |
| AC-GOAL-29 | In a goal whose subtree has no `for`, a goal whose `when` arm calls a wired goal that makes 2 calls and whose `otherwise` arm calls a leaf counts 4 invocations (itself, the wired goal and its 2); `budget calls=3` on it yields `VL0605` at `velme check`, and `budget calls=4` passes (§6, R-GOAL-28). |
| AC-GOAL-30 | `velme explain` renders a conditional block as "When …: / Otherwise:" and `reports = for c in cities: CityReport(c)` as "For each c in cities: …" (R-GOAL-16). |
| AC-GOAL-31 | `reports = for c in cities: CityReport(c)` has type `List<Report>` for `CityReport(…) -> Report`, holds the results in list order, and makes no call for `cities` = `[]` (R-GOAL-30). |
| AC-GOAL-32 | `for player in players: Score(player)` in a goal with a parameter named `player` yields `VL0306` (R-GOAL-29). |
| AC-GOAL-33 | A `for` binding whose calls fail at indexes 1 and 3 fails the goal, reporting index 1, whichever finished first (R-GOAL-30). |
| AC-GOAL-34 | An example with a `given:` stub `fetch_text("https://a.example/x") == 3` yields `VL0204`; a stub for `read_text` in a goal whose subtree doesn't declare `read` yields `VL0310` (R-GOAL-31). |
| AC-GOAL-35 | An example of a goal declaring `clock` that calls `now_ms()` with no stub fails with `VL0505` quoting `now_ms()`; an unused stub raises nothing (R-GOAL-31). |
| AC-GOAL-36 | `for c in total: Score(c)` with `total: Number` yields `VL0204` "Expected a list, but got Number"; a `for` over a `List<City>?` bound by a `when` block with no `otherwise` yields `VL0204` with help suggesting `otherwise:` (R-GOAL-29). |
| AC-GOAL-37 | `result` bound in the arm of a `when` block with no `otherwise` yields `VL0101` ("`result` needs an `otherwise:` arm that binds it too"); `result` in a `when` condition yields `VL0101` (R-GOAL-23, R-GOAL-28). |
| AC-GOAL-38 | With `order: Order` holding `coupon: Coupon?` and `Redeem(c: Coupon)`, `when order.coupon is not empty: c = Redeem(order.coupon)` type-checks, as does `for` over `order.lines` (`List<Line>?`) in an arm whose condition is `order.lines is not empty`; the same call in that block's `otherwise` arm, or in a `choose` arm whose own condition doesn't narrow `order.coupon` though an earlier arm's `order.coupon is empty` is false, yields `VL0204` (R-GOAL-27, R-TYP-22). |
| AC-GOAL-39 | Under `velme/0.4`, an example with `given: today() == "2026-03-20"` runs a goal calling `today()` and sees that date; a `now_ms()` stub alone answers `today()` with its UTC day; a `today()` stub alone leaves a `now_ms()` call `VL0505`; stubs `now_ms() == 1774051200000` and `today() == "2026-03-20"` together (1774051200000 is 2026-03-21 UTC) yield `VL0204` at the later stub; `today() == "2026-02-30"` yields `VL0204` (R-GOAL-31, D-240). |
| AC-GOAL-40 | Under `velme/0.6` a `clock` goal with `given: now() == "2026-03-20T14:05:00Z"` sees that instant. An invalid literal yields `VL0204` (R-GOAL-31). A `now()` stub at `1970-01-01T00:00:00.001Z` supplies 1 and `1970-01-01`. A matching `now_ms()` supplies that Instant. Pair the `now()` stub with `now_ms()` of 2 or an inconsistent UTC day in either order and reject the later stub (`VL0204`) after duplicate checks. With only `today()` neither finer call is answered. With `now_ms()` of 0.5 or 253402300800000, `now()` gives `VL0505`. |
