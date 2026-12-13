# RFC 0007: Outbound actions (send and notify)

- **Status:** accepted 2026-12-12 by the owner (D-274–D-283). Architect re-review 2026-12-12: 3 P1, 4 P2, 1 P3,
  folded in.
- Architect pre-read 2026-12-12: 3 P1, 5 P2, 1 P3, all folded in.
- **Spec ids touched:**
  - **SPEC.md §4 Effects:** add `send`. Answer Q-37 for POST, PUT, PATCH, DELETE and notifications.
    Keep the rest of Q-37 open.
  - **Language and compiler:** `language/10` R-SYN-25/28, `language/12` R-GOAL-24–26/31,
    `language/14` §6 and R-BLT-09, `compiler/21` R-IR-01/13/15/28, `compiler/22` R-SYNTH-38/40/61/68/72–74,
    `runtime/32` R-ART-03/22/23/30, AC-ART-01/19, AC-SYNTH-82/83. New AC-IR-43 and AC-SYNTH-123.
  - **Security:** `tooling/41` R-SEC-08/14–20, AC-SEC-16, new R-SEC-21 and threats T-23–T-29. New AC-SEC-19/20.
  - **CLI:** `tooling/40` R-CLI-17/27/30–34, AC-CLI-39/40, new R-CLI-37 and the exit-code table. New AC-CLI-50–52.
  - **Runtime:** `runtime/30` R-RUN-09/19/20/24/31–34/37/38/41, AC-RUN-03/41/42/61 and new R-RUN-42/43. New AC-RUN-62–65.
  - **Sandbox:** `runtime/31` §5.1, R-SBX-08/09/17 and AC-SBX-18/19. New AC-SBX-39.
  - **Schemas:** new `docs/schemas/velme-run-3.schema.json`. Add optional publication state, outbound reports and previews to
    `velme-cli-1.schema.json` and catalog and operation entries to synthesis requests. The IR 0.4 schema stays byte-identical.
  - **Errors:** `reference/90` new VL0805 (`SendNotConfirmed`, exit 3, including preview refusal). Extend the reasons or applicability of
    VL0204, VL0505, VL0608/09, VL0611, VL0802–04 and VL0904. Existing exit mappings stay in force.
  - **Decisions:** proposed D-274–D-282 and open D-283 (§11), with D-274 extending D-237 and D-281 amending D-85.
    Q-36's host-only secret boundary applies. Q-40 remains open.
- **Invalidates locks:** unchanged projects keep their locks under §10. An explicit `velme/0.5`
  migration changes the contract key. Existing `fetch` stays GET-only.

## Summary

A goal can declare `send` for POST, PUT, PATCH or DELETE, including plain-text notifications. Saved
approval covers an HTTPS origin, a typed path template and a method set per destination. Velme stages
notifications and fire-and-forget writes until checks, consent and local publication succeed. For
flows that need an API response, `request` runs at the call with a saved unattended opt-in for that
destination and method or a fresh terminal prompt. A later failure leaves those requests on the report.

The unattended allowance defaults to ten requests per run and can rise to 500. Preview can read
granted files and run approved GETs. It sends and publishes nothing, and stops at an immediate request
after showing it. Records capture request digests and safe immediate responses. Replay uses those
responses offline and repeats no outbound action. Token-bearing webhook URLs stay in the secret store.

## Motivation

A price alert or renewal reminder can send a notification on a schedule. A sync job can post invoices
or update CRM entries as their IDs change. A goal that creates an entry can use the returned ID, and a
goal that searches a POST-based API or GraphQL endpoint can use the result in the same run. The same
grant and report serve a beginner reviewing a notification and a professional auditing a sync (D-172).

## Design

### 1. Surface (R-SYN-25, R-GOAL-24–26, R-BLT-09)

| Capability | Operation | Result | Wire body |
|---|---|---|---|
| `send` | `post_json(destination, path_args, body)` | `Boolean` | POST, `application/json` |
| `send` | `notify(destination, path_args, message)` | `Boolean` | POST, `text/plain; charset=utf-8` |
| `send` | `put_json(destination, path_args, body)` | `Boolean` | PUT, `application/json` |
| `send` | `patch_json(destination, path_args, body)` | `Boolean` | PATCH, `application/json` |
| `send` | `delete(destination, path_args)` | `Boolean` | DELETE, zero bytes and no Content-Type |
| `send` | `request(destination, method, path_args, body)` | `HttpResponse` | JSON for POST/PUT/PATCH, zero bytes and no Content-Type for DELETE |

`send` is contextual in `effects` and requires an explicit `velme/0.5` header (D-237). Earlier headers and
headerless programs retain their names and behavior. All operands are `Text`. The destination is a config
label of up to 63 ASCII bytes matching `[a-z][a-z0-9_]{0,62}`. `path_args` is a JSON object (§2). For
`request`, `method` is an uppercase granted method and DELETE requires the empty body string.
JSON bodies are one complete UTF-8 value with up to 128 levels, valid escapes, paired surrogate escapes
only and no duplicate member names after escape decoding. Send the original bytes. Authors can use
`encode_json` (D-183). `notify` requires nonempty text. `fetch` remains GET-only. Caller-supplied headers
and methods outside the table are outside this design.

The staged operations return `true` on preparation. A checked final HTTP status is a value for
`request`, including non-2xx. Scope, transport and cap failures use the normal effect failure path.
A source `effects send` declaration is transitive. Checks can examine ordinary outputs, including
values derived from a stubbed or live response. The operations belong only in effect IR.

