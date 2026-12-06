# RFC 0003: Maps and `group_by`

- **Status:** accepted 2026-12-06 by the owner, after the architect review (findings 1–19 folded in); the owner answered
  §10 on 2026-12-06, every recommended option (R-REL-11).
- **Spec ids touched:**
  - **SPEC.md:** §4 (maps row: body-only in 0.4), §6 (version row).
  - **Types and builtins:** R-TYP-02 (amended), R-TYP-19 (cited, unchanged), R-TYP-30 (amended: `group_by`, `Map`);
    R-BLT-01, R-BLT-02 (per-overload flags), R-BLT-08 (closed), R-BLT-09, R-BLT-10, R-BLT-12 (cited), new R-BLT-18–22.
  - **IR:** §2.1, §3, §7 (pair limit), R-IR-04, R-IR-12–13, R-IR-25, R-IR-26 (version), new R-IR-33–36.
  - **Synthesis:** R-SYNTH-50, -51, -52, -53, -55, -57, -58, -69, -70, the notation error table, §4.1 token cost, new
    R-SYNTH-75–77.
  - **Runtime and sandbox:** R-RUN-04, §7.1, R-RUN-39, D-89; `runtime/31` §3, R-SBX-05, R-SBX-19, §8.
  - **Delivery:** `delivery/50` scope row; `delivery/51` generated differential; `delivery/52` R-REL-02, AC-REL-06
    (the `language/spec/0.4/` mirror).
  - **Decisions:** D-24, D-36, D-59, D-61, D-79, D-83, D-85, D-88, D-90, D-113, D-152, D-182, D-184, D-185 cited; new
    D-213–221 (reserved now against later prompt-quality decisions).
- **Invalidates locks:** yes (IR and builtins compatibility units change, D-85), in `0.4.0-alpha.1` (§10 Q5). The
  stale-lock diagnostic names the IR/builtins version change, since the header may not change.

## Summary

A goal's body may build a **map** (keys `Text` or `Number`) from a list, look values up by key, and turn it back into
lists. Maps live **inside a body only**: no goal input or output, record field, example, check or JSON value is a map,
so the source grammar, `sema`, `velme-check`, the CLI and the lock format are untouched. In the notation they are
Python's `dict`: `{k: v for x in xs}`, `{"a": 1}`, `m.get(k)`, `m.get(k, d)`, `k in m`, `len(m)`, `m.keys()`,
`m.values()`, `for k, v in m.items()`, plus `group_by(xs, lambda x: key)`, which Python lacks. Order is first
insertion everywhere, so no key order is ever observable and Text collation stays undecided (R-TYP-09).

## Motivation

P5 (`benchmark/p5/REPORT.md`) found two gaps maps close:

1. **Fuel stops on legal inputs.** bom_rollup walks a parts tree by id. With no lookup, each step of the walk filters
   all n parts; the plan's walk from every assembly costs O(n³) element visits on a chain, and on 60–100-node trees a
   synthesized body doing a little more per step runs out of fuel (`VL0601`; Sonnet 20 of 100 cases in one trial). B2
   has no budget. With `children = group_by(parts, lambda p: p.parent)` built once and one `get` per step, the same
   walk is O(n² log n), and a body that sums bottom-up is O(n log n).
2. **Fixed lists where the data decides.** expenses' plan hard-codes seven categories; gradebook's per-student reports
   and any "total per customer / month / SKU" report have keys that come from the data. Today the plan enumerates the
   keys or the body nests a filter inside a map.

Both are everyday business logic (the launch audience), and both are fixed without touching the source language.

## Design

### 1. The types

**R-IR-33** IR 0.4 adds two body annotation types (R-IR-25). They are **IR-only type tags**, not source types: R-TYP-19
is unchanged, so a user `type Entry:` (a ledger entry) stays legal, and diagnostics render them as `dict[K, V]` and "a
dict item" (the notation's spelling).

| Type | JSON | Values |
|---|---|---|
| `Map<K, V>` | `{"t":"Map","key":K,"value":V}` | finite, immutable; at most one entry per key; entries in **first-insertion order** |
| `Entry<K, V>` | `{"t":"Entry","key":K,"value":V}` | one key and its value; `field` reads `key` and `value` |

