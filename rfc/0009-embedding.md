# RFC 0009: Embedding locked pure goals

- **Status:** accepted 2026-12-18 by the owner (D-334–D-342). Architect pre-read (3 P1, 7 P2, 2 P3) and re-check (3 P2, 2 P3) folded in.
- **Spec ids touched:**
  - `SPEC.md` INV-1–10, P-1/2. `language/10` R-SYN-06. `language/11` R-TYP-08/15/19/23/28/36, AC-TYP-11/12/14–16/28/34.
  - `runtime/30` R-RUN-09/10/12/14/16/17/20/24/26–28/31/39.
    `runtime/32` R-ART-03/10/14–16/23/24/26, AC-ART-11/12.
  - `tooling/42` R-WEB-01–03/05–09/15, AC-WEB-04/05. AC-EMB-01–15 (`runtime/33`).
  - `reference/92` D-21/23/36/85/222/299/300/302/305/307/309/312/323/326–330, Q-15/44/49/50. Proposed D-334–342.
- **Invalidates locks:** no. No change to IR, builtins, language, artifact format, verification recipe or keys.
  Regenerating bindings is separate from rebuilding a lock (D-85, R-ART-03/23/24).

## Summary

D-323 answers Q-44. An application can run a verified pure goal against its lock without starting the CLI.
This draft proposes one immutable program per instance, generated methods for its selected goals and a shared
Rust implementation of admission, interpretation and exact value conversion. Node and the browser run that
implementation as WASM. Native hosts link it directly. The headless Svelte adapter adds ordered view events
and readable stores (D-328). The application decides what becomes visible and retains all authority.

## Motivation

A service calculates an Order total. Its browser previews the same order. Passing the amount through a
binary float can change the input before either copy of the goal sees it. Copying a signature by hand can
keep both clients compiling after a Customer field changes. Calling a goal by name can silently select a
different child implementation even when the root signature still matches.

The playground already solves parts of this problem. Its Stage 1 adapter admits pinned programs, checks
event signatures and evaluates stateless steps. Its release protocol also knows about demo lifetimes, focus
targets and payload catalogs. A service needs the first three facilities without inheriting that protocol.
A view needs one more guarantee. While a step is running, Cancel must still cancel the current operation.

This builds on [RFC 0008](0008-browser-host-playground.md) §§1–2 and 7, and the owner-reviewed
*Velme-owned playground state and Svelte adapter* §§2–4 (eligibility, architecture and adapter).
D-326–328 fix the first consumer, the shell Worker and the division of authority. The choices marked
**proposed** below await the owner.

## Design

### 1. One implementation, sibling hosts (P9c, proposed D-334)

Arrows point from caller to dependency. WASM here packages the Rust reference interpreter. It does not
compile the selected goal into a second implementation.

```text
Node and browser bindings → pure WASM exports in velme-web ─┐
playground state adapter → velme-web ──────────────────────┤
native Rust and later Python bindings ─────────────────────┴→ velme-runtime-core → interp, check, IR
```

| Owner | Responsibility |
|---|---|
| `velme-runtime-core` | Add a pure entry point over `locked`, `Registry`, `transitive_effects`, the scheduler, interpreter, membership walk and value codecs. Own the immutable admitted program, schema projection and failure selection. Accept bounded bytes and host limits. |
| `velme-web` | Adapt buffers and instance lifetimes to WASM. Keep the state table, protocol, fences, payload catalog, intent rules and Stage 1 refusal codes in the state adapter. The binding exports only pure operations. |
| Node binding | Instantiate the same interpreter WASM in process, marshal exact values and manage cancellation and disposal. The application supplies bytes. No implicit filesystem lookup or child process. |
| Native bindings | Rust passes borrowed buffers at load and retains an owned handle. A later Python wrapper owns that handle and maps exact values and failures. Neither implements a loader or an evaluator of its own. |

Keep the portable feature graph of RFC 0008 §1. No edge from core to the browser, CLI, native runtime,
provider SDK, JavaScript or Svelte. The state adapter and generated bindings share the same semantic schema
producer. The adapter retains its existing projection for `velme-state-table/1` (D-307).

### 2. Load once, call many times (P9c, proposed D-335)

Load is atomic across a nonempty list of selected entry points. Keep three inputs separate.

1. An immutable program snapshot with one normalized project-relative source path, UTF-8 source, optional
   project config, `velme.lock` and artifact bytes indexed by fingerprint.
2. The generated expectation, including the descriptor, digest and method slots (§6).
3. The application's independently trusted selection of roots and closed event policy. Supply them directly
   or through a verified release asset. Never reconstruct policy from generated bindings or program bytes.
   The shell separately pins its initial state, field permissions, limits, intent targets and release role.

**At load**, follow this order before handing out any method.

1. Bound and own all three inputs (§4). Reject traversal, aliases, malformed encoding and duplicate selections.
   Analyze with effective project defaults. Run provider-free source-literal domain analysis even in P9c
   when domains occur only internally (`crates/velme-web/src/project.rs:161–178`).
2. Resolve selected roots in application list order. The first unknown root wins even with a malformed lock
   (`crates/velme-web/src/lib.rs:614–626`). Then parse the entire lock once. A malformed lock precedes entry
   failures. Use the normalized file and exact goal name throughout.
3. Concatenate each root's `reachable_goals` traversal in that same order, retaining each goal at first
   visit only. Preserve the registry's stack order, marking callees seen when pushed in reverse binding
   order. Include skipped arms and empty loops. Finish each goal's entry **and** artifact checks before
   the next goal. Collect all diagnostics in traversal order, first primary and the rest secondary (§5).
   A missing artifact for A precedes a stale entry for later B. See
   `crates/velme-runtime-core/src/registry.rs:20–48,62–79`.
   For each visit use the existing locked Run loader, including wired goals. Compare entry signature and
   computed contract key (`VL0702` for missing or stale entry). Re-hash exact artifact bytes on each load,
   check canonical storage and `velme-artifact/1`, versions, goal, signature, key and declared effects,
   then revalidate IR against source with only the permitted validator cache by hash. Recognize legal
   manifest `kind` values without a new equality test against source classification. Preserve native
   `VL0701` for absent bytes, `VL0703` for corruption and `VL0702` for wrong format, manifest mismatch or
   failed revalidation (R-ART-10/14/16, `crates/velme-runtime-core/src/locked.rs:76–86,113–136,172–184,285–303`).
   No substitution by name, synthesis or lock repair. Apply D-85's selected IR and builtin compatibility
   units. Prompt, provider, model or compiler minor or patch changes alone leave artifacts valid (R-ART-03).
