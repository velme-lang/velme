# 31 — WASM Backend & Wasmtime Sandbox

**Status:** v0.3 (roadmap M7, the last MVP phase; local functions, JSON and effect imports from 0.3, RFC 0002) · **Area:** SBX
**Read when:** working on IR → WASM code generation, the value layout, Wasmtime configuration, host imports, or interpreter/WASM differential tests.
**Depends on:** [SPEC](../SPEC.md), [compiler/21](../compiler/21-ir.md), [30-execution-vibevm](30-execution-vibevm.md), [language/14](../language/14-builtins.md), [tooling/41](../tooling/41-security-privacy.md)

## 1. Purpose & boundaries

The WASM backend compiles a verified IR goal body to a core WebAssembly module and runs it in Wasmtime with no
ambient capabilities. It is an **optimization backend** (P-4): the interpreter ([30](30-execution-vibevm.md) §3)
defines semantics and WASM must produce the same value, the same full diagnostic on failure, and the same fuel and
memory figures (INV-3, D-118). Composite-goal scheduling stays in the host runtime; only leaf goal bodies become
modules.

## 2. Strategy

| Stage | v0.1 | Later |
|---|---|---|
| Unit of compilation | one **leaf** goal body → one core module; composite tails stay on the interpreter | composite tails, whole-program modules |
| Interface | fixed Velme value layout in linear memory (§3) | Component Model + WIT records/lists (Future) |
| Composition | host-managed DAG (30 §4) | component composition (Future) |
| Emission | `wasm-encoder` | — |
| Validation | `wasmparser` with a fixed feature set (§4) | — |
| Runtime | Wasmtime, embedded, no WASI; from 0.3, effects through Velme's own host imports (§5.1, D-184) | WASI components with explicit capabilities (Future, D-185) |

**R-SBX-01** WASM is never produced by an LLM (INV-1); only `velme-wasm` emits it, only from validated IR.
**R-SBX-02** Backend selection: `--backend interp|wasm|auto`, a flag only, with no `velme.toml` key (D-117). The default
is `interp` on every platform for v0.1: no platform passed D-134's test at M8e (warm module cache on Unix, cold on
Windows), since Wasmtime's fixed per-run cost still makes `velme test` slower under `auto` on the small examples and on
`level_summary`. A later release may flip the CLI's default, never the runtime's own (D-121, D-122, D-134). `auto` runs
a leaf goal on WASM when the sandbox can load and start it, and on the interpreter on any failure before its module
starts: the emitter declines it, or the sandbox can't be made, or can't compile, link or start the module. `--verbose`
then notes "`G` ran on the interpreter: …" with the reason (D-121); when the reason is a bug in Velme (an emitter bug,
or an import the sandbox refuses), stderr says so without `--verbose` and asks for a report (D-123), and under `--json`
that note goes in `notices[]` instead (from M8, D-136). A leaf whose module has started is never run again on the
interpreter, whatever its outcome: a backstop firing is a backend bug (D-115). `wasm` does the same, except that a leaf
the WASM backend can't run is `VL0607` (`VL0801` for an import the sandbox refuses), never a silent fallback; a leaf the
emitter declines is not a bug, and its `VL0607` has its own message with no report link (D-123). On a composite goal
both run the leaves on WASM and the tail on the interpreter. From 0.3, `for`, `when`/`choose` and the run-wide counters
are scheduled by the host runtime whatever the backend, and the children they start run on the selected backend. Every
0.3 node is emitted except one shape: a local function past `MAX_FN_LOCALS` (§6), which the emitter declines with
D-123's decline note, so `auto` runs its leaf on the interpreter (D-184).
**R-SBX-17** Only leaf goal bodies in `run`, `test` and `trace` use WASM. Under `velme test` the leaf body of each
example and of each generated input runs on the selected backend, while the examples' expected-value expressions and
every check evaluate on the interpreter (D-80); a test run changes no artifact, lock or store, and only the derived
module cache (R-SBX-13) may be written. Call arguments, composite tails, build verification and `--locked`
re-verification stay on the interpreter, whatever `--backend` says (D-80, D-117). From 0.3, a leaf that declares
effects runs its examples and generated cases on the selected backend too, with the stub or generated effect handler
(§5.1), so effectful leaves are covered by the differential suite; build and test never perform an effect (D-178,
D-184). Mutation and branch coverage analysis and the shortcut probe run on the interpreter only (D-257, D-374, R-RUN-40).
From 0.5 this includes `send` leaves. Tests use verified fixtures and previews use the checked preparation handler.
**R-SBX-18** Output is byte-identical for all three backend values: stdout, the diagnostics on stderr, the exit code,
`--json`, and `trace --json` with its fuel and memory figures, for a success and for every deterministic failure,
except a leaf the WASM backend can't run under `wasm` (R-SBX-02), which is `VL0607` or `VL0801`, and the note on stderr,
or under `--json` in `notices[]` (D-136), of a leaf `auto` ran on the interpreter because of a bug in Velme (D-123).
The rejection of `--backend wasm` and `--backend auto` by `test --mutants` and `test --shortcuts` (`VL0902`, R-CLI-36,
R-CLI-42) is also an exception.
Timings, `VL0603` and `--verbose` notes are outside this rule. Waiting for one of the `MAX_WASM_RUNS` places counts
against the run's wall clock, so `VL0603` can come earlier on WASM. Neither `velme-cli/1` nor the trace has a `backend`
field (D-117, D-121). A run on which a backstop fired (R-SBX-12) is a bug in Velme and is outside this rule; its note is
given as R-SBX-12 says. On a run with neither kind of bug, `notices[]` is byte-identical across backends.
`--mutants` and `--shortcuts` are accepted under `--backend interp`. With `--backend wasm` or `--backend auto`, they return
`VL0902` (D-257 (4), D-374).

## 3. Value layout (ABI)

Chosen: a **type-directed in-memory layout** that both sides share. The host writes inputs directly into the module's
linear memory in this layout and reads the result back; the module never parses JSON or a tagged format.

| Type | Layout (little-endian, 8-byte aligned slots) |
|---|---|
| `Number` | 16-byte, 8-aligned slot: two `i64`, `lo` then `hi`. `lo` = magnitude bits 0..63; `hi` = magnitude bits 64..95 in its low 32 bits, the scale in bits 32..39, the sign in bit 63. One canonical form per value (D-113) |
| `Boolean` | `i32` 0/1 |
| `Nothing` | zero-size; a `List<Nothing>` is its length |
| `T?` | one 8-byte slot holding an `i32`: 0 = nothing, otherwise the address of the `T` slot, which for a record is the record itself. An absent `T?` takes the 8 bytes it is charged (30 §7.1, D-119) |
| `Text` | `i32 ptr, i32 len` → UTF-8 bytes |
| `List<T>` | `i32 ptr, i32 len` → `len` contiguous `T` slots. Every list, the empty one too, has its logical size (30 §7.1) as an `i64` in the 8 bytes before its items, so charging a value that holds the list never walks it, and `ptr` is never 0 (D-119) |
| record | its logical size (30 §7.1) as an `i64`, then its fields in declared order, each in its slot, so charging a value that holds the record reads one `i64` whatever the record's width (D-119) |

Why: the types are statically known on both sides, so tags and a decoder inside WASM are unnecessary; emitting
typed loads/stores is simpler than emitting a parser, and the encoding is canonical by construction (deterministic).

**R-SBX-03** Module exports exactly: `memory`, `velme_alloc(size: i32) -> i32`, `velme_run(input_ptr: i32) -> i32`
(pointer to the output's slot: a record's own address, and the result slot of R-SBX-19 for any other type), and five
mutable globals, `velme_fuel_left`, `velme_memory_left`, `velme_reason` and, from 0.3, `velme_depth_left` and
`velme_heap` (D-113, D-119, D-184, D-204). The first two are `i64`, read as unsigned; `velme_reason` and `velme_depth_left` are `i32`. The host sets the
first two from the run's limits and `velme_depth_left` to `max_recursion_depth` before it calls `velme_run`, and reads
those four afterwards,
also after a trap: fuel used, memory used and the trap reason come from the first three, and `velme_depth_left` is
back at `max_recursion_depth` after a normal return, and at 0 after reason 5. Limits are never baked into a module, so
a module is a pure function of its IR. The `i32` global `velme_heap` holds the allocator's next free address; the
host treats it as read-only, to check `effect_take`. Allocation is a bump allocator; nothing is freed — each invocation gets a fresh
instance. `input_ptr` is the address of the inputs, each in its slot in declared order, in memory the host got from
`velme_alloc`, which charges nothing. The host writes the size prefix of every list and record among them (§3, D-119). The memory declares no maximum and grows as the allocator needs.
Map and Entry layouts ([RFC 0003](../../../rfc/0003-maps-and-group.md), D-219): a Map is an `i32` pointer to logical size (`i64`), entry count, insertion-ordered key/value slots, then an `i32` index of entry positions in internal key order (canonical Number bit pattern or Text bytes for earlier files). Header ≤ 16 and index slot ≤ 8 bytes fit the charge. Entry has size prefix, key slot and value slot like a two-field record. Build by merge sorting within each node's R-RUN-39 frame; look up by binary search. `group_by`, `to_map`, and `map_lit` push those frames and nothing spills outside them (R-SBX-19); the shared fuel and memory charges apply (R-SBX-05).

