# 30 — Execution: VibeVM & Reference Interpreter

**Status:** v0.3 · **Area:** RUN
**Read when:** working on the interpreter, the composite-goal scheduler, budgets, failure handling, determinism, traces, effects at run time, recording and replay, or `velme explain`.
**Depends on:** [SPEC](../SPEC.md), [compiler/21](../compiler/21-ir.md), [language/12](../language/12-goals-calls.md), [language/13](../language/13-check-dsl.md), [32-artifacts-cache](32-artifacts-cache.md)

## 1. Purpose & boundaries

VibeVM runs verified IR artifacts: it plans a composite goal's calls as a DAG, runs independent calls concurrently,
enforces budgets, evaluates checks, performs the effects a goal declares through one handler, commits the files a run
saves, and records a deterministic trace. The **reference interpreter** in `velme-interp`
defines what IR means (P-4); the WASM backend ([31](31-wasm-sandbox.md)) must agree with it (INV-3). Artifact
identity and loading are in [32](32-artifacts-cache.md).

## 2. Components

| Component | Responsibility | Crate |
|---|---|---|
| GoalRegistry | goal id → signature, kind, artifact hash (from `velme.lock`), dependencies (hashes are held by the manifest, 32 §3) | `velme-runtime` |
| ArtifactStore | load + re-validate artifacts by hash (32) | `velme-runtime` |
| CallPlanner | per composite goal: binding DAG → waves (static, from HIR/IR `args` and conditions; gates and `for`, R-RUN-29–30) | `velme-runtime` |
| Scheduler | runs ready bindings on a bounded worker pool; applies D-9 on failure | `velme-runtime` |
| EffectHandler | performs, stubs, generates or replays an effect operation; checks the grant and the effect limits; records the event (R-RUN-05, D-184) | trait in `velme-builtins` (D-114); handlers in `velme-runtime` |
| Executor | evaluates one goal body: interpreter (default) or WASM (M7) | `velme-interp`, `velme-wasm` |
| CheckRunner | evaluates lowered checks and examples on every run (D-20), always on the reference interpreter (D-80) | `velme-check` |
| BudgetManager | static call/depth limits, per-invocation fuel/memory/size/recursion/scratch stack, run counters (R-RUN-31), wall-clock watchdog | `velme-runtime` |
| Trace | ordered execution record; source of `velme trace`, `--record`, debugging and telemetry | `velme-runtime` |

## 3. Interpreter semantics (reference)

**R-RUN-01** Values: `Number` (exact decimal, D-36), `Text` (UTF-8), `Boolean`, `Nothing`, `List` (immutable), `Record` (fields
in declared order). Values are immutable and structurally compared.
**R-RUN-02** Evaluation is strict and left-to-right: `binary` left then right (except short-circuit `and`/`or`),
record fields in declared order, list items in order, `let` binds in order, `reduce` its `list` before its `init`,
collection lambdas over elements in list order. Evaluation order is observable only through which error is reported
first, and it is fixed. A failure inside collection lambdas carries a note "this happened at item i of a list
(counting from 0)" for each enclosing item, outermost first; past `MAX_ITEM_NOTES` = 8 (`velme-builtins`) only the
innermost 8 are listed, then one "and N more enclosing lists" note (D-196).
**R-RUN-03** Arithmetic follows `language/11` R-TYP-04..06: exact decimal, half-to-even rounding; division by zero or
overflow is `VL0602`; `-0` results are normalized to `0` (D-36).
**R-RUN-04** Every IR node evaluation costs 1 fuel unit; each element visited by
`map`/`filter`/`find`/`reduce`/`all`/`any` costs 1 more; `==`/`!=` where either operand is a `List`/`Record`/`Entry` value
costs 1 + 1 per pair of values visited — the operands' own pair, every list, record and scalar pair under it —
stopping at the first difference, and each pair of `Text` values of equal byte length compared, at the top or inside,
costs ⌈bytes/64⌉ more (D-83); `sort_by` and every value/text builtin cost what their catalog entry says (language/14
§2, §4, D-52). This **Velme fuel** cost model is part of the semantics — both backends meter it identically (31
R-SBX-05). Its edge cases: `[1, 2] == [1, 2]` visits three pairs, so costs 1 + 3; lists of different lengths differ
once their own pair is visited, before any item, so they cost 1 + 1; texts of different byte lengths differ before any
byte, so they add nothing, as empty text doesn't; whether an operand is a `List`/`Record` is decided by the runtime
values, so one compared with `nothing` costs 1 + 1, and `nothing` with `nothing` (like any two scalars) just 1. Values
share their parts, so a comparison can visit far more pairs than its values take bytes; since every pair visited is
paid for, the work never outgrows the fuel: `==`, `!=` and `contains` charge as they compare and stop with `VL0601`
once the fuel runs out, never after the whole walk (D-83). A `builtin` node charges its unit on entry like any node,
evaluates its arguments, computes, then charges the rest of its catalog cost; a failure while computing wins over fuel
on that last charge — size errors included: `range(20000)` with `max_fuel = 10` is `VL0606`, not `VL0601`. Allocating the
result is part of computing it, so memory is checked there too: when one step would pass both limits, the first crossed in
this order is reported — the entry charge (`VL0601`), then computing and allocating the result (`VL0604`, or `VL0606` for
a size limit), then the remaining fuel (`VL0601`) (D-88). Within the computing step a size limit is found before the
result is allocated, so `VL0606` wins over `VL0604`, and `VL0602`, raised while computing, wins over both. A builtin whose cost follows from its arguments' sizes (`length`
of a text, `concat`, `range`) checks its result's bytes and then its fuel before the work, so it never computes or
allocates what it can't pay for; the outcome is the same.
The additional membership traversal cost is part of this same cost model (R-RUN-27):

| Named cost | Fuel | Charged before |
|---|---|---|
| `DOMAIN_VISIT_FUEL` | 1 | each visited type/value pair, including domain/base and container wrappers |

Map costs ([RFC 0003](../../../rfc/0003-maps-and-group.md), D-214): let `w(k) = 1 + ⌈UTF-8 bytes/64⌉` for Text and 1 for Number or Date (day number, D-405), and `L(m) = ⌈log2(m + 1)⌉`. Excluding lambda bodies, `group_by` and `to_map` cost `1 + n + (L(n)+1) × Σ w(kᵢ)`; `map_lit` costs `1 + (L(n)+1) × Σ w(kᵢ)`; `get` and map `contains` cost `1 + L(m) × w(k)`; `keys`, `values`, `entries` cost `1 + m`; map `length` costs 1. Entry equality is structured pair-visit equality (R-IR-34).

Only under `velme/0.6` apply R-BLT-41–48 including missing fields, omission, Instant text scans,
list concatenation, Text access and JSON pieces (D-405). At each goal argument receipt and goal
return, the receiving or returning invocation pays for one R-TYP-41 walk, even on ordered data.
Wires, gate joins and `for` collections add no pass. Skip branches whose static type contains no
map. Charge 1 on visiting each record, list, optional and map, counting each shared occurrence.
Each map additionally costs `1 + n + (L(n) + 1) × Σ w(kᵢ)` (R-RUN-39). Map-free values cost
exactly as before (D-403). On `decode_json`, debit each map’s ordering term `(L(n) + 1) × Σ w(kᵢ)`
at that map’s closing brace before sorting, repeats included (`VL0601` there before any sort or
allowance; discard the index with the frame), while summing the result’s total logical memory
(§7.1) and the remaining boundary-pass fuel for target type `T` (every term above except those
prepaid ordering terms). Once the whole document is valid, charge the memory total once
(`VL0604`), then the remaining fuel total once (`VL0601`), matching 0.5 `decode`’s memory-first
result charge, and build the ordered value in one linear read, sorting each map at its closing
brace with no further scratch charge (D-214, D-403, R-RUN-39). A source map literal pays the
`map_lit` cost alone for its ordered slots (R-TYP-43). Only a subsequent boundary incurs the
separate pass.

Only under `velme/0.6` the equality node’s entry unit supplies the map comparison base. At nested
positions the enclosing pair visit supplies it instead. Unequal lengths, two empty maps or a map
against `nothing` need nothing further. For equal nonzero lengths walk the left paid index in R-TYP-42
order. Charge exactly `1 + L(n) × w(k)` per lookup on the right, entry included, then ordinary recursive
value comparison on a hit. No additional key or entry pair charge. Stop at the first missing key or
different value. List `contains` uses this comparison. Equality never sorts or substitutes one equal map for another.

These charges are normative even if implementations do a
constant factor more work.

Text/CSV costs ([RFC 0004](../../../rfc/0004-text-and-csv.md), D-224–231) are their `language/14` §2 entries, with
`b(t) = ⌈UTF-8 bytes of t/64⌉`, charged in full, never progressively: the input terms at entry before any work, the
output terms after the output's size is counted (with the `slice` rule below) and before it is written, so no partial result is ever allocated and
Text `contains` pays its whole product even on an early match. For the RFC 0004 builtins, the order per call is entry fuel (`VL0601`), size check
(`VL0606`: `max_list_size` for a List result; a Text result is bounded by memory alone, like `concat`, and
`max_output_bytes` applies only to a goal's result), output fuel (`VL0601`), memory charge (`VL0604`), write; `VL0602` (an empty `replace` pattern, a bad index,
bound, `places` or a result past the Number range) is raised before the size check. List `at`, `starts_with`, `ends_with`,
Text `contains`, `round` and `to_text(Text)` allocate nothing; IR `add` on Texts costs what `concat` costs. None pushes
a scratch frame (R-RUN-39 unchanged). Legacy `split` retains D-88's order: size, memory, then output fuel.
For List `slice`, the bounds determine the output item count. After checking the bounds and item count limit, charge
that known output fuel before walking the items to size their logical bytes for the memory charge.
Only under `velme/0.6`, Text `at` and `slice` charge 1 on entry, evaluate operands, then prepay
`b(input)` (`VL0601`) before checking scalar indices and bounds (`VL0602`). Charge the returned Text
once under §7.1 (`VL0604`), even when shared. Neither has output fuel or an item limit (R-BLT-47).
For `split` and `split_csv`, the size pass stops counting at `max_list_size` + 1, before output fuel; `VL0606`
reports "more than N items", with N = `max_list_size`, rather than scanning the rest for an exact count (D-233).

A bottom-up merge sort has at most `L(n)` levels. Each comparison is charged to the emitted key, bounding each level by `Σ w`; the extra `Σ w` pays the adjacent duplicate pass. Binary search needs at most `L(m)` comparisons of at most `w(k)` each. These counts bound one sort. Only under `velme/0.6` the instruction backstop also covers the second sort and the fixed number of linear text reads on successful decode (R-SBX-12); the interpreter's BTreeMap constant factor is absorbed by the watchdog, and the WASM backstop covers a 64-byte comparison per fuel unit (D-214).

**Dates (`language/14` §2.3).** Every Date builtin costs its catalog fuel: 1, except `parse_date` (`1 + b(input)`,
or `1 + b(text) + b(pattern)`), `format_date` (`1 + b(pattern) + b(output)`), `to_text(Date)` (2) and `minimum`/
`maximum` over Dates (`1 + n`), charged in `language/14` §2.2's order (entry, then output terms before the write); `field` on a
Date costs the node's 1. A Date occupies a Number's memory (§7.1, D-89). The calls that can raise `VL0602`
(R-BLT-32) have no output terms, so it follows only their entry charge.

**R-RUN-05** No I/O, clock, randomness or global state is reachable from the interpreter except through an `effect`
node (`compiler/21` R-IR-28), which the validator admits only for an operation of a capability the goal declares
(INV-4). The interpreter performs it only by calling the `EffectHandler` the runtime passes in, with the invocation
path, the ordinal, the operation and its arguments; the trait and its value types live in `velme-builtins` (D-114),
and the real, stub, generated and replay handlers in `velme-runtime` (D-173, D-184). The **invocation path** `P` is a
JSON array from the run's root goal (`[]` for the root): each step is a binding name, and a `for` iteration adds its
index as a number after it, e.g. `["reports", 2, "weather"]`; a gate arm adds no step, since only one arm runs and binding
names are otherwise unique in the goal (`language/12` R-GOAL-10, R-GOAL-28, `VL0306`). The **ordinal** `k` counts every effect operation of one invocation from 0, a failing
one included. The same `P` and `k` key records and `effect` events; stubs answer by operation and arguments instead
(`language/12` R-GOAL-31). `now_ms()` is read once per run, when execution starts (after any `--build`), and every
call in the run returns that value. Under `velme/0.4`, `today()` is the UTC date of that same reading
(`language/14` R-BLT-38, D-240): a handler operation like `now_ms()`, with the `clock` grant check and one step of
`k`, 0 result bytes and no per-call event (R-RUN-37), so a recording and a replay carry only `now_ms` as before.
Only under `velme/0.6`, `now()` follows the same handler, ordinal and event rules. Convert the
run's frozen reading to an Instant (R-BLT-46). Stubs follow R-GOAL-31 and generated cases R-SYNTH-73.
`fresh_seed()` is the first 8 bytes of the BLAKE3 of the canonical `{"n": k, "path": P, "run_seed": S}`, read as a
little-endian u64 and shifted right by 1, `S` being the run seed (`--seed N` or the operating system's RNG masked to
53 bits, so in [0, 2⁵³), and recorded, D-201), so
concurrent goals get distinct seeds and no result depends on scheduling (INV-3). `random` stays a pure builtin of its
arguments (D-22).
**R-RUN-25** Validated IR never fails for lack of stack, on any backend: its nesting is bounded, statically for the
expression levels below and at run time for local recursion (`max_recursion_depth`, R-RUN-35), which adds at most
256 × 64 levels (256 frames, each a function body of at most 64 levels, `compiler/21` R-IR-31) on top of the figure
below. Evaluation nests at most one level per expression level — `compiler/21` §7's 128 for a goal body; for a lowered check
or example, the one source line it comes from, within `language/10` D-71's 32 levels of nesting and 256 chained
operators, times the few nodes a surface form lowers to (`language/13` R-CHK-11). Validating, comparing, rendering,
encoding and dropping a value, and the validator's walk over its type, nest one level per level of the value. An
invocation's inputs nest at most 128 levels (`MAX_DEPTH`, `tooling/40` R-CLI-07); its call bindings and literals nest
at most max(T, 512) levels, T being the deepest type the program declares (finite: no type is recursive, `language/11`
R-TYP-18) and 512 `MAX_JSON_DEPTH`, which bounds the stored IR document, so a literal and every type a `list` node
spells (the artifact holding it adds one level, `runtime/32` R-ART-10). A goal body adds at most `MAX_NODES` / 2 = 5 000
levels to that, since each level takes a node and one under it; the most it can reach is 3 331 levels by `map`
(`(MAX_NODES − 5) / 3`: a `let`, the first binding, three nodes per level and a use) on top of a literal nearly 512
deep. A goal's output nests no deeper than its declared type. `decode` walks the members it skips iteratively, so
unknown JSON nests no stack (`language/14` R-BLT-13–16). The CLI runs every command on a thread with a 64 MiB
stack, which a test at that deepest value checks (a debug build needs between 4 and 8 MiB), and a second test at the
deepest local recursion (256 frames of 64-level bodies); the M4 worker pool and the
M7 WASM backend (31 §3) must size their stacks for max(T, 512) + 5 000 value levels plus that recursion, or walk values
iteratively. The WASM figure is `runtime/31` §6's WASM stack row (`MAX_FN_LOCALS`, D-184).

