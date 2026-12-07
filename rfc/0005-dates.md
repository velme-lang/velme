# RFC 0005: Dates

- **Status:** accepted 2026-12-07 by the owner, after the architect review (Opus: 6 P1, 9 P2, all folded in); the
  owner answered §10 on 2026-12-07, every recommended option, including Q9 (explicit date patterns).
- **Spec ids touched:**
  - **SPEC.md:** §1 status tags, §4 (Types row: `Date`; Effects row: `today()`), §6 (language version row).
  - **Syntax:** R-SYN-15 (header: `velme/0.4` accepted beside `velme/0.3`), the built-in type names row (`Date`
    reserved from `velme/0.4`), AC-SYN-08 amended.
  - **Types:** §2 catalog (new `Date` row), R-TYP-02 (`Date` no longer excluded; `DateTime`, `Instant`, `Duration`
    still are), R-TYP-21 hints, the operator table (ordering on `Date`), §10 JSON mapping (new row), R-TYP-31
    (a Text literal in a `Date` position), AC-TYP-34 (the `velme/0.4` header lands), new R-TYP-35–38.
  - **Builtins:** new R-BLT-32–39; R-BLT-11 (`sort_by` keys), `minimum`/`maximum`, `to_text`, `encode_json`/
    `decode_json` overloads; §6 effect catalog (`today()`).
  - **IR:** §2.1 (new `{"t":"Date"}` tag), R-IR-33 (Map keys), stage-4 typing of `field`, ordering and literals;
    new R-IR-38.
  - **Check DSL:** R-CHK-03 (cited: the new builtins are check-callable), `.year`/`.month`/`.day` paths.
  - **Synthesis:** R-SYNTH-48 (generator: a `Date` value set, under `velme/0.4` only), R-SYNTH-50/-57 (grammar 5),
    R-SYNTH-68 (Effects section: `today()`), the notation error table, new R-SYNTH-82–84.
  - **Runtime and sandbox:** R-RUN-04 (fuel rows), R-RUN-05 (`today()` counts toward `k`), R-IR-28 (result bytes),
    `runtime/31` R-SBX-04 (ABI read-back), R-SBX-09 and D-184 (new import `effect_today`), differential.
  - **Goals:** R-GOAL-31 (a `today()` stub).
  - **Delivery:** `delivery/50` scope row, `delivery/51`, `language/spec/0.4/` mirror (now with the `velme/0.4`
    header).
  - **Decisions:** Q-18 answered for `Date`, the rest designed and deferred; D-36, D-59, D-85, D-160, D-164, D-185,
    D-203, D-213, D-217 (wording "Date/Duration" → "Dates"), D-221 cited; D-232 extended (§8); new D-236–245.
- **Invalidates locks:** no. `velme/0.3` sources and headerless sources keep their language version, generator and
  every key (§10 Q2), and one feature gate keeps Dates out of everything a 0.3 program reaches (§8); `Date` is an
  addition to the untagged IR and builtins `0.4` under D-232. A 0.3 `notation` request is byte-identical apart from
  the grammar and recipe ids; every `ir-json` request carries the schema's new type-tag member (§5). A regression
  golden pins all of this (§12).

## Summary

