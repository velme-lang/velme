# 13 — The `check` Assertion Language

**Status:** v0.3 · **Area:** CHK
**Read when:** changing check type rules, check evaluation, check failure reports, which checks count as tested, `when` conditions, or how checks are lowered for the runtime.
**Depends on:** [SPEC](../SPEC.md), [10-syntax-grammar](10-syntax-grammar.md) §4, [11-types](11-types.md), [14-builtins](14-builtins.md), [92-decisions-questions](../reference/92-decisions-questions.md) (D-6, D-20, D-180, D-236, D-237, D-373)

## 1. Purpose & boundaries

`check` is a small, deterministic assertion language. The runtime — never an LLM — decides whether a result passes
(INV-2). The grammar is the `expr` production of [10-syntax-grammar](10-syntax-grammar.md) §4; operator types are in
[11-types](11-types.md) §8; helper signatures in [14-builtins](14-builtins.md). A check is a property of the result,
not a proof: it is evaluated on concrete inputs.

```text
check:
    - result > 0 and result < 10
    - result.player.name != ""
    - every ball in result has ball.bounce >= 5
    - if players is not empty then result is not empty
```

**R-CHK-01** Each `- expr` item must have type `Boolean`; otherwise `VL0204` ("a check must be true or false").

## 2. Scope

**R-CHK-02** Names visible in a check:

| Name | Type | Available |
|---|---|---|
| each parameter | declared type | always |
| each `call` binding | callee output type | composite and wired goals |
| `result` | goal output type | always |
| quantifier variable | element type | inside its `has` body |

A quantifier variable that repeats a visible name is `VL0306 DuplicateBinding`. Unknown names are `VL0202 UnknownName`.

**R-CHK-03** Checks call only built-ins marked "checks" in [14-builtins](14-builtins.md). Calling a goal from a check is
`VL0303 InvalidCall`: a check observes one execution, it never starts another. Effect operations (`language/14` §6)
are never callable from a check, which therefore never performs an effect (INV-2, D-173). One named in a check is
`VL0202` with the help "`now_ms` uses the `clock` effect, and checks never use effects (R-CHK-03)", naming the
operation and its capability, since the name is in the catalog. From 0.4 the Text/CSV built-ins (`language/14`
§2.2) are check-callable by name, as `at(xs, 0)`, `lower(s)` or `to_fixed(x, 2) == "7.50"`: checks have no subscript,
method, f-string or Text `+` syntax, and `round`'s `mode` must be a Text literal of R-BLT-29's seven names. `decode_json`'s second argument in a check is a type
name, a record name or `Number`, `Text` or `Boolean`, read as a type in that position only; `List<T>`, `T?` and a
Domain name can't be written there (`language/14` R-BLT-15). Under `velme/0.4` the Date built-ins (`language/14`
§2.3) are check-callable too, as `result.due == add_days(input.issued, input.term)` or `years_between(person.born,
input.today) >= 18`; a `format_date` or two-argument `parse_date` pattern must be a Text literal (R-BLT-39, `VL0204`
otherwise). `today()` is an effect operation like `now_ms()` and never callable from a check. Under `velme/0.3` a
Date built-in named in a check is `VL0204` with help "Dates need `language: velme/0.4`" (D-237).

Under `velme/0.6` only, R-BLT-40–48 extend the check catalog with map readers and emptiness, JSON options
and pieces, Instant value builtins and overloads, Text `at` and `slice` and list `concat`. `decode_json`
still takes a type name (R-BLT-15). `entries`, subscripts and `now()` stay unavailable. In a map literal
the keys are Text literals and the values are expressions (R-TYP-43).

## 3. Constructs

| Construct | Meaning | Notes |
|---|---|---|
| `a == b`, `!=`, `<`, `<=`, `>`, `>=` | comparison | R-TYP-20 table |
| `a + b`, `-`, `*`, `/`, unary `-` | `Number` arithmetic | D-6; errors per §5 |
| `a and b`, `a or b`, `not a` | Boolean logic | short-circuit, left to right |
| `if a then b` | implication, ≡ `not a or b` | D-6; `b` not evaluated when `a` is false |
| `x is empty`, `x is not empty` | emptiness of `T?`, `List`, `Text`, also maps under `velme/0.6` only | R-TYP-20 |
| `x is whole`, `x is not whole` | Number has no fractional part, or its negation | R-TYP-07; domains use the base; nullable operands need narrowing |
| `x.field` | field access | `VL0205` if unknown; `VL0207` on un-narrowed `T?`; on a `Date`, `.year`, `.month`, `.day` (`language/11` R-TYP-35) |
| `xs.field` | projection → `List<F>` | R-TYP-14 |
| `xs.length`, `t.length`, `m.length` for maps under `velme/0.6` only | length | |
| `maximum(xs)`, `minimum(xs)`, `sum(xs)`, `contains(xs, v)` | collection helpers | `maximum`/`minimum` return `Number?`, or `Date?` on a `List<Date>`, also `Instant?` on `List<Instant>` under `velme/0.6` only |
| `every x in xs has P` | all elements satisfy `P` (true for `[]`) | |
| `some x in xs has P` | at least one element satisfies `P` (false for `[]`) | |
| literals, record literals, list literals | values | R-TYP-17 |

