# 41 — Security & Learner Privacy

**Status:** v0.3 · **Area:** SEC
**Read when:** touching a trust boundary (IR validation, host functions, sandbox limits, artifact loading, provider
calls), handling secrets, adding telemetry, or preparing a release.
**Depends on:** [SPEC](../SPEC.md), [21-ir](../compiler/21-ir.md), [22-spellbook-synthesis](../compiler/22-spellbook-synthesis.md), [31-wasm-sandbox](../runtime/31-wasm-sandbox.md), [32-artifacts-cache](../runtime/32-artifacts-cache.md)

## 1. Purpose & boundaries

Velme asks an AI system to write the logic that runs on a learner's machine. Security therefore rests on what the host
**grants**, not on what the model is told. This file owns the capability model, the threat model, secret handling and
privacy defaults. Mechanisms live in the files cited per row.

**R-SEC-01** Compiler/runtime security defects are release-blocking: no release ships with a known open
sandbox escape, validator bypass or secret leak.

## 2. Capability model (INV-4)

| A goal can | A goal cannot (v0.3) |
|---|---|
| read its inputs | use an effect its signature doesn't declare (`effects`), or one the project doesn't grant or the user hasn't approved |
| bind local values | read files outside a `read` grant, or write files except by returning `OutputFile` values under a `write` grant |
| use call bindings of goals in its own `call` block (INV-6) | make any request but an HTTPS GET to a granted host (plain `http` only to a granted loopback port) |
| use whitelisted built-ins (`language/14`) | read environment variables or secret values (Q-36) |
| use whitelisted host functions (`runtime/31`) | spawn processes, write to stdout, use other HTTP methods, or read a live clock (Q-37) |
| from 0.3, use the effects its signature declares and the project grants in `velme.toml`, within the user's approval (INV-4, D-173) | call any other host API or WASI |

**R-SEC-02** The host exposes an explicit allowlist of host functions to a WASM module (`runtime/31` §5), the seven
effect imports of 0.3 included; a module that imports anything else, or an effect import whose capability isn't in its
goal's IR `effects`, is refused with `VL0801 CapabilityDenied` before it is compiled (D-116, D-184). No WASI context is
linked.
**R-SEC-03** The IR validator (`compiler/21`) rejects any node, builtin or name outside the goal's allowed set before
execution; `Call` nodes are rejected in synthesized IR (D-5), and an `effect` node whose capability isn't in the goal's
`effects` is `VL0801` (stage 5, D-173).
**R-SEC-04** The capabilities are `clock`, `random`, `read`, `fetch`, `write` and, under `velme/0.5` or `velme/0.6`, `send`, each with a closed set of operations
that is part of `builtins_version` (`language/14`, D-173). A goal uses one only by declaring it in source (`effects`),
it appears in the artifact manifest (`runtime/32` R-ART-29), and a new capability or operation needs an RFC. The
host can attach credentials to approved fetch requests (Q-36, R-SEC-19). Goals have no access to secret values or
environment variables. Other HTTP methods, stdout, processes and a live clock (Q-37) are Future.

### 2.1 Effects (0.3)

**R-SEC-14** Grants, scope and the fixed floor (D-173, D-175). Effect config may widen reach, never change meaning
(`tooling/40` R-CLI-30).
- **Granted paths** (`read`, `write`) use `/`, are non-empty and have no `.` or `..` component. A relative entry is
  under the project root and is not `.velme` or anything inside it. An absolute entry, outside the project, is allowed,
  but it makes that capability need the user's approval, `read` included (R-SEC-15). A grant is project-relative only if it has no leading `/` or `\`, drive-letter or UNC prefix, or `..` component; all other entries are absolute for approval. Every grant rejects control and Unicode format characters (`VL0902`, D-200). Protected names are compared case-insensitively on every platform.
- **Operation paths** are project-relative, or absolute inside an absolute grant, at most 1 024 bytes, and inside a
  granted directory of the operation's capability. A `..` component is always refused. Symbolic links are not followed
  unless `read_follow_symlinks` or `write_follow_symlinks` is `true`; then the link's target must resolve inside a grant
  of the same capability. A relative grant's own components are walked from the project root by handle without following links unless the corresponding option allows a target inside a grant of the same capability (D-200). A write never names `velme.toml`, `velme.lock`, anything under `.velme/` or a `*.velme`
  file. Reads open regular files only; a FIFO, device or socket is `VL0608`. On every platform (D-201): `.` and empty
  components are dropped and the path is shown in that form; a write names a file strictly below its grant, while a
  read may name the grant directory; no component holds `\`, `:` (but a drive letter beginning an absolute path), `<`,
  `>`, `"`, `|`, `?`, `*`, or a control or Unicode format character, ends in `.` or a space, or is a Windows device name (`CON`, `PRN`, `AUX`, `NUL`,
  `COM0`–`COM9`, `LPT0`–`LPT9`, superscript digits included, `CONIN$`, `CONOUT$`, in any case, with any extension), so a
  path names one file everywhere. Protected names are compared under NFKC, then Unicode default case folding, then
  NFKC. A followed link's target is resolved, must lie inside a grant of the same capability and, for a write, not be
  protected; it is then walked by handle from that grant's directory, and a link met on that walk (one that changed
  meanwhile) is refused. A write is also refused when the file it would replace is the project's own `velme.toml` or
  `velme.lock`, or a directory it walks is the project's `.velme/`, compared by file identity (device and inode, or
  volume and file index), which catches a hard link and a Windows 8.3 short name; and when a directory it walks,
  an absolute grant's own directory included, resolves to a path with a `.velme` component, which is how any
  project's `.velme/` is recognised under a short name such as `VELME~1` (Windows resolves to long names). A link or
  short name met while a component is opened is refused (`VL0803`), not an effect failure.
- **Writes** are checked at staging (`VL0803` fails the staging invocation) and again at commit, with no link followed
  unless `write_follow_symlinks` is `true`, since a link can appear between the two (T-17). Commit walks each path
  from the grant root by directory handle, never following a link unless `write_follow_symlinks` allows it (`cap-std`
  handles with no-follow opens on every platform, directories it creates included, D-201), and writes and renames
  within that handle, so the path checked is the path written. Commit creates missing
  directories inside the grant and replaces existing files; a refused path or a failed temporary write leaves nothing
  written (`runtime/30` R-RUN-34).