**R-RUN-35** Local functions (`letfn`/`apply`, `compiler/21` R-IR-31–32): `apply` charges its entry fuel (`VL0601`),
evaluates its arguments left to right, then checks the depth. A depth above `max_recursion_depth` = 256 frames per
invocation is `VL0610`, and the function's body does not run. Functions never call goals, so they spend no goal
calls and leave the goal graph unchanged (R-GOAL-11).
**R-RUN-36** Frames of local recursion are not charged memory (§7.1). Tail calls aren't special. Termination comes
from fuel (`max_fuel`, `VL0601`), not from any static bound on the recursion (D-182).

## 4. Composite goal execution

```
run(goal, input)
  0  entry goal only: compare its transitive effect set with the effective grant (tooling/41 R-SEC-14–15)
                                                             fail → VL0802, no goal runs
  1  look up artifact via lock → load + validate (32)          fail → Unavailable / ValidationFailed
  2  decode/validate input (requested goal or verification entry only), including deep domain membership; debit invocation fuel (D-23, R-RUN-28)
                                                             fail → VL0902 (budget errors retain their code)
  3  build waves from `calls` args and conditions (R-IR-10)
  4  for each wave: evaluate its call arguments and conditions, then run all its bindings concurrently
     (each = recursive run of the child; a gate's taken arm in sub-waves, each sub-wave's arguments
     evaluated when it starts; a `for` once per item, R-RUN-29–30)
  5  collect results in source order; on failure apply D-9
  6  evaluate the tail `body` with inputs + bindings as locals
  7  validate output domain membership, deeply              fail → VL0504
  8  run checks on (inputs, bindings, result)                  fail → VL0501
  9  enforce output size; stage the output's `OutputFile`s if the goal declares `write` (R-RUN-33); return value + trace
 10  top-level run only, once it has succeeded: commit the staged files (R-RUN-34)
```

**R-RUN-06** Waves are computed statically: a binding's wave is 1 + the max wave of the bindings its args reference
(inputs are wave 0). A `when`/`choose` block's wave is 1 + the max wave of everything it references, its conditions
and every arm's arguments included; the taken arm's bindings run in sub-waves of that wave (R-RUN-29). A `for`
binding's iterations are siblings in its one wave (R-RUN-30). Source order never implies execution order (§9); the
learner-visible model is the wave list.

**R-RUN-29** Only under `velme/0.6`, a gate join passes on the chosen result with its maps already ordered.
Conditional calls (`language/12` R-GOAL-27–28, `compiler/21` R-IR-29, D-180). A block's conditions are
evaluated by `velme-runtime` through `velme-check` on the parent invocation's budget, like call arguments (D-91),
when the block's wave starts, in source order. A `choose` block's conditions are evaluated only up to the first true
one; later ones are not evaluated, charged or traced, as `and`/`or` short-circuit (D-89). The taken arm is the `when`
arm if its condition is true, else the `otherwise` arm; for `choose`, the first true `when` arm, else the `otherwise`
arm. With no arm taken (no `otherwise`), every binding of the block is `nothing` (its `T?` type, or `T` when that is already optional, R-GOAL-28). The
arguments of an arm not taken are never evaluated, and its bindings run nothing: they are not calls, so they produce no
`call` event and no `results[].calls[]` entry, and are listed in the `gate` entry's `not_taken` (the human view prints
them as "not taken"). Each sub-wave of the taken arm has its arguments evaluated, in source order on the parent's
budget, when that sub-wave starts. Within a wave, units are opened in source order: a call's arguments; a block's
conditions, then its taken arm's first sub-wave's arguments. Sub-wave k > 1 of every taken arm of the wave runs
together, in lockstep, once sub-wave k − 1 of all of them has finished; a failed call doesn't stop the other arms,
which run their sub-waves to completion (R-RUN-09), and only the lines that use a failed one, directly or not, are
`skipped`; the first failure in source order fails the parent, and later waves don't start (D-192). A value error in a
condition fails the parent with its own diagnostic, not wrapped in a child's, and every binding of the block is
`skipped` (R-RUN-17); one in a sub-wave's arguments fails the parent the same way, and the arm's remaining bindings are
`skipped`. The trace gains a `gate` entry per block evaluated (§8),
`{form, conds: [{text, value}], taken, not_taken}` (D-189): `form` is `"when"` or `"choose"`; `conds` lists each
condition evaluated, in source order (one for `when`, up to the first true one for `choose`), with its source text
and value; `taken` is the 0-based index of the arm taken, counting arms in source order with `otherwise` last, absent
when no arm is taken; `not_taken` lists the lines of the arms not taken as `{arm, binding, goal}`, `arm` counted as
`taken` is. Each line of an evaluated block appears as its `call` events (one per item for a `for` line, none when its
list is `[]`) or once in `not_taken` (D-192, D-194). On a
condition's value error, `conds` ends at the failing condition, which has no `value`, there is no `taken`, every line
is a `skipped` call and `not_taken` is `[]`; a block whose wave never starts has no `gate` entry and every line
`skipped`. `velme explain` renders the block as
"When …:" and "Otherwise:" with each arm's lines under it. A goal's subtree with no `for` is checked statically by
`velme check` (each gate block's most expensive arm); one with a `for` is metered at run time (R-RUN-31).

**R-RUN-30** Only under `velme/0.6`, a `for` preserves list order and passes on each result with its maps already ordered.
Loops (`language/12` R-GOAL-29–30, `compiler/21` R-IR-30, D-181). `name = for x in list: Child(…)`
calls the child once per item of the list, in list order, binding `x` to the item for that call's arguments only;
`[]` makes no call. The iterations are siblings in the binding's wave: they run concurrently on the worker pool, and
D-9 applies among them, the lowest failing index being the one reported (R-RUN-09). The binding's value is the list
of the children's outputs, in list order. Assembling it charges the parent invocation 16 bytes plus the items' memory
(§7.1, D-89) and 1 fuel per item; a failure there is the parent's own, ranked at the binding's source position among
its wave's failures (R-RUN-09), the others its notes (D-194). Each iteration's `call` trace event gains `index`, its
item's index from 0; the iterations stand at the binding's source position, in index order (the order D-191's budget
walks). A `for` binding whose wave or sub-wave never starts has one `skipped` `call` event, without `index`; over `[]`
it has no `call` event and no `results[].calls[]` entry (D-194). `velme explain` renders the line as "For each c in
cities: …".
**R-RUN-07** Concurrency runs on Tokio; interpreter evaluation (CPU-bound) runs on a bounded blocking pool sized by
`--jobs` (default: available CPUs). Results are identical for every `--jobs` value, including 1 (INV-3).
**R-RUN-08** No memoization across calls in v0.1: the same child called twice with equal arguments runs twice (keeps
call counts and traces simple and static).

Worked example (12 §8.4) — `CreateLevelSummary`:

| Wave | Bindings |
|---|---|
| 1 | `enemies = FindEnemies(level)`, `treasures = FindTreasures(level)`, `score = CalculateScore(player)` |
| 2 | `difficulty = EstimateDifficulty(enemies)`, `reward = CalculateReward(treasures, score)` |
| tail | `CreateLevelSummary` body over all five bindings |

**R-RUN-26** Each goal whose output type contains a reachable domain validates its output before its own `check:` assertions,
including wired/composite goals and every child invocation. Walk the value depth-first in record declaration order
and List index order. Only under `velme/0.6`, order maps before this walk and visit their values
in key order, including through nested maps. Only under `velme/0.6`, append each map key to
the failing path as a bracketed JSON string, including Date keys: `result["a.b"]`, `result[""]`,
`result["2026-03-20"]`. Escape controls per R-CLI-17. Visit through `?` only when non-`nothing`. Precomputed type reachability skips branches
containing no domain; a wholly domain-free input/output pays no membership fuel. At a Domain, check membership of the complete
base-valued value, then visit its base structure for nested domains. A record domain's condition may relate fields.
Use R-CHK-15's full source condition, evaluated from validated HIR by `velme-check`'s reference evaluator, also when
the body backend is WASM. Closed sets compare exact Text values without normalization. False or a value error is
`VL0504`, naming the goal, domain and first failing path (`result`, `.field`, `[index]`), with the condition/value-error
cause. No own checks run after this failure; child failures propagate under R-RUN-09–10. Budget failures (R-CHK-08:
`VL0601`, `VL0603`, `VL0604`, `VL0606`) retain their code rather than becoming non-membership.

**R-RUN-27** The membership walk lives in `velme-check`. Only `velme-runtime-core` calls it around each backend
invocation, including the reference runner used for verification. The native facade `velme-runtime` delegates to
the core. The walk is not a WASM host import;
`velme-wasm` and `velme-interp` do not depend on `velme-check` (INV-9, R-CMP-01). The runtime passes the remaining
invocation fuel after input validation to the body: for WASM this is its initial `velme_fuel_left`, and for the
interpreter the equivalent remaining meter. Output validation starts with the fuel left reported by that backend;
it never resets to the original budget. Own checks then use the invocation's remaining fuel (R-CHK-08).

Debit `DOMAIN_VISIT_FUEL` (R-RUN-04) before each visited type/value pair, including the Domain wrapper, its base,
visited record fields, list items and optional wrapper. A Domain always includes its base visit, even for a scalar;
`nothing` has no child visit. Repeated paths to a shared immutable value each pay. At a Domain evaluate one predicate:
closed-set membership scans the immutable declaration's members without constructing/allocating a List, using
`contains`'s catalog fuel (1 plus each scanned equality's cost, including Text blocks), stopping at the match or
exhaustion. There are no synthetic list/literal-node charges or per-validation membership allocations.
A `where` uses the complete source expression once in source evaluation order, including simple bounds;
`value is whole` lowers per R-CHK-13. Charge expression nodes, builtins, comparisons and Text work by R-RUN-04 and
`language/14`; do not charge extracted bounds again. Predicate allocations count against the same invocation memory
limit on both body backends, with the same size/error ordering. Debit before work and stop at exhaustion with
`VL0601`. Runtime orchestration invokes the same walk/evaluator around interpreter and WASM bodies, yielding equal
failure paths, fuel and allocation accounting; WASM's base representation does not erase contracts.

**R-RUN-28** Only under `velme/0.6`, order input maps before membership, including those nested inside records and domains.
Visit map values in key order and append bracketed JSON keys to the parameter path as in R-RUN-26,
including Date keys and R-CLI-17 control escaping.
A record field is written differently on the two sides: a `VL0902` input path names its JSON key, as the caller wrote
it, and a `VL0504` output path names the Velme field (R-SYN-30).
After base JSON decoding and before executing a requested goal, apply the same deep membership walk
to its inputs. A non-member is `VL0902 InvalidInput`, with parameter/field/index path, domain and cause; the CLI
exits 64 and executes no goal body. A condition's value error is a non-member; a budget failure (R-CHK-08: `VL0601`, `VL0603`, `VL0604`, `VL0606`) retains its code.
Input validation and output validation share that invocation's fuel budget with the body (R-RUN-27). Verification
and examples enter through the same runtime input walk, debit the same fuel, and include those debits in
`max_fuel_observed`, so that value predicts `run`. A generated/example input failing membership indicates a Velme
bug (`VL0607`), not user JSON `VL0902` or an ordinary non-member counterexample, because analysis has already refused an example literal outside its domain (`velme_synth::domain_passes`: source-literal membership, then the scarcity probe); a front end that runs a program must have run it (`build`, `test_goal` and `run_goal` state this); predicate budget errors still keep
their codes. The runtime calls this walk only at the requested JSON or verification/example entry, not again for
statically typed inter-goal arguments; every producer's output is checked as above.

**R-RUN-40** Locked branch coverage (D-257 (3)). The reference interpreter observes the selected goal's original
locked leaf body or composite tail, including nested expression bodies, lambdas and local functions. Wired goals
have no sites. Compiler-owned call gates, call arguments, checks, child bodies and builtin internals are outside
the report. Each site's `path` is a JSON Pointer into the IR of the original locked artifact identified by the CLI
result's `mutation.artifact_hash` (R-CLI-36). It may be `/body` itself or a pointer below it. The hash and path together
identify the site.
Use R-IR-39's path spelling and typed preorder. The `kind` values and outcome strings are closed under D-259
and D-111. Report the outcomes as strings in the order shown, including `"true"` and `"false"`:

| Site kind | Outcomes |
|---|---|
| `if` | `then`, `else` |
| `and`, `or` | `rhs`, `skipped` |
| `unwrap_or` | `present`, `default` |
| `filter`, `find`, `all`, `any` | `true`, `false` (predicate result) |

An `unwrap_or` whose default is exactly `at(e, length(e))`, with both occurrences of `e` empty lists of the
same item type, has no site (R-SYNTH-89, D-388). Its default is unreachable by construction in a narrowed read.
For `if`, `and`, `or` and `unwrap_or`, record no hit if the condition, left operand or optional operand fails.
Once that expression resolves, record the choice before evaluating the selected arm, right operand or default.
For a collection predicate, record `true` or `false` only after that item's predicate returns a Boolean. A failing
visit, an empty collection and an unvisited item record nothing. Calls and recursion into a local function hit
the same lexical site for each decision in that function. Observation costs no Velme fuel and preserves values,
traces and failure behaviour.

Combine hits across visits and cases in the baseline suite (R-SYNTH-86): all examples, then the generated inputs
actually obtained from up to `max(0, 64 − E)` slots for `E` examples. Publish the union only in a completed
analysis after every selected goal has passed its baseline. A failed baseline or abort suppresses the whole
report even if some hits were recorded. A completed zero-case baseline still lists its static sites, each with
empty outcomes. Coverage lists every eligible site within IR limits. The R-IR-39 cap of 64 attempts applies
to mutants only. The denominator counts both outcomes of every site, including unreachable sites.

The report has `branch_coverage { covered, total, sites: [{path, kind, covered}] }`. The top-level counts are
outcomes and each site's `covered` lists its selected outcomes. The report excludes visit counts, input values,
payloads and timings. Its bytes are independent of `--jobs`. See R-SBX-17–18 for backend scope.

For `velme/0.3` and `velme/0.4`, site eligibility, decision semantics, outcome vocabulary and order, and
resolvable `/body` pointers in typed preorder are frozen for equivalent bodies (D-259). Artifact hashes
follow the original artifact's codec. P2 reuses these identities and decision observations.

