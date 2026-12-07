# RFC 0004: Text and CSV

- **Status:** accepted 2026-12-07 by the owner, after the architect review (codex-team, 12 findings folded in); the
  owner answered §10 on 2026-12-07, every recommended option.
- **Spec ids touched:**
  - **SPEC.md:** §4 (Types/Control rows: text builtins, list index and slice in 0.4), §6 (version row).
  - **Types and builtins:** R-BLT-03 (amended: text search, list index and slice no longer deferred; Q-39 closed),
    R-BLT-16 (cited, `to_number` unchanged), R-BLT-09 (cited), new R-BLT-23–31; R-TYP-08 (cited, plain decimal
    rendering).
  - **IR:** R-IR-06 (cited), stage-4 typing of `add` (§10 Q4) and of `round`'s mode argument; no new node kind, no
    schema change.
  - **Check DSL:** R-CHK-03 (cited: new builtins are check-callable).
  - **Synthesis:** R-SYNTH-49, -50, -52 (the Numbers-only operator row), -53, -57, -58, -59, -70, -76 (method
    whitelist), AC-SYNTH-53 (its Text-`add` and `round(x, 2)` rejection cases), the notation error table (`notation-3`, `-8`, `-9`, `-10`),
    §4.1 token cost, new R-SYNTH-78–81.
  - **Runtime and sandbox:** R-RUN-04 (fuel), D-89 (memory, cited); `runtime/31` §8 (differential).
  - **Delivery:** `delivery/50` scope row; `delivery/51` generated differential; `language/spec/0.4/` mirror.
  - **Decisions:** D-36, D-52, D-83, D-152, D-195, D-210, D-213, D-217 cited; D-85 and R-BLT-09 amended (§9, §10
    Q8); Q-39 closed; new D-224–232.
- **Invalidates locks:** no relative to main: builtins stay `0.4` under an explicit
  pre-release amendment to D-85 (§9), and no existing builtin changes behaviour. Otherwise builtins go to `0.5` and
  every committed lock is re-blessed. Either way the prompt changes, so the recipe id and the notation grammar move.

## Summary

Bodies get the text handling a CSV report needs, spelled the way a model already writes Python: `line.strip()`,
`s.lower()`, `s.replace(a, b)`, `s.startswith(p)`, `"x" in s`, `", ".join(xs)`, `split_csv(line)` for a quote-aware
CSV row, `fields[0]` and `lines[1:]`, `parse_number(s)` that takes `+`, spaces and exponents, `round(x, 2)` with an
optional Decimal rounding mode, and `f"{name}: {amount:.2f}"`. Every new operation is a catalog builtin, so the IR
schema doesn't change; the notation (grammar 4) gains Python's method, subscript and f-string spellings that lower to
them. Nothing here touches source syntax, signatures or JSON I/O.

## Motivation

P5 (`benchmark/p5/REPORT.md`) and the P6 probes show four programs spending goals and dense bodies on text:

1. **CSV rows are folds.** expenses, gradebook and renewals all say "split the line at commas and fold the pieces into
   a Row, starting from column 0": with no list indexing a body can't take field 3, so the record itself carries a
   `column` counter, and expenses adds `open`/`pending` to rejoin a quoted field that `split` cut. expenses'
   `ParseRow` was Haiku's only P5 failure in that program (notation-1, 2 of 2 tries): the densest hand-written body
   in the suite, made denser by the strict `to_number` (a leading `+` needs its own rule).
2. **Two-decimal output is spelled out.** expenses, renewals and gradebook render money or scores with two decimals
   or a rounding rule; today a body builds that from `floor`, `*`, `to_text` and string padding by hand, and the plan
   has to say how.
3. **Text cleanup is missing.** `trim`, case folding and `replace` don't exist, so a plan can't ask for "the category,
   ignoring case and spaces", which every real CSV import needs.
4. **Concatenation chains are where notation bodies break** (P6 diagnosis: "deep concat brackets"). A render goal is
   a dozen nested `concat` calls; an f-string is one line.

