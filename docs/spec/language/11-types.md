# 11 — Types

**Status:** v0.3 · **Area:** TYP
**Read when:** changing type checking, assignability, equality, `Number` arithmetic, narrowing, or the JSON value mapping.
**Depends on:** [SPEC](../SPEC.md), [10-syntax-grammar](10-syntax-grammar.md), [92-decisions-questions](../reference/92-decisions-questions.md) (D-3, D-6, D-23, D-36, D-174, D-177, D-183, D-236, D-237)

## 1. Purpose & boundaries

Defines the v0.1 type system and the value model shared by the checker, the IR ([21-ir](../compiler/21-ir.md)), the
interpreter and the WASM backend. Operator syntax is in [10-syntax-grammar](10-syntax-grammar.md); check-specific
rules in [13-check-dsl](13-check-dsl.md); built-in signatures in [14-builtins](14-builtins.md).

**R-TYP-01** Every goal parameter and output has an explicit type (D-3). Missing types are `VL0101` (a parse error, since
the grammar requires them); the help line shows the fix using the author's own name, e.g. "write a type after
`players`, like `players: List<Player>`".

## 2. Type catalog

| Type | Values | Written |
|---|---|---|
| `Number` | exact decimal, 28 fractional digits max, no `-0` (§3) | `3`, `2.5`, `-1` |
| `Text` | sequence of Unicode scalar values | `"Lina"` |
| `Boolean` | `true`, `false` | |
| `Nothing` | the single value `nothing` | only as part of `T?` or the literal |
| `T?` | `T` or `nothing` — i.e. `T \| Nothing` | `Player?` |
| `List<T>` | ordered, finite, immutable | `[1, 2]`, `List<Player>` |
| record | named, fixed set of typed fields | `Player(name: "Lina", jump_height: 3, score: 820)` |
| domain | named subset of Text, Number, or a declared record (§7.1) | `Age`, `Risk`, `Offer` |
| `Date` (`velme/0.4`) | one calendar day, 0001-01-01 to 9999-12-31 (§4.1) | `"2026-03-20"` where a `Date` is expected (R-TYP-37), `date(2026, 3, 20)` |
| `Map<K, V>` (`velme/0.6` only) | finite immutable dictionary (§10.1) | `{"USD": 1.05}` |
| `Instant` (`velme/0.6` only) | point in time (§10.2) | `"2026-03-20T14:05:00Z"` where an `Instant` is expected |

**R-TYP-02** Not in v0.1 (P-5): source generics beyond `List`, source-level maps, enums, tuples, user ADTs, inheritance, interfaces,
function types, a binary-float `Float` type (D-36), and the time types `DateTime`, `Instant` and `Duration` (designed
and deferred, D-242, Q-42). `Date` arrives with `velme/0.4` (§4.1). The names are not reserved except where D-24,
D-221, D-237 and R-TYP-19 say so. Only `velme/0.6` adds source maps and `Instant` (R-TYP-39–45).
Tagged variants remain out (D-399). Use closed Text sets for fixed choices and a goal per event kind.

