# 14 — Built-in Functions

**Status:** v0.3 · **Area:** BLT
**Read when:** adding or changing a built-in or an effect operation, implementing one in a backend, writing the builtins section of the synthesis prompt, or bumping `builtins_version`.
**Depends on:** [SPEC](../SPEC.md), [11-types](11-types.md), [13-check-dsl](13-check-dsl.md), [92-decisions-questions](../reference/92-decisions-questions.md) (D-22, D-36, D-173, D-177, D-183)

## 1. Purpose & boundaries

Built-ins are the only operations available to synthesized IR beyond operators, records and lists, and the only
functions a check may call. They are pure, deterministic and total except for the listed errors (INV-3, INV-4). The
effect operations of §6 share the catalog but are not built-ins: they reach outside the program, and only IR of a
goal that declares their capability may perform them. The IR
node shapes that invoke them are in [21-ir](../compiler/21-ir.md); host-function exposure in the WASM sandbox is in
[31-wasm-sandbox](../runtime/31-wasm-sandbox.md).

**R-BLT-01** The catalog below, §6's effect operations included, is the single source of truth, defined once as data in `velme-builtins` and consumed by
sema, the IR validator, the synthesis prompt, the interpreter and the WASM backend (CC-CONST). Checks/IR flags belong to each overload ([RFC 0003](../../../rfc/0003-maps-and-group.md)). A name not in the catalog
is `VL0202` in a check and `VL0402 IRInvalid` in IR.

**R-BLT-02** "checks" = callable from `check` items (and lowered checks); "IR" = callable from synthesized IR. Nothing is
callable from a `call` block (R-GOAL-08). Effect operations (§6) are callable only from the IR of a goal that declares
their capability, as `effect` nodes (`compiler/21` R-IR-28), and never from checks (R-CHK-03).

## 2. Value built-ins

Fuel costs are size-proportional, not flat (D-52): `n` is the length of a `List` argument, `bytes` the UTF-8 byte
length of a `Text` argument (or the larger of input/output where noted). `⌈x⌉` is the ceiling function, and
`b(t)` = ⌈UTF-8 bytes of `t`/64⌉, D-83's Text rule.

