---
name: velme
description: Write, check, build and test programs in Velme (.velme files), where each goal has a plain-language plan plus checks and examples, and a model writes the implementation at build time. Use when the task involves a .velme file, velme.lock, velme.toml or the velme CLI, or asks you to add or fix a Velme goal.
---

# Velme

A `.velme` file holds typed **goals**. Each has a `plan` (what you want), `check`s (what must always hold) and
`examples` (input to expected output). `velme build` asks a model to write an implementation and accepts it only if it
passes the checks and examples. Running it needs no model and gives the same result every time (apart from declared
effects). The plan is never verified: only checks and examples are.

## The hard rule

**Never get to a pass by making the test easier.** Do not:

- delete or comment out an example, a `check` item or a `given:` stub;
- weaken a check, or an `if` condition so that it is true less often;
- change a type or domain to get a pass: narrowing an input's hides the failing input, loosening an output's accepts
  more;
- raise or remove a `budget` value, in the goal or in `velme.toml`.

If a goal still fails, **say which goal is failing**, with its code and message. If an example or check really is
wrong, show the user why and ask before changing it. Never write or edit `velme.lock` or anything under `.velme/`,
and never invent an implementation file. Commit both with the source.

## The loop

| Command | Does | Contacts a model | Writes |
|---|---|---|---|
| `velme check FILE` | syntax, types, call graph, examples against checks (goals without `call:`) | no | nothing |
| `velme build FILE` | writes and verifies each missing or stale goal | yes, for those goals | `velme.lock`, `.velme/artifacts/` |
| `velme test FILE` | runs examples and up to 64 inputs in total on the locked implementations | no | nothing |
| `velme run FILE --goal G --arg x=1` | runs one goal; `--arg` values are JSON | no | files a `write` goal saves |

Run them in that order. Any change to a goal's signature, plan, checks or examples makes its lock stale: `build`
again. In CI use `velme test --locked`, which never calls a model and never writes the lock. `velme explain FILE
--goal G` shows the call graph in words. For a goal with `call:`, `check` does not compare examples with checks; `build`
does, before asking the model, except checks that need a called goal it has not built yet.

Exit codes: `0` passed; `1` the program is invalid; `2` build could not produce an accepted implementation; `3` a
check, example or run failed; `4` lock or artifact problem (usually: run `velme build`); `64` wrong usage or input;
`70` a Velme bug. Add `--json` to get one JSON document (`results[]`, `notices[]`) instead of text.

