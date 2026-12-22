# RFC 0008: Browser host and Playground

- **Status:** accepted 2026-12-13 by the owner (D-293–D-295, Q-47 answered). Architect pre-read (4 P1, 4 P2, 1 P3) and re-review (3 P1, 4 P2, 2 P3) folded in.
- **Spec ids touched:**
  - `SPEC.md` INV-1–10 and P-2/3/4/6/7. Route new `tooling/42-playground.md` from §1.
  - `compiler/20` R-CMP-01–04/19/20, AC-CMP-01/09/10, new R-CMP-21 and new AC-CMP-12/13.
  - `compiler/22` R-SYNTH-02/04/21/23/25/74, AC-SYNTH-87/89/91/123. `language/11` R-TYP-02/04/08.
  - `runtime/30` R-RUN-05/07/12–14/19/24/31/33/34/37/38/41–43, AC-RUN-26/34/44/45, new R-RUN-44 and new AC-RUN-66/67.
    `runtime/32` R-ART-03/10/15/16/23/24 and AC-ART-06/11/12/21.
  - `tooling/40` R-CLI-08/15/17/19/27/32/33/37.
    `tooling/41` R-SEC-04/08–10/12/14/15/17/20/21, new R-SEC-22 and new AC-SEC-21/22.
  - New `tooling/42`, new R-WEB-01–03 and new AC-WEB-01–05 (AC-WEB-05 conditional).
  - `delivery/50` P7b and P7p, `delivery/51` AC-QA-03, `delivery/52` AC-REL-01–03.
  - `reference/92` D-15/37/85/256/269/277/281/285/292, Q-19/21/44, new D-293–295 and new Q-47–51.
- **Invalidates locks:** no. IR, language and built-in versions, verification recipes, codecs, and the inputs to
  contract and synthesis keys stay the same (D-85, R-ART-03/23/24). The build hash identifies the browser release.
  Browser limits apply at admission and execution. Neither enters lock or artifact identity.

## Summary

P7b adds `velme-web`, a browser host over the shared Rust interpreter and scheduler. Its gate checks authority,
report parity and bundle size before P7p starts. P7p builds a static Svelte Playground with locked examples,
authoring, and a replayable TypeScript state reducer. TypeScript is the first distributed binding (D-323, resolves Q-44).

## Motivation

1. A first-time user can open a link, run a locked example and inspect its calls without an install, account or key.
2. A learner can edit, check a lock and build by pasting a model reply. An explicit direct-provider build saves a
   copy and paste when the user has a supported key.
3. A professional can eventually embed locked goals from TypeScript. The reusable host removes the runtime
   dependency on native I/O and shares the portable interpreter with the binding (D-323).

## Design

### 1. Portable core and sibling hosts (INV-5/9, P-4, R-CMP-01–04/19/20, new R-CMP-21, R-RUN-07/31, D-15)

Arrows go from caller to dependency. The diagram omits unchanged compiler edges.

```text
Before
  velme-cli → velme-runtime → velme-interp → velme-builtins::EffectHandler
                            → velme-wasm   → velme-builtins::EffectHandler
                            → native scheduler, store, files, clocks and transport

After
  velme-cli → velme-runtime ──┬─────────→ velme-runtime-core → velme-interp
                            ├─────────→ velme-wasm        → velme-builtins::EffectHandler
                            └─────────→ native I/O implementations of core ports
  velme-web → velme-runtime-core
            → browser implementations of core ports
```

| Owner | Responsibility |
|---|---|
| `velme-runtime-core` | Call and wave planning, ordered accounting and failure selection, interpreter execution, verification, registry and lock/artifact codecs, trace construction, shared machine-report serialization, preview preparation and pure grant/path checks. Uses `velme-check` for membership and `velme-synth` without native provider features for recipes and verification. |
| Core host ports | A wave executor and leaf invocation port, clock and entropy sources, artifact lookup and publication, and physical effects through the existing `EffectHandler` and scoped file/publication ports. A synthesis clock and retry sleeper also enter through host ports. |
| `velme-runtime` | Native facade. Keeps current entry points and public paths through re-exports or wrappers, native defaults and concurrency. Owns Tokio, Wasmtime, capability filesystem, native clocks, entropy, store and HTTP dispatch. |
| `velme-web` | Sibling of `velme-cli` and outer host. Owns the WASM adapter, serial executor, virtual filesystem, fixture effects, volatile artifact store and bounded synthesis exchange. Imports no CLI, native runtime, Wasmtime or provider SDK. |

The default-off native runtime graph still resolves Tokio `rt`, `cap-std`, `cap-fs-ext` and
`velme-wasm`/Wasmtime. Native HTTP adds `ureq` → rustls → ring → `getrandom` 0.2.17. The reviewed graphs
contained neither `rand` nor `time`. Tokio `rt` alone can target wasm32. The blocking pool, spawned threads and
large native evaluation stacks need native execution. `std::fs` can compile and return errors. Wall and monotonic
time need real host implementations instead of calling `SystemTime::now` or `Instant::now` in WASM.

Keep the native facade's host dependencies behind `cfg(not(target_arch = "wasm32"))`. Keep current native
default features. The browser entry point targets `wasm32-unknown-unknown` and uses shared crates with their
native features disabled.

| Build target | Allowed host features |
|---|---|
| Native CLI/runtime, defaults | Current scheduler, Wasmtime, files, runtime HTTP and synthesis providers. |
| Native core and `velme-web`, defaults off | Interpreter, verification and portable codecs. Check `velme-web` as a transport-free library on native. Existing `no_sdk` policy applies. |
| Browser WASM release | Interpreter and portable synthesis codecs. Forbid Tokio, capability filesystem crates, Wasmtime, `ureq`, rustls, ring and the native `getrandom` path. |

Amend D-15, the `compiler/20` crate table, R-CMP-02/03, AC-CMP-01 and AC-REL-01/03. R-CMP-02 keeps vendor
codecs and native vendor transport inside `velme-synth`. It permits only the page controller's manifest-pinned
credential attachment and HTTP exchange (§4). R-CMP-03 keeps terminal, environment and exit-code behavior in
the CLI and puts browser gestures and display in the page. Libraries return values and diagnostics.
Keep native `no_sdk` checks. Check declared direct edges and target-resolved normal and build dependencies for
both native and wasm32 `velme-web`, including unified features. Build both with the lock, including a real WASM
release. Check dev edges separately. Allow `velme-test-support` only on named dev edges. Negative cases exercise
a forbidden edge, a transitive native feature and promotion of a dev exception into a production edge.