`K` is `Number` or `Text` (stage 4; a Domain key widens to its base). `V` is any body annotation type, `Map` and
optionals included. Two keys are the same key when they are equal by R-TYP-08/R-TYP-09: `2.50` and `2.5` are one key;
Text compares scalar values with no normalization.

**Body-only (D-213).** The schema's signature types exclude `Map` and `Entry`, as they exclude nothing else today, and
the schema split that keeps Domain out of body annotations (R-IR-25) also keeps a type **containing `Map` or `Entry`
anywhere** out of a `literal`'s `type` and a `decode`'s `as`: `VL0401`. An `encode_json` argument whose type contains
either is rejected at stage 4 (`VL0402`). So a map never crosses a goal boundary, never reaches a trace value, an
example, a check, generated inputs or a canonical hash, and needs no JSON mapping.

**Variance and identity.** `Map` is invariant like `List` (R-TYP-13); R-TYP-30's domain widening recurses into `V`.
`group_by`'s item lists keep the element type's domain identity like `filter`; `get`, `values` and `entries` keep
`V`'s like `find`; `to_map`'s `V` widens to its base like `map`'s result; `map_lit` takes the join of its pairs; keys
are always base-typed. `group_by` joins the R-IR-25 and R-TYP-30 enumerations.

**R-IR-34** `eq`/`ne` (so also `contains` on a list) on a type containing `Map` is rejected at stage 4, with the hint
"compare `m.keys()` and the values you need instead" (D-215), **except** a comparison with the literal `nothing`,
which is D-61's presence test and never walks the value. `Entry` compares structurally like a record (key, then
value) and counts as a structured value for R-RUN-04's pair-visit fuel.

### 2. Building a map