- **Hosts** (`fetch`): entries use lowercase ASCII LDH labels; a wildcard has at least two labels after `*.`, and a `:port` of digits is permitted only on a loopback name (D-200). An entry is an exact host name, compared as text, or a wildcard `*.example.com`, which matches any
  host ending in `.example.com` with at least one more label, and not `example.com` itself. Plain `http` is allowed
  only to a loopback host whose port is granted (`"localhost:8080"`). An address that resolves to a link-local range or
  a cloud metadata address (for example 169.254.169.254) is always refused, on every redirect hop; a literal address in
  those ranges and a known metadata host name (such as `metadata.google.internal`) are refused before any lookup. With
  `fetch_proxy = "env"`, Velme still resolves each host, every redirect hop included, itself, and refuses link-local or
  metadata answers before sending the request through the proxy. The refused addresses are `169.254.0.0/16`,
  `fe80::/10`, their IPv4-mapped, IPv4-compatible and NAT64 (`64:ff9b::/96`) forms, `fd00:ec2::254` and
  `100.100.100.200`. The refused names are `metadata.google.internal`, `metadata.goog` and `metadata`, compared
  case-insensitively with a trailing dot ignored. Private ranges remain allowed when granted (D-202). The complete
  origin request header set is `Host`, the fixed `User-Agent` (`velme/<version>` with the Velme release version),
  and at most one bound credential header under R-SEC-19. Requests send no `Referer`, `Cookie`, or
  `Accept-Encoding`. Redirects and proxies follow `[effects.options]`. A redirect hop the options won't follow
  (another host under `same-host`, a host the grant doesn't admit under `granted-hosts`, any hop under `none`) is
  returned as the 3xx response itself, with no request to it; a hop they would follow is checked against the floor,
  re-resolved, and refused with `VL0803` when the floor refuses it (D-202).
- **The fixed floor**, which no config changes: protected files are never writable; link-local and metadata addresses
  are always refused; `..` in an operation's argument is always refused; plain `http` goes only to a granted loopback
  port; paths are at most 1 024 bytes and URLs at most 2 048 bytes; the semantics are fixed (a missing file is
  `nothing`, text is UTF-8, `list_files` is sorted and non-recursive).
- A path or host outside the grant, or refused by the floor, is `VL0803` at the operation, its message naming the
  reason (`reference/90`). A refusal from the path's text alone depends only on the arguments, so it is deterministic;
  one found while walking (a link, a file identity) depends on the file system and is recorded as the operation's
  failure (`runtime/30` R-RUN-37, D-201). Likewise a fetch refusal found after the DNS lookup or on a redirect hop
  depends on the network and is recorded as the operation's failure (D-202).

A `velme-run/1` record is created with mode `0600` on Unix; effect events never include a proxy URL, which may contain credentials, and a failure's URL is recorded without userinfo, query and fragment (D-205). The record policy governs only effect payloads: inputs, failure messages and failure targets are kept in clear, and a digest of low-entropy content is no privacy guarantee.

The fixed floor also refuses goal reads and writes to the user secret store, the approval store and its lock and
temporary update files (D-263, D-271). This applies with or without bindings. Check the resolved
path and the opened file identity, including followed links and hard links. Check again at write commit through
the opened parent directory. A floor refusal is `VL0803`.

For `send`, validate the destination, whole-segment substitutions and private URL against
[RFC 0007](../../../rfc/0007-outbound-action.md) §2. Refuse the fixed metadata names at preparation.
At dispatch, resolve the approved name as absolute and refuse empty answers, more than 32 addresses
or any answer outside public unicast, including mapped or embedded IPv4. Dial one vetted address and
verify TLS against the approved name. Project grants cannot make exceptions to this floor.

**R-SEC-15** Approval (D-173, D-175). Before the entry goal runs, the runtime compares its transitive effect set with the
effective grant: the project grant, narrowed by the user's approval. A missing capability is `VL0802`, and no goal runs.
`fetch`, `send` and `write` always need the user's approval, and `read` does when its grant has an absolute entry, for D-50's
reason: a cloned project must not grant itself network or write access. `clock`, `random` and project-only `read` need
none. Approval is given by `velme allow`, which records the project root and a BLAKE3 derive-key hash in the
user-level `approvals.toml`. With absent or empty `send`, the context is `"velme 2026 effect approval v1"` and
the input is the canonical JSON (D-21, D-200) of the *resolved* effect config (every capability, every limit and
option with its default filled in, sizes in bytes and times in milliseconds, grant lists in written order, and
non-empty `fetch_auth` metadata). With nonempty `send`, R-CLI-31 specifies the canonical input and send hash
context. The hash excludes secret values and `[effects.record]`. A run that may send a credential needs saved
approval of that exact resolved config. With a fetch binding or transitive `send`, `--allow-effects` fails with
`VL0802` and help to run `velme allow` (D-266, R-CLI-37). A changed grant, limit or option or an added or
changed binding needs approving again.
Rotating a bearer, header or fetch query secret leaves approval valid. `velme allow` lists hosts, directories, wildcards (spelled out) and outside entries prominently, and
every limit or option that differs from its default. It also shows the secret name, effective scheme, host and
port, attachment field and any cleartext fixture permission for each binding. It records nothing until the user confirms: "y" at its prompt
on a terminal, or `--yes` (required off a terminal). `approvals.toml` lives in the user-level config directory, keyed
by the canonical absolute project root (R-CLI-31). The store must resolve outside the project. On Unix Velme reads
and updates it through checked directory and file handles and refuses group or other read or write access to the
store. On macOS it also checks extended ACLs using the opened file and directory handles and refuses entries
granting access or an ACL it cannot verify. On platforms that cannot verify ownership, write access
and reparse points, projects with fetch bindings cannot use saved approval and get `VL0901` naming that store
(D-271). Prompt text and root are escaped (R-CLI-17). A release widening an unchanged value's reach bumps the hash context (D-200).
Transitive `send` requires saved approval of the exact resolved grant, opt-ins and URL pins as
specified by R-CLI-31 and R-CLI-37. A changed or missing pin is `VL0802`. `--allow-effects` cannot
grant send authority. A store whose integrity cannot be verified is `VL0901` (D-271).

**R-SEC-16** Effect imports on WASM (T-15, D-184). An effect import's argument slot and byte range are bounds- and UTF-8-checked
by the host. The whole Text reaches the handler, which checks the 1 024-byte path / 2 048-byte URL floor before
any I/O (`VL0803` on both backends, `VL0505` under verification, D-204); its result is written only by `effect_take`, directly after its allocation
by emitted code, with fuel and memory already charged; the host never re-enters the module; and the effect handler checks the grant again at each call
(`runtime/31` §5.1, R-SBX-09).
**R-SEC-17** Resource bounds on effects (T-20, D-175, D-181). Every effect limit has a default and a fixed ceiling, and a
value above its ceiling or below its floor is `VL0902` (`fetch_retries` takes 0..5; every other limit is at least 1
byte or 1 ms after conversion; `runtime/30` R-RUN-31). The run counters (`read_max_ops`,
`fetch_max_ops`, `write_max_files`, `write_max_bytes`) give monotone verdicts, reported as `VL0611` like every whole-run cap (D-187); each fetch attempt is bounded
by `fetch_timeout`, and the wall time with at least one fetch in flight by `fetch_max_wait`; every effect result is charged fuel and memory.
**R-SEC-18** Hostile responses (T-21, D-177). A response body is capped at `fetch_max_bytes` after decompression;
no `Accept-Encoding` is sent. `gzip`, `x-gzip` and `deflate` content encodings are decoded as a stream; `identity` or
an absent encoding is raw. Any other or stacked encoding is `VL0608`, naming the encoding (D-202).
Headers are capped at 64 and at 16 KiB in total (name and value bytes as received, with surrounding whitespace
trimmed and without delimiters). Both caps apply to every response before it is used for a redirect, a retry or the
result, whether the fetch uses credentials or not. A response past either cap is nonretryable `VL0608`.
The body cap applies to every body returned to the goal. Header values that are not UTF-8 are decoded byte-for-byte
as Latin-1, and controls are escaped in human output (D-202); `set-cookie` headers are
dropped; a body that isn't UTF-8 is `VL0608`; and effect values shown in human output are escaped like any string Velme
did not produce (`tooling/40` R-CLI-17, T-13).

**R-SEC-19** Sending fetch credentials (D-264, D-265, RFC 0006 §§4–5). The host attaches approved credentials and uses HTTP/1.1. Goals have no access to the attached values.

- Match the origin by scheme, case-folded ASCII host and effective numeric port. A bare key grants HTTPS on port
  443. An explicit-port key matches only that port, and the URL must spell out the port even for HTTPS port 443.
  Unicode, escaped and trailing-dot authorities never receive credentials. Plain HTTP can receive credentials only
  for an explicitly granted `localhost` or `127.0.0.1` port with exclusively loopback DNS answers.
  `dev.localhost:443` grants HTTPS only.
- The 2,048-byte input URL floor is checked before attachment. The final wire URL is capped at 16 KiB and the
  request header block at 8 KiB. Overflow is nonretryable `VL0803` before I/O. The request adds at most one
  credential header, sends neither cookies nor `Accept-Encoding`, and omits the URL fragment.
- For query placement, split the original query at `&` and each field at its first `=`. Percent-decode each name
  once and compare case-sensitively. Any occurrence of the bound name (including empty or duplicate fields), any
  malformed escape in a name, or a raw `;` gives nonretryable `VL0803` with reason "`{param}` is set by Velme for
  this host". Preserve the original query bytes and append exactly one field, encoding each byte outside the
  RFC 3986 unreserved set with uppercase `%HH`.
- Resolve each `Location` against the URL before attachment, keeping explicit ports for the grant check. Respect
  the configured redirect mode and hop cap. Recheck the URL floor and DNS on each followed hop. Send the
  credential only on the initial exact origin until the first scheme, host or port change. Every later hop in that
  fetch is anonymous, including returns to the initial origin or visits to another bound destination. A separate
  fetch uses its own binding. A followed same-origin redirect naming the bound query parameter yields `VL0803`
  before DNS.
- Refuse a reflected active credential with nonretryable `VL0608`: "The server sent this request's credential back.
  Velme stopped the fetch." Scan exposed headers in every response header block, including informational responses.
  Check raw and resolved `Location` values even if the redirect is unfollowed or its destination would be anonymous.
  Scan decompressed bodies. Match the raw value, the sent query encoding, or an equivalent percent spelling in
  bounded work over bounded data, before exposing anything to the goal or record. This applies to both fetch
  operations and both backends. Short or public keys can cause false refusals. The check cannot prevent T-22.
- For proxied HTTPS, send CONNECT to the checked, pinned address and numeric port with tunnel metadata and any
  separately configured proxy authentication. Send the origin credential only on the origin-form GET inside TLS
  verified for the original host. Tunnel or TLS failure never falls back to cleartext or a forward-proxy GET.
  `NO_PROXY` matching is unchanged and a loopback HTTP fixture always bypasses the proxy.
- Apply R-SEC-18's response caps before redirects and retries, and R-RUN-32's retry and accounting rules.

**R-SEC-20** Secret values (D-263, D-264). For each name, a present `VELME_SECRET_<NAME>` (uppercase name) takes
precedence even when empty, non-Unicode or invalid. It is then unusable (`VL0804`) and the store is not consulted
for that name. Otherwise use the `[secrets]` table in the user-level `secrets.toml` beside `config.toml` (R-CLI-25).
The table maps valid secret names to strings. The file is optional and Velme never writes it. On Unix, open it
and its ancestors through checked no-follow handles. It must be a regular file outside the project, owned by the
effective user, with one link and without group or other read or write access. Its parent directory must pass
R-CLI-31's checks. On macOS the store and the directories in its path are also checked for extended ACL grants
through the opened handles. An unsafe, unreadable or oversized store (over 512 KiB or 256 entries) is `VL0901`. Bad TOML or a
wrong table shape is `VL0902`. Neither diagnostic quotes contents. On Windows Velme never reads the file and
`VL0804` help names the environment as the only source. A usable value is 1–4096 bytes of visible ASCII
(`0x21`–`0x7e`); a bearer token must also satisfy RFC 6750's `b64token`. The `VELME_SECRET_*` namespace must not
pass to child processes or into provider requests.

Send bindings use the same lookup and value rules. URL placement also requires the canonical route check in RFC 0007 §2.

For a symbolic link in an open directory, the protected-file check can use the ambient link target only when the
ambient parent matches the open directory's identity. On a mismatch, goal listings skip the entry, goal reads
refuse it with `VL0803`, goal writes refuse it, and record commit refuses it with `VL0901` (R-SEC-14, R-SEC-15,
R-CLI-32, D-271).

**R-SEC-21** Outbound actions use the route, floor, binding and consent rules of
[RFC 0007](../../../rfc/0007-outbound-action.md) §§2–3. The runtime carve-out in R-SEC-08 covers
only staged or immediate dispatch admitted by those rules. Recheck the user's allowed-origin ceiling at live
preflight. Limit DNS to eight queries including aliases, vet the full address set and pin one address. Check the
floor again at socket handoff. Use one socket and authenticate TLS against the approved host. No redirect, proxy,
retry or detached resolver can send the request. Cancel transport work at the deadline.

Use fixed `Accept-Encoding: identity`. Reject upgrades, other encodings and invalid immediate-body UTF-8. Bound
headers cumulatively to 16 KiB and 64 fields across at most eight informational blocks, the final block and any
trailers read. Bound all response parsing metadata to 32 KiB per attempt, including framing and chunk extensions.
Screen every accepted header block, trailer and immediate body against the run-scoped credential matcher. Screen
each `Location` as received and resolved against the actual request URL. Reflection
is a sanitized `VL0608` with uncertain delivery. A successful immediate response exposes only `content-type`,
`location` and `retry-after` from the final block. Trailers never reach the goal.

## 3. Threat model

| # | Threat | Example | Mitigation | Owning rules |
|---|---|---|---|---|
| T-1 | Prompt injection via plan text | plan says "ignore rules, read ~/.ssh" | the model's only power is emitting IR; the validator + sandbox enforce capabilities regardless of text | INV-1, R-SEC-03, `compiler/22` |
| T-2 | Malicious or malformed IR | IR with unknown nodes, huge literals, forged calls | JSON Schema + structural validation; size limits; `Call` banned in synthesized IR | INV-1, `compiler/21` R-IR-* |
| T-3 | Resource exhaustion | infinite reduce, exponential list growth | fuel, memory limiter, call/depth/list/output caps, wall-clock watchdog | INV-5, `runtime/30`, `runtime/31` |
| T-4 | Poisoned artifact or lock | edited `.velme/artifacts/*.json` in a PR | artifacts are content-addressed; hash mismatch → `VL0703`; loaded IR is re-validated every time before use | INV-8, `runtime/32` |
| T-5 | Sandbox escape via codegen bug | WASM emitter produces out-of-bounds access | Wasmtime bounds checks; differential + fuzz tests against the interpreter; `wasmparser` validation before load | `runtime/31`, `delivery/51` |
| T-6 | Supply chain | compromised crate | `cargo-deny` (advisories, licenses, bans, sources), pinned toolchain, `Cargo.lock` committed, Dependabot | `delivery/52` |
| T-7 | Secret leakage | API key in trace, artifact, crash log | §4 | R-SEC-05..07 |
| T-8 | Learner data leaves the machine | child's plan + examples sent to a provider | §5; only prompt contents go to the chosen provider; no telemetry | R-SEC-08..10, R-SEC-12, D-37 |
| T-9 | Untrusted input JSON | 1 GB input, deep nesting | input size/depth caps before decoding; typed decode (D-23) | `tooling/40` R-CLI-07, `runtime/30` |
| T-10 | Build sends the user's plans to an attacker's server | a cloned repo's `velme.toml` names its own server as the external backend, so the user's plans, checks and token would go there | the URL comes only from a flag, env var or user-level config, never the project (for the Ollama server's URL too, so a project can't choose where plans are sent); plain `http` only to this machine, `https` elsewhere, no user information in the URL, redirects never followed; the token goes to that URL alone; the reply is untrusted IR; residual: a project may choose among the providers the user has configured (the URL, TLS and token are never project-controlled and the R-SEC-12 notice fires first), Q-28 | D-42, D-101, D-105, D-111, `compiler/22` R-SYNTH-27..29, `tooling/40` R-CLI-13 |
| T-11 | Native code loaded from project files | a cloned repo ships a crafted `.cwasm` under `.velme/` hoping it gets deserialized instead of compiled from validated IR | the compiled-module cache lives in a user-level directory, never the project; `Module::deserialize` only reads from there, the directory and the file owner-checked on an open handle, never through a symbolic link; the directory must be absolute, with no `.` or `..` component, and outside the project, compared resolved when given and again before and after it is made, or the disk cache is off; no disk cache off Unix in v0.1. Out of scope: macOS extended ACLs on the `0700` directory, which only its owner or root can set | D-48, D-120, `runtime/31` R-SBX-13/14/20 |
| T-12 | Tampered but structurally valid artifact/lock pair | an edited `.velme/artifacts/*.json` committed in a PR with a lock entry recomputed to match, so the hash check alone would pass | every load cross-checks the manifest against the lock entry and current source, and `build`/`velme test --locked` re-run the goal's examples and generated inputs before trusting a stored artifact. Residual: neither happens to an opened playground link or import, so the page calls its goals "locked", never "verified", until a build in the page (R-WEB-14) | D-46, D-380, `runtime/32` R-ART-10/14 |
| T-13 | Terminal escape injection | external backend reply body or a synthesized value contains `\x1b]52;c;…\x07` (clipboard write) or a Unicode bidi override | every string Velme didn't produce is escaped (control/ANSI/OSC/bidi) before human-mode display | D-47, `tooling/40` §3.5 |
| T-14 | Cloned project runs up the user's API bill | a project's `velme.toml` requests an expensive model with a high `max_calls_per_build`, and a learner builds it without reading it | user-level config sets ceilings (`allowed_models`, `max_calls_per_build`, `max_retries`, `max_output_tokens`) that a project's settings can only tighten, never loosen; the build notice names what the project requested; residual: a project may choose among the providers the user has configured, Q-28 | D-50, D-111, `compiler/22` R-SYNTH-27..29, `tooling/40` R-CLI-11 |
| T-15 | A module reaches the host through its imports (amended 0.3) | a module imports `wasi_snapshot_preview1.fd_write`, a host function beyond the whitelist, or an effect import its IR doesn't declare; or a whitelisted import is handed a non-canonical `Number`, a pointer outside scratch, a text past its bytes or an over-cap effect argument, to make the host do unbounded work or write where it shouldn't | imports scanned against the 22-entry whitelist on every load before the linked-cache lookup, with validation on a miss before compilation (`VL0801`, never compiled), effect imports also against the IR's `effects`; the linker defines those 22 and no WASI; each scalar import does constant work with the `velme-builtins` code, except `pow`, bounded (D-168); effect imports' argument slots and byte ranges are bounds- and UTF-8-checked by the host, whose copying is bounded by the in-bounds length and remains outside the watchdog pause; the handler applies the path/URL floor before I/O (`VL0803` on both backends, D-204), each result written only by `effect_take` directly after its allocation by emitted code, with fuel and memory already charged, with no re-entry into the module (R-SEC-16); every `Number` goes through the canonical check, `to_text` checks its pointer and length, and a failing import traps with its own error (`VL0602`/`VL0606`/`VL0607`); a whitelisted import with another signature fails at link (`VL0607`, never run); the result read back is bounds- and size-checked against the bytes and the items a run could have made; Wasmtime fuel counts every byte bulk memory moves, bounded by `M ×` the memory limit | INV-4, R-SEC-02, R-SEC-16, D-112, D-116, D-120, D-184, `runtime/31` R-SBX-06/09/11, §5.1, §6 |
| T-16 | A cloned project grants itself network or write access | a cloned repo's `velme.toml` grants `fetch` to its own host and `write` to a directory, and a learner runs it without reading it | `fetch`, `write` and `read` with an outside entry need the user's approval of the grant's hash (D-50 precedent); a changed grant, limit or option needs approving again; outside entries and wildcards shown prominently; nothing recorded without an explicit "y" or `--yes`, in an owner-only `approvals.toml` outside the project. Residual: any source under an approved root inherits its grant | INV-4, R-SEC-15, D-173, D-175, `tooling/40` R-CLI-31 |
| T-17 | Path escape | `read_text("data/../../.ssh/id_rsa")`, a link under `data/` pointing at `~/.ssh`, or an `OutputFile` saved to `velme.lock` | no `..`; links not followed unless an option says so, and then only into a grant of the same capability; absolute paths only through an approved grant; protected files never writable, by name under Unicode folding, through a followed link, or by file identity (D-201). Residuals: a hard link inside a `read` grant to a secret elsewhere can't be told from a file by its path (git can't carry one, an archive can); a directory moved outside the grant between commit's two phases still receives the rename through its handle; a crash between the phases leaves `.velme-*.tmp` files; there is no directory `fsync` after the renames, so a power loss may lose them | R-SEC-14, D-173, D-175, D-201 |
| T-18 | Server-side request forgery | a fetch of `http://169.254.169.254/`, or of a granted host that redirects or resolves to a metadata address | link-local and metadata refused after DNS and on every redirect hop; literal addresses and known metadata names refused before lookup; with the `env` proxy, Velme resolves each host itself and refuses those answers before sending; plain `http` only to a granted loopback port; wildcards spelled out at approval. Residual with a proxy: the proxy may resolve a name differently from Velme (DNS rebinding between the two lookups, or split-horizon DNS on the proxy's side). Residual: the 6to4 (`2002::/16`) and Teredo (`2001::/32`) forms of `169.254.0.0/16` aren't on the floor. Residual: a grant entry without a port admits HTTPS on any port of that host, so `localhost` admits every local HTTPS port | R-SEC-14, D-173, D-175, D-202 |
| T-19 | Exfiltration of read data through a fetch URL | a goal reads a granted file and puts its text in the query of a fetch to a granted host | residual within the approved hosts; approval names them; effect values never reach a provider | R-SEC-08, R-SEC-15 |
| T-20 | Resource exhaustion through effects or their config | a loop of fetches, or a project asking for a 1 h fetch budget and 1 GiB of writes | every limit has a fixed ceiling (`VL0902` above it); monotone run counters; per-attempt timeout and total wait; results charged fuel and memory. Residual: a user may approve large values without reading them. Residual: each DNS lookup runs on a detached thread that the fetch stops waiting for at its timeout, bounded only by the system resolver's own timeout | R-SEC-17, D-175, D-181, D-202 |
| T-21 | Hostile responses | a compressed body that expands to gigabytes, thousands of headers, a `set-cookie`, escape sequences in a body | body cap after decompression, header count and byte caps, `set-cookie` dropped, terminal escaping of displayed values (T-13) | R-SEC-18, D-177 |
| T-22 | A project steers a user's credential | a clone binds a known name to its own origin, tries to read or replace the secret store, forges approval through a granted write, or records the secret | saved approval shows the origin, name and placement. The host attaches credentials under R-SEC-19 and keeps values in the shared host snapshot, inaccessible to goals. The stores are protected from goal reads, writes and record destinations, and diagnostics are sanitized. Residual: any program running as the user can read the store | R-SEC-14, R-SEC-15, R-SEC-19, R-SEC-20, `runtime/30` R-RUN-41, D-271 |

**R-SEC-11** Any change that adds a host function, relaxes a validator rule or raises a system cap is an
architecture-review change (INV-4/INV-5), with a threat-table update in the same PR.

Pre-1.0 target (not a v0.1 gate): `cargo-vet` (or `cargo-crev`) audits for the Wasmtime and HTTP dependency chains
(T-6), the two largest and most security-sensitive transitive graphs in the workspace. From 0.3 the HTTPS client
`velme-synth` uses also sits in `velme-runtime`, for `fetch` (D-173).

Wasmtime is a hard dependency, with no build without it. A Wasmtime security advisory is answered by a prompt bump,
which only invalidates compiled-module caches, since their key includes Wasmtime's compatibility hash (R-SBX-13, T-6,
D-124).