### 2. Destinations and bindings (R-SEC-14/19–21, R-CLI-30)

```toml
[effects.send]
events = { origin = "https://api.example.net", path = "/v1/events", methods = ["POST"], secret = "events_key", as = "bearer" }
items = { origin = "https://api.example.net", path = "/v1/items/{id}", params = { id = "uint" }, methods = ["PUT", "PATCH", "DELETE"] }
alerts = { origin = "https://hooks.example.net", path = "/services/{secret_path}", methods = ["POST"], secret = "alerts_hook", as = "url" }
```

- Each label grants one origin and path template with an explicit uppercase method set. Absent or empty
  sets grant zero methods. POST grants both POST body formats. Cap the table at 32 labels. Reject repeated
  or unknown methods, unknown fields, duplicate labels or origin/template pairs and incomplete
  `secret`/`as` pairs as VL0902. Refuse an ungranted label or method as VL0803.
- The origin uses HTTPS with an ASCII lowercase LDH DNS name (A-labels for IDNs) and implicit port 443.
  Reject explicit ports, IP literals, trailing dots, user information, wildcards, queries and fragments.
  Literal path segments are nonempty ASCII unreserved characters except `.` and `..`. Templates use up
  to 16 unique whole-segment placeholders with label syntax. `params` gives exactly their types.
  Use `{}` for no goal-supplied values.
- `path_args` is UTF-8 JSON of up to 4 KiB, with unique decoded names and exactly the declared keys.
  `uint` is a canonical nonnegative JSON integer through 2⁵³ − 1. `text` is a nonempty JSON string of
  up to 256 decoded UTF-8 bytes, excluding ASCII reserved characters, percent, backslash, controls and
  the values `.` and `..`. Percent-encode each value as a single segment, retaining only ASCII unreserved
  bytes verbatim and using uppercase hex. No substitution can add a separator, dot segment, query or
  fragment. For example, `{"id":7}` yields `/v1/items/7`. Check the final wire URL at 2,048 bytes.
  Freeze the exact encoded path through dispatch.
- With `as = "url"`, the secret value is the **whole URL**. Its canonical origin and fixed, non-root
  prefix must match the displayed template on a segment boundary. The terminal `{secret_path}` is reserved
  for this mode and covers 1–16 private segments following the literal path rules. This route takes
  `{}` and is pinned at approval. Changing any private segment requires reapproval. Config and locks
  carry no private URL or path. Config holds the public template and binding name.
- A public route can attach one RFC 0006 `bearer` or `header:<Name>` binding. Apply its reserved header
  list and reserve `Content-Type` and `Idempotency-Key`. Query placement is deferred. `fetch_auth` applies
  only to GET. The same name can appear in both tables and must satisfy both placements.
- After lock, input, grant and offline checks, resolve bindings needed by the mode. Resolve send bindings
  only for a transitive `send` root, including unvisited labels. Resolve names once and validate each
  effective placement in one immutable host snapshot. Use RFC 0006 store precedence, privacy checks,
  child-environment scrub and VL0804/0901/0902 handling. An invalid private URL is VL0804 with the name
  and public template. Before a snapshot exists, diagnostics use fixed reasons and safe field names.
- Refuse metadata names under R-SEC-14 during preparation. At dispatch resolve the approved name as
  absolute with no search suffixes. Check all results, refusing an empty answer or more than 32 addresses.
  Require public unicast, excluding private, loopback, unspecified, link-local, shared, reserved,
  multicast and metadata ranges, including mapped or embedded IPv4. Dial one pinned vetted address
  without fallback or second resolution. Verify TLS against the approved DNS name. Tests inject DNS
  and transport at the host boundary. Projects get no private-network fixture exception.
- Use direct verified TLS and HTTP/1.1 with proxy settings ignored. Follow no redirects. Send the fixed
  User-Agent, origin Host, Content-Length and at most one credential header. Set Content-Type for
  body-bearing operations only. Reject headers over 8 KiB during preparation (VL0803). Disable transport
  request logging, cookies, referrers and caller-controlled headers.

### 3. Saved approval and consent (R-SEC-15, R-CLI-31, new R-CLI-37)

1. `velme allow` shows “Can send data outside this computer”, then labels, origins, templates and types,
   methods, media types and binding names and placements. Show limits including defaults and read and
   fetch grants that can supply data. Explain that immediate requests can leave before checks and
   unattended pairs can send without a preview. Repeat `velme allow --unattended LABEL:METHOD` to select
   pairs, replacing the prior set. Reject duplicate, ungranted or out-of-command uses with VL0902.
   Plain `allow` or revocation (`velme allow --revoke`) clears these opt-ins. When the user-level
   `[send] allowed_origins` ceiling is set, refuse any project destination outside it with VL0902.
   An absent ceiling imposes no additional restriction. The ceiling never grants approval (D-284). `--yes` approves the displayed grant and explicitly
   selected pairs. Resolve only URL secrets and show whether each pinned route is new, unchanged or
   changed. Ask users to verify new or changed routes in their secret store. Approval makes no network calls.