4. Require an empty transitive effect set at every entry. Refuse even unused declarations, clock, random,
   effects behind false conditions and fixture-backed effects. No grant can opt in. Install no authority ports.
5. Require every event to target a **selected root** with a compatible signature. A reachable child gains
   no public slot by being verified. Invalid policy is `refused`. Recompute §6 from the verified program and
   trusted policy. A changed valid policy with old bindings gives `stale_binding`. Only then refuse unsupported
   exported types, so old bindings can detect a new domain before P9e. Freeze registries, limits, slots,
   policy and identity together. Release provisional storage on failure. Unrelated roots need no artifacts.
   A matching digest proves consistency with the supplied policy. Authority comes from the application.

Use ordinary locked Run verification for a general load. The AC-ART-11 example-only failure remains possible.
Release authors still recheck the whole pinned program with synthesis disabled, including examples and
`velme check --locked` and `velme test --locked` before publication. A valid user program can never replace a
release-authored demo or shell program (RFC 0008 S5).

**Per call**, check instance liveness, binding identity, selected slot, frame bounds and input shape, then
run with fresh meters. Apply the entry-only input and per-invocation output rules of §3.
Return only a completed result or one failure. No mutable input buffers, registry lookups in a live directory,
or budget balances survive into the next call. Changing files after load cannot change an outstanding call.
Replacing a program requires a fresh load. Disposal invalidates every method and outstanding reply.

### 3. Exact values (P9c–P9e, proposed D-336)

The interchange is canonical Velme JSON in UTF-8. Inputs form an object of named parameters in signature
order, including `{}` for no parameters. A result is the goal's value. At the typed boundary, validate
against the expected type, encode in declaration order and decode back to immutable typed values. A raw
canonical frame must equal its checked re-encoding byte for byte. Reject duplicate members before building
any dictionary. Reject extra, missing or incompatible values with `VL0902` and a field or index path.

| Velme | Typed host value and wire representation |
|---|---|
| Number | An exact decimal string branded by the binding. Parse the text using Velme range and scale, allowing exact exponent input to the constructor. Emit an unquoted, plain decimal token per R-TYP-08. `-0` becomes `0`, `2.50` becomes `2.5`. Reject excess precision. |
| Text, Boolean | Unicode scalar text without normalization, or a Boolean. Reject lone surrogates before UTF-8 conversion. No truthiness or numeric coercion. |
| Date | Checked calendar text in `YYYY-MM-DD` form (R-TYP-36), including leap-day validation. No time zone or host date conversion. |
| Record | A generated nominal type and checked constructor (§6). Encode exactly the declared fields in order, recursively. Two same-shaped record declarations retain distinct identities (R-TYP-15). |
| List | A dense, ordered readonly array. Check every element, preserve duplicates and enforce item bounds before allocation. |
| Map, Entry | The builtin types are IR-only (R-TYP-19). Resolve by semantic type. A source record named `Entry` is an ordinary record. A goal can use maps internally. Return source values such as an ordered list of records. There is no object-key coercion, JS Map codec or public Map signature in v1. |

**Decimal construction.** Require a primitive string even when TypeScript checks are bypassed. Match the
entire ASCII spelling against `-?(0|[1-9][0-9]*)([.][0-9]+)?([eE][+-]?[0-9]+)?` with no surrounding space.
Use strict native exact parsing (`crates/velme-builtins/src/number.rs:79–125`). Apply the exponent and
remove insignificant zeros before checking a 96-bit unsigned coefficient and scale 0–28. AC-TYP-16's
excess fractional digits mean those still needed after normalization. Accept exact exponents and redundant
zeros at construction. Raw frames require the canonical token, so `-0`, `1e0` and `1.00` fail there.
Reject JS numbers even for small integers. No lenient parser or numeric fallback from
`playground/stage1.ts:358–378` is available to the general codec.

For example, a typed Order with amount `"9007199254740993.50"` and customer text `"007"` encodes as
`{"amount":9007199254740993.5,"customer":"007"}`. No decimal passes through JS `number`, including during
parsing, diagnostics or nested list decoding. Use a token-preserving codec in both directions. Never feed
the frame through ordinary JS JSON parsing and serialization. Keep the original canonical bytes for replay.
D-21's sorted-key hashing and `encode_json` are separate from this value encoding (R-TYP-23).

**P9e extension.** Reserve type nodes for optional and nominal domain types in the first schema. P9d can
identify and fingerprint them. Until supported, refuse a selected signature containing either at any depth.
Keep internal computation on native semantics throughout.

- `T?` adds `null` to the host type. The field stays required. Omission, `undefined`, a sparse list and
  null in a required field are invalid (AC-TYP-11). A missing nullable field in a source literal still
  gives `VL0204` (AC-TYP-12). The wire carries the base value or JSON null.
- A domain keeps its nominal identity in the schema and uses its base encoding. Preserve ordered, exact
  Text choices and the full `where` predicate, including cross-field conditions. Generated hints never
  establish membership. For nominal scalar domains use opaque immutable constructor results with a
  private runtime identity and a checked base-value accessor. Encode only the base value. Ordinary Text
  and Decimal representations stay unchanged. Constructors validate representation and provenance.
  The runtime walk alone decides domain membership and charges its cost.
- Validate the requested entry's decoded inputs exactly once under R-RUN-28. Validate every invocation's
  output under R-RUN-26 before its own checks. Internal typed arguments incur no additional entry
  validation. Apply R-RUN-27's traversal, allocation and charging rules without a separate validation
  allowance (`crates/velme-runtime-core/src/sched.rs:1825–1826,1954–1970` and `leaf.rs:202–221`).