**R-CHK-04** Narrowing (R-TYP-22) applies inside checks. Because `maximum` returns `Number?`, "biggest" properties are
written with a quantifier, which reads naturally and needs no narrowing:

```text
- if result is not empty then every p in players has result.jump_height >= p.jump_height
```

## 4. Evaluation

**R-CHK-05** Checks are evaluated after the goal produces its output, on every run (D-20) and on every verification
input. Every item is evaluated, in source order; each item is independent (narrowing does not cross items).

**R-CHK-06** Evaluation is deterministic: `and`/`or`/`if` short-circuit left to right; quantifiers visit elements in list
order and stop at the first element that decides the answer (first counterexample for `every`, first witness for
`some`).

**R-CHK-07** Errors raised while evaluating a check item — `VL0602 ArithmeticError` (e.g. division by zero), or any
other value error — make **that item fail**. The goal fails with `VL0501 CheckFailed`, and the report attaches the
underlying code as the cause ("could not evaluate `a / b`: VL0602 division by zero"). Rationale: a check that cannot be
shown true is not satisfied, and learners see one failure kind for a broken contract.

**R-CHK-08** Check evaluation is charged to the goal invocation's budget. The root goal's own checks also count
toward `max_run_fuel` on every path (D-260, R-RUN-31). Exhausting a budget during checks reports the budget failure
(`VL0601`, `VL0603`, `VL0604`, `VL0606`, or `VL0611`).

**R-CHK-09** If several items fail, all are reported in source order; the goal's failure (and its trace entry, D-9)
cites the first.

## 5. Failure report

**R-CHK-10** A `VL0501` report contains:

| Part | Example |
|---|---|
| goal and failing assertion, as written, with source span | `BuildPlayerSummary` · `result.rank == rank` |
| values of every path and helper call in the assertion | `result.rank = 3`, `rank = 4` |
| for `==` / `!=` / ordering: Expected / Received | Expected `4`, Received `3` |
| for `every` / `some`: the deciding element's index and value | `result[2] = Ball(bounce: 3)` fails `ball.bounce >= 5` |
| for short-circuited operands: marked "not evaluated" | |
| cause code, if R-CHK-07 applied | `VL0602` |
| the goal's inputs and binding values (via the trace) | [30-execution-vibevm](../runtime/30-execution-vibevm.md) |

Values render in the canonical JSON form ([11-types](11-types.md) §10), truncated for display as in
[30-execution-vibevm](../runtime/30-execution-vibevm.md) R-RUN-20, with the full value
available in `velme trace --json`.

## 6. Lowering

**R-CHK-11** The compiler lowers each check item to the IR expression subset ([21-ir](../compiler/21-ir.md)), whose
meaning the reference interpreter defines, so a check means what the goal's own IR would (INV-3). Checks and examples
always evaluate on the reference interpreter, whichever executor ran the goal body (D-80): a report depends only on the
lowered check and the invocation's values and spent budget, which INV-3 makes the same on every backend. Lowering is
deterministic and never involves an LLM:

| Surface | Lowered form |
|---|---|
| `every x in xs has P` | `all(xs, x -> P)` |
| `some x in xs has P` | `any(xs, x -> P)` |
| `if A then B` | `or(not A, B)` (short-circuit) |
| `xs.field` (projection) | `map(xs, e -> e.field)` |
| `x.length` | `length(x)` |
| `x is empty` / `is not empty` | `is_empty(x)` / `not is_empty(x)` |

Each lowered node keeps its source span so reports (§5) point at the learner's text. A lowered check or example passes
the validator's structure, name and type stages (21 §6 stages 2–4: no `call` node, no name bound twice) in its goal's
check scope — its inputs, call bindings and `result`, and every record type of the program — before anything evaluates
it, so the interpreter runs only validated IR (INV-1, D-84); a failure there is a compiler bug (`VL0607`). Stage 7's
limits bound what an LLM writes, not checked source, which can pass them (a 200-operator chain, five nested
quantifiers, a 1 001-item list); a lowered check's depth is bounded by its source line instead (`runtime/30` R-RUN-25).