If `velme` is not installed, point the user to the
[install steps](https://github.com/velme-lang/velme/blob/main/README.md#run-it-locally) and ask before installing.

`build` needs a model: an Anthropic API key (`VELME_API_KEY` or `ANTHROPIC_API_KEY`) or a local Ollama (`--provider ollama`), plus a model
id (`--model ID` or `VELME_MODEL`). Without one it fails with `VL0405`. Then stop and tell the user, for example:
"`check` passes, but I can't build: no model is set up. Set `VELME_API_KEY` (or `ANTHROPIC_API_KEY`) and `VELME_MODEL`, or tell me to use
`--provider ollama` with a model you have." Never put a key in a file.

## Writing a goal

This program passes `velme check` as written. It has the shape to copy: one goal per rule, a domain for bad input, and
examples on **each side of every threshold**.

```velme
language: velme/0.4

type Money = Number where value >= 0
type Quantity = Number where value >= 0

type Item:
    price: Money
    quantity: Quantity

goal Subtotal(items: List<Item>) -> Number:
    plan: "Add up price times quantity for every item."
    check:
        - every item in items has result >= item.price * item.quantity
    examples:
        - Subtotal([]) == 0
        - Subtotal([Item(price: 10, quantity: 3), Item(price: 5, quantity: 1)]) == 35

goal Shipping(total: Number) -> Number:
    plan: "Shipping costs 5, and is free for totals of 50 or more."
    check:
        - if total >= 50 then result == 0
        - if total < 50 then result == 5
    examples:
        - Shipping(49.99) == 5
        - Shipping(50) == 0

goal OrderShipping(items: List<Item>) -> Number:
    call:
        subtotal = Subtotal(items)
        result = Shipping(subtotal)
    plan: "Price the items, then work out the shipping."
    examples:
        - OrderShipping([Item(price: 49, quantity: 1)]) == 5
        - OrderShipping([Item(price: 25, quantity: 2)]) == 0
```

- **Header** `language: velme/0.4` (first line). Indent with spaces. Comments start with `#`.
- **Types:** `Number` (exact decimal), `Text`, `Boolean`, `Date`, `List<T>`, `T?` (`T` or `nothing`). A record is
  `type Name:` with `field: Type` lines, built as `Name(field: value, ...)` with every field given.
- **Domains** limit what a goal accepts: `type Age = Number where value >= 0 and value is whole`,
  `type Name = Text where value.length <= 40`, `type Status = Text one of "active", "paused"`. A record can have one
  too: `type Offer where value.discount <= value.price:`. On a return type, or as the result's record type, it is
  checked before the checks: `build` rejects an implementation that breaks it, and a run fails with `VL0504`.
- **Dates** are written as text, `"2026-03-20"`, wherever a `Date` is expected. Checks can use `add_days(d, n)`,
  `years_between(a, b)` and `d.year`.
- **Goal parts, in this order:** `effects`, `budget`, `call:`, `plan:`, `check:`, `examples:`. A goal needs a `plan` or
  a `result` binding. A long plan is `plan: |` followed by indented lines.
- **`call:`** is the only way to use another goal: `name = Other(a, b.field, 3)`, one per line, each using only inputs
  and earlier names. If the last name is `result`, the goal is just that wiring and no model is asked. Otherwise the
  model writes the last step, from the inputs and those names. No recursion between goals.
- **Conditional and repeated calls:**

```text call
    call:
        order = ReadOrder(path)
        choose:
            when order is not empty and order.total > 0:
                verdict = Accept()
            otherwise:
                verdict = Reject(order)
        lines = for item in items: PriceLine(item)
```

- **`check`** items are `- <Boolean expression>`. They may use the inputs, the `call:` names and `result`: `==`, `<`,
  `and`, `or`, `not`, `if A then B` (no `else`), `x is empty`, `x is not empty`, `x is whole`, `xs.length`,
  `every x in xs has P`, `some x in xs has P`, `sum(xs)`, `maximum(xs)`, `minimum(xs)`, `contains(xs, v)`, `round(x, 2)`, `floor(x)`, `ceil(x)`,
  `clamp(x, low, high)` (cap a value). `maximum` and `minimum` give nothing for an empty list, so compare them only with
  `==`; for an order write `every x in xs has result >= x`. Checks cannot call goals or use effects.
- **`examples`** are `- ThisGoal(literals) == literal`. Only literals: no arithmetic, no calls.
- **`budget`** (for example `budget cpu=10ms memory=4mb`) only tightens limits. Leave it out unless asked for.

## Effects

A goal is pure unless it says otherwise: `effects clock, random, read, fetch, write` (`send` needs `velme/0.5`). A
goal that calls one with an effect must declare that effect too (`VL0309`). `build` and `test` never touch a real
file, clock or server: each example states the answers under `given:`.

```velme
language: velme/0.4

goal LineCount(path: Text) -> Number:
    effects read
    plan: "Count the lines of the file at path that are not empty; 0 if the file is missing."
    check:
        - result >= 0 and result is whole
    examples:
        - LineCount("notes.txt") == 2 given:
            read_text("notes.txt") == "a\n\nb\n"
        - LineCount("gone.txt") == 0 given:
            read_text("gone.txt") == nothing
```

The stubs used most are `read_text(path)`, `list_files(dir)`, `fetch(url) == HttpResponse(status: 200, headers: [],
body: "...")`, `now_ms()` and `today() == "2026-03-20"`. A `write` goal returns
`OutputFile(path: "out/x.txt", text: "...")` values.

Running for real also needs a grant in `velme.toml`, next to the source:

```toml
[effects]
clock = true
read = ["data"]
fetch = ["api.example.com"]
write = ["out"]
```

`fetch`, `write`, `send` and reads outside the project also need the user's approval (`velme allow`, or
`--allow-effects` for one run); `clock`, `random` and reads inside the project do not. The grant and the approval are
the user's decision: show them the grant and ask.

## Writing a good plan

The plan says **what the goal is for**, in one to three sentences. A rule that decides the result (threshold, tie,
empty input, rounding) goes in an example at the boundary or in a check, since only those are verified. Several steps
become several goals joined by `call:`. A plan with step numbers, variable names or "for each ... if ... then" has
turned into code: it is as long as code and checked by nothing. A plan that leaves a choice open makes the model ask
(`VL0407`) or guess; answer with an example on each side of the rule.