Each item removes goals or plan sentences, which is also where Velme's 1.4–1.5× cost over B2 comes from.

## Design

### 1. The builtins

All are pure, deterministic and total except the listed errors, callable from checks and IR (R-BLT-02), and added to
builtins `0.4` (§9). `b(t)` = ⌈UTF-8 bytes of `t`/64⌉, as D-83's Text rule.

| Name | Signature | Fuel | Behaviour / errors |
|---|---|---|---|
| `trim` | `(Text) -> Text` | 1 + b(input) | removes leading and trailing Unicode `White_Space` scalars (the fixed 25 of R-BLT-23) |
| `lower`, `upper` | `(Text) -> Text` | 1 + b(input) | ASCII letters only (R-BLT-24) |
| `replace` | `(text: Text, old: Text, new: Text) -> Text` | 1 + ⌈text bytes × max(1, old bytes)/64⌉ + b(output) | every non-overlapping `old`, left to right (Python's `str.replace`); empty `old` → `VL0602` |
| `starts_with`, `ends_with` | `(Text, Text) -> Boolean` | 1 + b(second argument) | `""` is a prefix and suffix of every Text |
| `contains` | `(Text, Text) -> Boolean` (new overload) | 1 + ⌈text bytes × max(1, needle bytes)/64⌉ | substring search; `""` is in every Text |
| `join` | `(List<Text>, sep: Text) -> Text` | 1 + n + b(output) | `join([], s) == ""` |
| `split_csv` | `(Text) -> List<Text>` | 1 + b(input) + 1 per result item | one CSV record, R-BLT-25 |
| `parse_number` | `(Text) -> Number?` | 1 + b(input) | lenient parse, R-BLT-26 |
| `at` | `(List<T>, i: Number) -> T` | 1 | R-BLT-27 |
| `slice` | `(List<T>, start: Number) -> List<T>`, `(List<T>, start: Number, end: Number) -> List<T>` | 1 + result length | R-BLT-28 |
| `round` | `(x: Number, places: Number) -> Number`, `(x, places, mode: Text) -> Number` (new overloads) | 1 | R-BLT-29 |
| `to_fixed` | `(x: Number, places: Number) -> Text` | 1 + b(output) | R-BLT-30 |

**Metering and memory (R-RUN-04, D-88, D-89).** Every formula above is charged in full, never progressively: the
input terms at entry before any work, the output terms after the output's size is counted and before it is written
(count, then write, so no partial result is ever allocated). So Text `contains` costs its whole product even on an
early match, unlike list `contains`. Order per call: entry fuel, size check (`VL0606`), output fuel, memory charge
(`VL0604`), write. A new Text or List result (`trim`, `lower`, `upper`, `replace`, `join`, `split_csv`, `slice`,
`to_fixed`, and `parse_number`'s Number) is charged by the existing rules; `slice` charges its items at full logical
size like `filter`. `at` borrows and charges nothing, like `find`; so do `starts_with`, `ends_with`, Text `contains`
and `round`. No builtin here pushes a scratch frame (R-RUN-39 unchanged). Each builtin gets fuel, size and memory
failure-counter goldens (AC-SBX-01 style).

**R-BLT-23** `trim` removes the Unicode `White_Space` scalars, a fixed list named in the spec so no table version can
drift between backends: U+0009–U+000D, U+0020, U+0085, U+00A0, U+1680, U+2000–U+200A, U+2028, U+2029, U+202F,
U+205F, U+3000. (Python's `str.strip()` also strips U+001C–U+001F; Velme doesn't.)

**R-BLT-24** `lower` maps `A`–`Z` to `a`–`z` and `upper` the reverse; every other scalar is unchanged, so
`lower("ÉCOLE") == "École"` (§10 Q2). Byte length never changes.

**R-BLT-25** `split_csv(t)` reads `t` as one record of RFC 4180 fields separated by `,`, following Python's
`next(csv.reader([t]))` with the default dialect where that is total, and is itself **total** (never fails except
`VL0606` past `max_list_size`). First **one** terminal line ending (`\r\n`, `\n` or `\r`) is removed; any other CR or
LF is an ordinary character wherever it is (Python raises "new-line character seen in unquoted field" for an
unquoted one; Velme keeps it, D-225). Then a scanner with four states, starting in START with an empty field:

| State | `,` | `"` | any other scalar | end of text |
|---|---|---|---|---|
| START (field begins) | emit, stay | → QUOTED | append, → PLAIN | emit, stop |
| PLAIN | emit, → START | append | append | emit, stop |
| QUOTED | append | → QUOTE_SEEN | append | emit, stop (unterminated) |
| QUOTE_SEEN | emit, → START | append `"`, → QUOTED | append, → PLAIN | emit, stop |

"Emit" ends the current field and starts an empty one. So `split_csv("") == split_csv("\n") == [""]`, `"a,"` gives
`["a", ""]`, `"a,b\n"` gives `["a", "b"]`, `"a\nb"` gives `["a\nb"]`, `"\"ab\"cd"` gives `["abcd"]`, `"\"ab"` gives
`["ab"]`, and `split_csv("a,\"b, c\",\"say \"\"hi\"\"\",") == ["a", "b, c", "say \"hi\"", ""]`. No whitespace is
trimmed. Every table cell is an AC case on both backends.

**R-BLT-26** `parse_number(t)` trims `t` as `trim` does, then accepts
`[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)([eE][+-]?[0-9]{1,4})?` and returns its exact value, or `nothing` when the text
doesn't match or the value isn't a Velme Number exactly. Exactness is decided **after** applying the exponent and
dropping trailing fractional zeros: at most 28 fractional digits and a coefficient at most 2⁹⁶ − 1 (D-113's ABI
bound). So `0e9999` is `0`, `1e-9999` is `nothing`, and a 1 followed by 40 zeros then `e-40` is `1`. Parsing is
linear in the text with bounded state (digit counts and the 4-digit exponent, never arbitrary-precision growth),
within its `1 + b(input)` fuel (INV-5). `_`, `,`, `inf` and `nan` are `nothing`; `-0` gives `0`. `to_number` keeps
R-BLT-16's strict grammar, so a plan can ask for either (customer_totals asks for strict).

**R-BLT-27** `at(xs, i)` is Python's `xs[i]`: `i` integer-valued, `0 ≤ i < n` from the front, `-n ≤ i < 0` from the
back. Anything else is `VL0602` ("list index 4 is out of range for a list of 4 items"; "a list index must be a whole
number"). `at` is a partial operation like `div`: a body that reads `fields[3]` guards it (`if len(fields) < 4:
return …`), and the prompt's CSV line shows the guard. Failing rather than `T?` (§10 Q3) trades that guard for no
`unwrap_or` on every read, since the notation doesn't narrow after `x is None` (`types-12`). Generated inputs and
examples may catch an unguarded read, but nothing guarantees it; the readable diagnostic and the AC cases (empty and
short lists, index `-n - 1`, `n`, `1.5`) are the contract.

**R-BLT-28** `slice(xs, start)` and `slice(xs, start, end)` are Python's `xs[start:]` and `xs[start:end]`: integer-
valued bounds (else `VL0602`), negative bounds counted from the back, then clamped to `[0, n]`; `start ≥ end` gives
`[]`. It never fails otherwise. No step.

**R-BLT-29** `round(x, places)` and `round(x, places, mode)` round to `places` fractional digits, `places` an integer
in `[0, 28]` (else `VL0602`). `mode` is one of Python's `decimal` rounding names in lowercase without the prefix:
`"half_up"` (ties away from zero, the default and the 1-argument `round`'s rule), `"half_even"`, `"half_down"`,
`"up"` (away from zero), `"down"` (toward zero), `"ceiling"`, `"floor"`. In IR `mode` must be a Text `literal` from
that set (stage 4, `VL0402`); in a check, a Text literal from that set (the check type error a mismatched builtin
argument gets today). A result past the Number range is `VL0602`; rounding is exact integer arithmetic on the
coefficient with no ambient decimal context and no intermediate overflow, so `round(MAX, 28) == MAX` for the largest
Number. The 2-argument form is **not** Python's
`round(x, 2)` (half-even on binary floats): the prompt says so (§5).

**R-BLT-30** `to_fixed(x, places)` rounds as `round(x, places)` (half_up) and renders the plain decimal (R-TYP-08)
with exactly `places` fractional digits, no `.` when `places` is 0, no exponent and no grouping; a result that rounds
to zero has no minus sign (`to_fixed(-0.001, 2) == "0.00"`, where Python prints `-0.00`). `places` as R-BLT-29.
`to_fixed(MAX, 28)` renders all 58 characters without overflow (AC case).

**R-BLT-31** IR `add` accepts two Text operands and means `concat` (§10 Q4). Mixed Text and Number stays rejected
(`types-15`, hint: `to_text` or an f-string). Fuel and memory are `concat`'s.

R-BLT-03 is amended: text search (`contains`, `starts_with`, `ends_with`, `replace`), list index and list slice are
in 0.4; Text index and slice, Text ordering, regular expressions and locale-aware formatting stay out (§8). Q-39
closes.

### 2. IR

No new node kind and no schema change: every operation is a catalog `call`, except that `+` on Text lowers to the
existing `binary` `add` node (R-BLT-31). Validator changes, all stage 4:

- the new catalog entries and overloads with their types (`at` returns the element type with its domain identity,
  like `find`; `slice` keeps it like `filter`);
- `round`'s third argument must be a Text `literal` in R-BLT-29's set (`VL0402`, help lists the seven names);
- `add` on two Texts (R-BLT-31);
- every subscript lowers to `at`/`slice` (§5), so the validator owns its receiver errors: a `Map` first argument is
  rejected with the help "use `m.get(k)`" (moving P6m3's lowering-side hint here), a `Text` one with "Text can't be
  indexed: use `split`, `startswith` or `replace`";
- a new overload `to_text(Text) -> Text` (identity, fuel `1 + b(output)`, no new allocation) so an f-string piece
  always lowers to `to_text(e)` and the validator picks the overload; a Boolean or optional `e` has no overload and is
  rejected (`types-15`, help: "`to_text` takes a Number or Text; pick the text with `if`" / "`unwrap_or` it first").

### 3. Interpreter

Direct implementations; `split_csv` is a four-state scanner (start of field, unquoted, quoted, quote seen in quoted)
written from R-BLT-25, not a call to a CSV crate, so the WASM backend can mirror it state for state. `parse_number`
parses into the exact decimal without passing through binary floating point. Errors attribute the call node as every
builtin error does.

### 4. WASM backend (INV-3, P-4, D-184)

Each builtin gets a hand-written function in the runtime module with the interpreter's fuel charged at the same
points, the same errors and the same memory. Text search in `replace`, `contains` and `split` shares one linear-time
search within the fuel product (R-SBX-05). Differential cases for every builtin, R-BLT-25's quoting cases, every
rounding mode at ties of both signs, `parse_number` exactness boundaries, and negative/out-of-range `at` and `slice`
bounds; the generated differential (`many_generated`) and the typed valid-IR generator gain the new calls.

### 5. Notation (grammar 4)

| Notation | IR |
|---|---|
| `s.strip()`, `s.lower()`, `s.upper()` | `trim`, `lower`, `upper` |
| `s.replace(a, b)`, `s.startswith(p)`, `s.endswith(p)` | `replace`, `starts_with`, `ends_with` |
| `s.split(sep)` | `split` (unchanged builtin) |
| `sep.join(xs)` | `join(xs, sep)` |
| `a in s`, `a not in s` with Text `s` | `contains` (Text overload, chosen by the validator's types like the map overload) |
| `xs[i]` | `at(xs, i)` |
| `xs[a:]`, `xs[a:b]`, `xs[:b]` | `slice(xs, a)`, `slice(xs, a, b)`, `slice(xs, 0, b)` |
| `split_csv(s)`, `parse_number(s)`, `to_fixed(x, n)` | the builtins |
| `round(x, n)`, `round(x, n, "half_even")` | `round` overloads |
| `f"text {e} text {x:.2f}"` | a left-nested `concat` of the pieces: Text `e` as is, Number `e` through `to_text`, `{x:.Nf}` through `to_fixed(x, N)` |
| `a + b` on Texts | `add`, typed by the validator (R-BLT-31) |

**Grammar (R-SYNTH-50, -57).** `primary` allows a call after `.WORD` for `strip`, `lower`, `upper`, `replace`,
`startswith`, `endswith`, `split` and `join` besides the map methods; the method name decides the builtin, so the
receiver's type is the validator's business, as for `.get`. Every subscript `[e]` and slice `[a:b]`, `[a:]`, `[:b]`
and `[:]` (= `slice(xs, 0)`) after any primary lowers to `at`/`slice`, whatever the receiver (a name, alias, call or
`if` expression); the validator judges Map and Text receivers (§2). No step: `[a:b:c]` is `notation-8`.

**F-strings (R-SYNTH-78).** The `f` prefix is no longer `notation-3`. Lexing, in order: braces are recognized in the
**raw** source text first (`{{` and `}}` are literal braces; an escape is never a brace, so `f"\u007b"` is a literal
`{`); then each literal piece's escapes are decoded as an ordinary Text's. A `{…}` holds one notation expression
containing no `{`, `}`, newline or quote of the enclosing kind (the other quote kind is fine), optionally followed by
`:.Nf` with `N` one or two digits. An unmatched `{` or `}`, an empty `{}`, or a nested f-string is `notation-3`; any
other format spec (`:>8`, `:,`, `!r`, `=`) is `notation-8`. `rb`/`b` prefixes and triple quotes stay `notation-3`.
Canonical lowering, so fuel and allocation are fixed: empty literal pieces are dropped; each `{e}` is `to_text(e)`
and each `{e:.Nf}` is `to_fixed(e, N)`; zero pieces lower to the literal `""`, one piece to itself, more to a
**left-nested** `concat` in source order. The expression inside counts toward R-SYNTH-57's depth and node caps, and
so does every inserted node.

**Typing (R-SYNTH-53, -58).** R-SYNTH-58 propagates catalog argument types only when they hold no type variable, so
new explicit rows: `at(xs, i)` with expected `T` expects `xs` as `List<T>`; `slice(xs, …)` with expected `List<T>`
expects `xs` as `List<T>`; both keep the element's domain identity (R-TYP-30) like `find` and `filter`. `join`'s list
is `List<Text>`, so `", ".join([])` types its `[]`; `i` and bounds are `Number`. All of it stays in the validator's
inference (D-157, INV-1): the lowering adds no type checker.

**Hints.** `float(s)`, `int(s)` on Text, `Decimal(s)` → "`parse_number(s)` gives a Number or None:
`unwrap_or(parse_number(s), 0)`" (a `notation-10` row change; `int(x)` on a Number keeps `floor(x)`). `csv.reader`,
`csv.DictReader` → "`split_csv(line)` reads one CSV line". `s.lstrip()`/`s.rstrip()` → "`s.strip()` trims both ends".
`s.split()` with no argument → "`s.split(\" \")`, or `s.strip()` first". `s.capitalize()`, `s.title()`,
`s.casefold()`, `s.find(…)`, `s.index(…)`, `s.zfill(…)`, `s.rjust(…)`, `format(x, …)` → by form, the nearest
supported spelling or "not in Velme". `s[i]`/`s[a:b]` on a Text (validator, `at`/`slice` on Text) → "Text can't be
indexed: use `split`, `startswith` or `replace`". `Decimal(…).quantize(…)` → "`round(x, places, \"half_even\")`".
A `def` named like a new catalog builtin that reads as a bare call (`trim`, `lower`, `upper`, `replace`,
`starts_with`, `ends_with`, `join`, `split_csv`, `parse_number`, `at`, `slice`, `to_fixed`) is `notation-6`
(R-SYNTH-70), as for `split` today; method-only spellings (`strip`, `startswith`, `endswith`) are not reserved,
since `.strip()` can't collide with a bare call. This is a grammar-4 break for a `def` with one of those twelve
names, which no committed recording has.

**Rule and prompt edits this replaces.** R-SYNTH-52's operator row ("Number only, so `+` on Text fails") gains the
Text `+` exception; R-SYNTH-76's method whitelist gains the text methods; the `types-15` hints of R-SYNTH-49/-59 and
`notation-3`'s "Text is joined with `concat`" hint now point to f-strings and `+`; AC-SYNTH-53's Text-`add` and
`round(x, 2)` rejection cases become acceptance cases; the prompt lines that forbid methods, subscripts and f-strings
are replaced, not appended to.

**Prompt and token cost (R-SYNTH-81).** The notation reference gains three lines: the text methods and
`sep.join(xs)`; `xs[i]`, `xs[a:b]` and `split_csv`/`parse_number`; f-strings with `{x:.2f}` and the rounding line
"`round(x, 2)` rounds ties away from zero; pass `\"half_even\"` and the other `decimal` names for other modes". The
builtin list gains `split_csv`, `parse_number`, `to_fixed`; R-BLT-10 is amended so the notation's builtin list omits
the names the reference lines spell as methods, subscripts or operators (`trim`, `lower`, `upper`, `replace`,
`starts_with`, `ends_with`, `join`, `at`, `slice`, the Text `contains` and `to_text` overloads), as it already omits
the map readers; without that omission the nine rows add ~287 bytes more (architect count). Estimate **~120–170
input tokens on every `notation` request**; `ir-json` requests list every new signature, **~150–220 tokens**. Both are
measured on complete serialized requests in P6t2 (as P6m3 did), and the AC-SYNTH-55 bound is raised by the measured
amount; a cached prefix lowers cost only where the provider caches.

### 6. Fuel, memory and errors summary

No new diagnostic code: argument errors and out-of-range are `VL0602`, sizes `VL0606`, memory `VL0604`, invalid
mode or a map subscript `VL0402`. Fuel formulas are in §1 and enter R-RUN-04's table; R-RUN-39 scratch is untouched
(no builtin here pushes a frame; `split_csv`, `join` and `replace` build their result in place like `split`).

### 7. Checks

All the new builtins are check-callable (`starts_with(result.text, "Rank")`, `to_fixed(x, 2) == "7.50"`). The check
DSL has no subscript or method syntax, so checks call `at(xs, 0)` and `lower(s)` by name.

### 8. Deferred

- Text index and slice (`s[0]`, `s[:7]`): needs scalar offsets, O(n) per access; revisit with Date, which wants
  `"2026-03"` prefixes, though `starts_with` and `split` cover most of it.
- Padding and alignment (`zfill`, `rjust`, `{x:>8}`), thousands grouping, locale formats, Unicode case mapping and
  normalization, regular expressions, a CSV writer, whole-file CSV with quoted line breaks across lines, delimiters
  other than `,`.
- `parse_number` with grouping (`1,234.50`): locale-dependent; a plan can `replace(s, ",", "")` first.

### 9. Versions, validation and measurement

- **Version (§10 Q8, D-232).** D-85 and R-BLT-09 have no pre-release exception today: adding a builtin is a MINOR
  bump, which changes the compatibility unit in `contract_key` (R-ART-23) and stales every lock (AC-BLT-10). The
  RFC recommends amending both: *a version that no release has tagged yet may still gain additions (builtins,
  overloads, accepted IR forms) without a bump; its compatibility unit freezes at its release tag*. That matches how
  P4 grew IR 0.3 before its tag, and is safe because additions change no accepted artifact's behaviour and no
  released lock can name the untagged version. Then builtins and IR stay `0.4`, and the P6m5 hand-written locks stay
  valid. The alternative is builtins `0.5` (IR `0.4` unchanged: no schema or node change) with every committed lock,
  fixture and snapshot re-blessed per the version-bump procedure. Either way notation grammar `4` and a new recipe
  id enter `synthesis_key`.
- **Measurement (gate):**
  1. Deterministic: 0.4 copies of expenses, gradebook and renewals rewritten to use `split_csv`, `at`,
     `parse_number`, `to_fixed` and f-strings, with fewer goals where the fold and rendering goals collapse; their
     hand-written probes as committed locks, same outputs as the 0.3 probes on the committed cases.
  2. Live (Haiku + Sonnet, 3 trials, cap $3, P5's harness): those three programs plus customer_totals; built rate,
     held-out pass rate, goals and cost vs P5 and vs B2, and the share of bodies using the new forms.
  3. The P6 prompt-quality live set: no regression, ≤10% cost (the prompt grows ~110–150 tokens).

## Alternatives and drawbacks

- **`decode_csv(line, Row)` into a record by field position**, like `decode_json`. Removes the fold in one node, but
  the plans' per-field rules (0 when a number is bad, drop a `+`, trim) still need a body, and the model's Python
  instinct is `fields[3]`. Indexing serves both and closes Q-39.
- **`at` returning `T?`.** Total, but every read needs `unwrap_or` because the notation doesn't narrow (`types-12`),
  which is exactly the bracket depth that breaks Haiku bodies. Rejected for P-3's "friendly" side; the generated
  inputs still catch an unguarded read (§10 Q3).
- **Make `to_number` lenient.** One function instead of two, but customer_totals' plan relies on the strict grammar,
  and its examples would need rewriting.
- **Unicode case mapping.** Python's behaviour, but a table both backends must carry and pin by Unicode version, and
  `upper("ß")` changes length. ASCII is the CSV-category case; Unicode can come later as `lower_unicode` or a version
  bump (§10 Q2).
- **Format mini-language** (`format(x, ",.2f")`, padding). Larger grammar and more tokens; `.Nf` covers every P1/P5
  render line.
- **Drawbacks:** ~110–150 more prompt tokens per notation request; out-of-range `xs[i]` makes a new class of runtime
  `VL0602` reachable on input the examples miss; `round(x, 2)` differs from Python's on float ties, which a model
  may mispredict in its own examples (the plan's examples decide).

## Effect on invariants

- **INV-1:** unchanged; every form lowers to catalog calls the validator judges.
- **INV-2:** checks gain pure deterministic functions only.
- **INV-3:** fixed whitespace list, ASCII case, a state-by-state CSV scanner, exact decimal parsing and named rounding
  modes leave nothing to a library or table version; differential tests cover each.
- **INV-5:** every builtin has a size-proportional fuel formula within which both backends do linear work; results
  are bounded by `max_list_size` and memory.
- **INV-4, INV-6–10:** untouched (no effect, call, provider, artifact-format, crate or diagnostic-code change).

## Decisions to record

- **D-224** Text builtins `trim`, `lower`, `upper`, `replace`, `starts_with`, `ends_with`, Text `contains`, `join`;
  `trim` uses a fixed `White_Space` list; case mapping is ASCII-only.
- **D-225** `split_csv` follows Python's default non-strict CSV reader for one record, with `split_csv("") == [""]`.
- **D-226** `parse_number` is the lenient parse beside the strict `to_number`.
- **D-227** `xs[i]` is `at`, Python's indexing, failing `VL0602` out of range; `xs[a:b]` is `slice`, Python's clamping.
  Closes Q-39 for lists; Text indexing deferred.
- **D-228** `round(x, places[, mode])` with Python `decimal` mode names, default `half_up`; `mode` is a literal.
- **D-229** `to_fixed` renders half_up with exactly `places` digits and no negative zero; f-strings support `{e}` and
  `{e:.Nf}` only.
- **D-230** `+` on two Texts is `concat` .
- **D-231** F-strings lower canonically (§5): raw-brace lexing, `to_text`/`to_fixed` per piece, left-nested
  `concat`; every subscript lowers to `at`/`slice` and the validator judges the receiver.
- **D-232** D-85/R-BLT-09 pre-release amendment: an untagged version may gain additions
  without a bump; Text/CSV lands in builtins/IR `0.4`; notation grammar `4`.

## 10. Questions for the owner (answer once)

**Answered 2026-12-07:** 1 full scope (list `at`/`slice`, f-strings); 2 ASCII-only case mapping; 3 `xs[i]` fails
`VL0602`; 4 `+` on Text is `concat` (D-230); 5 `round(x, 2)` is `half_up`; 6 `to_fixed` renders `"0.00"`; 7 0.4
copies of expenses, gradebook and renewals with fewer goals; 8 amend D-85/R-BLT-09, builtins stay `0.4` (D-232).

1. **Scope:** the builtins of §1 plus list `at`/`slice` and f-strings (recommended), or the P6 plan's list
   only (`split_csv`, `parse_number`, `trim`, `lower`/`upper`, `replace`, `starts_with`, `to_fixed`, `round`), leaving
   CSV fields to the fold?
2. **Case mapping:** ASCII-only `lower`/`upper` (recommended); Unicode **simple** case mapping pinned to one Unicode
   version (one scalar to one scalar, length in scalars unchanged, tables in both backends); or Unicode **full**
   default mapping pinned (`ß` → `SS`, size can grow, so new memory and parity cases)?
3. **`xs[i]` out of range:** fail with `VL0602` like Python (recommended), or return `T?`?
4. **`+` on Text** as `concat` (recommended: the commonest Python spelling and the P6 diagnosis' bracket problem), or
   keep `types-15` with f-strings as the answer?
5. **`round(x, 2)` default mode:** `half_up`, matching the 1-argument `round` (recommended), or `half_even` like
   Python's `round` and `decimal`'s default context?
6. **Negative zero in `to_fixed`:** `"0.00"` (recommended, Velme has no −0), or Python's `"-0.00"`?
7. **Measurement programs:** rewrite expenses, gradebook and renewals as 0.4 copies with fewer goals (recommended),
   or keep their goal split and change only the plans' wording?
8. **Version:** amend D-85/R-BLT-09 so an untagged version may gain additions, keeping builtins `0.4` and every lock
   valid (recommended, §9), or bump builtins to `0.5` and re-bless every committed lock, fixture and snapshot?

## 11. Slices

New AC rows from the current maxima: AC-BLT-37+, IR-34+, SYNTH-105+, RUN-53+, SBX-31+, QA-12+.

| Slice | Scope | Tier |
|---|---|---|
| P6t0 | Spec edits only: this RFC's rules and AC rows in `SPEC.md` §4/§6, `language/13`, `language/14`, `compiler/21`, `compiler/22`, `runtime/30`, `runtime/31`, `delivery/50–51`, D-224–232, the D-85/R-BLT-09 amendment, Q-39 closed, and the `language/spec/0.4/` mirror. | Opus · high (orchestrator) |
| P6t1 | Catalog entries and overloads, validator stage 4 (types, `round` mode literal, map subscript, `add` on Text), check sema for the new builtins, interpreter implementations with fuel, memory and errors, golden IR per AC, typed valid-IR generator (8). | Opus · high |
| P6t2 | Notation grammar 4: text methods, `sep.join`, subscripts and slices, f-strings, `+` on Text, hints and `notation-10` rows, R-SYNTH-58 rows, rejection goldens re-blessed, prompt lines, recipe id, token AC (notation and `ir-json`), fuzz (8). | Sonnet · high, then Opus review |
| P6t3 | WASM: every new builtin with fuel/memory/error parity, shared linear text search, differential and generated cases (6). | Opus · high |
| P6t4 | Measurement (§9): 0.4 copies of expenses, gradebook and renewals with hand-written probes as committed locks, the live runs and report (4). | Sonnet · medium (orchestrator runs the live builds) |

Model line: language semantics (builtins, notation) → architect review at the gate.
