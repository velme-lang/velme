# RFC 0011: API-shaped data

- **Status:** accepted 2026-12-29 by the owner, every recommended answer (D-390–D-401 and D-402–D-409). Architect pre-read 2026-12-29:
  7 P1, 2 P2, 1 P3, folded in except as noted in §2 Metering and §6. Re-review the same day: 3 P1, 4 P2, 2 P3, folded
  in. The later clarification in D-402 changes the order of map decode failures.
- **Spec ids touched:**
  - **Syntax:** R-SYN-05–07, R-SYN-15, R-SYN-17, `language/10` §2.1–2.2 and §4, new R-SYN-29–32.
  - **Types:** R-TYP-02, R-TYP-09, R-TYP-13, R-TYP-19–21, R-TYP-23, R-TYP-37, §10, new R-TYP-39–45.
  - **Checks and builtins:** R-CHK-03, R-BLT-09, R-BLT-13–15, R-BLT-18, R-BLT-22, R-BLT-39 (cited), new R-BLT-40–48.
  - **IR and synthesis:** R-IR-20, R-IR-22, R-IR-26, R-IR-33–34, R-IR-38 (cited), new R-IR-40–44; `compiler/22` §7,
    R-SYNTH-75, R-SYNTH-79, R-SYNTH-84, new R-SYNTH-90–93.
  - **Runtime and hosts:** R-RUN-04, R-RUN-26, R-RUN-28–30, R-RUN-33, R-RUN-38–39, R-ART-23, R-ART-26; `runtime/31`
    §3; `runtime/33`; R-WEB-17.
  - **Decisions:** D-4, D-24, D-184, D-213, D-215, D-220, D-232, D-237, D-242, D-281 and D-384 cited; new D-390–D-401 and D-402–D-409.
    Answers Q-24, Q-42 (for `Instant`) and Q-50.
- **Invalidates locks:** no. Everything here needs the header `language: velme/0.6`; every other file keeps its IR,
  builtins, prompt and keys.

## Summary

Under `velme/0.6` a program can describe the JSON that real services send:

1. a field may be called `type`, `result` or any other Velme word, and may stand for a JSON key that isn't a Velme name;
2. an object whose keys are data, such as exchange rates by currency, is a `Map<Text, V>` or `Map<Date, V>`;
3. an optional field that is absent from the JSON is `nothing`, so it no longer sinks the whole record;
4. a timestamp is an `Instant`;
5. a Text can be written in single quotes, so JSON in an example needs no backslashes.

It also carries RFC 0010 part 2 (index and slice on Text), which was accepted and waits for this header. Tagged unions
are not added: §6 says what covers their API uses, two small builtins for mixed lists included.

## Motivation

`decode_json` reads a body into a record only when every key is a Velme name, every declared field is present and every
key is known in advance. Three public APIs, looked at on 2026-12-29, break each of those:

| Source | Shape | Today |
|---|---|---|
| Exchange rates over a period (Frankfurter) | `{"rates": {"2026-01-05": {"USD": 1.1664, "GBP": 0.8676}}}` | keys are data: no type fits |
| Payment events (Stripe's OpenAPI file) | `type` names the event; 4 of `event`'s 11 fields and dozens of `invoice`'s 79 aren't required; `created` is Unix seconds; `metadata` is an object with any keys | `type` can only be ignored (Q-24); one absent field gives `nothing` for the event; no time type; no type for `metadata` |
| Issues (GitHub REST) | `created_at` is `2026-12-29T00:32:08Z`; a `type` field; reactions keyed `+1` and `-1` | times are Text that can't be compared or subtracted; `type` unreadable; `+1` can't be named |

Exports made for people add a fourth: spreadsheet and form tools use column titles as keys (`"First name"`, `"Due date"`).

What each part unblocks, most first:

| Part | Programs it unblocks |
|---|---|
| Absent optional fields (§3) | almost any `fetch` that reads more than a few always-present fields; every payment or shop event |
| Words as field names, JSON keys (§1) | event rules (`type`), APIs that wrap answers in `result`, form and spreadsheet exports |
| Maps in signatures (§2) | rates, prices by SKU, stock by location, metadata, counts by day; also totals returned as a map |
| `Instant` (§4) | stale issues, "older than 24 hours", booking reminders, daily digests |
| Single-quoted Text (§1) | none new, but every `fetch` example gets readable |

The audience is both: a non-coder with a rate alert or a form export, and a professional with event rules.

A complete example, impossible today for four separate reasons:

```text
language: velme/0.6

type Payment:
    amount: Number
    currency: Text
    receipt_email: Text?
    metadata: Map<Text, Text>

type PaymentData:
    object: Payment

type PaymentEvent:
    type: Text
    created: Number
    data: PaymentData

type Notice:
    order: Text
    at: Instant
    text: Text

goal ReadPayment(body: Text) -> PaymentEvent?:
    plan: "Decode the body as a PaymentEvent; nothing if it isn't one."
    examples:
        - ReadPayment('{"type": "charge.succeeded", "created": 1767225600, "data": {"object": {"amount": 1250, "currency": "eur", "metadata": {"order": "A-17"}}}}') == PaymentEvent(type: "charge.succeeded", created: 1767225600, data: PaymentData(object: Payment(amount: 1250, currency: "eur", receipt_email: nothing, metadata: {"order": "A-17"})))
        - ReadPayment("<html>maintenance</html>") == nothing

goal PaymentNotice(body: Text) -> Notice?:
    call:
        event = ReadPayment(body)
    plan: |
        Nothing unless there is an event, its type is "charge.succeeded" and its metadata has an "order". The time is
        from_unix(created). The text is to_fixed(amount / 100, 2), a space and the currency in capitals.
    examples:
        - PaymentNotice('{"type": "charge.succeeded", "created": 1767225600, "data": {"object": {"amount": 1250, "currency": "eur", "metadata": {"order": "A-17"}}}}') == Notice(order: "A-17", at: "2026-01-01T00:00:00Z", text: "12.50 EUR")
        - PaymentNotice('{"type": "charge.failed", "created": 1767225600, "data": {"object": {"amount": 1250, "currency": "eur", "metadata": {}}}}') == nothing
```

Decoding stays in a child goal, since a body may only decode a type its signature reaches (R-BLT-13, D-84).

## Design

### 1. Names and literals

**R-SYN-29 Words as field names.** Where the grammar can only mean a field, any word is a name: every keyword and every
reserved word of `language/10` §2.2, `result` included. Those places are a field declaration (`type: Text` inside a
record), the word straight after `.` (`event.type`, in checks, conditions and call arguments), and a word directly
before `:` inside the parentheses of a record literal. Nowhere else: a parameter, binding, goal or type still can't be
called `type`. `a.is empty` therefore reads the field `is` and then fails on `empty`, as `VL0101`.

The parser accepts this under every header and then refuses it below 0.6 with today's code (`VL0101` or `VL0104`) and
the help "fields can be called `type` from `language: velme/0.6`". Error recovery (R-SYN-17) and the search for the end
of an unclosed bracket treat `type` or `goal` as a new declaration only when it starts a line, doesn't follow `.` and
the next token isn't `:`. A block scalar opens only at a goal's `plan:`. New tokens (`{`, `}`, `'`) and `as` are gated the
same way, and an older file's diagnostics don't change otherwise.

The reply notation needs no change: it already reads a word after `.` and before `=` as a name (R-SYNTH-50).

**R-SYN-30 JSON keys.** A field may give the JSON key it stands for:

```text
type Signup:
    first_name as "First name": Text
    due as "Due date": Date
    likes as "+1": Number
```

`field_decl = field_name [ "as" TEXT ] ":" type_expr NEWLINE ;` where `as` is contextual. The program, its checks, its
record literals and the model all use the field name. JSON uses the key, everywhere R-TYP-23's mapping applies: run
input and output, `decode_json`, `encode_json`, traces, canonical value hashes and bindings. Two fields of a record with
one JSON key, given or implied, are `VL0203`. An empty key is allowed, since JSON allows it. A key equal to the field's
own name is a lint (`VL0107`).

The key is part of the declaration, so it enters the signature and the keys built on it. In the signature document and
the IR a field is `[name, type]` as now, and `[name, type, key]` only when it has a key, so every existing signature
keeps its value (R-ART-26). IR record nodes and field reads use the field name. The size of a generated value counts the
JSON key. The strict JSON reader refuses keys that start with `$serde_json::private::` today; it must take every key
without giving up exact numbers (D-36).

**R-SYN-31 Single-quoted Text.** `'…'` is a TEXT token with the same rules as `"…"`: one line, the escapes of R-SYN-07,
and `\'` beside `\"`. A `"` inside `'…'` needs no backslash, nor does a `'` inside `"…"`. The value is what enters the
AST meaning and the keys, so changing the quotes never makes a lock stale.

**R-SYN-32 Field-name lint.** Under 0.6 a field name in lower camel case (`createdAt`) isn't a lint: the name is the
API's. R-SYN-06 still applies to parameters and bindings.

### 2. Maps in the source language

**R-TYP-39 The type.** `Map<K, V>` is a source type under 0.6. `K` is `Text` or `Date`. `V` is any source type,
optionals, domains, records, lists and maps included. It may be a parameter, an output, a field, a list item or
optional. It isn't a domain base; a record domain's condition may read a map field. `Number` keys stay inside bodies,
since JSON keys are text and `"1"` and `"1.0"` would name one key; the help says to use Text. Recursion through a map's
value is still `VL0208`.

**R-TYP-40 JSON.** A map is a JSON object. Each member is an entry; a `Date` key must have R-TYP-36's form. A repeated
key, or a value that isn't a `V`, is `VL0902` for input and `nothing` for `decode_json`. A map holds at most
`max_list_size` entries (`VL0606`).

**R-TYP-41 Order.** This is the rule INV-3 depends on. Two JSON texts that differ only in member order are the same
input: they have the same canonical form and hash. So a body must not be able to tell them apart.

- A map is **in key order** whenever it crosses a goal's boundary or comes from JSON or source: run input, a binding, a
  stub, a source literal (checks and conditions included), a `decode_json` result, and every goal's return value. Text
  keys order by Unicode code point, the order canonical JSON already uses (R-IR-21); Date keys by day.
- Ordering goes through records, domains, lists, optionals and map values. It happens before domain membership, checks,
  staged writes and sends, the trace and the record see the value. It makes a new value and never changes a shared one.
  Wired results, gate joins and `for` results pass on values that are in order already; a `for` keeps its list's order.
- A map built inside a body keeps first-insertion order there (D-219), as Python's dict does. It is put in key order
  when the goal returns it. `group_by` keeps the order of the items inside each group either way.
- Code-point order isn't alphabetical (`"Z"` comes before `"a"`). A goal whose order matters returns a list of records.
  This is stated in the guide and in the prompt line of §7.

`<` on Text stays `VL0206`: this order is for maps only. The rule is about typed values. A body that arrives as Text is
that exact Text: two spellings of it are two inputs, with their own hash and fuel, and only what they decode to is
equal.

**R-TYP-42 Equality.** `==` and `!=` on maps compare the entries and ignore order, as in Python and JSON. This
replaces D-215 and R-IR-34 for 0.6 goals, in checks, examples and bodies, at any depth and in a list's `contains`.
Inside a body two equal maps may list their keys differently, so an implementation never swaps or merges equal maps.
Under 0.3 to 0.5 a map comparison in a body stays refused.

**R-TYP-43 Literals.** `{"USD": 1.05, "GBP": 0.87}` is a map literal in examples, call arguments, stubs, checks and
conditions, and `{}` is the empty map. Its type comes from the expected type, as for `[]`; without one, a non-empty
literal has Text keys and the least common type of its values, and `{}` is `VL0204`. Keys are Text literals; where a
`Map<Date, V>` is expected each must be a valid date (R-TYP-37). A repeated key is `VL0204`. `{` and `}` become tokens
and join lines like brackets (R-SYN-10).

**R-BLT-40 In checks.** These become callable from checks: `get(m, k)`, `get(m, k, default)`, `contains(m, k)`,
`keys(m)`, `values(m)` and `length(m)`, with `m.length` as for lists and `m is empty`. For example:

```text
check:
    - every k in keys(result) has contains(prices, k)
    - every v in values(result) has v >= 0
    - get(result, "total", 0) == sum(orders.amount)
```

`entries` stays out of checks, since its `Entry` item has no source type. A `Date`-keyed map reads a Text literal key as
a date. There is no `m["USD"]`: a missing key would stop the run, and `get` says what happens instead. A `for` needs a
list, so looping over a map takes a goal that returns its keys or its entries as records.

**In bodies.** The nodes and readers of RFC 0003 stay. Added under 0.6: a map may be the body's value, an argument, a
record field or a list item; `decode_json(text, dict[Text, V])` and `encode_json` of a map work; `{}` is allowed where
the expected type is a map, which replaces D-220; `map_lit` takes 0 to 1 000 pairs.

**Metering.** Ordering walks a value only when its type contains a map. It costs 1 for each record, list, optional and
map it visits, shared ones each time, and for a map of `n` entries D-214's build formula, `1 + n + (L(n) + 1) × Σ
w(kᵢ)`, with `to_map`'s scratch frame, `64 + 48 × n`. The goal that returns, decodes or receives the value pays; an
output with no map costs what it costs now. Order outer keys before children and pay for one copy per typed boundary; `decode_json` charges the same totals once, after the text is found valid, since a text’s own order is part of the value (D-403). Fuel, scratch, size and result memory are tested in R-RUN-39's order.
Equality costs 1 when the lengths differ. Otherwise it goes through the left map in key order (numeric for Number, day for Date, code point for Text, D-404) and stops at the first
difference: `1 + L(n) × w(k)` for each key, then the ordinary cost of comparing the two values. It walks the key index
that each map paid for when it was built (D-214) and never sorts again, so no work goes unpaid. A `decode_json` that
ends in `nothing` keeps the fuel it spent, and a budget that runs out first is reported first. As D-214 settled for
bodies, the formulas are normative and an implementation may do a constant factor more work; the pre-read asked for one
algorithm on both backends, which this doesn't require.

List `concat` costs `1 + n + m`, Instant follows Date costs, Date keys weigh 1, JSON pieces prepay bytes then count values and omission charges all visited values and emitted bytes (D-405).

**Details.** A literal evaluates left to right, key then value. An optional map follows R-TYP-25 for `is empty`. A repeated
source key is a compile-time error. When decoding a map, stop before reading the first excess member’s
key or value (`VL0606`). Judge repeats only after the closing brace, subject to earlier exhaustion (D-402). `Number` keys and `Entry` can't appear in a signature at any depth, nor in JSON:
a `literal.type` or `decode.as` that holds one is `VL0401`, and an `encode_json` of one is `VL0402`, as for every map today
(R-IR-33). R-IR-25's limit on domains there stays.

**R-SYNTH-90 Generated inputs.** A map parameter needs keys the goal cares about, or no generated case ever finds one.
The key pool of a map position (the parameter and the path of fields, items and map values below it) is the distinct
keys found there in the **arguments** of the goal's own examples: examples in source order, each map's keys in key
order, so that rewriting a literal's order changes nothing. At most 8 are kept, then `"a"` and `"b"` (for dates,
`2026-01-01` and `2026-12-31`) are added unless already there. Expected values, other goals' examples and `given:`
stubs are never read. `B` is `[{}, {k₁: v₁}, the whole pool]` and `S` is `[{}, {k₁: v₁}]`, with values cycling through
`V`'s own set; when that set is empty both are `[{}]`. A random draw goes through the pool in order: a key is taken
when `below(2)` is 1, and its value is drawn at once, before the next key. Existing goals have no map parameter, so no
recorded input set moves. These are the first generated inputs built from author text, so the rules that keep a send
stub's data from the provider (D-278, D-292) cover map keys as well as values.

### 3. Reading and writing JSON

**R-BLT-41 Absent optional fields.** Under 0.6, `decode_json` reads an absent member whose field is optional as
`nothing`. An absent required member still gives `nothing` for the whole value. This is for data from elsewhere. It
applies at every depth, after repeated members are refused, and costs 1 fuel for each field filled in. It doesn't change:

- **run input and bindings:** a missing field stays `VL0902` for strict external data (R-TYP-23);
- **record literals, including `given:` stubs:** a missing field, even a nullable one, stays `VL0204`
  (R-TYP-17, R-GOAL-31).

`decode_json` can't tell absent from `null`. A program that must can read the object as `Map<Text, …>` and use
`contains`.

**R-BLT-42 Leaving fields out.** `encode_json(v, "omit_nothing")` leaves out every record field that is `nothing`, at any
depth. List items and map values that are `nothing` stay `null`. `encode_json(v)` doesn't change. The mode is a literal,
as `round`'s is (R-BLT-29). In an update request `null` usually means "clear this" and absent means "leave it", so a
program that sends needs both. One request that clears one field and leaves another alone needs a `Map` of the fields to
send, or two record types. `decode_json` of the result gives the value back, since absent reads as `nothing`.

**In checks,** `decode_json`'s second argument stays a type name (R-BLT-15). Wrap a list or map in a record.

A raw event piped to `velme run` still needs a goal that takes `body: Text`, as in the example above. Run input stays
strict.

### 4. `Instant`

**R-TYP-44 The type.** `Instant` is a point in time: whole milliseconds since 1970-01-01T00:00:00Z, ignoring leap
seconds, from `0001-01-01T00:00:00.000Z` to `9999-12-31T23:59:59.999Z`. It has no time zone. It goes wherever `Date`
does, except as a map key, and isn't a domain base. `==`, `!=`, `<`, `<=`, `>` and `>=` compare two Instants. Arithmetic
operators are `VL0206` with hints. It has no `.hour`, because an hour means nothing without an offset.

**R-TYP-45 JSON.** Input is RFC 3339 with an offset: `2026-03-20T14:05:00Z`, `…14:05:00.123456Z`, `…14:05:00+02:00`.
Digits past milliseconds are dropped, because many services send micro- or nanoseconds. No offset, a second of `60`, a
date alone and lower-case `t` or `z` are invalid. Output is always `2026-03-20T14:05:00.000Z`: the original offset and
the dropped digits are gone. A Text literal in an `Instant` position is that instant, by R-TYP-37's rule.

| Builtin | Result | Meaning |
|---|---|---|
| `parse_instant(text)` | `Instant?` | R-TYP-45's form |
| `parse_instant(text, offset)` | `Instant?` | the same, and a text with no offset is read at `offset` |
| `from_unix(seconds)` | `Instant` | Unix seconds, a fraction allowed; milliseconds are `from_unix(ms / 1000)` |
| `to_unix(i)` | `Number` | seconds, with up to three decimals |
| `add_seconds(i, n)` | `Instant` | `n` may be negative or have a fraction |
| `seconds_between(a, b)` | `Number` | `b` minus `a`, exact |
| `date_of(i, offset)` | `Date` | the calendar day there |
| `hour_of(i, offset)` | `Number` | 0 to 23 there |
| `format_instant(i, pattern, offset)` | `Text` | R-BLT-39's directives with `%H`, `%-H`, `%M` and `%S` |
| `minimum`, `maximum`, `sort_by`, `to_text` | | `Instant` overloads, as for `Date` |

(R-BLT-43–46.) An offset is `Z` or `±HH:MM`, hours 00 to 23 and minutes 00 to 59; `-00:00` is UTC. It is always given,
so no result silently means UTC. A malformed literal offset is a build error (`VL0402`, `VL0204` in a check) and a
computed one is `VL0602`, even where a text's own offset wins; so is a result out of range, tested after the shift.
Fractions of a millisecond are dropped toward the earlier instant, before 1970 too. A malformed text is `nothing`; a
malformed source literal is `VL0204` and shows a valid one. The `clock` capability gains `now() -> Instant`, from the
run's single reading, and a `given:` stub for it takes an instant literal.
Use a scale-zero 16-byte Number slot for Instant milliseconds (D-406).
Consistent clock stubs derive from one reading when representable, and generated cases share the `now_ms` draw (D-407).

**Named zones stay out** (D-242): their rules change over time and would have to be pinned in the lock. A fixed offset
is wrong for part of the year where clocks change. A chore that needs local time takes the offset as an input. The
guide must say so.

**`Duration` and `DateTime` stay out.** Seconds as a `Number` do for `Instant` what days do for `Date`.

**R-SYNTH-91 Notation.** `(b - a).total_seconds()`, `i + timedelta(hours=1)` (also `minutes`, `seconds`, `days`) and
`datetime.fromisoformat(s)` lower to the builtins above. `i.hour`, `i.date()` and `strftime` on an Instant get a hint
naming the builtin and its offset.

**R-SYNTH-93 Generated instants.** The boundary and small sets are `Date`'s, each at midnight UTC. A random draw is
`Date`'s random day, then `below(86400000)` milliseconds.

### 5. Text index and slice (R-BLT-47)

As RFC 0010 part 2 and D-384 say, with no change. The new catalog also gets `concat` on two lists, which that RFC
allowed; the notation's `xs + ys` uses it under 0.6 and keeps today's lowering elsewhere.

### 6. Enums and variants

A closed set of values exists already: `type Status = Text one of "open", "closed"` (D-151). What is missing is a type
whose shape depends on a tag. For API data these cover the known uses:

- **An event whose payload depends on `type`.** Read the text as a record holding only `type`, then again as that
  event's own record, each in its own child goal. Unknown members are ignored, so both reads work.
- **A list of mixed blocks, read.** One record with `type` and the other fields optional; absent ones are `nothing`.
- **A list whose items reuse a key with different types,** such as
  `[{"type": "count", "value": 3}, {"type": "label", "value": "ok"}]`. No record fits, and the whole list would fail. Two
  builtins, `json_items` and `json_field`, read it in pieces, as below.
- **A list of mixed blocks, written.** The same record with `"omit_nothing"`.
- **UI events.** One goal and one record per kind, as now (Q-50's default).

**R-BLT-48 JSON in pieces.** `json_items(text) -> List<Text>?` gives each item of an array as its own JSON text, in order,
and `[]` for an empty array. `json_field(text, key) -> Text?` gives one member of an object. Both work in bodies and checks.

- **Valid input.** The text must be one whole JSON document of the right kind, by the rules `decode_json` applies to
  members it skips. Anything malformed, wherever it is, gives `nothing`. A number Velme can't hold is fine until a piece
  that has it is decoded.
- **Keys** compare after their escapes are read, so `"\u0074ype"` is `type`. An absent key, or one given twice, is
  `nothing`. Other repeated keys don't matter.
- **The piece** is the exact text of the value, without the space around it. A JSON string keeps its quotes and `null` is
  the Text `null`. To compare a tag, decode it as Text first: `"\u0063ount"` is also `count`.
- **Cost.** Entry fuel, then the operands, then what `decode_json` costs for skipped content: `⌈bytes/64⌉` for the whole
  text and 1 for each value in it, at the same points. The walk stops at the first thing that makes the result
  `nothing`. `json_items` uses the frame of a decoded list (R-RUN-39), and nested content the frames of D-197. More than
  `max_list_size` items is `VL0606`; nothing inside a piece counts toward that. The result is charged at its full size
  once, even where an implementation shares the input's bytes, and `nothing` allocates nothing. So `n` reads of one text
  cost `n` walks, and the budget bounds them. Both backends charge the same.
- **Trust.** A piece of untrusted Text is untrusted Text. It is screened, sent and kept from the provider by the same
  rules (R-SEC-18–21, R-SYNTH-74, D-292).

The mixed list above, read whole:

```text
type Block:
    type: Text
    count: Number?
    label: Text?

goal Pieces(body: Text) -> List<Text>?:
    plan: "Return json_items(body)."

goal ReadBlock(piece: Text) -> Block?:
    plan: |
        Read "type" and "value" with json_field and decode the type as Text. For "count", decode the value as a Number
        into count. For "label", decode it as Text into label. The other field is nothing. Return nothing for any other
        type, or when a part is absent or doesn't decode.
    examples:
        - ReadBlock('{"type": "count", "value": 3}') == Block(type: "count", count: 3, label: nothing)
        - ReadBlock('{"type": "label", "value": "ok"}') == Block(type: "label", count: nothing, label: "ok")
        - ReadBlock('{"type": "chart", "value": 3}') == nothing

goal ReadBlocks(body: Text) -> List<Block?>?:
    call:
        parts = Pieces(body)
        when parts != nothing:
            blocks = for part in parts: ReadBlock(part)
    plan: "Return blocks."
```

A variant would do the mixed-type list with types instead of pieces of text, and would report a forgotten case. It would also
touch the grammar, checks, gates, inputs, bindings, forms and both backends. The pre-read recommended designing variants
now for that case; `json_items` and `json_field` were added in answer, for far less. So variants wait for their own RFC,
and Q-50 closes with "closed sets and one goal per event kind".

A value outside a closed set fails the goal's output (`VL0504`). Services add values without notice, so the guide says
to keep an incoming tag as Text and compare it.

### 7. Versions, prompt and size

- **R-IR-40 Selection.** Goals in a `velme/0.6` file use IR `0.5` and builtins `0.6`; `send` is available there too.
  Every other file keeps IR `0.4` and builtins `0.4`, or `0.5` with `send` (D-281), and also its grammar and recipe
  ids, prompt and generated inputs, so its synthesis key doesn't move either. The unit comes from the header and is
  carried through the validator, store, interpreter, WASM, checks and replay, where the version is a constant today.
  `ir-0.4.json` stays byte-identical and `ir-0.5.json` is added. The reader takes the unit from the artifact and
  refuses one that isn't its goal's. A node whose meaning differs (`decode`, `eq` on maps, `map_lit`) is judged and
  run by the goal's unit, never by the newest.
- **R-IR-41–44:** the type tag `Instant`; `Map` in signatures, fields, `literal.type` and `decode.as`; a JSON key on a
  record field; the empty `map_lit`. No new node kind. Each nested map or list constant is capped at 1 000 entries at stage 7 (D-408).
- `language/spec/0.6/` starts with the first slice and `0.5/` is frozen. No header still means 0.3 (Q-43).
- **R-SYNTH-92 Prompt.** An `Instant` block and a line on map order appear after the cache breakpoint, only for a goal
  whose reachable types or capabilities need them (as R-SYNTH-84). Requests of older files stay byte-identical. A goal
  that uses instants only inside its body doesn't get the block, as for dates. Comments are stripped by token, so a `#`
  inside single quotes stays.

| Addition | Input tokens (estimate, to be measured) | Paid by |
|---|---|---|
| Text index and slice, `encode_json` mode, `json_items`, `json_field` | 55–80 | every 0.6 goal |
| Map order, `dict[…]` as a result | 25–40 | goals with a map in their types |
| `Instant` block | 150–190 | goals with an `Instant`, or `clock` (`now()` alone: about 5) |
| Words as names, JSON keys, quotes | 0 beyond the declarations' own text | |
| `ir-json` schema | 100–150, the least certain | every 0.6 goal in that format |

- **Size.** The browser runtime is about 1,688,600 of 1,750,000 bytes (D-299), so about 61,000 are left. A second schema,
  the time code and the map codec have to fit. Each slice reports its bytes.

### 8. Hosts

- **Bindings (`runtime/33`).** `Map` becomes a read-only host map from key to value, encoded in key order; repeated
  and malformed keys are refused, and `__proto__` and the empty key are ordinary keys. `Instant` is a checked string
  in the output form. A field with a JSON key keeps its Velme name in TypeScript and the key on the wire. The
  descriptor and codec use version 2 for 0.6 (D-409). Until that slice lands, a selected signature that uses any of
  them is refused as an unsupported type.
- **Playground form (R-WEB-17).** A flat map is a two-column table, an `Instant` a text field with a Now button, and a
  field shows its JSON key as its label. CSV headers match JSON keys, so a pasted export fits.
- **Drafting.** A draft made from a JSON sample may use all of this, under a 0.6 header.

## Measurement

New programs under `examples/probe/`, each with a committed lock:

| Program | Exercises |
|---|---|
| `rates_period` | `Map<Date, Map<Text, Number>>`: the best day to change money |
| `payment_events` | `type`, absent fields, Unix seconds, metadata |
| `stale_issues` | `Instant` from RFC 3339, a mixed list, a digest in key order |
| `form_export` | JSON keys with spaces, absent answers |

Live, Haiku and Sonnet, 3 trials each, cap $3, with the P5 harness and held-out cases: built rate, pass rate, attempts
and tokens per goal, against the P5 bar (at least 95% of held-out cases on Haiku). Before it, one request per program is
compared with its estimate above. The existing probes run unchanged, to show that no older request or lock moved.

## Alternatives and drawbacks

- **Only JSON keys (`kind as "type"`), no words as names.** One rule fewer in the parser, but the first thing a person
  copies from an API's page would fail.
- **Every map in key order, inside bodies too.** One rule instead of two, but "in order of first appearance" is a common
  plan, and models write Python dicts that rely on it.
- **Insertion order everywhere, JSON order kept.** Then two inputs with one hash give two results, which breaks INV-3.
- **`m["USD"]`.** Fails on data an example didn't show (RFC 0003).
- **A `Json` type for any value.** Unblocks reading anything, and gives up the types that checks, generated inputs and
  the validator work from.
- **Absent optional fields as `nothing` in run input too.** A typo in a caller's key would go unnoticed.
- **Microseconds for `Instant`.** Python's precision; no program found needs it, and the clock gives milliseconds.
- **Changing builtins `0.4` for every file.** Every lock would be stale.
- **Drawbacks:** a third language version with its own IR and catalog to test; two orders for a map, one inside a body
  and one outside; fixed offsets that are wrong for part of the year; the size budget.

## Effect on invariants

- **INV-1:** unchanged. New forms are IR the validator judges. A JSON key is author text: it reaches the prompt only
  quoted, inside the declaration, under the rules for Text literals there.
- **INV-2:** checks stay deterministic; the new builtins are pure.
- **INV-3:** R-TYP-41 is what keeps it. Differential tests run each program on typed inputs with shuffled members and
  compare results, traces and fuel.
- **INV-4:** `now()` needs `clock`. Nothing else adds authority.
- **INV-5:** maps are held to `max_list_size` and metered when ordered, compared and decoded.
- **INV-6, INV-7, INV-9, INV-10:** untouched. No new diagnostic code.
- **INV-8:** the new units enter the contract key of 0.6 goals only. Golden keys show that older ones don't move.

## Questions, answered

The owner took the recommended answer to each.

1. **Words as field names (D-390):** (a) every word, `result` included; (b) only the words APIs use, as a list.
   Recommended: (a), one rule to learn.
2. **JSON keys (D-391):** (a) `first_name as "First name": Text`; (b) leave out. Recommended: (a); it opens form and
   spreadsheet exports, the most likely non-coder source.
3. **Single-quoted Text (D-392):** (a) yes; (b) keep `\"`. Recommended: (a).
4. **Map keys in signatures (D-393):** (a) Text and Date; (b) Text only. Recommended: (a); rates by day need it.
5. **Map order (D-394):** (a) key order at every boundary, first-insertion order inside a body; (b) key order
   everywhere. Recommended: (a).
6. **Map equality (D-395):** ignore order, and allow it in 0.6 bodies too. Recommended: yes; examples can't work
   without it.
7. **Absent optional fields (D-396):** (a) `nothing` in `decode_json` only; (b) also in run input and bindings.
   Recommended: (a).
8. **Leaving out `nothing` when encoding (D-397):** (a) `encode_json(v, "omit_nothing")`; (b) always leave out.
   Recommended: (a).
9. **`Instant` (D-398):** (a) milliseconds, extra digits dropped, offset always given, no `Duration` or named zones;
   (b) the same with extra digits refused. Recommended: (a).
10. **Variants (D-399):** (a) not in 0.6; `json_items` and `json_field` read mixed lists; (b) design variants now, as the
    pre-read recommended; (c) neither. Recommended: (a). It narrows the approved scope ("enums"), for the reasons in §6.
11. **Versions (D-400):** (a) all of it under `velme/0.6` with its own IR and builtins; (b) move every file to them.
    Recommended: (a); no lock changes.
12. **Size budget (D-401):** (a) keep 1,750,000 bytes and stop to ask if a slice would pass it; (b) raise it now.
    Recommended: (a).

## Slices

| Slice | Scope | Tier |
|---|---|---|
| P16a | Spec edits, decisions, acceptance rows, the `0.6/` mirror | Opus · high |
| P16b | The header and per-file selection of IR and builtins; `ir-0.5.json`; golden proof that older keys, prompts and locks don't move | Opus · high |
| P16c | Words as field names, JSON keys through every codec, single quotes, the lint | Sonnet · high → Opus review |
| P16d1 | Builtins `0.6`, JSON: absent fields, `"omit_nothing"`, `json_items`, `json_field`, each with its notation and prompt line; interpreter and WASM, budgets at the limit and one short | Sonnet · high → Opus review |
| P16d2 | Builtins `0.6`, Text index and slice, list `concat`, each with its notation and prompt line; interpreter and WASM | Sonnet · high → Opus review |
| P16e | Maps in types, literals, checks and JSON; values and their order at every boundary; interpreter | Opus · high |
| P16f | Map equality and metering, scratch and exhaustion order; maps across the boundary in WASM; shuffled-member differential tests | Opus · high |
| P16g | Generated map inputs and the stub-data rules; notation, hints and prompt for maps | Opus · high |
| P16h | `Instant`: type, JSON, literals, ordering, `now()`; both backends | Opus · high |
| P16i | `Instant` builtins, generated inputs, notation, hints and prompt; measured token costs of whole requests | Sonnet · high → Opus review |
| P16j | Bindings, the playground form, drafting from a sample | Sonnet · high → Opus review |
| P16k | Probe programs, guide pages, the live measurement and report | Sonnet · medium |

Goals can't use maps in signatures until P16f, when equality, metering and both backends agree. Every slice from P16b
on reports the runtime's bytes against the budget.

Live `GET` in the browser (D-324) and the schedule recipe follow as their own phase.