**R-RUN-45** Finding questions (D-385, D-387). For a locked program, its main goal, a number from 1 to 3 and the inputs
already asked about, the runtime finds that many questions or fewer. The interpreter observes the locked body of every
goal in the main goal's call closure, with the sites, outcomes and rules of R-RUN-40, including its exclusion of the unreachable
`unwrap_or` default (D-388), so observing costs no fuel and
changes no value, trace or failure. A wired goal has no sites, and neither has a local function named
`__v<n>`, which `//` or `%` added and nobody wrote (R-SYNTH-89): its calls and arguments still count. The report of R-RUN-40 stays one goal's own body.

- **Tried.** Every example of every goal of the closure runs on its own goal, then every input already asked about on the
  main goal. Each has the limits of an ordinary run. The outcomes they select are tried, up to its failure for one that
  fails. Such an input is never asked about again.
- **Candidates** are whole inputs of the main goal. First come one-change variants of its examples, in source order; then
  the generated inputs of R-SYNTH-48, in their order. A variant changes one part of one input, a field, an item or an
  optional value included. The kinds of change of one example take turns, one change each, in this order:

| Kind | Changes of a part |
|---|---|
| Boolean | the other value |
| Number, constants | each Number constant, then 1 more and 1 less than it |
| Number, value | 1 more, 1 less, 0, the other sign |
| Date, constants | each Date constant, then the day before and the day after it |
| Date, value | the day after, the day before |
| Optional | `nothing` |
| List | without one item |
| List | with one item twice |
| List | empty |
| Text, constants | each Text constant, then empty |
| Text, lines | without one line |
| Text, lines | with one line twice |
| Text, cells | one cell empty, then as each Text constant |
| Text, cells | one cell as each Number constant, then 1 more and 1 less than it |
| Text, cells | one cell that reads as a Number, with the other sign, then 0 |

  Constants are the literals of the closure's locked bodies, the main goal's first, in typed preorder and each once;
  `date(…)` and `parse_date(…)` of literals are Date constants. Line changes are for a text of several lines, and cell
  changes for one of several lines or cells. A cell is what stands between `,`, `;`, a tab, `|` and the ends of its line.
- A candidate is skipped when it isn't in the domain of its type, equals an example's input or an earlier candidate, or is
  longer than 16 KiB as JSON. One whose run fails, for a false check of any goal or any other reason, or whose answer is
  longer than 16 KiB, is no question.
- **Choice.** The first candidate that selects an untried outcome of the main goal's own body is the next question. When
  there is none left, it is the first that selects one of a goal below it. Every outcome a chosen input selects is then
  tried. An outcome no candidate selects is never reported.
- **Bounds.** The search ends with what it has found, without an error, after 8,000 candidates, 2,000 candidate runs or
  150,000,000 fuel. The examples and the inputs already asked about count toward the fuel, and none is found if it ends
  before they have all run. Besides its own fuel a run costs 2,000, 4 for each byte of the source and 2,000 for each
  invocation. No run starts with less than `max_fuel` left. A candidate's run has at most 1,000 invocations and 4 MiB of
  output, and one body 8 MiB of memory. The memory of a run is bounded too, 80 MiB for an example or an input already
  asked about and 48 MiB for a candidate, with the same charge for a call and a value on every platform. The candidates
  kept because they select an outcome of a goal below hold at most 1 MiB as JSON. No clock ends a search, so the same
  program and request give the same questions everywhere (INV-3).
- A closure with any effect has no questions.

A question holds the input and the answer as canonical JSON, the outcomes that made it the choice (goal, path, kind and
outcome), and its **steps**: each call to another goal in that run, a call before the ones it makes, with goal, inputs
and answer. Equal ones are given once. The steps end at the first that would pass 40 steps or 64 KiB, and the number left
out is given.

### 4.1 Effects at run time (v0.3)

A goal's effects, their operations and results are `language/12` R-GOAL-24–26 and `language/14`'s catalog; grants,
the fixed floor and approval are `tooling/41` R-SEC-14–15. This section is what the runtime does with them. A path or
host outside the grant, or refused by the floor, is `VL0803`. A refusal from the path's text alone depends only on the
arguments; one found while walking (a link, a file identity) depends on the file system and is recorded as the
operation's failure (R-RUN-37, D-201). Likewise a fetch refusal found after the DNS lookup or on a redirect hop depends
on the network and is recorded as the operation's failure (D-202).

**R-RUN-32** Fetch retries and fetch time (D-176). A request is retried at most `fetch_retries` times (R-RUN-31), and
only after a timeout, a connection reset, a DNS failure, or a final status of 429, 502, 503 or 504; no other 4xx
status is ever retried, and only GET exists. A retry starts from the original URL, rechecks every hop and uses
the same credential snapshot (R-SEC-19). A 401 or 403 response, a policy refusal, a response header cap overflow,
or a reflection failure is never retried. The backoff is exponential and deterministic, 0.5 s, 1 s, 2 s and so on,
with no jitter. A `Retry-After` header in delta-seconds form replaces that attempt's backoff, capped at
`fetch_timeout`; its HTTP-date form is ignored and the backoff applies (reading it would need a clock). Every attempt
and every wait counts toward `fetch_max_wait`; the request counts once toward `fetch_max_ops`. Only the final result is
traced and recorded, with the retry count and proxy metadata (R-RUN-37). The watchdog's (`VL0603`) clock stops while at least one fetch
is waiting (R-RUN-24), and `fetch_max_wait` bounds the wall time during which at least one fetch is in flight (the union of those
intervals, not their sum), so the paused time is what `fetch_max_wait` bounds: when it runs out, the current attempts
stop and the requests fail with `VL0609` naming `fetch_max_wait`. Only unfinished attempts fail so: a request whose
response has completed, or that the floor or grant refused with `VL0803`, keeps that outcome (D-202). That failure depends on timing, so it is recorded
like an effect failure and is not a monotone verdict (R-RUN-31). Reads open regular files only, so their wait is
bounded by `read_max_ops` × `read_max_bytes`; a FIFO, device or socket is `VL0608`. A file past `read_max_bytes` is
`VL0608` too, its reason naming `read_max_bytes` with help to raise it, like a body past `fetch_max_bytes` (D-177); it
is an effect result and is recorded as one. `list_files` (D-201) charges the bytes of every name it scans to
`read_max_bytes`, whatever order the directory gives them in, and is `VL0608` past it; it keeps at most
`max_list_size` + 1 names, so more than `max_list_size` is `VL0606`; it leaves out every name `read_text` would refuse
(R-SEC-14's characters and Windows names), so each path it lists can be read; a name that isn't UTF-8 is `VL0608`.

**R-RUN-33** Only under `velme/0.6`, staged writes and sends see values after R-TYP-41 boundary ordering.
Staging writes (`language/11` R-TYP-34, D-174). A goal declaring `write` saves files only by returning
`OutputFile` values. When such a goal succeeds (output membership and checks pass), its output is walked in type
order, like R-RUN-26, and every `OutputFile` found is **staged**, each path checked against the `write` grant and the
floor (`VL0803`, failing the staging invocation; it depends only on the path). Staging counts toward `write_max_files`
and `write_max_bytes` per run (`VL0611`, R-RUN-31), by distinct file (D-206): `write_max_files` counts distinct paths
under R-SEC-14's folding, and `write_max_bytes` the bytes of each distinct (folded path, text) once, so an ancestor
returning its children's files, or a `for` whose items stage one identical file, pays for each file once, while one
path staged with two texts is one file whose two texts both count (and is `VL0612` at commit); each text is already capped by `max_output_bytes`. **Staging
order** is canonical, never completion order: invocations in invocation-path order (source order of bindings, `for`
index ascending, depth-first), then each output's type-order walk.

Build, test and lock re-verification never stage writes: `OutputFile`s are compared as values, write limits are
inert, and neither lexical floor VL0803 nor duplicate-path VL0612 is checked there (D-203, R-SYNTH-74).

**R-RUN-34** Committing writes. Staged files are committed only after the whole top-level run succeeds, in staging
order and in two phases. First, every file is written to a temporary file in its target directory, creating missing
directories inside the grant, with each path checked again against the grant and the floor, no link followed unless
`write_follow_symlinks` says so (`tooling/41` R-SEC-14, T-17). Commit walks each path from the grant root by
directory handle, never following a link unless `write_follow_symlinks` allows it (`cap-std` handles with no-follow
opens on every platform, directories it creates included, D-201), and writes and renames within that handle, so the
path checked is the path written. A relative grant's own missing directories are created; a missing absolute grant
directory is `VL0608` and is not created. A temporary file has a fixed-length name (`.velme-` and 24 hex digits,
`.tmp`), so a final name that fits never makes it too long; one replacing a file is created owner-only and then given
the replaced file's permission bits, less setuid, setgid and sticky, before the rename, and a new file gets the default
mode less the umask. Off Unix the only such bit is read-only: a replaced read-only file is made writable just before
its rename and the new file read-only just after, so the replacement succeeds as on Unix. A path refused there is `VL0803` and a failed temporary write `VL0608`, each naming the path;
either way every temporary file and every directory the commit created is removed, and nothing is written. Check
every destination against the user-store floor before setting anything aside, then check each again before
publishing it. With user-store protection configured, set the existing destinations aside in their pinned
directories under the same temporary-name convention before publishing any output (D-273). The old contents are
kept in their original files and do not count toward the run's write quota. Publish the staged files by rename
and remove the set-aside entries on success.

A protected destination is `VL0803`. If a final check refuses a destination, restore the set-aside files by rename,
preserving their identity, and remove published outputs whose destinations were previously absent. A rename failing
part-way is `VL0608` naming the path. Completed publications remain listed in `saved` and in a note, and set-aside
files for unpublished destinations are restored. If concurrent interference prevents restoration, retain the
original diagnostic code and name each unrestored destination with its set-aside path, when present, in a note.
Exclude those destinations from `saved`. Remove remaining staged files and any directories the commit created that
are left empty. Before the commit, in one pass over the staging order: identical
duplicates (same path, same text) collapse into the first; two different texts for one path, or two spellings of one
path equal under R-SEC-14's folding whatever their texts, are `VL0612`, on every platform, and nothing is written
(D-201). At commit, two paths that reach one file by another route (an absolute spelling of a project path, a
followed link), compared by the directory's identity and the folded final name, are one file: equal texts are written
once and listed once, at the first path; different texts are `VL0612` naming both paths, and nothing is written. A run that fails before commit writes nothing. Reads never see this run's writes, so effectful goals stay free to run concurrently. Text only, and no
append mode. Each saved file is listed in the run's output (`Saved out/paris.txt`; `--json` `results[].saved`,
`tooling/40` R-CLI-27).

**R-RUN-41** Secret preflight (RFC 0006 §3, D-264, D-267). After the applicable lock, input, approval and offline checks succeed, a run that may fetch live resolves every
effective binding in canonical grant-key order before the entry goal runs. Live replay also applies the
record checks in R-RUN-38 before resolving bindings. Resolve each distinct name once and validate it against every placement,
including bindings the goal does not reach. The first missing or unusable value fails with `VL0804`, exit 3,
with the primary message `` `{name}` isn't set. `` and a note naming the binding and source tried. The help gives
the fix. No goal runs and the diagnostic contains no value. After `--build`, `tooling/40` R-CLI-17 says what is still
reported and read. Keep the loaded
configuration and an immutable snapshot together in the shared host fetch handler. Both backends use that snapshot
across jobs, redirects and retries. Secret values and any authenticated request buffers stay on the host side of the
effect ABI. Build, test, lock verification and replay without `--live` never resolve a secret. Approval resolves only send URL bindings. Live replay compares the recorded and current binding maps before approval or preflight. A `velme-run/1` record supplies an empty map.


For a live transitive `send` root, apply the same ordered preflight checks and R-CLI-37, then resolve
every send binding, including unvisited labels. Resolve each distinct name once across the effective
fetch and send maps and validate each placement in one immutable host snapshot. An invalid private
URL is `VL0804` with the binding name, public origin and template when safe, and a remedy. Report the
first binding failure, screening diagnostic metadata, including the joined origin and template, against
values resolved up to that failure. A valid private URL with a missing or changed pin is `VL0802` with `allow` help. Keep private routes on the host side of the effect ABI.

Preview applies the same ordered preflight for its declared capabilities and uses the same immutable snapshot to
screen send operands and mixed-run fetch responses. It requires saved approval for `fetch` and `send`.

**R-RUN-42** Outbound preparation (RFC 0007 §§5–6). After entry fuel and ABI checks, assign the operation ordinal,
check stop state and reserve against `send_max_ops` for both send modes. Validate method, label and operand ceilings
including the configured `send_max_bytes` limit, then charge `1 + ceil((path_args bytes + body bytes) / 64)` fuel.
Validate body and route arguments, check the grant and method, and screen the operands and expanded display against
the snapshot before exposing the prepared request. Screen public origins joined with the template and with the
resolved public path. For JSON bodies also screen decoded object keys and string values (D-287), alongside the raw
and percent-decoded body. A match is `VL0803` with help to remove the sensitive value from the body. Accepted bodies
retain their original bytes for display, digest and dispatch. Preview and live sends use the same host screening.
Both backends pass over-ceiling lengths without copying text. A simultaneous send-cap crossing and operand failure
reports `VL0611`. Verification uses fixtures or omission, reserves at most 500 operations per case, and uses no live
grant or credentials. A staged operation returns `true` after queuing and does no DNS during evaluation. An immediate
operation gets authority and attempts dispatch before evaluation resumes. Its checked status, selected headers and bounded
UTF-8 body form an `HttpResponse`, even for a non-2xx status. The normalized response model is shared by fixtures,
transport and replay. A 204 or 304 has an empty body, and header values reject DEL and other ASCII controls except
horizontal tab. Transport strips leading and trailing ASCII spaces and horizontal tabs from wire header values.
Fixtures and replay reject normalized values with that padding. An invalid wire header value remains `VL0608`.
Apply ordinary result charges before exposing that value.

Both modes attempt each ordinal at most once. `send_timeout` bounds an attempt from DNS through response screening.
`send_max_wait` bounds cumulative attempt time, excluding prompts. The attempt stops with `VL0603` for the watchdog,
`VL0609` for cumulative wait or `VL0608` for the attempt deadline, in that order at a tie. The watchdog also covers
consent and publication. The effective unattended cap is the smaller of `send_max_ops` and
`send_unattended_max_ops`. Charge each unattended immediate before DNS, including failed attempts. Admit an
unattended batch in full before publishing or sending any of it. Confirmed sends need only the general allowance.

**R-RUN-43** Outbound preview and live dispatch (RFC 0007 §§5, 8). With transitive `send`, preview visits runnable bindings in dependency
waves, in source order within a wave, depth-first and in ascending loop index, irrespective of `--jobs`. It stages
prospective local writes in memory and retains each screened prepared request in encounter order, including requests
before a run cap. Each request receives a zero-based, run-wide encounter index on preparation, alongside its
invocation path and effect ordinal. The first prepared immediate request ends evaluation with `VL0805`; no response is fabricated.
Preview publishes no files, dispatches no send requests and writes no recording. Ordinary approved GETs and reads
use their existing effect handlers and limits (R-CLI-37).