**R-CHK-12** Checks are part of the goal's normalized source and therefore of its fingerprint (D-11); they are sent to
the LLM as the specification to satisfy ([22-spellbook-synthesis](../compiler/22-spellbook-synthesis.md)), but their
truth is decided only here.

### 6.1 Domain conditions

**R-CHK-13** The expression after `where` uses this chapter's complete check expression language, with one
additional binding `value` of the unconstrained base type (the underlying record for a record domain). It must
return Boolean. It sees no goal parameters, call bindings or `result`; only `value`, its quantifier variables,
record constructors and check-callable built-ins. Record conditions may relate fields, e.g.
`value.discount <= value.price`. Type errors in the condition are `VL0209` (R-TYP-29). Outside a declaration,
`is whole` is also available in ordinary checks: `x is whole` lowers to `floor(x) == x`, and `is not whole` to
its negation, with Number operands required (`VL0206`, or `VL0207` before nullable narrowing).

**R-CHK-14** Split a condition by flattening only its top-level `and` tree, in source order. Extract only:

| Conjunct | Exact-generation constraint |
|---|---|
| `value > n`, `>= n`, `< n`, `<= n` on Number, or the reversed literal comparison | one lower / one upper bound, exclusive / inclusive |
| `value is whole` on Number | integer-valued generation |
| `value.length > n`, `>= n`, `< n`, `<= n` on Text, or the reversed literal comparison | one lower / one upper length bound; Unicode scalars |

For Number bounds, `n` is a Number literal, including a signed literal. For Text length bounds it must be a
non-negative whole literal; a negative or fractional literal bound is `VL0209`. A computed Text length bound
stays a residual filter condition.
Parentheses do not change extraction. Normalize a reversed literal comparison by swapping operands and reversing
its operator (`0 <= value` becomes `value >= 0`; likewise Text length). Such bounds count toward the same duplicate
lower/upper-bound rule. Computed Number or Text length bounds, `==`, negation, implication, disjunction, patterns and record-field
relations remain residual conditions. No other algebraic rewriting or constraint solving occurs. Duplicate bound
directions or whole conjuncts are `VL0209` even if redundant. A Text length interval is intersected with nonnegative
integers; a Number whole interval with integers. Missing endpoints retain the base's limits. Number bounds / whole
on a non-Number, and length bounds on a non-Text domain, are `VL0209`.

**R-CHK-15** Membership requires the closed set or complete `where` condition. The complete condition is retained
in HIR and evaluated once in source order; extraction is for generation/static simple checks, not a rewrite of
membership evaluation. Residual conjuncts are excluded from the artifact IR `domains` table (R-IR-24), and evaluated
by `velme-check` from that HIR, using the same validated lowering and reference interpreter as R-CHK-11. This
evaluation is used for generated-value filtering, the scarcity probe, and input/output membership even when a
WASM body produced the value. A predicate returning false or raising a value error (e.g. `VL0602`) means
"not a member"; input/output reports retain that cause. Budget exhaustion keeps its budget code (R-CHK-08),
and an internal error remains `VL0607`. Conditions are never LLM-judged (INV-2).

### 6.2 Conditions of conditional calls (D-180)