- Visit a domain before its base, fields in declaration order and items by index. Charge repeated paths
  separately. Skip domain-free branches and the absent contents of `nothing`. Report the first failing path,
  domain and cause. False and predicate value errors give
  `VL0902` on entry without running the body, or `VL0504` on output before checks. Preserve budget errors.
  Visits and predicates spend the same fuel and memory as the body. No second allowance for validation.

### 4. Limits and lifetime (P9c, proposed D-337)

One call is one top-level run. The host declares ceilings no higher than the system bounds below.
The following override lists are exhaustive. Omission inherits the enclosing allowance. Reject unknown
keys, invalid units, nonpositive or nonintegral values and any increase above the enclosing allowance
(`VL0902`). Durations are milliseconds, storage is bytes and counters are exact integers.

- Load may lower snapshot bytes, message bytes, live working bytes, physical frame count and load deadline.
  It also sets the instance ceilings for the call options below. Per-section bounds and stack size stay fixed.
- A call may lower invocation fuel and value memory, run fuel, run retained output bytes and run deadline
  within the instance allowances. Apply each invocation ceiling independently to that goal's effective
  source budget. A host allowance of 5,000 fuel within a 10,000 ceiling is valid even if a child has only
  2,000 source fuel. That child still gets at most 2,000. No child inherits a fresh run allowance.
- Keep static depth and call checks (`VL0605`) and runtime subtree and whole-run accounting (`VL0611`).
  No host option rewrites source budgets. Effective source, project and system budgets enter R-ART-23.
  Host reductions never do. See `crates/velme-runtime-core/src/leaf.rs:14–18` and
  `sched.rs:82–85,723,1143–1144,1852`.

| Scope | Upper bound and behavior (runtime/30 §7) |
|---|---|
| Invocation | 10,000,000 fuel, 64 MiB value memory, 256 recursion frames, 16 MiB scratch, 10,000 items per list, 1 MiB canonical output. Each child has its own invocation meters. |
| Subtree and run | Depth 32, 10,000 goal calls including the root. Check depth and calls without `for` statically. Meter calls with `for`, including applicable subtree caps. |
| Run totals | 5,000,000,000 fuel and 256 MiB retained canonical outputs, monotone across all invocations. Render at most 256 MiB of trace values with R-RUN-20 truncation. Effect operations, bytes and files allowed here are zero. |
| Time | At most 300 s per run, including validation. Keep the watchdog independent of fuel (R-RUN-24). Bound load separately by the same maximum. |

For a portable instance adopt RFC 0008 §2's envelope. One immutable program, one in-flight operation,
no unbounded queue or retained results. Refuse a concurrent general call as busy. Bound the normalized path
to 1 KiB and 32 components, source to 256 KiB, config to 64 KiB, lock to 16 MiB, each artifact to 1 MiB
plus 64 KiB and artifact nesting to 513 levels. Apply existing input limits and a 32 MiB aggregate snapshot
and message ceiling in each direction. Check lengths, depth, collection sizes and arithmetic before copying,
decoding or allocating. Charge live copies, stack, data, temporary work and pending output. Reserve room for
a terminal error. Release per-call storage on every exit, including failed decode.

**Before encoding or queuing**, walk typed inputs iteratively against the expected schema. Bound depth by
the physical frame cap, list length by the item limit and cumulative visits by the message byte ceiling.
Reject cycles, sparse arrays, accessors, inherited fields and unsupported values. Count repeated paths each
time. Bound text and decimal token lengths before parsing, charge UTF-8 and escaped output bytes as scanned
and reserve working storage before copying. Stop at the first exceeded bound. Capture owned immutable
canonical payloads synchronously before returning control to the caller. Queue only these bounded copies,
charge them until settled and never read the caller's mutable objects again.

Use a 128 MiB instance ceiling for live working storage, including the program, with a 2 MiB WASM stack
and at most 128 physical frames, fewer if required for headroom. Use the same logical reservations on
native. A host can impose tighter physical bounds. Apply a language check first when both can be made
together. Earlier physical exhaustion is a host limit, outside the language verdict. Repeated calls have
fresh counters and the same live storage bound. Applications bound their own instance pools.

A watchdog must be able to stop work. Use native stop checks and an independent deadline, or a terminable
Worker (§7). A timer queued behind synchronous WASM cannot enforce a deadline. On termination invalidate
the instance, drop pending buffers and ignore late replies. Reload before reuse. No implicit retry.

### 5. Failures and parity (P9c, proposed D-338)

Return a discriminated result with either `ok: true` and a value or `ok: false` and one failure. The four
failure kinds are closed. A language failure carries its existing diagnostic code, native message, source
location and value path where available, cause, ordered notes and actionable help. Preserve each secondary
diagnostic in order with its own details inside the one returned failure. For `VL0802` retain the native
diagnostic and tailor the displayed help to this API. Explain that only pure goals can run here and
suggest selecting a pure entry. Never suggest granting permissions. A host failure carries a separate
reason and no invented VL code.

| `kind` | Selection |
|---|---|
| `refused` | Invalid source, lock, artifact or input. Preserve analysis diagnostics and §2's `VL0701`, `VL0702` and `VL0703`. No effect is granted (`VL0802`). Invalid input or configuration uses `VL0902`. Host reasons include unsupported type, malformed frame, busy, cancelled and disposed. |
| `limit` | `VL0601` fuel, `VL0604` memory, `VL0605` static depth/calls, `VL0606` size, `VL0610` recursion/scratch, `VL0611` metered run cap, `VL0603` runtime watchdog. Earlier host resource or deadline stops have host reasons. |
| `runtime_error` | Admitted execution failed. Preserve `VL0501` check, `VL0504` output domain, `VL0602` value and `VL0607` internal failure. A transport fault is a host reason and retires the instance. |
| `stale_binding` | A valid program differs from the generated descriptor or the binding format is unsupported. Report expected and actual identities when available. A binding mismatch alone has no VL code. `VL0702` remains a lock refusal. |