2. Canonicalize the grant with a `send` map by label, each origin, template, sorted types and method set,
   binding metadata and resolved limits in bytes and milliseconds. Lowercase credential header names.
   For absent or empty `send`, keep the exact pre-RFC approval document bytes and hash context, including
   the existing `fetch_auth` variant (D-266). Reject limit overrides without send destinations. For a
   nonempty table hash `{grant, unattended}` under R-CLI-31 with a send-specific context. Sort methods
   by uppercase wire spelling and unattended pairs by label, then wire spelling.
   Save one TOML string per project. A send v1 string is `send/1:` followed by canonical JSON with
   `hash`, `unattended` and `pins` fields. The per-user pin key is also a top-level string. Older
   readers can parse the whole store and still use unrelated legacy approvals. An unknown send entry
   version grants no authority for that project (VL0802 with `allow` help, D-286). Widening authority
   requires a fresh hash context and consent (D-200).
   Keep pairs outside project config. Atomically save each URL pin as HMAC-SHA-256 of project identity,
   grant hash, label and canonical private URL with domain separation and a random user key in the D-271
   protected approval store. Keep pins and keys out of project files, displays and records. A missing or
   changed pin at live preflight or preview is VL0802 with `allow` help. A changed route requires fresh
   approval and opt-ins. Rotating header or bearer values at the same route keeps approval.
3. Live `run` and `trace` with transitive `send` require saved approval. `--allow-effects` gives VL0802.
   An unverifiable store gives VL0901. Set terminal availability at preflight. A terminal error gives
   VL0805. A live send with terminal stdin and `--input -` gives VL0902. Redirected stdin can be read to
   completion. Consent uses a separate trusted terminal handle. `--build` retains normal synthesis and
   lock handling after preflight. Build never dispatches.
4. After evaluation passes, a terminal sees the exact staged batch in dispatch order. When every label
   and method is opted in, the batch skips the prompt on a terminal as well as off it (D-285) and must
   fit the remaining unattended allowance (§6). Otherwise a terminal must confirm the batch and a run
   without a terminal must refuse it. Print the full batch on a terminal before dispatch in either case.
   Count an empty batch as requiring no consent. An immediate request may
   use its saved unattended opt-in, including from a terminal, or take a fresh per-request prompt at
   the call. Use the opt-in if present. Refuse before DNS with VL0805 when its allowance is exhausted
   or both opt-in and terminal are absent. Failed or declined prompts never fall back to unattended.
5. Consent shows invocation, mode, label, method, public origin and template, every typed substitution
   in full, and the resolved public path (or “private route verified”). Show media type, byte count and
   full safely escaped body, or “No body”. For a batch, show whether local files are staged. For an
   immediate request, warn that later checks cannot undo it. Show bodies in quoted length-tagged frames
   with a fixed data prefix per physical line. Escape CR, LF, tabs, quotes, backslashes, controls and invisible
   formatting (R-CLI-17). Flush the preview and trusted prompt, discard queued input, and accept only a
   fresh `y` or `yes` line of at most eight bytes. Write, flush or discard failure, timeout (60 seconds),
   EOF, disconnect or any other answer gives VL0805. The watchdog covers the whole prompt and gives
   VL0603 if it stops first. Prompt on the controlling terminal even under `-q` or `--json`.

### 4. Check, build and test (R-SYN-28, R-GOAL-31, R-SYNTH-72–74)

```velme
goal Alert(message: Text) -> Boolean:
    effects send
    plan: "Notify alerts with the message. Return whether it was prepared."
    examples:
        - Alert("Rate below 100") == true given:
            notify("alerts", "{}", "Rate below 100") == true
```

- Match the exact operation and literal operands across the whole example tree. For a staged update use
  `patch_json("items", "{\"id\":7}", "{\"rate\":99}") == true`. DELETE has no body operand. Reject
  `false` as VL0204. An immediate stub supplies an `HttpResponse` literal, for example
  `request("events", "POST", "{}", "{}") == HttpResponse(status: 201, headers: [], body: "{\"id\":7}")`.
  Type-check and bound fixture results like §5. A normalized 204 or 304 response has an empty body and
  header values reject DEL and other ASCII controls except horizontal tab. An invalid fixture is VL0204.
  Apply fixed operand ceilings and JSON validation without
  project config. Missing exercised stubs give VL0505 and unused stubs are allowed.
- A valid send reached in a generated case stops dependent work and requests an omission. Continue
  independent work in normal deterministic failure order. Any reached check or evaluation failure,
  including a malformed or over-cap request, takes precedence. Report omitted counts and a hint to add
  examples. Each send operation kind must be exercised by the goal itself in a passing author example
  with its exact stub. Missing coverage is VL0505 naming the operation. Use fixed ceilings per case.
- `velme check` type-checks operations and stubs without running goals. Synthesis and lock verification
  and `velme test` use only fixtures for effects. They cannot open a send queue or transport, do DNS,
  resolve live bindings or make any effect network request, even with approved config or `--build`.
  Configured synthesis-provider traffic is separate. Examples use synthetic values.

### 5. Preparation, dispatch and duplicates (new R-RUN-42/43)