**R-CHK-16** The condition of a `when` arm (`language/12` R-GOAL-27) is a check expression in this chapter's language.
It must have type `Boolean` (`VL0204`). Its scope is the goal's parameters and the bindings on earlier lines, with
narrowing (R-TYP-22); it has no `result`, and naming it there is `VL0101` ("A condition can't use `result`: the goal hasn't made it
yet.", `language/12` R-GOAL-23). It is lowered by R-CHK-11, stored in the compiler-owned `calls` of the goal's
IR (`compiler/21` R-IR-29), and evaluated by `velme-runtime` through `velme-check` on the parent's budget, like call
arguments (D-91, `runtime/30` R-RUN-29). A value error in a condition fails the parent with its own diagnostic, not
`VL0501` (unlike R-CHK-07), and the block's arms are `skipped`. An arm's call arguments are narrowed by its own
condition being true, as R-TYP-22 narrows a `then` branch; an `otherwise` arm gets no narrowing (`language/12` R-GOAL-27).

### 6.3 Consistency of examples and checks (D-250)

**R-CHK-17** For each leaf goal, `velme check` evaluates the checks on each example's inputs with `result` set to
its expected value. A failed check or two examples with equal inputs and different expected values are
`VL0506 ExampleContradictsCheck`. For a composite goal whose checks name call bindings, `velme build` performs the
same validation with those bindings before the first provider request. This validation skips a check or gate only
when its evaluation reads a binding that needs an unbuilt callee. A check that runs out of fuel on an example is
reported as `VL0601` (exit 3) and stops evaluation of that example. An example's `given` answers are part of its
inputs, as in the verification input identity (`compiler/22` R-SYNTH-74).

### 6.4 Checks that tested nothing (D-373)

**R-CHK-18** A check can hold without testing anything. To tell, split each check item into its **parts** by flattening
its top-level `and` tree, in source order; parentheses change nothing. A part is **tested** in a case when:

| Part | Tested when |
|---|---|
| `if A then B` | `A` was true, and `B` was tested |
| `every x in xs has P` | `P` was tested for at least one element |
| `not (some x in xs has P)` | at least one element was visited |
| `A and B` below the top level | `A` or `B` was tested |
| anything else, a hand-written `or` included | it was evaluated |

Evaluating a condition or list without an error doesn't count as testing, even though a value error there would have
failed the check (R-CHK-07).

The cases are the examples and generated inputs of one verification that ran to completion. An omitted case
(`compiler/22` R-SYNTH-73) doesn't count. A part tested in no completed case is **weak**, and the first condition or
list found by descending from it says why: a condition that was never true, or a list that never had an element, in any case that
reached it. Of a nested `and`, the left side gives the reason. With no completed case, no part is weak. Weak describes
the accepted implementation's own runs: a part whose condition or list reads `result` or a call binding may still have
rejected another implementation. Observing this changes no outcome and costs no fuel or memory. `tooling/40` R-CLI-41 says
how weak parts are reported.

#### Checks that mislead

*Informative.* These forms read stronger than they are. The notice is the one of R-CLI-41.

| Form | What it accepts | Does a notice catch it? |
|---|---|---|
| `every x in result has contains(xs, x)` | An empty `result`, whatever `xs` holds. A goal that always returns `[]` passes. | Only if the list was empty in every case. Add a check on the length, or an example with a full answer. |
| `if total > 100 then result.length == 1` | Any answer when `total` is 100 or less. | Only if the condition was never true. Add an example where it is. |
| `if result.length > 3 then total > 100`, when a right answer is never that long | Any answer of 3 items or fewer. It does reject a longer one when `total` is 100 or less. | Yes, since the condition was never true for the accepted implementation, though the check may have rejected another one. If the condition should never be true, check that directly: `result.length <= 3`. |
| `every x in xs has x > 0 and (if x > 100 then total > 0)` | Any `total` while no `x` is over 100. `if A then B and C` hides a nested `if` in `C` the same way. | No. Below the top level, an `and` counts as tested once either side was. Write the `if` as its own item: `every x in xs has if x > 100 then total > 0`. |
| `some x in xs has if x > 5 then x < 10` | Any list with one `x` of 5 or less. | No. A `some` counts as tested once it is evaluated. Use `and`: `some x in xs has x > 5 and x < 10`. |
| `total <= 100 or result.length == 1` | The same as the row above, written with `or`. | No. An `or` counts as tested once it is evaluated. Write it with `if`. |
| `if total == 200 then result == [180]`, beside an example that says the same | Any answer for every other input. | No. The example makes the condition true, so the check was tested, but it adds nothing to the example. |
| `every x in result has round(x, 2) == round(total / 3, 2)` | Any number that rounds to the same cents: for `total` 10, both `3.33` and `3.334`. | No. Compare without `round`, or check `x` itself. Division rounds too (`language/11` R-TYP-04), so `total / 3 * 3 == total` is false when `total` is 1. |

`velme test --shortcuts` (`tooling/40` R-CLI-42) can catch some answers that these forms let through.

When at least one case completed, no notice means that each part was tested at least once. It doesn't mean that the checks
are strong. When every case was omitted, the omission notice says so instead (`compiler/22` R-SYNTH-73), and nothing was
tested.

## 7. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-CHK-01 | `- result + 1` (a `Number`) as a check item yields `VL0204`. |
| AC-CHK-02 | A check using a `call` binding (`result.score == score`) type-checks; using an undefined name yields `VL0202`. |
| AC-CHK-03 | `- CalculateScore(player) > 0` in a check yields `VL0303`. |
| AC-CHK-04 | For `BuildPlayerSummary` returning `rank: 3` when `rank = 4`, the report shows the assertion `result.rank == rank`, Expected `4`, Received `3`, and the binding values. |
| AC-CHK-05 | For an input `xs: List<Number>` given `[]`, `every x in xs has false` is true and `some x in xs has true` is false (a bare `[]` has no element type, R-TYP-13). |
| AC-CHK-06 | `every b in result has b.bounce >= 5` failing on the third element reports index 2 and that element's value, and does not evaluate later elements. |
| AC-CHK-07 | `if players is empty then result is empty` holds when `players` is non-empty regardless of `result`; its `then` side is reported "not evaluated". |
| AC-CHK-08 | A check `- total / count > 1` with `count = 0` fails with `VL0501` citing cause `VL0602`; the goal's output is not returned. |
| AC-CHK-09 | Two failing items are both reported in source order; the trace cites the first. |
| AC-CHK-10 | A check that exhausts fuel yields `VL0601`, not `VL0501`. |
| AC-CHK-11 | The same failing check produces an identical report (values, index, order) on the interpreter and the WASM backend. |
| AC-CHK-12 | Quantifier variable `player` inside a goal with parameter `player` yields `VL0306`. |
| AC-CHK-13 | `is whole` and its negation agree with fractional-part semantics for positive, negative and zero Numbers; nullable use needs narrowing, non-Number use is `VL0206`; lowered checks validate (D2). |
| AC-CHK-14 | A domain condition sees only `value` and check-local names; a record condition relating two fields passes; a goal input, call binding or `result` referenced there yields `VL0209` (D2). |
| AC-CHK-15 | Top-level conjunction extraction finds Number bounds/whole and Text length bounds, including reversed literal comparisons; forward plus reversed bounds in the same direction yield `VL0209`. Computed Number and Text length bounds (e.g. `value.length <= other_expr`), `or` and record relations stay residual; only negative/fractional literal Text length bounds yield `VL0209` (D2). |
| AC-CHK-16 | A residual condition returning false or dividing by zero rejects membership with its cause; fuel exhaustion remains `VL0601`; interpreter/WASM body execution uses the same HIR predicate evaluator (D4). |
| AC-CHK-17 | A `when` condition `order.coupon.valid` with `coupon: Coupon?` yields `VL0207`, `when order.coupon is not empty and order.coupon.valid:` type-checks (R-CHK-16). |
| AC-CHK-18 | A `when total / count > 1:` condition with `count` = 0 fails the parent with `VL0602`, not `VL0501`, and the block's bindings are `skipped` in the trace (R-CHK-16). |
| AC-CHK-19 | A check calling `now_ms()` is rejected with `VL0202`, like any operation not marked "checks", with the help "`now_ms` uses the `clock` effect, and checks never use effects" (R-CHK-03, `language/14` R-BLT-01). |
| AC-CHK-20 | Under `velme/0.4`, checks `result.due == add_days(input.issued, input.term)`, `result.due.month == 3`, `years_between(input.born, input.today) >= 18` and `every r in result: r.renews >= "2026-01-01"` type-check and evaluate; `format_date(result.due, p)` with a non-literal `p` yields `VL0204`; `today() == result.due` in a check yields `VL0202` with the `clock` help; under `velme/0.3` a check calling `add_days` yields `VL0204` with the "Dates need `language: velme/0.4`" help (R-CHK-03, D-237). |
| AC-CHK-21 | `velme check` accepts a consistent leaf example and rejects an expected value that fails a check or a second example with equal inputs and a different expected value with `VL0506`, exit 1. For a composite goal with a check that names a call binding, `velme build` rejects the same contradictions with `VL0506`, exit 1, before sending a provider request (R-CHK-17). |
| AC-CHK-22 | `if`, `every`, `not (some …)` and an `and` below the top level, alone and nested in one another, are weak over cases that don't test them, for the reason R-CHK-18 gives, and aren't weak once a single case does. Watching them changes neither the outcome nor the fuel and memory spent. |
| AC-CHK-23 | The parts of a top-level `and`, parenthesized or not, are judged one by one and listed in source order (R-CHK-18). |
| AC-CHK-24 | A comparison, a hand-written `or` and a `not` of anything but `some` are never weak once evaluated, and nothing is weak when no case completed (R-CHK-18). |
| AC-CHK-25 | Under `velme/0.6` check `every k in keys(result) has contains(prices, k)`, `every v in values(result) has v >= 0` and `get(result, "total", 0) == sum(orders.amount)`. Reject `entries(result)` and `result["USD"]` (R-CHK-03). |
| AC-CHK-26 | Under `velme/0.6` accept a check comparing an Instant result with `"2026-03-20T14:05:00Z"` and reject `now()` in a check with `VL0202` naming `clock` (R-CHK-03). |