Keep the root code through child failures. Select the lowest failing source position and iteration, with
other failures as ordered notes. A metered run cap wins without notes. Stop starting work, drain running
invocations and keep the first cap's name only in trace `stopped_by`. A cap recorded before watchdog expiry
still wins (R-RUN-09/10/31). For `VL0611` set `stopped: true` and retain only the failed root event with
`calls: []`, `checks: []` and its native inputs, fuel, memory, gates and effects. Omit result call lists.
Return no partial results. A watchdog timeout is non-reproducible and never a cache or verification verdict.
Never return partial values, stack dumps, raw input frames or artifacts as failure metadata.

**Parity fixture.** Freeze a source, lock, artifact set, selected roots, canonical inputs and limits. Feed
identical bytes to native core, Node WASM and the production browser interpreter via a test driver. Compare
against checked-in native results, including byte-exact output or the canonical failure fields above. Check
trace equality after removing only invocation timings and top-level `stopped_by` (AC-RUN-67). Require each
runner and a nonempty case list. A missing case, trap, mismatch or expired test deadline fails the run.

Cover decimal precision, nested records, dates, map operations, a skipped arm with a bad pin, simultaneous
child failures and competing run caps. Retain R-RUN-39's map failure order. D-222's terminal engine fuel
allowance for compiled goals grants no Velme fuel to the interpreter. Compare within the same admitted
envelope. Inject watchdogs separately and test physical termination and stale replies independently.

### 6. Generated bindings (P9d, proposed D-339)

Generate offline after §2's verification, purity and policy checks. Derive the selected signatures and
reachable types from sema. Emit nominal record declarations, checked constructors, named input objects,
result types, validators, exact codecs and one method per selected root. Emit payload records and a
discriminated event union. Reject duplicate kinds and incompatible state, payload or Step signatures.
A payload-free event has no payload member. Use shared codec code and generated data tables.

**Names and slots.** Assign zero-based numeric slots in trusted root order. Check integer range and exact
slot-to-root equality at load. Methods close over validated slots. Keep lifecycle members on the program
and generated methods under `program.goals`. Encode every source identifier as its category prefix
(`g_` goal, `t_` type, `c_` constructor, `i_` input, `e_` event) plus two lowercase hex digits per UTF-8
byte, without normalization or case folding. Reserve these namespaces for encoded names and all other
identifiers for generated infrastructure. Keep field names and event kinds as exact data keys. Use Maps
or null-prototype tables with own-property checks. Never resolve inherited members.

Emit all source-derived strings, including predicates and event names, as escaped JSON data. Escape
control characters, quotes, backslashes, U+2028/U+2029 and HTML delimiters in generated modules.
No source text becomes executable syntax. Each nominal type gets a distinct private brand. Only generated
record objects, including record domains, use a private per-type WeakSet. Their constructors validate the
full shape and register the immutable result. Scalar domains use §3's opaque values. Their accessor checks
the exact domain's private identity before returning the base. Check provenance and shape recursively at
the typed boundary. A cast or copied object cannot supply that evidence. Decoders use the same constructors.
Raw frames use the expected signature without a nominal tag. Domain membership remains with §3.

**Descriptor grammar.** Hash a four-byte unsigned little-endian count of payload bytes followed by exactly
that many bytes of D-21 canonical UTF-8 JSON, without BOM, padding or newline. Use unkeyed BLAKE3-256.
The grammar below uses quoted JSON literals, fixed tuples and `seq(X)` for a JSON array of zero or more X.
Counts are array lengths. No other length or count words occur. Reject trailing bytes, duplicate identities,
unknown tags, invalid arity and noncanonical encoding. All digests are 64 lowercase hex digits without prefix.

```text
descriptor = ["velme-bindings/1",1,path,sourceHash,lockHash,seq(pin),seq(root),seq(node),seq(event)]
pin        = [goal,signatureHash,contractHash,artifactHash]
root       = [goal,seq(field),type]
field      = [name,type]
type       = "Number" | "Text" | "Boolean" | "Date" | ["list",type] | ["optional",type] | ["ref",name]
node       = [name,"record",seq(field)] | [name,"oneOf",seq(text)]
           | [name,"where",base,predicateHash]
base       = "Number" | "Text" | ["record",seq(field)]
event      = [kind,goal,stateType,payload]
payload    = null | type
stateType  = ["ref",name]
```

- The integer `1` is the value codec version. Path, names, goals, kinds, text and hashes are strings.
  Use the single normalized path for all tuples. Hash unmodified source and full lock bytes independently
  with BLAKE3-256. Pins use the verified signature, contract key and artifact digest for every reachable
  goal.
- Seed the descriptor type graph from every selected root's parameter and output types. Follow R-ART-26
  transitively, including types named by domain-condition constructors. Include each declaration once.
  Types used exclusively by unselected child signatures remain covered by their signature and contract
  pins. References use exact declaration names. A record domain's base carries its fields inline.
- Both generator and verifier must reuse the native R-ART-26 signature-document producer
  (`crates/velme-ir/src/fingerprint.rs:273–279,634–682`). `predicateHash` is BLAKE3-256 of the D-21
  canonical JSON bytes of exactly the corresponding `domains[i].where` **value**. Exclude the enclosing
  declaration, property name and descriptor length prefix. Preserve the span-free condition AST, including
  the `is_whole` distinction. Never hash pretty-printed conditions or lowered IR.
- Store each event's selected goal, state type and payload type or null for no second argument.
  An application without events supplies an empty array.
- Wherever sorting is required, compare strings by unsigned UTF-8 byte order. Sort pins by goal, nodes by
  name, events by kind and canonical object keys per D-21. Preserve trusted root order, parameter order,
  field order and closed-set member order. JS default UTF-16 sorting is unsuitable.
- Visit each named declaration once with a bounded worklist. Resolve shared references without expanding
  paths repeatedly. Bound nodes, edges and serialized bytes by §4 before allocation. Preserve the separate
  Stage 1 textual compatibility projection (`crates/velme-web/src/state.rs:505–538`).