| ID | Threat | Defence and residual |
|---|---|---|
| T-23 | A clone sends granted file or fetch data to an approved service. | Approval shows destinations and data-source grants. Terminal consent shows each computed body. Unattended approval permits computed bodies without review. Prior GET exfiltration retains its T-19 boundary. |
| T-24 | Fetched text steers the route, method or body. | Keep fetched values out of providers. Enforce route and method in the host. Show actual substitutions and content before terminal consent. A program can still choose among approved routes or change a body. |
| T-25 | A model-written body shares unexpected data. | Bound provider fixtures and retry feedback (§10), screen bodies, and show their full text for terminal consent. Screening cannot recognize every encoding or inference. |
| T-26 | DELETE removes data, or PUT or PATCH overwrites it. | Show each granted method at approval, consent and preview. Unattended authority is per destination and method. A remote service can act irreversibly. |
| T-27 | A scheduled job sends in bulk. | Show both caps at approval and gate the batch or each immediate attempt. Default to ten unattended requests, with a hard ceiling of 500 and every item in the report. Opt-ins can be revoked. Repeated runs have no cross-run rate limit. |
| T-28 | A computed substitution injects a path traversal, authority, query or fragment. | Validate typed whole segments before encoding. Refuse path separators, traversal values and escapes in caller input. Show full substitutions and pin the exact wire path. A service can still assign unexpected meaning to an otherwise valid ID. |
| T-29 | An immediate request acts before a later check fails. | Show the timing at approval and in the immediate prompt. Require per-destination and method unattended opt-in or fresh consent. Close the gate at the first required failure. Mark already-sent or uncertain requests in the failed run and receipt. Remote effects cannot be rolled back. |
| T-30 | A stranger's app link asks for something it shouldn't, in words that look like Velme's (D-376). | The trusted frame holds only the host's fixed words, and the program's form and result sit in a labelled area outside it (R-WEB-05, R-WEB-18). Their names and values are escaped. Only a pure, locked goal gets a form, nothing runs until Run is pressed, and no key, input or result is sent (AC-WEB-17). Residual: a field may still be named `password`, and what a visitor types travels in a link if they open the project and share it (R-WEB-14). A separate domain is reconsidered before a public push. |