## Habits from other languages that fail

| Habit | In Velme |
|---|---|
| floats, `int`, `String`, `bool` | `Number` is exact decimal (`0.1 + 0.2 == 0.3`), `Text`, `Boolean`. Division rounds: `1 / 3 * 3 != 1` |
| `%`, `&&`, `\|\|`, `!` | `x - floor(x / 2) * 2`, `and`, `or`, `not` |
| `null`, `None` | `nothing`; test with `is empty` / `is not empty` before using a field |
| `0 < x < 10` | `0 < x and x < 10` |
| round up | `ceil(x)`; to two places `ceil(x * 100) / 100` |
| `len(x)` | `x.length` |
| `"a" + b` | `concat("a", b)` |
| `Outer(Inner(x))`, `Score(x + 1)` | one `call:` line each; an argument is a name, a field or a literal |
| calling a goal in a check | name it in `call:` and use the name (`VL0303`) |
| reading a file or the time without saying | declare `effects` |
| `return`, loops, `def` | none exist: say what you want in `plan:` |

## Plain goal first

When the fast way is hard to specify, write a simple goal that is obviously right, lock it, then compare the fast one
with it. A check cannot call a goal, so this is rejected:

```text VL0303
goal Simple(n: Number) -> Number:
    plan: "Double n the slow way."

goal Fast(n: Number) -> Number:
    plan: "Double n."
    check:
        - result == Simple(n)
```

Bind both in `call:` and compare the names instead:

```velme
language: velme/0.4

type Count = Number where value >= 0 and value <= 1000 and value is whole

goal SumSimple(n: Count) -> Number:
    plan: "Add the whole numbers below n one at a time."
    examples:
        - SumSimple(0) == 0
        - SumSimple(4) == 6

goal SumFast(n: Count) -> Number:
    plan: "The sum of the whole numbers below n, by formula."
    examples:
        - SumFast(4) == 6

goal SumCompared(n: Count) -> Number:
    call:
        simple = SumSimple(n)
        fast = SumFast(n)
    plan: "Return fast."
    check:
        - fast == simple
        - result == fast
    examples:
        - SumCompared(100) == 4950
```

The comparison is tested when `SumCompared` is built or tested, on its examples and generated inputs. `SumFast` is
accepted on its own checks and examples first, so if the two disagree, `SumCompared` fails. Fix that by adding the
disagreeing input, with the correct answer, as an example of `SumFast`. Anyone who calls `SumCompared` runs both goals;
call `SumFast` directly once you trust it, and keep the comparison in the file.

## What the checks don't pin down

A pass means the examples and checks held on up to 64 inputs. The generator follows types and domains, not the
thresholds in your plan. After a pass, do these. The first two need a Velme newer than 0.5.0-alpha.1: see
`velme --version` (a source build made after that release shows the same number), and an unknown flag is `VL0902`.

1. **Read the `note:` lines** of `velme test` and `velme build` (`weak_checks` in `--json`). "The condition was false in
   all cases" means an `if` never ran; "the list was empty" means an `every` held for nothing; "no check or example"
   means nothing says which answer is right. Add an example where the condition is true, or the list has items, or a
   first check and example.
2. **`velme test FILE --shortcuts`** tries cheap stand-ins: your examples as a table with one answer for everything
   else, an input returned unchanged, a zero or empty value. If one passes and differs on some input, your checks would
   accept either. For a **table**, add a check that rejects its answer; another example never helps, since the table
   would include it. For the others, add an example at that input or a check the stand-in breaks. Some answers, such as
   formatted text, have no short check that fixes them, and the table keeps passing: say so in your report and stop.
   Never add examples to silence it. One that "gives the same answers" shows no gap on the inputs tried. It tries
   nothing on a wired goal.
3. **`velme test FILE --mutants`** makes small edits to each goal's implementation. A **surviving** edit is one no test
   noticed: add an example or check that would. First ask whether it is **equivalent**, giving the same answer for every
   valid input (`<=` turned into `<` where both branches agree at that point): then nothing can catch it, so never
   contort a check to kill it. It changes numbers only to zero (or zero to one), so it does not test
   nearby thresholds.

A clean result from all three is not proof. It does not show the plan was understood. So always put an example on each
side of every threshold, and prefer checks that fix the answer over ones that only bound it.