Both executors take a wave, its admitted work and its ordered accounting from the core. The browser executes
that batch serially and returns outcomes under the same accounting and failure precedence. An early local failure
cannot change the admitted wave or skip a required sibling. Verification uses the shared scheduler and its existing
verification handlers, including generated inputs, with zero physical effect I/O (AC-CMP-09/10, R-SYNTH-74).
P7b1a takes the minimal scheduling and verification port with the extracted build so it builds and verifies
independently. P7b1b completes the execution port and browser wave executor.

Authoring checks the matching lock entry, then candidates under the same synthesis key in established store order,
then the explicit backend (R-CMP-20). Staleness and capped candidates follow native lookup rules. Strict locked load
uses the exact referenced artifacts and has zero provider access. The browser store publishes verified artifacts
and a complete lock together only for the active build and revision. At most one browser build holds publication
rights. Cancellation, failure or a newer revision discards unpublished work. Native store and concurrent build
behavior stay as specified in `runtime/32`.

### 2. Browser adapter and reports (R-CMP-19/20, R-ART-03/23/24, R-RUN-37/38, new AC-CMP-13, Q-44)

| Operation | Contract |
|---|---|
| `check(project)` | Analyze source and lock status. Allow the same pure membership analysis as CLI Check. No synthesis or execution of a locked goal. |
| `loadLocked(project, goal)` | Use native Run's contract. Verify exact artifact bytes and hashes, cross-check source, lock and manifests, and validate IR throughout the selected transitive closure. Issue a handle only for the complete closure. |
| `build(project, mode)` | Build through the explicit paste or authorized provider exchange. Return a complete staged generation for publication by the controller. |
| `run(handle, input, scope, options)` | Return one result snapshot, with trace when requested. The trace panel consumes that snapshot. |
| `preview(handle, input, scope)` | Return prepared requests and the terminal preview outcome under §3. |

`velme-web/1` versions the in-tree Worker protocol. Requests are tagged and carry a request ID and revision.
Handles bind to operation type, Worker instance, project revision and validated root. Releasing the handle,
editing, resetting or terminating its Worker invalidates it. Keep at most one active handle per execution Worker.
Use terminal host tags for malformed protocol, stale handle, admission limits, cancellation and watchdog stops.
Host tags are outside Velme diagnostics. A version or release mismatch fails before a handle is issued.

Accept one UTF-8 `.velme` source, optional `velme.toml`, a standard lock and immutable referenced artifacts.
Reuse normalized project-relative slash paths and existing codecs. Reject traversal, aliases and malformed UTF-8.
Paths are capped at 1 KiB and 32 components, source at 256 KiB and config at 64 KiB. Use existing input, lock and
artifact caps and an aggregate project/message cap of 32 MiB per direction. Files and fixtures have additional
scope caps (§3). Multi-file editing is deferred. After envelope and source diagnostics, a malformed lock wins
over entry status. Report absent lock/entry as missing, then check contract staleness, then artifact absence or
corruption. Preserve native missing-entry, missing-artifact and corrupt-artifact diagnostics. Traverse the selected
closure in canonical order. Ordinary locked load accepts the AC-ART-11 case that fails only when examples run.
Build and admission of release-authored gallery or state projects run full example verification (R-ART-10/15/16).

Share applicable `velme-cli/1` report objects, the envelope and canonical byte serializer with the native CLI.
Preserve decimal value JSON as UTF-8 bytes across JS. Preserve type-field order, array order and input/lock paths.
Use existing `velme-run/1–3` codecs for test fixtures wherever they can describe the run. The protocol defines
bounded exchanges with immutable buffers and terminal replies. Cancellation invalidates the request before
termination. The public binding follows D-323 (Q-44 resolved). V1 omits `buildFromIR`. Paste uses the ordinary build
recipe and checks.

**Proposed D-295, Browser resource envelope.** The browser may impose published admission, working-memory,
committed-store, and report limits. Within the common admitted envelope, the reference interpreter defines language
budgets, results, and deterministic trace fields. Browser-only exhaustion produces a stable host outcome before
publication and preserves the last committed snapshot. Preview may return its explicitly bounded safe prefix. Host
limits do not change artifact identity. A learner sees, for example, "This report is too large for the Playground.
No files were saved." Bounded report streaming is deferred until a named project needs larger reports.

Check aggregate bytes of the incoming snapshot and declared sections before either host decodes. Apply structural
depth and collection caps before recursive decoding or allocation. Reserve physical stack space and live WASM
memory before entering a frame, growing a buffer or retaining a value or trace entry. Propose a 2 MiB WASM stack
and 128 MiB linear-memory limit per instance. Cap physical depth at 128 frames, with a lower cap where necessary
to leave stack headroom. Count fixed stack/data plus allocations and concurrently live copies against memory.
Count encoded bytes before creating a report or transferring it. Reserve a small terminal reply independently.
Check the final merged store's file count and bytes before allocating or publishing it, including replacements.

Keep existing language limits and diagnostics, including the native retained-output and trace budgets. Apply
language checks first when both checks can be made at the same point. Use the stable `browser_resource_limit`
host outcome for earlier browser-only limits. For report overflow show “This report is too large for the Playground.
No files were saved.” Keep the last committed result and files. Where Preview permits a prefix, return only complete,
screened requests that fit with the terminal marker, in encounter order. Exercise tiny limits and just-under/over
boundaries for decode, stack, live memory, retained values/trace, report bytes and merged files (AC-RUN-67, AC-SEC-22).

### 3. Browser runtime authority (R-CMP-19, R-RUN-05/33/34/43, R-CLI-37, R-SEC-14/15/21, new R-RUN-44, D-294)

**Proposed D-294, browser v1 effect authority.** A browser run gets authority from the intersection of transitive declarations, project grants, and the displayed host scope accepted for its immutable run snapshot. Fetch resolves supplied offline fixtures, and reads and writes use scoped virtual files. A transitive `send` root is admitted only in Preview and dispatches nothing. Browser v1 has no credential-bound runtime effects, imported native approvals, or unattended send. Provider authorization applies only to a separate, explicit synthesis build.
(INV-4/5, R-RUN-05/33/34/43, R-SEC-14/15/21, proposed R-RUN-44 and AC-RUN-66, D-269/277/285, Q-48.)