A `Date` type for calendar days: a proleptic Gregorian date from 0001-01-01 to 9999-12-31, written and read as
`"YYYY-MM-DD"` in JSON and in source literals, compared with `<` and `==`, read with `d.year`, `d.month`, `d.day`,
and moved with `add_days`, `add_months` (clamping to the month's end) and `days_between`/`months_between`/
`years_between`. `today()` joins the `clock` effect. Bodies spell it the way a model writes Python: `date(y, m, d)`,
`d + timedelta(days=14)`, `(b - a).days`, `d.weekday()`, `date.today()`. It arrives with the `velme/0.4` source header,
which also reserves `Map` (D-221). `Instant`, `DateTime` and `Duration` are designed here so `Date` doesn't box them
in, and built later.

## Motivation

renewals passed P5 only because its plan spelled civil-day arithmetic out: `DateToDay` is an era/146097 formula in a
plan sentence and `ClockDay` divides milliseconds by 86 400 000, two of its eight goals (`examples/probe/
renewals_text`). Every business rule with a calendar in it needs the same: due dates (invoice date + term), ages and
tenures (whole years between dates), billing periods (the same day next month, the month's last day), weekdays
(no deliveries on Sunday), "within the next 14 days". Today each one is a hand-derived formula in a plan, the most
error-prone text a non-coder can be asked to write, and a body the model must get exactly right. Dates are also the
commonest non-text value in the JSON a `fetch` returns.

## Design

### 1. The type (R-TYP-35)

`Date` is a built-in source type, available from `velme/0.4` (§8): one calendar day of the proleptic Gregorian
calendar, from `0001-01-01` to `9999-12-31` (Python's `date` range, RFC 3339's four-digit year; §10 Q5). It has no
time of day and no zone. Its one representation is the day number: days since 1970-01-01, a whole number from
−719 162 to 2 932 896, so interpreter and WASM agree exactly (INV-3).

| Operation | Rule |
|---|---|
| `==`, `!=` | same day |
| `<`, `<=`, `>`, `>=` | earlier/later day (R-TYP-21's table gains `Date, Date`) |
| `d.year`, `d.month`, `d.day` | `Number` (1–9999, 1–12, 1–31); read-only, like a record's fields |
| `+`, `-`, unary `-` | `VL0206`, hint "`add_days(d, n)`" / "`days_between(a, b)`" (notation: §5) |
| `is empty` | `VL0206` like any non-optional value; `Date?` works as every `T?` |

`Date` may be a record field, a list item, optional, a goal input or output, and a `Map` key (R-IR-33: K is base
Number, Text or Date). It can't be the base of a domain in 0.4 (§9).

**R-TYP-36 JSON.** `Date` ↔ a JSON string of exactly `YYYY-MM-DD`: four digits, `-`, two, `-`, two, a real date in
range. Anything else (`"2026-2-3"`, `"2026-02-30"`, `"2026-02-03T00:00:00Z"`, a number) → `VL0902` naming the field;
`decode_json` gives `nothing` instead (D-183). Encoding is the same text. Canonical JSON and hashing use it too.

**R-TYP-37 Literals.** Velme source has no date token. A Text literal in a **source** position whose expected type
is `Date` or `Date?` **is** that date: an example's argument or expected value, a record-literal field, a list item,
a `given:` stub value, a call argument, either operand of `==`/`!=`/`<`… opposite a `Date`-typed expression in a
check, a gate condition (`when`, normalized as checks are, R-ART-23) or a domain condition, an `if` branch whose other
branch is a Date, and the items and fields of list and record literals opposite a `Date`-containing type
(`result.dates == ["2026-01-01"]`). The expected type reaches a builtin argument only after earlier arguments have
fixed its type variable (`contains(result.dates, "2026-01-01")`) and never selects an overload. R-TYP-31's
expected-type pass reads the literal with R-TYP-36's rule and reports a bad one as `VL0204` ("`"2026-02-30"` isn't a
valid Date: February 2026 has 28 days"). Anywhere else a Text stays Text, so `result.due == "2026-03-20"` is a Date
comparison and `concat("2026", "-03-20")` is not a date. In checks, `date(2026, 3, 20)` works too (§2). The source
key keeps the Text-literal node as written. Domain-constraint extraction (D-164) ignores a Date comparison: it is
residual only (and can only occur inside a record domain's condition, §1). **In IR bodies a Text literal is never a
Date** (a `literal` carries its type, R-IR-38); a Text where a Date is expected is `types-15` with the hint
"`date(2026, 3, 20)`". This is the JSON reading the author already sees in `velme run` input and output, applied to
the same literal text.

**R-TYP-38 Domains and generics.** `Date` is not a domain base in 0.4 (`VL0209` with "not yet" help), not a valid
argument to `to_number` or `parse_number`, and not a Number: `minimum`/`maximum`/`sort_by` gain explicit `Date`
overloads (§2) rather than a widening. Where the argument doesn't decide between overloads (`[]`, a `List<Nothing>`), the existing
Number overload is chosen exactly as today, so no accepted artifact changes behaviour (D-232's premise; AC row).

### 2. Builtins (R-BLT-32–38)

All pure, total except the listed errors, fuel 1 (O(1) work) unless shown, callable from checks and IR (R-BLT-02),
added to builtins `0.4` under D-232. "Out of range" means outside R-TYP-35's range: `VL0602` "the date would be
before 0001-01-01" / "after 9999-12-31".

| Name | Signature | Behaviour / errors |
|---|---|---|
| `date` | `(year: Number, month: Number, day: Number) -> Date` | R-BLT-32: whole numbers forming a real date, else `VL0602` ("2026-02-30 isn't a date: February 2026 has 28 days") |
| `parse_date` | `(Text) -> Date?` | R-BLT-33: trims as `trim`, then R-TYP-36's exact form, else `nothing`; fuel `1 + b(input)` |
| `parse_date` | `(text: Text, pattern: Text) -> Date?` (second overload) | R-BLT-39: the date in `pattern`'s layout, else `nothing`; fuel `1 + b(text) + b(pattern)` |
| `format_date` | `(Date, pattern: Text) -> Text` | R-BLT-39; fuel `1 + b(pattern) + b(output)` |
| `to_text` | `(Date) -> Text` (new overload) | `"YYYY-MM-DD"`; fuel `1 + b(output)` = 2 |
| `add_days` | `(Date, days: Number) -> Date` | whole `days` (else `VL0602`); out of range → `VL0602` |
| `add_months` | `(Date, months: Number) -> Date` | R-BLT-34: whole `months`; the day clamps to the target month's length |
| `add_years` | `(Date, years: Number) -> Date` | `add_months(d, 12 × years)`, so 2024-02-29 + 1 year is 2025-02-28 |
| `days_between` | `(from: Date, to: Date) -> Number` | `to − from` in days, negative when `to` is earlier |
| `months_between` | `(from: Date, to: Date) -> Number` | R-BLT-35: whole months, truncated toward zero |
| `years_between` | `(from: Date, to: Date) -> Number` | `months_between` ÷ 12, truncated toward zero: an age |
| `weekday` | `(Date) -> Number` | R-BLT-36: Monday 0 … Sunday 6 (Python's `date.weekday()`) |
| `end_of_month` | `(Date) -> Date` | the last day of `d`'s month |
| `minimum`, `maximum` | `(List<Date>) -> Date?` (new overloads) | earliest/latest; `nothing` for `[]`; fuel `1 + n` |
| `sort_by` | key lambda may return `Date` (R-BLT-11 amended) | compared as day numbers; stable; same fuel formula |
| `encode_json`, `decode_json` | (unchanged signatures) | R-TYP-36's text for `Date` values and fields |

**Argument order of errors (R-BLT-32–35).** Each argument is checked for being whole first, then the result for
range. `date(y, m, d)` checks year (1–9999), then month (1–12), then day (1 to the month's length), each with its own
message. A whole argument too large for any result (`add_days(d, 10^20)`, `add_years(d, 10^27)`, where `12 × years`
would leave the Number range) is the range error chosen by its sign, computed without overflow (compare against the
range's span first). `parse_date` accepts ASCII digits only and charges fuel on the untrimmed input.

**R-BLT-34** `add_months(d, n)`: `t = 12 × year + (month − 1) + n`, `year' = floor(t / 12)`, `month' = t mod 12 + 1`
(non-negative mod); the year is range-checked **before** clamping; then `day' = min(day, length of month')`.
So 2026-01-31 + 1 → 2026-02-28, 2024-01-31 + 1 → 2024-02-29, 2026-03-31 − 1 → 2026-02-28. Clamping is what Java
`plusMonths`, .NET `AddMonths`, PostgreSQL `+ interval '1 month'` and dateutil's `relativedelta` do (§10 Q4).
Consequently `add_months(add_months(d, 1), -1)` may differ from `d`, and the AC rows say so.

**R-BLT-35** `months_between(a, b)` = `(b.year × 12 + b.month) − (a.year × 12 + a.month)`, then moved one toward zero
when the day hasn't been reached: minus 1 if the total is positive and `b.day < a.day`, plus 1 if negative and
`b.day > a.day` (Java's `ChronoUnit.MONTHS.between`). So 2026-01-31 → 2026-02-28 is 0 months, 2000-02-29 →
2001-02-28 is 11 months and `years_between` gives 0 (the birthday is reached on 1 March, §10 Q8), → 2001-03-01 is
1 year. `months_between(d, add_months(d, 1))` is 0 at 2026-01-31 (clamped to the 28th), an AC row of its own. The AC
rows pin month ends, Feb 29 and both signs.

**R-BLT-36** `weekday(d)` = `(day_number + 3) mod 7` with a non-negative mod (1970-01-01 was a Thursday, 3). Python's
`isoweekday()` is `weekday(d) + 1` (§5 hint).

**R-BLT-37** The calendar arithmetic is the integer civil-from-days / days-from-civil algorithm (Hinnant), specified
by its results: the day number of every date in range, so both backends test the round trip over all 3 652 059 days
(a unit test per backend, not a golden).

**R-BLT-38** `today()` (§3) is the UTC calendar date of the run's single clock reading: `floor(now_ms / 86 400 000)`
as a day number. A clock reading before 0001-01-01 or after 9999-12-31 is `VL0608`.

**R-BLT-39 Patterns (§10 Q9).** The type's own format stays fixed (`YYYY-MM-DD` in JSON, literals, `to_text`,
hashing); other layouts are read and written only with an explicit pattern, never guessed (`03/04/2026` is a
different day in different countries, P-3). A pattern is a Text of at most 64 bytes made of directives, Python's
`strftime` spelling, and literal characters:

| Directive | `format_date` | `parse_date` |
|---|---|---|
| `%Y` | four-digit year, zero-padded | exactly four ASCII digits |
| `%m`, `%d` | two digits, zero-padded | one or two ASCII digits; exactly two when the next pattern item is another directive |
| `%-m`, `%-d` | no padding | as `%m`, `%d` |
| `%%` | `%` | a literal `%` |

Any other character is literal and must match exactly (case-sensitive). Any other `%` sequence (`%b`, `%A`, `%H`,
`%y`, a trailing `%`) is invalid. `parse_date` trims the text as `trim` does, then needs the whole text to match a
pattern holding `%Y`, a month and a day directive exactly once each, and a real date in range; anything else is
`nothing`. `format_date` may use any directives any number of times (`"%d.%m.%Y"`, `"%Y%m%d"`, `"%Y"`). The pattern
must be a Text `literal` in IR (stage 4 `VL0402`, help listing the directives) and a literal in checks, so an invalid
pattern is a build error, never a run-time one. Examples: `parse_date("20/3/2026", "%d/%m/%Y")` is 2026-03-20,
`parse_date("2026-03-20", "%d/%m/%Y")` is `nothing`, `format_date(d, "%-d.%-m.%Y")` gives `"20.3.2026"`.

Not added (§9): month and day names (`%b`, `%A`: language tables invite locale demands), two-digit years, business-day
calendars, ISO weeks, time of day, guessing a layout.

### 3. Effect operation (`language/14` §6)

| Capability | Operation | Result | Notes |
|---|---|---|---|
| `clock` | `today()` | `Date` | R-BLT-38; derived from the same once-per-run reading as `now_ms()`, so the two always agree in a run, a recording and a replay. |

`today()` is a handler operation exactly like `now_ms()`: the `clock` grant check, one step of the ordinal `k`
(R-RUN-05), 0 result bytes (R-IR-28 lists it beside `now_ms`), and no per-call event (R-RUN-37: clock and random have
none), so the recording and trace formats don't change. WASM reaches it through a new import `effect_today` mapped to
`clock` (an R-SBX-09 and D-184 amendment, the sandbox change reviewed at P6d3); a module converting `now_ms` in its
own code would bypass a `today()` stub. In a generated case it derives from the drawn `now_ms` (stream key
`op:"now_ms"`, D-203), so no new stream exists.

**Stubs (R-GOAL-31).** `today() == "2026-03-20"` stubs it by R-TYP-37. A `now_ms()` stub alone also answers
`today()` by derivation; a `today()` stub alone does not answer `now_ms()` (`VL0505` as today). An example stubbing
both must make them agree (R-BLT-38): checked after R-GOAL-31's duplicate check, reported as `VL0204` at the later
stub ("`today()` is 2026-03-20 but `now_ms()` says 2026-03-21").

### 4. IR, interpreter and WASM

**IR (R-IR-38).** A new annotation and signature type tag `{"t":"Date"}`, allowed everywhere `Number` is (signature,
`types` fields, `literal.type`, `list.of`, `decode.as`, Map key). A `literal` of type Date has a JSON string value
valid under R-TYP-36 (stage 4 `VL0402` otherwise). Stage 4 types `field` with a Date receiver and name `year`,
`month` or `day` as Number (any other name `VL0402`, help listing the three); `lt`/`le`/`gt`/`ge` on two Dates; `eq`/
`ne` on two Dates (same type, never a Date against a Number); `add`/`sub`/`neg` on Date rejected with R-TYP-21's
hints. Under a `velme/0.3` goal the tag, every Date builtin and overload and `today()` are `VL0402` ("Dates need
`language: velme/0.4`"), by §8's gate. No new node kind. Schema change: one enum
member in the type tag, an addition to the untagged IR `0.4` (D-232). The committed IR, signature and request
schemas are re-blessed.

**Interpreter.** `Value::Date(i32)` holding the day number; R-BLT-37's two conversion functions; JSON and canonical
encoding per R-TYP-36.

**WASM (INV-3, D-184).** `Date` is erased to an integer Number holding the day number, as a Domain is erased to its
base: equality, ordering, `sort_by` keys and Map keys (insertion-ordered, R-IR-33) reuse the Number paths unchanged.
`field` on a Date, the builtins, `to_text(Date)` (`velme.to_text` stays Number-only), JSON encoding and `decode` are
emitted code working on the integer, not host imports; `today()` is the one new import (§3). `field` on a Date costs
the node's 1 fuel and nothing else. The ABI read-back of a Date slot is type-directed and checks scale 0 and the
day-number range, else `VL0607` (R-SBX-04). Output bytes are measured host-side on canonical JSON, so erasure is
invisible there. Fuel and errors are charged at the interpreter's points. Differential cases: every builtin at month ends, Feb 29, the range ends and both signs; the
generated differential and the typed valid-IR generator gain Date values and calls.

**Fuel and memory (R-RUN-04).** Every new builtin is 1 except `parse_date` (`1 + b(input)`), `to_text` (2),
`minimum`/`maximum` (`1 + n`). A Date occupies a Number's memory (D-89). No new diagnostic code.

### 5. Notation (grammar 5) and prompt

| Notation (Python) | IR |
|---|---|
| `date(y, m, d)` | `date` |
| `d.year`, `d.month`, `d.day` | `field` (typed by the validator, R-IR-38) |
| `d.weekday()` | `weekday(d)` |
| `d + timedelta(days=n)`, `d - timedelta(days=n)` | `add_days(d, n)`, `add_days(d, -n)` |
| `timedelta(weeks=w)` in the same places | `add_days(d, 7 * w)` (a `mul` node) |
| `d + relativedelta(months=n)`, `years=n` (and `-`) | `add_months(d, ±n)`, `add_years(d, ±n)` |
| `(b - a).days` | `days_between(a, b)` |
| `date.today()` | `today()` (the goal must declare `clock`, as for `now_ms()`) |
| `datetime.strptime(s, "P").date()`, `date.strptime`-like spellings with a literal pattern | `parse_date(s, "P")` (optional result, hint `unwrap_or`) |
| `d.strftime("P")`, `f"{d:P}"` with a literal pattern | `format_date(d, "P")` |
| `str(e)` (any type), `d.isoformat()`, `f"{d}"` | `to_text(e)`; the validator picks the overload (a Boolean has none: `types-15`, as an f-string piece today) |
| `parse_date(s)`, `add_months`, `months_between`, `years_between`, `end_of_month`, `days_between`, `add_days` | the builtins by name |
| `min(xs)`, `max(xs)` with **one** argument (new; today `notation-10`) | `minimum`, `maximum`: an optional result, hint "`unwrap_or(min(xs), …)`"; two or more arguments stay `notation-10` |
| `sorted(ds)` on a Date list (D-59 extended), `sorted(xs, key=lambda x: x.due)` | `sort_by` with the identity or given key; the validator picks the Date key |

**R-SYNTH-82 Grammar.** The `timedelta(…)`/`relativedelta(…)` forms are recognised **only** as the right operand of a
binary `+` or `-` and take exactly one keyword argument from `days`, `weeks` (timedelta) or `months`, `years`
(relativedelta); the lowering is syntactic, and the validator judges the left operand's type (a Number left operand
is `types-15`, "`add_days` takes a Date"). `(a - b).days` is recognised only on a parenthesised binary `-` whose right
operand is **not** a `timedelta`/`relativedelta` form; in `(d - timedelta(days=1)).days` the timedelta wins and
`.days` is then a `field` the validator rejects on a Date. `date.today()` lowers to `today()` only when `date` is not
a bound name (input, local, parameter); otherwise it is a method call on that value and rejected as today. `date`
and `Date` in a list or `def` annotation mean the Date type (under `velme/0.4`; a 0.3 goal never sees Dates).
`.year`, `.month`, `.day` are ordinary attribute reads that already lower to `field`. Every other use of `timedelta`,
`relativedelta`, `datetime` or `date.` is a hint (below). `days`, `weeks`, `months`, `years` keyword names are new
only inside those two calls.

**Hints (R-SYNTH-83).** `date.fromisoformat(s)`, `datetime.strptime(s, …)`, `datetime.fromisoformat(s)` → "`parse_date(s)`
gives a Date or None: `unwrap_or(parse_date(s), …)`". `datetime.now()`, `datetime.utcnow()`, `time.time()` → "`today()`
for the date, `now_ms()` for the clock" (each needs `clock`). `timedelta(hours=…)`, `.hour`, `.minute`, `datetime(…)`
→ "a Date has no time of day". `d.isoweekday()` → "`weekday(d) + 1`". `d.replace(day=1)` → "`date(d.year, d.month,
1)`". A `strftime`/`strptime` pattern that isn't a string literal, or uses a directive outside R-BLT-39 →
"patterns take `%Y`, `%m`, `%d`, `%-m`, `%-d` in a literal; month names and times aren't in Velme".
`datetime.strptime(s, P)` without `.date()` → "add `.date()`: a Date has no time of day".
`calendar.monthrange(y, m)` → "`end_of_month(date(y, m, 1)).day`". `relativedelta(day=31)` → "`end_of_month(d)`".
`relativedelta(b, a).years`/`.months` → "`years_between(a, b)`" / "`months_between(a, b)`". Positional
`timedelta(7)` → "`timedelta(days=7)`". `b - a > timedelta(days=14)` (a timedelta outside `+`/`-` on a Date) →
"`days_between(a, b) > 14`". A timestamp text (`"2026-03-20T10:00:00Z"`) → "`parse_date(s.split(\"T\")[0])`". A bare `d1 - d2` on Dates (validator, `sub`) →
"`(d1 - d2).days` or `days_between(d2, d1)`". A `def` named like a new builtin (`date`, `parse_date`, `add_days`,
`add_months`, `add_years`, `days_between`, `months_between`, `years_between`, `weekday`, `end_of_month`, `today`) is
`notation-6` (R-SYNTH-70), a grammar-5 break no committed recording has.

**Prompt and token cost (R-SYNTH-84).** The Date block is rendered **after** the cache breakpoint, in the per-goal
part of the request, never inside the shared prefix that AC-SYNTH-25 holds byte-identical up to the end of the
allowed builtins; so the cached prefix doesn't split. It appears only in a `velme/0.4` request whose goal's signature
or reachable types mention `Date` (the full block), or whose goal declares `clock` (just the `today()` row, in the
Effects section beside `now_ms()`, R-SYNTH-68). Every other `notation` request, and every `velme/0.3` request, is
byte-identical to grammar 4's apart from the grammar and recipe ids (§12's golden). The lines: a Types line "`Date`: a calendar day, `\"YYYY-MM-DD\"` in JSON;
`d.year`, `d.month`, `d.day`; compare with `<` and `==`", and one reference line for the arithmetic
("`d + timedelta(days=n)`, `(b - a).days`, `add_months(d, n)` clamps to the month end, `years_between(a, b)` for an
age, `d.weekday()` is 0 for Monday"), plus the four signatures `date`, `parse_date`, `end_of_month`,
`months_between` (architect count: ~400 B) and the pattern line (`parse_date(s, "%d/%m/%Y")`, `format_date`, `d.strftime`, ~30–40
tokens). Estimate **~130–170 input tokens on a Date `notation` request (+~20 for
the `today()` row), 0 on any other `notation` request**; `ir-json` Date requests ~150–180, and **every** `ir-json`
request grows by the schema's new type-tag member (measured). Measured on complete serialized requests in P6d2, and
AC-SYNTH-55's bound is raised by the measured amount for a Date request only.

### 6. Generated inputs (R-SYNTH-48)

Under `velme/0.4` only (the generator is frozen per `language_version`, so `velme/0.3` draws are untouched), `Date`
gets a boundary set {1970-01-01, 2000-02-29, 2024-02-29, 2026-01-31, 2026-02-28, 2026-12-31, 1900-01-01,
2100-12-31}, a small set {1970-01-01, 2024-02-29, 2026-12-31} for pairwise rows, and random draws uniform over
1900-01-01–2100-12-31 by day number. The range ends (0001-01-01, 9999-12-31) are **not** drawn: a `VL0602` on a
generated case fails the attempt, so they would fail nearly every `add_days(issued, term)` goal, as Number's boundary
set stops at ±1 000 000 rather than its limits. They are covered by AC and differential rows. `today()` in a
generated case derives from the drawn `now_ms`, whose range is unchanged.

### 7. Checks

`.year`, `.month`, `.day` are check paths on a Date; the comparison operators, the new builtins and R-TYP-37's
literals work as in bodies: `result.due == add_days(input.issued, input.term)`, `years_between(person.born,
input.today) >= 18`, `every r in result: r.renews >= input.today`.

### 8. Header `velme/0.4` (D-217, D-221)

`velme/0.4` is accepted beside `velme/0.3`; no header still means 0.3 (§10 Q2). **One feature gate** (D-237), a
table keyed by `language_version`, is consulted by sema, check, the validator, the prompt catalog and the generator,
so a 0.3 program can't reach a Date in source, IR, prompt or draws. Under `velme/0.4`: `Date` and `Map` are reserved
built-in type names (`VL0203` with a rename hint on a declaration; AC-TYP-34 lands), and the `Date` type, builtins,
overloads, `today()`, prompt block and generator value sets exist. Under `velme/0.3` none of that exists: a 0.3
program with its own `type Date:` keeps compiling and keeps its lock; an undeclared `Date` is `VL0201` with the help
"Dates need `language: velme/0.4`"; a 0.3 check calling `add_days` is `VL0204` with the same help; Date IR in a 0.3
goal is `VL0402` (§4); a 0.3 goal declaring `clock` gets no `today()` row (renewals and renewals_text keep their
requests). The header enters `contract_key` as today (R-ART-23), so moving a program to `velme/0.4` re-keys every goal
and needs a paid rebuild; the help says so. `velme/0.1` and `velme/0.2` keep `VL0106` with help pointing to
`velme/0.4`. The `velme new` template and the examples written in P6d4 use `velme/0.4`; existing examples keep their
header.

**D-232 extended.** Until the `0.4.0-alpha.1` tag, language `0.4` and its generator are untagged like IR and builtins
`0.4`: the Date value sets may still change without a new `language_version` (R-SYNTH-48), freezing at the tag. An
overload added under D-232 resolves an argument that doesn't decide it to the existing overload (R-TYP-38).

### 9. Deferred, and the rest of Q-18 designed

- **`Instant`** (a UTC point in time): milliseconds since the epoch as one exact integer (the clock's precision);
  JSON RFC 3339 text with `Z` or a fixed numeric offset on input, always `Z` with milliseconds on output; no leap
  seconds (Unix time). `date_of(i)` = UTC date; a fixed-offset date (`date_of(i, "+07:00")`) needs no tz database.
- **`Duration`**: an exact whole number of milliseconds, JSON a number of milliseconds (not ISO 8601 `PT…`, whose
  months and years aren't fixed lengths). `Instant ± Duration`, `Instant − Instant`. Date arithmetic stays in days
  and months (§2), never through `Duration`, since a calendar month has no fixed length.
- **`DateTime`** (civil date and time, no zone): only if a program needs it; most inputs are either a day or an
  instant.
- **Named zones** (`Europe/Riga`) stay out: a tz database version changes results, so it would have to be pinned in
  the lock and in `signature` (runtime/32 §2).
- **Budget units** stay as they are: `Duration` won't replace `language/10` UNIT.
- Also out: `Date` domains (`type Workday = Date where weekday(it) < 5`), month and day names in patterns,
  two-digit years, layout guessing, business calendars, ISO weeks, Text index/slice (RFC 0004 §8 listed Dates as a reason; with
  `parse_date` and `.year`/`.month` it no longer is).

### 10. Questions for the owner (answer once)

**Answered 2026-12-07:** 1 `Date` now, the rest designed and deferred; 2 both headers, no header stays 0.3; 3 Text
literals by expected type; 4 clamp; 5 0001–9999; 6 Monday 0; 7 `renewals_date` + `invoice_due`; 8 Mar 1 (Java);
9 explicit numeric patterns now (R-BLT-39).

1. **Scope:** `Date` now with `Instant`/`Duration`/`DateTime` designed and deferred (§9; recommended: renewals,
   ages, due dates and billing periods need days and months only, and the prompt grows only for Date goals), or
   `Date` + `Instant` + `Duration` now (two more types, ~3 more slices, timestamps from `fetch` JSON usable)?
2. **Header:** accept `velme/0.3` and `velme/0.4`, no header stays 0.3, `Date` only under 0.4 (recommended: no lock,
   generator draw or headerless program changes); or `velme/0.4` only, `velme/0.3` → `VL0106` with migration help
   as D-160/D-185 did (every committed lock, fixture and snapshot re-blessed; 78 headerless and 77 `velme/0.3`
   sources in the tree); or both accepted with no header meaning 0.4 (headerless locks re-keyed)? Under the
   recommendation a beginner who omits the header never gets Dates (P-2); the RFC proposes revisiting "no header
   means" at the next release that re-keys anyway, as a new Q.
3. **Literals:** a Text literal in a `Date` position is that date, checked statically (recommended: the JSON text the
   author sees in `run` I/O), or only `date(2026, 3, 20)` in examples and checks (no expected-type reading, longer
   examples)?
4. **Month arithmetic on short months:** clamp to the month's end (recommended: Java, .NET, PostgreSQL, dateutil), or
   fail with `VL0602` (Python's `date.replace` behaviour)?
5. **Range:** 0001-01-01 to 9999-12-31 (recommended: Python's `date`, RFC 3339), or a wider range with signed or
   five-digit years (ISO 8601 expanded form, no Python equivalent)?
6. **Weekday numbering:** Monday 0 … Sunday 6, Python's `weekday()` (recommended: what the model writes), or ISO
   Monday 1 … Sunday 7?
7. **Measurement programs:** a 0.4 copy of renewals (`renewals_date`, `DateToDay` and `ClockDay` gone, goals 8 → 6)
   plus one new probe, `invoice_due` (due date = issue date + term days, overdue days, "same day next month" for
   monthly plans, ages for a discount rule), with hand-written committed locks and a live run (recommended), or
   renewals only?
8. **Leap-day birthdays:** someone born 2000-02-29 turns one on 2001-03-01, Java's `ChronoUnit` rule (recommended:
   one rule for months and years, no special case), or on 2001-02-28 (the UK and some other legal conventions)?
9. **Other layouts:** keep `YYYY-MM-DD` fixed for the type and add explicit-pattern `parse_date(s, pattern)` and
   `format_date(d, pattern)` with numeric `strftime` directives (recommended: CSV exports use `DD/MM/YYYY`, the model
   already writes `strptime`/`strftime`, never guessed), or ISO only?

### 11. Alternatives and drawbacks

- **Dates as Text with helper builtins** (`add_days("2026-03-20", 14)`): no new type, but every builtin must parse and
  can fail on any Text, ordering of Text stays unavailable, and JSON can't reject a bad date at the boundary (P-3).
- **Dates as day Numbers** (renewals' approach): arithmetic for free, but `d + 1` and `d * 2` type-check, output needs
  a render goal, and nothing stops passing a price as a date.
- **A `Duration` for date differences** (`(b - a)` returning a Duration with `.days`): mirrors Python exactly but adds
  a type whose only use in 0.4 is `.days`; the notation keeps Python's spelling by lowering `(b - a).days`
  syntactically, and `Duration` is left free for the millisecond type of §9.
- **Fail on short months** (§10 Q4): surprises a billing rule on the 31st five months a year.
- **Drawbacks:** another reserved name under 0.4; a new WASM import; a syntactic `(b - a).days` pattern that a model may write as
  `delta = b - a` then `delta.days` (a hint covers it: `sub` on Dates names `days_between`); a second header version
  to keep working; `add_months` isn't invertible.

## Effect on invariants

- **INV-1:** unchanged; every form lowers to catalog calls, `field` or `binary` nodes the validator types.
- **INV-2:** checks gain pure deterministic functions and one literal reading.
- **INV-3:** one integer representation, one algorithm specified by its results and tested over every day in range
  on both backends; `today()` derives from the existing recorded clock reading; no zone or tz database.
- **INV-4:** `today()` is a `clock` operation; no new capability, no ambient clock (Q-14).
- **INV-5:** every builtin is O(1) except `parse_date` and `minimum`/`maximum`, metered by size.
- **INV-6–10:** untouched (no call, provider, artifact-format, crate or code change; the header is already in the
  artifact).

## Decisions to record

- **D-236** `Date`: proleptic Gregorian day, 0001-01-01–9999-12-31, one day-number representation, JSON and source
  literal `"YYYY-MM-DD"` read by expected type; no time, no zone.
- **D-237** `velme/0.4` accepted beside `velme/0.3`; no header means 0.3. Language features are gated by one
  `language_version` table consulted by sema, check, validator, prompt catalog and generator: a 0.3 program can't
  reach a Date in source, IR, prompt or draws, and the `Map` reservation exists only under 0.4.
- **D-238** `add_months`/`add_years` clamp to the month end; `months_between`/`years_between` follow Java's
  `ChronoUnit` rule.
- **D-239** `weekday` is Python's, Monday 0.
- **D-240** `today()` is a `clock` operation derived from the run's single reading, UTC.
- **D-241** Notation grammar 5: `timedelta`/`relativedelta` as `+`/`-` operands and `(b - a).days` lower
  syntactically; Date prompt lines only in requests that use `Date` or `clock`.
- **D-242** `Instant` (ms, UTC, RFC 3339), `Duration` (ms) and `DateTime` designed and deferred; no named zones;
  budget units unchanged. Q-18 closes for `Date`; a new Q tracks the rest.
- **D-243** Date generator value sets under `velme/0.4` only, range ends excluded (R-SYNTH-48).
- **D-244** D-232 extends to language `0.4` and its generator until the tag; an added overload resolves an argument
  that doesn't decide it (`[]`) to the existing overload. A Text literal is a Date only in source positions, never in
  IR bodies. `str(e)` lowers to `to_text(e)` for every type.
- **D-245** Date patterns: `parse_date(s, pattern)` and `format_date(d, pattern)` with `%Y %m %d %-m %-d %%` and
  literal characters, pattern a literal; the type's own format stays `YYYY-MM-DD`; no names, no guessing.

## 12. Slices

New AC rows from the current maxima: AC-TYP-35+, BLT-46+, IR-38+, SYNTH-112+, RUN-55+, SBX-35+, QA-15+, SYN-27+,
GOAL-39+.

| Slice | Scope | Tier |
|---|---|---|
| P6d0 | Spec edits only: this RFC's rules and AC rows in `SPEC.md`, `language/10–14`, `compiler/21–22`, `runtime/30–31`, `delivery/50–51`, D-236–243, Q-18, and the `language/spec/0.4/` mirror. | Opus · high (orchestrator) |
| P6d1a | Header `velme/0.4`, the `language_version` feature gate (D-237), reservations (AC-TYP-34), `Date` in sema, JSON I/O, R-TYP-37 literals in examples, checks, gate conditions and `given:`, check DSL paths, the 0.3-stability golden (a 0.3 project's `contract_key`, request bytes apart from grammar/recipe ids, and generated inputs unchanged) (~7). Contract review (JSON/literal format) before commit. | Opus · high |
| P6d1b | IR type tag and schemas (contract review before commit), validator stage 4 incl. the 0.3 rejection and pattern literals, catalog and interpreter builtins with R-BLT-32–39's error order, the overload golden (`minimum([])` keeps the Number overload), `today()` handler and stubs, generator value sets (~7). | Opus · high |
| P6d2 | Notation grammar 5: §5's forms incl. `min`/`max`/`sorted`/`str` and `strptime`/`strftime` rows, ambiguity rules, hints, `notation-6` names, Date block after the cache breakpoint, recipe id, token AC (`notation` and `ir-json`), fuzz (~8). | Sonnet · high, then Opus review |
| P6d3 | WASM: Date erasure, ABI read-back, `field`, every builtin as emitted code with fuel/error parity, JSON, `effect_today` import (R-SBX-09 amendment, sandbox review), the all-days round trip, differential, generated and fuzz cases (~7). | Opus · high |
| P6d4 | Measurement (§10 Q7): `renewals_date` and `invoice_due` with hand-written committed locks, the live run and report (~4). | Sonnet · medium (orchestrator runs the live builds) |

Model line: language semantics (a new type, header version, notation) and a sandbox import → architect review at
the gate, plus contract reviews at P6d1a (JSON/literal format) and P6d1b (IR schema).