Only under `velme/0.6` the host and module exchange R-TYP-39 maps in that layout with
key-ordered slots and their index, including inside other values. Use code point order for Text
and day order for Date. For equality traverse the paid index in this order and exact numeric order
for canonical Number keys in bodies, even across zero. Physical order may differ only with identical
traversal and metering without sorting for equality (D-404). Preserve insertion order for body builders.
For raw map decode, pay the ordering term at each `}` before sorting in the current frame, check for
repeats and discard the index on pop. Short fuel traps with reason 1 before sorting. While scanning,
sum the result’s total logical memory and remaining boundary-pass fuel (all R-RUN-04/R-RUN-39 terms
except the prepaid ordering terms). Once the whole document is valid, charge that memory total
(`VL0604`), then that fuel total (`VL0601`), matching 0.5 `decode`, and build the result layout above
in one linear read, sorting each map at its closing brace with no further scratch charge and no
`map_work` request (R-SBX-12, R-SBX-19). Typed argument receipt and goal return apply R-RUN-04 and
R-RUN-39’s walk unchanged. A field's JSON key never changes its declared slot.
Exchange `Instant` as signed whole milliseconds in the 16-byte canonical Number slot `n`, scale 0
and inclusive range −62135596800000 to 253402300799999 (D-406). Validate type-directed on
readback. A malformed or out-of-range slot is `VL0607`. Emit operations under R-SBX-08 with trap
reasons and marshalled operands sufficient to reproduce native `VL0602` diagnostics. Both engines use the goal's unit
(R-IR-40) and agree on results, traces, fuel, memory, scratch and first failures.

**R-SBX-19** Linear memory holds only (a) the values 30 §7.1 charges, each in no more than its charged size,
bump-allocated, effect results included (§5.1); (b) the invocation's inputs, written by the host; (c) literal data
segments; (d) the **scratch region**: a fixed base frame of 88 bytes, then a scratch stack of `SCRATCH_STACK_BYTES`,
never bump-allocated. `group_by`, `to_map` and `map_lit` each push their R-RUN-39 frame here. S, the size of the region, is 88 + `SCRATCH_STACK_BYTES`. Nothing else takes memory that grows
with fuel or with input size (D-90, D-113, D-119, D-184).
`SCRATCH_STACK_BYTES` is 16 MiB, a constant shared with the interpreter (D-54, D-182; 30 R-RUN-39). P4g measured the
region against D-134's workloads and kept 16 MiB: it adds about 5 µs to a run (instantiate and run, about 15 µs a leaf
of the examples against 10 µs at the 4 MiB fallback), which doesn't show in D-134's `velme test` figures, whose noise
between runs is milliseconds (D-184). The constant is in `contract_key`'s budget document as `scratch_stack_bytes`
(32 R-ART-23), so a change re-keys every goal like any cap change.
The region starts at address 0, the literal data follows it and the bump allocator starts after that, so every instance
starts with at least S bytes of memory; untouched pages are zeroed lazily on Linux and macOS. The base frame holds, at
offset 0, the address of the top frame, which is 0, the base frame's own, while no frame is open; at offset 8, an `i32`
count of the bytes the open frames take, the interpreter's counter, so the next frame starts at 88 plus it; at offset
16, 48 bytes for host-call marshalling outside any collection node; at offset 64 the result slot (24 bytes): the slot of
an output that is not a record, with the `T` of a present `T?` right after it. A record is never in a frame — a record
output is returned by its own address (R-SBX-03) — so no record type is too wide for one (D-119). The base frame is
outside the stack's budget; the interpreter has no counterpart, and needs none.
Every collection node (`map`, `filter`, `find`, `reduce`, `all`, `any`, `sort_by`, and the comprehensions that lower to
them) pushes a frame when it starts and pops it when it ends, failing or not: a 64-byte header, then 24 bytes per item
of the list it visits, the interpreter's 64 + 24 × n (30 R-RUN-39). The header holds, at offset 0, an `i32` that is 0,
or 1 + the index of the element whose lambda the node is running (the visiting index); at offset 8, the address of the
frame below; at offset 16, 48 bytes for host-call marshalling. The item area holds sort order and keys, filter
selection, and `map` results until their list is charged. A push bumps the count of open bytes, and emitted code checks
it against `SCRATCH_STACK_BYTES`, the region's end: past it, `velme_reason` is 6 and the module traps, which the host
maps to `VL0610` with the "nested too deeply" message and the same `velme-builtins` failure as the interpreter (D-114).
The push comes after the node's entry fuel and all its operands (`list`, then `reduce`'s `init`) and before any element
is visited (D-88, D-182, D-195). A pop restores the count, and the top frame from its link.
Neither touches `velme_memory_left`: the stack has its own budget and is not charged as memory. A local function called
inside a lambda pushes its frames above its caller's, so no frame is reused, nothing is copied, and nothing is declined.
A list that `decode` reads doesn't know its length when it starts, so it pushes a 64-byte frame at its `[` and grows it
by 24 bytes as each item is appended, with the same budget check at each growth (`VL0610`); its item slots collect
there until `]`, then move into one charged allocation, and the frame pops. A list inside an item pushes above it and
pops before the outer list appends again, so the growing frame is always the top one. The interpreter counts the same
64 + 24 per item at the same points (D-184). A skipped member records each open list or object as one bit on the current decode frame, or on a new 64-byte frame when none is open. The frame grows by 8 bytes as depth enters each group of 64, with the same budget check, and shrinks when that group closes (D-197).

Only under `velme/0.6`, a raw map pushes 64 bytes at `{` after the starter debit, even when empty.
An open raw map frame is a decode frame for skipped members (D-197), so skipping inside it adds
only the 8-byte groups. Check the member limit immediately after accepting each comma, before
looking at what follows (so `{"a":1,}` and `json_items('[0,]')` at limit 1 trap with reason 8).
Read a Date key by R-TYP-36 as soon as its string ends (`nothing` before the value’s debit). After
decoding both key and value and popping child frames, grow by 48 immediately before each append,
including repeats. Check every push and growth (reason 6). At `}` debit `(L(n) + 1) × Σ w(kᵢ)`
including repeats (reason 1 before sorting on exhaustion). Sort and check repeats within the frame.
Pop on every exit, keeping no index. While scanning, add up the result’s total logical memory and
the remaining boundary-pass fuel (everything except those prepaid ordering terms). Once the whole
text is valid, charge the memory total (`VL0604`, reason 2), then the fuel total (`VL0601`,
reason 1), matching 0.5 `decode`, and build the value in one linear read, sorting each map at its
closing brace. Charge no further scratch: the build opens the same frames as the scan. Neither pass
requests `map_work`. No extra storage or change to `StoreLimits`. For a decoded list rebuilt by the
map-bearing decode the single charged allocation is the one in 30 §7.1. JSON pieces use the
decoded-list and skipped-content frames at R-BLT-48’s charge points.

After a trap the host walks the frames from the top through their links, innermost first, to name the items of the
failure (language/14 R-BLT-07, D-118); R-SBX-11 lists what it refuses.
**R-SBX-04** The host validates every pointer/length it reads back against memory bounds; an out-of-range result, or a
`Number` that is not in its canonical form (D-113), is `VL0607` (a backend bug, never user-visible data corruption).
A `Date` slot (an integer Number holding the day number, below) is read back type-directed: scale 0 and a value
within −719 162…2 932 896, else `VL0607`.

**Dates (`velme/0.4`, D-236, INV-3, D-184).** `Date` is erased to an integer Number holding the day number, as a
Domain is erased to its base: equality, ordering, `sort_by` keys and Map keys (insertion-ordered, R-IR-33) reuse the
Number paths unchanged. `field` on a Date, every Date builtin, `to_text(Date)` (`velme.to_text` stays Number-only),
JSON encoding and `decode` are emitted code working on the integer, not host imports, with the interpreter's
value, fuel, memory and full diagnostic at the interpreter's charge points (`runtime/30` R-RUN-04). `today()` is the
one new import, `velme.effect_today` (§5.1): a module converting `now_ms` in its own code would bypass a `today()`
stub. Output bytes are measured host-side on canonical JSON, so erasure is invisible there.