The accepted scope binds root, revision, Worker, input, lock, fixture bytes, virtual roots and file generation,
clock and seed, and effective limits. The host displays the effective routes, roots and limits before the user's
Run or Preview gesture accepts the snapshot. Limits can only tighten the project and browser ceilings. Preflight checks
the envelope, locked closure and input first. Run and Trace then refuse a transitive `send` root with VL0802
and guidance “This goal can send a request. Choose Preview to see what it would send.” In Preview or a run without
`send`, intersect declarations, project grants and accepted browser scope first. Screen every route that the
resulting snapshot can select, including for conditional calls and dynamic labels, in canonical invocation/route
order. Refuse native approval imports at snapshot admission. An unrelated project credential binding outside the
effective grant cannot block a public route. The first deterministically ordered refusal wins.

Use the pure fetch and send normalizers and route floors. Admit public routes expressible under the existing
effect policies. Reject private or special-use addresses and blocked names, URL credentials, credential-bound
routes and unresolved route labels. Screen every resolved request again when preparing it. A selected label
outside the effective grant fails with VL0803 before fixture lookup or preview preparation. There is no runtime
DNS or egress. Test a mixed project with a usable public fixture and preview route and an excluded credential route.
Amend R-CMP-19 to name the native live fetch/send paths, browser fixture execution and explicit provider synthesis.

Fetch keys fixtures by the native normalized request identity, including its query order and repeated-pair
semantics. Reject duplicate normalized fixture keys on admission. Use screened `HttpResponse` fields only
(status, admitted headers and UTF-8 body). Apply normal body, header and per-run limits (AC-SEC-16) and an
aggregate 16 MiB fixture cap. A miss at the effect ordinal gives VL0608 and a safe “No offline fixture for this
request” diagnostic. It neither repeats a deterministic miss nor attempts transport.

Mount virtual files in a distinct namespace with scoped project-relative roots. Editor, lock and artifact
buffers are outside it. Use the native lexical floor and path folding and reject aliases and case collisions on
import. `list_files` returns regular file paths directly in the directory, in byte order. There are no links.
The virtual store caps the merged committed snapshot at 1,000 files and 16 MiB of UTF-8. Read/list see the accepted
committed snapshot. Writes stage in R-RUN-33 order with its metering, same-text deduplication and conflicting-text
refusal. Publish the files and result in one controller transaction after a bounded report and merge succeed and
the Worker, revision, request and file generation match.
Duplicates and stale completions cannot publish. Failure, cancellation and Preview discard staged files.

Preview uses the pure request preparer without the native `SendHost`. It visits waves in RFC 0007 §8 order and
returns screened requests by encounter index, invocation path and ordinal. The first prepared immediate request
appears and stops evaluation with VL0805. Approved fixture fetches and virtual reads still work. Keep the safe
prepared prefix through an execution cap, and report truncation or an overflow stop explicitly at the shared
preview limits and message cap. Preview can show staged paths and sizes marked “Would write.” It publishes no
files, makes no recording and dispatches zero requests (AC-RUN-66, D-269/277/285, Q-48).

### 4. Explicit synthesis and paste (INV-4/5/7, R-SYNTH-02/04/21/23/25/74, R-SEC-08–10/12, D-50/256/281/292)

The trusted build Worker owns validation, recipes and the portable Rust request encoder and reply decoder.
The existing Rust provider trait keeps its `Send` futures. A bounded owned request/reply exchange uses a dedicated
message port to the page controller. The page owns the Fetch promise and key. The execution Worker owns neither
a provider port nor key access. The build Worker reaches a direct provider only through this port; manual paste uses
the build Worker's release-internal control messages with their own fenced ids (D-304).

Before the authorizing Build gesture, show the provider destination and model, data disclosed (plan, types,
checks and examples), potential charges and applicable limits. The gesture freezes that scope, source revision
and key generation for one build. A change requires fresh disclosure and authorization. Recheck scope immediately
before dispatch. An edit or cancellation before dispatch makes zero requests. Abort any in-flight request and
prevent retries and publication after invalidation. Run inputs and values, fixtures, traces, virtual files and
protected cached candidates stay out of prompts. Check and locked load make zero provider requests. Paste shows
its data and third-party cost and retention notice before the gesture that copies the prompt.

Native `velme-synth` ships Anthropic, Ollama and external providers. The browser uses these pinned POST targets.

| Provider | Browser configuration |
|---|---|
| Anthropic | Messages at `https://api.anthropic.com/v1/messages`. Haiku is the BYO default when enabled. Sonnet is selectable. Use `x-api-key`, `anthropic-version: 2023-06-01` and `anthropic-dangerous-direct-browser-access: true`. |
| OpenAI | Responses at `https://api.openai.com/v1/responses` with pinned Codex-class models, `Authorization: Bearer` and `store: false`. Its input/output blocks and tool fields fit the existing recipe and candidate boundary. Add a portable Responses codec. Native CLI wiring is out of scope. |
| DeepSeek | Verify whether `https://api.deepseek.com/anthropic/v1/messages` can reuse the Anthropic codec with a different base URL and separate provider identity. Check auth/version headers, request framing, replies and usage fields during the live probe. Keep this configuration hidden if compatibility fails. |

The manifest pins every provider, endpoint and exact model tuple, codec and permitted headers. The page checks
method, URL and headers before attaching the key. Use JSON, visible ASCII keys of 1–4,096 bytes, no redirects or
cookies, and no endpoint or model override. Enable a tuple only with a real browser CORS preflight and successful
capped generation on that pinned release. Bind evidence to immutable asset digests and the tuple. Publish compatible
key and workspace prerequisites and release evidence.
Operators may incur a charge. Anthropic workspace settings may refuse otherwise valid keys. Mocks prove controller
behavior. A tuple without evidence stays hidden. Paste is the fallback and can launch without any direct provider.

Use distinct build IDs and single-use attempt IDs, bound to the Worker instance, revision and pending stage.
Allow one in-flight attempt. Preserve native retry classification, order and recipe, bounded to six underlying
HTTP attempts per build, 90 seconds total and 20 seconds per attempt. Count retries and identity HTTP calls.
Resolve the lower of the configured output-token cap and 4,096 before computing recipe identity. The cap
enters the existing recipe key input. The page refuses attempts above the approved cap. Apply these limits,
disclosure, screening and cancellation to every tuple. Reject requests over 256 KiB and cap streamed, decompressed
replies at 1 MiB before decoding. Apply any stricter user ceiling. Abort on exhaustion,
edit, cancel, key replacement, Forget or page disposal. Invalidate the exchange before aborting and clear the old
key reference before accepting a replacement. Late, duplicate or malformed messages cannot advance the build.
An active malformed exchange ends in a safe terminal diagnostic.