**Golden framing vector.** Synthetic pins isolate serialization from artifact validation. The preimage is
`de 01 00 00` (hex) followed by these 478 ASCII bytes, ending at the closing bracket.

```json
["velme-bindings/1",1,"order.velme","0000000000000000000000000000000000000000000000000000000000000000","1111111111111111111111111111111111111111111111111111111111111111",[["Total","2222222222222222222222222222222222222222222222222222222222222222","3333333333333333333333333333333333333333333333333333333333333333","4444444444444444444444444444444444444444444444444444444444444444"]],[["Total",[["order",["ref","Order"]]],"Number"]],[["Order","record",[["amount","Number"]]]],[]]
```

BLAKE3-256 gives `ce7554701ea9df912b31614054553ff2c6e94b7510e27ae1770eb531096cc984`.

**Golden predicate vector.** For `AdultAge` with condition `value >= 18`, hash the following JSON value
without a newline. The Number literal's `value` is a JSON string.

```json
{"kind":"binary","lhs":{"kind":"value"},"op":">=","rhs":{"kind":"number","value":"18"}}
```

The resulting `predicateHash` is `520b56081e46036c30ec656f715c03bfec28f5ef7fd4c1d4ee0c39b290dbce6d`.
For the complete descriptor with synthetic pins, prefix the following 545 bytes with `21 02 00 00`
(hex). The last byte is the closing bracket.

```json
["velme-bindings/1",1,"customer.velme","0000000000000000000000000000000000000000000000000000000000000000","1111111111111111111111111111111111111111111111111111111111111111",[["Eligible","2222222222222222222222222222222222222222222222222222222222222222","3333333333333333333333333333333333333333333333333333333333333333","4444444444444444444444444444444444444444444444444444444444444444"]],[["Eligible",[["age",["ref","AdultAge"]]],"Boolean"]],[["AdultAge","where","Number","520b56081e46036c30ec656f715c03bfec28f5ef7fd4c1d4ee0c39b290dbce6d"]],[]]
```

The descriptor digest is `7343bb944e35179ca24a3e6a9a02ac9217a4022adfea3a76eb818bac2b034954`.
The normative expression-node encoding for independent source implementations must be published
alongside R-ART-26 in a later spec update. This fixture covers only the expression variants shown.

Regenerate in CI and fail on any byte difference. At load compare the independently recomputed descriptor,
digest and slot table to the generated expectation before exposing methods, subscribing or executing a
body. A source-only edit, unrelated lock entry or valid same-signature remap requires regeneration.
A mismatched child under an unchanged lock fails §2 first. Tool installation paths, timestamps and
compiler minor or patch versions alone never enter the descriptor.

### 7. TypeScript and transport (proposed D-340)

Propose `@velme/runtime` on npm. The application imports its generated bindings separately.

| Operation | Result |
|---|---|
| `decimal(text)` | Checked exact Decimal or input failure. Constructors and codecs return the same result union as calls. |
| `loadLocked(snapshot, bindings, policy, options)` | Promise of a result containing the generated methods and readonly schema identity. Policy is the independent third input of §2. Options select a transport, tighter limits and an abort signal. |
| `program.goals.g_546f74616c4f72646572(input, options)` | Generated method for `TotalOrder`. Promise of a typed result with canonical bytes on success. Call options may tighten limits or cancel the request. |
| `program.dispose()` | Idempotent invalidation and resource release. Pending requests settle once. Later calls are refused. |

One asynchronous public interface covers in-process WASM in Node and the browser, including browsers
already running application code in a Worker. Prefer a binding-owned Worker for browser pages. Direct
instantiation requires a host with enforceable interruption or a separately supervised execution context.
Refuse an unsupported transport before load. In Node a worker thread can provide independent termination.
No network service, WASI filesystem, credential import or provider port is required.

The binding owns the transport. Handshake on protocol version, runtime build and instance identity.
Bind each request and reply to the instance, binding identity, operation and a fresh sequence. Validate
lengths before transfer, invalidate before cancellation, discard stale or duplicate replies and retire a
faulted instance. Never reuse an exhausted sequence. Copy or transfer exclusive buffers. Do not expose
the raw Worker, arbitrary messages, a goal-name runner, unchecked IR, a build operation or effect grants.
The release-private `velme-web/1` protocol remains private (RFC 0008 §2).

### 8. State and Svelte (P9c compatibility and P10 consumer, proposed D-341)

**Stage 1 stays wire-compatible.** Extract admission and execution behind the existing state adapter.
Keep the current plain-type subset, record schema comparison, pinned initial bytes, allowed payloads and
fixed event-to-goal mapping. One event takes the current state and optionally a typed payload and returns
`Step { state, intents: List<Intent { kind: Text, target: Text }> }`. Keep the field order and state type.
The host retains canonical state between stateless steps.

Pin the exact request and reply bytes. The request has three little-endian u32 length-prefixed sections
(header, state, payload) with no trailing bytes. A payload-free event still sends the third section,
`02 00 00 00 7b 7d` in hex, the canonical `{}`. The release identity is a string. Only instance, epoch,
demo revision, event and generation use canonical unsigned decimal u64 text. Keep the existing demo and
kind checks. Bound the table to 1 MiB, header to 1 KiB, payload to 16 KiB, physical frames to 128 and step
working storage to 32 MiB (`crates/velme-web/src/state.rs:37–41,280–296,328–350` and `fence.rs:6–18`).

Preserve `not_pinned` for pin/schema/purity failures, `malformed_protocol` for bad frames or payloads,
`invalid_state` for invalid or oversized state and non-resource goal errors, and `invalid_intent` for intent
violations. D-307 governs resource stops. Map every invocation-budget error, run cap, watchdog and physical
resource stop to `fuel` before the generic goal-error branch. P9c must correct the fall-through at
`state.rs:351–370` even when the run has no stop flag. An unreadable fence or fault ends the Worker after
its terminal unfenced failure. Keep the public failure union off the release wire.