## 4. Code generation & validation

**R-SBX-05** The emitter instruments Velme fuel and memory explicitly: each IR node takes its cost from the shared cost
table (30 R-RUN-04) off `velme_fuel_left`; each value creation takes the 30 §7.1 size off `velme_memory_left`, so
memory used is the cumulative bytes allocated (30 §7.1, D-53). Map builders and readers use the shared map costs; the WASM backstop covers a 64-byte key comparison per fuel unit (D-214). Immediately before a sort with an outstanding ordering debit, after scratch entry and all key/value evaluation, the emitter calls the internal `velme.map_work` metering import with the occurrence count and sum of key weights (D-222, §6). It changes no Velme counter and preserves size, memory, then remaining-fuel failure ordering. Immediately before the sizing pass of `split` and `split_csv`, `velme.scan_work` receives the input byte length (D-234, §6); for CSV the sizing prologue requests it before the existing prepaid input-byte charge, so a positive grant remains terminal. This preserves every Velme charge and counter. For `group_by`, `to_map` and `map_lit`, charge 1 fuel at entry; charge 1 per element as visited for the first two (none for `map_lit`), and `(L(n) + 1) × Σ w(kᵢ)` after result memory (R-RUN-04). Crossing a limit leaves that global at 0, sets
`velme_reason` and traps; the host maps the reason to `VL0601`/`VL0604` (D-119). A total of bytes that would pass
`u64::MAX` is past every limit, on both backends. The reasons are: 0, the module raised
nothing; 1, out of fuel (`VL0601`); 2, out of memory (`VL0604`); 3, a state the emitted code rules out (`VL0607`); 4,
the host refused to grow the memory (the `StoreLimits` backstop, R-SBX-12); from 0.3, 5, an `apply` past
`max_recursion_depth` (`VL0610`, §6), and 6, a scratch-stack push past its budget (`VL0610`, R-SBX-19) (D-184); 7,
`split` by an empty separator (`VL0602`), and 8, a list (also a map only under `velme/0.6`) past `max_list_size` (`VL0606`), whose item count the module
writes as an `i64` into the top frame's marshalling bytes, the base frame's when none is open, before it traps (D-198).
The following `i64` is 1 for `split`/`split_csv`, which stop counting at `max_list_size` + 1 and report "more than N
items", with N = `max_list_size` (D-233, amending D-198); earlier units keep flag 0 for every other producer and the same messages.
Only under `velme/0.6`, reason 8 carries the following count and flag in the same two `i64` slots:

| Flag | Count | Producer |
|---|---|---|
| 0 | exact items | other list producers, including list `concat` and list constants |
| 1 | `max_list_size + 1` | `split`, `split_csv`, `json_items` |
| 2 | exact entries | map builders, constants and typed boundary checks |
| 3 | `max_list_size + 1` | raw map decode |

Exact map failures (2) render “{count} entries” with `reference/90`’s map message; capped failures
render “more than N items” (1) or “more than N entries” (3), with N = `max_list_size`. Never scan on for an exact count.
Stop immediately after accepting the comma at `max_list_size`, before looking at what follows, in `json_items` and raw map decode.
From 0.4 Text/CSV (D-224–231), each `VL0602` message of `replace`, `at`, `slice`, `round` and `to_fixed` (`language/14`
R-BLT-27–30) uses reasons 9, replace an empty text; 10, a non-whole list index; 11, an out-of-range list index; 12, a
non-whole slice bound; and 13, invalid places for `round` or `to_fixed`. Reason 11 writes the index's two `i64`
Number words followed by the list length as an `i64`; reason 13 writes the input Number's two words followed by
the places Number's two words. They use the same marshalling bytes as reason 8, so the host renders the
interpreter's exact message. The other Text/CSV reasons name no operands. Each Text/CSV builtin is a hand-written
function of the runtime module charging the interpreter's fuel at the same points (R-RUN-04's
Text/CSV order), and `replace`, Text `contains` and `split` share one linear-time text search within the fuel product.
Reasons 14–17 report Date arithmetic errors (`VL0602`) for `date`, `add_days`, `add_months` and `add_years`,
respectively. The emitted code checks the operands and result and traps with the Number operands in the same
marshalling bytes. Reason 14 writes the year, month and day. Reasons 15–17 write the day number and shift.
The host uses them to render the interpreter's exact message.

Only under `velme/0.6` two more reasons give `VL0602`. Use the same 48 marshalling bytes, in the
order shown, with `i64` tags and counts, canonical 16-byte Number slots and §3 Text slots:

- **18**, Text access. Write kind (fractional index, index outside `[-n,n)`, fractional start or
  fractional end), offending Number and scalar count `n`. List operations keep reasons 10–12.
- **19**, Instant. Write operation and failure kind (invalid computed offset or out-of-range
  result), then the checked operands in call order. For `parse_instant` write the Text and supplied
  offset if present, distinguishing the two arities in the operation. For `from_unix` write seconds,
  for `add_seconds` the Instant and seconds, for `date_of` and `hour_of` the Instant and offset,
  for `format_instant` the Instant, pattern and offset. The largest payloads (`add_seconds`:
  `8 + 8 + 16 + 16 = 48`; `format_instant`: `8 + 8 + 16 + 8 + 8 = 48`) each fit in 48 bytes. Malformed timestamp text alone gives `nothing`, no trap.
  Clock handler failures travel through the effect import (§5.1).

One
paid fuel unit covers at most a
constant number of emitted instructions, whatever the program's types (§6, D-115, D-119).
The cost table is one constant set in `velme-builtins`, depended on by both `velme-interp` and `velme-wasm` (D-54).
**R-SBX-06** `Number` arithmetic and comparison give the bits of the `velme-builtins` code the interpreter runs (D-36).
`num_mul`, `num_div` and `num_neg` are host imports. Add, subtract and compare are emitted functions of the module
(D-126) that compute the common case themselves — two operands of one scale whose magnitudes are below 2^62 (below 2^63
to compare), except a sum at a scale above 0 that ends in the digit 0 — and call `velme.num_add`, `num_sub` or `num_cmp`
for everything else. In the common case the exact result is an `i64` that needs neither rounding (R-TYP-04) nor
normalizing (R-TYP-06, D-113), so it cannot fail; only an import fails. Either path is charged the node's Velme fuel and
memory and nothing else (R-SBX-05). Emitted code assumes canonical operands (D-113); a non-canonical slot is `VL0607`
where the host decodes it: an import, or the result. An import that fails — division by zero or overflow (`VL0602`), or
an argument another import of §5 refuses
(`VL0602`, `VL0606`) — does not return: the host keeps the `velme-builtins` error, whose message names the operands, and
raises the trap itself, and `velme_reason` stays 0 (D-119). Numbers cross these imports, and
the other imports of §5, as values — two `i64`, `lo` then `hi` (§3), never through linear memory (D-90, D-112).
`==` and `!=` on two `Number`s compare their slots, since a value has one canonical form (D-113).
**R-SBX-07** The emitter uses only: MVP instructions except any `f32`/`f64` operation (`Number` is decimal, D-36), multi-value, bulk
memory, mutable globals. No threads, SIMD,
relaxed SIMD, reference types, exceptions or tail calls in v0.1, and no start section, so nothing runs when a module is
instantiated (D-115). The setup before `velme_run` (`velme_alloc` and setting the globals) runs on Wasmtime fuel of
its own, 4 × its fixed instruction term plus a unit a byte of m for growth, not on the backstop; running out of it is
`VL0607`, and what it used comes out of the backstop (D-115). `wasmparser` validates every module with exactly this feature set before it is cached or
instantiated.
**R-SBX-08** Host imports, under module `velme`, do scalar work only: each does a constant amount of host work per
call, so Velme fuel stays a true bound on the run (D-112), except `velme.pow`, which does bounded, not constant, host
work (|n| ≤ 1000, base under 2^96, worst case about 0.7 ms in release, D-168), so a loop of worst-case calls can reach
the `max_wall_clock` watchdog (`VL0603`) before `VL0601`. Apart from the internal constant-work `velme.map_work` and `velme.scan_work` metering imports (D-222, D-234), they are the imports of §5, implemented by `velme-builtins` —
the same Rust code the interpreter calls — so their semantics cannot diverge. Everything that walks a `List` or a
`Text` is emitted WASM: the list and text builtins, the character count of `length` included, equality on composite
values, and the collection nodes (`map`,
`filter`, `find`, `reduce`, `all`, `any`, `sort_by`, `group_by`, `to_map`, `map_lit`); map readers are emitted too; `sort_by` is an emitted stable merge sort. From 0.3, `decode`,
`encode_json`, `split`, `to_number` and `header` are emitted too, never imports (D-112, D-184): `decode` is
type-directed, one emitted routine per type reachable from its `as`, which don't recurse, since types are not
recursive; it passes over skipped members iteratively, keeping one bit per open level on the scratch stack (30 R-RUN-39, D-197);
it parses numbers into the canonical slot (D-113), an inexact one giving `nothing`; and it tracks the fields of a record
it has seen in a bitset, for the missing-field and duplicate checks. `split`'s two failures are trap reasons 7
and 8 (R-SBX-05, D-198). `encode_json` measures, then writes, inside its
one charge, rendering numbers through `velme.to_text` into its frame's marshalling bytes. Their values are
bump-allocated and charged their 30 §7.1 size, the interpreter's figure. Emitted code charges
fuel and memory from the shared cost constants (R-SBX-05), and the differential suite (§8) holds it equal to the
interpreter. **Effect imports** (§5.1) are the one exception to constant host work: their work before I/O is bounded by
the argument's in-bounds length (D-204), with copying outside the watchdog pause; the handler applies the fixed
path/URL floor before I/O. Their work after I/O is proportional to the
result's bytes, which are charged fuel. Send preparation reserves the operation before rejecting an overlong operand,
whose length is checked without copying it. Their I/O wait is bounded by `fetch_timeout` and `fetch_max_wait`, and a read's
by regular files of at most `read_max_bytes` (D-184).