1. The shared host finishes §6 checks, freezes eligible bytes and assigns a zero-based, run-wide encounter index
   as each request is prepared. Preview and consent display that index alongside the invocation and ordinal. In a transitive `send` run, visit runnable bindings in existing dependency
   waves with source order as the tie-break, depth-first and with ascending loop indices. Run one
   invocation at a time irrespective of `--jobs`, preserving R-RUN-09 sibling evaluation and failure
   precedence. Every effect consumes its normal per-invocation ordinal. A staged call queues the
   request and returns `true` without DNS. An immediate call obtains §3 authority and attempts
   dispatch before evaluation resumes. Close the immediate gate as soon as any required failure is
   known, including a failed check, result budget exhaustion or immediate refusal or transport failure.
   Continue siblings in the prescribed order. A later immediate call that prepares successfully records
   `VL0805` with reason `gate_closed` and state `not_sent` before prompting, charging unattended
   allowance or starting DNS. Preserve R-RUN-09/31 primary diagnostic precedence and report the blocked
   dispatch as a consequence of the earlier failure. A received non-2xx response remains a value.
2. Once evaluation, checks and assertions pass, sort the prepared staged batch by R-RUN-33 invocation
   path (source order, loop indices ascending, depth-first), then ordinal. Check batch consent or
   headless admission before publication. For a staged batch, use D-273 set-asides even without protected
   stores. Check stop state before publication and each set-aside and rename. Keep backups until all
   renames and the final stop check succeed. A stop before that point rolls back through pinned
   handles, restoring originals and removing new files, scratch and empty created directories. Use at
   most one cleanup pass within five seconds with no detached mutations. On deadline or interference
   preserve remaining backups and report unresolved paths and backup locations. Existing D-273 recovery
   applies to ordinary publication errors. After the commit point retain files and clean backups.
   Commit or cleanup failure leaves all staged requests `not_sent`.
3. After successful publication (a no-op if there are no staged files), dispatch the staged batch
   serially and stop at the first failure.
   For either mode, check stop state and the destination floor before the attempt and again at socket
   handoff. Staged sends close after checked final headers. A checked 2xx acknowledges acceptance,
   and any other status fails the batch with VL0608. No staged response goes to the goal.
   `request` returns any checked final status, the received-order subset `content-type`, `location` and
   `retry-after` using fetch's header representation, and the bounded UTF-8 body. It sends fixed
   `Accept-Encoding: identity` and rejects non-identity encoding or invalid UTF-8 with VL0608.
   Limit and screen all received headers and the body before releasing the result (§§6–7).
4. Report every prepared request in encounter order in human output and `results[].outbound.requests`,
   even with `-q`, a failed check, cap, handled watchdog or record failure. Include path, ordinal, mode,
   operation, method, label, safe route display and full substitutions (§3), request digest and state.
   Number actual attempts separately from zero in wire-attempt order, with immediate attempts first,
   then staged attempts in batch order. Show the staged approval in `results[].outbound.approval` and
   per-request authority on each item. Use `acknowledged` for a checked 2xx, `rejected` for a checked
   non-2xx, `unknown` if the request may have left without a trustworthy result and `not_sent` if it
   provably did not. Include the checked status for the first two and list all unsent items. Unvalidated
   calls have safe refusal diagnostics and no request digest. On failure label earlier immediate side
   effects “already sent” or “delivery uncertain” as appropriate. A `rejected` status confirms the
   HTTP reply and leaves the remote write outcome uncertain. For a write marked `rejected` or `unknown`,
   keep any checked status and tell the user “Check the service before running again.” For `unknown`,
   also say “Delivery to `alerts` is uncertain.” Preserve the primary failure code.
   Keep committed `Saved` lines and `results[].saved` on dispatch failure (R-CLI-27). Report
   `results[].local_publication` separately, with diagnostics for unfinished cleanup.
5. Attempt each ordinal at most once for every method and both modes. Never retry even after DNS, connect
   or TLS failure, timeout, reset, 429 or 503. Disable transparent resends. D-176's GET policy conveys
   no send opt-in. PUT or DELETE idempotency does not authorize retries. Equal requests at different
   ordinals are separate calls. There is no idempotency header, durable queue or resume state. A new
   run may send again. Seed-derived identifiers can suppress intended later runs and need server support.

### 6. Bounds (R-RUN-24/31, R-SEC-17)

| `[effects.limits]` | Default | Fixed ceiling | When charged |
|---|---:|---:|---|
| `send_max_ops` | 10 | 500 | each call admitted to preparation, both modes |
| `send_unattended_max_ops` | 10 | 500 | one per unattended immediate request before its attempt and the entire unattended staged batch before publication or dispatch |
| `send_max_bytes` | 16 KiB | 64 KiB | UTF-8 request body per call |
| `send_max_response_bytes` | 16 KiB | 64 KiB | immediate response body per call |
| `send_timeout` | 5 s | 30 s | each attempt, DNS through checked response |
| `send_max_wait` | 30 s | 120 s | cumulative serial attempt time, across both modes |

Use existing size and time units (bare times in seconds) and minima of one base unit. The effective
unattended cap is the smaller of both operation limits. Charge an unattended immediate request before
DNS, including failed attempts. Count those charges when admitting a headless staged batch. The batch
must fit as a whole, so none of it dispatches on cap refusal. Terminal-confirmed requests count only
against the general cap. Show both limits at approval. More than ten unattended requests requires raising
both limits and reapproving the grant. The time budgets still apply at 500.