Keep R-WEB-03's dedicated demo lifetime, one active step and eight waiting, 100 ms round trip after warm-up,
200,000 fuel, 64 KiB state, 1,000 items per list and four local intents at most. Retain its selector,
focus, restart and disable rules. Editor edits cannot invalidate a demo step. Keep AC-WEB-05's 1,000
seeded events per demo against native bytes and 100 locked CLI comparisons (D-307).

**Headless surface.** Propose `@velme/svelte` with Svelte as a peer and `@velme/runtime` as its binding.
Use the reviewed adapter §4. Separate the component view from host lifecycle controls.

| Surface | Contract |
|---|---|
| `createVelmeStore(program, bindings, policy)` | Host factory. Match the frozen table and identity to §2’s trusted policy and verify the release role, initial state, field permissions, limits and intent targets before exposing the view. Return a result with a readable view and host controls. |
| `view.subscribe(listener)` | Deliver the current immutable snapshot immediately and return an unsubscribe function. Deliver each committed snapshot once to each active subscriber while its generation remains current. Reentrant invalidation ends delivery of the superseded generation. A subscriber must never observe an older generation after a newer one. |
| `view.status` | Separate readable readiness, pending and failure state owned by the host. |
| `view.dispatch(event)` | Promise resolving once to `committed` with generation, `refused` with failure, `discarded` for superseded work, or `unavailable` for an inactive lane. |
| `reset()`, `dispose()` | Host only. Reset one record explicitly or dispose its lane permanently. Project changes follow separate rules below. |

No public `set`, `update`, command executor or arbitrary dispatch by goal name. Use one fixed goal per
kind with a typed payload when needed. The TS union adds no language enum (Q-50). Intents default to an
empty list. Allow only bounded local focus and scroll on exact host-owned targets, subject to the owning
pane and gesture rules (Q-49). Never translate a goal result into network, file, clipboard, approval,
navigation or persistence authority.

**Ordering.** Keep the host dispatcher synchronous. `start` and `schedule` in `playground/state.ts:152–189` assign
operation identity and choose work. The subscription in `playground/host.ts:455–482` immediately compares job and
phase, including the transition from pending approval to an in-flight build. Awaiting a view step there
could run a different job after Cancel. Only the view dispatch returns a promise.

1. The host synchronously handles lifecycle changes and admits eligible view events. Use a dedicated
   release-pinned, independently terminable shell Worker, with its own table, handshake and lifetime,
   separate from demos, build and execution (D-327). Propose one active step and eight waiting. Reject
   overflow immediately. Do not coalesce discrete actions.
2. Dequeue in order. Read the latest committed canonical record when starting each step. Use distinct
   typed theme, font and size edits so rapid changes cannot overwrite one another with stale fields.
   Fence by release, instance, page epoch, record, generation and event sequence. Include project revision
   and result generation only for dependent records. An edit invalidates affected results synchronously.
3. Return a candidate to the synchronous dispatcher. Recheck the fence, allowed field changes, entire
   record, caps, intents and target ownership before one commit. Publish through the existing dispatcher
   and derive the readable view from it. Mark the step committed before notification. Subscriber exceptions
   are reported to the host individually. Continue delivery to remaining subscribers while the generation
   is current. No exception rolls back a commit or changes its promise outcome.
4. Recheck liveness, generation and applicable fences after notification and immediately before **each**
   intent, including target ownership and gesture. A subscriber may reset or dispose synchronously. Stop
   stale notifications and suppress remaining intents on invalidation. Already applied operations cannot
   be rolled back. Settings allow no intents.

**Lifetime.** Settle each promise exactly once, including every queued request. A published step stays
`committed` even if superseded during notification. Before publication, a rejected step is `refused` and
invalidated work publishes nothing and runs no intents.

- Project reset, open and gallery changes invalidate work tied to the previous epoch. Settle affected
  active and waiting events as `discarded`. Preserve committed settings across all three transitions
  (`playground/state.ts:201–218`). An unrelated editor edit never cancels settings work.
- Explicit record reset advances its generation, discards active and queued work for that record and
  publishes its validated initial snapshot through the synchronous dispatcher.
- Disposal invalidates the lane permanently. Pending and future events resolve `unavailable`. On timeout
  or fault refuse the active event with the failure, settle queued work as `unavailable`, terminate and
  recover from committed bytes without replay. Disable a repeatedly failing record and offer explicit
  recovery. Keep essential controls live.
- P10b owns detailed fences and replay. Log redacted ordered commits, identity and outcomes including
  timeout and discard within Stage 0's in-memory 1,000 events and 256 KiB including checkpoints.

**P10d reentrancy test.** Subscribe A then B. During commit delivery, have A synchronously reset the
record or, in a second run, dispose the store. B receives the reset snapshot or no further notification
after disposal. B never receives the superseded snapshot. The promise stays `committed` and no stale intent runs.

Settings follow shadow parity over all 36 combinations and intent-policy fuzzing (D-326). There is no
Stage 2 tutorial or filter to migrate. Keep pointer feedback, required panel changes, editor movement,
consent, safety guards, operation identity and trusted reports with the host. Future selections use opaque
selectors. A lifecycle projection is read-only and can never authorize work. P10 owns this integration.

### 9. Publication and cost (proposed D-342)

Build both packages in-tree. Prove the minimum binding and adapter in the playground. Once a second
application uses the contract, publish the TypeScript runtime first on npm, then the adapter (D-323/328).
Keep generated code in the consuming application. Version the packages independently with a declared
compatible runtime range for the adapter. A breaking descriptor or value codec needs a new format tag,
a loader check and regeneration. A private Worker change needs a matching release. Neither changes a
Velme lock. Compiler minor and patch changes alone invalidate neither artifacts nor
bindings (R-ART-03). Independently, D-85 compares the IR and selected builtin compatibility units by
major, or major.minor while major is zero (R-ART-23).

Planning estimates below are incremental, in `gzip -n -9` bytes. They are assumptions for comparing choices,
not measurements or increases to a gate. Measure the release build against its parent at each slice.