| Node | JSON | Type | Meaning |
|---|---|---|---|
| GroupBy | `{"kind":"group_by","list":E,"fn":{"param":"p","body":K}}` | `List<A>` → `Map<K, List<A>>` | for each element in order, its key; each key maps to the elements with that key, in list order; keys in first-appearance order |
| ToMap | `{"kind":"to_map","list":E,"fn":{"param":"p","key":K,"value":V}}` | `List<A>` → `Map<K, V>` | for each element in order, its key then its value; a repeated key keeps its first position and takes the **last** value (Python's dict comprehension) |
| MapLit | `{"kind":"map_lit","key":K,"value":V,"entries":[[E,E],…]}` | `Map<K, V>` | each pair's key then value, left to right; repeated keys as `to_map`; at least 1 and at most 1 000 pairs (§7 limits) |

`group_by` and `to_map` are collection nodes: R-IR-04 lists them (`to_map`'s one `param` is in scope in both `key` and
`value`), they visit elements in list order (R-BLT-07), count toward D-79's nesting limit, push a scratch frame
(§4), and a failing key or value fails the node at that element.

### 3. Reading a map

New catalog entries; every map signature is **IR only**, so the catalog gains per-overload `checks`/`IR` flags
(R-BLT-01–02): `length` and `contains` stay callable from checks for lists and Text, their map overloads are IR-only.

| Name | Signature | Behaviour |
|---|---|---|
| `get` | `(Map<K,V>, K) -> V?` | the value for the key, else `nothing`; with an optional `V` it can't tell a missing key from a stored `nothing` (use `contains`) |
| `get` | `(Map<K,V>, K, V) -> V` | the value for the key if present (even a stored `nothing`), else the third argument, which is evaluated eagerly like every argument (R-RUN-02) — Python's `m.get(k, d)`, not `unwrap_or` of the two-argument form |
| `keys` | `(Map<K,V>) -> List<K>` | in map order |
| `values` | `(Map<K,V>) -> List<V>` | in map order |
| `entries` | `(Map<K,V>) -> List<Entry<K,V>>` | in map order |
| `length` | `(Map<K,V>) -> Number` (new overload) | the number of entries |
| `contains` | `(Map<K,V>, K) -> Boolean` (new overload) | whether the key is present (Python's `k in m`) |

There is no insert, update, delete or merge (D-216): every map is built whole by one node, so both backends build a
lookup index once and never copy it. A new map may be built from an old one's entries (`{k: f(v) for k, v in
m.items()}`), which rebuilds, never updates.

### 4. Fuel, memory and scratch (R-RUN-04, §7.1, R-RUN-39)

Fuel is a fixed formula, an upper bound for a sorted index, so both backends meter it identically and neither can do
unbounded work under it (D-214). Let `w(k)` = 1 + ⌈UTF-8 bytes of `k`/64⌉ for a Text key, 1 for a Number key, and
`L(m)` = ⌈log2(m + 1)⌉.

| Node / builtin | Fuel (excluding lambda bodies) |
|---|---|
| `group_by`, `to_map` over n elements | 1 + n + (L(n) + 1) × Σ w(kᵢ) over the n keys |
| `map_lit` with n pairs | 1 + (L(n) + 1) × Σ w(kᵢ) |
| `get` (both), `contains` on a map of m entries | 1 + L(m) × w(k) |
| `keys`, `values`, `entries` | 1 + m |
| `length` on a map | 1 |

**Why the bound holds (D-214, normative for implementers).** A bottom-up merge sort over n keys runs ⌈log2 n⌉ ≤ L(n)
levels; charging each merge comparison to the key it emits costs at most that key's blocks, since a comparison stops
within the shorter key, so a level costs ≤ Σ w. The extra Σ w pays one adjacent-pair pass for repeated keys (or a
three-way comparator). Binary search makes ≤ L(m) comparisons, each ≤ w(k). The interpreter's `BTreeMap` makes a
constant factor more comparisons, which the watchdog absorbs; WASM's backstop constant must cover a 64-byte
comparison per fuel unit. An implementation may use any algorithm within these counts, not one outside them.

**Memory** (cumulative, like every value; D-89 gains `Map` and `Entry` as kinds that live in memory): a Map is charged
16 + Σ over entries (8 + key + value), each key and value at its full logical size as a List item (so `group_by`'s
per-key lists are charged inside the map's value term); an Entry 16 + key + value; `keys`/`values`/`entries` charge
their lists by the existing rule. `get`, map `contains` and map `length` charge nothing, like `find` and `field`. A
map's entry count is held to `max_list_size` (`VL0606`), found before the map is allocated.

**Scratch (R-RUN-39).** Each building node pushes its own frame, sized from the WASM layout of §7 and counted
identically by the interpreter: `group_by` **64 + 32 × n**, `to_map` and `map_lit` **64 + 48 × n** (key, value and two
`i32` merge positions per element, with the first-appearance order restored inside the frame). `map_lit` is not a
collection node but still sorts, so it pushes too. Order (D-88): entry fuel, the `list` operand (none for `map_lit`),
the scratch push, the elements (or pairs, left to right), the sort, the result's memory (`VL0606` before `VL0604`), the
rest of the fuel. The R-RUN-39 and R-SBX-19 lists gain the three nodes; no 0.3 program builds a map, so every 0.3
figure is unchanged. Nothing spills outside the frame (R-SBX-19, D-90).

### 5. Notation (grammar 3)

| Notation | IR |
|---|---|
| `{k: v for x in xs}`, optionally `if p` | `to_map` over `xs` (over the `filter` by `p`) |
| `{k: v for a, b in m.items()}`, optionally `if p` | `to_map` over `entries(m)` with the `.items()` lowering below |
| `{k1: v1, …}` (at least one pair) | `map_lit`; key/value types by R-SYNTH-53 extended to maps (below) |
| `group_by(xs, lambda x: k)` | `group_by` |
| `m.get(k)`, `m.get(k, d)` | `get` with two or three arguments |
| `m.keys()`, `m.values()`, `m.items()` | `keys`, `values`, `entries` |
| `[e for a, b in m.items()]`, `if p` allowed, and the `sum`/`all`/`any` generators | the same form over `entries(m)` with one reserved parameter `__v<n>` shared by its `filter` and `map` lambdas, each body under a `let` binding `a` to `.key` and `b` to `.value` |
| `k in m`, `k not in m`, `len(m)` | unchanged rows: `contains`, `length`, now overloaded |
| `dict[K, V]` in an annotation (R-SYNTH-69) | `Map` |

**Grammar (R-SYNTH-50, -57).** `{`, `}` become notation characters. `primary` allows a call after `.WORD` only for
`get`, `keys`, `values` and `items`; every other method call stays `notation-8`. A generator's target may be `NAME ,
NAME` only over a `.items()` call (else `notation-8`, as today). `group_by` joins R-SYNTH-52's call forms, reads its
second argument as a one-parameter `lambda`, and gets a `notation-9` row for its shape.
`next((a for a, b in m.items() if p), None)` is `notation-9`, hint: "build `[a for a, b in m.items() if p]` and test
it, or look the key up with `m.get`". The empty `{}` is `notation-8` (D-220, §10 Q7): a map can't be returned,
stored or compared, so an empty one has no use a model needs.

**Typing (R-SYNTH-53, -58).** New R-SYNTH-58 rows: `get`'s third argument expects the map's value type (so
`children.get(id, [])` types its `[]`, as `unwrap_or`'s default does); a `map_lit`'s key and value types are the
expected `Map`'s, else the first pair's, with list items inside pairs typed from them.

**Hints.** `m[k]` → "`m.get(k)` or `m.get(k, default)`"; a set `{a, b}`, `**m` and `dict(…)` → the dict forms;
`collections.Counter`, `defaultdict`, `itertools.groupby` → "`group_by(xs, lambda x: key)`"; `order.items()` on a
record → "`items` is a field; drop the `()`"; iterating a map directly (`for k in m`) fails the validator with "iterate
`m.keys()` or `m.items()`" (D-218); a function reading a body name (`names-8`) → "a function sees only its parameters
and the inputs: pass it as a parameter, e.g. `def walk(children: dict[Text, list[Part]], id: Text)`". A `def` named
`get`, `keys`, `values`, `entries` or `group_by` is `notation-6` (R-SYNTH-70). Rejection goldens that hold `{` or
`.get(` are re-blessed with their new codes.

**Prompt and token cost (R-SYNTH-75).** The notation reference gains three lines: the dict forms with `group_by`; one
line "`len(m)` and `k in m` work on dicts; build a dict once with `group_by` or a comprehension and pass it to a
`def` as a parameter instead of filtering inside recursion"; and the `dict[K, V]` annotation. The builtin list gains
`group_by` only (the readers are spelled as methods; `entries` and the overloads stay out). Estimate **~100–130 input
tokens on every `notation` request**, in the cached prefix where the provider caches. `ir-json` requests carry the
larger structured-output schema instead (two types, three nodes): **~250–350 tokens**, measured in P6m3. Retry hints
cost only on retries.

### 6. Interpreter

`velme-interp` holds a map as its entries in insertion order plus an index from key to position over any total key
order consistent with key equality (never observable; the canonical Number form of D-113 and Text bytes are fine).
Values are shared, so passing a map to a local function or a lambda copies nothing. R-IR-31 is unchanged: a function
sees inputs, call bindings and its parameters, so a map reaches it as an argument (§10 Q6).

### 7. WASM backend (INV-3, P-4, D-184)

- **Map:** an `i32` pointer to a block: logical size (`i64`, D-119), entry count, the entries in insertion order (key
  slot, value slot), then an `i32` index of entry positions in the internal key order (Number by its canonical bit
  pattern, Text by bytes). Header ≤ 16 and index slot ≤ 8 bytes fit §4's charge.
- **Entry:** size prefix, key slot, value slot, like a two-field record.
- Building sorts within the node's scratch frame (§4); lookup is binary search.
- Differential cases for every node and reader (`runtime/31` §8); the generated differential (`many_generated`) and
  the typed valid-IR generator gain `group_by`, `to_map`, `map_lit` and the readers, repeated keys, `2.5`/`2.50`
  keys, maps of maps and empty `group_by`/`to_map` results.

### 8. Deferred

- Maps in signatures, record fields, examples, checks and JSON I/O (`Map<Text, V>` ↔ JSON object), with
  `decode_json`/`encode_json` of maps: the API case (data-dependent keys). Revisit with secrets/authenticated `fetch`
  (Q-36) or the first program that needs it (D-213).
- Insert/update, merging, `count_by`, sorting a map, composite keys (build a Text key with `concat`), Boolean or
  optional keys, memoization of local functions.

### 9. Versions, validation and measurement

- IR `0.4` (`ir-0.4.json`), builtins `0.4`, notation grammar `3`, a new synthesis recipe id. Maps don't require a
  header change; the source header becomes `velme/0.4` with Date/Duration in the same `0.4.0-alpha.1` release (D-217).
  `language/spec/0.3/` freezes at the `0.3.1-alpha.1` tag (§10 Q5); P6m0 creates `language/spec/0.4/` (P4a's
  pattern), amending AC-REL-06 and adding an R-REL row for the release.
- No new diagnostic code: invalid maps are `VL0401`/`VL0402` sub-rules, size `VL0606`, fuel `VL0601`, scratch `VL0610`.
- **Measurement (gate):**
  1. Deterministic: the hand-written map probe of bom_rollup on a worst-case 100-node tree (chain and wide) under
     the default budget, fuel recorded against the 0.3 probe.
  2. Live (Haiku + Sonnet, 3 trials, cap $3, P5's harness): bom_rollup, gradebook and one new program whose keys come
     from the data (totals per customer); report built rate, held-out pass rate, `VL0601` count, cost vs P5, and the
     share of synthesized bodies that use `group_by`/`get`. expenses is left out: its plan fixes seven categories, so
     it can't show maps.
  3. The P6 prompt-quality live set: no regression.

## Alternatives and drawbacks

- **Source-level maps now.** Grammar, sema, check DSL, examples, a map generator for test inputs, JSON key order and
  hashing, trace rendering. P5's failures need none of it. Deferred, not rejected (§8).
- **Only `group_by`, returning `List<Group>`.** Needs a generic record (R-TYP-02) and leaves lookups O(n), which is
  bom_rollup's actual failure.
- **No `Entry`.** Rebuilding a pair from `keys` + `get` needs a default of type `V` there is none of, there is no list
  indexing (Q-39), and two-parameter lambdas would add a variant to every collection node.
- **Python equality on maps** (order-insensitive). Then `a == b` while `a.keys() != b.keys()`; nothing in P1/P5
  compares maps. Rejecting is P-3 and can be relaxed later; the reverse can't.
- **Key-sorted order.** Needs Text collation and disagrees with Python, so models would mis-predict `keys()`.
- **`m[k]` failing on a missing key** (`KeyError`). A built program would fail on inputs its examples missed; P5's
  guarantee is that a built Velme program fails only by budget. Rejected with a hint toward `get`.
- **Iterating a map yields keys.** Makes every collection node polymorphic on both backends for one spelling; a hint
  is cheaper. Revisit if the live run shows retries on it.
- **Drawbacks:** ~100–130 more prompt tokens per notation request, four more forms for Haiku to learn, and the
  `dict[…]` parameter annotation Haiku already struggled with in P5's recursive bodies (§10 Q6).

## Effect on invariants

- **INV-1:** unchanged; maps are IR nodes the validator judges.
- **INV-3:** insertion order and last-value-wins are fully specified; the internal index order is never observable;
  fuel, memory and scratch are formulas both backends compute; differential tests cover every node.
- **INV-5:** every map is bounded by `max_list_size`, charged memory and its scratch frame; fuel bounds the index work.
- **INV-2, INV-4, INV-6–10:** untouched (no check, effect, call, provider, artifact-format, crate or code change).

## Decisions to record

- **D-213** Maps are body-only in 0.4; signature/JSON maps deferred; `Map`/`Entry` are IR-only type tags.
- **D-214** Map fuel is §4's formula with its proof; implementations stay within its comparison counts.
- **D-215** `==` on map-containing types is rejected, except against the literal `nothing`.
- **D-216** No map update operations; maps are built whole (rebuilding from entries is allowed).
- **D-217** Maps bump IR, builtins and grammar; the header moves to `velme/0.4` with Date in the same release.
- **D-218** A map is iterated through `.keys()`/`.values()`/`.items()`, never directly.
- **D-219** Keys are `Text` or `Number`; insertion order; repeated keys keep first position, last value; per-node
  scratch frames as in §4.
- **D-220** No empty map literal.
- **D-221** `Map` is a reserved built-in type name from `velme/0.4` (R-TYP-19, `VL0203` with a rename hint); `Entry`
  stays free.

## 10. Questions for the owner (answer once)

**Answered 2026-12-06:** 1 body-only (keyed-JSON `decode_json` into a dict deferred to the fetch/secrets step);
2 reject `==`; 3 Text and Number; 4 WASM in this step; 5 tag `0.3.1-alpha.1` first, maps in `0.4.0-alpha.1`;
6 keep R-IR-31, decide after the live run; 7 no `{}`; 8 reserve `Map` in `velme/0.4` (D-221).

1. **Scope:** body-only maps now, signature/JSON maps deferred (recommended), or source-level `Map<Text, V>` now?
2. **Equality:** reject `==` on maps except against `nothing` (recommended), or Python's order-insensitive equality?
3. **Keys:** `Text` and `Number` (recommended), or `Text` only?
4. **WASM in this step** (recommended, as D-184 did for 0.3), or interpreter-only with WASM declining map bodies?
5. **Release:** tag the prompt-quality work as `0.3.1-alpha.1` before the first maps slice merges, freezing
   `language/spec/0.3/`, and ship maps in one `0.4.0-alpha.1` with the rest of P6 (recommended)? Releasing maps on
   their own instead costs either a change to a released spec mirror or a `velme/0.4` header break with no source change.
6. **Local functions and body names:** keep R-IR-31 (a `def` sees inputs, call bindings and parameters; the map is
   passed as a parameter, helped by a hint and a prompt line) and decide after the live run (recommended), or relax it
   now so a `def` sees body assignments before it? Relaxing changes scoping and evaluation order for every `letfn`. Decided: keep (D-223).
7. **Empty `{}`:** leave it out (recommended, D-220), or keep it with its own typing rule?
8. **Reserve `Map` as a built-in type name in `velme/0.4`** (recommended: free inside the 0.4 header break, so
   source-level maps can land later without breaking a user's `type Map:`), or leave it unreserved?

## 11. Slices

New AC rows from the current maxima: AC-BLT-33+, IR-30+, SYNTH-94+, RUN-46+, SBX-24+, REL as needed.

| Slice | Scope | Tier |
|---|---|---|
| P6m0 | Spec edits only: this RFC's rules and AC rows in `SPEC.md` §4/§6, `language/11`, `language/14`, `compiler/21`, `compiler/22`, `runtime/30`, `runtime/31`, `delivery/50–52`, D-213–221 (`Map` reserved: `language/10`/`language/11` R-TYP-19 under `velme/0.4`), and the new `language/spec/0.4/` mirror. | Opus · high (orchestrator) |
| P6m1 | IR 0.4 and builtins 0.4: schema split, `Map`/`Entry`, the three nodes and catalog entries with per-overload flags, validator stages 2–4 (rejections, key types, R-IR-34, limits, nesting), version bumps, the typed valid-IR generator and validator fuzz corpus, lock/fixture/probe re-bless, CHANGELOG (8). | Opus · high |
| P6m2 | Interpreter: semantics, order and repeated keys, fuel formulas, memory, per-node scratch frames, D-88 ordering, `VL0606`, an AC like AC-RUN-38 for the map nodes, golden IR per AC. It fixes the numbers WASM must match (7). | Opus · high |
| P6m3 | Notation grammar 3: `{}` forms, method rows, `.items()` targets, `group_by`, `dict[K, V]`, R-SYNTH-58 rows, hints, rejection goldens re-blessed, prompt lines, recipe id, token AC (notation and `ir-json`), fuzz (8). | Sonnet · high, then Opus review |
| P6m4 | WASM: Map and Entry layouts, merge-sort index in the frame, binary search, readers, fuel/memory/scratch parity, differential and generated cases (7). | Opus · high |
| P6m5 | Measurement (§9): hand-written map probes for bom_rollup and the new per-customer program as committed locks, the deterministic fuel check, the live runs and report (4). | Sonnet · medium (orchestrator runs the live builds) |

Model line: language semantics and IR → architect review at the gate.