After entry fuel and ABI checks, assign the ordinal (R-RUN-19), check stop state, reserve the call,
then check method, label and operand lengths. Charge `1 + ceil((path_args bytes + body bytes) / 64)`
fuel. Validate body and route arguments, check the grant and method, screen the arguments, then validate
wire URL and header sizes. Verification uses its stub or omission instead of any live grant or secret.
Both backends pass valid-slot over-cap operands as lengths only through this same ordinal, reservation
and validation sequence. Neither copies the text. If the same call crosses the run cap and has an
overlong operand, VL0611 takes precedence over VL0803 and uses the existing stop rules.
Keep at most 500 request bodies and 500 immediate response bodies at their ceilings, plus bounded
route and header data. Apply ordinary result charges before exposure. Live operand or scope failure
gives VL0803. A general whole-run cap gives VL0611 per R-RUN-31/D-187 with no staged publication or
dispatch. Preserve the deterministically ordered outbound report for requests already prepared and
the R-RUN-38 stop rules for records. This report is outside stopped or truncated trace events.

Use the earliest of attempt, cumulative wait and watchdog deadlines. Report VL0603, VL0609
(`send_max_wait`) or VL0608 respectively for watchdog, total wait or attempt timeout, in that order
on ties. The watchdog keeps running through all outbound attempts and prompts. Bound DNS to eight
queries including aliases and retries, cancel and join it on stop. The detached fetch resolver in T-20
is unsuitable. Use one socket and cancel all transport work at the deadline. Enforce 16 KiB and 64
raw header fields cumulatively over at most eight informational blocks and the final block before
parser allocation or use. Also cap total parser metadata at 32 KiB raw bytes per attempt, including headers,
status lines, chunk length lines and extensions, framing delimiters and trailers. Charge before buffering
or parsing further. Accepted trailers count toward both header limits and undergo the same screening as
headers (§7). Omit them from `HttpResponse`. Reject upgrades. Stream immediate bodies up to the limit plus
one byte to detect overflow. A limit breach is VL0608. It or a timeout after possible transmission leaves
delivery `unknown`.

### 7. Recording and redaction (R-RUN-37/38, R-CLI-17/32)

- An effect event identifies path, ordinal, mode, operation, method and destination label. Use R-RUN-37
  for safe argument digests, refusals and stops. For a prepared request, store the encounter index and
  BLAKE3 digest and byte count of a canonical tuple of operation, method, label, full typed substitutions
  by sorted name, original `path_args` Text and original body Text (null for DELETE), before attachment.
  Trace shows method, label and digest. Prepared staged events return `true`. A successful immediate
  effect keeps the full screened `HttpResponse` and its canonical result digest and length, even for
  non-2xx and under a digest-only GET policy. Otherwise record the safe effect failure when recordable.
  For immediate VL0805 use a `send_refused` failure variant with a validated reason for terminal or
  consent refusal, unavailable authority, unattended cap or `gate_closed`. The /3 decoder restores
  VL0805 and its safe reason at the recorded ordinal. Legacy failure decoding stays unchanged.
  A result budget failure after transport keeps the completed handler event per R-RUN-37. If the run
  stops during a prepared immediate call, retain preparation and attempt metadata with a stop marker
  for its incomplete effect result. Replay applies the R-RUN-38 stop rules at that call.
- `velme-run/3` stores the canonical grant including limits, public origins, templates, types, method
  sets, binding metadata and any `fetch_auth` map. Request bodies and substitutes are digest-only.
  Record `failure_phase` on failure (`evaluation`, `consent`, `immediate_dispatch`, `local_commit` or
  `dispatch`) in place of `outcome.commit`. Immediate refusals are evaluation failures. `consent`
  denotes the staged batch gate. Keep the staged consent state (`not_reached`, `not_needed`,
  `declined`, `unavailable`, `confirmed` or `unattended`), precommit result digest and byte count when
  evaluation succeeds, and local publication state (`not_started`, `committed`, `rolled_back` or
  `incomplete`). A headless batch refusal is `unavailable`.
- Keep `send_outcomes` in encounter order, one entry for each prepared event, with its identity, mode,
  label, method, request digest, approval at the call or batch gate, state, checked status when present
  and attempt index when attempted. It includes earlier immediate attempts even on evaluation or
  publication failure, and unattempted staged items even on consent failure. An attempt starts at
  DNS, so a pre-transmission failure can be `not_sent` with an index. Match entries one for one with
  events, including the completed preparation on a stopped immediate attempt. Validate unique
  identities, indices, grant membership, allowed phases and statuses, and response type, limits and digest.
  Record the first required failure that closes the gate, including its invocation and the next encounter
  index. A recorded immediate attempt under unattended authority must have one charge. A confirmed
  terminal attempt must have none. Validate the cumulative cap in admission order, including failed
  attempts, admitted charges before DNS and the later whole-batch reservation. Validate contiguous
  attempt indices, immediate attempts in encounter order, then a prefix of the staged dispatch order.
  Reject immediate attempts or charges at or beyond the gate closure index. A recorded closed-gate
  refusal must be unattempted and uncharged. Replay verifies the closure boundary against evaluation.
  No staged attempts precede successful evaluation, consent and publication. A failed staged attempt ends that prefix and the remainder is
  `not_sent`. Success requires every staged item acknowledged. An immediate checked non-2xx may coexist
  with success because its response was a goal value.
- Write /3 if the grant contains send destinations or the root has transitive `send`. Keep /1 and /2
  unchanged otherwise. Apply R-CLI-32 atomic publication, safe paths, permissions and failure precedence.
  Size the streaming record bound for full immediate responses plus per-request metadata and escape
  expansion under §6. Delivery reports live in memory during the run and a crash can lose the receipt.