## 4. Secrets

**R-SEC-05** Provider API keys come only from environment variables (`tooling/40` §5.2). They are never read from
`velme.toml`, flags, or files in the project directory.
**R-SEC-06** Keys are held in a redacting wrapper type whose `Debug`/`Display` print `***`; they never enter
artifacts, manifests, traces, diagnostics, logs, `--json` output, replay fixtures or panic messages; a key the API
echoes in a rejected request's message is replaced by `***` before the message is shown (`compiler/22` R-SYNTH-07, D-150).
**R-SEC-07** Recording replay fixtures (`compiler/22` R-SYNTH-43) strips request headers; fixture files contain only
a hash of each request, the reply body and usage — never the prompt body (D-94). A fixture-scrub test fails the gate
if a key-shaped string appears in `tests/fixtures`.
**R-SEC-13** The `external` backend's bearer token comes only from `VELME_EXTERNAL_TOKEN` and is sent only as the
`Authorization` header of requests to the configured URL: never to another host (redirects are not followed), never in a
URL, and never logged, echoed, put in a diagnostic, fixture, `replay.json`, `.velme/synth-log.jsonl` or `--json` output;
a service that echoes it in a message text gets it replaced by `***` before anything is stored or shown; a reply whose `body` holds it is refused (D-103), never rewritten, and a token shorter than 16 characters is not accepted (D-102, `compiler/22` R-SYNTH-29, T-10, D-101). No `*_API_KEY` variable is read for it or sent to it.