The key lives only in page memory and goes only in the admitted provider header. Before handing data to Rust,
the controller rejects credential echoes in raw bytes and decoded strings and replaces provider errors with safe
codes. The guarantee covers Velme-controlled channels and depends on the trusted page, deployment and selected
provider. Browser R-SYNTH-23 keeps at most 32 in-memory summaries, one per completed or aborted `complete()`
call, limited to safe codes, attempt counts and timing. Lock and store hits produce no entry. Native synth logging
stays as specified. Persist or log zero keys, headers, prompts, replies, run values or raw provider errors.
Clear browser summaries on reload.

Use the pinned provider and model in the existing native synthesis key inputs. Derive identity locally. Per-codec
goldens pin initial and retry recipe text, input and output framing, token-affecting options, registry identity,
usage decoding and protected-candidate exclusion. Preserve native recipe bytes and token inputs wherever reused.
Protocol metadata adds no prompt tokens. Record measured usage per tuple. Prices and tokenizers can differ.

Paste is the D-256 default. The shared provider emits one goal's notation-format request. Accept a complete bare
candidate or one complete fenced notation candidate with surrounding prose. Refuse ambiguous replies, extra
candidates, model questions and batch framing. Extract under the existing parser and run the ordinary validation,
verification and identity path. Preserve the existing direct-provider recipe bytes and identity inputs when reused.
Use stable `paste/manual` provenance and the existing synthesis identity inputs for paste. Safe retries use the
same revision, goal and recipe context, plus screened diagnostic codes and locations. Exclude protected cached
candidates from requests and retries. Golden tests cover both paths. Chat context, tool constraints and caching
can change token use. The Worker envelope and state events add no model tokens; savings require measurement.

The browser prompts for one reply at a time in dependency order. Copy requires a fresh gesture. Refuse stale
or duplicate submissions and resume the current goal after safe retry. Offer an explicit switch to paste on refusal or when
direct mode is unavailable. Switching cancels the original build. The UI may show which goals verified in a pending
multi-goal build. A failure, cancellation or edit discards the staged generation.

P7b3b ships `velme build --provider paste` with the shared provider. Interactive mode reads one reply for the
current goal up to a line containing only `:end`, then moves to the next goal or offers a screened retry of
the same one. EOF before the delimiter leaves that reply pending. Noninteractive stdin or file reads one
bounded reply to EOF per explicit submission. An empty submission leaves the reply pending. Emit the next
prompt and continuation when a reply is needed. Bind each reply to source revision, current lock generation,
goal, recipe key and attempt with screened retry codes. Recompute the pending scope and refuse stale or
mismatched replies before validation. Use native verification and lock publication for accepted entries.
Pending leaves the current goal unresolved and keeps prior verified entries. Publish no rejected candidate.
Test two goals, a retry, pending EOF and stale continuation for interactive and explicit submissions.

### 5. Parity and size gate (INV-3/5, R-RUN-05/07/12/14/31/37/38, AC-RUN-26, R-CLI-32/33, D-22/187/191/207/240)

Compare the exact `velme run --json` bytes for the locked `examples/beginner/double_then_add_one.velme`
case (`Main`, `x=4`). Assert output `9` and the `Double(4)`, `AddOne(8)` call sequence before comparing. Use the native
interpreter and browser WASM. Compare native production concurrency and `--jobs 1`. Assert actual wave admission
in fixtures with multiple runnable siblings.

The shared trace projection drops exactly top-level `trace.stopped_by` and `start_us`, `end_us` and `duration_us`
on invocation objects under `goal` and `calls[].run`. User fields with those names stay intact. Compare all other
canonical bytes, including `stopped`, VL0611, root-only accounting with empty `calls` and `checks`, call order,
effect ordinals, counters and truncation. Pin relative paths, inputs, lock, artifacts, effective limits, a UTC
snapshot, a 53-bit seed and ordered effect outcomes.

Inject the UTC snapshot, monotonic timer and entropy at the host boundary. Production obtains those from the
host; random values use the existing Rust BLAKE3 derivation from seed, invocation path and ordinal. Replay's
hash map is lookup-only. Shared Rust codecs preserve typed field/list order and signed decimal precision.
Use the Rust counter widths and overflow semantics. Keep counters above 32 bits intact through serialization.
Charge the same interpreter, membership and scheduler fuel in both hosts.

The dossier includes competing same-wave failures and schedules that observe different raw cap keys. Assert the
keys differ and compare identical projected output and traces. Include ordered loop calls, trace truncation,
fixture hit and miss, UTC date rollover, a large signed decimal and a seeded counter above 32 bits.
Use CLI replay for recorded effects and a native injected-context harness for live staging and dry-run preview.
Assert rollback, preview prefix and immediate refusal. Inject time deterministically for timeout-code parity.
Run a separate real cancellation and watchdog check for host termination and stale replies.

Use one release-pinned headless Chromium build in CI and record the version. Cap each harness case at 30 seconds
and the parity process at 180 seconds. Use a shorter deadline for the real watchdog test. Exercise the §2
resource envelope at tiny and just-under/over limits. Fail on a stack or allocation trap in any admitted case.

Measure the built WASM, browser glue, Worker entry scripts and in-tree TypeScript adapter, individually and
in total with `gzip -n -9`. Verify each asset against the P7b release manifest and fail on a missing asset or
gallery entry. Pin the checked-in source, `examples/beginner/velme.lock`, the selected `.velme` artifact closure
and its digests, and the `Main` input in the manifest.
Label full-runtime size info only. Propose its budget after measurement. G8 verifies this manifest, browser
authority, locked gallery parity, the dossier and the size report (AC-RUN-67, AC-WEB-01).

### 6. Playground v1 and release confinement (INV-4/5/8, R-CLI-17, R-SEC-09/10, new R-SEC-22, new R-WEB-01/02)

Ship a static Svelte site with TypeScript stores on Cloudflare Pages. The gallery opens a complete locked
project snapshot. The editor, Check, Run, Trace, lock and Preview panels read host snapshots. A learner edits
a volatile copy and can reopen the original gallery revision. Ship at most 20 gallery projects, each under §2
admission limits and 4 MiB of assets. Load one on selection after validating the entire project manifest.
Gallery selection invalidates the preceding revision and its work. BYO and paste are separate authoring paths.