| Name | Signature | checks | IR | Fuel | Behaviour / errors |
|---|---|---|---|---|---|
| `length` | `(List<T>) -> Number`, `(Text) -> Number` | ✓ | ✓ | 1 for a List; 1 + ⌈bytes/64⌉ for a Text (D-83) | surface `x.length`; Text counts Unicode scalar values |
| `is_empty` | `(T?) / (List<T>) / (Text) -> Boolean` | ✓ | ✓ | 1 | surface `is empty` |
| `maximum` | `(List<Number>) -> Number?` | ✓ | ✓ | 1 + n | `nothing` for `[]` |
| `minimum` | `(List<Number>) -> Number?` | ✓ | ✓ | 1 + n | `nothing` for `[]` |
| `sum` | `(List<Number>) -> Number` | ✓ | ✓ | 1 + n | `0` for `[]`; strict left-to-right addition; overflow `VL0602` |
| `contains` | `(List<T>, T) -> Boolean` | ✓ | ✓ | 1 + for each item scanned up to and including the match (all n if none), what `item == x` costs: 1, plus, when either is a List, Record or Entry, 1 per pair of values visited, and the text blocks it compares (`runtime/30` R-RUN-04, D-83) | structural equality (R-TYP-20) |
| `contains` | `(text: Text, needle: Text) -> Boolean` | ✓ | ✓ | 1 + ⌈text bytes × max(1, needle bytes)/64⌉, charged in full even on an early match (§2.2) | substring search; `""` is in every Text (D-224) |
| `abs` | `(Number) -> Number` | ✓ | ✓ | 1 | |
| `floor`, `ceil` | `(Number) -> Number` | ✓ | ✓ | 1 | |
| `round` | `(Number) -> Number` | ✓ | ✓ | 1 | ties away from zero (`2.5 → 3`, `-2.5 → -3`) |
| `round` | `(x: Number, places: Number) -> Number`, `(x: Number, places: Number, mode: Text) -> Number` | ✓ | ✓ | 1 | R-BLT-29 |
| `clamp` | `(x: Number, low: Number, high: Number) -> Number` | ✓ | ✓ | 1 | `low > high` → `VL0602` |
| `pow` | `(x: Number, n: Number) -> Number` | ✓ | ✓ | 1 + bit length of \|n\| (D-168) | `n` integer-valued, \|n\| ≤ 1000; rounded once half-to-even (R-BLT-03); 0^-k and overflow `VL0602`; `pow(0, 0) == 1` |
| `concat` | `(Text, Text) -> Text` | ✓ | ✓ | 1 + ⌈(bytes of both inputs together)/64⌉, i.e. of the output | |
| `to_text` | `(Number) -> Text` | ✓ | ✓ | 1 + ⌈output bytes/64⌉ | plain decimal rendering (R-TYP-08) |
| `to_text` | `(Text) -> Text` | ✓ | ✓ | 1 + b(output) | identity, no new allocation; so an f-string piece always lowers to `to_text(e)` (D-231) |
| `range` | `(n: Number) -> List<Number>` | ✓ | ✓ | 1 + n | `[0, 1, …, n-1]`; `n` integer-valued and `≥ 0` else `VL0602`; `n` above the list limit → `VL0606` |
| `random` | `(seed: Number, index: Number) -> Number` | ✓ | ✓ | 1 | §3 |
| `decode_json` | `(text: Text, T) -> T?` | ✓ | ✓ | 1 + ⌈bytes/64⌉ + 1 per JSON value | R-BLT-13; IR node `decode` |
| `encode_json` | `(T) -> Text` | ✓ | ✓ | 1 + ⌈output bytes/64⌉ + 1 per value | R-BLT-14 |
| `split` | `(text: Text, sep: Text) -> List<Text>` | ✓ | ✓ | 1 + ⌈text bytes × max(1, sep bytes)/64⌉ + 1 per result item; the product covers a naive search, and both backends search in linear time within it (R-SBX-05) and equals the plain Text rule for a one-byte separator (D-52, D-83) | R-BLT-16 |
| `to_number` | `(Text) -> Number?` | ✓ | ✓ | 1 + ⌈bytes/64⌉ (D-83) | R-BLT-16 |
| `trim` | `(Text) -> Text` | ✓ | ✓ | 1 + b(input) | R-BLT-23 |
| `lower`, `upper` | `(Text) -> Text` | ✓ | ✓ | 1 + b(input) | ASCII letters only (R-BLT-24) |
| `replace` | `(text: Text, old: Text, new: Text) -> Text` | ✓ | ✓ | 1 + ⌈text bytes × max(1, old bytes)/64⌉ + b(output) | every non-overlapping `old`, left to right (Python's `str.replace`); empty `old` → `VL0602` |
| `starts_with`, `ends_with` | `(Text, Text) -> Boolean` | ✓ | ✓ | 1 + b(second argument) | `""` is a prefix and suffix of every Text |
| `join` | `(List<Text>, sep: Text) -> Text` | ✓ | ✓ | 1 + n + b(output) | items with `sep` between them; `join([], s) == ""` |
| `split_csv` | `(Text) -> List<Text>` | ✓ | ✓ | 1 + b(input) + 1 per result item | one CSV record, R-BLT-25 |
| `parse_number` | `(Text) -> Number?` | ✓ | ✓ | 1 + b(input) | lenient parse, R-BLT-26 |
| `at` | `(List<T>, i: Number) -> T` | ✓ | ✓ | 1 | R-BLT-27 |
| `slice` | `(List<T>, start: Number) -> List<T>`, `(List<T>, start: Number, end: Number) -> List<T>` | ✓ | ✓ | 1 + result length | R-BLT-28 |
| `to_fixed` | `(x: Number, places: Number) -> Text` | ✓ | ✓ | 1 + b(output) | R-BLT-30 |
| `header` | `(r: HttpResponse, name: Text) -> Text?` | ✓ | ✓ | 1 + ⌈name bytes/64⌉ (lowercasing) + for each header scanned up to and including the match (all if none), what Text `==` costs (D-83) | R-BLT-17 |

**R-BLT-03** Remainder/modulo, transcendental functions (`sqrt`, `sin`, `log`), Text ordering, Text index and
slice, regular expressions and locale-aware formatting are not in 0.4 (D-36). Text search (`contains`, `starts_with`,
`ends_with`, `replace`), list index and list slice are, from 0.4 (§2.2, D-224, D-227; Q-39 closed). `pow(x, n)` computes x^n exactly and rounds half-to-even once (R-TYP-04, D-168); negative n is 1 / x^|n| rounded once, not the rounded x^|n| inverted. Adding another function is a `builtins_version` bump (§5), or an addition to a version no release has tagged yet (D-232), and, for any whose decimal
result must be rounded, a language decision on the rounding rule.

### 2.1 JSON and text (D-183)

**R-BLT-13** `decode_json(text, T) -> T?` is the IR node `{"kind":"decode","text":E,"as":T}` (`compiler/21`). It
follows the JSON mapping of D-23 (`language/11` §10), except that **unknown object members are ignored**, because API
responses carry extra fields. A type mismatch, a missing required field, a duplicate of a declared field, malformed
JSON or an inexact number gives `nothing`; duplicates among ignored members are not checked. `T` is a body annotation
type (no Domain, R-IR-25), is not optional at the top level, and must be reachable under D-84, so decoding into a record
not in the signature belongs in a pure child goal. Domain-typed fields come back as base values; output membership
(`runtime/30` R-RUN-26) checks them, as for any record a body builds. Skipped members are walked iteratively
(R-RUN-25). While keywords can't be field names (Q-24), a JSON member named like one, such as `type`, can
only be ignored.

**R-BLT-14** `encode_json(v) -> Text` produces canonical JSON (`compiler/21` R-IR-21).

**R-BLT-15** `decode_json` and `encode_json` are callable from checks and from IR. In a check, `decode_json`'s second
argument is a type **name**, read as a type in that position only: a record name, or `Number`, `Text` or `Boolean`.
`List<T>` and `T?` can't be written there in 0.3 (wrap them in a record), and a Domain name is `VL0204`. IR's `as`
takes any body annotation type (R-BLT-13), and the notation reads it with `compiler/22` R-SYNTH-69's annotation
grammar, `list[T]` included (R-SYNTH-52).

**R-BLT-16** `split(text, sep) -> List<Text>` and `to_number(text) -> Number?` join them, so CSV-like text is usable
without a parser. `split` cuts `text` at every occurrence of `sep`, left to right without overlap, and keeps empty
fields: `split("a,,b", ",") == ["a", "", "b"]`, a trailing separator gives a trailing `""`, and `split("", ",") ==
[""]`. An empty `sep` is `VL0602` ("split text by an empty separator"), and a result past `max_list_size` is `VL0606`.
Counting stops at `max_list_size` + 1; the diagnostic reports "more than N items", with N = `max_list_size`, rather
than an exact count, so no unpaid scan of the rest precedes the error (D-233).
`to_number` accepts exactly `-?[0-9]+(\.[0-9]+)?`: leading zeros are allowed, and a `+`, an exponent, surrounding or
inner whitespace, `,` and `_` are not, so `to_number(" 12")` is `nothing` (strip the text first). A value Velme can't
hold exactly (more than 28 fractional digits, or a coefficient past 2⁹⁶) is `nothing`, as `decode_json`'s inexact
rule (R-BLT-13); `-0` and `-0.0` give `0` (`language/11` §3).

**R-BLT-17** `header(r, name) -> Text?` is pure: the value of the first header of `r` whose name equals `name`
lowercased, or `nothing`. Header names in an `HttpResponse` are already lowercased, in received order (§6).

**R-BLT-18** Map readers are IR-only overloads (D-213). Let `m` be entry count, `L(m) = ⌈log2(m + 1)⌉`, and `w(k) = 1 + ⌈UTF-8 bytes/64⌉` for Text, 1 for Number (D-214).

| Name | Signature | checks | IR | Fuel | Behaviour |
|---|---|---|---|---|---|
| `get` | `(Map<K,V>, K) -> V?` | — | ✓ | 1 + L(m) × w(k) | value or `nothing`; stored `nothing` is indistinguishable from absent |
| `get` | `(Map<K,V>, K, V) -> V` | — | ✓ | 1 + L(m) × w(k) | value if present, even `nothing`, else eagerly evaluated default (R-RUN-02) |
| `keys` | `(Map<K,V>) -> List<K>` | — | ✓ | 1 + m | insertion order |
| `values` | `(Map<K,V>) -> List<V>` | — | ✓ | 1 + m | insertion order |
| `entries` | `(Map<K,V>) -> List<Entry<K,V>>` | — | ✓ | 1 + m | insertion order |
| `length` | `(Map<K,V>) -> Number` | — | ✓ | 1 | entry count |
| `contains` | `(Map<K,V>, K) -> Boolean` | — | ✓ | 1 + L(m) × w(k) | key present |

**R-BLT-19** `group_by(List<A>, A -> K) -> Map<K,List<A>>` visits in list order, retaining each key's items and first-appearance order. Its fuel excluding lambda bodies is `1 + n + (L(n) + 1) × Σ w(kᵢ)` (D-214, D-219).

**R-BLT-20** `to_map` and `map_lit` build whole immutable maps; repeated keys keep the first position and last value. There is no insert, update, delete or merge; rebuilding from entries is allowed (D-216, D-219). For each builder, charge 1 fuel at entry; for `group_by` and `to_map` charge 1 per element as visited (`map_lit` has no per-element term); charge `(L(n) + 1) × Σ w(kᵢ)` after result memory (R-RUN-04, D-214).

**R-BLT-21** Keys are base `Text` or `Number`, equal by R-TYP-08–09: `2.50` equals `2.5`, and Text equality uses scalar values without normalization (D-219).

**R-BLT-22** `encode_json` rejects an argument containing `Map` or `Entry` at stage 4 (`VL0402`); `decode` excludes them recursively from `as` (`VL0401`, R-IR-33).

### 2.2 Text, CSV, list index and rounding (D-224–231)

All of §2's rows from `trim` to `to_fixed`, the Text overloads of `contains` and `to_text`, and the `round` overloads
are pure, deterministic and total except the listed errors, and callable from checks and from IR (R-BLT-02). Checks
call them by name (`at(xs, 0)`, `lower(s)`): the check DSL has no subscript or method syntax. The notation spells most
of them as Python methods, subscripts, f-strings and `+` (`compiler/22` R-SYNTH-78–80).

**Metering and memory (`runtime/30` R-RUN-04, D-88, D-89).** Every fuel formula in §2 for these builtins is charged in
full, never progressively: the input terms at entry before any work, the output terms after the output's size is
counted and before it is written (count, then write, so no partial result is ever allocated). So Text `contains`
costs its whole product even on an early match, unlike list `contains`. Order per call: entry fuel, size check
(`VL0606`, `max_list_size` for a List result; a Text result is bounded by memory alone, like `concat`), output fuel, memory charge (`VL0604`), write. A new Text or List result (`trim`, `lower`, `upper`,
`replace`, `join`, `split_csv`, `slice`, `to_fixed`, and `parse_number`'s Number) is charged by the existing rules;
`slice` charges its items at full logical size like `filter`. `at` borrows and charges no memory, like `find`; so do
`starts_with`, `ends_with`, Text `contains`, `round` and `to_text(Text)`. None pushes a scratch frame (R-RUN-39
unchanged); `split_csv`, `join` and `replace` build their result in place like `split`.
For `split` and `split_csv`, counting stops at the first item past `max_list_size`, before output fuel is charged
(D-233); a size failure never counts the remaining items.

**R-BLT-23** `trim(t)` removes leading and trailing Unicode `White_Space` scalars from this fixed list, named here so
no table version can drift between backends: U+0009–U+000D, U+0020, U+0085, U+00A0, U+1680, U+2000–U+200A, U+2028,
U+2029, U+202F, U+205F, U+3000. Python's `str.strip()` also strips U+001C–U+001F; Velme doesn't.

**R-BLT-24** `lower` maps `A`–`Z` to `a`–`z` and `upper` the reverse; every other scalar is unchanged, so
`lower("ÉCOLE") == "École"` (D-224). Byte length never changes.

**R-BLT-25** `split_csv(t)` reads `t` as one record of RFC 4180 fields separated by `,`, following Python's
`next(csv.reader([t]))` with the default dialect where that is total, and is itself **total**: it never fails except
`VL0606` past `max_list_size`: counting stops at `max_list_size` + 1 and reports "more than N items", with N =
`max_list_size`, instead of the full count (D-233). First **one** terminal line ending (`\r\n`, `\n` or `\r`) is removed; any other CR or
LF is an ordinary character wherever it is (Python raises "new-line character seen in unquoted field" for an unquoted
one; Velme keeps it, D-225). Then a scanner with four states, starting in START with an empty field:

| State | `,` | `"` | any other scalar | end of text |
|---|---|---|---|---|
| START (field begins) | emit, stay | → QUOTED | append, → PLAIN | emit, stop |
| PLAIN | emit, → START | append | append | emit, stop |
| QUOTED | append | → QUOTE_SEEN | append | emit, stop (unterminated) |
| QUOTE_SEEN | emit, → START | append `"`, → QUOTED | append, → PLAIN | emit, stop |

"Emit" ends the current field and starts an empty one. So `split_csv("") == split_csv("\n") == [""]`, `"a,"` gives
`["a", ""]`, `"a,b\n"` gives `["a", "b"]`, `"a\nb"` gives `["a\nb"]`, `"\"ab\"cd"` gives `["abcd"]`, `"\"ab"` gives
`["ab"]`, and `split_csv("a,\"b, c\",\"say \"\"hi\"\"\",") == ["a", "b, c", "say \"hi\"", ""]`. No whitespace is
trimmed.

**R-BLT-26** `parse_number(t)` trims `t` as `trim` does, then accepts
`[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)([eE][+-]?[0-9]{1,4})?` and returns its exact value, or `nothing` when the text
doesn't match or the value isn't a Velme Number exactly. Exactness is decided **after** applying the exponent and
dropping trailing fractional zeros: at most 28 fractional digits and a coefficient at most 2⁹⁶ − 1 (D-113). So `0e9999`
is `0`, `1e-9999` is `nothing`, and a 1 followed by 40 zeros then `e-40` is `1`. Parsing is linear in the text with
bounded state (digit counts and the 4-digit exponent, never arbitrary-precision growth), within its fuel (INV-5). `_`,
`,`, `inf` and `nan` are `nothing`; `-0` gives `0`. `to_number` keeps R-BLT-16's strict grammar, so a plan can ask for
either (D-226).

**R-BLT-27** `at(xs, i)` is Python's `xs[i]`: `i` integer-valued, `0 ≤ i < n` from the front, `-n ≤ i < 0` from the
back. Anything else is `VL0602` ("list index 4 is out of range for a list of 4 items"; "a list index must be a whole
number"). `at` is partial like `div`: a body that reads `fields[3]` guards it (`if len(fields) < 4: return …`), and
the prompt's CSV line shows the guard (D-227). Its result keeps the element type with its domain identity, like
`find` (R-TYP-30).

**R-BLT-28** `slice(xs, start)` and `slice(xs, start, end)` are Python's `xs[start:]` and `xs[start:end]`: integer-
valued bounds (else `VL0602`), negative bounds counted from the back, then clamped to `[0, n]`; `start ≥ end` gives
`[]`. It never fails otherwise, and has no step. Its result keeps the element type like `filter`.

**R-BLT-29** `round(x, places)` and `round(x, places, mode)` round to `places` fractional digits, `places` an integer
in `[0, 28]` (else `VL0602`). `mode` is one of Python's `decimal` rounding names in lowercase without the prefix:
`"half_up"` (ties away from zero, the default and the 1-argument `round`'s rule), `"half_even"`, `"half_down"`, `"up"`
(away from zero), `"down"` (toward zero), `"ceiling"`, `"floor"` (D-228). In IR `mode` must be a Text `literal` from
that set (stage 4, `VL0402`, `compiler/21`); in a check, a Text literal from that set (else the check type error a
mismatched builtin argument gets). Rounding cannot leave the Number range (dropping a digit at least divides the
coefficient by 10 before the one-unit carry); rounding is exact integer arithmetic on
the coefficient with no ambient decimal context and no intermediate overflow, so `round(MAX, 28) == MAX` for the
largest Number. The 2-argument form is **not** Python's `round(x, 2)` (half-even on binary floats); the prompt says so
(`compiler/22` R-SYNTH-81).

**R-BLT-30** `to_fixed(x, places)` rounds as `round(x, places)` (half_up) and renders the plain decimal (R-TYP-08)
with exactly `places` fractional digits, no `.` when `places` is 0, no exponent and no grouping; a result that rounds
to zero has no minus sign (`to_fixed(-0.001, 2) == "0.00"`, where Python prints `-0.00`; D-229). `places` as R-BLT-29.
`to_fixed(MAX, 28)` renders all 58 characters without overflow.

**R-BLT-31** IR `add` accepts two Text operands and means `concat`, with `concat`'s fuel and memory (D-230). Mixed Text
and Number stays rejected (`types-15`, help: `to_text` or an f-string).

## 3. `random` (D-22)

**R-BLT-04** `random(seed, index)` is the `(index + 1)`-th output of SplitMix64 seeded with `seed`, mapped to `[0, 1)` with 18 decimal places.
All arithmetic is wrapping unsigned 64-bit:

```text
GOLDEN = 0x9E3779B97F4A7C15
mix(z):
    z = (z XOR (z >> 30)) * 0xBF58476D1CE4E5B9
    z = (z XOR (z >> 27)) * 0x94D049BB133111EB
    return z XOR (z >> 31)

s      = seed as signed 64-bit, reinterpreted as unsigned 64-bit (two's complement)
i      = index as unsigned 64-bit
z      = s + (i + 1) * GOLDEN
r      = (mix(z) as u128 * 10^18) >> 64   # integer in [0, 10^18)
random = r × 10^-18                       # exact Number (scale 18), in [0, 1)
```

**R-BLT-05** `seed` must be integer-valued (R-TYP-07); `index` must be integer-valued and `≥ 0`. Otherwise
`VL0602 ArithmeticError`. There is no zero-argument `random()` (D-22): a goal that needs randomness takes a `seed`
parameter, or declares `random` and takes its seed from `fresh_seed()`, which the runtime derives from the recorded run
seed (§6, D-173).

**R-BLT-06** Reference vectors (binding on every backend):

| seed | index | `mix(z)` | `random` |
|---|---|---|---|
| 0 | 0 | `0xe220a8397b1dcdaf` | `0.883310808213642685` |
| 0 | 1 | `0x6e789e6aa1b965f4` | `0.431527997048510052` |
| 42 | 0 | `0xbdd732262feb6e95` | `0.741564878771823401` |
| 42 | 7 | `0xccf635ee9e9e2fa4` | `0.800631876713503438` |
| -1 | 0 | `0xe4d971771b652c20` | `0.893942920283184507` |

A plan such as "create `count` bounce strengths from 5 through 10 using the seed" is synthesized as
`map(range(count), i -> 5 + random(seed, i) * 5)`.

## 4. Collection primitives (IR only)

These take an IR lambda ([21-ir](../compiler/21-ir.md)) and are how synthesized code iterates — learners never write
loops. Lambdas are non-recursive and may read enclosing inputs, locals and lambda parameters; recursion inside a goal
uses local functions (`letfn`/`apply`, `compiler/21` R-IR-31–32), which a lambda may apply. Every collection primitive
works on the scratch stack while it runs (`runtime/30` R-RUN-39).

| Name | Signature | Fuel (excl. lambda body) | Behaviour |
|---|---|---|---|
| `group_by` | `(List<A>, A -> K) -> Map<K,List<A>>` | 1 + n + (L(n) + 1) × Σ w(kᵢ) (R-BLT-19) | groups in first-key order |
| `to_map` | `(List<A>, {param: A, key: K, value: V}) -> Map<K,V>` | 1 + n + (L(n) + 1) × Σ w(kᵢ) (R-BLT-20, R-RUN-04) | first key position, last value |
| `map` | `(List<T>, T -> U) -> List<U>` | 1 + n (30 R-RUN-04) | in order |
| `filter` | `(List<T>, T -> Boolean) -> List<T>` | 1 + n (30 R-RUN-04) | keeps order |
| `find` | `(List<T>, T -> Boolean) -> T?` | 1 + elements visited to the match (n if none, 30 R-RUN-04) | first match, else `nothing` |
| `reduce` | `(List<T>, U, (U, T) -> U) -> U` | 1 + n (30 R-RUN-04) | left fold from the initial value |
| `sort_by` | `(List<T>, T -> Number, descending: Boolean) -> List<T>` | 1 + n·⌈log2(n+1)⌉, plus 1 per key evaluation (fixed formula, never counted comparisons) | **stable**; keys compared as Numbers |
| `all` | `(List<T>, T -> Boolean) -> Boolean` | 1 + elements visited to the first `false` (n if none, 30 R-RUN-04) | short-circuits at first `false`; `true` for `[]` (lowers `every`) |
| `any` | `(List<T>, T -> Boolean) -> Boolean` | 1 + elements visited to the first `true` (n if none, 30 R-RUN-04) | short-circuits at first `true`; `false` for `[]` (lowers `some`) |

**R-BLT-07** Element visit order is list order for every primitive; a failing lambda (`VL0602`) fails the whole
primitive at the first failing element in that order. Every element visit consumes fuel
([30-execution-vibevm](../runtime/30-execution-vibevm.md)); result lists are subject to the list-size limit (`VL0606`).

**R-BLT-08** `group_by` builds a body-only map; counting remains `length(filter(…))`, with no separate `count` (D-213, D-216).

**R-BLT-11** `sort_by`'s key lambda is evaluated exactly once per element, in list order, before any comparison; the
sort itself is stable, and `descending` keeps elements with equal keys in their input-list order (D-59). Ordering by a
`Text` key stays out of v0.1 until collation is decided (R-TYP-09, R-BLT-03) — it is deliberately deferred, not an
oversight.

**R-BLT-12** A `type` or `goal` name equal to a built-in's name is allowed but is a lint warning suggesting a rename
(the naming-convention mechanism of R-SYN-06, not a new diagnostic code), because it cannot actually collide: goals are
never called from checks (R-CHK-03) and built-ins are never called from a `call` block (R-BLT-02). A parameter,
`call` binding or lambda parameter lives in a separate value namespace and never shadows a built-in in call position —
`sum(xs)` always calls the built-in `sum`, even when a parameter named `sum` is in scope (D-64). This keeps adding
built-ins additive (R-BLT-09): a program never breaks because a later `builtins_version` reused one of its names.

## 5. `builtins_version`

**R-BLT-09** The catalog, including §6's operation catalog, has a version `builtins_version` (`MAJOR.MINOR`, starting
`0.1`; `0.4` in release 0.4, D-217), recorded in every artifact manifest and in the synthesis cache key (D-11, INV-8).

| Change | Version effect |
|---|---|
| add a built-in | MINOR bump — from 1.0, existing artifacts stay valid; while MAJOR is 0 the compatibility unit is MAJOR.MINOR (D-85), so they are stale |
| change any observable behaviour, signature, error or fuel cost of an existing built-in (including float formatting or rounding) | MAJOR bump, or MINOR while MAJOR is 0 — a new compatibility unit enters `contract_key` (D-55, D-85), so every artifact built against the old version is stale and goes through ordinary synthesis |
| remove a built-in | only with a new language version (P-1) |
| fix an implementation bug so a backend matches this spec | no bump; differential tests ([51-testing-quality](../delivery/51-testing-quality.md)) must catch the mismatch first |

**Pre-release additions (D-232).** A version that no release has tagged yet may still gain additions (built-ins,
overloads, accepted IR forms) without a bump: additions change no accepted artifact's behaviour, and no released lock
can name the untagged version. Its compatibility unit freezes at its release tag; from then on the table applies.
Text/CSV (§2.2) lands in `0.4` this way.

**R-BLT-10** The synthesis prompt lists the "IR" built-ins of the current version, with signatures; notation lists `group_by` but spells map readers as methods, omitting `entries` and map overloads (R-SYNTH-75), and omits the names its reference lines spell as methods, subscripts or operators: `trim`, `lower`, `upper`, `replace`, `starts_with`, `ends_with`, `join`, `at`, `slice`, and the Text overloads of `contains` and `to_text` (R-SYNTH-81)
([22-spellbook-synthesis](../compiler/22-spellbook-synthesis.md)), and, only for a goal that declares effects, the
operations of its declared capabilities (R-SYNTH-68).

## 6. Effect operations (D-173, D-177)

Each capability has a closed set of operations. A goal performs one only if it declares the capability
(`language/12` R-GOAL-24); the project's grant, limits and options (`tooling/41`, `tooling/40`) decide whether and how
far it reaches. In the notation, operations are called by name like built-ins (R-SYNTH-52).

| Capability | Operation | Result | Notes |
|---|---|---|---|
| `clock` | `now_ms()` | `Number` | Milliseconds since the Unix epoch (UTC), read **once per run**; every call in the run returns that value. |
| `random` | `fresh_seed()` | `Number` | A whole number in [0, 2⁶³), derived from the run seed (below). Use it with `random(seed, index)` (§3). |
| `read` | `read_text(path)` | `Text?` | `nothing` if the file doesn't exist. UTF-8 only. A file past `read_max_bytes` is `VL0608`, its reason naming `read_max_bytes` with help to raise it (`runtime/30` R-RUN-32). |
| `read` | `list_files(dir)` | `List<Text>` | Regular files directly in `dir` (links as `read_follow_symlinks` says), as paths in the grant's form, in byte order. A missing or non-directory `dir` is `VL0608`, since `[]` would hide a typo (P-3); more than `max_list_size` entries is `VL0606`. |
| `fetch` | `fetch(url)` | `HttpResponse` | HTTPS GET. Every HTTP status is a value. Body at most `fetch_max_bytes`. |
| `fetch` | `fetch_text(url)` | `Text?` | HTTPS GET. The body on 2xx, `nothing` on 404 or 410, `VL0608` on any other status after retries. |
| `write` | — | — | No operation. A goal declaring `write` saves the `OutputFile` values in its output (`runtime/30` R-RUN-33). |

`fresh_seed()` takes BLAKE3 of the canonical `{"n": k, "path": P, "run_seed": S}` and returns its first 8 bytes read as a
little-endian u64, shifted right by 1. `S` is the run seed, from `--seed N` or the operating system's RNG, and recorded; `P` is the
invocation path, a JSON array from the run's root goal (`[]` for the root) in which each step is a binding name and a
`for` iteration adds its index as a number after it, e.g. `["reports", 2, "weather"]` (a gate arm adds no step, since
only one arm runs and binding names are otherwise unique in the goal, `language/12` R-GOAL-10, R-GOAL-28, `VL0306`); `k` is the call's ordinal within its invocation, counting every effect
operation from 0. The whole document is hashed as canonical JSON (D-21), so a name and an index can't be confused. So concurrent goals get distinct seeds, and the result never depends on scheduling
(INV-3).

An `HttpResponse`'s headers are capped at 64 and 16 KiB in total, `set-cookie` is dropped, and a response past either
cap is `VL0608`; a header value that isn't UTF-8 is read byte for byte as Latin-1 (D-202). `fetch` returns the final
response whatever its status. A 3xx whose hop the redirect options won't follow (any hop under `none`, another host
under `same-host`, a host the grant doesn't admit under `granted-hosts`) is returned as it is, with no request to that
hop; a hop they would follow and the floor refuses is `VL0803` (D-202). Paths, hosts, limits, retries and failures are `runtime/30` R-RUN-31–32 and `tooling/41`
R-SEC-14–15; fuel and memory for a result are `compiler/21` R-IR-28.

## 7. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-BLT-01 | `random` returns the §3 reference vectors bit-exactly in the interpreter and the WASM backend. |
| AC-BLT-02 | `random(1.5, 0)` and `random(1, -1)` fail with `VL0602`. |
| AC-BLT-03 | `maximum([])` is `nothing`; `sum([])` is `0`; `maximum([3, 9, 2])` is `9`. |
| AC-BLT-04 | `round(2.5) == 3`, `round(-2.5) == -3`, `round(2.4) == 2` on every backend. |
| AC-BLT-05 | `range(3) == [0, 1, 2]`; `range(-1)` yields `VL0602`; `range` above the list limit yields `VL0606`. |
| AC-BLT-06 | `sort_by` keeps the original order of equal keys, in both directions. |
| AC-BLT-07 | `find` on a list with two matches returns the first; on no match returns `nothing`. |
| AC-BLT-08 | IR calling an unknown built-in, or `map` from a check, is rejected (`VL0402` / `VL0202`). |
| AC-BLT-09 | `to_text(820) == "820"`, `to_text(0.1) == "0.1"`, `to_text(-0) == "0"`. |
| AC-BLT-10 | Changing `builtins_version` changes every goal's synthesis cache key; `velme run --locked` rejects artifacts built on an older compatibility unit (MAJOR, or MAJOR.MINOR while MAJOR is 0, D-85) with `VL0702 LockStale`. |
| AC-BLT-11 | `clamp(5, 10, 1)` yields `VL0602`; `contains([Player(…)], same Player(…))` is `true`. |
| AC-BLT-12 | `sum(range(1000))` costs `1 + 1000` fuel for `sum` plus `1 + 1000` for `range`, deterministically on every run; `contains` that matches at index 4 of a 100-item list costs `1 + 5` (D-52); `length` of a 65-byte text costs `1 + 2`, `==` of two equal 65-byte texts `1 + 2`, and `[1, 2] == [1, 2]` `1 + 3` (D-83); `==` of values that share their parts — even empty lists all the way down — stops with `VL0601` once the fuel runs out. |
| AC-BLT-13 | `sort_by([Item(k:2),Item(k:1),Item(k:1)], i -> i.k, descending: false)` keeps the two `k:1` items in their original relative order; the same with `descending: true` also keeps them in original order. |
| AC-BLT-14 | Inside a goal with parameter `sum: Number`, the check `- sum(scores) > 0` still calls the built-in `sum`, not the parameter; a `goal sum(x: Number) -> Number:` declaration compiles with a lint warning, not an error. |
| AC-BLT-15 | `map(xs, p -> 1 / p)` over `[2, 0, 3]` fails with `VL0602` attributing the second element (index 1); the third element is never evaluated. |
| AC-BLT-16 | `pow(2, 10) == 1024`, `pow(2, -2) == 0.25`, `pow(0, 0) == 1` on every backend. |
| AC-BLT-17 | `pow` computes exact-then-round half-to-even once: a case where it differs from repeated rounded multiplication, a negative-n case where it differs from `1 / pow(x, \|n\|)`, and a half-to-even tie. |
| AC-BLT-18 | `pow(2, 1.5)`, `pow(2, 1001)`, `pow(0, -1)`, `pow(10, 29)` and overflow `pow(2, 1000)` fail with `VL0602`. |
| AC-BLT-19 | `pow(x, 0)` costs 1 fuel; `pow(x, 1)` costs 2; `pow(x, 1000)` and `pow(x, -1000)` cost 11 fuel, deterministically on every backend. |
| AC-BLT-20 | `decode_json("{\"name\": \"A\", \"score\": 1, \"extra\": [1]}", Player)` for `Player(name: Text, score: Number)` returns `Player(name: "A", score: 1)`, ignoring the unknown member (R-BLT-13). |
| AC-BLT-21 | `decode_json` returns `nothing` for malformed JSON, a missing required field, a duplicate of a declared field, a field of the wrong type and the inexact number `1e-29`; a duplicate among ignored members still decodes (R-BLT-13). |
| AC-BLT-22 | `decode_json` into a record with an `Age`-typed field returns the base value for `-5`; a goal returning that record as its output fails `VL0504` (R-BLT-13). |
| AC-BLT-23 | IR `decode` whose `as` is optional at the top level yields `VL0402`; one naming a Domain yields `VL0401` (`compiler/21` R-IR-25, R-BLT-13). |
| AC-BLT-24 | `encode_json` of a record renders canonical JSON (R-IR-21), and `decode_json(encode_json(v), T) == v` for a record, a list and a nested optional (R-BLT-14). |
| AC-BLT-25 | `decode_json` of a 65-byte text holding 3 JSON values costs `1 + 2 + 3` fuel, and `encode_json` of a value rendered as 65 bytes in 3 values costs `1 + 2 + 3`, on every backend (R-BLT-13–14). |
| AC-BLT-26 | `decode_json` and `encode_json` type-check in a check item, `decode_json(t, Player)` and `decode_json(t, Number)` among them; in a check, `decode_json(t, Age)` for a Domain `Age` yields `VL0204`, and `List<Player>` or `Player?` as the second argument is rejected (R-BLT-15). |
| AC-BLT-27 | `split("a,b", ",") == ["a", "b"]`, `split("a,,b", ",") == ["a", "", "b"]`, `split("a,", ",") == ["a", ""]`, `split("", ",") == [""]`, and `split("a", "")` yields `VL0602`; `to_number("12.5") == 12.5` and `to_number("007") == 7`, while `to_number` of `"abc"`, `"+1"`, `"1e3"`, `" 12"`, `"12 "`, `"1,000"`, `"1_000"`, `".5"`, `"5."` and of a text with 29 fractional digits is `nothing` (R-BLT-16). |
| AC-BLT-28 | `header(r, "Content-Type")` returns the value of the first `content-type` header of `r`, and `nothing` when there is none (R-BLT-17). |
| AC-BLT-29 | Two `fresh_seed()` calls in one invocation under `--seed 7` return the §6 derivation for two ordinals of the same path, differ from each other, and differ between two iterations of a `for`; the first call's ordinal is 0, and the second iteration of `reports = for c in cities: Weather(c)` hashes `P` = `["reports", 1]` (§6). |
| AC-BLT-30 | Two `now_ms()` calls in one run, in different goals, return the same value (§6). |
| AC-BLT-31 | IR with an `effect` node whose `op` is not in §6 yields `VL0402`; the prompt of a goal with no `effects` line lists no operation (R-BLT-01, R-BLT-10). |
| AC-BLT-32 | `to_number` of a 65-byte text costs `1 + 2` fuel; `split` of a 64-byte text by `","` into 3 items costs `1 + 1 + 3`, and by a 2-byte separator `1 + 2 + ` the item count; `header(r, "Content-Type")` matching the second header costs `1 + 1` plus two Text `==` costs; the figures are equal on both backends (§2). |
| AC-BLT-33 | Map readers return keys, values and entries in insertion order, and map length and contains report entry count and presence (R-BLT-18). |
| AC-BLT-34 | Both get overloads distinguish absence from stored nothing as specified and eagerly evaluate the default (R-BLT-18). |
| AC-BLT-35 | Catalog overload flags reject map readers in checks while list and Text overloads remain callable (R-BLT-01–02, R-BLT-18). |
| AC-BLT-36 | Map keys use Number and Text equality, including 2.50 equal to 2.5 and no Text normalization (R-BLT-21). |
| AC-BLT-37 | `trim` removes exactly R-BLT-23's scalars from both ends (each listed scalar, U+001C and U+200B kept); `lower("ÉCOLE") == "École"`, `upper("straße") == "STRAßE"` and byte length is unchanged (R-BLT-23–24). |
| AC-BLT-38 | `replace("aaa", "aa", "b") == "ba"`, `replace("abc", "", "x")` yields `VL0602`; `starts_with`/`ends_with` with `""` are true; Text `contains("abc", "bc")` is true and `contains("abc", "")` is true; `join(["a", "b"], ", ") == "a, b"` and `join([], ",") == ""` (R-BLT-02, D-224). |
| AC-BLT-39 | `split_csv` gives every R-BLT-25 example and covers every cell of its state table, including an unterminated quote, a quote inside a plain field, CR/LF inside a field, and `\r\n`, `\n`, `\r` terminal endings (R-BLT-25). |
| AC-BLT-40 | `parse_number` accepts `" +1.5 "`, `".5"`, `"5."`, `"1e3"`, `"0e9999"`, a 1 followed by 40 zeros then `e-40`, and `"-0"` (= `0`), and gives `nothing` for `"1e-9999"`, `"1e12345"`, `"1_000"`, `"1,000"`, `"inf"`, `"nan"`, `""` and a value with 29 fractional digits; `to_number` still rejects `"+1"` (R-BLT-16, R-BLT-26). |
| AC-BLT-41 | `at` and `slice` follow Python on empty and short lists, index `-n`, `-n - 1`, `n - 1`, `n`, a non-integer index (`VL0602` with R-BLT-27's messages), negative and out-of-range slice bounds and `start ≥ end` (R-BLT-27–28). |
| AC-BLT-42 | `round(x, places, mode)` gives each of the seven modes' results at ties of both signs; `round(2.345, 2) == 2.35`; `places` of `-1`, `29` or `1.5` yields `VL0602`; `round(MAX, 28) == MAX` (R-BLT-29). |
| AC-BLT-43 | `to_fixed(2.5, 0) == "3"`, `to_fixed(1, 2) == "1.00"`, `to_fixed(-0.001, 2) == "0.00"`, `to_fixed(MAX, 28)` renders 58 characters (R-BLT-30). |
| AC-BLT-44 | Each new builtin, including the Text overloads of `contains` and `to_text`, charges its §2 fuel in full in §2.2's metering order, with fuel, size and memory failure-counter goldens: Text `contains` charges the whole product on an early match (§2.2, R-RUN-04). |
| AC-BLT-45 | The new builtins are check-callable: `starts_with(result.text, "Rank")` and `to_fixed(x, 2) == "7.50"` pass in a check; a check `round(x, 2, "nearest")` is a check type error (R-BLT-02, R-BLT-29). |