Checks that read stronger than they are: `every x in result has ...` accepts an empty `result` (also check its length);
`a or b` and `some x in xs has if ...` can pass without testing what you meant (write `if` as its own item, `and`
inside `some`); comparing through `round` accepts every number that rounds alike.

## Errors you will meet

| Code | What you saw | Why | What to write |
|---|---|---|---|
| `VL0101` | "I didn't expect ... here" | syntax from another language, or goal parts out of order | follow the order and forms above |
| `VL0103` | tab | indentation uses tabs | spaces |
| `VL0201` | unknown type | `String`, `Int`, a missing `type` | `Text`, `Number`, or declare it |
| `VL0202` | unknown name | typo, `null`, a helper that isn't built in, an effect in a check | a name in scope; `nothing` |
| `VL0204` | expected X, got Y | wrong type, a value outside a domain, a record field left out | fix the value. Declaring an existing input as a domain changes what the goal accepts: ask first |
| `VL0207` | "might be empty" | field of a `T?`, or ordering a `maximum`/`minimum` | `x is not empty and x.f > 0`, or `if x is not empty then ...`; for `maximum`, `every x in xs has ...` |
| `VL0303` | invalid call | goal used in a check or expression, or a computed argument | a `call:` line; a helper goal |
| `VL0309` | effect not declared | a called goal has an effect | add it to `effects` |
| `VL0409` | "wasn't built because ..." | a goal it calls wasn't built | fix that goal first; the message names it |
| `VL0405` | provider not configured | no key or model | ask the user (above) |
| `VL0407` | the model asks a question | the plan leaves a choice open | answer it with examples, after asking the user if it's their rule |
| `VL0403` | couldn't build | no attempt passed; the message names the cause | read the cause; make the plan clearer or split the goal. Do not weaken tests |
| `VL0501` | didn't pass its check | the implementation broke a check | the goal is wrong for that input; see the hard rule |
| `VL0502` | example failed | the output differs from the example | the same |
| `VL0503` | "didn't pass" | a goal wired by `result =` failed its own example or check | look at the goals it calls and the wiring |
| `VL0504` | value outside a domain | a result breaks its return type's domain | see the hard rule |
| `VL0505` | "doesn't say what ... gives" | an example's effect has no stub (inside `VL0403` in a build) | add the quoted call under `given:` |
| `VL0506` | example contradicts a check | your own examples and checks disagree | ask which is right |
| `VL0702` | "has no verified build" | stale or missing lock | `velme build` |

`velme check` finds the codes up to `VL0311`, and `VL0506` for goals without `call:`, so fix those before building.

## Which example to copy

Each is in the [examples folder](https://github.com/velme-lang/velme/tree/main/examples), with its lock, so
`velme test --locked` runs it with no key.

| Task | Start from |
|---|---|
| one calculation | [add](https://github.com/velme-lang/velme/blob/main/examples/beginner/add.velme) |
| classify a record | [find_badge](https://github.com/velme-lang/velme/blob/main/examples/beginner/find_badge.velme) |
| steps in a row | [order_total](https://github.com/velme-lang/velme/blob/main/examples/professional/order_total.velme) |
| independent parts, then a summary | [player_summary](https://github.com/velme-lang/velme/blob/main/examples/intermediate/player_summary.velme) |
| tiers and thresholds | [pricing](https://github.com/velme-lang/velme/blob/main/examples/professional/pricing.velme) |
| domains on inputs | [loan_payment](https://github.com/velme-lang/velme/blob/main/examples/professional/loan_payment.velme), [eligibility](https://github.com/velme-lang/velme/blob/main/examples/professional/eligibility.velme) |
| parse CSV text | [csv_report](https://github.com/velme-lang/velme/blob/main/examples/professional/csv_report.velme) |
| a file per item (`for`, `choose`, `write`) | [invoices](https://github.com/velme-lang/velme/blob/main/examples/probe/invoices/invoices.velme) |
| dates and the clock | [renewals](https://github.com/velme-lang/velme/blob/main/examples/probe/renewals/renewals.velme) |
| call an HTTP API | [price_alert](https://github.com/velme-lang/velme/blob/main/examples/probe/price_alert/price_alert.velme) |

More: [the specification](https://github.com/velme-lang/velme/blob/main/docs/spec/SPEC.md), and
[what "accepted" means](https://github.com/velme-lang/velme/blob/main/docs/spec/reference/91-accepted.md).