Serve the bootstrap and release manifest with revalidation and release assets at immutable content-addressed
URLs. Publish the runtime-build hash as a release identifier with the compiler revision and digests of release
assets. The page verifies the exact WASM bytes it hands to each Worker for instantiation. Pin the Worker and
glue URLs to the same trusted release and check the release and protocol handshake. A separately fetched script
cannot authenticate the bytes that `Worker()` loads. Serve page, Workers and glue from the protected release
origin. Refuse a mixed release and retain committed data on startup failure.

Enforce a page CSP with `default-src 'none'`, same-origin release scripts, styles, fonts, images and Worker URLs,
`connect-src` limited to the release origin and verified provider origins, and `object-src`, `base-uri`,
`frame-ancestors` and `form-action` set to `'none'`. Each URL-loaded Worker gets its own enforced response
CSP with `default-src 'none'`, `script-src 'self' 'wasm-unsafe-eval'` for pinned glue and WASM,
`connect-src 'none'` and `worker-src 'none'`. Serve no `blob:` or `data:` scripts, inline scripts or generic
eval. Check deployed assets, gallery activation and enforced response headers on the page and every Worker URL,
including the Stage 1 Worker when enabled. Provider access belongs solely to the page controller. Escape control
characters and render untrusted values as text. User text never supplies markup, active links, styles or trusted labels.