- Build a bounded run-scoped matcher from all resolved bindings using RFC 0006 encodings plus every
  private URL, suffix and private segment. Match even short segments as literal byte substrings,
  including after one percent-decoding pass. Scan each bounded field in one streaming pass per view,
  preserving matches across its chunks. This can conservatively refuse unrelated content. Refuse
  matching caller labels, path arguments, public routes, or bodies (VL0803) before digest, preview,
  consent or dispatch. Check the public origin and path both separately and joined. In preflight errors
  mask metadata against values resolved before the diagnostic. For JSON bodies, also screen decoded
  object keys and string values (D-287). A body match includes help to remove the sensitive value.
  Accepted bodies retain their original bytes for display, digest and dispatch. Mask before rendering
  or truncation.
- In mixed runs screen each GET header block and decompressed body before a goal result, digest or
  record. Screen all outbound-response header blocks, accepted trailers and the immediate body before
  accepting a result.
  Resolve relative `Location` against the actual URL and screen both raw and resolved values before
  forwarding or stripping attachment bytes. Reflection gives sanitized VL0608 and, for either send
  mode, `unknown` delivery. Keep credential URLs, pins, raw buffers and raw transport errors on the host.
  Persist no attachment, credential or pin, including as a digest. Suppress record replacement atomically
  if preparation refused sensitive material or any clear field would persist it. A safe digest can still
  disclose a guessed input and a screened response can still hold private user data.

### 8. Replay and preview (R-CLI-33/34/37, R-RUN-38)

- Plain replay validates versions, execution identity and /3 shape before using records. Apply recorded
  limits and match effect identities and arguments. Answer staged operations with recorded preparation
  outcomes and immediate operations with the recorded response or safe failure. Replay immediate
  evaluation-time refusals at their recorded ordinals, including VL0805. Compare evaluation and
  the precommit result digest when present. Use R-RUN-38 divergence and stop rules and legacy /1 and /2
  comparisons. Render staged consent, publication and staged-dispatch failures or stops from history.
  Reconstruct safe route substitutions for matched requests. For an unmatched stopped-run item, report
  its label and digest and mark its substitutions unavailable. Replay needs no secrets, sockets or writes, including
  caches. GETs and reads with successful results in a mixed record need full payloads for offline
  replay. A mixed record with digest-only reads is audit-only (D-283).
- Refuse `--replay --live` with VL0904 for any transitive `send` root or record containing send events or
  outcomes, before approval, lookup or effect I/O. A /3 record with unused send grants remains eligible
  for live GET/read replay if the validated root has no send authority and the record has no send
  activity. Apply D-272 and resolve no send bindings for that replay.
- A regular live run under `--offline` refuses transitive `send` with VL0802 before goals or binding
  lookup. Plain replay is offline. `run --dry-run` rejects `--build`, `--record`, `--replay` and
  `--live` with VL0902. It can read granted files and perform ordinary live GETs under saved grant
  approval, with existing fetch policy and binding checks. `--allow-effects` cannot authorize preview
  GETs or sends. Under `--offline`, transitive fetch is refused before evaluation. Verify send approval
  and pins, resolve bindings for the declared capabilities and run ordinary checks. Preview performs
  no `send` dispatch or file publication and writes no record. Keep prospective write staging in memory.
- For an evaluated root with transitive send, show each safely prepared request with §3's full
  presentation marked “Preview” and no consent prompt. JSON uses `results[].outbound_preview` with
  the full body as a string or null. Include one logical access for each approved GET or read that
  reached I/O, even when its result was rejected. If execution
  reaches `request`, show it and any earlier prepared requests, then stop evaluation with VL0805
  (“Preview cannot perform this immediate request”) and mark the preview incomplete. Return no
  placeholder response. This avoids inventing downstream recipients or bodies when a real response
  determines them. Preview needs neither a terminal nor unattended opt-ins and gives no live consent.

### 9. Threats (new R-SEC-21)

Extend the R-SEC-08 runtime carve-out to staged and immediate dispatch admitted by §3. Keep the provider boundary.

| ID | Threat | Defence and residual |
|---|---|---|
| T-23 | A clone sends granted file or fetch data to an approved service. | Approval shows destinations and data-source grants. Terminal consent shows each computed body. Unattended approval permits computed bodies without review. Prior GET exfiltration retains its T-19 boundary. |
| T-24 | Fetched text steers the route, method or body. | Keep fetched values out of providers. Enforce route and method in the host. Show actual substitutions and content before terminal consent. A program can still choose among approved routes or change a body. |
| T-25 | A model-written body shares unexpected data. | Bound provider fixtures and retry feedback (§10), screen bodies including decoded JSON keys and strings (D-287), and show their full text for terminal consent. Screening covers the credential snapshot and specified views. |
| T-26 | DELETE removes data, or PUT or PATCH overwrites it. | Show each granted method at approval, consent and preview. Unattended authority is per destination and method. A remote service can act irreversibly. |
| T-27 | A scheduled job sends in bulk. | Show both caps at approval and gate the batch or each immediate attempt. Default to ten unattended requests, with a hard ceiling of 500 and every item in the report. Opt-ins can be revoked. Repeated runs have no cross-run rate limit. |
| T-28 | A computed substitution injects a path traversal, authority, query or fragment. | Validate typed whole segments before encoding. Refuse path separators, traversal values and escapes in caller input. Show full substitutions and pin the exact wire path. A service can still assign unexpected meaning to an otherwise valid ID. |
| T-29 | An immediate request acts before a later check fails. | Show the timing at approval and in the immediate prompt. Require per-destination and method unattended opt-in or fresh consent. Close the gate at the first required failure. Mark already-sent or uncertain requests in the failed run and receipt. Remote effects cannot be rolled back. |