Live runs with transitive `send` use that same serial evaluation order. A known required failure closes the immediate
gate. Still visit required siblings under R-RUN-09. A later successfully prepared immediate call fails with `VL0805`
and reason `gate_closed` before consent, an unattended charge or DNS. The blocked dispatch is a consequence of the
earlier failure. Ordinary diagnostic precedence and whole-run stops still apply.

After a successful evaluation, sort staged requests by canonical R-RUN-33 invocation order and then ordinal. Get
admission under R-CLI-37 before publishing any staged files. For an admitted batch use D-273 set-asides even without
protected stores. Check for stops before publication, each set-aside, each rename and before committing the renames.
On a pre-commit stop restore through pinned handles, using one cleanup pass of up to five seconds. Report unresolved
paths and backup locations. The publication operation reports `not_started` before it begins,
`rolled_back` after successful precommit recovery, or `incomplete` when precommit recovery leaves unresolved
paths. A successful publication, including a no-op, reports `committed`. After commit, retain published files and
clean up backups. A cleanup failure keeps `committed`, the saved paths and a separate `local_commit` failure
(D-288). Publication or cleanup failure leaves the batch unsent. After successful publication, attempt the batch serially and stop at its first failure.
Only a checked 2xx acknowledges a staged request. A checked non-2xx fails with `VL0608`. A staged response never
reaches the goal.

Record and replay follow R-RUN-38 and R-CLI-32–34.

**R-RUN-44** Browser effect authority (RFC 0008 §3, D-294). Authority is the intersection of transitive declarations,
project grants and the displayed browser scope accepted for an immutable run. The accepted scope binds the root,
revision, Worker, input, lock, fixture bytes, virtual roots and file generation, clock and seed, and effective
limits. Inspect and Accept are separate Worker messages. Inspect returns the effective routes, virtual roots,
limits, granted clock and seed for display with a single-use ticket. It does not execute the goal. The Worker
retains the inspected snapshot until replacement or acceptance. Accept requires the current ticket and matching
Worker id, request id, project revision and file generation. A missing, replaced or consumed ticket cannot
execute the goal or publish files. Effective limits can only tighten project and browser ceilings.
Preflight the envelope, locked closure and input first. Run and Trace then refuse a transitive `send` root
with `VL0802` and “This goal can send a request. Choose Preview to see what it would send.”
Preview and runs without `send` screen every route the intersection can select, including conditional
calls and dynamic labels, in canonical invocation and route order. The first refusal in that order wins.

Use the pure route floors and request normalizers. Admit public routes permitted by the effect policies and refuse
private or special-use addresses, blocked names, URL credentials, credential-bound routes and unresolved labels.
Refuse imported native approvals on admission. An unrelated credential binding outside the effective grant cannot
block a public route. Recheck requests when preparing them and fail a selected label outside the effective grant with
`VL0803` before fixture lookup or preview preparation. Browser runtime performs no DNS or egress and has no unattended
send. Provider authorization only applies to a separate, explicit synthesis build (R-CMP-19).

Fetch resolves supplied offline fixtures by the native verification fixture identity, matching the literal URL
spelling and preserving query order and repeated pairs. Reject duplicate keys on admission. Admit only screened
`HttpResponse` fields (status, admitted headers and UTF-8 body), with normal body, header and per-run limits
(AC-SEC-16) and a 16 MiB aggregate fixture cap. A miss fails at the effect ordinal with `VL0608` and “No offline
fixture for this request”, without retry or transport.

Virtual files use a distinct project-relative namespace with scoped roots, separate from editor, lock and artifact
buffers. Apply the native lexical floor and path folding and refuse aliases and case collisions on import.
`list_files` returns only regular files directly in the requested directory, as paths in byte order. There are no
links. The merged committed snapshot holds at most 1,000 files and 16 MiB of UTF-8. Reads and listings see the
accepted committed snapshot. Writes follow R-RUN-33 staging order, metering, same-text deduplication and
conflicting-text refusal. After a bounded report and merge succeed, publish files and result together in one
controller transaction. Each completion carries the Worker id, request id, project revision and file generation.
The controller compares all four with the active request before applying changes and consumes the completion
once. Discard duplicate completions and replies delayed across an edit on the same Worker. Failure,
cancellation and Preview discard staged files.

Preview uses the pure request preparer without the native send host. Visit waves in RFC 0007 §8 order and report
screened requests by encounter index, invocation path and ordinal. Include the first prepared immediate request
and stop evaluation with `VL0805`. Approved fixture fetches and virtual reads still work. Keep the safe prepared
prefix through an execution cap and report truncation or an overflow stop explicitly at the shared preview limits
and message cap. Preview can show staged paths and sizes marked “Would write.” It publishes no files, makes no
recording and dispatches zero requests (D-269/277/285, Q-48).

## 5. Failure semantics

| Outcome | Meaning | Codes |
|---|---|---|
| `Success(value)` | body and checks passed | — |
| `Failure(error)` | the goal ran and failed | `VL0501`, `VL0504`, `VL0602`, `VL0608` effect, `VL0612` write conflict, `VL0803` out of scope, `VL0609` for `fetch_max_wait` (timing-dependent, R-RUN-32), `VL0902`, `VL0607`; `VL0802` when the entry goal's effects aren't granted (§4 step 0), and then no goal ran |
| `BudgetExceeded` | a deterministic limit was hit | `VL0601` fuel, `VL0604` memory, `VL0605` calls or depth (static, at `velme check`), `VL0606` size, `VL0610` recursion or scratch stack, `VL0611` any run-time-metered whole-run cap (R-RUN-31) |
| `Timeout` | wall-clock watchdog fired — **non-reproducible** (D-10) | `VL0603` |
| `ValidationFailed` | a loaded artifact failed re-validation or its hash | `VL0402`, `VL0703` |
| `Unavailable` | no artifact for the goal (not built / not locked) | `VL0701` |

**R-RUN-09** A required child failure fails the parent, but every sibling in that binding's wave still runs to
completion — no cancellation — and no later wave starts (D-9). The reported failure is that of the **lowest
source-order** binding that failed among the wave(s) that ran; every other failure in those waves is listed as a note,
in source order. A binding in a wave that never started appears in the trace as `skipped`, not `cancelled`. A wave
whose call arguments fail to evaluate never starts either: the parent's own failure is reported (R-RUN-17, D-91). The
same holds for a gate condition's value error, whose arms are `skipped` (R-RUN-29). Among the iterations of one `for`
binding, the lowest failing index is reported, the others as notes in index order (R-RUN-30). A run-wide cap crossed
(`VL0611`, whichever cap it was) outranks every other failure and carries no notes (R-RUN-31).
**R-RUN-10** The parent's failure wraps the child's: `BuildPlayerSummary failed because FindBadge failed: …`, keeping the
child's code as the root cause. The top-level exit status uses the root cause's code (tooling/40).
**R-RUN-11** `fallback`, `retry` and optional calls are Future (reserved, D-24).

## 6. Determinism (INV-3)

**R-RUN-12** Same source + input + locked artifacts + same effect results (the run seed and the clock included) ⇒
same result value, same outcome code and same trace (modulo timing fields) — across runs, `--jobs` values, OSes and
backends. A goal whose call subtree declares no effects needs only the same inputs. The run-wide caps keep this
under concurrency (R-RUN-31), and one handler with one ordinal sequence serves both backends (R-RUN-05).
**R-RUN-13** A goal whose call subtree declares no effects is pure: it has no clock, network, file system, environment
or randomness, and its seeds are explicit inputs (D-22). A goal with effects reaches the clock, randomness, files and
the network only through the operations of the capabilities it declares (R-RUN-05).
**R-RUN-14** Apart from effect results, which R-RUN-12 takes as given and a record keeps (R-RUN-37), only `Timeout`
may differ between runs; it is flagged `reproducible: false` in the trace and is never cached or used as a
verification verdict (D-10). An effect failure that depends on timing (`VL0608`, `VL0609` for `fetch_max_wait`) is
an effect result: it is traced and recorded as one.
**R-RUN-15** Failure messages render values with the canonical number format and sorted-by-declaration record fields,
so diagnostic text is itself deterministic.

## 7. Budgets (D-8)