| Choice | Estimated cost and accounting |
|---|---|
| Extract in place and reuse one WASM asset | 0–10,000 B net runtime change for exports and guards. A second copy could cost roughly the original full runtime (1,585,557 B at G8, D-299). A separate Worker can reuse download bytes but needs its own live memory. |
| Shared exact codec, descriptor and generated methods | 2,000–6,000 B of controller glue plus about 200–600 B per small record or event in data tables. Inlining a parser per binding repeats the fixed cost. Count shipped code wherever bundled. |
| Headless adapter and shell entry | Allow 2,000–5,000 B of runtime glue. A separate component library would add rendering code for each app. Keep Svelte external to the adapter. |
| Application assets | Estimate 500–2,000 B of site code for settings integration. Count new pinned data at its measured compressed size in the applicable release line. Keep generation tools and test drivers out of the release. |

No model call or prompt tokens are needed to generate bindings, admit a program or run a goal.
For a consumer including generated declarations in a prompt, estimate 150–300 tokens per small record
and method pair, about 1,500–3,000 for ten. Import only selected signatures. Shipping a second copy of
source and IR in generated text would add approximately one token per four bytes of ASCII to that context.

Enforce each gate independently using per-file `gzip -n -9`. A shared asset counts once within a total.

- Fail above **1,750,000 B** for runtime WASM, glue, controller, production Worker entries and counted
  state assets (D-299, R-WEB-01). Include shell assets exactly once in this total.
- Fail above **15,000 B** for the separate Stage 1 Worker entry plus binding and demo pane built alone
  (D-305/309). Keep this measurement independent of the shell.
- Separately measure incremental shell bindings, Worker entry and pinned data. Fix the D-330 ceiling
  from the first measurement and fail subsequent builds above it. Never rebaseline automatically.
  Block the first migration until reference-machine latency and resource limits pass.
- Fail above **108,500 B** for other site assets including both pages and lazy chunks, excluding manifest
  and headers (D-302, R-WEB-02). A budget miss requires reducing the delta or a new owner decision.

## Alternatives and drawbacks

Rank by use cases enabled, then by least work for the application. Disqualify any choice that weakens
validation, authority or bounds. Each row lists the recommendation first and the remaining choices in order.

| Proposal | Ranked choices and cost of the recommendation |
|---|---|
| D-334 | **Existing runtime core** serves every host and reuses verification. A new portable embedding crate could serve the same callers but adds another public boundary and feature graph to maintain. Core gains a larger API. |
| D-335 | **Admit selected closures together** supports mixed projects and repeated calls. Rechecking on each invocation adds latency. Requiring the whole project to be pure excludes unrelated effectful roots. Snapshot ownership costs memory. |
| D-336 | **Branded exact strings** work with forms and services. A decimal wrapper also supports arithmetic but adds conversion and bundle cost. Bytes alone push parsing onto every consumer. Strings need explicit constructors. |
| D-337 | **One bounded instance per program** works for UI and service pools. A built-in bounded pool saves service setup but multiplies memory for simple clients. Fresh instances per call make repeated use expensive. Applications handle parallelism. |
| D-338 | **Four result kinds with separate host reasons** cover all hosts and preserve VL meaning. Exceptions require language-specific handling. Raw codes alone cannot identify a stale binding. Consumers must branch on failures. |
| D-339 | **Independent policy plus full lock, source, schema and closure pins** catch remaps and deployment drift. Closure-only identity reduces regeneration but misses other lock edits. Signature-only identity misses changed implementations and payload mappings. Full pins cause extra rebuilds of generated files. |
| D-340 | **Async slot-bound methods with supervised in-process WASM and a Worker option** serve pages and services. Worker-only adds a hop for already supervised callers. Separate sync and async APIs duplicate client paths. Promises add scheduling overhead. |
| D-341 | **Readable view, separate host lifetimes and ordered per-kind edits** work for settings and dependent records. Complete snapshots from a host pending draft require another synchronized copy. Rejecting every busy dispatch loses rapid edits. A bounded queue can fill. |
| D-342 | **Separate scoped packages, release gates and format versions** let non-Svelte services install only the runtime. A single package with optional peers complicates dependency resolution. Two packages require compatibility tests. |

D-323 already prefers a portable interpreter to per-goal components or language export (Q-15). Export
would require separate evidence for decimal, sandbox and check parity. D-327 rules out sharing the demo
Worker or blocking the page for shell events. Neither choice is reopened here.

## Effect on invariants

| Invariant | Preservation |
|---|---|
| INV-1 | Revalidate the entire executable closure before exposing a method. Generated declarations cannot authorize IR. |
| INV-2 | The runtime evaluates checks and domain conditions with deterministic semantics. |
| INV-3 | Same locked program, canonical inputs and limits give identical values, deterministic failures and projected traces across hosts (§5). |
| INV-4 | Reject transitive effects and provide no authority ports. The host alone approves local intents. |
| INV-5 | Bound load, invocation, run, instance, queue and lifetime. Keep a terminable execution path (§4). |
| INV-6 | Source fixes the DAG. Generated slots and event tables only select admitted roots. |
| INV-7 | All program bytes come from the host. No account, network or provider dependency. |
| INV-8 | Hash exact bytes, check manifest and lock against source, bind the immutable closure to its descriptor. |
| INV-9 | Each outer adapter depends on the portable runtime. Keep membership in the existing core-to-check direction. |
| INV-10 | Preserve existing codes and their meanings. Keep binding and transport reasons distinct. |

## Acceptance criteria sketch for P9c/P9d/P9e

Recorded in `docs/spec/runtime/33-embedding.md` §2.