### 10. Synthesis, IR, WASM and lock identity

- Show the six operation signatures and methods only for declared `send`. Explain typed path arguments,
  staged preparation and immediate `HttpResponse` values. Reuse `effect_operations` and external effects
  negotiation. Omit exact authored send stub operands and responses from every provider request.
  Use at most one short synthetic example per operation. For cases that use or omit a send fixture,
  make all provider-bound feedback structural, including caller checks derived from child responses,
  nested failures and omitted-example retries. Use case indices, diagnostic codes and fixed operation
  and refusal labels, with at most one 256-byte fixed note per operation. Omit evaluated values, rendered
  diagnostics and derived text from every provider request field. Keep exact diagnostics local. Ordinary
  authored prompt fields remain. Live inputs, config, bodies, credentials and results never reach providers,
  including with `--build`.
- Under R-SYNTH-38/40/68 and D-278/281, estimate 190–265 fixed input tokens across six signatures
  and two execution modes, including response types where newly needed. Six optional synthetic examples
  add roughly 120–210 tokens. Each call adds about 7–12 notation tokens or 17–25 IR JSON tokens before
  operands. The no-send target is zero.
- Reuse the existing IR `effect` node and argument array. Builtins 0.5 registers §1 under `send`. Keep
  `ir_version = "0.4"` and its schema byte-identical. Builtins 0.4 shipped in `v0.4.0-alpha.1` and D-232
  freezes it. Select 0.5 only for goals with transitive `send` under the language gate. Add prelude
  `HttpResponse` and `HttpHeader` to the HIR-derived reachable type table and prompt for `send`, as
  for `fetch` (R-IR-01/13, R-SYNTH-68), even when the response is consumed entirely inside a goal body.
- Amend D-85, R-BLT-09 and R-ART-23 to scope catalog and prompt-recipe identity by goal, including
  R-SYNTH-40's `input_version` and `prompt_version`. Carry those identities through keys, requests,
  validation, artifacts, locks and replay. Legacy children retain 0.4 under send roots. The /3 record
  stores the root version and pins children via execution identity. Require golden equality for unchanged
  no-send keys and prompts and an existing-lock hit and re-verification. Explicit header migration to
  `velme/0.5` changes `language_version` in the contract key.
- Add staged imports `velme.effect_{post_json,notify,put_json,patch_json,delete}`, one i32 slot per Text
  argument, returning Boolean `1` on preparation. Add `velme.effect_request` with four i32 slots,
  returning the staged `HttpResponse` ABI size. Require `send` at scan and permit `effect_take` when a
  validated `effect_request` import is present. Keep the existing take ABI. Refuse another operation or
  a normal return while a result is staged, and any slot outside the top scratch frame's marshalling
  area. Check slot structure and byte ranges before the ordinal. A malformed ABI slot, including an
  in-cap operand with invalid UTF-8, gives VL0607 outside the event sequence. For a valid over-cap
  range pass the length only into §6's shared handler without reading the text. Both backends share
  scheduling and metering. No credentials or network imports enter WASM.

## Effect on invariants

- **INV-1, INV-4:** the model emits validated IR. Only the host resolves secrets and authorizes dispatch.
- **INV-2, INV-7:** checks use deterministic values. Verification has stubs and requires no grant,
  credentials or effect network access.
- **INV-3:** identical effect results reproduce the same evaluation across backends and worker counts.
  Orders are fixed within each dispatch mode. Remote outcomes can vary and are recorded as effect results.
- **INV-5:** per-call and cumulative limits bound counts, payloads, parsing, prompts and transport wait.
- **INV-8, INV-9, P-2:** unchanged identities for unaffected goals, with host effects outside WASM.

## 11. Owner decisions

D-274–D-285 were decided on 2026-12-12. Options are ranked by the workflows they enable within the security constraints.

| Proposed id | Decision |
|---|---|
| D-274 | **1 → C.** Separate `send` for POST, PUT, PATCH and DELETE. Contextual under explicit `velme/0.5`. `fetch` stays GET-only. |
| D-275 | Grant HTTPS origin, typed path template and method set. Computed IDs support API sync across items. Private routes remain pinned and rotation requires reapproval. |
| D-276 | **5 → C.** Save approval with explicit unattended opt-ins per destination and method. Use fresh terminal consent for staged batches by default. |
| D-277 | Default to staged dispatch. Add immediate `request` with a response for create-then-use-ID, POST search and GraphQL. Require per-call consent or a saved unattended pair. Both modes attempt once. |
| D-278 | Require exercised author stubs. Report generated omissions with deterministic failure precedence. Keep exact matches local and send bounded synthetic examples and feedback to providers. |
| D-279 | Record request digests, full screened immediate responses and historical delivery separately from publication. Replay never sends. Live replay allows unused send grants only without send activity or authority. Durable recovery remains Q-40. |
| D-280 | Preview may run approved GETs and reads, sends nothing and publishes nothing. Display and refuse the first immediate request because a fabricated result could yield a misleading preview. |
| D-281 | Select builtins 0.5 per goal with transitive `send` and retain 0.4 for unaffected goals. Keep the IR schema byte-identical. |
| D-282 | Default to ten unattended requests per run and allow configuration up to 500. Count immediate requests individually and admit each staged batch as a whole. Report every request in human and JSON output. |