**Local functions** (0.3, D-184). Each function of a `letfn` group (`compiler/21`) is one WASM function of the module.
Parameters and the output cross as their flat values, as emitted code holds them: a `Number` as two `i64`, a
`Text` or a list as its `i32` address and `i32` length, a `T?` as an `i32` tag then the flat value of its `T`, a
`Boolean` as one `i32` and a record as its `i32` address (§3); inputs are
read through `input_ptr`, kept in a module global. `apply` runs in the interpreter's order (30 §7): it takes its entry
fuel off `velme_fuel_left` (reason 1, `VL0601`), evaluates the arguments left to right, then checks
`velme_depth_left`: if it is 0, it sets `velme_reason` to 5 and traps, which the host maps to `VL0610` with the same
`velme-builtins` failure as the interpreter (D-114), so the wording is identical; otherwise it decrements it. The
function's return increments the global. Stack use is bounded as §6's WASM stack row says.

## 5. Host imports (whitelist)

The whitelist is this table and nothing else: 32 imports under `velme/0.6`, 31 otherwise (D-112, D-184, D-222, D-234, D-240, D-249). `n` is a `Number` passed as two `i64`, `lo`
then `hi` (§3). Every import since 0.1 is pure and deterministic, and is charged as the IR node or builtin that uses it. `map_work` and `scan_work` are internal engine metering, not language builtins.
The `effect_*` imports use the run's effect handler (§5.1). Send preparation meters bounded operand validation
and uses the same handler and validation order as the interpreter (R-SBX-08, R-RUN-42).

| Import | Signature | Since | Notes |
|---|---|---|---|
| `velme.num_add`, `num_sub`, `num_mul`, `num_div` | `(n, n) -> n` | 0.1 | R-SBX-06; overflow or division by zero is `VL0602`; `num_add` and `num_sub` outside emitted code's common case (D-126) |
| `velme.num_neg` | `(n) -> n` | 0.1 | R-SBX-06 |
| `velme.num_cmp` | `(n, n) -> i32` | 0.1 | the order of the two numbers: exactly -1, 0 or 1 (D-119); outside emitted code's common case (D-126) |
| `velme.abs`, `floor`, `ceil`, `round` | `(n) -> n` | 0.1 | language/14 |
| `velme.clamp` | `(n, n, n) -> n` | 0.1 | `x`, `low`, `high`; `low > high` is `VL0602` |
| `velme.pow` | `(n, n) -> n` | 0.1 | `x`, `n`; integer-valued \|n\| <= 1000, 0^-k and overflow `VL0602` (D-168) |
| `velme.random` | `(n, n) -> n` | 0.1 | `seed`, `index` (D-22) |
| `velme.to_text` | `(n, ptr: i32) -> i32` | 0.1 | writes the text, at most 48 bytes, into the scratch frame at `ptr`, returns its byte length |
| `velme.range_len` | `(n) -> i32` | 0.1 | checks the argument of `range` (`VL0602`, `VL0606`) and returns the length; the list is built by emitted code |
| `velme.effect_now_ms` | `() -> n` | 0.3 | the run's frozen clock (`clock`) |
| `velme.effect_now` | `() -> n` | 0.6 | the run's frozen clock as an Instant (`clock`, R-BLT-46) |
| `velme.effect_today` | `() -> n` | 0.4 | the UTC day number of the run's frozen clock, an integer Number (`clock`, R-BLT-38) |
| `velme.effect_fresh_seed` | `() -> n` | 0.3 | derived from the run seed, invocation path and ordinal (`random`, D-173) |
| `velme.effect_read_text` | `(text: i32) -> i32` | 0.3 | stages the result; returns its ABI size in bytes, or -1 for `nothing` (`read`) |
| `velme.effect_list_files` | `(text: i32) -> i32` | 0.3 | stages a `List<Text>`; returns its ABI size (`read`) |
| `velme.effect_fetch_text` | `(text: i32) -> i32` | 0.3 | as `effect_read_text` (`fetch`) |
| `velme.effect_fetch` | `(text: i32) -> i32` | 0.3 | stages an `HttpResponse`; returns its ABI size (`fetch`) |
| `velme.effect_take` | `(dst: i32, size: i32) -> i32` | 0.3 | directly after its allocation, writes the staged result at `dst` in the §3 layout, size prefixes included; requires `dst + round8(size) == velme_heap`; returns the result's slot address |
| `velme.map_work` | `(n: i32, weights: i64) -> ()` | 0.4 | internal terminal-work metering only (D-222, §6); no Velme fuel or memory charge |
| `velme.scan_work` | `(bytes: i32) -> ()` | 0.4 | internal pre-size scan metering for `split` / `split_csv` only (D-234, §6); no Velme fuel or memory charge |
| `velme.effect_post_json`, `effect_notify`, `effect_put_json`, `effect_patch_json` | `(label: i32, path: i32, body: i32) -> i32` | 0.5 | returns `true` after staging (`send`) |
| `velme.effect_delete` | `(label: i32, path: i32) -> i32` | 0.5 | returns `true` after staging (`send`) |
| `velme.effect_request` | `(label: i32, method: i32, path: i32, body: i32) -> i32` | 0.5 | stages an `HttpResponse`; returns its ABI size (`send`) |
| `velme.log` | — | Future | would be an effect |
| `velme.call` | — | Future | composite goals stay host-scheduled |

**R-SBX-09** `random` is a pure builtin (D-22); effectful host functions are the `effect_*` imports of §5.1. The
`Linker` defines only the listed imports. After `wasmparser` validation (R-SBX-07) and before
Wasmtime compiles a module, the host scans the module's imports against the whitelist: an import outside it is `VL0801`
naming the import, and so is an effect import whose capability isn't in the goal's IR `effects`, so a module can't
import more than its validated IR declares; the module is neither compiled nor run (INV-4, D-116, D-184). The effect
handler checks the grant again at each call, including `clock` and `random` (R-SEC-16). The mapping is
`effect_now_ms`, `effect_today` and (only under `velme/0.6`) `effect_now` → `clock`, `effect_fresh_seed` → `random`, `effect_read_text`/`effect_list_files` → `read`,
`effect_fetch`/`effect_fetch_text` → `fetch`; `effect_post_json`, `effect_notify`, `effect_put_json`,
`effect_patch_json`, `effect_delete` and `effect_request` → `send`. `effect_take` requires `read`, `fetch` or an
authorized `effect_request` import. The scan runs on every load,
before even a linked-cache lookup (the cache key is bytes alone); emitted modules import only the operations they
use (D-204). The entry point that takes raw module bytes is private to
`velme-wasm` and tested inside it; no public API runs bytes the emitter did not produce. `map_work` trusts the emitter's weight sum and `scan_work` its input byte bound within checked scalar bounds; neither is an execution API for arbitrary external WASM (D-222, D-234). Only IR using `split` or `split_csv` emits a `scan_work` import.
**R-SBX-10** No WASI is linked: no filesystem, network, environment, clock or process (INV-4).

### 5.1 Effect imports (D-184, D-240, D-249)

An effect operation (`compiler/21` `effect` node) is a call of its import. A Text argument crosses as the `i32` address
of its `(ptr, len)` slot in the top scratch frame's marshalling bytes, checked like `to_text`'s pointer
(R-SBX-11). One call runs in the interpreter's order (D-173):