**R-TYP-03** `Nothing` alone as a parameter, field or output type, and `Nothing?`, are `VL0204 TypeMismatch` ("a value
that can only be `nothing` carries no information").

## 3. `Number` (D-36)

A `Number` is an exact decimal `c × 10^-e`: integer coefficient `|c| < 2^96` (about 7.9 × 10^28) and scale
`0 ≤ e ≤ 28`. It is one type with one meaning in every program and backend; it is not configurable (D-36).

**R-TYP-04** `+ - *` and unary `-` are exact when the exact result fits; otherwise it is rounded half-to-even to the
largest scale that fits. `/` gives the quotient rounded half-to-even the same way, so `1 / 3` is
`0.3333333333333333333333333333` and `1 / 3 * 3` is `0.9999999999999999999999999999`. Evaluation order is left to
right as parsed; no reassociation, in any backend (INV-3).

**R-TYP-05** Division by zero, and a result whose integer part does not fit, fail with `VL0602 ArithmeticError`,
naming the operation and operands.

**R-TYP-06** A result of `-0` is normalized to `0` before it is stored, compared, hashed or output.

**R-TYP-07** "Integer-valued" (required by some built-ins) means no fractional part. Built-ins that take a 64-bit
integer (`random`) also require `-2^63 ≤ x < 2^63`, else `VL0602`.

**R-TYP-08** Equality and ordering are numeric: `0.1 + 0.2 == 0.3` is `true` and `2.50 == 2.5`. Rendering (output,
`to_text`, canonical JSON) is plain decimal: no exponent, trailing fractional zeros removed, integer-valued numbers
without a fraction (`820`, not `820.0`; `2.50` renders `2.5`).

## 4. `Text` and `Boolean`

**R-TYP-09** `Text` supports `==`, `!=`, `is empty`, `.length` (count of Unicode scalar values) and the text built-ins.
Ordering (`<` …) on `Text` is `VL0206 InvalidOperandType` in v0.1. No normalization (NFC etc.) is applied: equality
compares scalar values.

Under `velme/0.6` only, `at` and `slice` count those same scalars (R-BLT-47).
Map key order (R-TYP-41) grants no Text ordering operator (`VL0206`).

**R-TYP-10** `Boolean` supports `==`, `!=`, `and`, `or`, `not`. There is no truthiness: `if score then …` is
`VL0204`.

### 4.1 `Date` (`velme/0.4`, D-236, [RFC 0005](../../../rfc/0005-dates.md))

**R-TYP-35** `Date` is a built-in source type available from `language: velme/0.4`: one day of the proleptic
Gregorian calendar, from `0001-01-01` to `9999-12-31`, with no time of day and no zone. Its one representation is
the day number, days since 1970-01-01 (a whole number from −719 162 to 2 932 896), so every backend agrees exactly
(INV-3). Language features are gated by one `language_version` feature table (D-237), consulted by sema, check, the
IR validator, the prompt catalog and the generator: under `velme/0.3` (or no header) `Date`, its builtins and
overloads and `today()` don't exist. An undeclared `Date` there is `VL0201` with help "Dates need `language:
velme/0.4`", and a 0.3 program's own `type Date:` keeps compiling.

| Operation | Rule |
|---|---|
| `==`, `!=` | the same day |
| `<`, `<=`, `>`, `>=` | the earlier or later day (§8's table) |
| `d.year`, `d.month`, `d.day` | `Number` (1–9999, 1–12, 1–31); read-only, like a record's fields; any other name is `VL0205` |
| `+`, `-`, unary `-`, `*`, `/` | `VL0206` (R-TYP-21's hints: "`add_days(d, n)`", "`days_between(a, b)`") |
| `is empty` | `VL0206` like any non-optional value; `Date?` works as every `T?` |

A `Date` may be a record field, a list item, optional, a goal input or output, and a `Map` key in IR (R-IR-33). The
arithmetic is in builtins (`language/14` R-BLT-32–39).

**R-TYP-36** JSON: a `Date` is a JSON string of exactly `YYYY-MM-DD`: four ASCII digits, `-`, two, `-`, two, naming a
real date in R-TYP-35's range. Anything else (`"2026-2-3"`, `"2026-02-30"`, `"2026-02-03T00:00:00Z"`,
`"0000-12-31"`, a number) is `VL0902` naming the field; `decode_json` gives `nothing` instead (D-183). Encoding
writes the same text; canonical JSON and hashing use it too.

**R-TYP-37** Source has no date token. A Text literal in a **source** position whose expected type is `Date` or
`Date?` **is** that date, read by R-TYP-36's rule: an example's argument or expected value, a record-literal field, a
list item, a `given:` stub value, a call argument, either operand of `==`, `!=`, `<`, `<=`, `>`, `>=` opposite a
`Date`-typed expression in a check, a gate condition (`when`, normalized as checks are, R-ART-23) or a domain
condition, and the items and fields of list and record literals
opposite a `Date`-containing type (`result.dates == ["2026-01-01"]`). A builtin parameter of fixed type `Date` or
`Date?` supplies that expected type (`weekday("2026-03-20")`). A generic parameter supplies the expected type after
earlier arguments fix its type variable (`contains(result.dates, "2026-01-01")`). The expected type never selects
an overload, so `to_text("2026-03-20")` takes Text. R-TYP-31's expected-type pass reads the literal and reports a bad one as `VL0204`
("`"2026-02-30"` isn't a valid Date: February 2026 has 28 days"). Anywhere else a Text stays Text:
`result.due == "2026-03-20"` is a Date comparison, `concat("2026", "-03-20")` is not a date. The source key keeps the
Text-literal node as written. Domain-constraint extraction (D-164) ignores a Date comparison: it is residual only.
**In IR bodies a Text literal is never a Date**: an IR `literal` carries its type (R-IR-38), and a Text where a Date
is expected is `VL0402` (`types-15` in notation, hint "`date(2026, 3, 20)`").

Under `velme/0.6` only, propagate expectations through map keys and values as well. A Date-keyed map
expects Date literals as keys, including key arguments to map readers. Apply the same expected-type rules to
`Instant` and `Instant?` with R-TYP-45 in place of R-TYP-36. A bad literal is `VL0204` with a valid example.
A Text expression still requires explicit parsing.

**R-TYP-38** `Date` is not a domain base in 0.4 (`type Workday = Date where …` is `VL0209` with help "Date domains
aren't in Velme yet"), not an argument to `to_number` or `parse_number`, and not a `Number`. `minimum`, `maximum`
and `sort_by` gain explicit `Date` overloads (`language/14`) rather than a widening. Where an argument doesn't decide
between overloads (`[]`, a `List<Nothing>`), the existing `Number` overload is chosen exactly as before, so no
accepted artifact changes behaviour (D-244).

## 5. Nullable types and `Nothing`

**R-TYP-11** `T?` is a union of `T` and `Nothing`. `(T?)?` cannot be written (`VL0101`); `List<T?>` and `List<T>?` are
distinct and both allowed.

**R-TYP-12** Field access, arithmetic, ordering, projection and quantification on an operand of type `T?` are
`VL0207 NullableAccess` unless the operand is narrowed (§9). `==`/`!=` against `T?` are always allowed.

**R-TYP-25** On an **optional collection** — `List<T>?`, `Text?` or, only under `velme/0.6`, `Map<K,V>?` — `is empty` is `true` for `nothing` and for a
present but empty value (`[]` / `""` / `{}` respectively); `is not empty` is its negation and narrows the operand to the non-optional
`List<T>` / `Text` / `Map<K,V>` (§9). This differs from a bare `T?` for a non-collection `T`, where only `nothing` counts as empty
(D-60); the `is_empty` IR node ([compiler/21](../compiler/21-ir.md)) implements the same rule.

## 6. Lists

**R-TYP-13** `List<T>` is invariant, except for domain widening in R-TYP-30: `List<Number>` is not assignable to `List<Number?>`. An empty list literal `[]`
takes its element type from the expected type; with no expected type it is `VL0204` ("can't tell what kind of list
this is").

Under `velme/0.6` only, a list item may itself be a map. R-TYP-43 gives the analogous rules for map values.

**R-TYP-26** A non-empty list literal's element type, absent a wider expected type, is the **least common type** of
its elements under assignability (R-TYP-20): `[1, nothing]` is `List<Number?>`. Elements with no common type (e.g.
`[1, "a"]`) are `VL0204`.

**R-TYP-14** On `List<R>` where `R` is a record, `xs.field` is a **projection** of type `List<F>` (D-6); chains
`xs.a.b` project through nested records. `.length` on a list is always the list's length, even if `R` has a field
named `length`. Projection over `List<R?>` is `VL0207`.

## 7. Records

**R-TYP-15** Record types are **nominal**: `Player` and `Summary` are different types even with identical fields.
Record *values* compare structurally (§8).

**R-TYP-16** A record has at least one field (the grammar requires one, so `type Empty:` is `VL0101`, `language/10`
§4); field names are unique within it (`VL0203 DuplicateDeclaration`); an
unknown field in access or a literal is `VL0205 UnknownField`.

**R-TYP-17** A record literal names every field exactly once, in any order; a missing field is `VL0204` listing the
missing names. Nullable fields are not implicitly `nothing` (P-3).

**R-TYP-18** Recursive types — a record reaching itself through fields, `List`, `?` or (under `velme/0.6` only) map values, directly or via other records —
are `VL0208 RecursiveType`, reporting the cycle path.

**R-TYP-19** Type and goal names share one declaration namespace per file and may not shadow built-in type names
or the prelude record types of R-TYP-34 (`VL0203`). From `velme/0.4`, `Map` and `Date` are reserved built-in type names: a declaration using either is `VL0203` with a rename hint; `Entry` stays free (D-221, D-237). Under `velme/0.3` neither is reserved. Only `velme/0.6` also reserves `Instant` as a built-in type (`VL0203`) and admits `Map` as a source type. In older files `Map` and `Entry` are IR-only tags (D-213; [RFC 0003](../../../rfc/0003-maps-and-group.md)). Unknown type names are `VL0201 UnknownType`.

**R-TYP-34** Three **prelude record types** are always visible, with no declaration (D-174, D-177, D-183):

```text
OutputFile(path: Text, text: Text)
HttpResponse(status: Number, headers: List<HttpHeader>, body: Text)
HttpHeader(name: Text, value: Text)
```

They are plain records: any goal may build and return them, and checks and examples see them like any record. A
goal that declares `write` saves the `OutputFile` values in its output (`runtime/30` R-RUN-33); `fetch` returns an
`HttpResponse`, whose header names are lowercased and in received order (`language/14` §6). A user type named
`OutputFile`, `HttpResponse` or `HttpHeader` is `VL0203`, with a hint to rename it.

### 7.1 Domain types (D-151, D-158, D-159)

**R-TYP-28** A domain is nominal and immutable. `Text one of …` is a closed set of exact Text values, compared
without Unicode normalization; declaration order is retained for generation. `Number where …` and `Text where …`
constrain their base with a Boolean condition on `value`. A record declaration with `where` constrains the whole
record and may relate its fields. Its underlying record keeps the declaration's name and fields. In checks and
conditions, a constructor yields that underlying record; it does not assert domain membership. Membership is
enforced only at inputs, outputs and source-literal positions (R-TYP-31, R-RUN-26, R-RUN-28). These are the only domain bases: no bare aliases, domains of domains, Boolean, List or
optional bases. A field or item may itself have a domain type, and a domain may be used inside `List` and `?`.
Arithmetic on Number domains produces `Number`, never a domain. There is no static exhaustiveness check in 0.2;
the generated suite covers closed-set members up to 16 members (R-SYNTH-64). Only under `velme/0.6`, a goal whose
possible inputs are few enough is tested on every one of them (R-SYNTH-94).

**R-TYP-29** An invalid declaration is `VL0209 InvalidDomain`: an unsupported base (including `type Adult = Person where …`); a closed set with no members,
a non-Text member or an exactly duplicate member; a condition that is not a well-typed Boolean in R-CHK-13's scope;
a Number bound or `is whole` applied to the wrong base; a negative or fractional literal Text length bound; more than one extracted lower bound, upper bound or
`is whole` conjunct; a simple interval with no representable value; or exceeding R-TYP-33's declaration limits.
The diagnostic names the domain, offending clause and reason (and the underlying name/type error, if any). Empty
intervals include equal endpoints with either end exclusive, no integer in a whole interval, and no nonnegative
integer Text length. Conditions the compiler cannot reduce to simple constraints are valid filters, not invalid
declarations; their scarcity is diagnosed separately by R-SYNTH-65.

## 8. Assignability, equality and ordering

**R-TYP-20** A value of type `S` is assignable to `T` iff `S = T`, or `T = U?` and (`S = U` or `S = Nothing` or
`S = U?`), or the domain rules below apply. Assignability applies to call arguments, bindings to outputs,
record-literal fields, example values and JSON inputs. Under `velme/0.6` only, map types are invariant except
for R-TYP-30’s domain widening in values. Apply the expected type and domain checks recursively to map values.

**R-TYP-30** A domain `D` is usable as its base `B`, including recursively under matching `List` and `?`
constructors and into `Map` values: `List<Age?>` widens to `List<Number?>`. This covariance is an explicit, limited exception to
R-TYP-13; it does not make `List<Number>` assignable to `List<Number?>` in source calls. A direct expression of a
different domain is rejected where `D` is expected: `VL0204` in source, `VL0402` in IR. Source calls still reject
non-literal base-typed arguments (R-TYP-31); synthesized bodies use D-163's recursive `compat` relation (R-IR-25).

Static types preserve domain identity through `input`, `local`, `field`, `let`, `if`, `unwrap_or`, `filter`, `find`
and `sort_by` when their selected/unified value types retain it. `group_by` preserves its item domain, and `get`, `values` and `entries` preserve value identity; `to_map` widens its value and `map_lit` joins pair types. Map keys widen to base types. `Map` is invariant like `List`, except for this domain widening (D-213, D-219). Type-variable builtins instantiate to that domain;
`binary`/`unary` operators and fixed-signature builtins return their base result types. Unifying distinct domains,
or a domain and its base, yields the base, recursively through containers. Equality and other operators first
widen their operands, so `age == score` for distinct Number domains is valid base equality, subject to R-TYP-32.
Static domain-to-domain rejection is best effort on direct expressions: a join can lose identity. Deep `VL0504`
output checking is the sound guarantee (D-163), not a static proof of membership.

**R-TYP-31** An expected-type pass checks source literals in domain positions (call arguments, record fields,
list items and examples), recursively through records, lists and optional values. Signed Number literals use their
signed value, not the unsigned token. A closed-set
non-member or a literal violating extracted Number bounds, `is whole`, or Text length bounds is `VL0204`, naming
the domain and failed constraint: "`{value}` isn't a valid `{domain}`: {reason}." A non-literal base-typed source call argument is not narrowed implicitly; it is
`VL0204`, with help "declare `X`'s output as `Age`" when `X` supplies the base-typed argument expected as `Age`.
A synthesized base-valued expression is accepted in a domain output, record field or list item by
R-IR-25, with membership checked at the goal's output (R-RUN-26); no cast node is inserted. Residual predicates
are evaluated by `velme-check` from HIR (R-CHK-15), not by the literal bounds pass. After that pass,
`velme-check` checks full membership of domain-typed source literals (including nested example/call-argument
literals) with the HIR evaluator; false or a value error is `VL0204` with the domain and cause. These source
literals are fully constant by `language/10` §4's literal grammar, so this is a source contract check, not IR residual
validation or a run-time cast. Use fresh system budgets per literal; budget/internal failures keep their codes.
This makes source literal arguments members before inter-goal execution, without a call-boundary check.
The constant record and list literals inside a `check` item or a domain condition are domain positions for their
domain-typed fields and items too (D-171): both passes apply, reported as `VL0204`, or `VL0209` inside a condition (a budget or internal failure keeps its own code there too;
the simple pass sees every domain's extracted constraints whichever is declared first). A
record-domain constructor there still yields its underlying record and asserts no membership of its own (R-TYP-28).
A list item that is a direct value of a different domain than the list's element is `VL0204` ("Expected Age, but got
Score."), never widened to the base by a join (R-TYP-30, D-163).
The source expected-type traversal supplies each constant to the predicate evaluator; it does not invoke the
runtime membership walk (R-RUN-27). The same pass reads a Text literal in a `Date` position as a date (R-TYP-37).

**R-TYP-32** In `==` or `!=`, a closed-set domain compared with a Text literal outside its members is rejected,
in either operand order: `VL0204` in source, `VL0402` in IR. A member literal is accepted and uses ordinary Text
equality. Comparing to a computed Text remains ordinary base equality; this rule is not an exhaustiveness proof.

| Operator | Operands | Result |
|---|---|---|
| `==` `!=` | widen domain operands to their bases first; then same type, or one assignable to the other (R-TYP-32 still rejects non-member literals) | `Boolean`; structural for lists (length + elementwise) and records (fieldwise), and by R-TYP-42 for maps under `velme/0.6`; `nothing == nothing`; a present value compared with `nothing` is `false` for `==`, `true` for `!=` (D-61) |
| `<` `<=` `>` `>=` | `Number`, `Number`; `Date`, `Date` (`velme/0.4`, R-TYP-35), two Instants (`velme/0.6` only) | `Boolean` |
| `+ - * /`, unary `-` | `Number` | `Number` (R-TYP-04..06) |
| `and` `or` `not` | `Boolean` | `Boolean`, short-circuit |
| `is empty` / `is not empty` | `T?`, `List<T>`, `Text`, maps (`velme/0.6` only, R-BLT-40) | `Boolean` — `nothing`, `[]`, `""` and, under `velme/0.6` only, `{}` are empty |

**R-TYP-21** Any other operand combination is `VL0206 InvalidOperandType`, with a hint where one exists (`+` on
`Text` → "use `concat`"; `is empty` on `Player` → "a `Player` is never empty — did you mean `Player?`"; `+` on a
`Date` → "`add_days(d, n)`"; `-` on two Dates → "`days_between(a, b)`"). Under `velme/0.6` only, suggest `add_seconds` or `seconds_between` for Instant arithmetic.

## 9. Narrowing (D-6)

**R-TYP-22** A **path** is a name (input, binding, `result`, quantifier variable) followed by zero or more `.field`
accesses. Paths are immutable, so their type can be narrowed:

| Condition `c` on path `p: T?` | Narrowed to `T` in |
|---|---|
| `p is not empty` | right operand of `c and …`; `then` branch of `if c then …` |
| `p is empty` | right operand of `c or …` |
| `p != nothing` / `p == nothing` | same as `is not empty` / `is empty` |

Narrowing reaches into nested expressions (including quantifier bodies) inside that scope. It flows through `not`
(which swaps the sides, R-TYP-27) and through an `if` used as a condition (R-TYP-27, D-6), but not through built-in
calls (`maximum(xs)` stays `Number?`) or across separate check items.

**R-TYP-27** Compound conditions combine the narrowings of their operands: in `if a and b then X`, the narrowings `a`
and `b` each establish (per the table above) both apply within `X`. In `if a or b then X else Y`, the narrowings that
`not a` and `not b` establish both apply within `Y`. A leading `not c` swaps which side of `c`'s own narrowing applies,
per the table.

## 10. JSON value mapping (D-23)

One mapping is used by `velme run` input/output, `examples`, fixtures and IR literals ([21-ir](../compiler/21-ir.md)).

| Velme | JSON | Decoding rule |
|---|---|---|
| `Number` | number | decoded exactly from its text, never via binary float (exponents allowed); not exactly representable (R-TYP-04 range/scale) → `VL0902 InvalidInput`; `-0` → `0` |
| `Text` | string | lone surrogate escapes → `VL0902` |
| `Boolean` | `true` / `false` | |
| `Nothing` / `T?` | `null` | `null` for a non-nullable `T` → `VL0902` |
| `List<T>` | array | each element decoded as `T` |
| record | object | exactly the declared fields; unknown or missing keys → `VL0902` naming them |
| domain | its base's JSON | no tag or wrapper; membership checked on input (R-CLI-29) and output (R-RUN-26) |
| `Date` | string `"YYYY-MM-DD"` | exactly R-TYP-36's form and a real date in range, else `VL0902` naming the field |
| `Map<K,V>` (`velme/0.6` only) | object | keys and values per R-TYP-40–41 |
| `Instant` (`velme/0.6` only) | string | RFC 3339 input and millisecond UTC output per R-TYP-45 |

`decode_json` (`language/14` R-BLT-13) follows this mapping with these differences: unknown record members are
ignored, and a value that doesn't decode gives `nothing` instead of `VL0902` (D-183).
Under `velme/0.6` only it also fills missing optional fields (R-BLT-41).

**R-TYP-23** Encoding is canonical: records emit fields in declaration order, numbers per R-TYP-08. Hashing uses the
canonical form of D-21 (sorted keys) — a separate, internal encoding. `encode_json` (`language/14` R-BLT-14)
produces that sorted form too, not declaration order.

Under `velme/0.6` only, use R-SYN-30’s effective keys throughout this mapping, including run input/output,
both JSON builtins, bindings, traces and canonical value hashes. Accept every JSON key, including `""` and
any starting with `$serde_json::private::`, without losing R-TYP-04’s exact numbers. Strict external inputs and
bindings require every field, including nullable ones (`VL0902`). An incomplete source record literal
including one in a `given:` stub is `VL0204` (R-TYP-17, R-GOAL-31).

### 10.1 Maps (only `velme/0.6`, D-393–395)

**R-TYP-39** Only under `velme/0.6`, `Map<K, V>` is a source type. `K` is exactly `Text` or `Date`.
`V` may be any source value type, including an optional, domain, record, list or map. A map may itself be a
parameter, result, field, list item or optional. A map cannot be a domain base (`VL0209`). A record domain
may test a map field. Recursion through a value is `VL0208`. Number keys stay inside bodies at every depth.
An unknown key type name remains `VL0201`. A known key type other than Text or Date in a signature
is `VL0204`: “Map keys in a goal's input or result must be Text or Date. Use Text for these numbers, for example `"42"`.”
The IR `Entry` type also stays inside bodies (R-IR-42).

**R-TYP-40** Only under `velme/0.6`, a JSON object represents a map. Every member supplies one entry.
Read Date keys by R-TYP-36 as soon as each key string ends (before reading its value). Count members
including repeats. Check `max_list_size` immediately after accepting each comma, before looking at
what follows, stopping with `VL0606` before examining a key or value (so `{"a":1,}` at limit 1 is
`VL0606`). Earlier fuel or scratch exhaustion wins.
Judge repeated decoded keys only after the closing brace. Later malformed content inside the object
or an excess member thus takes precedence. An invalid key, repeated key within the limit or invalid
value gives `VL0902` on input and `nothing` in `decode_json` (D-402, R-RUN-39). Source repeats
are compile-time `VL0204` before any run limit (R-TYP-43).

**R-TYP-41** Only under `velme/0.6`, maps are in key order at every goal boundary and from source or JSON.
Order Text by Unicode code point (`"Z"` before `"a"`), Date by day. This covers run inputs, bindings, stubs,
source literals (including checks and conditions), `decode_json` results and each goal’s return. Order once per receiving argument, successful decode and
returning result even if already in order (D-403). Make a new value without mutating shared values.
For typed values (receiving arguments and returning results), establish outer key order before ordering
children, visiting fields in declaration order, list items by index, present optionals through their value
and maps by key, and stopping at absent optionals. For `decode_json`, raw JSON Text’s spelling is already
part of the input value, so it produces the same ordered value and charges the same total memory and fuel
once after the text is found valid, without needing that outer-to-child failure walk (R-RUN-04, R-RUN-39).
Recurse through records, domains, lists, optionals and map values
before membership, checks, staged writes or sends, tracing or recording. Wired results, gate joins and
`for` results forward already ordered values. Preserve list order, including `for` and items within each group.

Inside a body, maps built there retain first-insertion order until return (D-219). Return a list of records
to preserve a chosen order. Shuffling JSON object members in typed input changes neither canonical form,
hash, result, trace nor fuel. Raw Text inputs retain their exact spelling, hash and fuel. Only the decoded
values of two such texts need agree.

**R-TYP-42** Only under `velme/0.6`, `==` and `!=` compare entries independent of order at any depth in
checks, examples and bodies, including list `contains`. Equal maps can enumerate differently inside a body.
Walk the left map’s paid index by exact numeric value for canonical Number, day for Date and code
point for Text, independent of insertion order (D-404). Each lookup includes its entry unit (R-RUN-04).
Never merge or substitute on equality. R-IR-34 still governs older files.

**R-TYP-43** Only under `velme/0.6`, `{"USD": 1.05, "GBP": 0.87}` and `{}` are map literals in examples,
call arguments, stubs, checks and conditions. Evaluate executable source pairs left to right, key before value.
Produce R-TYP-41 key-ordered slots using the `map_lit` index. Charge only the builder, with a separate
R-RUN-04 pass only at an actual boundary. Body builders keep first-insertion order (D-403).
Keys are Text literals, read as valid dates when Date keys are expected (R-TYP-37). A repeated
key is `VL0204` before any size error. Use the expected map type as for `[]`. Without one, infer Text keys
and the least common type of the values (R-TYP-26). No common type or an untyped `{}` gives `VL0204`.

### 10.2 Instants (only `velme/0.6`, D-398)

**R-TYP-44** Only under `velme/0.6`, `Instant` is a whole number of milliseconds since
`1970-01-01T00:00:00Z` ignoring leap seconds, inclusive range `0001-01-01T00:00:00.000Z` to
`9999-12-31T23:59:59.999Z`. Native values use exact signed milliseconds, −62135596800000 through
253402300799999. Logical and WASM slots are 16-byte scale-zero Numbers (D-406). It carries no zone. Use it wherever Date is allowed except as a map key.
It cannot be a domain base. Two Instants compare by time with `==`, `!=`, `<`, `<=`, `>` and `>=`.
Arithmetic operators give `VL0206` with R-TYP-21’s hints. There is no `.hour`. No named zones, `Duration`
or `DateTime` are added.

**R-TYP-45** Only under `velme/0.6`, input is an RFC 3339 string with uppercase `T` and `Z` or a numeric
offset (R-BLT-43). Drop fractional digits beyond three, then normalize to UTC. Reject a bare date,
missing offset, lowercase `t` or `z` and second `60`. Invalid JSON values give `VL0902` on run input
and `nothing` in `decode_json`. Emit UTC with exactly three fractional digits and `Z`, including for
`to_text` and hashing. Thus `2026-03-20T16:05:00+02:00` becomes `2026-03-20T14:05:00.000Z`.
Source literals follow R-TYP-37.

## 11. Limits

**R-TYP-24** Runtime value limits — list length, total output bytes — are budget items owned by
[30-execution-vibevm](../runtime/30-execution-vibevm.md); exceeding one is `VL0606 SizeLimitExceeded`. Input decoding
applies the same limits before a goal starts.

**R-TYP-33** A closed set has at most 1 000 members and at most 64 KiB of UTF-8 in total across its decoded
members (sum of their UTF-8 byte lengths, excluding syntax/JSON escaping). Exceeding either declaration limit is
`VL0209`. These are per-set limits; the serialized IR still obeys its separate 1-MiB cap (21 §7).
Domain predicates retain the source expression-depth and execution budgets of R-CHK-11 and R-RUN-25;
runtime values keep R-TYP-24's limits. A domain does not relax any base-type or budget limit. The maximum set
size is distinct from the 16-member generated coverage guarantee.

## 12. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-TYP-01 | `CalculateScore("hello")` where the parameter is `Player` yields `VL0204` "Expected Player, but got Text." |
| AC-TYP-02 | Passing a `Number` to a `Number?` parameter and `nothing` to a `Player?` parameter type-checks; passing `Number?` to `Number` yields `VL0204`. |
| AC-TYP-03 | `List<Number>` passed where `List<Number?>` is expected yields `VL0204`. |
| AC-TYP-04 | `result.jump_height` with `result: Player?` yields `VL0207`; `result is not empty and result.jump_height > 0` type-checks. |
| AC-TYP-05 | `type Node:` with field `next: Node?` yields `VL0208` naming `Node → Node`. |
| AC-TYP-06 | `1 / 0` evaluated at run time yields `VL0602`, in the interpreter and the WASM backend alike. |
| AC-TYP-07 | `0 * -1` renders `0`, and its canonical hash equals that of `0`. |
| AC-TYP-08 | `820` renders without a fraction. |
| AC-TYP-09 | `"b" < "a"` yields `VL0206`; `"a" + "b"` yields `VL0206` with a hint to use `concat`. |
| AC-TYP-10 | Two record values with equal fields compare `==` true; records of two types with identical fields cannot be compared (`VL0206`). |
| AC-TYP-11 | JSON input with an extra field for a record yields `VL0902` naming the field; `null` for a non-nullable field yields `VL0902`. |
| AC-TYP-12 | A record literal missing a nullable field yields `VL0204` listing it. |
| AC-TYP-13 | `players.jump_height` with `players: List<Player>` has type `List<Number>`; `players.length` is the list length. |
| AC-TYP-14 | Output of a `Player` record lists fields in declaration order. |
| AC-TYP-15 | `0.1 + 0.2 == 0.3` is `true`; `to_text(2.50)` is `"2.5"`; `1 / 3` renders `0.3333333333333333333333333333`; JSON input `0.1` round-trips to output `0.1` — interpreter and WASM alike. |
| AC-TYP-16 | JSON input `1e-29` or a number with more than 28 fractional digits yields `VL0902`; a goal parameter written without a type yields `VL0101` whose help names that parameter. |
| AC-TYP-17 | `type Bad: value: Nothing` and a field typed `Nothing?` both yield `VL0204`. |
| AC-TYP-18 | `type Empty:` with no fields yields `VL0101` (R-TYP-16); two fields both named `x` yield `VL0203`; accessing an undeclared field yields `VL0205`. |
| AC-TYP-19 | `type Number: …` (a type reusing a built-in type name) yields `VL0203`; a goal parameter typed `Unknown` yields `VL0201`. |
| AC-TYP-20 | With `a: Player?` and `b: Player?`, `if a is empty or b is empty then 0 else a.score + b.score` type-checks (both narrowed in the `else` branch, R-TYP-22, R-TYP-27); `if a is not empty and b is not empty then a.score + b.score else 0` also type-checks. |
| AC-TYP-21 | For `xs: List<Number>?`, `xs is empty` is `true` for `nothing` and for `[]`, and `false` for `[1]`; `xs is not empty` narrows `xs` to `List<Number>`. For `t: Text?`, `t is empty` is `true` for `nothing` and for `""`. |
| AC-TYP-22 | Text sets, bounded/whole Number domains, Text length domains and a record condition type-check; Number-domain arithmetic returns Number; no exhaustiveness diagnostic is emitted for a partial set comparison (D2). |
| AC-TYP-23 | Each invalid-declaration category in R-TYP-29 yields `VL0209`, including an empty set, duplicate Text, wrong base, non-Boolean condition, two lower bounds and an empty whole/length interval (D2). |
| AC-TYP-24 | `Age` widens to Number, `List<Age?>` to `List<Number?>`, and a record domain to its underlying record; invariant `List<Number>` to `List<Number?>` is still rejected (D2). |
| AC-TYP-25 | Direct distinct-domain source arguments are rejected (`VL0204`); a base-typed source call argument is also rejected with help to declare the producing goal's output as the expected domain. IR direct-expression rejection, node identity and joins are AC-IR-17, AC-IR-20–21 (D2). |
| AC-TYP-26 | The expected-type pass rejects non-member Text, out-of-bound Number, fractional whole and out-of-length Text literals, including nested fields/items/optionals, with `VL0204`, including signed Number literals; valid edges pass (D2). |
| AC-TYP-27 | A closed-set comparison to a non-member Text literal is `VL0204` for both `==`/`!=` and both operand orders; member literals and computed Text comparisons pass (D2). |
| AC-TYP-28 | Domain JSON values and canonical value hashes equal their base values, with no domain tag, including nested records, lists and `null` optionals (D4). |
| AC-TYP-29 | A set of 1 000 members totalling at most 65 536 UTF-8 bytes passes declaration limits; 1 001 members or 65 537 total bytes across multiple members yield `VL0209`. A single 65 536-byte member passes; aggregate IR and runtime budgets still apply (D2). |
| AC-TYP-30 | After simple expected-type checking, a source literal violating a residual Number/Text or cross-field record predicate is `VL0204` with its cause, including nested example/call literals; valid constants pass, value errors reject and budget/internal codes remain unchanged. No call-boundary runtime check is added (R-TYP-31). Tested by D4. |
| AC-TYP-31 | A record-domain constructor in a check/condition has the underlying record type and is not membership-checked there; the same value at an input/output/source-literal position is checked (R-TYP-28). Tested by D2 (typing), D4 (membership). |
| AC-TYP-32 | `type Adult = Person where …`, for a named record `Person`, is `VL0209`; a record domain uses `type Adult where …:` with its own indented fields (R-TYP-28–29). Tested by D2. |
| AC-TYP-33 | A check `- result == OutputFile(path: "out/a.txt", text: "x")` type-checks with no `OutputFile` declared in the file; `type HttpResponse:` declared by the user yields `VL0203` with a rename hint (R-TYP-34). |
| AC-TYP-34 | From `velme/0.4`, declaring `Map` or `Date` yields `VL0203` with a rename hint while declaring `Entry` is legal; under `velme/0.3` a `type Date:` declaration compiles (R-TYP-19, D-237). |
| AC-TYP-35 | Under `velme/0.4`, `Date` inputs compare with `==`, `!=`, `<`, `<=`, `>`, `>=` in checks; `d.year`, `d.month`, `d.day` type as `Number` and `d.hour` is `VL0205`; `d + 1` is `VL0206` with the `add_days` hint, `a - b` on Dates with the `days_between` hint; `d is empty` on a non-optional `Date` is `VL0206`. Under `velme/0.3` an undeclared `Date` is `VL0201` with the "Dates need `language: velme/0.4`" help (R-TYP-35). |
| AC-TYP-36 | `"2026-02-28"` and `"2024-02-29"` decode as Dates and encode back to the same text; `"2026-2-3"`, `"2026-02-30"`, `"2025-02-29"`, `"2026-02-03T00:00:00Z"`, `"0000-12-31"`, `"10000-01-01"`, `" 2026-02-03"` and `20260203` each yield `VL0902` naming the field; `decode_json` gives `nothing` for each; `0001-01-01` and `9999-12-31` round-trip (R-TYP-36). |
| AC-TYP-37 | A Text literal is read as a Date in each position R-TYP-37 lists (example argument and expected value, record field, list item, `given:` stub, call argument, either operand of a check comparison, a `when` condition, `result.dates == ["2026-01-01"]`, `contains(result.dates, "2026-01-01")`); `"2026-02-30"` there is `VL0204` with the month-length reason; `concat("2026", "-03-20")` stays Text; the source key holds the literal as written (R-TYP-37). |
| AC-TYP-38 | `type Workday = Date where …` is `VL0209` with the "not yet" help; `to_number(d)` on a Date is `VL0204`; `minimum([])` and `sort_by([], …)` under `velme/0.4` resolve to the `Number` overload exactly as under 0.3 (R-TYP-38, D-244). |
| AC-TYP-39 | Under `velme/0.6` round-trip `first_name as "First name": Text` through strict I/O and both JSON builtins. Traces and canonical hashes use `First name`. Round-trip `""` and `$serde_json::private::Number` keys beside a 28-place decimal, with every digit (R-TYP-23). |
| AC-TYP-40 | Under `velme/0.6` accept `List<Map<Date, Map<Text, Age?>>?>` and a record domain testing a map field. Widen Age to Number only as R-TYP-30 permits. Reject a map domain base (`VL0209`), recursive value (`VL0208`) and a known invalid key type (`VL0204`). For `Map<Number, Text>` expect “Map keys in a goal's input or result must be Text or Date. Use Text for these numbers, for example `"42"`.” For `Map<Unknown, Text>` expect `VL0201` (R-TYP-02, R-TYP-13, R-TYP-20, R-TYP-39). |
| AC-TYP-41 | Under `velme/0.6` decode `{"2026-01-05":{"USD":1.1664,"GBP":0.8676}}` as nested rates. A bad day, repeated key within the limit, or wrong value gives `VL0902` on input and `nothing` in decode. Any extra member past `max_list_size`, even a repeat, gives `VL0606` (R-TYP-40). |
| AC-TYP-42 | Under `velme/0.6` infer `Map<Text, Number?>` from `{"a":1,"b":nothing}`, accept `{}` when expected, give `VL0204` for an untyped `{}`, duplicate key or `{"2026-02-30":1}` in a Date-keyed position (R-TYP-43). |
| AC-TYP-43 | Under `velme/0.6` enumerate `{"a":1,"Z":2}` as `["Z","a"]` from each source and JSON position, Date keys earliest first. Distinguish raw Text inputs with different spellings even when the decoded maps agree. Preserve first insertion in body builders and item order within groups. Text `<` stays `VL0206` (R-TYP-09, R-TYP-41). |
| AC-TYP-44 | Under `velme/0.6` opposite-insertion maps compare equal even nested in lists and records, in checks, examples, body and list `contains`. A changed value makes `!=` true. Reading both key lists still distinguishes the originals (R-TYP-42). |
| AC-TYP-45 | Under `velme/0.6` reserve `Instant` (`VL0203` on redeclaration), keep an older user type legal, admit both range endpoints and all six comparisons with contextual literals, reject domain base, map key, `.hour` and arithmetic (`VL0206` with hints for arithmetic) (R-TYP-19, R-TYP-21, R-TYP-44). |
| AC-TYP-46 | Under `velme/0.6` `2026-03-20T14:05:00.123456Z` emits `2026-03-20T14:05:00.123Z` and `2026-03-20T14:05:00+02:00` emits `2026-03-20T12:05:00.000Z`. Missing offset, date alone, second 60 and lowercase t/z yield `VL0902`, `nothing` or `VL0204` with a valid example in input, decode or source respectively (R-TYP-37, R-TYP-45). |