### D-283

**Option 1.** Default digest-only GET or read results leave a mixed send record without offline replay payloads, and
D-279 forbids its live replay. Velme labels such a record audit-only and offers offline replay when the relevant
recording policies are explicitly `full`. Scheduled jobs keep lightweight receipts; users opt into reproduction.
The alternative, requiring `full` before a mixed `--record` run, would give up digest-only receipts.

### D-284 and D-285

The user can set `[send] allowed_origins` in the user-level `config.toml` to cap which origins can be
approved. Each project still requires approval (D-284). A saved unattended pair also skips staged
terminal consent when every pair in the batch is opted in, and the terminal still shows the full
batch before dispatch (D-285, amending D-276).

## Alternatives and drawbacks

- Hybrid dispatch supports scheduled alerts and sync as well as response-dependent APIs. Staged-only
  cannot use the returned ID or search result. Immediate-only would give up after-check dispatch for
  notifications and fire-and-forget writes.
- Typed paths allow reusable item routes where exact URLs require a grant per ID. Origin-only grants
  would allow unrelated paths, and arbitrary goal URLs could expose webhook secrets in source.
- Approved live GETs let preview compute a current price alert. Offline-only preview works for local
  data. Fabricated immediate responses can create misleading downstream requests.
- A terminal-only grant blocks scheduled alerts and sync. A small default with a configurable ceiling
  can also serve bulk sync jobs within the same time bounds. A fixed ten-request cap would force those
  jobs to split runs even when the owner accepts a larger batch.
- A durable journal could preserve receipts across crashes. It requires a separate privacy and recovery
  design (Q-40).

## Slices

Keep live dispatch disabled until S4. Use synthetic fixtures and injected transport.

| Slice | Content and proposed acceptance criteria | Model |
|---|---|---|
| S1 | Gate six operations and bodyless DELETE. Check HIR/prompt response types and scoped catalog and recipe, legacy lock hits and byte-identical no-send keys and prompts. Exercise both stub modes and omission precedence. Put a sentinel only in a child stub, verify its exact local failed check, and assert no sentinel in any provider request, including caller, nested-failure and omission retries (AC-ART-01/19, AC-IR-43, AC-SYNTH-82/83/123). | Sonnet · medium |
| S2 | Check legacy approval bytes and hash with absent and empty `send`, with and without `fetch_auth`. Validate and hash templates, methods, limits and opt-ins. Cover injection, private-network refusal, forged approval, URL rotation, revocation and mixed GET reflection (AC-SEC-19/20, AC-CLI-50, AC-RUN-65). | Opus · high, Opus review |
| S3 | Check internal-only response use, malformed slots, result staging and a simultaneous cap crossing and overlong operand for interpreter/WASM ordinal and verdict parity. Preview approved GETs/reads, expansions and DELETE. Check offline GET refusal, immediate preview refusal and zero dispatch/publication (AC-IR-43, AC-CLI-51, AC-RUN-62, AC-SBX-18/19/39). | Opus · high, Opus review |
| S4 | Cover consent, ordering, caps, reports and an unattended DELETE blocked after a required sibling's check or result budget fails. Inject publication stops, DNS cancellation, metadata/body floods, trailer reflection, resets and upgrades. Check uncertain-write guidance, one attempt, ordinal replay of VL0805, historical staged failures/stops, gate and charge validation, offline response replay and unused-grant live replay (AC-RUN-03/42/61/63/64, AC-CLI-39/40/50/51/52, AC-SEC-16/19). | Opus · high, Opus review |

## Spec gaps

- D-178 defines generated results without authored fixtures for arbitrary generated payloads. §4 uses
  exact stubs for both modes, with omissions reported for generated work and no live verification.
- R-SEC-08's runtime carve-out is fetch-only. §§3 and 9 add both send modes with the provider boundary
  preserved. R-CLI-30/31 gain typed grants, pinned private routes and hash-covered per-pair unattended
  approval. §§2 and 6 use a small fixed type set and shared limits, including a configurable unattended
  cap. Cross-run rate limiting is deferred.
- R-RUN-09 orders failure reporting. §5 serializes send-root evaluation and closes dispatch at the
  first required failure while keeping sibling evaluation and diagnostic precedence. D-273 covers
  local recovery. Record immediate effects that precede failed checks or publication.
- R-CLI-34 repeats successful digest-only GETs and reads. §§7–8 store immediate results in full for
  offline replay and forbid live replay of executions with send activity or authority. There is no
  crash-surviving receipt. Arbitrary headers, query parameters, proxies and durable recovery stay open.
- R-RUN-41 covers live fetch bindings. §§2–3 and 8 add send preflight and allow approved live GETs in
  preview. Preview refuses the first immediate request after showing it, with downstream preview
  unavailable. An offline preview retains the normal fetch refusal.
- R-ART-23 and R-BLT-09 assume one active catalog version. §10 scopes catalog and prompt-recipe
  compatibility by goal and preserves unchanged no-send keys. R-CLI-31 retains the pre-RFC approval
  document and context where there are no send grants.