User programs run in a separate execution Web Worker with its own WASM, registry and lock. The trusted build
Worker has its own instance. Admit one active operation across the execution and build Workers and one pending
report per instance. The Stage 1 state Worker has its own bounded lane (D-306): one step in flight, a FIFO of at
most 8 pending events per demo, overflow refused with a status line, and its own memory bound.
The controller watchdog terminates the owning Worker on cancellation or timeout (30 seconds for check/run/preview
and active paste processing, and §4's deadline for provider Build). A paste wait consumes no Worker time. The user
resumes the revision with a fresh submission. Enforce project, depth, stack, allocation and message caps separately.
Retain the current project, latest committed report and file snapshots, and one staged build in page memory.
Discard stale replies by instance, revision and request ID. Restart from committed data and the current project.
All store writes go through Stage 0 from the first shell change.

The public site offers no hosted account or key, telemetry, remote CSP reports or program/data retention. Keep
the static asset requests free of program and session data and leave analytics and access-log exports disabled.
The public P7p gate requires legal review followed by approval of the D-37/R-SEC-10 consent and retention policy,
including for paste-only launch. Include static-host request metadata and retention in the disclosure. Hosted
key service (Turnstile, rate limits, spend cap), a fetch proxy
(SSRF blocklist, allowlist, rate limits and separate security review), and browser live consent and secrets are later.

### 7. State ownership (P-2, INV-1/2/4–8, R-TYP-02/08, R-RUN-13/31, new R-WEB-03, D-293, Q-19/21/49–51)

**D-293.** Pure, effect-free, locked Velme goals may own playground state. Trusted facts (the validator, lock, check and trace verdicts) and every authority decision (consent, approval, secrets, starting a run or build) stay in host Rust and in components the host owns. Velme state refers to facts only through non-authoritative selectors, and its intents come from a closed, UI-only allowlist per panel. This amends Q-19; INV-1, INV-2, INV-4 and INV-5 are unchanged.

| Rule | Boundary |
|---|---|
| S1 | Rust produces validator, lock, check and trace facts. Trusted Svelte panels take verdict, associated text and style from host-owned tables and components. |
| S2 | The host mints opaque selectors that bind panel/table kind, Worker instance, project revision, result generation and row. Stage 1 demo selectors instead bind the demo run, its committed generation and row, never the project revision (`tooling/42` R-WEB-03, D-308). Shell diagnostic selectors bind list, epoch, report, revision and row, and outlive the Worker that made the report. The locked `Selection` record stores one, and the page checks that it still names a row each time it draws it (D-368). Unknown, forged or stale selectors clear selection and leave the trusted fact and its verified status intact. |
| S3 | The host owns consent end to end, including batch contents, mounting outside Velme-driven layout and the fresh gesture that conveys approval. Goals cannot invoke run, build, clipboard, navigation or approval. |
| S4 | State goals are effect-free. Admit focus and scroll only within the owning preview pane, on its allowlisted targets. Stage 3 Settings, layout and panel navigation and the Stage 4 `Selection` record admit no intents. Preference persistence requires a separately approved schema with retention and deletion rules under D-37 and an amendment to R-WEB-09 (D-329). Network or file I/O requires declared effects outside this state path. |
| S5 | Pin the release-authored state goals and their lock. Revalidate the entire effect-free subtree with synthesis disabled and test with `velme test --locked`. A user's valid lock does not confer state-goal provenance. |
| S6 | Give Stage 1 evaluation a dedicated terminable Worker and runtime, pinned to the release with its own enforced no-network CSP and no provider port. User output stays in the untrusted preview. Only host-minted selectors reach the trusted tables. |
| S7 | Validate next state and all local intents against their types, caps and targets, then commit them together. Any validation or execution failure retains the prior state, executes zero intents and leaves trusted panels live. |
| S8 | Use a fixed host-authored event-to-goal table and typed per-kind records. The host chooses the goal. No enums or ADTs (R-TYP-02). |

| Stage | Scope and exit |
|---|---|
| 0, P7p | Route every store write through pure `reduce(state, event)` and a serial dispatcher. A lint catches a direct write. Replay the redacted event sequence to identical state. |
| 1, conditional P7p4 | Release-authored cart and form preview demos. Ship only with native locked byte parity, confinement checks and all budgets below. |
| 2, deferred | No tutorial or gallery filter to migrate. Either future feature still requires shadow parity with the TypeScript reducer on a corpus and generated events before replacement (D-326). |
| 3, P10 and later | Settings first, then layout and panel navigation. All stay in page memory only (D-329). Require shadow parity with the TypeScript reducer and Stage 3 intent-policy fuzzing before cutover (D-326, `tooling/42` R-WEB-03). |
| 4, P11c and later | Diagnostic selection first, as the locked `Selection` record with an empty intent policy (D-368). Trace and lock rows have no selection (D-370). Test forged selectors, invalidation and failure recovery. |
| 5, not built | Read-only lifecycle mirror, until a feature needs one (D-371). It would require a test that state goals cannot initiate work. |
| Never | Source buffer text, verdicts, consent, approvals, opt-ins, secrets or authority to start or publish a build or run. |

Stage 0 state uses typed records, lists, Boolean, Text and Number. Revisions, selectors and IDs are
opaque Text. Canonical decimal strings encode exact numeric data across JS; no JS floats, maps, dates or unions
enter event payloads. Use one typed payload schema per event kind. Initial events cover activation, revision
change, start, terminal status, selection and reset, with revision, request and result IDs as relevant (D-326).
Payloads contain safe status codes and selectors. Buffers, keys, raw diagnostics and result values live in host
tables. The dispatcher assigns arrival order. Edits invalidate pending completions before any dispatch for the
new revision. Discard duplicate and stale events and refuse unknown kinds or malformed payloads before reduction.

Reset starts a new epoch from the initial state except for explicitly retained view records. Under the P7p3
reading, keep the committed theme, font, size and split across reset (`tooling/42` R-WEB-03).
Reset also keeps the selected tab and requires Code, displayed as Check at 768 px and wider (D-366).
It keeps the selected diagnostic row too, whose selector then names nothing (D-368).
Development replay starts from the recorded initial state or an
eviction checkpoint and applies the checked sequence under the same reducer version. Keep the log in memory,
with a 1,000-event and 256 KiB total cap including the checkpoint. Evict oldest whole events and advance the
redacted checkpoint to preserve replay. Log only allowlisted fields. There is no persistence, export or
analytics. Any future persisted schema needs D-37 approval and versioning (Q-51).

Pin the Stage 1 event table and types in release assets (D-305, D-307): one `velme-state-table/1` asset whose
digest the manifest carries, holding per demo the pinned source, lock and artifacts, the record schema generated
from sema, the canonical initial state, the event-to-goal table with payload fields and allowed payloads, the
intent allowlist and the caps. Stage 1 runs in a dedicated role-fixed state Worker (`state-worker-<hash>.mjs`) over
the release runtime WASM with a state-only export. Each step is stateless: the controller sends the fence, demo,
kind, canonical state and payload, and the Worker replies with the echoed fence and the next state and intents or a
refusal code (`invalid_state`, `invalid_intent`, `fuel`, `not_pinned`, `malformed_protocol`). Selectors are
`s<decimal>`, opaque to Velme. The controller gives each event a 100 ms watchdog over the page-observed round trip
from post to reply; at expiry it yields once so a reply already queued wins, and each (re)start runs one untimed
warm-up step per demo inside the handshake (D-308).
Cancel or timeout terminates the Worker. Fence replies by release, instance, epoch, a demo-scoped revision (moved
only by Start over and activation, never by editor edits), event ID and the demo's committed generation
(`tooling/42` R-WEB-03, D-308). Termination keeps the last valid state and trusted panels, applies zero intents, and
restarts from committed state. Use one typed goal per cart add
or remove and per form field commit or reset. Editing text updates TypeScript immediately. Keystrokes never go
through Velme. Return local focus/scroll intents only. Measure event round trip including encoding, execution,
validation and application on the four-performance-core reference laptop (`delivery/51` §6). Record CPU, OS
and pinned Chromium version with the release build. Warm up 100 events per demo then measure 1,000 per demo
in an isolated process. Use nearest-rank percentiles per demo. Report and enforce all measured budgets.

| Budget | Ceiling |
|---|---|
| Event p95 / p99 | 4 ms / 8 ms |
| Fuel per event, including scheduler and membership | 200,000 |
| Canonical next-state bytes / items per list | 64 KiB (65,536 bytes) / 1,000 |
| Stage 1 incremental bytes (state Worker entry + in-tree binding and demo pane, measured alone, D-309) | 15,000 bytes gzip (`gzip -n -9`, D-305) |

The binding in this budget is the in-tree wrapper. The state Worker reuses the release runtime WASM and glue, which
D-299 already bounds. A separate run-only adapter measured 698,451–769,828 B gzip against the former 400,000 B
row and was deferred (D-305). D-323 resolved Q-44 with one portable interpreter core for locked pure goals,
signature-generated types and TypeScript first. Native parity runs 1,000 seeded events per demo in process
against the state Worker's exact bytes and `velme run --locked --json` on 100 of them (D-307).
Retain the shadow corpus as locked examples and rerun it on version bumps. Re-synthesis can drift even when
a new candidate verifies.

### 8. Browser threats (INV-1/4/5/8, R-SEC-08–10/14/17/20/21, new R-SEC-22)

| Threat | Mitigation | Test |
|---|---|---|
| Malicious pasted program or reply | Bound bytes and nesting before decode. Analyze source, verify candidate IR and meter the isolated runtime. | Exercise overlong and malformed input, undeclared effects and tampered artifacts. Assert refusal before effects. Terminate a hung Worker and verify recovery without publication. |
| Key exfiltration by user code | Separate provider authority, exchange, instance and network policy. Screen provider replies before handoff. | Use a sentinel key. Assert only the admitted header at the provider receives it. Exercise read, fixture, send and echo cases. Check Worker messages, UI, store and summaries for leakage. |
| Trusted panel spoofing | Render user content as text. Trusted components use host tables and scoped selectors. | Pass markup, control characters, fabricated selectors and stale messages. Assert no active controls or changed verdicts. |
| Site supply chain or mixed assets | Pin toolchains and dependencies, use protected CI releases and verify the exact WASM bytes. Bind immutable Worker and glue URLs to the release. | Verify the production manifest and reject altered WASM and mixed-release handshakes before loading IR. |
| CSP bypass | Enforce policies on page and both Worker responses. Restrict all active content to the pinned release and provider networking to the page. | Inspect production headers in Chromium. Assert disallowed script, active markup, external Worker and Worker network operations are blocked. Verify ordinary WASM and authorized mocked page Fetch still work. |

## Effect on invariants

- **INV-1:** Shared parser, IR validation and strict locked loading protect each executable registry.
- **INV-2:** Deterministic checks produce host verdicts. Preview output cannot supply those verdicts.
- **INV-3:** The same scheduler, interpreter and report codecs preserve order, accounting and terminal outcomes.
  Compare trace bytes after the projection that R-RUN-12 permits.
- **INV-4:** Preflight and immutable scope enforce D-294. Page-authorized synthesis and local UI intents confer
  zero run authority.
- **INV-5:** Static and run-time limits apply even in a serial Worker. Admission, memory and lifetime each have a bound.
- **INV-6:** Source fixes the acyclic call graph. State goals are selected by a fixed host event table.
- **INV-7:** Locked runs use local bytes. Synthesis is explicit and the core retains a provider-neutral boundary.
- **INV-8:** Keys and verification metadata continue to identify immutable artifacts. Release identity identifies the
  deployed host and is checked independently.
- **INV-9:** Host dependencies flow inward. The interpreter and native WASM backend see `EffectHandler` only.
- **INV-10:** Existing diagnostic meanings stay stable. Host protocol and watchdog stops have their own tags.

## Proposed decisions and open questions

Rank options by use cases unblocked, then by least friction. Every option must preserve the authority and
privacy boundaries. V1 uses the recommendations below pending review.

| Id | State | Ranked options and recommendation |
|---|---|---|
| Q-47 (new) | Proposed answer | 1. Add `velme-web` beside `velme-cli` over the portable core. Serves gallery, authoring and Q-44. 2. Use a site-specific embedding for gallery and authoring and revisit reusable embedding under Q-44. |
| D-293 (new) | Proposed | 1. Adopt §7 with Stage 0 and an optional Stage 1 gate. 2. Keep all state in TypeScript. It ships the same authoring surface and defers state-goal demos. |
| D-294 (new) | Proposed | 1. Adopt the immutable scope and preview authority in §3 for local authoring and integrations. 2. Offer pure examples only and defer all effect demonstrations. |
| D-295 (new) | Proposed | 1. Use the smaller, explicit browser envelope with actionable refusals (§2). 2. Defer bounded report streaming until larger reports unblock a use case. |
| Q-48 (new) | Open for future live consent | 1. Specify per-run consent and a secret boundary in a dedicated security review if live browser integrations are needed. 2. Keep Preview and fixtures indefinitely. V1 preview-only authority is settled by D-294. |
| Q-49 (new) | Open | 1. Closed, local UI intents. Network and files go only through declared effects. 2. Host-only UI actions until a panel needs intents. Elm-style network commands violate INV-4. |
| Q-50 (new) | Open | 1. One goal and a typed record per event. Ship on the current type catalog. 2. Consider enums under a separate language RFC for future dispatch. |
| Q-51 (new) | Open | 1. Keep dev replay in memory. 2. Version a public persisted schema when sessions need sharing, subject to D-37 review. |

## Alternatives and drawbacks

1. The shared core and sibling host serve the locked gallery, paste authoring and future TypeScript embedding
   with one evaluator. The split requires a real native compatibility and dependency audit.
2. A Playground-specific embedding can deliver the gallery and authoring sooner. Q-44 would need another
   integration and a second boundary review.
3. A server-side runner adds upload, retention, accounts or rate controls and loses offline execution.
4. Wasmtime in the browser or a separate JS compiler/evaluator adds another conformance target and a larger
   execution surface. The interpreter covers v1 (P-4).
5. Giving state goals ownership from day one puts extra budgets and revalidation on the launch path. Stage 0
   and a conditional locked Stage 1 keep the demo possible. Keeping state in TypeScript remains lower friction
   if the demo misses its limits.

## Slices

Add P7b and P7p to `delivery/50` in place of the Playground Future entry. Route `tooling/42` from
`SPEC.md`. P7b's gate precedes P7p. Register browser criteria as non-ignored Rust `#[test]` functions named
`ac_*` in `xtask/tests/browser_gates.rs` so `cargo xtask ac-audit` sees them. Run the matching tests at each gate
with `cargo test -p xtask --test browser_gates <test-name>`. Fail on a missing runner, missing inputs or nonzero
runner exit. Register AC-WEB-05 only with a passing Stage 1 (AC-QA-03, D-139).

### P7b. Browser host

| Slice | Scope and criteria | Named exit checks | Tier |
|---|---|---|---|
| P7b1a | Extract build, codecs, store and publication seam with minimum scheduling and verification ports. Keep native facade. Amend R-CMP-02/03, D-15, AC-CMP-01 and AC-REL-01/03. | Compile the extracted build independently. `browser_store_build_transaction` covers lookup, verification, overlapping builds and failed, cancelled and stale publication. Native facade snapshots pass. | Opus · high |
| P7b1b | Extract scheduler and host ports. Extend layering and `no_sdk` (new AC-CMP-12, `compiler/20`). | `ac_cmp_12_portable_graph` builds locked wasm32 and native, checks normal/build/dev edges and rejects forbidden edges and feature leaks. `serial_wave_matches_native_admission` covers sibling accounting and verification. | Opus · high |
| P7b2a | Adapter, handles and shared reports (new AC-CMP-13, `compiler/20`). | `ac_cmp_13_locked_adapter_reports` covers AC-ART-11, membership Check, lock diagnostics and precedence, incomplete closure, exact report bytes and stale handles. | Opus · high |
| P7b2b | Fixture fetch and virtual files (part of new AC-RUN-66, `runtime/30`). | `browser_fixtures_and_virtual_commit` covers identity, duplicate/miss, response caps, path/case and listing rules, staged reads, rollback and single publication. | Opus · high |
| P7b2c | Effect admission and dry-run preview (completes AC-RUN-66, `runtime/30`). | `ac_run_66_browser_scope_and_preview` covers bindings, approvals, mixed public and excluded routes, VL0803, cap precedence and immediate refusal with zero dispatch and publication. | Opus · high |
| P7b3a.1 | Portable provider exchange, Anthropic codec and authorization contract (part of new AC-SEC-21, `tooling/41`). | `browser_provider_exchange_contract` covers authority and bounds. `anthropic_browser_codec_goldens` covers Haiku and Sonnet request/retry, identity and replies. | Opus · high |
| P7b3a.2 | OpenAI Responses codec over the shared exchange (AC-SEC-21). | `openai_browser_codec_goldens` covers recipe, identity, request/retry, replies and streaming caps. | Sonnet · medium |
| P7b3a.3 | Verify DeepSeek compatibility and reuse the codec only on evidence (AC-SEC-21). | `deepseek_browser_codec_goldens` covers its pinned recipe, identity, request/retry and replies when compatible. Verify a failed or absent probe hides the tuple. | Sonnet · medium |
| P7b3b | Shared paste provider and native CLI stdin/file continuation (AC-SYNTH-87/89/91/123). | `paste_request_and_retry_goldens` covers extraction, recipe, safe retries and protected cache exclusion. `paste_cli_continuation` covers interactive, stdin and file, two goals, retry, EOF, stale scope and lock publication. | Sonnet · medium |
| P7b4a | Differential parity and bounded harness (new AC-RUN-67, `runtime/30`). | `ac_run_67_browser_native_parity` covers §5's dossier, including the real gallery run and separate watchdog test. | Opus · high |
| P7b4b | Release identity and size baseline (new AC-WEB-01, `tooling/42`). | `ac_web_01_browser_host_gate` requires a nonempty locked gallery with report and trace parity, verified release manifest and complete gzip measurements. | Sonnet · medium |

**P7b gate (G8).** Verify the P7b manifest and its checked-in `double_then_add_one.velme` entry. Pass the wasm32
build, boundary, authority and dossier tests, with exact locked gallery report and projected trace parity.
Report the complete full-runtime gzip measurement as info only. Set its budget after measurement.

### P7p. Playground v1

| Slice | Scope and criteria | Named exit checks | Tier |
|---|---|---|---|
| P7p1a | Static release, CSP and Worker confinement (new AC-SEC-22, `tooling/41`). | `ac_sec_22_browser_release_confinement` checks production headers, mixed releases, exact WASM bytes, zero Worker egress, memory/admission limits, termination and committed-state recovery. | Opus · high |
| P7p1b | Shell, gallery, trusted panels and first Stage 0 dispatch (new AC-WEB-02, `tooling/42`). | `ac_web_02_locked_gallery_shell` selects a real example, validates activation and bounds, checks/runs it and displays its lock and trace through scoped host data. | Sonnet · medium |
| P7p2a | Integrate authorization (completes AC-SEC-21, `tooling/41`). | `ac_sec_21_explicit_provider_build` checks disclosure before approval, zero dispatch on queued edit/cancel, fresh authorization, key boundaries and release evidence for each enabled tuple. | Opus · high |
| P7p2b | Integrate paste UI (new AC-WEB-03, `tooling/42`). | `ac_web_03_paste_authoring` checks disclosure and Copy, retry, fallback, resume, cancellation and generation publication. | Sonnet · medium |
| P7p3 | Complete Stage 0, lint and in-memory replay (new AC-WEB-04, `tooling/42`). | `ac_web_04_reducer_replay` rejects direct writes and malformed events and covers deterministic replay, reset, redaction, eviction and stale completions. | Sonnet · medium |
| P7p4 | Conditional Stage 1 (new AC-WEB-05, `tooling/42`). Extend AC-SEC-22 to the state Worker. | `ac_web_05_locked_preview_state` checks parity and budgets, stale selectors, invalid state or intents, effectful or unpinned artifacts, termination, stale replies and recovery. | Opus · high |

**Public P7p gate.** Pass deployed asset, header, confinement, gallery activation, authoring and reducer checks.
Require live CORS evidence for each enabled tuple, approved consent and retention after legal review even with
paste only, and AC-SEC-22/AC-WEB-05 coverage of the state Worker when Stage 1 ships.

## Spec gaps

| Slice | Narrow v1 interpretation |
|---|---|
| P7b1 | Native facade and defaults remain. Amend R-CMP-02/03 and test declared/target features and dev edges. Extract the minimum build verification port first. Keep lock/store/backend order, one browser publication owner and serial wave accounting (§1). Host clock/entropy and exact counter rules are in §5. |
| P7b2 adapter/reports | One source with bounded support files and an all-or-nothing native Run closure. Preserve lock error precedence and reserve example verification for Build and release inputs. Invalidate handles on edit/cancel/Worker replacement. Use canonical bytes and slash paths. Omit raw IR. Meter physical resources and refuse browser-only overflows before commit (§2). |
| P7b2 fixtures/files | Shared query normalization, refuse duplicate fixture keys and miss with VL0608. Screen response fields and bound bytes. Use scoped path folding, byte-order listing, committed reads and one compare-and-publish (§3). |
| P7b2 preview | Compute effective scope before screening selectable routes and resolved calls. Use VL0803 for an excluded selection, no DNS, bounded safe prefix and prospective paths/sizes with zero publication (§3). |
| P7b3 | Authorize bounded attempts after disclosure for one pinned, live-verified tuple at a time. Keep keys and safe summaries in memory. Paste handles one candidate with screened retry and stable provenance. Defer questions/batches. Ship interactive and explicit stdin/file continuation with native publication (§4). |
| P7b4 | Project invocation timings and top-level `stopped_by`. Pin gallery and dossier inputs, limits, harness, engine and clocks. Separate injected and real stops. Use the G8 manifest for release identity, asset coverage and informational gzip size (§5). |
| P7p1 | Static Pages, immutable assets, response CSP per Worker and pinned release IDs. Bound gallery activation, use host-rendered panels, restart from committed data and dispatch first writes through Stage 0. Public release requires consent and retention approval after legal review, including for paste only (§6). |
| P7p2 | Replace/forget aborts and clears the key. Disclose before the authorizing gesture. Switch to paste explicitly and resume a fresh reply per goal. Show pending status and discard staged partial builds on failure, cancel or edit (§4). |
| P7p3 | Typed per-kind state/event schemas, opaque IDs and exact numbers, serial edit/completion order, stale/duplicate discard, invalid event refusal, reset epoch and redacted checkpoint replay within in-memory caps (§7). |
| P7p4 | Conditional cart/form demos with scoped selectors, typed events, pane-local intents and revalidated release locks. Terminate a dedicated no-network Worker, fence stale replies and recover committed state. Apply next state and intents together within §7's measured hard caps. |

## Owner decisions

Decided 2026-12-13.

1. **Native paste ships in P7b3b.** Ship stdin and file input with the shared provider and §4 continuation (D-256).
   - Alternative. Schedule a native-only paste slice after P7b and before the P7p authoring gate.
2. **Omit `buildFromIR` in v1.** Locked load and paste cover launch paths (Q-44).
   - Alternative. Accept one manual IR-JSON candidate per goal with verified provenance and atomic publication.
3. **Support Anthropic Messages, OpenAI Responses and DeepSeek.** Haiku defaults among BYO options when enabled,
   and Sonnet is selectable. Pin Codex-class OpenAI models and gate every tuple individually. Paste can launch alone (§4).
   - Alternative. Enable Anthropic only after its own release probe.
   - Alternative. Schedule all direct integrations after a paste-only launch.
4. **Keep conditional Stage 1 in P7p4.** Ship both demos only after parity, confinement and budget checks (D-293).
   - Alternative. End P7p at Stage 0 and schedule Stage 1 after launch.