1. Emitted code takes the node's entry fuel (1). Out of fuel is `VL0601`, and nothing is performed.
2. Emitted code calls the operation's import. The host checks the argument slot's pointer, its in-bounds byte
   range (R-SBX-04) and UTF-8; a malformed slot is `VL0607`. The whole Text goes to the handler, which applies
   the 1 024-byte path / 2 048-byte URL floor before any I/O: `VL0803` on both backends, or `VL0505` under
   verification (D-203, D-204).
3. The host uses the number of earlier operation imports as the ordinal (from zero), increments it, and calls
   the handler with the invocation path, the ordinal, the
   operation and the argument. The handler checks the grant and the limits, performs or stubs the operation, and
   records the event.

   For `send`, evaluate all operands before marshalling them into consecutive slots, one slot per Text. The host
   checks each exact slot and all byte bounds. It checks UTF-8 for in-cap text and hands over-cap lengths to the
   common handler without copying the text. Once all slots pass these ABI checks, assign the ordinal and follow
   R-RUN-42's stop, reservation and validation order. A malformed slot fails with `VL0607` before the handler.
   A staged operation returns scalar `true` after staging. `effect_request` stages `HttpResponse` for the same
   `effect_take` protocol as `effect_fetch`. Pending-response and destination checks apply to both.
4. The host charges the result's fuel (⌈bytes/64⌉ + 1 per list item or header) off `velme_fuel_left`, then its 30 §7.1
   size off `velme_memory_left`, using the same `velme-builtins` sizing function as the interpreter. Either
   shortfall sets that global to zero and traps with the kept `VL0601` or `VL0604`, reason 0. Size arithmetic
   saturates in `u64`; narrowing to `i32` happens only after these charges (D-204).
5. Emitted code bump-allocates the returned size without another charge and, directly after its allocation, calls
   `velme.effect_take(dst, size)`,
   which writes the result in the §3 layout, size prefixes included, and returns its slot address. A size different
   from the staged size, a `dst` not 8-aligned, below the heap start or out of bounds, a destination whose
   `dst + round8(size)` differs from `velme_heap`, or nothing staged (including a second take) is `VL0607`. Another operation import while a result is staged, or a normal return from
   `velme_run` with one staged, is also `VL0607`. `nothing` and scalar operations stage nothing (D-204).

**Memory.** An effect result is produced during the invocation and is charged like a value, not like an input: WASM
charges the interpreter's figure, so the result is a charged value in D-90's sense (a). Its ABI bytes never exceed its
charged size (D-53), so `max_memory` already covers it; `StoreLimits` gains no term, and scratch is not used, so the
64 MiB ceiling of `read_max_bytes` needs no frame of that size. The two-step `effect_take` keeps allocation in emitted
code: the host never re-enters the module.

**Failures.** Any handler `Failure` crosses unchanged, including its code, message and help (`VL0505`,
`VL0607 EffectUnavailable`, `VL0608`, `VL0609`, `VL0611`, `VL0803` and `RunStopped` included), with the frame walk's
"at item" notes. The host adds only its own `VL0601`/`VL0604` result-charge failures, with `velme_reason` 0
(R-SBX-11 (1), D-204). Recording the operation and its outcome belongs to the shared handler.

**The handler.** `velme-wasm` takes an `Arc<dyn EffectHandler>` in its run call and keeps it in the `Store`'s data; the run owns its invocation path (D-200). The trait
and its value types live in `velme-builtins` (D-114), so `velme-wasm` doesn't depend on `velme-runtime`, and the runtime
passes the same `Metered` wrapper as for the interpreter. Imports call `EffectHandler::perform_with_stop`,
never the underlying runtime handler directly, so watchdog pauses and whole-run stops apply on both backends. No crate edge is added (INV-9).

**Path and ordinal.** The runtime passes the leaf's invocation path. The host keeps one ordinal per instance, which is
fresh per invocation, starting at zero: the number of earlier operation imports. A failing handler call counts;
`effect_take`, entry-fuel failure and malformed-slot failure do not (D-204).
Emitted code evaluates in IR order (30 R-RUN-02), so (path, ordinal) equal the interpreter's. Seeds, stubs, generated
draws of `fresh_seed`, records and replay all key on them, so traces match.

**Watchdog.** Time a `fetch` waits inside the supplied effect handler is excluded from the watchdog, as on the
interpreter: the shared watchdog's clock stops while at least one fetch is waiting (30 R-RUN-24, R-RUN-32), and the epoch
callback asks it (§6). Every other operation's time counts, and once the watchdog has fired no further operation is
performed, on either backend.

## 6. Wasmtime configuration