| Field | Default (system cap) | Scope | Checked | Code |
|---|---|---|---|---|
| `max_fuel` | 10 000 000 Velme fuel | per goal invocation | runtime, deterministic | `VL0601` |
| `max_memory` | 64 MiB | per goal invocation (value bytes, §7.1) | runtime, deterministic | `VL0604` |
| `max_recursion_depth` | 256 frames | per goal invocation (local functions, R-RUN-35) | runtime, deterministic | `VL0610` |
| `SCRATCH_STACK_BYTES` | 16 MiB | per goal invocation (open scratch frames, §7.2) | runtime, deterministic | `VL0610` |
| `max_goal_calls` | 10 000 | whole run tree | **statically** at `velme check` for a subtree with no `for` (`VL0605`); metered at run time for one with a `for` (R-RUN-31, `VL0611`) | `VL0605` / `VL0611` |
| `max_run_fuel` | 5 × 10⁹ Velme fuel | whole run tree (every invocation's fuel) | runtime, monotone (R-RUN-31) | `VL0611` |
| `max_run_output_bytes` | 256 MiB | whole run tree (every invocation's canonical output size) | runtime, monotone (R-RUN-31, D-188) | `VL0611` |
| `max_call_depth` | 32 | whole run tree | statically | `VL0605` |
| `max_list_size` | 10 000 items | any list value | runtime | `VL0606` |
| `max_output_bytes` | 1 MiB | canonical JSON of a goal's result | runtime | `VL0606` |
| `[effects.limits]` | R-RUN-31's table | whole run, per capability | runtime, monotone (R-RUN-31); `fetch_max_wait` timing-dependent (R-RUN-32) | `VL0611`; `VL0609` for `fetch_max_wait` |
| `max_wall_clock` | 300 s | whole top-level run, time waiting on `fetch` excluded (R-RUN-24, R-RUN-32); each `velme test` example is its own run | watchdog, safety net only (D-51) | `VL0603` |

**R-RUN-16** A goal's `budget` line (language/12) can only tighten these caps for that goal's own invocation:
`cpu=Nms` → `max_fuel = N × 100 000` (fixed conversion constant `FUEL_PER_MS`, not measured, so deterministic);
`memory=` → `max_memory`; `calls=`/`depth=` → limits for the subtree rooted at that goal. A value above the system cap
is rejected by `velme check` with `VL0308 InvalidBudget` (language/12 R-GOAL-20).
**R-RUN-17** Fuel and memory are per invocation, not a shared pool, so concurrent siblings cannot affect each other's
outcome (INV-3). The whole run is still bounded: at most `max_goal_calls` invocations, `max_run_fuel` fuel and
`max_run_output_bytes` of retained outputs in all (R-RUN-31, one code `VL0611`), plus the watchdog. A
wave's call arguments and gate conditions (up to the first true condition of each `choose`) are all evaluated, in source
order, on the parent invocation's budget — after the earlier waves' and before any call of the wave starts (§4 step 4);
a gate's taken arm has each sub-wave's arguments evaluated the same way when that sub-wave starts (R-RUN-29); if one fails, the parent fails with its own diagnostic, not
wrapped in a child's, and every call of that wave is `skipped` (D-91). A wave therefore starts only if all of it can,
which keeps "the waves that ran" well defined (R-RUN-09) and the trace independent of where a failure fell.
**R-RUN-18** Budget constants are defined once in `velme-builtins` (a leaf crate, so `velme check` can enforce them
statically, D-77) and referenced by name by the runtime, the CLI, the prompt builder (22 §4) and tests;
`max_run_fuel`, `max_recursion_depth` and `SCRATCH_STACK_BYTES` included (D-54).
**R-RUN-24** `max_run_fuel` = 5 × 10⁹ fuel (50 s at `FUEL_PER_MS`, R-RUN-31) is the whole run's deterministic limit,
replacing 0.2's static product of `max_goal_calls` × `max_fuel` (D-181 revises D-51). Programs within 0.2's limits
(at most 128 × 10⁷ fuel) can never reach it. `max_wall_clock` (300 s) sits well above it, a margin of 6× at
`FUEL_PER_MS` for a slow machine or debug build, and guards only against a
Velme bug or an overloaded host, never a verification verdict (D-51); it excludes time waiting on `fetch`, which
`fetch_max_wait` bounds instead (R-RUN-32), and counts every other operation's time, including reads, clocks and
outbound preparation in preview.
Once it has fired, the run performs no further effect operation: each fails at once with `VL0603`, unperformed,
unrecorded and uncounted. Once the watchdog has fired no run counter counts (invocation starts, fuel, output bytes,
effect operations, staged files), so a cap crossed before it still reports `VL0611` and the run reports `VL0603`
otherwise (D-207). Its clock is injectable, so tests drive it with
a fake clock instead of real time (R-QA-02).

**R-RUN-31** Run limits (D-181, D-175, D-187, D-188, D-260). Four kinds of run-wide counter only grow during a run: the goal
invocations started (`max_goal_calls` = 10 000, tightened by a goal's `calls=` for its subtree), the fuel every
invocation spends (`max_run_fuel` = 5 × 10⁹), the output bytes the run retains (`max_run_output_bytes` = 256 MiB: the
sum of every invocation's canonical output size, already measured for `max_output_bytes`), and the effect counters of
`[effects.limits]` (`read_max_ops`, `fetch_max_ops`, `write_max_files`, `write_max_bytes`, and `send_max_ops` for
outbound preview, R-RUN-42). A goal's subtree with no `for` is checked statically by `velme check` (each
gate block's most expensive arm); one with a `for` is metered at run time. A non-root goal's `calls=` in a metered
subtree is metered per invocation of that goal: the invocations started in that invocation's subtree, itself
included, are counted, and crossing it stops the run like any run-wide cap (the monotone argument below holds per
subtree), with the same code as every other run-wide cap. `max_call_depth` stays static. **Their verdicts are deterministic despite concurrency:** a partial run starts only invocations that the
complete run also starts, since wave starts, loop lengths and arm choices depend only on values, given the same
effect results; each counter only grows; so "the counter passed its cap" holds exactly when the complete run needs
more than the cap. That makes "some cap was crossed" deterministic, never *which* one: a run whose complete execution
would exceed two caps crosses whichever comes first in wall-clock order. So every run-time-metered cap reports one code
(D-187). When a cap is crossed, the run starts no more invocations and lets the running ones finish. The effect
operation that would pass an effect counter is not performed, and after any cap is crossed every further effect
operation fails at once with `VL0611`, unperformed, so a stopped run sends no more network traffic; the watchdog's
stop (`VL0603`, R-RUN-24) keeps that guarantee too. Once the watchdog has fired no run counter counts, so a cap
crossed before it still reports `VL0611` and none is crossed after it (D-207). It then reports
`VL0611 RunLimitExceeded`, whose help lists these limits and says which can be raised in `[effects.limits]`, and which
outranks every other failure. The key reached first is a timing field: it goes only in the `trace` object's
`stopped_by` (excluded from comparisons, like durations) and in `-v` output, never in the code, message or `--json`
diagnostic. `stopped_by` is a string, the key (`max_run_fuel`, `read_max_ops`, …) or `calls:<Goal>` for a goal's
`calls=` budget, and `-v` prints the same value; it is an open set, not a schema enum, so a later cap is additive
(`tooling/40` R-CLI-27 closes enums within `velme-cli/1`). The trace keeps only the root `goal` event (`calls: []`, `checks: []`, outcome `failed`), and the `trace`
object is marked `"stopped": true`, since which calls happened to run depends on timing (§8). After a stop,
`results[].calls[]` is omitted, the `VL0611` diagnostic carries no notes from other failures (R-RUN-09's notes don't
apply), and the human view lists no calls. The root event keeps its own `inputs`, `fuel` and `memory` and its
`gates[]` and `effects[]`: they are deterministic, because the first wave of the root in which a cap is crossed is the first whose
complete total passes it.

Root-check fuel counts toward `max_run_fuel` in build verification, ordinary `velme test`, `velme run` and locked
replay, on either backend wherever supported (D-260). Fuel equal to the cap is allowed. Fuel over the cap reports
`VL0611` ahead of example and check failures. Without an abort, each path keeps its existing example and check
precedence. A watchdog abort discovered during checks can supersede an example mismatch.

In ordinary verification, the root contributes to `max_run_output_bytes` only after its checks pass. Successful
children's outputs already count toward that total. The per-invocation `VL0606` limit still applies before the root checks.

If the watchdog is observed at the final fuel debit, a checked run reports `VL0603` before accepting the result or
committing staged files. Ordinary verification also reports `VL0603` if that debit observes the watchdog after the body
has failed. A cap latched before the watchdog fired still reports `VL0611`.

`[effects.limits]` (`tooling/40` R-CLI-30 owns its syntax and units; a bad value is `VL0902`). Each key has a default and a
fixed ceiling, and config may widen reach, never change meaning (D-175). An effect result is still charged fuel and
memory (`compiler/21` R-IR-28), so a goal's own budget may be the tighter limit.

| Key | Default | Ceiling | What it bounds |
|---|---|---|---|
| `read_max_bytes` | 1 MiB | 64 MiB | one `read_text` result |
| `read_max_ops` | 256 | 10 000 | `read_text` and `list_files` calls per run |
| `fetch_max_bytes` | 1 MiB | 64 MiB | one response body, after decompression |
| `fetch_max_ops` | 256 | 10 000 | `fetch` and `fetch_text` calls per run; a retried request counts once |
| `fetch_timeout` | 10 s | 120 s | one attempt, redirects included |
| `fetch_max_wait` | 120 s | 1 h | wall time in a run with at least one fetch in flight, every attempt and backoff included (R-RUN-32; timing-dependent, not monotone) |
| `fetch_retries` | 2 | 5 | extra attempts per request (R-RUN-32) |
| `write_max_files` | 1 000 | 100 000 | distinct staged files per run, by folded path (R-RUN-33, D-206) |
| `write_max_bytes` | 16 MiB | 1 GiB | staged bytes per run, each distinct (folded path, text) once (R-RUN-33, D-206) |

### 7.1 Memory accounting

The interpreter charges each Text, List, Record, Map and Entry it creates by a fixed size function (Number 16, Boolean 8, Nothing
0, `T?` 8 + `T`, Text 16 + ⌈bytes/8⌉ · 8, List 16 + Σ items, Record 16 + Σ fields — never less than the value's bytes
in the WASM ABI's 8-byte-aligned slots, 31 §3). The WASM backend keeps in linear memory only the values charged here,
each in no more than its charged size, plus the invocation's inputs, literal data segments and the scratch-stack
region (§7.2; 31 §3, D-90, D-113, D-119, D-184), and its `StoreLimits` backstop allows for those besides `max_memory`
(31 §6), so it can't fire before `VL0604`. A Number, Boolean or optional scalar result on its own is charged nothing, since only Text, List, Record, Map and Entry values live in linear memory; scalars count at the sizes above inside a List or Record (D-89). The 8 of `T?`
is charged only for a List item or Record field of optional type; a standalone `T?` result of any kind is charged as
its value. Whether the items of a `map` result are optional comes from the validator's typing of the lambda body.
The size is logical, whatever the value's
parts share: a list built from references to existing values — by a `list` node, `map`, `filter` or `sort_by` — is
charged 16 + the full size of each item, as copying them into WASM memory costs (D-83). A `literal`'s value is decoded
once, when its IR is validated, so evaluating a `literal` allocates nothing; a value built from it charges its full
size. A `list`, `record`, `map` or `filter` node charges its result's size once its operands are evaluated (the
elements visited, for `map` and `filter`); `sort_by` charges its result after its keys, before its remaining fuel. The
fuel and memory a failed invocation reports at a limit are clamped to that limit. A size-derived builtin (`length` of
a text, `concat`, `range`) that can afford its memory but not its fuel charges no memory; `to_text` and `sort_by`
charge their memory first and then fail on fuel (D-88). The interpreter tracks
the **cumulative bytes allocated** during the invocation, not the peak of live bytes (D-53). The function is part
of the semantics; the WASM backend charges the same numbers (31 R-SBX-05), not its linear-memory size. Building a
value one item at a time with `reduce` + `concat` therefore allocates `O(n²)` bytes; the synthesis prompt steers
plans toward `map`/`filter`/`range` instead (compiler/22 §4).
An effect result is charged as a value the invocation creates, once its fuel is paid (`compiler/21` R-IR-28, D-89);
a `decode` or `encode_json` result is charged its size here too. Local-function frames (R-RUN-36) and scratch frames
(§7.2) are never charged memory.

Map logical size is `16 + Σ (8 + key + value)` over entries; Entry is `16 + key + value`, with each key and value at full logical size as a list item. The lists from `keys`, `values`, `entries` use the existing list rule. `get`, map `contains`, and map `length` allocate and charge nothing. A map's entry count is checked against `max_list_size` (`VL0606`) before allocation (`VL0604`) (D-89, D-219).

Only under `velme/0.6` charge each ordered map its full logical size once on completion. Charge each
rebuilt enclosing list or record once by the same full-size rule. A decode's result allocation is
this materialization, with no extra provisional copy. Physical sharing never reduces a debit. A validated
`literal` remains allocation-free until a charged boundary (D-403). An Instant occupies 16 bytes inside
a container, with no allocation for a standalone scalar (D-406).

### 7.2 Scratch stack

**R-RUN-39** The working space of collection nodes is a last-in, first-out **scratch stack**, on both engines, for
every collection node (`map`, `filter`, `find`, `reduce`, `all`, `any`, `sort_by`, `group_by`, `to_map`, and the comprehensions that lower
to them), plus `map_lit`, not only under `letfn` (D-182). A local function called inside a `map` runs its own collection nodes while
the caller's is still open, so each needs its own frame.

- **Frames:** a collection node other than `group_by` and `to_map` pushes a frame of **64 + 24 × n** bytes, n being the length of the list it visits,
  when it starts, and pops it when it ends, failing or not. A list being decoded (`decode`) pushes 64 bytes at its `[`
  and grows its frame by 24 bytes per item appended, with the same budget check at each growth; a list inside an item
  pushes above it and pops before the outer list appends again. A skipped member records open list and object levels in one bit each on the current decode frame (under `velme/0.6` an open raw map frame counts as a decode frame too), or a new 64-byte frame when none is open; it grows by 8 bytes on entering each group of 64 levels, checks the budget at each growth, and shrinks as those levels close (D-197).
- **Budget:** the frames open at once may total at most **`SCRATCH_STACK_BYTES` = 16 MiB** per invocation, a shared
  constant (D-54). One counter covers all evaluation in `velme-interp`: goal bodies, call arguments and conditions,
  checks and example expressions. The stack is **not charged as memory**: it has its own budget, so `max_memory` and
  every 0.2 memory figure are unchanged.
- **Failure:** a push or growth past the budget is `VL0610`, worded "nested too deeply" (`reference/90`), and a failed initial push
  visits nothing. Only under `velme/0.6`, a failed map growth retains charges through the completed pair.
- **Order** (D-88's steps): the node's entry fuel (`VL0601`), then all its operands (its `list` argument, then
  `reduce`'s `init`), then the push (`VL0610`), then step (2), visiting the elements, where `VL0602`, `VL0606` and
  `VL0604` arise, then the remaining fuel. So the push comes after the node's entry fuel and operands and before any
  element, size or memory check, and nothing that recurses through an operand holds the node's frame (D-195).
- **Same on both engines:** the interpreter tracks the identical counter as the WASM region (`runtime/31` R-SBX-19, §3). It is
  deterministic because it depends only on the specified evaluation order: a frame lives exactly from its node's start
  to its end, and nodes start and end in R-RUN-02's order. The lifetime is lexical, so the counter is a plain sum of
  open frames with no liveness analysis, unlike the live-bytes peak D-53 rejected.
- **0.2 programs never reach it:** collection nodes nest at most `MAX_COLLECTION_NESTING` = 4 inside one another's
  lambdas (one in another's `list` or `init` position has ended before the outer node pushes), so at most 4 frames are open,
  each at most 64 + 24 × 10 000 = 240 064 bytes: 960 256 bytes in all. A check line at D-71's 32 levels of nesting
  stays under too (7.7 MB). Only `letfn` recursion through a lambda can stack more: 16 MiB holds about 69 frames over
  10 000-item lists, or 256 recursion levels over lists of about 2 700 items.

Map-building frames (R-RUN-39) are `64 + 32 × n` bytes for `group_by`, `64 + 48 × n` for `to_map` and `map_lit`, including keys, values and two i32 merge positions; first-appearance order is restored inside the frame for body builders. Only under `velme/0.6` an executable source literal instead emits slots in key order from that index (R-TYP-43). Order is 1 fuel at entry, list operand (none for `map_lit`), scratch push, elements or pairs left to right, sort, size then memory (`VL0606` before `VL0604`), and remaining fuel (D-88). Charge 1 per element as visited for `group_by` and `to_map`, like `map`; `map_lit` has no per-element term. After result memory, charge `(L(n) + 1) × Σ w(kᵢ)` as the remaining fuel (D-214). Nothing spills outside the frame. No 0.3 program builds a map, so its figures remain unchanged.

Only under `velme/0.6`, for typed values (goal argument receipt and goal return), after the R-RUN-04
container visit, charge 1 map entry fuel (`VL0601`)
and push `64 + 48 × n` scratch bytes (`VL0610`). Establish key order using the paid index or this
pass’s ordering work. Keep the frame through all children and the enclosing
result checks. Walk as in R-TYP-41, charging 1 immediately before each entry’s child, even when its
type needs no further ordering. After children check `max_list_size` (`VL0606`), charge full result
memory (§7.1, `VL0604`), then charge `(L(n) + 1) × Σ w(kᵢ)` (`VL0601`) and pop. Stop at the first
failure. Typed member order and physical traversal cannot change these debits or failures (D-403).

Only under `velme/0.6`, `decode_json` scans raw JSON in wire order. After entry and operand,
prepay `⌈input bytes/64⌉` and debit 1 per accepted value starter, including the root and excluding
member names. Apply R-BLT-41 at record close. For each map:

1. Immediately after charging `{`, push 64 scratch bytes, even for an empty map. An open raw map
   frame is a decode frame for skipped members (D-197), so skipping inside it adds only the 8-byte
   groups. Check `max_list_size` immediately after accepting each comma, before looking at what
   follows (`VL0606`, R-TYP-40), so `{"a":1,}` at limit 1 is `VL0606`.
2. Read a Date key by R-TYP-36 as soon as its string ends; an invalid one gives `nothing` before
   the value’s debit. Decode the key and value completely and pop any child frames. Grow the map
   frame by 48 bytes immediately before appending each pair, repeats included. Check every push and
   growth (`VL0610`).
3. At `}` debit `(L(n) + 1) × Σ w(kᵢ)` over all occurrences, including repeats. Insufficient fuel
   gives `VL0601` here, before sorting. Otherwise sort inside this frame and check for a repeat
   (`nothing`, D-402). Never request `map_work`. Pop on every exit, discarding the index.

While scanning, add up the result’s total logical memory (§7.1: each ordered map and rebuilt
map-bearing container once with no provisional copy, or the ordinary 0.5 result size for a map-free
type) and the remaining boundary-pass fuel for `T` (every visit, map entry and entry-child term,
excluding the ordering terms already paid at each `}`). Once the whole document is valid, charge the
memory total once (`VL0604`), then the remaining fuel total once (`VL0601`), matching 0.5 `decode`,
and only then build the value in one linear read, sorting each map at its closing brace. Charge no
further scratch: the build opens the same frames as the scan. Thus the text is read a fixed number
of times at any nesting, no allowance is requested, no raw index survives and nothing new is stored
(D-214, D-403, R-SBX-12). Typed argument receipt and return keep their full walk and charges above.

Only under `velme/0.6`, R-BLT-48 uses the decoded-list frame for the outer array and skipped-content
frames for the root object of `json_field` and inside pieces. First exhaustion wins even if decoding
would later give `nothing`. Keep spent fuel when it does.

The interpreter stores insertion-ordered entries plus an unobservable index from key to position in any total order consistent with key equality for earlier units. Only under `velme/0.6`,
equality traverses by exact canonical Number value, Date day or Text code point. A physical index may
differ only if it reproduces this order and metering without another sort (D-404). Values are shared: passing a map to a lambda or local function copies nothing; R-IR-31 scope is unchanged (D-213, D-219).

## 8. Trace

A trace is a tree of events, ordered by **source order**, never by completion time:

| Event | Fields |
|---|---|
| `goal` | goal, artifact hash, kind, inputs, outcome, fuel used, memory used (cumulative bytes allocated, §7.1), duration (non-deterministic, excluded from comparisons); optional `gates[]` and `effects[]` (below); after a run-wide cap, the root's has `calls: []`, `checks: []` and outcome `failed`, and the `trace` object gains `"stopped": true` and `stopped_by`, the key reached first as an open string (the key, or `calls:<Goal>`; a timing field, excluded from comparisons, R-RUN-31) |
| `call` | binding, child goal, wave, `index` (optional) for a `for` iteration (R-RUN-30), args, outcome (`ok` / `failed` / `skipped`), value, nested `goal`; a binding of an arm not taken is not a call and has none (R-RUN-29); a `for` binding has one per item at its source position in index order, none over `[]`, and one `skipped` without `index` when its wave never starts (R-RUN-30, D-194) |
| `gate` | an entry of its goal's `gates[]`, in source order: `form` (`"when"` / `"choose"`), `conds` (each condition evaluated, in source order, as `{text, value}`; the failing one, on a value error, last and without `value`), `taken` (0-based arm index in source order, `otherwise` last; absent when no arm is taken or a condition failed), and `not_taken`, the lines of the arms not taken as `{arm, binding, goal}`, `arm` counted as `taken` is (`[]` after a condition's value error; R-RUN-29, D-192) |
| `effect` | a read, fetch or send handler event in its invocation’s `effects[]`, in ordinal order; fields and policy are in R-RUN-37. Clock and random have no per-call events. |
| `check` | source text, span, passed, values of every sub-expression referenced in a failure |
| `failure` | code, message, root-cause path (`BuildPlayerSummary › FindBadge`) |

**R-RUN-19** Trace JSON is versioned and additive-only; `velme trace --json` emits it; `velme run` renders the human
view on failure (layout: each call with ✓/✗ and value, then the failed check with expected vs received). A `goal`
event's `gates[]` and `effects[]`, a call's `index` and the `trace` object's `stopped`, `stopped_by` and `run_seed` are 0.3's additions, all
optional, so the `velme-cli/1` envelope and trace `version` 1 still hold (D-111, D-189). `docs/schemas/velme-cli-1.schema.json`
documents each as an optional member (`stopped` as `{"const": true}`, like `truncated`), added by the slice that
emits it: P4c `gates[]`, P4d `index`, `stopped` and `stopped_by`, P4m `results[].saved` and the `trace` object's `run_seed` (when a goal of the run declares `random`, §2.1 of `tooling/40`), and P4q `effects[]` and the `trace` object's `now_ms` (when the root declares `clock`). After a
run-wide cap (R-RUN-31) the trace holds only the root event, and the `trace` object is marked `"stopped": true`;
`truncated` keeps its meaning, a value slot whose value is left out because it passed a size cap (R-RUN-20), never a
stopped run.
**R-RUN-20** Values in the human view are truncated (lists > 10 items, text > 80 chars) with a count of what was
elided, and a whole value is cut after 1 000 bytes of its rendering, ending in `…`, so a deep value renders in bounded
time; the JSON form is complete up to `max_output_bytes`, and encoding stops once it passes that. Trace `Text`
values are masked as they are rendered when a credential snapshot is available (R-CLI-17). The renderer masks a
whole match even where a cutoff falls within it. A JSON `Text` slot exceeding `max_output_bytes` after masking keeps
`"truncated": true` and spends none of the whole-trace budget.
The whole trace's rendered values are bounded too (INV-5, D-191): the value slots (each goal event's `inputs` and
`value`, each call event's `args` and `value`, each check's values and each `effect` event's `args` and `result`) are
rendered in the trace's source order (for each goal event: its inputs, its effects in ordinal order, its value, its calls in order,
each call's `args` and `value` and then that invocation's goal event the same way, its gates, which hold no value
slot, then its checks; a leaf has no calls or gates), and once their JSON reaches `MAX_TRACE_VALUE_BYTES` = 256 MiB in total, the slot that would
pass it and every later one keeps `"truncated": true` and drops its value. The cut depends only on values and source
order, so it is identical for every `--jobs` and backend (INV-3). The cap is fixed, not configurable, and never
enters `contract_key`, since no verdict reads a trace. A `--record` document is not cut: replay needs its payloads.
**R-RUN-21** Traces are local. Telemetry is a local aggregation of traces (counts, durations); nothing is sent
anywhere in v0.1 (tooling/41).

### 8.1 Recording and replay (v0.3)

**R-RUN-37** Effect events and the record policy (D-179, D-205). A call to the `read_text`, `list_files`, `fetch` or `fetch_text` handler adds an event, including on failure, except a `RunStopped` answer. Slot and entry-fuel failures have no event; a later fuel or memory failure keeps the handler's outcome. Clock and random have no per-call events: the trace holds `now_ms` and `run_seed` when the root declares the corresponding capability.

Each event has `path`, `ordinal`, `op`, and either `result`, `digest` or `failure`. A fetch also has `retries` even when zero or failed, and `proxy: true` when it used a proxy; never include the proxy URL. `op` and failure `code` are open strings. The default `digest` policy keeps `args` and replaces a result with `digest: {digest, bytes}`, BLAKE3 of its canonical JSON (D-202). Fetch also keeps its status. `full` keeps the result; `none` replaces `args` with `args_digest` over their canonical JSON and keeps the result digest. A failure is always full: `{code, action, target, reason, help?}` for `VL0608`/`VL0803`, `{code, cap_ms}` for `VL0609`; `target` quotes the path or URL even under `none`; a URL is quoted without userinfo, query and fragment, though its path segments and a redirect hop's host stay visible. Any other handler failure is recorded by its code alone and replays as an internal error (`VL0607`). Ordinals count every effect operation of the invocation, clock and random included, so read and fetch ordinals may skip numbers, and replay keys events by (path, ordinal). `retries` and `proxy` count as part of the effect's result for INV-3 and replay: two runs whose results are equal but whose retry counts differ have different traces. Under `none`, `status` is not kept (the result digest covers it). The policy governs only effect payloads: `inputs`, `outcome.failure.message` (which can quote values derived from payloads) and failure targets are kept in full, and a digest of low-entropy content is no privacy guarantee. A golden that compares record bytes pins the clock (a test hook) or uses goals without `clock`, since `now_ms` is the wall clock. In the D-191 value walk (R-RUN-20), each goal event's effects come in ordinal order after its inputs and before its value, calls, gates and checks; args and result are value slots but digest objects are not. Human output shows `op(args) → value` or `✗ VLxxxx reason`; a digest shows `b3:` plus 12 hex digits and its byte count, truncated as R-RUN-20.

A send handler emits an event after passing the ABI check. If preparation is refused before a request digest
exists, the event carries `path`, `ordinal`, `op` and `failure.code` only. A prepared event includes `mode`,
`method`, `label`, `encounter_index`, `request_digest` and `request_bytes`, with no arguments, body or
substitutions. A prepared `VL0805` failure carries its typed reason. A prepared call interrupted by a stop uses
`stopped: true`. The trace shows an immediate response's digest, byte count and status. The runtime retains the
screened response and the attempt, unattended charge and gate closure facts independently of trace pruning and
report rendering (D-288).

Before creating a retained event, screen `read_text` and `fetch_text` operands and results for resolved credentials,
including in trace-only runs. A match suppresses the event and leaves the goal verdict unchanged. When recording
was requested, a match also suppresses record publication (R-RUN-38).

Fetch events take arguments and digests from the goal's pre-attachment request. Transport failures use the
pre-attachment URL with user information, query and fragment removed and carry only Velme's own error text.
Velme ships no raw transport logging. Embedding hosts must keep transport dependency logging disabled or filter out
those logs, including ureq's raw request and response trace. Credential-bearing display data is redacted under R-CLI-17.

**R-RUN-38** Only under `velme/0.6`, traces and run records use R-TYP-41 ordered values, including on replay.
For all versions the record’s `versions` pair (`ir_version`, `builtins_version`) belongs to the entry
goal. On replay check each child artifact against the pair selected by its own goal (R-IR-40).
A `velme/0.5` parent with `send` uses 0.4/0.5 and its pure child uses 0.4/0.4.
`velme run|trace --record RUN.json` writes canonical JSON plus newline, after commit, atomically, whenever the entry goal started and the clear fields are safe. It contains `format`, `goal`, `execution_id`, `versions` (`velme`, `ir_version`, `builtins_version`), canonical `inputs`, `effect_config` (R-CLI-31's approval document), `record_policy` (`read`, `fetch`), `events` and `outcome`; `run_seed` and `now_ms` appear only when the root declares `random` and `clock` respectively. Events are sorted by path step (names by code point, indices numerically, prefix first), then ordinal. Outcome is `{code, result?, failure?, commit?}`: result is `{digest, bytes}`, failure is `{code, message}`, and `commit: true` marks a commit failure. The strict schemas are `docs/schemas/velme-run-1.schema.json`, `docs/schemas/velme-run-2.schema.json` and `docs/schemas/velme-run-3.schema.json`. Within the legacy formats, Velme
writes `velme-run/2` exactly when the approval document has a nonempty `effect_config.fetch_auth`. The only added
member is that canonical map from exact grants to objects holding `secret` (the name) and `as` (the placement).
Readers accept all three versions. Version 1 supplies an empty map. Version 2 allows 1 to 64 bindings. The reader applies
R-CLI-30's shared rules for canonical secret names and placements, exact fetch grant membership, and distinct
destinations by case-folded host and effective port. Before opening a record for writing, check the clear
fields, including inputs and outcome messages, for known credential values and their equivalent percent spellings.
Screen clear read operands and results, final values and precommit values before hashing.
If any matches, suppress the record atomically under R-CLI-32. This preserves the existing record and any
already committed goal outputs (R-RUN-34). D-290 limits `velme-run/1`, `/2` and `/3` to 512 MiB of serialized UTF-8
including the trailing newline. The writer enforces the bound while streaming canonical JSON to its temporary file.
Overflow takes the R-CLI-32 publication-failure path. The reader checks the opened handle size and limits the actual
read to the bound plus one byte before JSON decoding, so growth after the size check is also refused. `full` payloads stay in host memory until after commit, since events are sorted and written last, so host memory under `--record` with `full` is the raw payload bound of the limits above (INV-5's per-capability bytes up to a fixed ceiling); under `digest` and `none` an event is dropped to its digest when it is made, and a run with no trace and no `--record` keeps none. A replay reader also checks, as `VL0904`, what the schema can't express: an event's shape against `record_policy` for its operation, `status` only on a `fetch`, and `retries` exactly on `fetch` and `fetch_text`. A record is not an `OutputFile`.

Replay checks flags (`VL0902`), file access (`VL0901`), size, format and schema (`VL0904`), lock and artifacts (`VL07xx`), identity and goal (`VL0904`), then payloads. Plain replay needs full payloads, reads no secret store, performs no effect I/O, needs no current grant or approval, and applies recorded limits. Mismatches between the record’s IR and builtins versions and the entry goal’s pair are `VL0904`; a different Velme version may replay but divergence is `VL0904` naming that version. Otherwise, once execution starts, missing or unused events, changed operations or arguments, or a changed final code or result digest are `VL0607`, including under live. All recorded failures are answered from the record. For `VL0611`, unused events are allowed, a missing event stops with `VL0611`, and completing is divergence. For `VL0603`, a missing event stops with `VL0603` and `reproducible: false`; finishing first reports its own outcome with a timeout note. A commit failure replays to its pre-commit outcome with a note naming the recorded failure, no `Saved` lines or `results[].saved`. Since a commit-failure record holds no pre-commit result digest, replay checks that execution succeeded before commit; it cannot compare that result against an absent digest.

Live replay validates the record and its typed inputs and compares its approval configuration, including the binding map and excluding record policy, before checking current approval. A changed binding is `VL0904`. After approval, validate every recorded `fetch` and `fetch_text` event against the source call graph and locked IR
(D-272). Its invocation path must follow source bindings, with an index only and always for a `for` binding and
within the maximum list size. A locked body at the end of that path must contain the recorded operation.
Consider all matching source arms and all IR branches. Executed paths and iteration counts that depend on inputs
are checked during replay. An impossible event gives `VL0904` naming its invocation path and operation. This
precedes offline refusal (`VL0802`), credential preflight (`VL0804` for missing or unusable values, `VL0901` or
`VL0902` for store errors), and any execution-stage divergence (`VL0607` or `VL0904`) or recorded stop
(`VL0603` or `VL0611`). Then `--offline` refuses with `VL0802` only if a fetch would repeat. Then preflight resolves bindings only if there is a successful `fetch` or `fetch_text` to repeat. Successes under both `digest` and `none` repeat. Full results and recorded failures are reused. Rotation leaves the binding map unchanged and live results still need to match the digest. For repeated events it retains recorded event fields, verifies the live result digest, and reports a live failure as `VL0904` with a note. The first mismatch stops new operations while running ones finish; `VL0904` names the lowest path and ordinal found, which may vary with `--jobs`. Plain replay performs no I/O, so it keeps answering after a divergence or a missing event's stop, and of every divergence found it reports the one at the lowest path and ordinal, a missing event ranked at its own path and ordinal: the reported divergence does not depend on `--jobs` (P4 gate F3).
So a plain replay's trace may show recorded operations past the recorded stop point; the outcome is the recorded stop. The trace uses the recorded policy.

**Outbound record and replay (RFC 0007 §§7–8, D-283, D-288).** Write `velme-run/3` exactly when the approved grant
contains send destinations or the root has transitive `send`. The other two formats retain their existing bytes.
The approval document includes the resolved send grant and limits. Use the R-RUN-37 send event identity and digest
of the pre-attachment tuple (operation, method, label, typed substitutions by sorted name, original path arguments,
original body Text or null for DELETE). For a prepared immediate result keep the full screened response, including
non-2xx, and its digest and byte count under every GET recording policy. A prepared stop keeps the preparation
identity and the stop marker. Preparation refusals before digesting carry the diagnostic code alone. A matching
sensitive preparation suppresses the entire record atomically. Send events and receipts omit wire URLs, pins, raw
outbound operands and substitutions. Typed inputs and retained full results can independently carry the same
application data. Screening for resolved credentials covers clear and digested fields throughout the record. The
serialized bound includes the approval document, any JSON escaping, per-request metadata and immediate responses.

The `outcome.failure_phase` of a failed /3 run replaces `outcome.commit` and is `evaluation`, `consent`,
`immediate_dispatch`, `local_commit` or `dispatch`. Immediate refusals are evaluation failures. Successful
evaluation records a `precommit_result` digest and byte count. For a send root, `historical_send` stores the
D-288 staged consent and local publication states and the first send gate closure, with its invocation path and
next encounter index. Each prepared event has one identity-matched `send_outcomes` receipt in encounter order,
including unattempted staged work. The receipt records historical delivery, checked status, authority and
unattended charge, plus the attempt index when DNS started and the staged position when the batch was ordered.
The reader checks the receipt identities and grant membership, response shape, size and digest, feasible phase
and state combinations, the gate closure boundary, charged admissions including charges before DNS and the whole
staged reservation, and the attempt sequence. The reader checks one frozen unattended opt-in per label and method.
An immediate unattended attempt or `unattended_cap` refusal proves opt-in. An immediate confirmed attempt or
terminal refusal proves lack of opt-in. An unattended staged admission or `unattended_cap` refusal establishes
opt-in for each member. A staged confirmation or decline requires at least one member without opt-in. Gate and
watchdog refusals leave eligibility unresolved. A staged `failed` or `unavailable` also leaves eligibility unresolved
because the terminal can fail while displaying a fully opted-in batch. Contradictions are `VL0904`.
After the immediate attempts in encounter order, staged attempts
form a prefix in source binding and item order then effect ordinal. A staged failure ends that prefix, and
success requires every staged request acknowledged. An immediate checked non-2xx is an ordinary response value.

Plain replay compares the recorded precommit digest when present and verifies the gate closure against the
evaluation. It answers each staged preparation and immediate result, refusal or stop at its recorded ordinal. For
matched prepared requests it reconstructs substitutions from the original arguments and approval template. A stopped
run can leave receipts unmatched; those retain the label and digest and mark substitutions `unavailable`.
The historical consent, local commit and staged dispatch failures and stops are reported after evaluation without
contacting a terminal or performing I/O. A committed `local_commit` cleanup failure requires staged files during
evaluation. Replay rejects that failure with `VL0904` if no files were staged. For /1 and /2, commit-time failures
retain the precommit outcome and note described above. Successful digest-only GETs or reads in a mixed send record
make it audit-only. Live replay refuses send roots and records with send activity before approval or binding lookup.
With a /3 grant unused by a root without transitive `send`, live GET and read replay follows D-272 and resolves no send
bindings.

## 9. Explain mode

**R-RUN-22** `velme explain` renders a goal from its waves, deterministically and without an LLM:
one binding in a wave → "First: …" / "Then: …"; several → "At the same time: …"; the tail → "Finally: " + the plan's
first sentence. Binding lines use the child's plan first sentence, or "run `Child`" if it has none.
**R-RUN-23** All three bindings of `BuildPlayerSummary` are in wave 1, so the explanation is a
single "At the same time:" group, not "First … At the same time …".
A gate block renders as "When …:" / "Otherwise:" (R-RUN-29) and a `for` binding as "For each c in cities: …"
(R-RUN-30).

## 10. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-RUN-01 | Three independent children with equal heavy workloads are all in wave 1 and their executions overlap in time with `--jobs 3` — AC-RDM-03. |
| AC-RUN-02 | `Main` → `Double` then `AddOne` runs in 2 waves and returns `2x + 1` — AC-RDM-02. |
| AC-RUN-03 | Two siblings both fail: the reported failure is always the lower source-order binding, and both siblings' real outcomes (not `skipped`) appear in the trace, across 100 runs with random scheduling delays (D-9). |
| AC-RUN-04 | Result and trace (excluding durations) are byte-identical for `--jobs 1` and `--jobs 8` on the golden programs, including two failing siblings where the slower one is first in source order (D-9). |
| AC-RUN-05 | An over-budget leaf (a `reduce` over `range(10000)` whose lambda reduces over `range(10000)`) fails with `VL0601` deterministically, with the same fuel figure every run — AC-RDM-07. |
| AC-RUN-06 | A call tree with no `for` needing 10 001 invocations is rejected by `velme check` with `VL0605` before any execution; one needing 10 000 passes the check (D-181). |
| AC-RUN-07 | A failing check reports the assertion text, the expected and received values — AC-RDM-06. |
| AC-RUN-08 | `x / 0` in a leaf yields `VL0602`; no partial or special value appears in any output. |
| AC-RUN-09 | `budget cpu=1ms` on a goal whose run needs more than 100 000 fuel yields `VL0601`; the same goal without the line succeeds. |
| AC-RUN-10 | `velme explain` output for `BuildPlayerSummary` and `CreateLevelSummary` matches the golden text; no provider is constructed. |
| AC-RUN-11 | A wall-clock timeout produces `VL0603` with `reproducible: false` in the trace and no artifact or cache write. |
| AC-RUN-12 | With an injected fake clock, a run is stopped with `VL0603` (`reproducible: false`) only once the clock passes 300 s; a run of 128 invocations each using its full `max_fuel` under a clock advancing at `FUEL_PER_MS` completes without `VL0603` (D-51). |
| AC-RUN-13 | Every leaf, wired and composite output is checked before its own checks; invalid nested record fields, list items and present optionals produce `VL0504` with the first path, while `nothing` passes an optional domain (R-RUN-26). Tested by D4. |
| AC-RUN-14 | Closed sets, Number bounds/whole, Text scalar length and residual cross-field predicates reject invalid outputs; a value-error condition is non-membership, a failed child propagates, and no own check runs afterward (R-RUN-26). Tested by D4. |
| AC-RUN-15 | Domain-free values have no membership overhead; exact fuel debits use `DOMAIN_VISIT_FUEL`, repeated paths and predicate/Text costs. Closed-set lookup allocates no per-check List; predicate allocations count identically on both backends. Exhaustion at an injected debit is `VL0601`; values, paths, fuel and memory failures agree (R-RUN-27). Tested by D4. |
| AC-RUN-16 | Deep invalid JSON domains produce `VL0902` before body execution, including predicate value errors; valid inputs/optional `nothing` pass. Verification/examples use the identical fuel-charging entry walk, but invalid generated/example input membership is `VL0607`; budget errors retain their codes (R-RUN-28). Tested by D4. |
| AC-RUN-17 | A body receives only fuel left after input validation; output validation uses the backend-reported remainder. Verification/examples and run agree on `max_fuel_observed`, exhaustion debit and diagnostics for interpreter/WASM bodies; neither backend imports/depends on `velme-check` (R-RUN-27–28). Tested by D4. |
| AC-RUN-18 | A `when` block runs only its taken arm's calls: with the condition true the `when` arm's, with it false the `otherwise` arm's; bindings of the other arm have no `call` event and are listed in the `gate` entry's `not_taken`, and that one `gates[]` entry is `{form: "when", conds: [{text, value}], taken, not_taken}`, `taken` being 0 or 1; the arm not taken's arguments are never evaluated (R-RUN-29). |
| AC-RUN-19 | A `choose` block runs the first true `when` arm in source order even when a later one is true too; with none true and no `otherwise`, its bindings are `nothing` and its `gate` entry has no `taken`; with none true and an `otherwise`, that arm runs; a condition after the first true one is not evaluated, charged or traced (`conds` ends at the first true one), so one that would fail `VL0602` there doesn't (R-RUN-29). |
| AC-RUN-20 | A condition that fails with a value error fails the parent with the condition's own diagnostic, not a child's, and every binding of the block is `skipped`; the block's `gate` entry's `conds` ends at the failing condition, without `value`, and has no `taken` (R-RUN-29, R-RUN-09). |
| AC-RUN-21 | A gate block referencing a binding of wave 1 runs in wave 2, and its taken arm's bindings that depend on each other run in successive sub-waves; `velme explain` renders it as "When …:" / "Otherwise:" (R-RUN-06, R-RUN-29). |
| AC-RUN-22 | `for` over a 3-item list calls the child 3 times and binds the outputs in list order, each `call` event carrying `index` 0, 1, 2; over `[]` it calls nothing and binds `[]`; `velme explain` renders "For each … in …:" (R-RUN-30). |
| AC-RUN-23 | Iterations 1 and 2 of a `for` both fail: the reported failure is index 1's across 100 runs with random scheduling delays and `--jobs 1` and `8`, and every iteration's real outcome appears in the trace (R-RUN-30, D-9). |
| AC-RUN-24 | Assembling a `for` result charges the parent invocation 16 bytes plus the items' memory and 1 fuel per item: a parent whose `budget` leaves too little fails with `VL0604` or `VL0601` at that step, with the same figures every run (R-RUN-30). |
| AC-RUN-25 | A run that starts 10 001 goal invocations (root included: a `for` over 10 000 items under the root, or nested `for`s none of whose lists passes `max_list_size`) stops with `VL0611` at run time, while one that starts exactly 10 000 succeeds; a `calls=` budget tightens the metered cap for that goal's subtree, counted per invocation of that goal, itself included (R-RUN-31). |
| AC-RUN-26 | A run whose invocations together spend more than `max_run_fuel` stops with `VL0611`, outranking a child failure in the same run; the trace holds only the root `goal` event, with `calls: []`, and is marked `"stopped": true`; a run whose complete execution would pass both `max_run_fuel` and `read_max_ops` reports `VL0611` with the same message whichever it reaches first, `stopped_by` naming that key; code, message and trace (`stopped_by` excluded) are identical for `--jobs 1` and `--jobs 8` across 100 runs with random scheduling delays, with `results[].calls[]` omitted and no notes on the diagnostic (R-RUN-31). |
| AC-RUN-27 | Under an injected fake clock advancing at `FUEL_PER_MS`, a run reaching `max_run_fuel` stops with `VL0611`, never `VL0603` (R-RUN-24). |
| AC-RUN-28 | In a `velme run` whose handler is a test stub, the 257th `read_text` of a run is `VL0611`, `stopped_by` and `-v` naming `read_max_ops`, deterministically across `--jobs` values, and neither it nor any later effect operation is performed; a project raising `read_max_ops` to 300 lets the same run succeed; a value above the ceiling is `VL0902` (R-RUN-31). |
| AC-RUN-29 | A fetch answered 503, 503, 200 by a local test server returns the 200 response after waits of 0.5 s and 1 s on an injected clock, counts once toward `fetch_max_ops`, and leaves one `effect` event with retry count 2; a 404 or 400 is never retried; `Retry-After: 1` waits 1 s (R-RUN-32). |
| AC-RUN-30 | A fetch run past `fetch_max_wait` fails with `VL0609` naming `fetch_max_wait`, and the failure is traced and recorded as an effect event; time waiting on a fetch never counts toward the watchdog's 300 s (R-RUN-32). |
| AC-RUN-31 | `read_text` on a FIFO inside a `read` grant is `VL0608` (R-RUN-32). |
| AC-RUN-32 | A goal declaring `write` that returns two `OutputFile`s stages them; the files exist only after the whole run succeeds, written atomically in canonical staging order, with the same `Saved` lines and `results[].saved` order for `--jobs 1` and `8`; a missing directory inside the grant is created and an existing file replaced; a link placed at a staged path between staging and commit is refused at commit with `VL0803` and nothing is written; a run whose later sibling fails writes nothing (R-RUN-33, R-RUN-34). |
| AC-RUN-33 | Two goals saving the same text to one path write it once; two goals saving different texts to one path fail the run with `VL0612` and write nothing (R-RUN-34). |
| AC-RUN-34 | Staging a file past `write_max_files` or bytes past `write_max_bytes` is `VL0611`, `stopped_by` naming the key, and nothing is written (R-RUN-33, R-RUN-31). |
| AC-RUN-35 | A local function recursing 256 frames deep returns; at 257 the run fails with `VL0610` ("called itself too deeply"), and the 257th body never runs; `apply` charges its entry fuel before evaluating its arguments, and the arguments before the depth check, so an argument failing with `VL0602` at depth 257 reports `VL0602` (R-RUN-35). |
| AC-RUN-36 | Recursion that never stops fails with `VL0601`, not a stack overflow; local-function frames add nothing to the memory figure (R-RUN-36). |
| AC-RUN-37 | The CLI runs the deepest local recursion (256 frames of 64-level function bodies) on its 64 MiB stack without overflow (R-RUN-25). |
| AC-RUN-38 | A collection node whose push takes the open scratch frames past 16 MiB fails with `VL0610` ("nested too deeply") after its entry fuel and operands and before any element is visited: with fuel for only the entry it is `VL0601`, with memory for all but its `list` it is `VL0604`, a `reduce` whose `init` fails reports that failure, and an element that would fail `VL0602`, `VL0606` or `VL0604` is never reached (R-RUN-39, D-195). |
| AC-RUN-39 | Every 0.2 golden program's fuel and memory figures are unchanged by the scratch stack, and a check line nested 32 levels deep over 10 000-item lists stays within `SCRATCH_STACK_BYTES` (R-RUN-39). |
| AC-RUN-40 | Two runs with `--seed 7` give the same `fresh_seed()` values, which equal the BLAKE3 derivation of R-RUN-05 over their path and ordinal; two concurrent goals' first `fresh_seed()` differ; every `now_ms()` in one run returns one value (R-RUN-05). |
| AC-RUN-41 | For a run without send grants or transitive send, `--record` writes a `velme-run/1` document for absent or empty bindings and a `velme-run/2` document with the canonical binding map for nonempty bindings. Both formats replay under the same payload rules. The document includes the format, goal, `execution_id`, versions, inputs, the effective effect config, record policy, `run_seed` and `now_ms` when their capabilities are declared, effect events and outcome; with `digest` a `read` event keeps its arguments and `{"digest","bytes"}`, with `full` the payload, with `none` only digests. A resolved credential in a `read_text` or `fetch_text` operand or result suppresses the trace-only event without changing the verdict. A credential match suppresses recording. A writer that exceeds the serialized limit, including on its trailing newline, preserves the previous record and committed outputs (R-RUN-37, R-RUN-38, D-290). |
| AC-RUN-42 | Replaying a `full` record gives the same result and trace (durations excluded) with no file read, fetch or write; a record with a `digest` payload, or of another `execution_id`, is refused with `VL0904`; with `--live`, a file changed since the record is `VL0904` naming it; plain replay applies the recorded limits, not the project's; `--live` after the project's effect config changed is `VL0904`; a failed run writes its record with the failure outcome; a `VL0611` record whose replay reaches an operation it lacks replays to `VL0611`, and a `/1` or `/2` record whose outcome is a commit-time `VL0803` replays to the pre-commit outcome with a note naming it, neither being `VL0607`; a /3 replay verifies the precommit digest, restores the recorded immediate responses and refusals at their ordinals, and reports historical staged results and stops without dispatch. A serialized record above the D-290 bound is refused before JSON decoding in each format. Replay refuses an immediate confirmation followed by an unattended cap refusal for the same pair, and a confirmed or declined staged batch with all members known opted in. A mixed batch and staged terminal-display failures remain representable (R-RUN-38). |
| AC-RUN-43 | A goal with no `effects` in its subtree gives the same result and trace with any `--seed` and on any day (R-RUN-13). |
| AC-RUN-44 | A `for` whose 300 iterations each return a 1 MiB output stops with `VL0611` once the outputs retained pass `max_run_output_bytes` (256 MiB), `stopped_by` naming it, with code and trace identical for `--jobs 1` and `8`; every 0.2 golden program stays far below it (R-RUN-31, D-188). |
| AC-RUN-45 | `velme trace --json` of a run whose `for` passes a 1 MiB argument to each of 300 iterations keeps every slot's value, in source order, until the rendered values reach `MAX_TRACE_VALUE_BYTES` (256 MiB), then marks the slot that would pass it and every later slot `"truncated": true` with no value; the first cut slot is the same for `--jobs 1` and `8`, the run's result is unchanged, and every 0.2 golden program's trace is uncut (R-RUN-20, D-191). |
| AC-RUN-46 | group_by preserves first key appearance and item order, including empty input (R-BLT-19). |
| AC-RUN-47 | to_map and map_lit evaluate keys then values left to right and preserve first position with last value on duplicate keys (R-BLT-20). |
| AC-RUN-48 | Every map node and reader charges its specified fuel formula, including empty and long Text keys (R-RUN-04). |
| AC-RUN-49 | Map, Entry and reader lists charge their specified logical sizes and lookup readers charge no memory (§7.1). |
| AC-RUN-50 | With sufficient budget, `group_by` and `to_map` over a 10 000-item list build; a `map_lit` of 1 000 pairs is accepted and one of 1 001 pairs is rejected at validation (R-RUN-04, R-IR-36). |
| AC-RUN-51 | Each map builder pushes its specified scratch frame; overflow is VL0610 after entry fuel and list operand, before element failures (R-RUN-39). |
| AC-RUN-52 | Map builder failure ordering follows entry fuel, operand, push, elements, size, memory and remaining fuel (D-88). |
| AC-RUN-53 | Each Text/CSV builtin charges its full formula in R-RUN-04's Text/CSV order: a budget one short of the entry terms is `VL0601` before any work; a List result past `max_list_size` is `VL0606` before output fuel (a Text result has no size check); one short of the output terms is `VL0601` before memory; a memory budget one short is `VL0604` (R-RUN-04, D-88). |
| AC-RUN-54 | `VL0602` from `replace`, `at`, `slice`, `round` and `to_fixed` wins over the size, output-fuel and memory failures of the same call; entry fuel still comes first (R-RUN-04). |
| AC-RUN-55 | Under `velme/0.4`, `today()` and `now_ms()` in one run agree (the date of the reading); `today()` counts one ordinal step, so a later `read_text` in the same invocation records ordinal 1; a recording of a run calling `today()` holds `now_ms` and no `today` event, and its replay returns the same date; `format_date` one fuel short of its output terms is `VL0601` before memory is charged (R-RUN-04, R-RUN-05, D-240). |
| AC-RUN-56 | The locked report covers both `if` arms, observes the lazy default of `unwrap_or` and the short-circuit of `and` and `or`, and leaves empty collections' predicates uncovered. It records no hit for a failed decision operand or a failing predicate visit and records a resolved choice before its selected expression runs. It includes sites inside lambdas and local functions in typed preorder, combines repeated visits to the same lexical site, and counts unreachable sites in the denominator. It preserves site paths, kinds and order across equivalent bodies in the 0.3 and 0.4 codecs, reports zero sites explicitly, and lists all sites past 64 (R-RUN-40, D-259). |
| AC-RUN-57 | A corpus of bodies gives the same values, fuel and memory spent, and traces with and without branch observation. For deterministic failures, the first failure and its diagnostic code, trace, fuel and memory are identical. Its deterministically terminating leaf bodies give the same values on the interpreter and on WASM (R-RUN-40). |
| AC-RUN-58 | A root whose body fits, but whose body plus own checks cost one fuel unit over `max_run_fuel`, stops with `VL0611` in build verification, locked build replay, `velme test`, and `velme run`. At exactly the cap, build accepts and run and test pass against the resulting lock on both backends. Covers suites with and without examples (R-CHK-08, R-RUN-31, D-260). |
| AC-RUN-59 | On interp and wasm a bound live fetch refuses a missing or unusable secret before the request. A usable value passes preflight on both backends and produces the same result and HTTP method, path, headers and body, allowing for the loopback port. A shared value accepted by an earlier header placement and rejected by a later bearer placement names the bearer binding. An approved live replay cannot reissue a fetch from a record with absent binding metadata (R-RUN-41). |
| AC-RUN-60 | Approval, build and locked test of a fetch-declaring goal, and replay without live I/O, do not resolve a secret, even when its environment entry is unusable (R-RUN-41). |
| AC-RUN-61 | If a later staged destination becomes an alias of a user store, `VL0803` restores the original identities of replaced files and removes earlier published outputs that were previously absent. If interference prevents restoration, `VL0803` names each unrestored destination and its recorded set-aside path in a note, and omits it from `saved` (R-RUN-34). |
| AC-RUN-62 | Outbound preview gives `VL0611` when an operation crosses `send_max_ops` and exceeds an operand ceiling on the same call, on the interpreter and WASM. Earlier prepared requests remain visible, with no further operation, dispatch or file publication (R-RUN-42–43). |
| AC-RUN-63 | A live transitive send run invokes siblings serially in source order at any job count. After a required check or result budget failure, a prepared immediate request stays unsent with `gate_closed` before consent, charge or DNS. A successful evaluation sorts the staged batch by canonical invocation order and ordinal, takes consent before publication, then dispatches serially after publication and stops at the first failure. A watchdog stop before publication commits rolls back the staged files and the batch remains unsent (R-RUN-42–43). |
| AC-RUN-64 | The approved send operation, unattended, response, attempt-time and cumulative wait limits are enforced. Unattended immediate attempts are charged before DNS and the unattended batch fits wholly or is refused. Watchdog, cumulative wait and attempt expiry take precedence in that order at a tie. Each ordinal has at most one attempt. Immediate response fixtures reject a nonempty 204 or 304 body and header values containing DEL or any other ASCII control byte except horizontal tab, with `VL0204`. An invalid wire header value remains `VL0608`, and replay rejects an invalid normalized response with `VL0904` (R-RUN-42, R-RUN-38). |
| AC-RUN-65 | Live run and trace of a transitive send root refuse missing approval, one-run permission, missing or rotated pins, terminal stdin for `--input -`, and an unverifiable store; effective secrets are checked before execution (R-RUN-41, R-CLI-37). |
| AC-RUN-66 | Browser Run and Preview expose the effective scope before execution. Inspect returns a ticket. Accept consumes it once. Missing tickets and tickets superseded by changes to revision, virtual files, fixtures, input or grants yield zero executions and no file changes. Both paths bind the displayed immutable scope, intersect grants and screen selectable routes in deterministic order, then recheck requests. Native approvals and credential-bound routes inside the effective grant are refused. A mixed project can use public fixtures and preview routes when its credential route is excluded. Transitive send is Preview-only with `VL0802` guidance, and a selection outside the grant fails with `VL0803`. Offline fetch observes native identity, duplicate, miss and response limits. Virtual files enforce scoped paths, byte-ordered listings, committed reads and metered staging. Bounded success publishes result and files once for the matching Worker, revision, request and file generation. A delayed reply after a same-Worker revision or file generation change cannot publish. Duplicate, failed and cancelled work cannot publish. Preview orders screened requests, stops at the first immediate request, preserves a bounded safe prefix with explicit truncation or overflow, and can show proposed writes. Preview publishes and records nothing, and neither browser path uses runtime DNS or dispatches a request (R-RUN-44). |
| AC-RUN-67 | The bounded Chromium dossier (RFC 0008 §5, R-RUN-44) compares locked gallery Run bytes and projected Trace bytes against the native interpreter with production concurrency and one job. Remove only invocation timings and top-level trace `stopped_by`. Pin inputs, artifacts, limits, clock, seed and ordered effects. Exercise admitted sibling failures and competing cap keys, ordered loops, fuel and wide counters, decimals, UTC rollover, truncation, fixtures, CLI replay, staged rollback and Preview refusal. Compare injected timeouts separately from real Worker termination and stale replies. Probe the §2 resource boundaries and fail on traps, missing inputs or runner, or deadline expiry. |
| AC-RUN-68 | The question finder (R-RUN-45) takes an input for a branch of the main goal's own body before one for a goal below it, and none for a branch that no main input reaches. Each kind of change gives its candidates in order, and one changed cell of a 20-row file reaches a branch. An example heavier than a candidate may be still counts what it takes. A candidate that fails, isn't in its domain, is longer than the cap or gives an answer past it is no question, and a closure with an effect has none. The same program gives the same bytes twice, asking one by one gives the same questions as asking for all, and each bound ends the search with what was found. Steps are nested, in order, once each and capped, and numbers past `f64` keep every digit. An observed run is equal to a plain one. |
| AC-RUN-69 | Under `velme/0.6` fill two missing optional fields for 2 extra fuel. Decode `{}` into a record declaring `a: Text?` then `b: Number`. Excluding operands, 3 pays entry, bytes and object. With 3 fail at the fill (`VL0601`), with 4 return `nothing` after spending 4. Reverse the declarations and return `nothing` for 3 (R-BLT-41). On a 65-byte `json_items` input of ` [0,null]` padded with spaces charge 6 excluding operands, twice for two calls. Check `json_field` charges skipped values too, stopping at first failure. Keep spent fuel on `nothing` (R-RUN-04). |
| AC-RUN-70 | Under `velme/0.6` test both piece readers at exact fuel, scratch and result memory and one short (`VL0601`, `VL0610`, `VL0604`). Include nested skipped content, shared bytes, no result charge on `nothing` and `max_list_size` array items vs one extra (`VL0606`). Exhaustion before malformed input wins (R-RUN-39). For `json_field('{"x":0}', "x")` scratch 72 passes and 71 fails. At skipped depths 64 and 65 including the root object require 72 and 80 bytes respectively, failing one byte short. For `json_items('[0]')` require `64 + 24 = 88`, failing at 87. At limit 1 stop immediately after the comma before a malformed second item or its debit, so `json_items('[0,]')` gives `VL0606`. Pin value debit before frame push and stop at the second requested key before its value. |
| AC-RUN-71 | Under `velme/0.6` both `at` and `slice` on 65 bytes cost 3 excluding operands, even for a one-scalar result. 2 fails with `VL0601` even for an invalid bound. With 3 invalid bounds give `VL0602` before memory. For `at("🙂",0)` and `slice("🙂",0,1)` pay `1 + 1 = 2` fuel and `16 + 8 = 24` bytes even when shared. At 23 bytes fail with `VL0604`. An empty Text slice costs 16 bytes (R-RUN-04). List `concat([1], [2])` costs `1 + 1 + 1 = 3` and needs 48 result bytes. Test 2 fuel and 47 bytes separately (`VL0601` and `VL0604`). |
| AC-RUN-72 | Under `velme/0.6` in the interpreter, reverse-key maps inside optional list items and domain records reach membership, checks, staged writes, trace and record in key order. Decode `{"b":{"x":1},"a":{}}` and `{"a":{},"b":{"x":1}}` to the same ordered value. For a send, pass the map through `encode_json` and match the resulting Text against the `post_json` stub. Both spellings must send `{"a":{},"b":{"x":1}}`. Check that `keys({"z":1,"a":2})` yields `["a","z"]` (R-TYP-43). With several failing values report the first in key order. Pin `result["a.b"]`, `result[""]`, `result["2026-03-20"]` and an escaped control key for `VL0504`, and the corresponding parameter paths for `VL0902` (R-CLI-17). Gate joins, wires and `for` preserve ordered results and iteration order (R-RUN-26, R-RUN-28–30, R-RUN-33, R-RUN-38). Use fields in declaration order and items by index, stopping at absent optionals. |
| AC-RUN-73 | Under `velme/0.6` charge ordering to each recipient, decoder and returning goal, counting shared subtrees twice and map-free returns as before. A wire, gate join or `for` collection adds no ordering pass fuel or memory between return and receipt (D-403). Test R-RUN-04 totals at exact fuel and one short, including long keys, empty maps, unequal lengths, early and late differences and no equality sort. For `{"a":{},"b":{"x":1}}` and `{"b":{"x":1},"a":{}}` as `Map<Text, Map<Text, Number>>`, isolate one typed receipt or return. Each key weighs 2. Root visit and entry cost 2, push `64 + 48 × 2 = 160`. Visit `a` for 1, empty visit and entry cost 2, push 64 (224 live), charge 16 bytes and 0 remaining fuel and pop. Visit `b` for 1, singleton visit and entry cost 2, push 112 (`160 + 112 = 272` live), visit `x` for 1, charge `16 + 8 + 24 + 16 = 64` bytes then `2 × 2 = 4` fuel and pop. Root charges `16 + (8 + 24 + 16) + (8 + 24 + 64) = 160` bytes then `3 × 4 = 12` fuel and pops. Totals `2 + 1 + 2 + 1 + 2 + 1 + 4 + 12 = 25` fuel, `16 + 64 + 160 = 240` memory. On decode, excluding the operand, pay `1 + 1 + 4 = 6` for entry, bytes and values, plus 0 at the empty close, 4 at the singleton close and 12 at the root close, in wire order. The scan pays 22 and peaks at `112 + 112 = 224` and `max(64 + 112, 112 + 64) = 176` scratch respectively. Once the whole text is valid, charge 240 memory (`VL0604`) then `25 − 4 − 12 = 9` fuel (`VL0601`), for `22 + 9 = 31` fuel total, with no further scratch charge or provisional copy. With 239 memory and 30 fuel fail with `VL0604` after 22 fuel. With 240 memory and 30 fuel fail with `VL0601` after charging 240 memory (30 fuel spent). At 224 and 176 scratch both decode; at 223 and 175 fail in the scan (`VL0610`). For the executable source literal in AC-RUN-72 charge `1 + 3 × 4 = 13` excluding pair operands, no additional 16-fuel pass. The outer `keys` costs 3 excluding its operand. Rebuilt lists and records pay once each. Excluding operands, `{"a":1} == {"a":1}` costs `1 + (1 + 1 × 2) + 1 = 5`, singleton list `contains` costs `1 + 5 = 6`. Test a missing key (4), a nested map, Date keys across the epoch and Number keys `-1` and `0` with a cheap difference at `-1` and an expensive one at `0`. Numeric order stops at `-1` regardless of insertion order. |
| AC-RUN-74 | Under `velme/0.6` order two entries at 160 available scratch bytes and fail at 159. Test each budget at the limit and one short, pairing failures to establish entry fuel → operand → scratch → visit → size → result memory → remaining fuel. Limit 1 on `{"a":1,"b":2,"a":3}` and `{"a":1,}`, and limit 2 on `{"a":1,"a":2,"b":3}`, give `VL0606` immediately after accepting the comma, before examining what follows. At limit 2 `{"a":1,"a":2}` gives `nothing` or input `VL0902` only after close. At limit 3 a malformed third value in `{"a":1,"a":2,"b":]}` stops the scan before the repeat check. At limit 2 stop instead with `VL0606` after the second comma. At limit 1 the source literal `{"a":1,"a":2}` still fails at compile time (`VL0204`). Exclude operands in the following decodes. With 64 scratch bytes `{"x":]}` gives `nothing`, with 63 fail at `{` (`VL0610`). For `{"x":1}` fail at 111 before append, pass at 112. Decode `{"k":{"n":1,"x":[0]}}` as `Map<Text, R>` (`R { n: Number }`): the open raw map frame serves as the decode frame for skipped `"x"` (`64 + 8 = 72`), peaking at the pair append (`64 + 48 = 112`); pass at 112 scratch and fail at 111 (`VL0610`). Decode `{"bad":1}` as `Map<Date, Number>` with 3 fuel (entry, bytes, `{`): reject the invalid Date key as soon as its string ends and return `nothing` for 3 fuel before debiting `1`. At limit 2 `{"a":1,"a":2}` needs 160 scratch and `1 + 1 + 3 + 12 = 17` fuel for `nothing`, with 159 fail at second append, with 16 fail before sorting (`VL0601`). Decode `{"a":{"x":1,"y":2},"b":{"x":1,"y":2}}` with 9 fuel and sufficient scratch. Entry, bytes and four starters cost 6. At the first child’s `}`, 3 cannot pay `3 × 4 = 12`. Fail there with `VL0601`, 9 spent, before any sort, repeat check, parent append or second child. No result memory or `map_work`. Earlier exhaustion wins and failed decode retains charges (R-RUN-39). |
