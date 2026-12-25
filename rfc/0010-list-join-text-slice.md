# RFC 0010: Joining lists, and index and slice on Text

- **Status:** accepted 2026-12-25 by the owner, every recommended answer (D-384); part 2 waits for the next language version
- **Spec ids touched:** R-BLT-03 (Text index and slice no longer deferred), R-BLT-09 and D-85 (cited), R-BLT-27 and
  R-BLT-28 (cited), R-BLT-31 (cited), new R-BLT rules; the notation rules of `compiler/22` (R-SYNTH-50 to R-SYNTH-59) and
  its error table; `runtime/30` R-RUN-04 and `runtime/31` for part 2; D-384
- **Invalidates locks:** no; part 2 applies only to files with the new language header

## Summary

A goal's body may write `xs + ys` for two lists, and `s[i]`, `s[a:b]`, `s[a:]`, `s[:b]` on a Text, with Python's
meaning. Part 1, joining lists, needs no new builtin: the notation lowers it to IR that exists. Part 2, Text index and
slice, needs new builtins, and so a new catalog version.

## Motivation

Models write both forms without being asked. In the authoring benchmark (`benchmark/p5/DRAFT_REPORT.md`) the two together
are behind an estimated 9 of Haiku's 40 failed first attempts and 6 of Sonnet's 11. The logs kept each failure's cause but not
the reply, so these counts are inferred from an earlier run that kept its replies.

Today no builtin joins two lists, and a body can't take the first character of a Text or drop it. A retry can only
send the model to a longer way round.

## Design

### Part 1: `xs + ys` on lists

- Both sides have the same type `List<T>`; anything else stays the type error it is now. `xs + [x]` is the common case.
- The result has the items of `xs`, then those of `ys`. Each side is evaluated once, left first.
- It lowers to `n = length(xs)` and a map over `range(n + length(ys))` that takes `at(xs, i)` when `i < n` and
  `at(ys, i - n)` otherwise. No IR node, builtin or schema changes. A result over the list limit is `VL0606`, from `range`.
- It costs a few units of fuel an item more than a builtin would. Joining inside a `reduce` copies the list at every
  step, as in Python, and fuel bounds it. The prompt keeps saying to prefer a comprehension.
- A part of a chain `a + b + c` is typed left to right.

### Part 2: index and slice on Text

| Name | Signature | Fuel | Behaviour |
|---|---|---|---|
| `at` | `(Text, i: Number) -> Text` | 1 + ⌈bytes/64⌉ | the character at `i`, as a Text; indices and errors as R-BLT-27 |
| `slice` | `(Text, start: Number)`, `(Text, start: Number, end: Number) -> Text` | 1 + ⌈bytes/64⌉ | bounds, clamping and errors as R-BLT-28 |

- Positions count Unicode scalar values, as `length` does. This is also what Python counts. A character made of several
  scalar values, such as some emoji, can be cut, as in Python.
- There is no step, as for lists.
- Fuel is for the bytes of the input, since finding a position walks the text.
- Both work in checks and in IR (R-BLT-02), and the interpreter and WASM are tested against each other.

### Notation and prompt

`+` and subscripts gain the new operand types. One prompt line each replaces the sentences and hints that forbid them. The
prompt and the notation grammar get new versions; a synthesis cache entry isn't reused, and a lock isn't affected by that.

## Alternatives and drawbacks

- **A `concat` overload for lists.** Cheaper to run, but it is a catalog change with part 2's cost to locks. It can come
  with part 2, and the lowering can then use it.
- **Lowering Text slices to existing builtins.** `split` refuses an empty separator, so there is no way to reach the
  characters of a Text.
- **Only `remove_prefix` and `remove_suffix`.** They cover the common `s[1:]`, but models write slices.
- **Saying in the prompt that neither exists.** Costs nothing, and leaves the longer way round. It is the fallback if
  this is declined.

## Effect on invariants

- **INV-3, INV-5:** both parts are deterministic and metered; part 1 only uses metered builtins.
- **INV-8:** catalog `0.4` was released, so it is frozen (D-232). Under D-85 every addition is a new version, and an
  artifact built against another one is stale. Only goals under the new header select part 2's catalog.

## Questions, answered

The owner took the recommended answer to each.

1. **Build part 1 now, without a new builtin?** Recommended: yes, with the next notation grammar.
2. **How do goals get part 2's catalog?** (a) Goals under a new language header select it, as `velme/0.5` does for `send`
   (R-BLT-09): existing files and locks don't change, and a file opts in by its header. (b) Every goal moves to it: every
   existing lock is stale and must be built again. Recommended: (a), with the next language version, not a version
   of its own.
3. **Does Text `s[i]` out of range stop the run with `VL0602`,** as for lists? Recommended: yes; `s[:1]` never fails and
   suits an empty Text.