| Setting | Value | Why |
|---|---|---|
| `consume_fuel` | On. Initially grant `B0 = max_fuel × K + A + 8 × m`, saturating, with K = 4 × the most instructions one paid Velme fuel unit covers, A = 4 × what runs unpaid (the one `sum` paid after its work, `velme_alloc` and storing the result), and m the run's `StoreLimits` memory figure. Immediately before map sorting with an outstanding ordering debit, after all key/value evaluation, let `C = (L(n)+1) × Σw(kᵢ)` and `r` be remaining Velme fuel. For `n ≥ 2` and `C > r`, the whitelisted metering import adds `K × (C−r)` to remaining Wasmtime fuel, once per invocation. It changes no Velme counter. The invocation then performs the specified size, memory, and remaining-fuel checks and cannot return normally. Otherwise no allowance is added. Wasmtime instruction, bulk-memory, and growth costs remain unchanged. For the `split` / `split_csv` sizing pass, `scan_work` adds `K × max(ceil(bytes/64)−r, 0)` engine fuel; CSV requests it before its prepaid input-byte charge. Total granted fuel includes the actual map-work and scan allowances. (D-115, D-120, D-222, D-234.) | backstop only; Velme fuel (R-SBX-05) is the deterministic limit, and a legal program never reaches the backstop |
| `epoch_interruption` | on; ticker thread increments every 10 ms; the deadline is one tick, and at each deadline a callback asks the run's shared watchdog (30 §7), which reads the injected clock: it either allows one more tick or stops the module. The watchdog pauses while a fetch import's handler waits, so time inside a fetch is excluded, as on the interpreter (§5.1, D-184, 30 R-RUN-24). The first deadline is the call of `velme_run` itself, so a run that starts past its time is stopped before it runs; deadlines before it (instantiation, writing the inputs) only move on, and that setup is bounded by its own fuel (R-SBX-07) | wall-clock safety net → `VL0603` (D-10, D-51, D-115); tests drive it with the fake clock |
| Wasm features | every feature off, then exactly the R-SBX-07 set on: threads, SIMD, floats, sign extension and saturating conversions are off in Wasmtime too | determinism (R-SBX-07, D-120) |
| `StoreLimits` | memory ≤ `max_memory` + the ABI bytes of the invocation's inputs + the data-segment bytes + S (88 + `SCRATCH_STACK_BYTES`, R-SBX-19) + a fixed overhead of 1 MiB, rounded up to 64 KiB pages, and under 4 GiB; 1 memory, no table, 1 instance. Effect results are charged values and add no term (§5.1) | host-side backstop behind the deterministic memory counter → `VL0604` (D-53, D-90, D-113, D-120, D-184) |
| Memory reservation | the `StoreLimits` memory figure at the system cap `max_memory`, one figure for the engine, not Wasmtime's 4 GiB default; memory may move, so a run whose inputs or literals take it past that grows by moving. The runtime's limits are always within the system caps. From 0.3 it grows with S, by about 15 MiB | no address space beyond what a run may use (D-113, D-120, D-184) |
| WASM stack | 4 MiB. Emitted code recurses only through `apply`, at most `max_recursion_depth` frames deep: each function of a `letfn` group is one WASM function of the module, the emitter bounds each to at most `MAX_FN_LOCALS` WASM locals (a named constant of `velme-wasm`, 1 024, its parameters included) and declines a function past it (R-SBX-02), and with the 64-level body bound 256 frames fit the stack; a test runs the deepest case on WASM, and a stack overflow stays `VL0607`, a bug (30 R-RUN-25's WASM figure). P4h measured that case, 256 frames of a function holding about 1 000 values live across its `apply` under a 64-level body, at about 2.7 MiB, so 1.3 MiB is left for `velme_run` and the runtime functions above it. A module runs on a thread of its own with a 6 MiB stack; effect handlers run below the module's frames, within the 2 MiB the thread has beyond `max_wasm_stack`: one of its run threads, of which the sandbox keeps at most `MAX_WASM_RUNS` idle (4). A run waiting inside an effect import retains its `MAX_WASM_RUNS` place, bounding module memory even during I/O waits (D-204); a thread holds nothing of a run once it ends. A panic of the host on that thread goes on in the caller's, never as `VL0607`, and the thread is not kept | fixed, so deep emitted code fails the same way on every host (D-113, D-120, D-133, D-184) |
| `wasmtime` crate | default features off; only `runtime`, `cranelift` and `std`; always built in, with no cargo feature to turn it off | small dependency surface; one build of `velme` (D-116) |
| Instantiation | `InstancePre` per module, fresh `Store` + instance per invocation | no state shared between calls |

The constant-work `map_work` host call recomputes integer `L(n)` and `C`, and reads remaining Velme fuel `r`.
It checks `0 ≤ n ≤ MAX_LIST_SIZE`; `W = 0` when `n = 0`, otherwise
`n ≤ W ≤ n × (1 + ceil(h/64))`, where `h` is current linear-memory size. All arithmetic is checked.
For an allowance it adds `K × (C−r)` to the current remaining engine fuel, never restoring spent fuel or clipping
a legitimate grant. Only one positive allowance is permitted per invocation; any subsequent request or normal return
is `VL0607`. No user expression or callback runs between that allowance and the existing final checks (D-222).
Only under `velme/0.6`, neither raw map scanning nor the linear decode build requests `map_work`.
Each raw close pays before sorting, and typed boundary passes reuse the map’s paid index with no
sort or allowance. The terminal allowance for map builders (`group_by`, `to_map`, `map_lit`) is
unchanged.

The constant-work `scan_work` call checks `0 ≤ bytes ≤ h`, reads remaining Velme fuel `r`, and computes
`S = ceil(bytes/64)`. Checked arithmetic adds `K × (S−r)` to current engine fuel only when `S > r`.
The emitter requests once per sizing invocation, immediately before the `split` count/search pass; CSV requests
in the sizing prologue before its input-byte charge. No other Text/CSV scan needs an allowance: text transforms,
search/replace and parsing prepay byte work; `join` prepays each item before its sizing walk; list operations
pay for visited items and numeric formatting has bounded scalar work. Successful `split` output fuel
`1 + ceil(text_bytes × max(separator_bytes, 1)/64) + items` covers `S`, even for a long separator and few items.
CSV input fuel covers `S` before scanning. With a positive grant, split therefore ends in `VL0606`, `VL0604` or the
existing output-fuel failure, preserving its memory-before-fuel order (D-88); CSV ends at its input-fuel failure.
Neither reaches a user expression or returns normally.
Only one positive metering grant of either kind is permitted per invocation; any later metering request or normal
return is `VL0607`. The grant changes no Velme counter or failure order (D-234).

**R-SBX-11** A Wasmtime trap is classified in this order, the first that applies (D-119): (1) a failure an import kept
(R-SBX-06), carried as the trap's own error payload → its `VL0602`/`VL0606` (or `VL0607` for invalid map-work or scan metadata or a repeated terminal request, D-222, D-234), or, from an effect import (§5.1), any handler `Failure` unchanged (plus the
frame walk's item notes) or the host's result-charge `VL0601`/`VL0604`; (2) the watchdog's interrupt (the epoch
deadline) → `VL0603`; (3) Wasmtime out of fuel → the backstop `VL0601`; (4) `unreachable` with `velme_reason` 1 →
`VL0601`, 2 → `VL0604`, 3 → `VL0607`, 4 (`ResourceLimiter` denial) → the backstop `VL0604`, 5 or 6 → `VL0610` (§6,
R-SBX-19), 7 → `VL0602` and 8 → `VL0606`, each with the interpreter's message. For reason 8
use the count, flag and rendering in R-SBX-05. Reasons 9–17, and only under `velme/0.6` reasons
18–19, reproduce the interpreter’s `VL0602` message with R-SBX-05’s operands. (5) anything else — a
stack overflow, an out-of-bounds access, `unreachable` with reason 0 → `VL0607 InternalError` (and is a bug).
The host also reports `VL0607` for: a `left` global above the limit it set, `velme_depth_left` below 0 among them; a
normal return after a positive map-work or scan allowance (D-222, D-234); a reason outside 0..17 (0..19 only under `velme/0.6`); a non-zero reason, or `velme_depth_left` other than `max_recursion_depth`, after a normal return;
reason 1 or 2 with its global not 0, reason 5 with `velme_depth_left` not 0, or reason 8 with a count not above
`max_list_size`, a flag outside 0..1 (0..3 only under `velme/0.6`), or a capped flag with a count other
than `max_list_size` + 1; a visiting index, list length or (only under `velme/0.6`) returned map length above `max_list_size`;
in the frame walk of R-SBX-19, a link outside the scratch region or not below its frame (D-184).
Only under `velme/0.6`, reject malformed reason 18 or 19 payloads with `VL0607`. Check the tag,
arity and kind for that operation, scalar count bounds, canonical Numbers, Instant range and scale,
Text bounds and UTF-8. Require the operands to exhibit the stated failure by R-BLT-43–45 or R-BLT-47.
In earlier units reasons 18–19 and reason 8 flags 2–3 always give `VL0607`.
Decoding the result stops, as `VL0607`, once it passes either of two budgets (D-120). Bytes: the logical size decoded
passes `max_memory` plus what no run is charged for: the logical size of the inputs, the sum of the logical sizes of the
goal's literals as the emitter counts them, and 64 bytes for a scalar output (D-53, D-83, D-89). Items: the items of the
lists of `Nothing` the host makes, which have no size, pass the fuel spent plus the items of the inputs' and the
literals' lists of `Nothing`; a list of a length already made is shared and takes nothing. The `to_text` import refuses
a text longer than the 48 marshalling bytes and a `ptr` that is not the marshalling bytes of the base frame or of a
frame on the chain from the top frame (R-SBX-19); every
`Number` that crosses the boundary, in either direction, goes through the canonical-form check of R-SBX-04.
**R-SBX-12** Only the deterministic limits (Velme fuel, Velme memory) can produce reproducible outcomes; if a backstop
fires first, including host resource exhaustion (memory growth refused by the OS after start), the run is reported as
that backstop's code. A note saying that a backstop fired, which is a bug in Velme's WASM backend, with the `VL0607`
report link, is printed on stderr whatever `--verbose` is, and under `--json` goes in `notices[]` instead; nothing else
changes, in `--json` or in the trace (D-115, revised by D-136 from M8).
Only under `velme/0.6`, include both sorts and the fixed number of linear text reads on decode in
the instruction bound per paid unit K (D-214). At each raw map close debit `(L(n) + 1) × Σ w(kᵢ)`,
including repeats, before sorting or fail with `VL0601` without sorting. Sort within the frame,
check repeats and discard the index on pop. While scanning, add up total logical memory and
remaining boundary-pass fuel; once the whole document is valid, charge memory (`VL0604`), then fuel
(`VL0601`), and build in one linear read with no further scratch charge, sorting each map at its
closing brace. The text is read a fixed number of times at any nesting, never once per map level.
Neither pass requests `map_work`. The backstop must never fire before Velme fuel, even on deeply
nested records and maps around a large Text. `StoreLimits` is unchanged.

## 7. Compiled-module cache