| Id | Slice | Observable test |
|---|---|---|
| AC-EMB-01 | P9c | Load a pure root beside an unrelated effectful goal. Refuse a declared effect at the root, in a descendant, in a skipped arm and behind an empty loop. No host operation occurs and no partial handle escapes. |
| AC-EMB-02 | P9c | Remove a lock entry or artifact, corrupt bytes, swap a child, mismatch a manifest, change format and fail IR revalidation. Assert an unknown root precedes a malformed lock. Combine missing artifact A, stale B and a shared child. Check primary and ordered secondary diagnostics once each. Keep AC-ART-11/12 behavior. Mutating caller buffers cannot change an admitted result. |
| AC-EMB-03 | P9c | Run §5's nonempty native, Node and browser corpus and compare canonical successes, failures and projected traces. Include simultaneous wave errors and a run cap that suppresses them. Verify native message, span, notes and help, pure-only guidance, stopped trace without partial results and separate watchdog expiry. |
| AC-EMB-04 | P9c | Exercise just-under, at and over §4 limits with reduced ceilings. Reject host raises, busy calls, cycles and oversized decimals before encoding. Accept a host cap above a tighter child budget. Distinguish static and metered stops. Mutate queued data and verify snapshot isolation. Repeated calls have fresh meters and bounded live bytes. Test timeout, cancellation, duplicate dispose and a late reply. |
| AC-EMB-05 | P9c | Reuse both Stage 1 demos unchanged. Compare the seeded steps and CLI subset in §8. Pin frame bytes including the empty-object payload and release string. Test each resource failure separately for `fuel`, including invocation errors without a stop flag. Exercise every refusal, bad fence, timeout and restart. Verify no state or intent publication on failure. |
| AC-EMB-06 | P9d | Generate twice in clean directories and compare bytes. Reproduce both §6 vectors including the predicate hash. Test UTF-8 sorting while preserving deliberately nonalphabetical roots, parameters, record fields and `oneOf` members. Include a shared domain once and a constructor-only dependency. Omit a child-only record while retaining the child pin. Type-check valid records, goal inputs and per-kind payloads. Reject wrong nominal types, unknown kinds, missing and surplus payloads and attempts to dispatch by name. |
| AC-EMB-07 | P9d | Round-trip exact decimals above JS safe integer precision, negative zero, nested lists, records, Unicode and leap dates. Reject lossy decimals, bad dates, lone surrogates, duplicate, extra and missing keys. Check `9007199254740993.5`, exact exponents, `1e-29`, 2⁹⁶−1 and 2⁹⁶, removable fractional zeros beyond scale 28, JS numbers passed through casts and noncanonical raw frames against native. |
| AC-EMB-08 | P9d | Independently change a valid lock, child pin, field order, domain, entry selection, event mapping, payload and codec version. Change the golden predicate to `value >= 19` and require both digests to change. Old bindings fail before invocation. Regenerate and succeed for supported types. Broken pins still fail admission. A compiler minor or patch change alone preserves identity. |
| AC-EMB-09 | P9d | Refuse unsupported optional or domain types in selected signatures without widening them. Retain their descriptor shapes, including a shared domain and its constructor-only dependency. Admit a primitive root with an unsupported type confined to an unselected child's record. Verify the child pin and omit its private types. The Stage 1 projection stays byte-identical. |
| AC-EMB-10 | P9e | Round-trip present and null optional values in records and lists. Reject omitted nullable fields, undefined and null for a required value. Keep AC-TYP-11/12 distinct across input and source. |
| AC-EMB-11 | P9e | Compare ordered Text choices, scalar predicates, cross-field domains and nested optional items across hosts. Round-trip two distinct Text domains with identical members and two Number domains with identical predicates through nested optional values. Assert base-only wire bytes, native membership charges, first path, cause, no body on invalid input and no own check on invalid output. |
| AC-EMB-12 | P9e | Exhaust fuel and memory during entry input validation, then separately in root and child bodies and output validation. Compare native counters and errors. Budget failures remain limits and never become non-membership. |
| AC-EMB-13 | P9c/P9e | Run the same domain-bearing goal directly and as a child. Compare native and embedded fuel and memory counters for each path at exactly sufficient fuel and one unit below. Include `nothing`, repeated paths and domain-free branches. Reject invalid internal source literals at load in P9c. |
| AC-EMB-14 | P9d | With unchanged source and lock, independently remap an event to a same-signature selected root. Old bindings give `stale_binding`. Map to an unselected reachable child and require `refused`. Neither exposes methods or executes a body. |
| AC-EMB-15 | P9d/P9e | Generate and execute bindings for casing collisions, `Dispose`, `constructor`, `__proto__`, user-defined `Entry` and same-shaped nominal records. Reject forged brands and inherited slots. Round-trip quotes, line breaks and executable-looking strings as inert data in fields, predicates and event names. In P9e reject cross-domain substitutions, copies and casts for both AC-EMB-11 pairs at access and encoding, including nested optional values. |

## Decisions for the owner

Accepted 2026-12-18 as worded below and recorded in `reference/92`. D-323 and D-326–328 remain the accepted direction.

- **D-334** — Share admission, provider-free domain analysis, execution and schema projection in
  `velme-runtime-core`. Keep Stage 1's textual projection and protocol in the adapter.
- **D-335** — Admit immutable selected closures once in root order, preserving per-goal locked Run checks,
  diagnostic order and native version compatibility.
- **D-336** — Use strict exact decimal strings and opaque scalar-domain values with base-only wire encoding.
  Validate entry inputs once and every invocation's outputs on the existing meters.
- **D-337** — Bound one active operation per instance, preflight and own queued data, and apply host
  reductions separately from effective source budgets.
- **D-338** — Return four failure kinds preserving native diagnostics and stopped traces. Map all Stage 1
  resource stops to D-307's `fuel`.
- **D-339** — Verify independent selection and event policy against `velme-bindings/1`. Pin source, lock
  and closure. Seed the ordered graph from selected signatures and hash native R-ART-26 predicate values.
  Generate injective names, checked record and scalar identities and escaped data.
- **D-340** — Bind asynchronous methods to closed numeric slots over supervised in-process WASM with a
  browser Worker option.
- **D-341** — Separate project invalidation, record reset and disposal. Serialize per-kind edits with up to
  eight waiting. End superseded delivery immediately and recheck generation before each intent.
- **D-342** — Publish `@velme/runtime` then `@velme/svelte` after second-app use. Version formats
  independently of compiler minor and patch releases. Enforce separate Stage 1 and shell gates.