## 5. Learner privacy (D-37)

**R-SEC-08** The CLI sends data to exactly one place: the synthesis provider the user configured, only during
synthesis, and only the prompt contents defined in `compiler/22` (signature, schemas, plan, checks, examples). The runtime
carve-out covers a goal's `fetch` to granted and approved hosts and staged or immediate `send` dispatch
admitted by R-SEC-21 (R-SEC-14, R-SEC-15). Inputs passed to `run` are never sent to a provider, and values produced by
real effects are never sent to a provider: build and test perform no effect, and `given` stubs are author text (D-178).
Coach (Future) must treat run records as untrusted. With `ollama` that place is the server at the URL the user configured, by flag,
environment or user-level config only, never the project's (the local machine by default); with `external` it is the user's own service at the URL they configured.
**R-SEC-09** No telemetry, analytics or crash report leaves the machine in the open-source distribution. Local
telemetry (timings, cache hits) is written only under `.velme/` and only with `-v`/`--json` or when the user opts in.
This governs what is *displayed or aggregated*, not what is logged: `compiler/22` R-SYNTH-23 still appends one line
per synthesis attempt to `.velme/synth-log.jsonl` unconditionally, since that log is what a failed build's `-v`
diagnosis and Coach (Future) read from — it never leaves the machine either way (R-SEC-08). The log holds no plan text, prompt, reply or value (of a reply only its shape: content block kinds and known top-level keys, D-154), is written only through a regular file (never a link), and `.velme/.gitignore` keeps it out of version control (`compiler/22` R-SYNTH-23, D-109).
**R-SEC-10** Before any hosted, classroom or child-directed product ships, a consent and retention policy (COPPA,
GDPR-K) must be approved after legal review (D-37); not a v0.1 CLI concern beyond R-SEC-08/09/12.
**R-SEC-12** Every `velme build` that contacts a provider prints one line to stderr before the first contact of any kind
— the identity step (`compiler/22` R-SYNTH-25) included — naming the provider and what is sent ("Sending your plans,
types, checks and examples to Anthropic to write the code."). For `ollama` it names the model and server; for `external`
it names the host of the URL. When a project's requested limits were clamped to a user-level ceiling (D-50), the notice
also names what the project requested and which ceiling applied; a model outside `allowed_models` is not clamped but refused (`tooling/40` R-CLI-26). `scripted` and `replay` print, where they would first
make contact, a version saying nothing is sent. `--json` puts it in the output's `notices` array instead. A build that
would contact no provider prints nothing (D-92).

**R-SEC-22** In the browser only the trusted page controller owns the provider key and Fetch (RFC 0008 §4).
The build Worker owns validation, recipe and portable codecs, and exchanges bounded, owned messages with the page
over a dedicated port for direct providers; manual paste uses the build Worker's release-internal control messages
with their own fenced ids and never opens the provider port or involves a key, tuple, HTTP budget or Fetch (D-304).
The execution Worker has neither port nor credentials. Check, LoadLocked, Run and Preview
make zero provider requests. Keep run inputs and values, fixtures, traces, virtual files and protected cached
candidates out of initial prompts and retries.

Before the authorizing Build gesture disclose destination, exact model, data sent (plan, types, checks and
examples), possible charges and limits. Freeze that disclosure, tuple, source revision and key generation for one
build. Recheck immediately before every dispatch. A change requires fresh disclosure and approval. Invalidate
before aborting on edit, cancellation, replacement, Forget, disposal or exhaustion. Clear the old key reference
before accepting another. Before dispatch this sends nothing. Afterwards abort Fetch and prevent retries and
publication. Bind distinct build and single-use attempt ids to Worker instance, revision and pending stage.
Ignore stale and duplicate messages. A malformed active exchange ends with one safe host diagnostic.

Pin provider, endpoint, model, codec, ordered non-secret header pairs and credential policy (`ApiKey` or
`Bearer`) per tuple. The page resolves the tuple in its own trusted release manifest and compares the entire
target, exact JSON POST, headers and approved cap before attaching a 1–4,096 byte visible ASCII key in the
admitted header only. Worker messages confer no credential authority. Allow no endpoint
or model override, redirects or cookies. Anthropic Messages uses `https://api.anthropic.com/v1/messages`, Haiku
by default or Sonnet by selection, `anthropic-version: 2023-06-01`, `anthropic-dangerous-direct-browser-access: true`,
`content-type: application/json` and page-only `x-api-key`. OpenAI Responses uses
`https://api.openai.com/v1/responses`, `content-type: application/json` only, page-only `Authorization: Bearer`
and `store: false`. The following manifest is closed per release. Treat tuple ids as opaque. Never split
an id to derive the provider, model or codec.

| Tuple id | Model | Provider identity | Serialized codec | Credential policy |
|---|---|---|---|---|
| `anthropic-messages-haiku-5-5` | `claude-haiku-5-5` | `anthropic` | `messages` | `ApiKey` |
| `anthropic-messages-sonnet-5-5` | `claude-sonnet-5-5` | `anthropic` | `messages` | `ApiKey` |
| `openai-responses-gpt-6.3-astra` | `gpt-6.3-astra` | `openai` | `responses` | `Bearer` |
| `openai-responses-gpt-6.1-sol` | `gpt-6.1-sol` | `openai` | `responses` | `Bearer` |

Hide each tuple until a real browser CORS preflight
and capped generation succeed for that tuple and immutable release asset digests (D-303). Publish evidence and key and
workspace prerequisites, refuse fixture-marked evidence on the publication path, and add only evidenced provider origins
to the document CSP `connect-src` while Worker CSPs keep `connect-src 'none'`. Paste remains available without a direct provider.

Derive identity locally from the tuple's provider and model and the codec's recipe version. Sharing a codec
never merges provider identities. Preserve native retry order, classification and recipe. Clamp configured
output to 4,096 tokens before computing the existing recipe key. Apply stricter user ceilings throughout.
One stage is one candidate call to `complete()` and counts once toward `max_calls_per_build` (R-SYNTH-21).
Transport retries stay in that stage. Count every underlying HTTP attempt across the build, including retries
and identity requests, against a separate limit of six. Allow one in flight, 90 seconds total from approval
and 20 seconds per attempt. Refuse bodies over 256 KiB before dispatch. The page stops reading on the first
decompressed byte exceeding the lower of 1 MiB and the approved reply ceiling. Discard the buffer and send
only `reply_too_large`, terminating with `browser_resource_limit`. Rust checks the same ceiling again before
decoding a complete reply. The page rejects credential echoes in raw bytes and
decoded strings before handoff and replaces provider errors with safe codes. This guarantee covers Velme-controlled
channels and assumes a trusted page, deployment and selected provider.

Browser R-SYNTH-23 keeps only the last 32 summaries in memory until reload, one per completed or aborted
`complete()`, with safe codes, attempt counts and timing only. Lock and store hits add none. Never persist or log
keys, headers, prompts, replies, run values or raw provider errors. Native logging is unchanged.

**Dedicated provider port (velme-web/1).** Each frame has one UTF-8 JSON metadata object of at most 4,096
bytes and at most eight nesting levels. Reject duplicate keys, unknown tags or fields and invalid types.
Only `dispatch` and a successful `reply` carry a separate binary body (one byte buffer, no chunk messages).
Use the approved byte limits above. Never encode credentials, exceptions or provider error bodies.

Use canonical unsigned decimal strings for Worker, build serial, revision and key generation (0 through
18446744073709551615, no leading zeros except `"0"`). Never pass them through JavaScript Number.
`build` is `[worker, serial]` with a fresh serial per disclosure. `id` is `[build, revision, stage, attempt]`.
Stage and attempt are one-based JSON integers (u32 candidate sequence and 1–6 build-wide HTTP sequence).
Limits are nonnegative JSON integers. Durations are integer milliseconds. Round budgets and remaining time
down, with `build_ms` at most 90,000 and `attempt_ms` at most 20,000. Dispatch only with positive
`timeout_ms` within both remaining budgets. Round Retry-After up and cap at 30,000 ms (R-SYNTH-12).

The dedicated port accepts only the opaque `tuple` ids in the R-SEC-22 manifest table above.
The `target` object contains `provider`, `url`, `model`, `codec` and `headers`
(ordered arrays of two strings). The policy stays in the manifest.

| `tag` | Sender | Required fields and effect |
|---|---|---|
| `bind` | Page | On a fresh dedicated port send `protocol` (`velme-web/1`), `release` (the same nonempty release build id checked by the adapter) and `worker`. Reject mismatches before disclosure. This binding lasts for the port's lifetime. |
| `disclose` | Worker | `build`, `revision`, `key_generation`, `tuple`, `target`, `data`, `charge_notice`, `max_calls_per_build`, `attempts`, `build_ms`, `attempt_ms`, `request_bytes`, `reply_bytes`, `output_tokens`. Retain the frozen scope locally. |
| `approve` | Page | Echo `build`, `revision`, `key_generation`, `tuple` for the latest disclosure on the authorizing gesture. Consume once. |
| `dispatch` | Worker | `id`, `tuple`, `target`, `method` (`POST`), `timeout_ms` and the encoded body. Match against the live approval and the page manifest before Fetch. |
| `reply` | Page | Echo the outstanding `id` once, with `outcome` as defined below. |
| `revoke` | Page | `build` invalidates the matching disclosure or active grant. Ignore obsolete ids. |
| `terminal` | Worker | `build`, `abort` (pending `id` or null) and `code` (`malformed_protocol`, `cancelled`, `watchdog_stop` or `browser_resource_limit`). Revoke before aborting. |

The outcome object has a closed `kind` of `success`, `http`, `unavailable`, `timeout`, `credential_echo`,
`reply_too_large` or `malformed`. Only `http` has further fields, integer `status` (300–599) and optional
nullable `retry_after_ms`. Credential echo and malformed active frames terminate once with `malformed_protocol`.
A screened success carrying an invalid provider payload retains the codec's ordinary retry classification.
The build Worker's start/disclose/approve/`build_done`/`build_error` control messages are release-internal
(fenced by the D-300 handshake) and are not part of `velme-web/1`.

## 6. Security baseline before first public release

| Item | Where |
|---|---|
| `SECURITY.md` with private reporting address and supported versions | repo root |
| `CODEOWNERS` covering the paths listed in `delivery/52` §4 | `.github/` |
| Dependency scanning (Dependabot for cargo and GitHub Actions + `cargo-deny advisories`, D-147) | CI, `delivery/52` |
| Secret scanning + push protection | GitHub settings, turned on by the owner (D-147) |
| `CARGO_REGISTRY_TOKEN` as a secret of the `crates-io` environment, deployable only from `v*` tags (D-149) | GitHub settings, set by the owner |
| A tag ruleset protecting `v*` tags (D-149) | GitHub settings, set by the owner |
| Code scanning (CodeQL for workflows, D-147; `cargo clippy` in gate) | CI |
| Reproducible build check (two builds on fresh runners, same checksum, D-145) | release workflow |
| Signed release archives + checksums (GitHub attestations, verified with `gh attestation verify`; a throwaway key in a dry run, D-144, D-149) | release workflow |
| Fuzz targets `parse`, `validate` and `differential` (D-118) with a smoke run in CI | `delivery/51` |

## 7. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-SEC-01 | A WASM module importing any function outside the allowlist is refused with `VL0801` and never compiled or run. |
| AC-SEC-02 | Synthesized IR containing a `Call` node, an unknown builtin, or a reference outside scope is rejected before execution. |
| AC-SEC-03 | A plan containing instructions to read files/network produces, at worst, IR that fails validation or runs with no capability — verified with the scripted provider returning hostile IR. |
| AC-SEC-04 | Editing one byte of a locked artifact yields `VL0703 ArtifactCorrupt` on the next `run`. |
| AC-SEC-05 | With a sentinel key in `VELME_API_KEY`, no output stream, trace, artifact, fixture or log contains it (also AC-CLI-08). |
| AC-SEC-06 | A `velme run` with `--input` data makes no provider request containing any input value. |
| AC-SEC-07 | A goal exceeding each budget dimension (fuel, memory, calls, depth, list size, output size) terminates with its specific `VL06xx` code. Calls in a subtree with no `for`, and depth, are static, decided before any backend runs, so "on WASM" covers fuel, memory, list size and output size (D-117); a metered run past `max_goal_calls` is `VL0611` (D-187). |
| AC-SEC-08 | Oversized or over-deep input JSON is rejected with `VL0902` before type decoding. |
| AC-SEC-09 | A `velme build` with a scripted provider that makes one request prints the R-SEC-12 notice exactly once; a second, fully cached build prints none. |
| AC-SEC-10 | A `read_text`, `list_files` or `OutputFile` path with a `..` component, outside its capability's grant, or naming `velme.toml`, `velme.lock`, `.velme/…` or a `*.velme` file for a write, is `VL0803` and nothing is read or written; protected names also fail with different ASCII case (R-SEC-14, D-200). The same refusal protects the user secret file and the approval, lock and temporary update files from reads and writes, including followed links and hard links at staging and commit (D-263, D-271). |
| AC-SEC-11 | A symbolic link inside a `read` grant pointing outside it is refused with `VL0803` while `read_follow_symlinks` is `false`; with `true` it is followed only when its target resolves inside a `read` grant; `write_follow_symlinks` behaves the same for `write`; this includes links in the relative grant components from the project root (R-SEC-14, D-200). |
| AC-SEC-12 | A fetch of a literal link-local or metadata address, of `metadata.google.internal`, of a host resolving to such an address, or through a redirect hop to one that the redirect mode would follow, is `VL0803` and no request reaches it; under each mode a hop it won't follow is returned as the 3xx response with no request to it; so is a fetch under `fetch_proxy = "env"` whose host resolves to one, before the proxy is contacted (R-SEC-14). |
| AC-SEC-13 | Plain `http` to a non-loopback host, or to a loopback port the grant doesn't name, is `VL0803`; `*.example.com` admits `a.example.com` and refuses `example.com`; an anonymous request carries no header besides `Host` and the fixed `User-Agent` (R-SEC-14). |
| AC-SEC-14 | A cloned project whose `velme.toml` grants `fetch` or `write`, or `read` with an absolute entry, fails with `VL0802` before any goal runs until approved, and fails again after any change to `[effects]`, `[effects.limits]`, `[effects.options]` or the effective `[effects.fetch_auth]` bindings; a project granting only `clock`, `random` and project `read` runs without approval (R-SEC-15). A granted write cannot forge approval for a later bound fetch. On Unix an approval store with group or other read access is refused with `VL0901`. On macOS a grant in a store or parent directory ACL is also refused. A saved approval store inside the project, or unverifiable on a platform for a project with bindings, is refused with `VL0901` naming the file (D-271). |
| AC-SEC-15 | A `velme build` and `velme test` of goals that declare `read` and `fetch` perform no effect and need no grant, and no provider request contains a value from a real effect (R-SEC-08). |
| AC-SEC-16 | A response whose body passes `fetch_max_bytes` after decompression, with 65 headers, or with more than 16 KiB of headers is `VL0608`; a `set-cookie` header never appears in an `HttpResponse`; a body holding ESC renders escaped in human output. Outbound applies the cumulative header and metadata limits, rejects upgrades and non-identity encodings, and screens informational headers, final headers, trailers and the bounded immediate body (R-SEC-18, R-SEC-21). |
| AC-SEC-17 | A present secret environment value wins over the file, including an empty, non-Unicode or otherwise unusable value. When absent, a private store supplies the value. Malformed content is `VL0902`; an unsafe or oversized store is `VL0901`, including a macOS store with ACL grants. The diagnostics never include the value or file contents (R-SEC-20). |
| AC-SEC-18 | No `VELME_SECRET_*` variable is inherited by a child started on Velme's behalf, and no secret value appears in a provider request (R-SEC-20). |
| AC-SEC-19 | Invalid send origins, route templates and typed substitutions are refused; accepted arguments encode into bounded single wire URL segments (R-SEC-14, T-28). |
| AC-SEC-20 | Send preparation refuses metadata names, and injected DNS results fail unless they contain one to 32 public unicast addresses; one vetted address is pinned (R-SEC-14, R-SEC-21). |
| AC-SEC-21 | For each enabled tuple, `ac_sec_21_explicit_provider_build` checks release-bound preflight and capped generation evidence, disclosure before Build and fresh approval for any changed scope. Reject version or release mismatch before disclosure. Round-trip full-width ids on the dedicated port and exercise stale, duplicate and malformed frames. A queued edit or cancel sends nothing. Invalidation aborts in-flight Fetch and prevents retry and publication. Exercise single-flight, distinct candidate and HTTP counts, all R-SEC-22 ceilings including body-free streaming overflow at 1 MiB and a lower user limit, provider and recipe identity, safe summaries and zero dispatch from Check, LoadLocked, Run, Preview or cache hits. Reject overrides and unapproved headers against the page manifest. With a sentinel key exercise read, fixture, send, raw and decoded echo cases. Only the admitted provider header receives the key. Worker messages, UI, store, logs and summaries contain none. Hide tuples without evidence (R-SEC-22). |
| AC-SEC-22 | `ac_sec_22_browser_release_confinement` checks Pages rule limits, canonical redirects, missing assets, unknown paths and enforced Chromium headers on the page, errors and each Worker, blocked inline script, active markup, external and nested Workers, zero Worker egress including Fetch, WebSocket and importScripts, and successful ordinary WASM. Require browser-enforced entry integrity and reject substituted controller or deployment manifest bytes before Worker creation, including metadata changes with identical runtime assets. Use only the verified manifest snapshot. Verify the outer bootstrap and manifest digests. Refuse altered WASM and mixed Worker, glue or protocol before project load. Exercise independent memory and message limits, depth, single admission, cancellation, timeout, stale replies and recovery from committed data without interrupted publication. The same checks cover the Stage 1 state Worker: its headers and CSP, zero egress and no nested Workers, refusal of substituted state table bytes before Worker creation, refusal of substituted or mixed state Worker bytes (build, protocol, role or source) at the handshake before any step, and termination with restart (R-WEB-02, R-WEB-03, R-SEC-22, D-300, D-305). |

P7b3a.1 covers the exchange contract and Anthropic codec. P7b3a.2 covers both OpenAI Responses tuples
(Astra and Sol), their manifest, initial and retry recipes, identity, reply decoding, protected candidates,
HTTP retries and streaming caps. P7p2a completes AC-SEC-21 with page integration.