**R-SBX-13** Compiled modules are a **derived** cache (D-12) kept in a **user-level** directory, never inside the
project: `$XDG_CACHE_HOME/velme/wasm/<module-hash>-<compat-hash>.cwasm`, else `~/.cache/velme/wasm/…` by the XDG rule on
Linux and macOS alike, where `module-hash` = BLAKE3 of the emitted module's bytes and `compat-hash` is Wasmtime's
compatibility hash for the engine, so a change to the emitter, to Wasmtime or to the engine configuration gives a new
name (D-116). Emission runs once per IR per process: emitted modules are kept in memory, keyed by the IR hash (from
M8, D-133); only Wasmtime's compiled output is cached on disk. They are never locked, never committed
and may be deleted at any time (D-48).
**R-SBX-20** The cache directory is an option passed to the backend: `velme-cli` passes the user-level directory, and a
test passes a temporary directory or none (no disk cache). The directory is created with mode `0700`, then opened
without following a symbolic link, and checked on that handle: a directory owned by the process's effective user, with
no access for group or others. One that fails is refused and never changed. Every file is reached through that handle:
read only if, opened without following a link, it is a regular file of the same owner that group and others cannot
write; written under a temporary name, mode `0600`, and renamed into place atomically. The backend also refuses a
directory that is not absolute, has a `.` or `..` component, or lies inside the project once both are resolved, checked
when given and again before and after it is made (T-11). A refusal turns the disk
cache off for the process: modules are compiled on every run, and `--verbose` says why. There is no disk cache off Unix
in v0.1 (D-116, D-120).
**R-SBX-14** `Module::deserialize` is used only on files under the configured cache directory, written by this
process's engine configuration: the loader refuses any path outside that directory, and a name mismatch or read error
falls back to compiling the emitted module. Files anywhere under
the project — including `.velme/` — are never passed to `Module::deserialize` (D-48, T-11): a `.cwasm` planted in a
cloned project is never read and the goal is compiled fresh from its validated IR. CI must not restore this cache
across a trust boundary (e.g. from a fork's PR onto a shared runner).

## 8. Differential testing (INV-3)

From 0.4 differential cases cover every map node and reader, repeated keys, `2.5`/`2.50`, maps of maps, and empty `group_by`/`to_map` results, including fuel, memory and scratch failures (D-184, D-219).

Text/CSV (0.4, D-224–231) adds cases for every new builtin and overload, every cell of `split_csv`'s state table
(`language/14` R-BLT-25), every rounding mode at ties of both signs, `parse_number`'s exactness boundaries, negative
and out-of-range `at` and `slice` bounds, `to_fixed(MAX, 28)`, and fuel, size and memory failures at each charge
point; the generated differential (`many_generated`) and the typed valid-IR generator gain the new calls.

**R-SBX-15** Every golden IR, every example and every IR from the typed valid-IR generator of `velme-test-support`
(shared by proptest and the `differential` fuzz target) runs on both backends. The gate compares exactly: the result
value (canonical JSON), the full diagnostic of a failure (code, message and notes), Velme fuel used and Velme memory
used (cumulative bytes allocated, D-53). It also asserts that no run uses over 25 % of its Wasmtime fuel backstop
(§6, D-115, D-222, D-234). Engine fuel given is the initial budget plus the actual map-work and scan allowances;
used is that total minus final remaining engine fuel. The suite also checks the bound using spent Velme counters
plus the actual map allowance. For a sizing invocation ending terminally before its byte work is paid, add the full
validated `K × S` scan-work bound instead of only its actual grant, including work covered by unused initial fuel.
Record the last request's `S` and remaining Velme fuel; if at least `S` fuel has since been charged, its byte work is
already covered by the spent counters. Successful calls and calls without `scan_work` keep their existing
spent-counter bound. Coverage includes payable maps without a grant, nested builders, terminal memory/fuel failures
with one exact grant, terminal scans at `r = 0, S−1, S, S+1`, malformed metadata and repeated requests.
Any difference fails the gate (`delivery/51`, D-118).
**R-SBX-16** A new IR node kind or builtin is not released for the WASM backend until it passes the differential suite;
until then the emitter declines the goal and, as for any leaf the sandbox can't load and start, `auto` uses the
interpreter and an explicit `wasm` is `VL0607` (R-SBX-02, D-121).

From 0.3 the suite adds these cases, each run on both backends with equal output, trace and figures (D-184):

- loop and gate programs (`for`, `when`/`otherwise`, `choose`);
- local recursion at 256 and 257 frames, fuel running out mid-recursion, and mutual recursion;
- local functions applied inside `map`, `filter`, `sort_by` keys and nested collection nodes, including a deep
  bill-of-materials recursion through comprehensions over long lists, with `VL0610` from the scratch stack at the same
  push on both backends, its order against `VL0601`, `VL0606` and `VL0604`, and every 0.2 program's figures unchanged;
- `decode_json` over a corpus of malformed JSON, inexact numbers, duplicate keys, deep unknown members and nested lists,
  plus `encode_json` round trips;
- effectful leaves with stub handlers: every operation, `nothing` results, each failure code mid-body, and memory or
  fuel running out on a large result;
- the ordinal and path of every effect event, compared across backends.

## 9. Future: Component Model

Goals as WASM components with WIT interfaces (records/lists natural across languages), component composition for
composite goals, and WASI capabilities tied to declared `effects`. Tracked by RFC; must not weaken INV-3/INV-4. Until
then, effects reach the host only through the effect imports of §5.1, a Velme-specific scheme (D-185, Q-14 closed).

## 10. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-SBX-01 | Every golden leaf goal gives the identical value or, when it fails, the identical full diagnostic (code, message and notes such as "tried to divide 1 by 0" or "at item 3 of a list"), and identical fuel and memory used (cumulative bytes allocated) on `interp` and `wasm` (D-118). |
| AC-SBX-02 | A module importing a non-whitelisted function (e.g. `wasi_snapshot_preview1.fd_write`) fails with `VL0801` naming the import, and is never compiled or run (D-116). |
| AC-SBX-03 | An expensive leaf is stopped with `VL0601` on WASM with the same fuel figure as the interpreter — AC-RDM-07. |
| AC-SBX-04 | A leaf that allocates past `max_memory` fails with `VL0604` on both backends at the same point. |
| AC-SBX-05 | Division by zero traps with `VL0602` on WASM; a module containing any `f32`/`f64` instruction is rejected by validation. |
| AC-SBX-06 | Every emitted module in the golden set validates with `wasmparser` under exactly the R-SBX-07 feature set. |
| AC-SBX-07 | Deleting the WASM cache directory changes no result; the next run recompiles, seen as the cache file appearing again. Tested with a temporary cache directory (R-SBX-20), on Unix; elsewhere there is no disk cache in v0.1 and nothing is written (D-120). |
| AC-SBX-08 | With the injected clock past `max_wall_clock`, a run on WASM ends with `VL0603`, flagged non-reproducible (D-115). |
| AC-SBX-09 | A garbage `.cwasm` file planted under the project's `.velme/` is never read: the goal compiles from IR and runs normally, and the loader refuses any path outside the configured cache directory (D-48, D-116). |
| AC-SBX-10 | A local recursion 256 frames deep succeeds and one 257 frames deep fails with `VL0610` and the interpreter's wording, with identical fuel and memory on `interp` and `wasm`; so do mutual recursion and fuel running out mid-recursion (`VL0601`) (§4, D-184). |
| AC-SBX-11 | A module exports `velme_depth_left`, which the host sets to `max_recursion_depth` before `velme_run`; a trap with `velme_reason` 5 or 6 is `VL0610`, 7 is `VL0602` and 8 is `VL0606` with the interpreter's messages, and a reason outside 0..17, or 8 with a count not above `max_list_size`, is `VL0607` (R-SBX-03, R-SBX-11, D-198, D-249). |
| AC-SBX-12 | A deep bill-of-materials recursion through comprehensions over long lists fails with `VL0610` "nested too deeply" at the same scratch-stack push on both backends, with identical fuel and memory, and every 0.2 golden program's fuel and memory figures are unchanged (R-SBX-19, D-182). |
| AC-SBX-13 | When a collection node's scratch-stack push and another limit fall on the same node, both backends report the first in order: the entry fuel (`VL0601`), then the push (`VL0610`), then the element, size and memory failures (`VL0602`, `VL0606`, `VL0604`) (R-SBX-19, D-88, D-182). |
| AC-SBX-14 | A failure inside a local function applied in a nested `map` names the same items ("at item …", the innermost 8 and an "and N more" note past them, D-196) on both backends, read through the frame walk; a frame link outside the region or not below its frame, and a `to_text` pointer off the frame chain, are `VL0607` (R-SBX-11, R-SBX-19). |
| AC-SBX-15 | `decode_json` over the corpus of malformed JSON, inexact numbers, duplicate keys, deep unknown members and nested lists gives identical values, fuel and memory on both backends, a list too long for the scratch stack fails with `VL0610` at the same item, and `encode_json` round trips match (R-SBX-08, R-SBX-19). |
| AC-SBX-16 | A module importing an `effect_*` import whose capability isn't in its goal's IR `effects` is refused with `VL0801` naming the import, and is never compiled or run (R-SBX-09). |
| AC-SBX-17 | An effectful leaf run with a stub handler gives, for every operation and for `nothing` results, the identical value and figures, and for read and fetch the identical trace `effect` events, with equal invocation paths and ordinals, on `interp` and `wasm` (§5.1). |
| AC-SBX-18 | `VL0608`, `VL0609`, `VL0611` and `VL0803` raised mid-body by an effect import, and fuel or memory running out on a large effect result, give the identical diagnostic and figures on both backends; effect-handler failures have identical events, and fuel or memory failures follow R-RUN-37’s event-existence rule (§5.1). |
| AC-SBX-19 | An effect import whose argument slot or byte range is out of bounds, whose slot pointer is off the scratch-frame marshalling chain, or whose bytes are not UTF-8 is `VL0607` and the handler is never called. An over-cap path or URL gives identical `VL0803` on both backends (the handler floor). `effect_take(dst, size)` with a destination not 8-aligned, below the heap start or out of bounds, a mismatched size or no staged result (including a second take) is `VL0607`; so are an operation import or normal return with a result still staged (§5.1, D-204). |
| AC-SBX-20 | With the injected clock advancing while a stub handler waits inside a fetch import, a WASM run doesn't end with `VL0603`, as on the interpreter (§5.1); the same wait inside a read is watched, and the run's next operation ends it with `VL0603` on both backends. |
| AC-SBX-21 | `for`, `when`/`otherwise` and `choose` programs give byte-identical output and trace under `interp`, `wasm` and `auto` (R-SBX-02, R-SBX-18). |
| AC-SBX-22 | A local function past `MAX_FN_LOCALS` is declined: `auto` runs its leaf on the interpreter, and `wasm` gives `VL0607` with D-123's decline message; the deepest accepted case, 256 frames of a function at `MAX_FN_LOCALS` with a 64-level body, runs on WASM without a stack overflow (R-SBX-02, §6). |
| AC-SBX-23 | Under `velme test --backend wasm`, an effectful leaf's examples and generated cases run on WASM with the stub or generated handler and give the same verdicts as on the interpreter, with no effect performed (R-SBX-17). |
| AC-SBX-24 | Every map builder and reader matches the interpreter in value, diagnostic, fuel and memory (R-SBX-15). |
| AC-SBX-25 | Duplicate keys and numerically equal 2.5 and 2.50 preserve first position and last value on both backends (D-219). |
| AC-SBX-26 | Nested maps and empty group_by and to_map results match on both backends (§8). |
| AC-SBX-27 | Map scratch overflow and competing fuel, size and memory failures select the same failure on both backends (R-SBX-19). |
| AC-SBX-28 | Map and Entry layouts fit their charged sizes and lookup uses the indexed representation (§3). |
| AC-SBX-29 | Map sorting uses only the builder scratch frame and restores insertion order (R-SBX-19). |
| AC-SBX-30 | The generated differential exercises map nodes and readers with repeated keys and empty results (§8). |
| AC-SBX-31 | Every Text/CSV builtin and overload runs on WASM with the interpreter's value, fuel, memory and full diagnostic, including each `VL0602` message, `VL0606` and `VL0604` at each charge point (R-SBX-05, R-RUN-04). |
| AC-SBX-32 | The differential covers every cell of `split_csv`'s state table, every rounding mode at ties of both signs, `parse_number` exactness boundaries and `at`/`slice` bounds on both backends (§8, R-BLT-25–29). |
| AC-SBX-33 | `replace`, Text `contains` and `split` on a long text with a near-miss pattern finish within their fuel product on WASM, sharing one linear-time search, and use no more engine fuel than §6's backstop allows (R-SBX-05, R-SBX-15). |
| AC-SBX-34 | The typed valid-IR generator and `many_generated` emit the new calls, and the generated differential passes (R-SBX-15). |
| AC-SBX-35 | Every Date builtin and overload, `field` on a Date, ordering, equality, `sort_by` Date keys, Date Map keys, JSON encoding and `decode` run on WASM with the interpreter's value, fuel, memory and full diagnostic, at month ends, Feb 29, the range ends and both signs; the all-days round trip passes on WASM (R-BLT-37) (Dates, R-SBX-05). |
| AC-SBX-36 | A module importing `velme.effect_today` for a goal without `clock` is `VL0801` before compilation; with `clock` its result equals the interpreter's `today()` under the same clock, live, stubbed and generated (R-SBX-09, D-184). |
| AC-SBX-37 | A Date slot read back with a non-zero scale or a day number outside the range is `VL0607` (R-SBX-04). |
| AC-SBX-38 | The typed valid-IR generator and the generated differential emit Date values, Date builtins and `today()`, and pass (§8, R-SBX-15). |
| AC-SBX-39 | On both backends, send operations return staged success and an immediate `HttpResponse` is usable inside the body. Malformed send slots and invalid use of a staged response follow AC-SBX-19. An overlong send operand and an operation that also crosses the send cap give the same verdict, diagnostic and ordinal on the interpreter and WASM. On both backends, fixture verification refuses a nonempty 204 or 304 body and header values with DEL or any other ASCII control except horizontal tab, with `VL0803` (§5.1, R-RUN-42). |
| AC-SBX-40 | Under `velme/0.6` pass aliased `type` and `result` fields in declaration order across WASM and compare wire keys and results with native (§3). |
| AC-SBX-41 | Under `velme/0.6` compare native and WASM on missing optionals, omission, both piece readers and malformed skipped content, including exact budgets and one short with identical first failures (§3). Repeat AC-RUN-70’s 72/71, 80/79 and 88/87 scratch cases and first-invalidity checks on both engines. Repeat AC-RUN-69’s record-close cases at 3 and 4 fuel. At limit 1 `json_items('[0,1,2]')` and `json_items('[0,]')` stop immediately after the comma with reason 8, count 2 and flag 1. At limit 2 match “more than 2 items”. At limit 1 reject count 3 with flag 1, and at either limit a count not above the limit (`VL0607`). |
| AC-SBX-42 | Under `velme/0.6` compare native and WASM on negative scalar indices, clamped slices, fractional bounds and list concatenation, including AC-RUN-71’s fuel and memory thresholds (§3). Match reason 18 and the native `VL0602` message on `at("a🙂c",3)` (out of range, index 3, scalar count 3), fractional index, start and end. At limit 1 `concat([1],[2])` gives reason 8, exact count 2 and flag 0. Reject malformed reason 18 operands and reason 18 in older units (`VL0607`). |
| AC-SBX-43 | Under `velme/0.6` permute members at each depth of typed input including Date maps. On native and WASM require identical canonical hash, result, trace and fuel for every permutation. Exercise equality, internal insertion order, scratch, size, result memory and fuel at limits and one short (§3). On both AC-RUN-73 permutations at typed receipt or return require 25 ordering fuel, 272 peak scratch and 240 result bytes. With 240 scratch and 15 memory fail on `a` (`VL0604`). With 240 scratch, sufficient memory and 7 fuel fail before pushing `b` (`VL0601`), with 8 fail on its push (`VL0610`). On decode require scan peaks 224 and 176 (no further scratch on build; 223 and 175 fail `VL0610` in the scan), 22 scan fuel, then 240 memory (`VL0604`), then 9 fuel (`VL0601`), for 31 total. With 239 memory and 30 fuel fail with `VL0604` after 22 fuel. With 240 memory and 30 fuel fail with `VL0601` after charging 240 memory (30 spent). Match AC-RUN-74’s 64/63, 112/111 (including skipped `"x"` in `{"k":{"n":1,"x":[0]}}`), 160/159, 17/16 and 3-fuel `{"bad":1}` Date-key cases. With 9 fuel on its nested example fail with reason 1 at the first child close (6 spent, 3 left before the debit of 12, 0 left after), before any sort. Decode a chain of 50 nested records, each with a singleton `Map<Text, Next>` field, around a 256 KiB Text (within `max_memory`) at the decode’s exact fuel and memory; require both engines to succeed without tripping the WASM backstop (R-SBX-12). Neither scan nor linear decode build requests `map_work` or trips the backstop. Decode `{"a":1,"b":2,"a":3}` and `{"a":1,}` at limit 1 and `{"a":1,"a":2,"b":3}` at limit 2 as `VL0606` immediately after the comma. At limit 2 reject `{"a":1,"a":2}` only after close (`nothing` on decode, input `VL0902`). Match AC-RUN-74’s malformed third value and earlier exhaustion cases. Check reason 8, count 2 flag 3 at limit 1, count 3 flag 3 (“more than 2 entries”) at limit 2 and exact count 2 flag 2 for a two-entry map constant at limit 1. Reject a non-capped count with flag 3, flag 4 and flags 2–3 on older units (`VL0607`, D-402). |
| AC-SBX-44 | Under `velme/0.6` compare native and WASM Instant literals, ordering, JSON and `now()` at both endpoints and before 1970, with one clock reading and an explicit `now()` stub. Check 1 entry fuel, 0 result bytes, one ordinal step and no per-call event (R-IR-28) and refuse an `effect_now` import without `clock` before compilation (`VL0801`, §3, R-SBX-09). Use stubs for pre-1970 clock cases. Pin scale-zero endpoint slots −62135596800000 and 253402300799999, zero standalone memory and `16 + 2 × 16 = 48` for a two-Instant list. Reject noncanonical slots, nonzero scale and either endpoint exceeded by 1 on readback (`VL0607`). |
| AC-SBX-45 | Under `velme/0.6` compare native and WASM for all R-BLT-43–45 operations, including negative fractions, offset day changes and invalid computed offsets (§3). Match fuel and result memory at exact budgets and one short, scale-zero slots on success, and trap reasons, operands and `VL0602` diagnostics on failure (D-405–406). Check reason 19 for `hour_of(i, offset)` at the epoch with computed `"+24:00"` (invalid offset, 0 ms and that Text, 2 fuel) and `add_seconds` at the upper endpoint with 0.001 (range, 253402300799999 ms and 0.001, 1 fuel). Reject a bad tag, incompatible kind, invalid slot or Text pointer and reason 19 on an older unit (`VL0607`). |
