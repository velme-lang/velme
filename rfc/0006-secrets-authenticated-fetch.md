# RFC 0006: Secrets and authenticated `fetch`

- **Status:** accepted 2026-12-11 by the owner. The owner set the scope (§10, every recommended option). The
  architect pre-read raised 16 P1, 1 P2 and 1 P3 findings, all folded in, and the owner took every recommended answer
  to its five questions (D-270).
- **Spec ids touched:**
  - **SPEC.md:** §4 Effects row (secrets bound in config; Q-36 answered for `fetch`), §1 status tags.
  - **Security:** `tooling/41` R-SEC-14 (the fixed floor gains the credential rules), R-SEC-15 (the approval hash
    covers bindings; saved approval for credentials), R-SEC-18 (response caps before redirect and retry; reflection);
    new R-SEC-19 (the credential destination and sending) and R-SEC-20 (the user secret store); new threat row T-22;
    AC-SEC-12–16 extended.
  - **CLI:** `tooling/40` R-CLI-17 (credential sanitizing before escaping), R-CLI-25 (`secrets.toml` beside
    `config.toml`), R-CLI-30 (new `[effects.fetch_auth]` table), R-CLI-31 (`velme allow` display;
    `--allow-effects` can't authorize a credential), R-CLI-32 (record destinations and suppression), R-CLI-33/34
    (replay; "digest-payload" becomes "digest or none"); the exit-code table (`VL0804` exits 3); AC-CLI-33–39, 41, 43.
  - **Runtime:** `runtime/30` R-RUN-32 (retries restart from the original URL with the same snapshot), R-RUN-37/38
    (`velme-run/2`), new R-RUN-41 (credential preflight); AC-RUN-29/30, 41/42.
  - **Sandbox:** `runtime/31` §5.1 (credentials stay in the shared host handler; the import and `effect_take` ABI are
    unchanged); AC-SBX-17/18/23.
  - **Schemas:** new `docs/schemas/velme-run-2.schema.json`; `velme-run-1` unchanged.
  - **Errors:** `reference/90` new `VL0804` (`SecretMissing`); new reasons for `VL0803` (a bound parameter in the URL
    or a redirect, an over-cap request), `VL0608` (credential reflection), `VL0901` (an unsafe store), `VL0902` (bad
    bindings or store shape) and `VL0904` (a changed binding under `--live`).
  - **Decisions:** Q-36 answered for `fetch`; D-21, D-173, D-176, D-177, D-184, D-200, D-202, D-205 and D-213 cited;
    new D-262–D-270.
- **Invalidates locks:** no. Source, prompt, IR, builtins and goal keys stay unchanged (§9).

## Summary

A project binds a secret's *name* to one exact `fetch` grant in `velme.toml`. The user stores the *value* outside
the project, in an environment variable or an owner-only `secrets.toml`. A run that may fetch live resolves every
bound value once, before the entry goal starts. When a goal fetches from the bound origin, the shared host-side
handler attaches the value as a bearer token, a named header or a query parameter. Goal code, the synthesis prompt,
the IR, the lock and the WASM module never see the value.

The credential goes only to the approved origin, and never again after a redirect leaves it. A response that echoes
it back fails the fetch. Velme never records it and removes it from everything it prints. Each binding is part of
the approved grant, so a cloned project can't send your key anywhere without a saved `velme allow`.

## Motivation

P5's price/rate alert (`examples/probe/price_alert`) is written for a keyless API, because 0.4 has no safe place for
a key. Almost every real public data API (rates, weather, stocks, maps, CRMs) needs one. Non-coders can't use `fetch`
for real work until this ships. Their launch also needs the playground and an outbound action (Q-37); this RFC covers
the key part only.

## Design

### 1. The binding (config, R-CLI-30)

```toml
[effects]
fetch = ["api.rates.example", "127.0.0.1:8080"]

[effects.fetch_auth]
"api.rates.example" = { secret = "rates", as = "query:access_key" }
"127.0.0.1:8080"    = { secret = "rates_fixture", as = "bearer" }
```

- **Key:** a `fetch` grant entry spelled exactly as written in `[effects] fetch`.
  - It can't be a wildcard (`*.x.com`), and it must be a grant entry.
  - It is ASCII. An IDN is written as its A-label.
  - It has no trailing dot, escape or user information.
  - A port is canonical decimal, 1–65535.
- **`secret`:** a name matching `[a-z][a-z0-9_]{0,62}`. Several bindings may share one name.
- **`as`:** one of these:
  - `"bearer"`: sends `Authorization: Bearer <value>`. The value must match RFC 6750's `b64token`.
  - `"header:<Name>"`: `<Name>` is a 1–64 byte RFC 9110 token, compared case-insensitively.
    - **Reserved names:** `host`, `content-length`, `transfer-encoding`, `connection`, `user-agent`, `cookie`,
      `accept`, `accept-encoding`, `te`, `trailer`, `upgrade`, `keep-alive`, `expect`, `via`, `forwarded`,
      `proxy-*` and `x-forwarded-*`.
    - `authorization` is allowed.
  - `"query:<param>"`: appends `<param>=<value>`. `<param>` matches `[A-Za-z0-9_.-]{1,64}`, and its case is kept.
- **Limits and shape:**
  - Each entry has exactly `secret` and `as`.
  - A grant has at most one binding.
  - A project has at most 64 bindings.
  - No two bindings may name the same credential destination (§4.1), for example `localhost` and `localhost:443`.
- A bad entry is `VL0902`: an unknown field, a duplicate, an overlapping destination, a limit exceeded, a key that
  isn't a non-wildcard grant, or a bad `as` or name. An older Velme rejects the table as an unknown key, which is the
  existing behaviour for new config.

### 2. The value (R-SEC-20)

The value is resolved per secret name, in this order:

1. **The environment variable** `VELME_SECRET_<NAME>`, with the name uppercased.
   - A present entry wins even when it is empty, isn't Unicode or is otherwise invalid. That case is `VL0804`
     ("unusable"), and `secrets.toml` is not consulted.
2. **The user-level `secrets.toml`**, beside `config.toml` in R-CLI-25's directory, table `[secrets]`, for example
   `rates = "…"`. It is opened only when the environment entry is absent.
   - **How it is read:** through checked handles that don't follow links. It must be a regular file. It is refused
     when it is a link or reparse point, is owned by another user, sits in a parent directory that is unsafe under
     R-CLI-31's rules, or has permissions that let another ordinary user read or write it. A store inside the project
     is also refused.
   - **Size:** at most 512 KiB and 256 entries.
   - **Outcomes:**
     - An absent file means no fallback.
     - An unsafe, unreadable or oversized file is `VL0901`.
     - Bad TOML or the wrong table shape is `VL0902`.
     - Diagnostics never quote the file's contents.
   - **Platforms:** where Velme can't verify the file's privacy (Windows in the first release), it never reads the
     file, and environment variables are the only source. On such a platform, a value found only in the store is
     `VL0804` with help saying so.
   - Velme never writes this file.
3. **Never** from the project, a flag, stdin, the lock or `.velme/`.

**A usable value** is 1–4,096 bytes of visible ASCII (0x21–0x7E). A bearer value must also match `b64token`.

**Protecting the store:**
- Goal `read` and `write`, and `--record` destinations, can never reach the user's `secrets.toml`, even in a project
  with no binding. Velme checks the resolved path and the opened file's identity before access and again at write
  commit, including followed links and aliases. This narrows any existing grant that reached that file.
- The `VELME_SECRET_*` namespace is not passed to any child process Velme launches.
- No value enters a provider request, synthesis, build or test.
- Older Velme binaries, and other programs running as the user, are outside this boundary.

### 3. Preflight (new R-RUN-41)

- **Order:** existing lock, input, effect and offline precedence comes first. A transitive `fetch` under `--offline`
  stays `VL0802`. After approval (R-SEC-15) and before the entry goal runs, Velme resolves every distinct secret name
  of the effective bindings, in canonical binding order, into a run-local snapshot.
- **Scope:** every binding, not only those for hosts the subtree could reach, because URLs are dynamic.
- **Failure:** the first missing or unusable value is `VL0804`, exit 3, and no goal runs.
  - The primary message is "`rates` isn't set." A note names the binding and the sources tried, including whether
    a value was present but unusable. The help gives the fix: "Set the environment variable `VELME_SECRET_RATES`,
    or add `rates = "…"` under `[secrets]` in `{dir}/secrets.toml`." The value is never echoed.
- **Reuse:** the snapshot is reused across `--jobs`, redirect hops and retries. It is never re-read mid-run.
- **Who resolves values:** only a run that may do live fetch I/O. `velme allow`, build, test, lock verification and
  replay without `--live` never resolve one.

### 4. Sending (new R-SEC-19)

All of this happens in the shared host handler that both backends use. The credential snapshot and the
authenticated request buffers stay host-private. Credentials never enter import arguments, result staging, debug
representations or artifact data. Verification and replay-only handlers have no credential resolver. The import and
the `effect_take` ABI are unchanged, and interpreter and WASM give the same result and the same refusals.

#### 4.1 Destination

1. The existing grant check runs first, unchanged.
2. A credential then attaches only when the request's **origin** matches the binding exactly: scheme, ASCII host
   (case-folded) and effective numeric port.
   - A bare key attaches only on HTTPS port 443, whether the port is omitted or explicit.
   - A key with a port names exactly that port, and the URL must spell it out even for HTTPS port 443.
   - A Unicode, escaped or trailing-dot authority in the URL never gets a credential.
3. **Plain HTTP** gets a credential only for an explicitly granted loopback port whose DNS answers are all loopback.
   This is for fixture servers. The fixture exception is limited to `localhost` and `127.0.0.1`;
   `dev.localhost:443` is HTTPS-only.
4. This RFC covers HTTP/1.1 only. A later HTTP/2 design must handle connection coalescing and mark credential headers
   and `:path` as never-indexed.

#### 4.2 Building the request

- **Size floors:**
  - The 2,048-byte floor on the goal's URL stays and is checked before attachment.
  - The final URL sent on the wire is capped at 16 KiB.
  - The request header block is capped at 8 KiB.
  - Going over either cap is `VL0803`, before any I/O.
- An authenticated request adds at most one credential header. There is no cookie and no `Accept-Encoding`, as today.
- **Query attachment:**
  - Every query field is inspected, splitting on `&` and then on each field's first `=`. Names are percent-decoded
    once and compared case-sensitively.
  - Refused with nonretryable `VL0803`, reason "`{param}` is set by Velme for this host":
    - any occurrence of the bound name, including an empty or duplicate field;
    - a malformed escape in a name;
    - a raw `;` in a credentialed query.
  - Otherwise the original query bytes are kept, and one field is appended, encoded with uppercase `%HH` for every
    byte outside RFC 3986's unreserved set.
  - The fragment is never sent.

#### 4.3 Redirects

- **Resolving the target:** `Location` is resolved against the URL as it was before attachment, keeping explicit
  port information for the grant check.
- **Unchanged:**
  - Under `none`, or with a zero hop cap, no hop is made.
  - Under `same-host` or `granted-hosts`, a hop the mode declines returns the checked 3xx.
  - An eligible hop gets a fresh floor and DNS check.
- **When the credential is sent:**
  - It is resent only on the initial request's exact origin, and only until the first change of origin.
  - After a change of scheme, host or port, every later hop in that fetch travels without credentials. That includes
    a hop to another bound destination, and a hop that returns to the initial origin.
  - A separate goal `fetch` uses that destination's own binding.
- **Collisions:** a followed same-origin `Location` that names the bound query parameter is `VL0803`, checked before
  DNS. Velme never replaces the parameter.
- **A credential in the target:** before any hop, a `Location` that contains the active credential is refused with
  `VL0608` (§5). This is checked in its raw and resolved forms and in one percent-decoded view, even when the next
  hop would be anonymous.

#### 4.4 Proxies

- With `fetch_proxy = "env"`, proxied HTTPS uses a `CONNECT` to the checked, pinned address and numeric port.
- The `CONNECT` request carries only tunnel metadata, plus any proxy authentication configured separately.
- The origin credential goes only on the origin-form `GET` inside TLS, which is verified for the original host name.
- A tunnel or TLS failure never falls back to cleartext or to a forward-proxy `GET`.
- `NO_PROXY` matching is unchanged. A loopback HTTP fixture always bypasses the proxy.

#### 4.5 Response caps (R-SEC-18, a deliberate tightening)

- The 64-header and 16 KiB header caps are checked on every response before it is used for a redirect, a retry or the
  result. This includes intermediate responses.
- The existing post-decompression body cap applies to every body the goal sees.
- Overflow is nonretryable `VL0608`.

Today these caps run only when the final response is decoded. This rule applies to every fetch, authenticated or not.
The architect confirmed it changes no lock; it does change behaviour, so it gets a CHANGELOG line.

#### 4.6 Retries (R-RUN-32)

- A retry restarts from the original URL and checks every hop again, with the same credential snapshot.
- Triggers, backoff, `Retry-After`, timeout and cancellation precedence are unchanged.
- No retry follows a `401`, a `403`, a policy refusal or a reflection failure.
- One logical fetch still charges one operation and records one final event, with retry and proxy metadata.

### 5. Containment: reflection, redaction, records (R-RUN-37/38, R-CLI-17/32)

- **Reflection:** an exposed response header, a `Location` (followed or returned as an unfollowed 3xx) or the
  decompressed body that contains an active credential fails the fetch. Scan each response header block,
  including informational responses, before the transport discards it.
  - **What counts as containing it:** the raw value, or the query encoding Velme sent, or any equivalent
    percent-escape spelling of that encoding.
  - **Result:** nonretryable `VL0608`, "The server sent this request's credential back. Velme stopped the fetch."
  - This happens before anything is exposed to the goal or recorded, on both `fetch` and `fetch_text`.
  - Matching is bounded work over bounded data.
  - Short or public keys may cause false refusals; this is documented.
  - Residual: an approved service that deliberately transforms the value, or origin infrastructure that logs a query
    credential, is outside what a byte check can stop (T-22).
- **Redaction:**
  - A transport failure is built from the URL as it was before attachment, with user information, query and fragment
    stripped.
  - Raw HTTP or proxy error text is never copied. Velme ships without a backend for raw transport logging.
    Embedding hosts must disable or filter transport dependency logs, including ureq's raw header traces.
  - Credential-bearing fields are sanitized before escaping, truncation, JSON, trace or stderr. Any remaining exact
    value, or its encoded spelling, shows as `«rates»`.
  - The guarantee covers data fields only. Fixed diagnostic text is never rewritten, so a short key can't mangle a
    message.
- **Records:**
  - **By construction:** arguments, digests and failure fields hold the goal's own pre-attachment values, never an
    attached value or an authenticated URL.
  - **Before writing:** the record's clear fields, inputs and outcome messages included, are checked before the
    record is written. If a known credential would be persisted, the record is suppressed atomically and reported as
    a record failure under R-CLI-32 precedence.
- **`velme-run/2`:**
  - Velme writes `/2` when the recorded approval document includes a non-empty `fetch_auth`. Its strict schema adds
    the binding map of §7 and nothing else.
  - With an empty or absent map, Velme still writes `/1`.
  - Readers read both formats, and a `/1` record supplies an empty map.
  - `full`, `digest` and `none` keep their meaning for safe values.
- **Replay** (R-CLI-33/34):
  - Plain `--replay` reads no secret store and performs no effects.
  - `--replay --live` order: validation and config comparison, then approval, then the offline refusal, then
    preflight.
  - Bindings are resolved only if the record contains a successful `fetch` or `fetch_text` to repeat.
  - Successes under both `digest` and `none` are repeated, as the runtime already does. R-CLI-34's "digest-payload"
    wording is corrected to cover `none`.
  - Full results and recorded failures are reused.
  - `--offline --live` is `VL0802` only if a fetch would repeat.
  - A changed binding is `VL0904`, before preflight.
  - A rotated value passes preflight, and the live results are still checked against the recorded digest.

### 6. Approval (R-SEC-15, R-CLI-31)

- **Hash:**
  - The resolved effect document gains a `fetch_auth` member when the map is non-empty, for example
    `"fetch_auth":{"api.rates.example":{"as":"header:x-api-key","secret":"rates"}}`.
  - Keys are written exactly as in the grant, and header names are lowercased. Query-name case and grant order are
    kept.
  - An absent or empty map is omitted, so every existing approval hash is unchanged.
  - It is hashed under D-21 with the existing context `velme 2026 effect approval v1`. Values and the record policy
    are excluded.
  - A changed or added binding needs approving again. Rotating a value needs nothing.
  - Golden hashes cover: an absent map, an empty map, case, order, a changed binding and a rotated value.
- **Display:** before asking, `velme allow` shows each binding: the secret name, the effective scheme, host and port,
  the field it is sent in, and any cleartext fixture permission. Example: "sends secret `rates` to
  `https://api.rates.example:443` as query parameter `access_key`".
- **Consent:**
  - A command that may send a credential needs a saved approval of that exact resolved config.
  - `--allow-effects` keeps its one-run meaning only for configs with no binding. With a binding it is `VL0802`, with
    help to run `velme allow`.

### 7. Threat row T-22: a project steers the user's credential

- **Attacks:**
  - A cloned project binds a well-known secret name to its own host, or to a host the user trusts under a field that
    host logs or echoes.
  - It uses a redirect, a proxy or a port change to carry the key elsewhere.
  - It uses a goal to read or overwrite `secrets.toml`, or forges saved approval by writing to `approvals.toml` (D-271).
  - It records a run to persist the key.
- **Defences:**
  - Saved approval that spells out origin, name and field.
  - Exact-origin attachment that stops at the first origin change.
  - Credentials only inside verified TLS (or to a loopback fixture), and the `CONNECT` rule.
  - Reflection refusal.
  - The secret store is protected from goal I/O and records, and the approval store and its update files are
    protected from goal reads, writes and record destinations (D-271).
  - A host-private snapshot on both backends.
  - Sanitized diagnostics and records.
- **Residual:**
  - A service trusted with a credential can disclose it in forms Velme doesn't check.
  - Query credentials can be logged by the origin.
  - A user who approves an attacker's origin gives that origin the key.
  - Other programs running as the user can read the store.

### 8. What doesn't change (INV-8, P-2)

- Source, the notation, the prompt, the IR, builtins, `ir_version`, goal keys and lock identity are unchanged. No lock
  is invalidated and no fixture is re-blessed.
- A fresh lock may still need a new approval, or fail preflight.
- `fetch` and `HttpResponse` are the same operation and type with or without a credential.
- Existing programs behave as before, except for the reserved store and the stricter response caps of §4.5.

## 9. Effect on invariants

- **INV-3 (recording):** kept. The shared handler records the same checked result or safe failure, with retry and
  proxy metadata, on both backends.
- **INV-4 (sandbox):** kept. The module never holds a value, and goal I/O can't reach the store.
- **INV-5 (bounds):** kept. Every input is capped: values (4 KiB), the store (512 KiB, 256 entries), bindings (64),
  the wire URL (16 KiB), request headers (8 KiB), response caps before use, and bounded reflection matching.
- **INV-8 (keys):** kept. Effect config enters no goal key, and the approval hash and record version are separate from
  lock identity.

## 10. Owner decisions (2026-12-11, every recommended option)

| D | Decision |
|---|---|
| D-262 | Credentials are bound in config only. Source, prompt, IR and locks don't change. |
| D-263 | The value comes from `VELME_SECRET_<NAME>`, else the user `secrets.toml`, never the project. The store is environment-only where its privacy can't be verified. The keychain comes later. |
| D-264 | Attachment is `bearer`, `header:<Name>` or `query:<param>`, with reserved headers and the sizes of §§1, 4.2. |
| D-265 | Floor: the credential goes only to its exact approved origin, over HTTPS or to a loopback fixture. It stops after the first origin change in a redirect chain. It is never in a `CONNECT` or outside verified TLS, never goal-readable, and no wildcard key can take one. |
| D-266 | Bindings are in the approval hash (names, not values; the context is unchanged). Sending a credential needs a saved approval; `--allow-effects` can't authorize one. |
| D-267 | A credential is never recorded, and Velme's own output is sanitized. A missing or unusable value is `VL0804` before the entry goal. A response that reflects a credential is `VL0608`. |
| D-268 | There is no `read_env`: secrets reach the network only. |
| D-269 | D-213 keyed-JSON decode is a later, separate slice. Q-37 is separate. Playground storage is out of scope. |
| D-270 | Authenticated records are `velme-run/2`, and `/1` stays readable and is written when there's no binding. `--live` compares binding metadata before preflight. The size limits are those of §§1, 2, 4.2. |

## Alternatives and drawbacks

- **The secret named in source** (`fetch(url, auth: "rates")`): it is visible to the model and the IR, needs an
  `ir_version` bump and ties programs to one key name. Rejected (D-262).
- **A `Secret` type with taint tracking:** large, and it gives little beyond a config binding. Rejected for now.
- **`read_env`:** it would make the key a goal value that can be written or sent anywhere. Rejected (D-268).
- **Re-selecting a binding at each redirect hop:** it lets a redirect choose which credential is sent. Rejected
  (D-265).
- **Drawbacks:**
  - One binding per grant.
  - Query keys are weaker than header keys.
  - Reflection refusal can reject an API that echoes a public key.
  - The response-cap tightening of §4.5 applies to every fetch.

## Slices

Live attachment stays disabled until S2c lands.

| Slice | Content | Model |
|---|---|---|
| **S1** | §1 and §6: the `fetch_auth` table and its `VL0902` cases, the canonical approval member and hash goldens, the `velme allow` display, `--allow-effects` refused with a binding, `VL0804` in `reference/90` and the exit table. | Sonnet · medium |
| **S2a** | §§2–3 and the host boundary of §4: the store and its checks per platform, the store protected from goal I/O and records, the `VELME_SECRET_*` scrub for child processes, preflight R-RUN-41 and the snapshot, the host-private handler on both backends with parity tests, no resolver in verification or replay. | Opus · high, Opus review |
| **S2b** | §4.1–4.6: origin matching, building the request and its caps, query encoding and collisions, redirect origin tracking, the `CONNECT` rule, response caps before redirect and retry (with CHANGELOG), the retry rules, and capture tests for redirects and `CONNECT`. | Opus · high, Opus review |
| **S2c** | §5: reflection refusal, sanitizing, record checks and suppression, `velme-run/2` and its schema with dual readers, the `--live` order and `VL0904`, the R-CLI-34 wording; the price_alert probe rerun against the fixture with a key; live attachment enabled. | Opus · high, Opus review |
