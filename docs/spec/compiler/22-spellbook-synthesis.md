# 22 — Spellbook: Synthesis & Verification

**Status:** v0.3 · **Area:** SYNTH
**Read when:** touching the provider interface, a provider (LLM or external backend), the synthesis request, the prompt, the retry loop, the verification pipeline, generated test inputs, or synthesis cost/config.
**Depends on:** [SPEC](../SPEC.md), [20-compiler-architecture](20-compiler-architecture.md), [21-ir](21-ir.md), [runtime/32](../runtime/32-artifacts-cache.md), [tooling/41](../tooling/41-security-privacy.md)

## 1. Purpose & boundaries

Spellbook turns one goal's typed HIR into a **verified** IR artifact. It owns: the provider-neutral interface, the
synthesis request and its external protocol, the prompt contract, structured output, the retry loop, the verification
pipeline and generated test inputs. It does not
own IR validity (that is [21](21-ir.md) §6), execution semantics ([runtime/30](../runtime/30-execution-vibevm.md)) or
the artifact store and lockfile ([runtime/32](../runtime/32-artifacts-cache.md)).

Principle: the provider proposes, the deterministic pipeline disposes (INV-1, INV-2). A provider is an LLM
(`anthropic`, `ollama`) or any service speaking the external protocol (§3.2, D-42); the pipeline treats every
candidate the same way, whoever wrote it.

## 2. When synthesis happens

| Goal kind (20 §3 phase 6) | What is synthesized | LLM call? |
|---|---|---|
| `leaf` | the whole `body` | yes, on cache miss |
| `composite` | the tail `body` over inputs + call bindings (D-5) | yes, on cache miss |
| `wired` (D-4) | nothing — compiler IR | never |

**R-SYNTH-01** Goals are built in post-order of the goal DAG: a composite goal is synthesized only after every child
has an accepted artifact, because verification executes the real children (§6). Synthesis runs one goal at a time;
goals the post-order leaves unordered go in source order (20 §3), so the `max_calls_per_build` cutoff, replay and the
synth log are the same on every run (D-93).
*Future:* goals on the same DAG level synthesized concurrently, each given a call slot by that same order before any
request starts, so the cap cutoff and replay stay deterministic.
**R-SYNTH-02** Lookup order before any provider call: (1) `velme.lock` entry whose `contract_key` matches (runtime/32 §5), (2) artifact
store by `synthesis_key` (D-11, runtime/32 §2), after the identity step (R-SYNTH-25), (3) provider. A hit at (1)
makes no provider contact; a hit at (2) makes no provider call (R-SYNTH-21).
Between (1) and (2), a goal whose entry is stale only because examples or checks were added is verified with its locked
implementation (runtime/32 R-ART-31, D-386). If that passes, the goal is settled with no provider contact and is not a
lock miss (R-SYNTH-24, R-SYNTH-25, R-SYNTH-26).
`velme-runtime` performs this lookup and calls into `velme-synth` only for goals that reach (3) (D-54); `velme-synth`
itself owns nothing about the lock or store.
**R-SYNTH-03** `--locked` and `--offline` never construct a provider (20 R-CMP-19). A goal that would need synthesis
fails with `VL0702 LockStale` (`--locked`) or `VL0404 ProviderUnavailable` (`--offline`).

## 3. Provider interface (D-13, D-14, D-41, D-42, INV-7)

### 3.1 Trait and providers

```rust
#[async_trait]
pub trait SynthProvider: Send + Sync {
    fn id(&self) -> &str;                    // "anthropic" | "ollama" | "external" | "replay" | "scripted"
    fn model(&self) -> &str;                 // model id (or model+retry_model, R-SYNTH-39), Ollama digest or external <backend>@<backend_version> → manifest model_version
    fn input_version(&self) -> &str;         // prompt_version + request options (LLM providers, R-SYNTH-40) or the external `input_version` (R-SYNTH-40)
    async fn complete(&self, request: &SynthRequest, limits: &SynthLimits)
        -> Result<SynthReply, ProviderError>;
}

pub struct SynthRequest { pub request_version: String, pub ir_version: String, pub builtins_version: String,
                          pub task: TaskKind, pub goal: String,
                          pub signature: Signature, pub types: Vec<RecordType>,
                          pub domains: BTreeMap<String, Domain>,             // the IR goal's table (R-IR-24, D-166)
                          pub declarations: BTreeMap<String, String>,        // name -> declaration source (R-SYNTH-61)
                          pub locals: Vec<LocalBinding>,
                          pub plan: String, pub checks: Vec<CheckItem>, pub examples: Vec<Example>,
                          pub budget: Budget, pub builtins: Vec<BuiltinSig>,
                          pub attempts: Vec<AttemptFeedback>,                // earlier replies + diagnostics (§5)
                          pub output_schema: serde_json::Value,              // that format's reply schema: goal body or question (R-SYNTH-10, §3.2)
                          pub reply_format: Option<ReplyFormat> }            // external only, absent for ir-json (§3.2, D-156)
pub struct SynthReply  { pub reply_json: String, pub usage: Usage, pub latency: Duration }
pub enum  ProviderError { NotConfigured, ModelMissing(String), KeyRejected, TokenRejected,
                          Rejected { status: Option<u16>, message: String },     // R-SYNTH-07, D-150: a 4xx no other variant names
                          Unavailable(String), RateLimited { retry_after: Option<Duration> },
                          Refused(String), Timeout, Malformed(String),
                          FormatUnsupported { backend: String, offered: Vec<String>, asked: String }, // R-SYNTH-26, D-156
                          BackendFailed { reason: String, body: String },        // R-SYNTH-28: body = cleaned last 4 KiB of the reply
                          Pending(String), File { path: String, reason: String }, // R-SYNTH-43
                          Internal(String) }
```

`SynthRequest` is the structured form of the §4 table. LLM providers render it into a prompt with the versioned
template (§4); the `external` provider sends it as JSON (§3.2); `replay` and `scripted` ignore it except for keying.
`ir_version` and `builtins_version` are the versions the candidate must be written against (D-97).

**R-SYNTH-04** The trait and its types are plain Rust + `serde_json`. Vendor SDK/HTTP types never appear in a
signature; each provider is a module in `velme-synth` behind a Cargo feature (`provider-anthropic`).
**R-SYNTH-05** Providers:

| Provider | Use | Behaviour |
|---|---|---|
| `anthropic` | hosted LLM (D-14) | Messages API, no `temperature` sent (D-150); output through two tools, `write_goal` (input: `{"body": <expression>}`, D-103, or `{"body": string}` in `notation`, R-SYNTH-55) and `ask_question` (input: the question object), with `tool_choice` `auto` and a system prompt telling the model to call exactly one (R-SYNTH-44) |
| `ollama` | local LLM (D-41) | Ollama chat API at the configured URL, `format` set to the reply JSON Schema (R-SYNTH-10; `{"body": string}` or the question object in `notation`), temperature 0, no streaming; no API key |
| `external` | human- or tool-written goal bodies (D-42) | speaks the §3.2 protocol over HTTP and JSON to a standalone service the user starts, at the URL the user configures (D-101); Velme starts no process |
| `paste` | manual exchange (D-256) | one notation body per submitted reply, with screened retries (R-SYNTH-87) |
| `replay` | integration tests, golden builds, CI | reads `<replay_dir>/b3-<hex>.json`, named from the synthesis key as store files are (R-SYNTH-43); missing fixture → `VL0404` naming the key; `VELME_SYNTH_RECORD=1` with a live provider writes fixtures |
| `scripted` | unit tests of the retry loop and pipeline | a queue of replies/errors: in memory from library tests, or from the script file in `VELME_SYNTH_SCRIPT` in a `velme-cli` built with the `test-provider` feature, never in release builds (`tooling/40` §5.2) |

**R-SYNTH-06** Live-provider runs are never part of the default gate (D-13). In v0.1 they are a manual CLI run at the
MVP gate (`delivery/51` §2, D-148); `VELME_LIVE_LLM=1` is reserved for live-provider tests after v0.1.
**R-SYNTH-43** Replay fixtures (D-94). `<replay_dir>/replay.json` holds `provider`, `model_version` and
`input_version` of the recorded build, its `call_forms` and `effects` Boolean support flags (when absent each is true unless `provider` is `external`, D-203), for an `external` backend its `ir_versions` (the versions Velme supports among those announced, in ascending order, counting `0.4` as implicit per §3.2, so `["0.4","0.5"]` when `0.5` was announced and omitted for `0.4` alone, D-411), and for `external` its `backend` name (`runtime/32` R-ART-21), its `reply_format`
(which `record` always records, every format including `notation`; an absent one written before `0.2.0-alpha.1` means `ir-json`, D-169),
and, when it isn't the default, its `retry_history` (R-SYNTH-36, R-SYNTH-37), which change the bytes of the requests the fixtures are
keyed on and how the recorded replies are read; `replay` reports them from the identity step (R-SYNTH-25), and a build
replaying uses the recorded `retry_history` and `reply_format` over its own, so the replayed
build computes the same keys and writes byte-identical manifests. An LLM notation recording whose grammar marker
differs from the current grammar is refused before lowering with the existing re-record help; an absent marker
means grammar `2`, the only grammar recorded without one (D-209). Every provider except `external` follows this
notation guard. A compatible recording keeps its recorded prompt, envelope and retry recipe identity (D-208).
The canonical request hash must still match: a hint or feedback edit requires re-recording fixtures with changed
retry requests; a reply-schema edit can require re-recording from the first attempt. A replay reproduces the artifacts, lock, manifests
and diagnostic codes of the recorded build; the detail and notes of a provider failure may be less specific than the
recorded run's, since fixtures keep only the error variant and no provider prose. `replay.json` and the fixtures are read
bounded and never through a link (`runtime/32` R-ART-10), and written whole through a temporary file, refusing a link
or a non-regular file in the way, with `VL0901` (R-ART-09). `b3-<hex>.json`, named from the synthesis key as store files are, holds one entry per exchange
of that goal, in order: `request`, the BLAKE3 of the canonical JSON (21 R-IR-21) of the `SynthRequest` sent; then
either `reply`, the reply JSON, or `error`, the `ProviderError` variant (`refused`, `malformed`, `backend_failed`,
`pending`; `pending` with its R-SYNTH-41-cleaned text); and `usage`. No prompt body, header or key is stored, so plan
text never lands in a fixture. On replay, an entry whose `request` differs from the hash of the request being sent,
or a request after the last entry, is `VL0404` naming the key and the attempt, with the help "re-record the fixture
with `VELME_SYNTH_RECORD=1`".
The recorder (`VELME_SYNTH_RECORD=1` with a live provider) writes every exchange that reached the provider's reply —
candidates that failed validation, questions, pending and refused replies included; transport retries are not exchanges,
and neither is a request the provider rejects (`Rejected`, like `KeyRejected` and `NotConfigured`), so its goal replays
as the missing-entry `VL0404` — as canonical JSON, overwrites the goal's whole fixture file each time it synthesizes that
goal, and writes `replay.json`.
**R-SYNTH-44** `anthropic` sends `tool_choice: {"type": "auto"}` and a system prompt telling the model to answer only
by calling exactly one of `write_goal` and `ask_question`, once, and write no text before or after the call (D-150, D-169), since current models reject a forced `tool_choice` and a
`temperature` (D-150); the tool's input is the reply (R-SYNTH-10; `write_goal` takes the body in the requested
`reply_format`, R-SYNTH-36, §4.2), text blocks beside the one tool call are ignored, and
a reply with no tool call, both tools or anything else is `Malformed`. In a retry, each carried reply that is a JSON
object goes back as the `tool_use` block it was (`ask_question` for a question object, else `write_goal`), and the user
turn after it starts with the matching `tool_result` block holding the feedback; a carried reply that isn't one stays a
text turn, and so does its feedback (R-SYNTH-11, D-150). Tests reach a
mock server through a base URL set only by the test-only constructor in `velme-test-support`, never by a config key
or environment variable (D-98). The system text, request-independent tool definitions and schemas,
`tool_choice` and resolved `max_tokens` are part of `input_version`, never `contract_key` (R-SYNTH-40, D-208).
`prompt_cache` may send `cache_control`, which affects caching, not the model-visible recipe, and is not keyed (D-209).
**R-SYNTH-07** `ProviderError` mapping: `NotConfigured` → `VL0405`; `KeyRejected` (the API answered 401 or 403 to a key
that is set) → `VL0405` worded "the API key was rejected" (`reference/90`); `TokenRejected` (an `external` service
answered 401 or 403) → `VL0405` worded "the external backend rejected the token", with a hint naming `VELME_EXTERNAL_TOKEN`; `File` (a replay file that is a link, is
not a regular file, is too large or can't be read or written) → `VL0901`; `Unavailable`/`Timeout`/`RateLimited` after
transport retries → `VL0404`; `Refused`/`Malformed` count as a failed attempt (§5) with `VL0401`, in Velme's own
wording, never the provider's text (R-SYNTH-22, D-93); a `Malformed` reason is one id of a closed list, each with
Velme's own words: `too-large` (the response passed the size limit), `response-not-json` (the response wasn't JSON,
nested too deeply or repeated a key), `cut-off` (`anthropic` `max_tokens`, `ollama` `length`), `not-one-tool` (no tool
call, or more than one), `unknown-tool` (a tool other than the two, or an input that isn't an object), `no-message` (an
`ollama` response without one), `reply-not-json` (the tool input or `ollama` reply wasn't JSON, nested too deeply or
repeated a key), `reply-not-object` (an `ollama` reply that isn't an object). The reason stays the attempt's detail
through the retry turn, the learner's `VL0403` message and the log's `cause` (R-SYNTH-23), never collapsed to a generic
message (D-153), but all `Malformed` attempts share one cause whatever their reasons (R-SYNTH-31, so `stop_on_repeat`,
R-SYNTH-37): a fixture keeps only the variant (R-SYNTH-43), so a replayed `Malformed` has no reason and must still stop
where the live build stopped; `Rejected` (`anthropic` or `ollama` answered a generation
request, `/v1/messages` or `/api/chat`, with a `4xx` that provider maps to no other variant: for `anthropic` any but
401/403 `KeyRejected`, 404 `NotConfigured`, 408 and 429; for `ollama`, which sends no key, any but 404 `ModelMissing`,
408 and 429, so a 401 or 403 from a proxy in front of it is `Rejected`; a `4xx` to Ollama's `/api/tags` stays
`Unavailable`) → `VL0405` worded "the provider rejected the request (HTTP {status})", not retried, with the API's own
error message (`error.message` of Anthropic's error envelope, `error` of Ollama's) as a quoted note, the key taken out,
its control and format (`Cf`) characters other than bidi controls made spaces, bidi controls kept and escaped when
shown (R-CLI-17, D-108), and bounded as `BackendFailed`'s reason is (R-SYNTH-33), and no note when the body has none: the one provider error text a
diagnostic shows besides `external`'s (a question, R-SYNTH-33, is shown too) (D-150); `BackendFailed` and `FormatUnsupported` (R-SYNTH-26) → `VL0406`, not retried; `Pending` → `VL0408`,
not retried (R-SYNTH-41); `Internal` (a Velme bug, such as a request with no hash) → `VL0607`, not retried.
**R-SYNTH-45** After one goal ends with `VL0404`, or with `VL0405` from a call (a rejected key or a model the API
doesn't know; not a `Rejected` request, which may be that goal's alone, D-150) or `VL0901` from a replay file, the build contacts the provider no more: every later goal that reaches
R-SYNTH-02 step 3 ends with the same code without a request (D-93). A build whose store answers a goal needs no key:
the Anthropic provider is built without one, its identity step contacts nothing, and only a request ends with `VL0405`.
**R-SYNTH-24** `ollama` resolves the configured model's digest from the server's `/api/tags` **on the first lock miss in
a build**, not unconditionally, and reports `<model>@<digest>` as `model()`, with a model name that has no tag
normalized to `<name>:latest` and the digest kept whole, `sha256:` prefix included (D-98); the result is reused for
every store lookup and request in that build (D-57). A tag that now points at different weights therefore changes
`synthesis_key` but never `contract_key` (runtime/32 R-ART-03). A model missing on the server is `NotConfigured`
(`VL0405`, help: `ollama pull <model>`); an unreachable server is `Unavailable` (`VL0404`).
**R-SYNTH-25** The **identity step** is separate from constructing the provider (D-92). It yields the provider id,
`model()` and `input_version()` that `synthesis_key` needs, and runs once, on the first lock miss in a build (R-SYNTH-02
step 1), before the store lookup: `ollama` resolves its digest (R-SYNTH-24), `external` sends `describe`
(R-SYNTH-26), `replay` reads `replay.json` (R-SYNTH-43), and `anthropic`, `paste` and `scripted` contact nothing. The provider
that makes requests is constructed only when a goal also misses the store (step 3). An `ollama` server or an
`external` service is therefore never contacted for a fully cached build — one where every goal is fresh in the lock
(D-57). Under `--offline` the identity step does not run at all: no provider is asked for anything, so a goal that isn't
fresh in the lock and isn't settled by a recheck (runtime/32 R-ART-31) is `VL0404` and the store is not consulted (`tooling/40` R-CLI-05, D-106).

**R-SYNTH-87** Manual paste (D-256, D-298). The shared provider identifies as `paste/manual` with its own
recipe under R-SYNTH-25. Render one goal using the shared notation grammar and task. The output contract
and full schema offer only a body. Paste instructions, retry text and body schema belong to the recipe
(R-SYNTH-40). Accept one complete §4.2
JSON object with only a string `body`, bare or in one triple-backtick fence (unlabelled, json, notation or velme)
with optional prose. Fence delimiters occupy their own lines. Reject ambiguous framing, questions, batches
and extra candidates as malformed replies. Outside a fence reject braces, square brackets, question marks,
triple backticks and the words “question” and “batch” (ASCII case-insensitive).
Run ordinary notation lowering, validation and verification before publication. In place of R-SYNTH-11's
conversation, repeat the same task with only the latest screened diagnostic codes and optional line and column
(up to 16). Never include previous replies, protected cache candidates, diagnostic messages or quotes.
Under R-SYNTH-23 count and log each submitted reply once, never the prompt, reply text or a pending poll.
Measure the received bytes before extraction, including prose and fences. Extraction failures log `malformed`.
For each notation or validator rule failure the continuation carries its line and column when known. It carries
no reply text or digest of that text. On resume count every earlier cause in order for R-SYNTH-31 and R-SYNTH-37.
For causes seen only before suspension, report the screened rule, check, example or failure token in place of
prior input and value details.
Treat stateless continuation history as untrusted. Check prior terminal outcomes in dependency order after lock,
store and eligibility checks. Accept only registered codes applicable to the rejection, canonical positive u32
locations within the reply bound, and R-SYNTH-23 causes consistent with the goal and attempt count. Recompute
cause identities where source permits and run-cap state from rejected cache entries and submitted attempts.
A public checksum cannot authenticate plausible history, dynamic effect-call digests or caller-chosen numbers.
Screening prevents automatic disclosure of earlier replies and fixtures. It gives history no verification or
publication authority (D-298, R-CLI-38).

### 3.2 External backend protocol (D-42, D-101)

The `external` provider lets a person or any tool supply the implementation instead of an LLM. The backend is a
standalone service that the user starts; Velme starts no process. Velme sends HTTP requests with JSON bodies to the
service's base URL (`tooling/40` R-CLI-13) and reads one JSON document from each response. The request body follows the
committed `velme-synth-request` JSON Schema, generated from the Rust types like the IR schema (21 R-IR-20).

| Endpoint | Velme sends | Backend replies |
|---|---|---|
| `GET /v2/describe` | no body | `{"backend": "<name>", "backend_version": "<version>"}`, and optionally `"reply_formats": ["<name>", ...]` (R-SYNTH-26) `"effects": true` and `"call_forms": true` (R-SYNTH-61), and `"ir_versions": ["<version>", ...]` (D-411) |
| `POST /v2/synthesize` | the canonical `SynthRequest` as the body (`Content-Type: application/json`) | `{"body": <expression>}` (a string in `notation`, R-SYNTH-36), `{"question": "<text>"}`, `{"pending": "<text>"}` or `{"error": "<reason>"}` |

When `reply_format` (R-SYNTH-36) is not `ir-json`, the request holds one more member, `"reply_format": "<name>"`, and the backend
answers in that format; with `ir-json` the member is left out, so the
request is the same bytes as without the option (D-156, D-169). `output_schema` is that format's reply schema, so a `notation`
request does not carry the IR schema: its body is a string, or a question. Within
`request_version` `0.2` Velme adds only optional members, absent by default and sent only to a backend that advertises
support for them (`reply_formats` is how a backend does it for `reply_format`), so a backend written against the first
`0.2` keeps working. The endpoints are relative to the base URL, so a service may live under a path prefix. A service may add fields to its
replies (unknown keys are ignored, as in `describe`); a change that isn't compatible with this protocol goes to the next endpoint major version. `SynthRequest` carries its own
`request_version` (`"0.2"`); the `/v2/` prefix versions the endpoints.
A request with `ir_version` `0.4` may carry every type, builtin and operation of the untagged IR/builtins 0.4
(D-232, D-244). `request_version` stays `0.2`. For external `ir-json` requests, `input_version` also stays `0.2`.
A `velme/0.6` goal's request has `ir_version` `0.5` (R-IR-40), which a backend advertises with `0.5` in `describe`'s
`ir_versions`; absent, the member means `["0.4"]`. A `0.6` goal sent to a backend without it is refused with `VL0406`
before any `synthesize` request: "The backend `X` couldn't build `Goal`: it doesn't read IR `0.5`, which `velme/0.6`
goals use.", help "use a backend whose `describe` lists `\"0.5\"` in `ir_versions`". A goal of an older language is
sent whatever the list holds (D-411). Replay records the versions Velme supports among those announced in ascending
order, with `0.4` implicit for every backend and `0.5` included only when announced. Unknown versions and
duplicates are dropped. The member is omitted for `0.4` alone (R-SYNTH-43).

**R-SYNTH-26** `describe` runs once, on the first lock miss in a build (D-57), and is skipped entirely for a fully
cached build; its `reply_formats`, when present, is a list of reply-format names (R-SYNTH-36) the backend answers in, and
when absent means `["ir-json"]`; a name Velme doesn't know is ignored, a `reply_formats` that is not a list of strings is `VL0406`,
and the list is part of neither the identity nor any key. Its `effects` and `call_forms` (R-SYNTH-61), when present, are
each `true` or `false`; any other value, `null` included, is `VL0406`, and absent is `false`; like the list, neither
enters the identity or any key. Its `ir_versions`, when present, is a list of strings, anything else is `VL0406`; a
version Velme doesn't know is ignored, and it too enters no identity or key (D-411). When `[synthesis] reply_format` is not `ir-json` and the list
lacks it, `describe` ends the goal with `VL0406` before any `synthesize` request: when unset (the default is `notation`, D-169), "The backend `X` couldn't build `Goal`: it answers
only in `ir-json`.", help "set `reply_format = "ir-json"` in `[synthesis]`, or use a backend that lists it"; when set explicitly, "The backend `X` couldn't build `Goal`: it answers
only in `ir-json`, and velme.toml asks for `reply_format = "notation"`." (or the set format), help "set `reply_format = \"ir-json\"` in `[synthesis]`, or use a backend
that lists it" (`VL0406`, not `VL0902`: the settings are valid, it is the backend that cannot do what they ask). Velme never
falls back to another format (D-156). Its `model()` is `<backend>@<backend_version>` (as Ollama's is `<model>@<digest>`) and enters `synthesis_key`, so a new
backend or version is a cache miss but never makes a lock stale (runtime/32 R-ART-03). `backend` and `backend_version` must each be 1..=128 Unicode scalar
values after whitespace runs collapse to one space, and must hold no control character, Unicode format (`Cf`) character
or bidi control (D-47): those are refused, not cleaned away. Any other key of the reply is ignored, so services may add fields; a `describe` that
fails in any R-SYNTH-28 way or breaks this is `VL0406` (D-98).
**R-SYNTH-27** A `synthesize` reply's `body` is handled exactly like an LLM reply, in the request's `reply_format` (a `notation` body is lowered, and one that is not a string is a failed attempt with `VL0401`, R-SYNTH-36; D-156): Velme completes it into an IR goal
(R-SYNTH-10), then full validation (21 §6) and verification (§6). The backend gets no trust the LLM doesn't get (INV-1). A `question` reply follows
R-SYNTH-32..33, as an LLM's does.
**R-SYNTH-28** Transport uses the same HTTP client and transport retries as `ollama` (R-SYNTH-12, D-101). A refused
connection, a DNS failure or a timeout is `Unavailable` or `Timeout` → `VL0404` after those retries, and the build then
contacts the provider no more (R-SYNTH-45); so does a body that stalls after its headers. A `429` is `RateLimited` → `VL0404` and a `408` is retried like a `5xx` (then `VL0406` if it persists). A `401` or `403` is `TokenRejected` → `VL0405` (R-SYNTH-07), not retried: "rejected the token" when a token was sent, "wants a token" (hint: set `VELME_EXTERNAL_TOKEN`) when none was.
A `5xx` after the retries, any other non-2xx status (a redirect included: redirects are never followed), a body above
2 MiB, a body that is not one JSON document, a reply that does not hold exactly one of the four kinds above (any other key is ignored), a reply whose `body` holds the
bearer token ("the reply contains your token"), or an `{"error"}` reply is `BackendFailed` → `VL0406` naming the goal and backend, with the last 4 KiB of the response body in the notes,
cleaned and escaped like any untrusted text (T-13). Proxies and TLS: for a host that isn't loopback, the client honours
`ALL_PROXY`, `HTTPS_PROXY` and `HTTP_PROXY` from the environment through a CONNECT tunnel; a loopback host is never
proxied. TLS trusts only the bundled `webpki-roots`, so a TLS-inspecting proxy or a private CA fails with `VL0404`; a
user-level `external_ca_file` setting (`tooling/40` §5.1, D-105) adds one PEM file of roots to the bundled ones, for `external` only. `external_timeout_secs`, a user-level setting with a default of 30 s, bounds each request, `describe` included.
Nothing is written to the store or the lock (D-98).
**R-SYNTH-29** The base URL is a `https` URL, or a plain `http` URL whose host is `localhost`, in 127.0.0.0/8, or `[::1]`; every other host needs `https`. `localhost`
connects to 127.0.0.1 or `::1` without asking DNS, so a resolver can't send it elsewhere. The URL's path holds only RFC 3986
`pchar`s and `/`. Any other scheme, user information (`user:pass@`) in the URL, or a URL that
does not parse is `VL0902` before any contact. The URL comes only from the `--external-url` flag, `VELME_EXTERNAL_URL` or
the user-level config, never from the project's `velme.toml` (`tooling/40` R-CLI-13, `tooling/41` T-10). An optional
bearer token from `VELME_EXTERNAL_TOKEN` is sent as `Authorization: Bearer <token>` to that URL and nowhere else, and is
never logged, echoed or recorded (`tooling/41` R-SEC-13); a token that is shorter than 16 characters or contains
whitespace, a control character or a non-ASCII character is an error (`VL0405`, unusable token), not left out (leading
and trailing whitespace is trimmed). The token is taken out of the message texts the service sends (the body before the
4 KiB tail is cut, `error`, `question` and `pending` texts, the `describe` name and version) before they are kept or shown;
a `body` is never rewritten, and one that holds the token, plain or JSON-escaped, is refused (D-102). The service runs outside Velme's sandbox and with whatever authority its owner gave it.
**R-SYNTH-30** `max_retries` defaults to 0 for `external`, since a deterministic backend returns the same reply
again. When raised, each retry request carries the earlier replies and their diagnostics in `attempts`, as an LLM's
retry turn does (R-SYNTH-11).
**R-SYNTH-41** A `{"pending": "<text>"}` reply means the request is queued for a person or tool and has no answer
yet (D-45). It is `Pending` → `VL0408` for that goal at once, with no retry even when `max_retries` > 0. Other goals
continue. Nothing is written to the store or the lock or cached, so the next build sends the request again. The text
is untrusted and cleaned as in R-SYNTH-33; an empty or over-long text is `BackendFailed` (`VL0406`). It is shown only
as a note, quoted and labelled as the backend's, and as a plain string in `--json`. If an earlier attempt of the same
goal failed in this build, a note gives that attempt's primary diagnostic (R-SYNTH-31). Only `external` replies this
way; the LLM reply schema never includes it (R-SYNTH-10).

*Informative:* a queue backend stores answers under a hash of the `request` document. An edited goal sends a
different request, so an answer is never reused for a goal it wasn't written for.

**R-SYNTH-42** When a goal ends with no artifact, for any reason (`VL0403`..`VL0409`, a `VL06xx` such as `VL0603`
from R-SYNTH-14, or `VL0607`), none of its ancestors is synthesized (D-56, D-93): each ancestor ends instead with `VL0409 SynthesisBlocked`, "`{goal}` wasn't built
because `{child}` {reason}.", with the child's failure code as a note. `VL04xx` exits with status 2 as before
(`tooling/40`).

## 4. Prompt contract

The prompt is rendered from `SynthRequest` (§3) with versioned templates in `crates/velme-synth/prompts/`, one file
per task kind (`leaf`, `composite`), each holding its retry-turn text too. `prompt_version` covers shared rendering
code and text: template ids and bytes, schema summary lines (R-SYNTH-35), examples, operators and domain and effect
rules. First-turn rendering logic (fields, locals, types and the notation splice) uses a bumpable `prompt-N` id;
retry assembly, provider turn-to-message mapping, quoting and rule selection use `RECIPE_ID`. A coupled offline
golden requires an identity change when its rendered probe requests change (D-209).
The notation's `notation.txt` is an option member, so an edit to it re-keys only `notation` builds (§4.2, D-157).
`input_version` resolves that shared identity with the provider's own envelope and generation settings, retry-turn
construction and hints (R-SYNTH-40, D-208). Editing any of these changes `synthesis_key` and never `contract_key`,
so a recipe correction never makes a current lock stale (D-26). Both LLM providers share the templates. The table
below is also the content of `SynthRequest`; the external protocol (§3.2) sends the same fields as structured JSON.

| Section | Contents | From |
|---|---|---|
| Header | `prompt_version`, `ir_version`, `builtins_version` | constants |
| Output contract | "return `{"body": <expression>}`, the goal's body as one IR expression node, which is all Velme asks for (D-103); use only listed builtins; only if the plan leaves open a choice that changes the result, return `{"question": …}` instead" + the reply schema or its summary (R-SYNTH-35). In `notation` the body is the notation text (§4.2). The contract names the reply's content, never how it is delivered: no "reply with JSON", no "call a tool", which the provider's own request says (R-SYNTH-44, `ollama`'s `format`) | `velme-ir` / `velme-synth` |
| Rules and worked example | in the reply's format (in `notation`, the §4.2 forms in place of nodes): one line each: an input is read with an `input` node, a record's field with a `field` node and never a dotted name, `local` only for a `let` name, a lambda's or local function's parameter, or a call result when Locals are listed; checks and examples describe the result and are never the body, and `result` is not a name the body can read. Arithmetic and comparison are `binary` ops and never builtins, and the `unary` ops are listed too (both from the IR schema). Then three fixed worked examples, for a made-up goal that no example of the repository uses, each a valid body and together showing a `builtin` call, a top-level `binary` node and a lambda's `local` (D-104) | template |
| Allowed builtins | name + signature of each catalog entry | `velme-builtins` |
| Goal | task kind (`leaf` / `composite-tail`) and signature `Name(params) -> Output` | HIR |
| Types | every reachable record type with fields and every full domain declaration, using declaration source text with comments stripped (as Checks, D-104); types reach as the contract key does (R-ART-26), so a record only a domain condition's constructor names is shown too; render a record domain once in declaration form (R-SYNTH-60, D-166) | HIR/source spans |
| Effects | only for a goal that declares effects: under `ir-json` the `effect` node's summary line, then its operations with their signatures and two rule lines (R-SYNTH-68) | request `effect_operations` (D-199) |
| Locals | composite only, in source order: each call binding `name: Type = Child(args)` — child **signatures** only, never child IR. A `for` binding renders as `reports: List<Report> = for c in cities: CityReport(c)`; a gate block renders where it stands as its condition lines (`when …:`, `otherwise:`), each arm's bindings beneath, each name typed by its join (`T?` without `otherwise`) (R-SYNTH-61, D-190, D-193) | HIR (D-5, D-11) |
| Plan | normalized plan text (D-21), fenced and labelled as untrusted user description (§9) | HIR |
| Checks | the source text of each check, and nothing else: its lowered form reads like a body and models copy it (D-104). The `SynthRequest` still carries the lowered form for `external` (§3.2) | HIR |
| Examples | the first `max_prompt_examples` `examples:` items in source order, with literal values and their `given` stubs, each stub value cut at 1 KiB (R-SYNTH-38, R-SYNTH-74) | HIR (D-7) |
| Budget | effective budget (runtime/30 §7) | HIR + system caps |

**R-SYNTH-08** The prompt contains nothing outside this table: no file paths, no other goals' plans, no environment,
no user identity, and no value from a real effect (tooling/41 R-SEC-08): build and test perform none (R-SYNTH-74),
and `given` stubs are author text; generated draws are synthetic (D-203). Paste adds only the fixed body instruction and
screened retry suffix of R-SYNTH-87. Anthropic adds a fixed system prompt asking for one tool call
(R-SYNTH-44), which holds nothing from the request and, like the tool descriptions, enters the provider envelope
identity (R-SYNTH-40, D-208; revises D-150).
**R-SYNTH-09** Output is constrained to the reply schema (a `{"body"}` object over the IR expression schema, or in `notation` a `{"body"}` object whose `body` is a string, §4.2; or a question object, R-SYNTH-10) where
the provider supports it; Velme still runs its own full validator on every reply — a provider's schema
guarantee is never trusted.
**R-SYNTH-10** For paste, first extract the single notation object under R-SYNTH-87. Only that object
enters the rules below and paste never offers a question. The reply is one object `{"body": <expression>}`, `body` being one IR expression node (`compiler/21` §3), or one
question object `{"question": "<text>"}` (R-SYNTH-32). In `notation` it is `{"body": "<notation>"}`, a string that §4.2 lowers to one expression node
before anything below applies. Only `body` is read from it, and Velme writes the rest of the
IR goal itself from the request: `ir_version` and `builtins_version` (§3.1), `goal`, `inputs` and `output` from the
signature, `effects` from the signature (R-IR-27), `domains` from the request, which is the compiler's table (R-IR-24, D-166), and `types` from the request's `types`, which are exactly the record types R-IR-01 reaches (`compiler/21`
D-84); `calls` is left out and the compiler's are joined in (R-IR-02). The assembled goal then passes the full validator
(`compiler/21` §6), so every rule that judges a body still judges it, and no reply can differ from its goal's signature
(D-103). Any prose, markdown fence, partial JSON, a reply with no `body`, one holding both a `body` and a `question`
(neither wins) or another shape is a failed attempt with `VL0401`, as is a number in the `body` that canonical JSON can't hold, or in `notation` a `body` that is not a string; a `body` that is not an expression, or repeats a key, fails at validation stage 1, at a JSON path under `/body`. The reply schema and
the summary of R-SYNTH-35 leave out the `call` node, which only the compiler's `calls` may hold (a body reads a call's
result as a `local`).

**R-SYNTH-60** The Types section uses each declaration's source text with comments stripped (D-104), not an
unwritten canonical-source printer. Types reach as the contract key does (R-ART-26): the IR's records (R-IR-01), and
every domain and every record only a domain condition's constructor names, since the model can't read a condition
naming a record it isn't shown (D-166). Render each reachable record domain once, in declaration form, not again as
an underlying record: the request's `domains` names it (R-SYNTH-61), never parsed source. It includes all
closed-set members, bounds, `is whole`, Text length and residual conditions; a record domain includes its fields and
condition. It must not show only the base or only the extracted constraints. A typical declaration costs about
20–25 tokens (about 30–130 per goal); these tokens are uncached prompt input, repeated on every retry, and enter
each request's token estimate. Only when a goal reaches a domain add the prompt rule line:
"declared types are their base in the body"; its text enters `prompt_version` (R-SYNTH-40, D-166).
The model writes base-valued expressions, never Domain type references or a `domains` table. Compiler assembly and
validation apply R-IR-24–25 equally to JSON and notation replies.

**R-SYNTH-61** The external request is version `0.2`, at `/v2/describe` and `/v2/synthesize` under the existing
incompatible-protocol rule (§3.2). It has two required members beside the record `types`, which stay exactly
R-IR-01's records (D-166): `domains`, the IR goal's R-IR-24 table, which the IR assembled from a reply carries
unchanged (R-SYNTH-10), so a backend reads `base(D)` without parsing source; and `declarations`, an object from
declared name to full source declaration with comments stripped, for every declaration R-SYNTH-60's reach adds:
each domain, a record domain once in declaration form, and each record only a domain condition's constructor names.
Both are empty objects when no domain is reached; the committed request schema includes them. Signature hashing
still uses normalized HIR (R-ART-26).
`ir_version` and `builtins_version` follow R-IR-40, including the older `send` selection (D-281). The external `input_version` is `0.2` for `ir-json`,
`0.2+reply_format=notation@<grammar>` for the current notation grammar, and R-SYNTH-40's suffix for other formats.
Old `/v1` backends are not silently used; normal external-backend errors and timeouts still apply. LLM
`input_version` changes with the new Types text and schema through R-SYNTH-40.
From 0.3 the request gains three optional members under `request_version` `0.2`'s optional-member rule (§3.2):
`effects`, the goal's effect set sorted in byte order, omitted when empty; `effect_operations`, the operations of
those capabilities in catalog order (`language/14` §6), each `{"name", "signatures": ["(Text) -> HttpResponse"]}` in
the shape of a `builtins` entry and written as an `effect` node, omitted when the declared capabilities have none
(a pure or `write`-only goal); and a per-example `given`, omitted when the example has none, each stub an object
`{"args": […], "op": "…", "result": …}` in source order as `runtime/32` R-ART-28 hashes it, so a pure goal's request
gains no member (D-199). A backend advertises support for all three with the one `"effects": true` in
`describe`, like `reply_formats`; a goal with effects sent to a backend without it is refused with `VL0406` before any
`synthesize` request, as a reply format the backend lacks is (R-SYNTH-26). `request_version` and `input_version` are
unchanged.
A composite's `for` and gate bindings are carried by two more optional members (D-190): a `LocalBinding` gains
`for: {item, list}`, the loop variable and the list's source path, its `type` then being the bound `List<Out>`; and
the request gains a top-level `gates: [{form, after, arms: [{cond, locals}], otherwise?}]`, `form` being `"when"` or
`"choose"`, `after` the number of `locals` entries before the block in source order (blocks with the same `after`
keep their order in `gates`, D-193), each `cond` the condition's source text with comments stripped (as
`declarations`) and then each run of whitespace outside a Text literal made one space, so a condition written over
several lines is one line, and each `locals` (and `otherwise`) an array of `LocalBinding`s typed by their join. A
gate's bindings appear only there, never in `locals`, so a name is never listed twice. Both are omitted when absent,
so a 0.2-shaped composite's request bytes don't change. The prompt's Locals section renders plain bindings and blocks
interleaved in source order, by `after` (D-193). A backend advertises them with `"call_forms": true` in `describe`,
which covers exactly `for` and `when`/`choose`: a later call form is advertised by its own `describe` member. A goal
with either form sent to a backend without it is refused with `VL0406` before any `synthesize` request, as for
`effects`: "The backend `X` couldn't build `Goal`: it doesn't take <what>.", help "use a backend whose `describe` says
`"<member>": true`", where <what> names what the goal uses ("`when`, `choose` or `for` lines" for either call form, at
the top level or in an arm; `effects` uses the same form with its member). The committed request schema
(`crates/velme-synth/schema/synth-request-0.2.json`) gains them in the slices that add the forms: P4c `gates`, P4d
`for` (AC-SYNTH-84, AC-SYNTH-85). They cost about 15 prompt tokens per `for` line, about 5 more than a plain call line, and per arm line, uncached and
repeated on retries.

**R-SYNTH-68** Effects section (D-173, D-199). A declared `send` adds its six signatures and methods, with
at most one short synthetic example for each. Its reachable types include `HttpResponse` and `HttpHeader`
even when the response is consumed in the body. Only a goal that declares effects gets an **Effects** section, about 25
tokens per operation, rendered from the request's `effect_operations` (R-SYNTH-61): under `ir-json` first the `effect`
node's schema summary line, which is never in the fixed prefix (R-SYNTH-34), then that goal's operations with their
signatures, plus two rule lines, "tests give made-up results of these
types: handle `nothing`, any text and any HTTP status" and "save a file by returning `OutputFile`". The prompt's Types section
includes the `HttpResponse` and `HttpHeader` definitions exactly when the goal reaches them: under R-IR-01 through its
declared effects, its signature or a called goal's signature, or through a domain condition (R-SYNTH-60). From `velme/0.4` a goal declaring `clock` also gets the
`today()` row beside `now_ms()`; a `velme/0.3` goal never does (R-SYNTH-84, D-237). Operations the goal doesn't declare
are never listed, and a pure goal's prompt is unchanged. In the notation, operations are called by name like builtins (R-SYNTH-52).

### 4.1 Token cost (D-44)

The options below live in `[synthesis]` (`tooling/40` §5.1) and apply to the LLM providers only, except `reply_format`, which
`external` takes too (D-156); `external` always gets the full request (§3.2, R-SYNTH-30). None of them changes which IR is accepted: every reply still passes the full
validator and verification (INV-1, INV-2).

**R-SYNTH-34** The template renders the sections in the order of the §4 table. Header, output contract and allowed
builtins are the same for every goal and attempt with the same options, so they form a fixed prefix. With
`prompt_cache = true` (default) `anthropic` marks the end of that prefix as a cache breakpoint; a prefix below the
model's minimum cacheable length is simply sent uncached. Caching changes price, never the reply, so it does not enter
any key.
**R-SYNTH-35** `schema_in_prompt = "summary"` (default) puts one generated line per IR expression node kind and the question
object into the output contract and sends the reply schema only through the provider's constraint (R-SYNTH-05,
R-SYNTH-09); `"full"` also puts the whole schema in the prompt, for models that follow it better when they can read it.
In `notation` the output contract carries the notation's lines (§4.2) in place of the node lines, and the reply schema
is the small `{"body": string}` one.
**R-SYNTH-36** `reply_format = "notation"` (default, D-169) asks for the body as notation text and lowers it to IR (§4.2). `"ir-json"`
asks for canonical IR JSON, `{"body": …}`. There is no other value: `"compact"` was removed in `0.2` (D-170) and is an unknown
value (`VL0902`). Retry turns carry each earlier reply exactly as it was received, never rewritten from the lowered IR.
An `external` backend is asked for the format the same way: the request names it
unless it is `ir-json` (§3.2) and the reply is read by the same code (D-156, D-169).
**R-SYNTH-37** `retry_history = "latest"` (default): a retry turn carries only the latest failed reply plus the primary
diagnostic (R-SYNTH-31) of every earlier attempt, so later attempts cost about as much as the second. `"all"` carries
every earlier reply, as R-SYNTH-11 describes. With `stop_on_repeat = true` (default), the loop stops when two attempts
in a row share a cause (R-SYNTH-31) and, for a notation or validator rule, point to the same place. A place is the
line and column in the body, or the validator path when there is no position. Compare by cause alone when
a place is unavailable, including on resuming an older continuation. The goal fails with `VL0403` at once, or
`VL0611` if every completed candidate crossed the whole-run cap (D-261).
**R-SYNTH-38** `max_prompt_examples` (default 8, 0..=64) bounds the examples sent. Every example still runs locally
(§6); a candidate that fails one left out gets it, with its values, in the next retry turn except for
paste, which never carries omitted examples or their values into retries (R-SYNTH-87). An example's `given`
results are shown up to 1024 bytes on a UTF-8 character boundary, then `…`. Each example shows at most 16 stub
lines or 4096 rendered bytes, whichever comes first, then `… and N more given`; arguments are never cut
(R-SYNTH-74, D-203).
**R-SYNTH-39** `retry_model` (optional) is the model used for retries; attempt 0 uses `model`. When set, `model()` is
`<model>+<retry_model>` (Ollama: each with its digest), so the pair enters `synthesis_key` (runtime/32 §2).
**R-SYNTH-40** Goals on catalog 0.5 resolve a per-goal recipe that includes the outbound prompt and fixture
feedback policy. Other pre-0.6 goals retain the existing recipe bytes and identities (D-281). Under `velme/0.6` only use R-SYNTH-92, retaining outbound controls for `send`. For LLM providers, `input_version` resolves `prompt_version` with BLAKE3 identities of
`schema_in_prompt`, `reply_format`, `retry_history`, `max_prompt_examples`, and the provider's own envelope: system
text if sent, tool definitions as sent (their request-independent descriptions and schema templates), reply schema,
resolved `max_output_tokens` (a user ceiling that lowers it re-keys `synthesis_key`; locks use `contract_key` and are unaffected), `tool_choice` and any sampling, thinking or effort setting sent. It also covers fixed
retry-turn text and construction, including synthesis-owned feedback format strings, enumerated reply-problem
clauses and hint tables. These are hashed as values, never as Rust source; `RECIPE_ID` covers construction logic
(D-209). IR JSON-specific hints enter only `ir-json` recipes; notation rejection and validator hints, including the builtin
map, enter only `notation` recipes. Record-field hints used by both formats enter both recipes. With `reply_format = "notation"` it includes the notation grammar version and the hash of
`notation.txt` too (R-SYNTH-55); the resolved LLM identity ends with `+reply_format=notation@<grammar version>` so
replay can check the grammar without replacing the recorded recipe (R-SYNTH-43). Only the policy that provider
sends enters its envelope identity. A recipe change changes `synthesis_key` and never `contract_key`, so it never
re-synthesizes a locked goal (D-26, D-208). Validator, checker and interpreter diagnostic wording enters feedback
verbatim and is versioned by compiler MAJOR.MINOR, outside `input_version`; a patch editing it is noted in
`CHANGELOG.md` (D-209). For `external`, `input_version` remains `request_version`, followed by
`+reply_format=<name>@<format version>` when the format is not `ir-json` (D-156). The format version of `notation`
is its grammar version (R-SYNTH-55); changing it re-keys every build that asks for the format. External feedback
content remains outside that provider's identity (D-209).

### 4.2 Reply notation (D-152, D-169)

With `reply_format = "notation"` the model writes the goal's body as text in a small Python-shaped notation,
`{"body": "<notation>"}`, and `velme-synth` lowers it to one IR expression (`compiler/21` §3) before the unchanged
validator, which judges it like any other body (INV-1). The notation is defined only by the tables below, never by
Python's semantics: a form with no row is rejected, and a form with a row means that row's IR. So numbers are exact
decimals (R-TYP-08), `/` is Velme's division (D-36), `round` rounds ties away from zero (AC-BLT-04), and the prompt's
notation lines say so. An `external` backend may be asked for it too (§3.2, D-156). Artifacts, the lock,
fingerprints and `--emit ir` keep canonical IR, and only the manual paste prompt shows the notation to a user (R-SYNTH-87).

**R-SYNTH-50** Text. The body is at most 64 KiB of UTF-8, checked before anything else is read. Names are ASCII
letters, digits and `_`, not starting with a digit. Outside a Text literal or a comment the body holds only names,
digits, spaces, line ends and ``+ - * / % = ! < > ( ) [ ] { } , : . # " '``, besides the characters a rule names (`;` is
`notation-4`, ``@ & ^ ~`` and a `|` outside an annotation's `| None` are `notation-7`); a Text literal or a comment holds any character
but a control character (Unicode general category `Cc`). The augmented operators ``+= -= *= /= //= %= **=`` are
each one token, `notation-4` wherever they stand (R-SYNTH-57); `==` is one token, never `=` twice; `->` is one
token, read only in a `def` header (R-SYNTH-69), and `notation-13` anywhere else. A line ends at `\n`
(`\r\n` counts as one; a lone `\r` is a control character). Indentation is spaces only: the top level's is that
of the body's first statement (usually none), and a block's lines share one
indentation deeper than its header line. A line may continue inside `(`, `[` or `{`, where line ends and indentation are not
read, never after a `\`. `#` starts a comment to the end of the line; blank and comment-only lines are ignored. A number
literal is `0` or digits not starting with `0`, with an optional `.` and one or more digits (`12`, `0.05`), kept as
exact decimal text and never read through a binary float (R-TYP-08); a letter, digit, `_` or `.` straight after one,
and a `.` straight before a digit, are `notation-3`. A Text literal is `"…"` or `'…'` on one line, with the escapes
`\\ \" \' \n \r \t` and `\u` plus 4 hex digits (either case) naming a Unicode scalar value; one prefixed `f` is an
f-string (`FSTRING`, R-SYNTH-78), and any other prefix is `notation-3`. A word is a name or a
keyword. The keywords are `and elif else False for if in is lambda None not or return True`, and a keyword is still
read as a name (`WORD` in R-SYNTH-57) in two places: straight after `.` (`x.if`) and as a keyword argument's name, a
word directly before a lone `=`, or in a call of a record type of the request a `:`, inside a call's brackets (`T(in=1)`, `T(in: 1)`; `==` is not a lone `=`). Python's other keywords
(`while def class import from try except finally with as pass break continue raise assert del global nonlocal yield
async await`) and `match` are reserved in one place only: as the first token of a statement when the next token is
neither `=` nor `.`, where they are `notation-4` (`while c:`, `import math`, `match x:`, and a `def` that doesn't
lead the body, R-SYNTH-70), except a `def` leading the body, which starts a function (R-SYNTH-69). Everywhere else
they are names (`bond.yield`, `T(from=x)`, an input named `class`, `class = 1`), as is any other word (`type` and
`print` included). An input or call binding named `return`, `else`, `elif`, `lambda`, `None`, `True` or `False` can't
be read in the notation, since those words are keywords wherever a name is read (Q-32); Velme's own keywords already
keep the rest of the list out of Velme names (`language/10` R-SYN-05).

**R-SYNTH-57** Grammar. Over the tokens of R-SYNTH-50, with `NEWLINE` at each line end outside brackets and
`INDENT` / `DEDENT` where the indentation grows or returns to an open block's, a body is exactly:

```ebnf
body        = { function } block ;
function    = "def" NAME "(" [ param { "," param } [ "," ] ] ")" "->" type ":" branch ;
param       = NAME ":" type ;
type        = type_base [ "|" "None" ] ;
type_base   = "list" "[" type "]" | "dict" "[" type "," type "]" | NAME ;
block       = { assignment | choice | open_if } final ;
assignment  = NAME "=" expr NEWLINE ;
choice      = "if" expr ":" assigns { "elif" expr ":" assigns } [ "else" ":" assigns ] ;  (* the same names, R-SYNTH-89 *)
assigns     = assignment | NEWLINE INDENT ( assignment | choice ) { assignment | choice } DEDENT ;
open_if     = "if" expr ":" branch { "elif" expr ":" branch } ;   (* no else: the rest of its block is its else *)
final       = "return" expr NEWLINE
            | "if" expr ":" branch { "elif" expr ":" branch } "else" ":" branch ;
branch      = "return" expr NEWLINE | NEWLINE INDENT block DEDENT ;

expr        = disjunction [ "if" disjunction "else" expr ] | lambda ;
lambda      = "lambda" NAME { "," NAME } ":" expr ;
disjunction = conjunction { "or" conjunction } ;
conjunction = inversion { "and" inversion } ;
inversion   = "not" inversion | comparison ;
comparison  = sum { comp_op sum } ;
comp_op     = "==" | "!=" | "<" | "<=" | ">" | ">=" | "in" | "not" "in" | "is" | "is" "not" ;
sum         = term { ( "+" | "-" ) term } ;
term        = factor { ( "*" | "/" | "//" | "%" ) factor } ;
factor      = "-" factor | primary ;
primary     = atom { "." WORD [ "(" [ arguments ] ")" ] | "[" subscript "]" } ;
subscript   = expr | [ expr ] ":" [ expr ] ;
atom        = NAME [ "(" [ arguments ] ")" ] | NUMBER | TEXT | FSTRING | "True" | "False" | "None"
            | "(" expr ")" | "(" generator ")" | tuple
            | "[" [ expr { "," expr } [ "," ] ] "]" | "[" generator "]"
            | "{" expr ":" expr { "," expr ":" expr } [ "," ] "}"
            | "{" "}"  (* only under `velme/0.6` with an expected map type, R-SYNTH-75 *)
            | "{" expr ":" generator "}" ;
tuple       = "(" ")" | "(" expr "," [ expr { "," expr } [ "," ] ] ")" ;  (* only as the whole right operand of in *)
generator   = expr "for" NAME [ "," NAME ] "in" disjunction [ "if" disjunction ] ;
arguments   = generator | argument { "," argument } [ "," ] ;
argument    = WORD "=" expr | WORD ":" expr | expr ;      (* ":" only in a call of a record type of the request *)
```

`NAME` is a name of R-SYNTH-50, a reserved word included; `WORD` is a name or a keyword (R-SYNTH-50's two places).

A statement is told by its first tokens, the first of these that applies:
0. `def` then a `NAME`, while no other statement of the top level has come before it: a function (R-SYNTH-69); a
   header lacking a parameter's or the result's annotation is `notation-15` (R-SYNTH-70).
1. `return`, `if`: that statement. `elif` or `else` continues the `if` whose branch just ended at the same
   indentation; with none to continue it is `notation-13`.
2. `for`, or a reserved word (R-SYNTH-50) whose next token is neither `=` nor `.`: `notation-4`.
3. A `NAME` then `=`: an assignment.
4. A `NAME` then `,` or `:`: `notation-4` (unpacking, `a, b = …`; an annotation, `x: int = 1`).
5. Anything else: an expression is parsed, and the statement is a bare expression.

Then, after the expression of a `return`, an assignment, a bare expression or an `if`/`elif` condition: a lone `=` is
`notation-4` (`x = y = 1`, `x.y = 1`), and a `,` is `notation-8`, a tuple (`return a, b`, `x = a, b`). A bare
expression that is the last statement of its block (its logical line is followed by a `DEDENT` or the end of the
text) is `notation-5`, its block lacking `return`; any other bare expression is `notation-4`. An augmented operator is
`notation-4` wherever it stands (R-SYNTH-50). On a branch's header line only `return e`, or in an `if` that assigns one assignment, may follow the colon (else
`notation-5`), and a branch with no lines is `notation-5`. `or`, `and`, `+ -` and `* / // %` group to the left
(`a - b - c` is `(a - b) - c`), comparisons chain (R-SYNTH-52), and `a if c else b if d else e` groups to the right;
parentheses group and lower to no node. The parser keeps each operator chain flat and lowering nests it. The parser's
nesting counts every bracket, indented block, `not`, unary `-`, `lambda` and conditional `else` open at once (the top
level is no block: its statements stand at nesting 0, an `if` branch's lines at 1); it also counts each operator chain
held in a chain of another precedence (`a or b and c` is 1), so no syntax tree is deeper than the parser's nesting and
lowering never recurses past the cap: past 128 it stops with `notation-12`.

The parser also recognizes these forms outside the grammar, so that each is `notation-8` rather than `notation-13`,
placed at the token named: `dict(` at its `dict`, `{}` outside R-SYNTH-75’s exception at `{`, a set such as `{a, b}` at `{`, and `**` inside braces at `**` (before operator rejection); a slice with a step (`x[a:b:c]`), at its second `:`; a call on anything but a
`NAME` or an allowed method (R-SYNTH-76, R-SYNTH-79, and only under `velme/0.6` R-SYNTH-91 before refusal), at a `(` straight after any other primary (`x.f(…)`, `(f)(x)`, `f(a)(b)`); `*` or `**` at an argument's start;
a `,` after a generator's `NAME` except a two-name target over `.items()`; a second `for`, or an `if` after the generator's own `if` clause;
a `lambda` or generator outside R-SYNTH-52's places, at `lambda` or the generator's `for`; and a `tuple` that is not the
whole right operand of `in` or `not in` (`(a, b)`, `()`, `(a,)` elsewhere, `x in (a, b) + ys`), at its `(`. A tuple in
its place lowers exactly as the list `[a, b]` would (R-SYNTH-52). A function's block counts one nesting level, as an
`if` branch does. This grammar and the tables of §4.2 are grammar version `7` (R-SYNTH-55): version 5 had no `choice`,
`//`, `%` or `WORD ":"` argument (R-SYNTH-89), version 3 no `subscript`, `FSTRING` or text methods (R-SYNTH-78–81), and
version 1 no `function` (D-182).

**R-SYNTH-75** Grammar 3 adds the map forms of [RFC 0003](../../../rfc/0003-maps-and-group.md) (D-217). The notation prompt reference adds three lines: dict forms and `group_by`; “`len(m)` and `k in m` work on dicts; build a dict once with `group_by` or a comprehension and pass it to a `def` as a parameter instead of filtering inside recursion”; and `dict[K, V]` annotations. Its builtin list adds `group_by` only; readers are methods, and `entries` and overloads are omitted. The grammar-3 fixed prefix is bounded by 5,300 bytes (5,184 measured for the AC-SYNTH-55 leaf request). The added notation prompt reference is 308 bytes (approximately 77 tokens at bytes/4); the added `ir-json` schema fragments are 2,070 bytes (approximately 518 tokens), measured in P6m3. Retry hints cost only on retries. A new synthesis recipe id records the change.

Only under `velme/0.6` add R-SYNTH-92’s map order line and allow `dict[K,V]` results and
`decode_json(text, dict[Text, V])` (also Date keys). In an expected map position, `{}` lowers to
`map_lit` with the expected types and zero pairs. Keep R-SYNTH-80’s map subscript hint and R-SYNTH-77’s iteration guidance.

**R-SYNTH-76** A nonempty `{k:v, …}` lowers to `map_lit`; `{k:v for x in xs}` lowers to `to_map` over `xs`, with optional `if` lowered through `filter`. `group_by(xs, lambda x: k)` lowers to `group_by`; its second argument must be a one-parameter lambda, else `notation-9`. `m.get(k)`/`m.get(k,d)` lower to the corresponding `get`; `m.keys()`, `m.values()`, `m.items()` lower to `keys`, `values`, `entries`. `k in m`, `k not in m`, `len(m)` use the existing `contains`/`length` forms. A method call after `.WORD` is allowed only for `get`, `keys`, `values`, `items` and, from grammar 4, R-SYNTH-79's text methods; only under `velme/0.6` apply R-SYNTH-91 before refusing other methods with `notation-8`. A two-name generator target is allowed only over `.items()`, else `notation-8`. For `[e for a,b in m.items()]`, map comprehensions and `sum`/`all`/`any` generators, lower over `entries(m)` with one reserved `__v<n>` shared by filter and map lambdas, each body under `let` bindings `a = __v<n>.key` and `b = __v<n>.value`. Optional `if` applies. `next((a for a,b in m.items() if p), None)` is `notation-9` with hint “build `[a for a, b in m.items() if p]` and test it, or look the key up with `m.get`”. Empty `{}` is `notation-8` except under R-SYNTH-75’s expected-map rule (D-220).

**R-SYNTH-77** `dict[K,V]` annotations lower to Map. A `map_lit` uses the expected Map's key/value types, else its first pair's; list items inside pairs inherit them. The third argument of `get` expects the Map value type, so `children.get(id, [])` types its empty list (R-SYNTH-53, R-SYNTH-58). A `def` named `get`, `keys`, `values`, `entries` or `group_by` is `notation-6` (R-SYNTH-70). Hints: `collections.Counter`, `defaultdict` and `itertools.groupby` → `group_by(xs, lambda x: key)`; a record's `order.items()` → “`items` is a field; drop the `()`”; direct map iteration fails validation with “iterate `m.keys()` or `m.items()`” (D-218); `names-8` for a function reading a body name → “a function sees only its parameters and the inputs: pass it as a parameter, e.g. `def walk(children: dict[Text, list[Part]], id: Text)`”. Re-bless rejection goldens affected by `{` and `.get(`.

**R-SYNTH-78** F-strings (grammar 4, [RFC 0004](../../../rfc/0004-text-and-csv.md), D-229, D-231). The `f` prefix is
no longer `notation-3`. Lexing, in order: braces are recognized in the **raw** source text first (`{{` and `}}` are
literal braces; an escape is never a brace, so `f"\u007b"` is a literal `{`); then each literal piece's escapes are
decoded as an ordinary Text's. A `{…}` holds one notation expression containing no `{`, `}`, newline or quote of the
enclosing kind (the other quote kind is fine), optionally followed by `:.Nf` with `N` one or two digits. An unmatched
`{` or `}`, an empty `{}`, or a nested f-string is `notation-3`; any other format spec (`:>8`, `:,`, `!r`, `=`) is
`notation-8`. These f-string errors span the whole literal. A lexical error inside an expression retains its
ordinary diagnostic and source span, subject to ordinary parser error precedence. `rb`/`b` prefixes and triple quotes
stay `notation-3`. Canonical lowering, so fuel and allocation are
fixed: empty literal pieces are dropped; each `{e}` is `to_text(e)` (the validator picks the Number or Text overload,
R-IR-37) and each `{e:.Nf}` is `to_fixed(e, N)`; zero pieces lower to the literal `""`, one piece to itself, more to a
**left-nested** `concat` in source order. The expression inside counts toward R-SYNTH-57's depth and node caps, and so
does every inserted node; each inserted node has the span of the f-string.

**R-SYNTH-79** Text methods and subscripts (grammar 4, D-224, D-227, D-230, D-235). `primary` allows a call after `.WORD` for
`strip`, `lower`, `upper`, `replace`, `startswith`, `endswith`, `split` and `join` besides the map methods: the method
name decides the builtin (R-SYNTH-52's rows), and the validator types the receiver. The observable evaluation order
is the receiver once, then the explicit arguments in source order. The receiver is the first builtin argument
except for `join`, where it is the second. A literal (including an f-string that lowers to one literal) or variable
read lowers directly as that argument. For any other `join` receiver, an IR `let` evaluates it before the arguments
and passes the saved value in builtin parameter
order. The binding inherits the fixed parameter's type expectation for inference. Bare builtin calls evaluate
their arguments in written order. Every subscript `[e]` and slice `[a:b]`, `[a:]`,
`[:b]` and `[:]` after any primary lowers to `at`/`slice`, whatever the receiver (a name, alias, call or `if`
expression); the validator judges Map and Text receivers (R-IR-37). There is no step: `[a:b:c]` is `notation-8`.
`a + b` lowers to `add` whatever its operands; the validator types it (R-IR-37), and from grammar 6 an `add` it types as
two lists is rewritten (R-SYNTH-89 unless superseded below).

Only under `velme/0.6`, accept Text receivers for `at` and `slice` with R-BLT-47’s meanings and
replace R-SYNTH-89’s list rewrite with `concat(xs, ys)`, retaining typing and evaluation order.
Use the ordinary positional builtin notation for `json_items`, `json_field`, the literal mode of
`encode_json`, and R-BLT-43–46. No subscript gains a step.

**R-SYNTH-80** Typing, hints and reserved names (grammar 4). R-SYNTH-58 propagates catalog argument types only when
they hold no type variable, so it gains explicit rows: `at(xs, i)` with expected `T` expects `xs` as `List<T>`;
`slice(xs, …)` with expected `List<T>` expects `xs` as `List<T>`; both keep the element's domain identity (R-TYP-30)
like `find` and `filter`. `join`'s list is `List<Text>` by R-SYNTH-58's existing row, so `", ".join([])` types its
`[]`. All of it stays in the validator's inference (D-157, INV-1): lowering adds no type checker. Hints, chosen by form
as R-SYNTH-59's (the Text-receiver one by the validator's finding):
- `float(s)`, and `int(s)` when lowering's own type knowledge sees a Text argument → "`parse_number(s)` gives a Number
  or None: `unwrap_or(parse_number(s), 0)`" (`notation-10`); `int(x)` on a Number gives `round(x, 0, "down")`, since
  `floor(x)` differs below zero (R-SYNTH-89); `Decimal(s)` gets
  the same hint (`names-11`); from grammar 5, `str(e)` lowers to `to_text(e)` and one-argument `min`/`max` to
`minimum`/`maximum` (R-SYNTH-82);
- `csv.reader`, `csv.DictReader` → "`split_csv(line)` reads one CSV line" (`notation-8`);
- `s.lstrip()`, `s.rstrip()` → "`s.strip()` trims both ends"; `s.capitalize()`, `s.title()`, `s.casefold()`,
  `s.find(…)`, `s.index(…)`, `s.zfill(…)`, `s.rjust(…)` → by form, the nearest supported spelling (`s.lower()`,
  `p in s`, `s.startswith(p)`) or "not in Velme" (`notation-8`); `format(x, …)` → "`to_fixed(x, 2)` or
  `f\"{x:.2f}\"`" (`names-11`); `Decimal(…).quantize(…)` → "`round(x, places, \"half_even\")`" (`notation-8`);
- `s.split()` with no argument → "`s.split(\" \")`, or `s.strip()` first" (the validator's arity finding);
- below `velme/0.6`, `s[i]` or `s[a:b]` on a Text → "Text can't be indexed: use `split`, `startswith` or `replace`" (R-IR-37);
- `m[k]` on a Map → "use `m.get(k)` or `m.get(k, default)`" (R-IR-37; P6m3's lowering-side hint moves here).

A `def` named like a new catalog builtin that reads as a bare call (`trim`, `lower`, `upper`, `replace`,
`starts_with`, `ends_with`, `join`, `split_csv`, `parse_number`, `at`, `slice`, `to_fixed`) is `notation-6`
(R-SYNTH-70), as for `split`; method-only spellings (`strip`, `startswith`, `endswith`) are not reserved, since
`.strip()` can't collide with a bare call. This is a grammar-4 break for a `def` with one of those twelve names.

**R-SYNTH-81** Prompt and token cost (grammar 4). The notation reference gains three lines, replacing (not appended to)
the lines that forbade methods, subscripts and f-strings: the text methods and `sep.join(xs)`; `xs[i]`, `xs[a:b]` and
`split_csv`/`parse_number`, with the CSV line's guard (`if len(fields) < 4: return …`, R-BLT-27); f-strings with
`{x:.2f}` and the rounding line "`round(x, 2)` rounds ties away from zero; pass `\"half_even\"` and the other
`decimal` names for other modes" (R-BLT-29). The builtin list gains `split_csv`, `parse_number`, `to_fixed`, and omits
the names the reference spells as methods, subscripts or operators (`language/14` R-BLT-10). Measured on AC-SYNTH-55's leaf request with the default Anthropic options, the complete serialized
`notation` request grows from 6,309 to 6,814 bytes (+505, about 126 tokens at bytes/4); its fixed prefix grows from
5,184 to 5,679 bytes (+495). The complete `ir-json` request grows from 25,936 to 26,486 bytes (+550, about 138 tokens);
its fixed prefix grows from 24,538 to 25,076 bytes (+538). The fixed prefix counts serialized system text and tool
definitions plus the rendered prompt through the allowed builtins. These are grammar 4's figures; R-SYNTH-89 has grammar 6's. AC-SYNTH-55's notation prefix bound rises by the
measured 495 bytes, from 5,300 to 5,795 bytes. A new synthesis recipe id records the change.

**R-SYNTH-82** Dates (grammar 5, [RFC 0005](../../../rfc/0005-dates.md), D-241, D-251). `GRAMMAR_VERSION` becomes `5`. New
R-SYNTH-52 rows:

| Notation (Python) | IR |
|---|---|
| `date(y, m, d)` | `date` |
| `d.year`, `d.month`, `d.day` | `field` (an ordinary attribute read; the validator types it, R-IR-38) |
| `d.weekday()` | `weekday(d)` |
| `d + timedelta(days=n)`, `d - timedelta(days=n)` | `add_days(d, n)`, `add_days(d, neg(n))` |
| `timedelta(weeks=w)` in the same places | `add_days(d, 7 * w)` (a `mul` node; `neg` of it for `-`) |
| `d + relativedelta(months=n)`, `years=n`, and `-` | `add_months(d, ±n)`, `add_years(d, ±n)` |
| `(b - a).days` | `days_between(a, b)` on the evaluated operands. Evaluate `b` and then `a` exactly once. Bind a computed `b` in an IR `let` before the call. A literal or variable `b` lowers directly. |
| `date.today()` | `today()` (the goal must declare `clock`, as for `now_ms()`) |
| `datetime.strptime(s, "P").date()` or `date.strptime(s, "P")` with a literal pattern | `parse_date(s, "P")` (optional result, hint `unwrap_or`) |
| `d.strftime("P")`, `f"{d:P}"` with a literal pattern | `format_date(d, "P")` |
| `str(e)` (any type), `f"{d}"` | `to_text(e)` with the validator picking the overload. A Boolean has none (`types-15`). |
| `d.isoformat()` | `to_text(d)` when the receiver resolves to Date. A resolved non-Date receiver gets `notation-8`. For Text or Number the hint is "Use `str(d)` for Text or Number", with the receiver's spelling. An unresolved receiver is rejected. |
| `parse_date(s)`, `add_days`, `add_months`, `add_years`, `days_between`, `months_between`, `years_between`, `end_of_month` | the builtins by name |
| `min(xs)`, `max(xs)` with **one** argument (formerly `notation-10`) | `minimum`, `maximum`: an optional result, hint "`unwrap_or(min(xs), …)`"; two arguments are R-SYNTH-89's from grammar 6, and three or more stay `notation-10` |
| `sorted(ds)` on a Date list (D-59 extended), `sorted(xs, key=lambda x: x.due)` | `sort_by` with the identity or given key; the validator picks the Date key |

Ambiguity rules. Only under `velme/0.6`, apply R-SYNTH-91 before these Date rewrites and
R-SYNTH-83’s hints. Resolve `x + timedelta(days=n)` by the type of `x`: keep the Date lowering for
Date and use `add_seconds(x, n * 86400)` for Instant. Keep local-definition and bound-name exclusions.
For the remaining Date forms, the `timedelta(…)`/`relativedelta(…)` forms are recognised **only** as the right operand of a binary
`+` or `-`, and take exactly one keyword argument from `days`, `weeks` (`timedelta`) or `months`, `years`
(`relativedelta`); those keyword names are new only inside these two calls. A local `def` of either name makes it an ordinary call everywhere. The lowering is syntactic and the
validator judges the left operand's type (a Number left operand is `types-15`, "`add_days` takes a Date").
`(a - b).days` is recognised only on a parenthesised binary `-` whose right operand is **not** a
`timedelta`/`relativedelta` form; in `(d - timedelta(days=1)).days` the timedelta wins and `.days` is then a `field`
the validator rejects on a Date. `date.today()` lowers to `today()` only when `date` is not a bound name (input,
local, parameter) and is available as a builtin name (D-248); otherwise it is an ordinary method call.
`date` and `Date` in a list or `def` annotation resolve to a declared type first, then to the Date type when the
language provides it. An f-string format spec holding a `%` (`f"{d:%d.%m.%Y}"`) lowers to `format_date` with
the spec as its literal pattern, syntactically; the validator rejects it on a non-Date piece (`types-15`). Any other
spec but `:.Nf` stays `notation-8` (R-SYNTH-78). Every other use of
`timedelta`, `relativedelta`, `datetime` or an available `date.` gets an R-SYNTH-83 hint. Under a `velme/0.3` goal
the new builtin and operation names are unavailable for call recognition and remain available as local names, including
`def` names and bindings (D-248). Under explicit or headerless `velme/0.3`, zero-argument `.isoformat()` and
`date.strptime` on an unbound `date` give `notation-8` with the Dates version hint. A local binding or `def` named
`date` takes precedence and its `.strptime` is an ordinary method call. The other syntactic Python forms, including
`timedelta`, `relativedelta`, `(b - a).days`, `datetime.strptime(…).date()` and `strftime`, still lower per the
grammar, and the validator rejects Date IR in a 0.3 goal (R-IR-38).

**R-SYNTH-83** Date hints, chosen by form as R-SYNTH-59's:
- `date.fromisoformat(s)`, `datetime.fromisoformat(s)`, `datetime.strptime(s, …)` without a usable pattern →
  "`parse_date(s)` gives a Date or None: `unwrap_or(parse_date(s), …)`"; `datetime.strptime(s, P)` without `.date()`
  → "add `.date()`: a Date has no time of day";
- `datetime.now()`, `datetime.utcnow()`, `time.time()` → "`today()` for the date, `now_ms()` for the clock" (each
  needs `clock`);
- `timedelta(hours=…)` and the other time units, `.hour`, `.minute`, `datetime(…)` → "a Date has no time of day";
- `d.isoweekday()` → "`weekday(d) + 1`"; `d.replace(day=1)` → "`date(d.year, d.month, 1)`";
  `calendar.monthrange(y, m)` → "`end_of_month(date(y, m, 1)).day`"; `relativedelta(day=31)` → "`end_of_month(d)`";
  `relativedelta(b, a).years`/`.months` → "`years_between(a, b)`" / "`months_between(a, b)`";
- a `strftime`/`strptime` pattern that isn't a string literal, or uses a directive outside R-BLT-39 → "patterns take
  `%Y`, `%m`, `%d`, `%-m`, `%-d` in a literal; month names and times aren't in Velme";
- a `timedelta` written first, `timedelta(days=7) + d` → "write the date first: `d + timedelta(days=n)`" (a delta is
  recognised only as a right operand, R-SYNTH-82);
- positional `timedelta(7)` → "`timedelta(days=7)`"; a `timedelta` outside `+`/`-` on a Date (`b - a > timedelta(days=14)`)
  → "`days_between(a, b) > 14`";
- a timestamp text (`"2026-03-20T10:00:00Z"`) given to `parse_date` → "`parse_date(s.split(\"T\")[0])`";
- a bare `d1 - d2` on Dates (the validator's `sub` finding) → "`(d1 - d2).days` or `days_between(d2, d1)`";
- a Text where a Date parameter goes, in any Date builtin or in `b - s` → the validator's help "write `date(2026, 3, 20)`"
  (`types-15`); a `Date?` there → "`unwrap_or` it first" (R-TYP-37).

Under a `velme/0.3` goal no hint names a builtin the language lacks: the hints above that name `today`, `parse_date`,
`weekday`, `date`, `end_of_month`, `years_between`, `months_between` or `days_between` become "Dates need `language:
velme/0.4`", and the clock hint names `now_ms()` alone (D-248).

Under `velme/0.4`, a `def` or binding named like a new builtin (`date`, `parse_date`, `format_date`, `add_days`, `add_months`, `add_years`,
`days_between`, `months_between`, `years_between`, `weekday`, `end_of_month`, `today`) is `notation-6` (R-SYNTH-70, D-248).

**R-SYNTH-84** Prompt and token cost (grammar 5). For `velme/0.6` only, also apply R-SYNTH-92. The Date block is rendered **after** the cache breakpoint, in the
per-goal part of the request, never inside the shared fixed prefix that AC-SYNTH-25 holds byte-identical through the
allowed builtins, so the cached prefix doesn't split. It appears only in a request from `velme/0.4` onward whose goal's signature
or reachable types mention `Date` (the full block), or whose goal declares `clock` (just the `today()` row, in the
Effects section beside `now_ms()`, R-SYNTH-68). Every other `notation` request, and every `velme/0.3` request, is
byte-identical to grammar 4's apart from the grammar and recipe ids (a regression golden, AC-SYNTH-117). The block: a
Types line "`Date`: a calendar day, `\"YYYY-MM-DD\"` in JSON; `d.year`, `d.month`, `d.day`; compare with `<` and `==`";
in `notation`, one reference line for the arithmetic ("`d + timedelta(days=n)`, `(b - a).days`, `add_months(d, n)` clamps
to the month end, `years_between(a, b)` for an age, `d.weekday()` is 0 for Monday"); the signatures of `date`,
`parse_date`, `end_of_month` and `months_between`; and the pattern line (`parse_date(s, "%d/%m/%Y")`, `format_date`,
`d.strftime`). In `ir-json` the block holds the Types line and then, in the allowed-builtins format, the IR signature
of every builtin the shared list lacks under `velme/0.3`: the Date builtins (`date`, `parse_date`, `format_date`,
`add_days`, `add_months`, `add_years`, `days_between`, `months_between`, `years_between`, `weekday`, `end_of_month`) and
the Date overloads of `minimum`, `maximum`, `sort_by` and `to_text`; it has no Python line, since `timedelta`,
`(b - a).days` and `d.strftime` have no IR spelling. On complete default Anthropic requests the `notation` block adds 576
bytes (about 144 input tokens) and the `ir-json` block 733 bytes (about 183 tokens); the `today()` row adds 19 bytes
(about 5 tokens) in either format. Every `velme/0.4` `ir-json` request also adds 370 serialized bytes in the tool schema
(320 canonical schema bytes, about 80–100 input tokens), so an `ir-json` Date request grows by 1,103 bytes, or 1,122
with the `today()` row; a `notation` Date request by 576, or 595 with it. The notation bound in AC-SYNTH-55 grows by the
measured per-goal additions only. Synthesis `recipe-10` records the change.

**R-SYNTH-91** Only under `velme/0.6`, apply these forms before method refusal, Date rewrites and Date hints,
respecting the same local-definition and bound-name exclusions. For Instants, evaluate the operands
of `(b - a).total_seconds()` once each in source order (`b` then `a`), binding the results before calling
`seconds_between(a, b)`. Lower `i + timedelta(hours=1)` to `add_seconds(i, 3600)` and
`datetime.fromisoformat(s)` to `parse_instant(s)`. Support `days`, `hours`, `minutes` and `seconds`
as the unit, converting to seconds by 86 400, 3 600, 60 and 1 respectively. On an Instant, hint
`hour_of(i, offset)` for `i.hour`, `date_of(i, offset)` for `i.date()` and
`format_instant(i, pattern, offset)` for `strftime`.

**R-SYNTH-92** Only under `velme/0.6` select notation grammar `8`, `recipe-12`, `prompt-4` and
R-IR-40’s IR 0.5 reply schema on both provider paths. Never reuse a pre-0.6 synthesis entry. Leave older request bytes,
grammar and recipe ids, prompts, generated inputs and locks untouched.

- Every 0.6 notation prompt has one line on Text index and slice without a step and one on list `+`.
  Explain the `encode_json` mode, `json_items` and `json_field`. Replace contrary hints and show the corresponding builtins
  in `ir-json`.
- After the cache breakpoint only, for a reachable Map show `dict[K,V]` as a result and state that
  maps cross boundaries in key order (code point, `"Z"` before `"a"`, or day), keep first insertion
  inside bodies and require a list of records to preserve a chosen order.
- At the same per-goal position show the Instant block (R-TYP-44–45, offsets and R-BLT-43–45)
  only for a reachable Instant. Show `now()` for `clock`, just that row if no Instant is reachable.
  A body-only use triggers neither type block (R-SYNTH-84).
- R-SYNTH-50 already admits a word after `.` or before `=`. Use Velme field names. A JSON key is
  author text, shown only quoted in the declaration under the Text literal rules. Strip comments by
  token so `#` in single quotes survives.
- JSON shown to a model (example inputs and results, `given` answers, a retry turn's diagnostics) writes bidi
  controls, U+2028 and U+2029 as `\uXXXX`, so no key or value reorders or breaks a line; a quoted key in a declaration
  escapes them as its Text literal does. This happens at rendering only, never in hashed canonical text.

Measure whole requests against these estimates in input tokens: 55–80 for the shared Text and
JSON lines, 25–40 for map order and `dict` results, 150–190 for the Instant block (about 5 for
`now()` alone), zero beyond the declarations for word fields, keys and quotes, and 100–150 for
the schema in every 0.6 `ir-json` request.

**R-SYNTH-89** Ordinary Python (grammar 6, [RFC 0010](../../../rfc/0010-list-join-text-slice.md) part 1, D-384,
and grammar 7, D-388). `GRAMMAR_VERSION` becomes `7`. A form is accepted only where Python and Velme mean the same for every input; the rest keeps its rule and gets a
hint. One exception is `next`: Velme works out its default only when nothing is found, while Python always works it out.
No IR node, builtin or schema changes, every body grammar 6 accepts lowers to the same IR, and no lock changes.
- **Binding again.** An assignment may repeat an earlier assignment, an input, a call binding or a function's parameter; a
  lambda parameter or comprehension variable may repeat any name in scope, and its list is read outside it. IR has no
  shadowing (`compiler/21` §3), so a binding keeps its name unless that name is in scope already, as an input's or call binding's
  always is, and then takes the next `__v<n>`. Such a name, like that of the function `//` or `%` adds, also skips every
  name the body writes anywhere and every type, record field and domain of the program. Hints and diagnostics show the name the author wrote. Two cases stay `notation-6`, because
  Python would read another value: a body's block that assigns an input or call binding a `def` reads (the closure would see
  the new value), and a `def` that reads an input or call binding before its own assignment of it (Python's unbound local).
- **Branches that assign.** An `if` followed by more statements may hold only assignments in every branch. With one name, once in
  each branch, it is `name = <the if expression>`, and a branch may be such an `if` itself. With several names, every
  branch assigns the same ones in the same order, once each: the condition (for `elif`, the number of the branch taken) is
  bound to a reserved name, then each name to one `if` on it, so a condition and an expression run once, in source order,
  and only in the branch taken. Without an `else` every name must be bound before, and keeps its value. Any other shape is
  `notation-5`.
- **`a // b` and `a % b`**, on Numbers, at `*`'s precedence: the floored quotient, and the remainder with the divisor's sign.
  Each is one function of the body's `letfn`, added after the author's, and a use is an `apply`, so the operands run once,
  left first. `a / b` is rounded (R-TYP-08), so its floor can be one too high; the function corrects it from the exact
  remainder of the operands scaled to whole numbers. The result is exact, or `VL0602`: for a zero divisor as `/`, and
  where an operand, or the product taken from it, written with as many decimals as the other has, is no Number (its digits
  pass 2^96), as in `10^28 % 0.5`. For `//` only a quotient that `/` gives as a whole number needs that. Inside the
  function a builtin is the builtin, whatever the program or the body names so, and no question is asked about its
  branches (R-RUN-45).
- **`min(a, b)` and `max(a, b)`**, two positional arguments, Numbers or Dates: `b if b < a else a` and `b if b > a else a`, each
  argument evaluated once, left first (in a `let` when it isn't a literal or a name); a tie gives the first.
- **`next((x for x in xs), d)`** is `find` with the body `true`; **`reduce(f, xs, init)`**, `f` a function of the body with two
  parameters, is the `reduce` of `lambda a, b: f(a, b)`; **`Type(field: value)`**, `Type` a record type of the request, is
  `Type(field=value)`, and the two may mix; `\r` is R-SYNTH-85's.
- **`xs + ys` on lists.** Below `velme/0.6` (otherwise R-SYNTH-79), the `add`s that R-SYNTH-58's helper types as two lists of one type are rewritten to `n = length(xs)` and a
  `map` over `range(n + length(ys))` of `at(xs, i)` when `i < n`, else `at(ys, i - n)`; a side that isn't a literal or a name
  is bound first, left before right, and an operand is rewritten before the `add` it is in. `[]` takes the other side's type,
  so an accumulator (`reduce(lambda acc, x: acc + [x], xs, [])`) and a recursive result work. A result over the list
  limit is `VL0606`. Any other `add` keeps its `types-15`.
- **A tested optional (grammar 7, D-388).** Where a test rules `None` out for a name or a field path of one, a use that needs the value
  gets it. `x is None` rules it out where it is false, and `x is not None` where it is true. `not` swaps the two. `and` rules out, where
  it is true, what either side does, and `or` where it is false; otherwise only what both do. The right side is read knowing the left. A
  branch knows its own test and that the earlier ones were false, also in an `if` that assigns, and so does what follows an early return.
  A comprehension's `if` holds for its item and for a form that reads the filtered list directly. A name bound to a test stands for the
  test, and a name bound to a name or path for that. A lambda sees what is ruled out around it; a `def` knows only its own tests.
  A name bound again is a new value: it is present when each value it can have is.
- **Where it is unwrapped.** A use the validator's rules accept as it is stays as it is. Otherwise, if they accept it with each such
  operand read as its value, each is read through `unwrap_or(x, at(e, length(e)))`, `e` the empty list of the value's base type. The
  default is never read. The `unwrap_or` stands at the read itself, inside any `let` or `if` around it.
- **A list without `None`.** Such a list is: a comprehension whose items are present, or whose `if` rules its own
  variable out; a list of present items; `sorted` or a slice of such a list, a name bound to one, and an `if` or list join between two. Its items are
  present, by index or as a variable. Where `list[T]` is needed and the list holds `T?`, a comprehension gets its item unwrapped, and any
  other list a `map` that unwraps each item.
- **A body escaped twice.** When the body as sent is refused, holds no real line break, is the inside of a JSON string (no bare `"`) and
  holds an escape outside its Texts, one level of JSON escaping is undone over the whole body and it is read again.
  A `'…'` Text may hold `\"` and non-ASCII `\uXXXX`. It may also hold `\\n` if at least one `\n` stands outside Texts and the
  goal shows no backslash. Any other escape in a `'…'` Text rules out undoing the whole string. This restriction and the
  backslash guard apply only to `'…'` Texts on this path. `\"…\"` Texts are undone as usual. A goal shows a backslash if
  an example has one in an input, a `given` answer or its result, or a check has a Text that holds a backslash, however
  it is written. A character R-SYNTH-50 refuses or an unterminated Text before the last escape also rules out undoing
  the string, since what follows may or may not be Text. An f-string's expressions are not Text.
  If the undone body is refused, that refusal is reported, with its place and quote in the undone text;
  but if it is about an undone escape (`notation-1`, `notation-3`), or nothing was undone, the refusal of the body as sent
  is. If the whole string cannot be undone and there is no real line break, read `\n` outside Texts as a line break,
  leaving Texts as sent, unless a Text holds a doubled backslash followed by `n`, `t`, `r`, `u`, `"` or another backslash.
  If at least one `\n` stands outside Texts and every backslash in the Texts belongs to a `\\n` (read left to right),
  each `\\n` is read as `\n` instead, unless the goal shows a backslash.
  A body accepted as sent is never touched (D-208, D-211, D-388).

Every added node has the span of the form it comes from and counts toward the caps before it is built. The prompt starts
with what differs from Python and shows how to build Text with f-strings and a record from a CSV line.
To steer small models to forms that work everywhere, the prompt is deliberately stricter than the grammar in two places:
it says an empty list never starts a `reduce` and no builtin's name can name a variable, `def` or parameter, though the
grammar accepts some uses of both.
`notation.txt` goes from 4,064 to 4,761 bytes and AC-SYNTH-55's leaf request from 6,795 to 7,515 (its fixed prefix
from 5,660 to 6,357 bytes, measured on Haiku from 2,755 to 3,064 tokens). Grammar 7 shortens the reference to
4,750 bytes, the request to 7,504 and the prefix to 6,346 (D-388). Hints go to retries only.

**R-SYNTH-51** Statements. A body is zero or more `def` functions (R-SYNTH-69), then a block: zero or more assignments, `if`s whose
branches assign (R-SYNTH-89) and `if`s without `else` whose branches end in `return` (early returns), then one terminal statement (`return`, or an `if` with `else` all of whose branches end in
one), and nothing after it. An `if … elif …` with no `else` takes the rest of the block as its final `else`. A
function's own block follows the same rules.

| Notation | IR |
|---|---|
| `def f(p: T, …) -> U:` B, each `def` leading the body, then the body's block `R` | `letfn` with one function per `def` in source order (`name` f, `params` the parameters with their lowered types, `output` U lowered, `body` B lowered as a block), and `body` R (R-SYNTH-69) |
| `name = e`, then the rest `R` of the block | `let` binding `name` to `e` with body `R`; consecutive assignments join one `let`'s `bind`, in order |
| `return e` | `e` |
| `if c:` A1 `elif c2:` A2 … `else:` An, each `A` only assignments | bindings of the names they assign (R-SYNTH-89) |
| `if c:` B1 `elif c2:` B2 … `else:` Bn | `if` with `cond` c, `then` B1, `else` a nested `if` per `elif`, the last `else` Bn |
| `if c:` B1 (`elif` …) with no `else`, then the rest `R` of the block | `if` with `cond` c, `then` B1, a nested `if` per `elif`, the last `else` R (an early return); R must exist |

Each branch is an indented block, or a single `return e` or assignment on the header line after the colon. A function's name is bound once and
is no input's or call binding's. From grammar 6 every other name may be bound again, as in Python (R-SYNTH-89): the later binding hides the
earlier one to the end of its scope. In scope means an earlier assignment of the same block or an enclosing one, an enclosing lambda or
comprehension, or a parameter of the function the block is in. Two branches, or two comprehensions side by side
(`sum(x.a for x in xs) + sum(x.b for x in xs)`), don't see each other's names.

**R-SYNTH-52** Expressions. Operator precedence and associativity are Python's for the operators listed, loosest
first: `lambda`, `a if c else b`, `or`, `and`, `not`, comparisons (with `in`, `not in`, `is`, `is not`), `+ -`,
`* / // %`, unary `-`, then field access and calls. Parentheses group.

| Notation | IR |
|---|---|
| number literal; a unary `-` whose operand is a `NUMBER` token (`-2`, `- 2`) | `literal` Number with that exact decimal; the `-` folds into one negative literal. Only that innermost `-` folds: `--2` is `unary` `neg` of the literal `-2`, and `-(2)` is `neg` of `2`, since parentheses end the fold |
| `"t"` | `literal` Text |
| `True`, `False` | `literal` Boolean |
| `None` | `literal` Nothing (`nothing`) |
| an input's name | `input` |
| an assigned name, a lambda parameter, a comprehension variable, a call binding (composite) | `local`, under a reserved name `__v<n>` for a name bound again (R-SYNTH-89) |
| any other name | `local` of that name, which the validator rejects (`names-8`) with the R-SYNTH-49 hint |
| `R(f=e, …)`, `R` a record type of the request | `record` of type `R`; keyword arguments only, each a field; `f: e` is `f=e` (R-SYNTH-89) |
| `e.f` | `field` |
| `[e, …]` | `list`, its `of` by R-SYNTH-53 |
| `{k: v, …}` | `map_lit` (R-SYNTH-76–77) |
| `{k: v for x in xs}`, optionally `if p` | `to_map`, over `filter` when present (R-SYNTH-76) |
| `group_by(xs, lambda x: k)` | `group_by` (R-SYNTH-76) |
| `m.get(k)`, `m.get(k, d)` | corresponding `get` overload (R-SYNTH-76) |
| `m.keys()`, `m.values()`, `m.items()` | `keys`, `values`, `entries` (R-SYNTH-76) |
| comprehension or `sum`/`all`/`any` generator over `a, b in m.items()` | over `entries(m)`, with reserved parameter and `let` bindings (R-SYNTH-76) |
| `a + b`, `a - b`, `a * b`, `a / b` | `binary` `add` `sub` `mul` `div`; Numbers, and for `add` also two Texts, meaning `concat` (R-IR-37), or two lists of one type, which join (R-SYNTH-89). For a Text operand the validator's `types-15` hint suggests `to_text` or an f-string for mixed `+` and states that `-`, `*` and `/` are Numbers only (R-SYNTH-49). |
| `a // b`, `a % b`; `min(a, b)`, `max(a, b)` | R-SYNTH-89 |
| `s.strip()`, `s.lower()`, `s.upper()`; `s.replace(a, b)`, `s.startswith(p)`, `s.endswith(p)`; `s.split(sep)` | `builtin` `trim`, `lower`, `upper`; `replace`, `starts_with`, `ends_with`; `split`, the receiver first (R-SYNTH-79) |
| `sep.join(xs)` | `builtin` `join(xs, sep)`, with an IR `let` for a receiver other than a literal or variable read (R-SYNTH-79) |
| `a in s`, `a not in s` with `s` a Text | `builtin` `contains(s, a)`, the Text overload chosen by the validator's types, as the list row above (R-IR-37) |
| `xs[i]`; `xs[a:]`, `xs[a:b]`, `xs[:b]`, `xs[:]` | `builtin` `at(xs, i)`; `slice(xs, a)`, `slice(xs, a, b)`, `slice(xs, 0, b)`, `slice(xs, 0)`, whatever the receiver; the validator judges a Map or Text one (R-SYNTH-79, R-IR-37) |
| `f"text {e} text {x:.2f}"` | a left-nested `concat` of the pieces: Text as `literal`, `{e}` as `to_text(e)`, `{x:.Nf}` as `to_fixed(x, N)` (R-SYNTH-78) |
| `a == b`, `!=`, `<`, `<=`, `>`, `>=` | `binary` `eq` `ne` `lt` `le` `gt` `ge` |
| `a < b < c`, any chain | `binary` `and` of `a < b` and `b < c`, left-nested for longer chains (`and(and(a < b, b < c), c < d)`); each comparison by its own row. `b` is lowered once, and its IR is copied verbatim into the second comparison, with the same `__v<n>` names and the same spans; the copy's nodes count toward the 10 000-node cap before it is made, so a copy past the cap is `notation-12` and never built (pure, so only its fuel counts twice) |
| `a and b`, `a or b`; `not a` | `binary` `and`, `or`, left-nested for `a or b or c`; `unary` `not`. Operands must be Boolean: a non-Boolean one, as in `if xs:`, fails the validator's type stage; there is no truthiness |
| `-a` | `unary` `neg` |
| `x is None`, `x == None`, `None == x`; `x is not None`, `x != None`, `None != x` | `binary` `eq` of `x` and the literal `nothing`, `x` on the left whichever side it was written on (the right `None` becomes the literal when both are `None`); `ne` for the negated forms. This is D-61's comparison: `false` for any present value, an empty list or Text included. On an `x` that can't be `nothing` the validator rejects it (`types-14`) with a notation hint (R-SYNTH-59). The test can rule out `None` for later reads (R-SYNTH-89) |
| `v in xs`, `v not in xs` | `builtin` `contains(xs, v)`, and `not` of it; a tuple `(a, b)` as `xs` lowers as the list `[a, b]` (R-SYNTH-57) |
| `a if c else b` | `if` |
| `len(x)` | `builtin` `length` |
| `unwrap_or(x, d)` | `unwrap_or` |
| `[e for x in xs]` | `map` over `xs`, parameter `x`, body `e` |
| `[x for x in xs if p]` | `filter` |
| `[e for x in xs if p]`, `e` not just `x` | `map` over the `filter` |
| `sum(e for x in xs)`, optionally `if p` | `builtin` `sum` of the comprehension's lowering |
| `all(p for x in xs)`, `any(…)`, optionally `if q` | `all` / `any` over `xs` (over the `filter` by `q`), body `p` |
| `all(xs)`, `any(xs)` | `all` / `any` whose body is the parameter itself, a reserved name (below) |
| `next((x for x in xs if p), None)` | `find`; its body is `true` without the `if` (R-SYNTH-89) |
| `next((x for x in xs if p), d)` | `unwrap_or` of the `find`, default `d` |
| `sorted(xs, key=lambda x: k)`, optionally `reverse=True` or `reverse=False`, the two keywords in either order | `sort_by`, `descending` as given (default `false`) |
| `sorted(xs)`, optionally `reverse=` as above | `sort_by` whose key is the element itself, a reserved name (below) (Number lists only, D-59) |
| `reduce(lambda acc, x: e, xs, init)` | `reduce`; `f` in the lambda's place, a function with two parameters, is `lambda a, b: f(a, b)` (R-SYNTH-89) |
| `f(e, …)`, `f` a function of the body's `def`s | `apply` of `f` with those arguments in order (R-IR-32) |
| `op(e, …)`, `op` an effect operation of the catalog of `builtins_version` (`now_ms`, `read_text`, `fetch` …) | `effect` with that `op` and those arguments in order (R-IR-28); the validator rejects an operation the goal doesn't declare (`VL0801`) |
| `decode_json(e, T)` | `decode` of `e` whose `as` is `T`, read with R-SYNTH-69's annotation grammar (`list[T]` allowed), not as an expression |
| `name(e, …)`, any other name | `builtin` `name` with those arguments in order, its signature from the catalog (language/14); a name not in the catalog fails the validator (`names-11`) with the R-SYNTH-49 hint |

A generator `(e for x in xs if p)` appears only as the argument of `sum`, `all`, `any` and `next`, and a `lambda` only
in `sorted`'s `key`, `reduce` and `group_by`. A parameter the notation doesn't name (`all(xs)`, `any(xs)`, `sorted(xs)`) is
`__v<n>`, `n` counting from 0 in lowering order and skipping any that names an input or call binding of the request or
that the body reads;
the IR puts no pattern on local names (`compiler/21` §3), and a notation name bound in that form is `notation-6`.
Lowering order is text order: a form is lowered before the forms that start after it. A chain's copied middle operand
(the chain row above) takes no new `__v<n>`: it keeps the names of the operand it copies.

A call `NAME(…)` is read in this order: one of the rows above when `NAME` is `len`, `unwrap_or`, `sum`, `all`, `any`,
`next`, `sorted`, `reduce`, `group_by` or `decode_json` (`sum`, `all` and `any` take the generator rows only for a generator argument, so
`sum(xs)` is the catalog's `sum`); an `apply` when `NAME` is a function of the body's `def`s; a `record` when `NAME`
is a record type of the request; an `effect` when `NAME` is an effect operation of the catalog; `notation-10` when `NAME`
is on that rule's list and not in the request's catalog, whatever its arguments; else a `builtin`, whose arguments are
positional only, as an `apply`'s are, so a keyword argument to either is `notation-8`. The first of these is told by the `NAME` token alone, so
the parser checks those forms' shapes (`notation-8`, `notation-9`); the others need the request, so lowering checks
them (R-SYNTH-59). A
name is read in this order too: the latest binding in scope (R-SYNTH-51), then an input, then a call binding, then any other
name; a function's parameters are bindings in scope in its block. An annotation lowers `Number`, `Text` and
`Boolean` to those types, `Date` from `velme/0.4` and `Instant` only under `velme/0.6` to their corresponding types, `list[T]` to `List`, `dict[K, V]` to `Map`, `T | None` to `Optional`, and any other name to a record of that name,
which the validator rejects unless it is a record type of the request. Each lowered node keeps, beside the IR, the span of the text it came from (R-SYNTH-59): an expression's from
its first token to its last; a `let` from its first assignment to the end of its block; an `if` statement from `if`
to the end of its last branch, or for an early return to the end of the rest of the block. A node the lowering adds
(the `and` of a chain, the `not` of `not in`, a `__v<n>` local, the `filter` under a
comprehension's `map`, the `find` under `next`'s `unwrap_or`) has the span of the form it comes from.

**R-SYNTH-53** List types. A `list` node's `of` is the type expected where the list stands, set by R-SYNTH-58, which
is normative for it: the goal's output for a list a `return` gives, the other branch of an `if`, the other side of `==`
or `!=`, the record field it fills, a catalog parameter of one fixed type, `unwrap_or`'s `of` for its default, a
`reduce`'s own type for its `init`, the enclosing list's `of` for an item, and with none of these the first item's
type. The types come from the validator's own type rules (`compiler/21` §6), never from a second type checker. An
empty `[]` with no expected type is rejected (`notation-11`), never given a guessed type; there is no typed-empty form.

**R-SYNTH-58** List typing and narrowing. R-SYNTH-53's types come from one function of `velme-ir`'s validator,
`infer_types`, which types nodes with stage 4's own per-kind rules, the same functions the validator calls (one
implementation, not a fork of it; D-157). It takes the lowered body and the validator's request (`compiler/21` §6),
sets the `of` of every `list` node by the table below (whatever lowering put there), recursively erasing Domain
from the written body annotation while preserving the outer expected type for R-IR-25's compatibility/literal pass, and returns the JSON pointer of
every `list` it can give no type. It also returns one ordered list of rewrites, inner before outer, for list joins and the
reads and lists of R-SYNTH-89. Lowering applies them in that order. Each inserted node takes the span of the read or
list and counts toward both caps before it is built (R-SYNTH-55). Only inference proposes rewrites. Checking sees
ordinary IR and still requires explicit narrowing (R-IR-05). An unknown name or a type error makes a type unknown and is
left to the validator, except that a list with a fault in it stays a list, of the items the validator will read or of unknown
ones. As a side of `add`, a list of unknown items takes the other side's type, and so does each list it comes from (through
names, `add`s, list forms and the lists it holds), so the fault is the only finding; items known to differ leave the `add`. Lowering reports the pointer whose node's span starts first, ties going to the node met first
in a pre-order walk of the lowered tree, as `notation-11`.

| Where the list stands | Its expected type |
|---|---|
| the body; a `let`'s body; an `if`'s `then` or `else` | the goal's output; the `let`'s or `if`'s own; for an `if` with none, the other branch's type |
| a side of `eq` or `ne` | the other side's type |
| a side of `add` (grammar 6) | the `add`'s own type when that is a list, else the other side's when that is |
| a record field | the field's declared type |
| a `builtin` argument | the parameter's type, when every catalog signature of that name and arity gives it one type with no type variable (`sum`'s `List<Number>`; not `contains`'s `List<T>`, nor `length`, which has two) |
| `at`'s first argument | `List<T>`, when `at` has expected type `T`; its result retains the element's domain identity |
| `slice`'s first argument | `List<T>`, when `slice` has expected type `List<T>`; its result retains that list type |
| `join`'s first argument | `List<Text>` (the fixed catalog parameter, including an empty list) |
| `unwrap_or`'s `default` | `T`, when its `of` is `T?` |
| `get`'s third argument | the first argument Map's value type |
| a `map_lit` pair key or value | the expected Map's key or value type, else the first pair's corresponding type |
| `reduce`'s `init` | the `reduce`'s own |
| an item of a `list` whose `of` is known | that `of` |
| anywhere else: a `let` binding's value, a lambda's body, a collection node's `list`, an operand of another operator, a `field`'s `of` | none |

Each node is typed once, in an order the tree fixes. A sibling whose type a list takes is typed first. When both are
`list` nodes (the two branches of an `if` with no type of its own, the two sides of `eq`, `ne` or `add`), a non-empty one is
typed first and the other takes its type; when both or neither are empty, `then` goes before `else` and `left` before
`right`. A list is typed before its items, except one with no expected list type, which types its first item, takes
its type and gives that `of` to the other items. An expected `List<T>` or `List<T>?` gives `of` `base(T)` (recursively erasing Domain in the body annotation);
compatibility and expected literal checks still use the unerased expected `T`. When the first
item's type is unknown, and the validator can read none, `of` is `Nothing` and the validator reports the item's fault; an empty list with no expected
type has no type. It also returns the pointer of each `add` whose sides are lists of one type (domains erased), an
operand's before its own; in any other use of the validator such an `add` is `types-15` (R-SYNTH-89). Its time is linear in
the nodes.

**R-SYNTH-54** Rejections. A body the tables don't cover is a failed attempt with `VL0401`, citing one rule (R-SYNTH-59
says which, and where). Its words follow "it" in the retry turn and "the body" in `VL0403` (R-SYNTH-59), and the
retry turn adds the hint.

| Rule | Rejects | Words | Hint (retry turn) |
|---|---|---|---|
| `notation-1` | a character R-SYNTH-50 doesn't allow where it stands: non-ASCII outside a Text literal or comment, a tab, a control character, a `\` outside a Text literal (a line continuation), `` ` ``, `$`, `?` | held a character the notation doesn't allow | names are ASCII letters, digits and `_`; indent with spaces; no Markdown fences; when the rejected character starts literal `\n` outside Text, that hint is replaced by: send real line breaks in the JSON string; when the body has no real line break (`\n` or `\r`) and contains literal `\n` anywhere, that sentence is appended to it ("…; or, if the body holds literal `\n` sequences, send real line breaks in the JSON string"); a body with no real line break that is rejected for any reason (any rule) and holds literal `\n` inside a `#` comment is instead reported as `notation-1` at the first such `\` with the replacing hint alone, and an accepted body is unchanged (D-211). R-SYNTH-89 reads such a body with its escaping undone first, so this is for one that can't be |
| `notation-2` | indentation that matches no open block, or grows where no block opens | was indented to no open block | indent a block's lines alike, deeper than its `if`, `elif` or `else` line |
| `notation-3` | a malformed literal: an exponent, `_`, a hex, octal or binary number, a leading zero before another digit, `.5` or `5.`; a string prefix other than `f` (`rb"…"`, `b"…"`), triple quotes, a malformed f-string (an unmatched `{` or `}`, an empty `{}`, a nested f-string, R-SYNTH-78), an unknown escape, a `\u` escape naming a lone surrogate, an unterminated Text, two Text literals side by side | wrote a number or Text in a form the notation doesn't have | numbers are plain decimals such as `0.05`; Text is joined with `+` or an f-string `f"{name}: {amount:.2f}"`, a Number made Text with `to_text`; in an f-string, `{{` and `}}` are literal braces |
| `notation-4` | a statement outside R-SYNTH-51 (R-SYNTH-57's steps): one starting `for`, or a reserved word not followed by `=` or `.` (`while`, a `def` not leading the body, `class`, `import`, `from`, `try`, `with`, `pass`, `break`, `continue`, `raise`, `assert`, `del`, `global`, `nonlocal`, `yield`, `async`, `await`, `match`, …); `;`; an augmented operator (`+=`); several, unpacked, dotted or annotated targets (`x = y = 1`, `a, b = …`, `x.y = 1`, `x: int = 1`); a bare expression that is not its block's last statement | had a statement the notation doesn't have | by form: `def`: put every `def` first, at the top of the body, before any other line, and only for recursion (R-SYNTH-70); `class`: write only the body, and inputs are read by their names; `import`, `from`: builtins need no import, write `floor(x)`, `reduce(…)`; any other: a loop is a comprehension, `sum`, `all`, `any`, `next`, `sorted` or `reduce`, and an assignment is `x = x + 1`, never `x += 1` |
| `notation-5` | a block that doesn't end in a terminal statement (an empty block or branch, a bare expression that is its block's last statement, a header line with anything but `return e` or an assignment after its colon, and an `if` with no `else` and nothing after it included), or a statement after a terminal one; an `if` that assigns in some branch outside R-SYNTH-89's shape, or without an `else` a name not bound before it | had a block that doesn't end in `return` | end each block with `return <expression>`; for an `if` that assigns: end every branch with `return`, or let every branch assign the same names in the same order, once each, and nothing else (`if c: x = 1`, `else: x = 2`, then go on); for a missing `else`: add one that assigns the name, or assign the name before the `if` |
| `notation-6` | a function's name bound again, or a function named like an input or a call binding (R-SYNTH-51); two parameters of one `def` or lambda with one name; a name bound in the reserved form `__v<n>` (R-SYNTH-52); R-SYNTH-89's two closure cases; a `def` named `get`, `keys`, `values`, `entries` or `group_by`, or like one of the notation's own call forms (`len`, `unwrap_or`, `sum`, `all`, `any`, `next`, `sorted`, `reduce`, `decode_json`) or like a builtin that reads as a call (`encode_json`, `split`, `to_number`, `header`, and from grammar 4 `trim`, `lower`, `upper`, `replace`, `starts_with`, `ends_with`, `join`, `split_csv`, `parse_number`, `at`, `slice`, `to_fixed`, and from grammar 5 R-SYNTH-83's Date names; R-SYNTH-70, R-SYNTH-80, R-SYNTH-83, D-195) or an effect operation (`language/14` §6) | bound a name that can't be bound there | use another name; name the clashing binding (at most 40 characters, then `…` if truncated) and say whether it is a function, a call form or reserved, a function named like an input, there twice, or an input or call result a `def` reads (D-210, R-SYNTH-89) |
| `notation-7` | an operator outside R-SYNTH-52: `**`, `@`, `&`, `\|`, `^`, `~`, `<<`, `>>`, unary `+`, `:=`, `is` or `is not` with anything but `None` on its right | used an operator the notation doesn't have | `**` is `pow(a, b)` |
| `notation-8` | an expression form outside R-SYNTH-52 (R-SYNTH-57): a slice with a step, a format spec in an f-string other than `:.Nf` or, from grammar 5, a `%` pattern (`:>8`, `:,`, `!r`, `=`; R-SYNTH-78, R-SYNTH-82), `dict(…)`, an empty dict outside R-SYNTH-75’s exception, a set or `**` inside braces, a tuple anywhere but as the whole right operand of `in` (`return a, b` and `for a, b in xs` except over `.items()` included), a call on anything but a name or an allowed method (`x.f(…)`, `math.floor(x)` otherwise), `*` or `**` arguments, a `lambda` or generator elsewhere than R-SYNTH-52 allows, a comprehension with more than one `for` or `if`, a keyword argument to a catalog builtin or a local function | used an expression form the notation doesn't have | by form: an empty dict, a set, `**m` or `dict(…)`: use dict forms (`{k: v, …}` or `{k: v for x in xs}`); a slice step: no step, write `xs[a:b]`; another f-string format: only `{x:.2f}`-style `.Nf` is supported, otherwise build the text with `to_fixed` and `+`; R-SYNTH-80's method and call hints by form; a tuple: write a list `[a, b]` (a record is `Type(field=value, …)`); a call on `collections.Counter`, `collections.defaultdict` or `itertools.groupby`: use `group_by(xs, lambda x: key)`; a call on `math.…` or `functools.…`: builtins need no import, write `floor(x)`, `reduce(…)`; a keyword argument: a builtin's arguments are positional, and for a local function, a function's arguments are positional; any other inside a call of a name `notation-10` gives a hint: that hint; any other: items are found with `next(…)` and picked with comprehensions |
| `notation-9` | a form of R-SYNTH-52 in the wrong shape: `group_by` without a one-parameter lambda; `next` over a two-name items generator; `sorted` with other than one positional list, a keyword other than `key` and `reverse` or one of them twice (either order is fine), a `key` that is not a one-parameter `lambda` or a `reverse` that is not `True` or `False`; `reduce` other than a two-parameter `lambda` or the name of a function with two parameters, a list and an `init`; `next` other than two arguments whose first is a parenthesised generator whose item is its own variable (`next((x.a for x in xs if p), None)` included); `all` or `any` with other than one argument; `sum` with a generator and other than one argument, and any of these four with a bare generator beside other arguments (`sum(v for v in xs, 0)`, `next(x for x in xs if c, None)`); `decode_json` with other than two arguments (the second is a type, read as an annotation); `len` or `unwrap_or` with the wrong number of arguments, or any keyword argument to one of these forms but `sorted`; a record with a positional or repeated field | wrote a form in the wrong shape | that form's row: `sorted(xs, key=lambda x: k, reverse=True)`, `reduce(lambda acc, x: e, xs, init)`, `next((x for x in xs if c), None)`, `all(c for x in xs)`, `sum(e for x in xs)`, `len(x)`, `unwrap_or(x, default)`, `decode_json(text, Type)`, or `Type(field=value, …)` with each field once; `reduce`, `next` and `sum` add "count the brackets; bind parts to names first" (D-210) |
| `notation-10` | a call of a listed Python built-in that is not a callable built-in of the request's catalog: `max` and `min` with three or more arguments or a keyword, `str` through grammar 4, `int`, `float`, `bool`, `list`, `set`, `tuple`, `print`, `enumerate`, `zip`, `map`, `filter`, `pow`, `divmod`, `isinstance`, `type` | called a Python built-in that isn't one of Velme's | by name: `max`, `min`: `max(a, b)` takes two values, for three write `max(max(a, b), c)`, and `max(xs)` takes a list and is `None` for `[]`; `int`: `round(x, 0, "down")` on a Number, and on a Text the `float` hint (R-SYNTH-80); `float`: `parse_number(s)` gives a Number or None: `unwrap_or(parse_number(s), 0)`; `str` (grammar 4 only; grammar 5 lowers it, R-SYNTH-82): `to_text(x)` or an f-string; `pow`: `pow(a, b)`; `divmod`: `a // b` and `a % b`; `map`, `filter`, `enumerate`, `zip`: a comprehension; any other: none |
| `notation-11` | a list whose item type R-SYNTH-53 can't tell | had a list whose item type Velme couldn't tell | return the list, put it in a record field, or compare it with a typed value |
| `notation-12` | a body over 64 KiB, or lowering to IR nested deeper than 128 or to more than 10 000 nodes (`compiler/21` §7): both counted on the lowered IR while lowering, so `elif` chains, early returns, comprehensions and chained comparisons count at their lowered depth, and a chain's middle operand twice (its copy counted before it is made, R-SYNTH-52); the parser also stops at forms, brackets or operator chains held in chains of another precedence nested deeper than 128 in the text (R-SYNTH-57), so neither it nor lowering recurses past the cap | was too large or nested too deeply | simplify it, or the plan may be too big for one goal |
| `notation-13` | any other syntax error: an unbalanced bracket, a missing `:`, an unexpected token or end of text | had a syntax error | `List<` / `List[` in a `def` header: write `list[T]`; `NAME :` inside a call of a capitalized name that is no type of the request and no `def`: no record type has this name, and a record is `Type(field=value)` with a type of this goal and each field once; of a `def`, a name that is not a notation built-in or call form, or one not read yet: a function's arguments are positional; of a built-in or call form: a builtin's arguments are positional; of `sorted`: no hint (D-210) |
| `notation-15` | a `def` leading the body whose header lacks a parameter's annotation or the `->` result annotation (R-SYNTH-70) | wrote a `def` without types | annotate every parameter and the result: `def f(n: Number) -> Number:`; types are `Number`, `Text`, `Boolean`, `list[T]`, `T \| None` or a record name |

The `notation-15` hint above is the exact grammar 7 retry text (including under `velme/0.4` and
`velme/0.5`). Only under `velme/0.6` (grammar 8) use this text instead:

> annotate every parameter and the result: `def f(n: Number) -> Number:`; types are `Number`, `Text`, `Boolean`, `Date`, `Instant`, `list[T]`, `dict[K, V]`, `T | None` or a record name

The rules are `notation-1` to `notation-13`, and `notation-15` (grammar 4). A `None` test on a value that can't be `nothing` is not a notation rule (an
earlier draft's `notation-14`, withdrawn, D-157): it lowers to `eq` like any other (R-SYNTH-52), the validator rejects
it with `types-14`, and velme-synth adds that finding a notation hint (R-SYNTH-59).

**R-SYNTH-55** Parser and lowering. A hand-written module of `velme-synth` (not a crate) with its own fuzz target. It
is a pure function of the body text and the request: deterministic, total (every text gives one IR expression or one
rejection, chosen by R-SYNTH-59), never panics, never recurses past the depth cap, and stops at the node cap, so its time is linear in the body. A rejection is a validation stage of its own, `notation`, before stage 1, so two attempts share a cause when they
break the same `notation-N` rule (R-SYNTH-31, where it belongs to the "reply that isn't a body" row). The retry turn
gives the rule's line and column in the body, its words, its hint and the failing lines (R-SYNTH-56); the learner's
`VL0403` gives the words only and never repeats the body's text (R-SYNTH-22). Lowering keeps, beside the IR and never in it, the span of the notation
each node came from, so a validator finding at a JSON path under `/body` is reported in the retry turn at the line and
column of the innermost node at that path, and R-SYNTH-49's hints name the notation's forms (an input read by its name,
a field as `x.f`) in place of nodes. The grammar version is a constant, bumped with any change to the parser, these
tables or the type rules lowering consults (R-SYNTH-58) that can change the IR or the rejection a body gives for a
released grammar. Grammar 5 was amended before release (D-251). The grammar version enters `input_version` (R-SYNTH-40), so it enters
`synthesis_key` and the replay fixture's name (R-SYNTH-43): a recorded body is never lowered again by another grammar
(D-93, D-97). The decimal integer is bumped by one. Narrowing uses `7`, the earlier Python forms of R-SYNTH-89 use `6`, dates use `5` (R-SYNTH-82), the text rules use `4`
(R-SYNTH-78–81, D-232), the map rules use `3`, and grammar `2` added `def` (D-182, D-217). An LLM provider's options
hash (R-SYNTH-40) gains, in `notation` only, the members `"notation_grammar": "<version>"` and `"notation_prompt":
"<hex>"`, the BLAKE3 of `notation.txt`'s bytes as lowercase hex (R-SYNTH-56), so other formats keep their keys and an
edit to `notation.txt` re-keys only `notation` builds. For external notation requests, `input_version` is
`0.2+reply_format=notation@<grammar>`. After lowering, a body takes the
`ir-json` path unchanged: the canonical-number check (`bad-number`), assembly (R-SYNTH-10) and the validator. The fuzz
target is `notation` (`fuzz/fuzz_targets/notation.rs`, in CI's `FUZZ_TARGETS`, AC-QA-06; the fuzz crate depends on
`velme-synth` with `default-features = false`): any input that is UTF-8 (other input is skipped, since a body is a JSON
string) as the body of each goal of `tests/golden/ir/goals.velme` give a lowered body or a rejection, never a panic; a lowered body is lowered
again to the same canonical IR and then validated, and every pointer `infer_list_types` or the validator reports
resolves to a span. Its corpus, `fuzz/corpus/notation/`, starts from the golden bodies of AC-SYNTH-50 and AC-SYNTH-51
and is replayed by `cargo test` on stable.

**R-SYNTH-59** Order, place and feedback. A body gives one rejection, the first in this phase order, each phase
deciding only its own rules:
1. size: the 64 KiB check (`notation-12`);
2. lexing and parsing: the first error the lexer and parser meet reading from the start (the parser takes tokens as
   the lexer makes them, so it stops at whichever error comes first in the text, R-SYNTH-50, R-SYNTH-57). This phase
   decides `notation-1` to `-5`, `-7` (`is` with anything but the token `None` on its right included), `-15`, `-8` but for a
   keyword argument to a catalog builtin or a local function, `-9` for the forms its callee token tells (`len`, `unwrap_or`, `sum`, `all`,
   `any`, `next`, `sorted`, `reduce`, `decode_json`), `-12` for nesting, and `-13`;
3. lowering, for a body that parses: the first error in lowering order (R-SYNTH-52) among the rules that need the
   request: `notation-6`, `-5` for an `if` that assigns a name not bound before it and has no `else`, `-8` for a keyword argument to
   a catalog builtin or a local function, `-9` for a record and for `reduce` with a name, `-10`, and `-12` for the IR caps;
4. typing: the `infer_types` finding R-SYNTH-58 picks, `notation-11`, and `-12` when the nodes its rewrites add pass a cap.

A span is a byte range of the body. A rule's span is: for `notation-1` the character; `-2` the line's indentation;
`-3` the literal (an unterminated Text from its quote to the line's end); `-4` the token R-SYNTH-57 decides it by
(`for` or the reserved word, `;`, the augmented operator, the second `=`, the `,` or `:` after a first `NAME`), or the
bare expression; `-5` the bare expression, the token after a header's colon, the statement after a terminal one, the `if` of one that needs an `else`, or
else the header token (`if`, `elif`, `else`) of the block that lacks its `return` or doesn't assign as the first assigning one does, and for the top level, which has no
header, the end of the text (an empty body included); `-6` the binding name; `-7` the operator; `-8` the token
R-SYNTH-57 names, or a keyword argument's name; `-9` the call, from its name to its `)`; `-10` the called name; `-11`
the list; `-12` the body's start, whatever the cause; `-13` the unexpected token, or at the end of the text the last
line's end; `-15` the `def` token. A place is shown as `line L, column C`, both from 1, at the span's start, the column counting Unicode
scalar values from the line's start. A validator finding's place is that of the innermost lowered node at or above its
JSON pointer (R-SYNTH-52's spans).

In the next request (§3.1), the diagnostic of a notation rejection, and of a validator finding with a place, carries
`at` (`{"line": L, "column": C}`, both integers of at least 1, no other members) and `quote` (the body lines its span
covers, at most 3, each cut to 160 Unicode scalar values; in the request schema `maxItems` 3 and `maxLength` 160), and
no `path`; a finding with no place keeps its `path`. Both members are optional and absent outside `notation`, so other
requests keep their bytes (D-156's rule for `request_version` `0.2`). Only the latest attempt's diagnostics carry them:
the primary diagnostics `retry_history = "latest"` carries from earlier attempts (R-SYNTH-37) keep neither `at` nor
`quote`, since their bodies are not resent, nor a `path` they didn't have. The retry turn renders a diagnostic with
`at` as `- VL0401 at line 3, column 9: <message>`, then each quoted line as `  | <line>`, then the detail with the
hint. A notation rejection's message is ``Velme couldn't read the body: it <words> (notation-N).``; its `VL0403` line
and `--verbose` entry say ``the body <words> (notation-N)``, with no place and no quote (R-SYNTH-22). A `body` that is
not a string is ``the reply had a body that isn't a string``, log cause `body-not-string` (R-SYNTH-10, R-SYNTH-23).

In `notation`, R-SYNTH-49's hints name the notation's forms, and velme-synth replaces or adds the hints below. A finding's words show the name the author wrote, and `//` or `%`, never a `__v<n>` (R-SYNTH-89). Findings with the same words for the
same part of the body are given once. Each is
chosen from the finding's rule id, the validator's subject and the notation form the node at the finding's pointer was
lowered from, which lowering records beside its span; never from a message's text:
- `names-7`, `names-8`: an input or call result is read by its name, a field as `x.f`;
- `names-11` on an operator name: its notation (`add` is `a + b`, `not` is `not a`, `is_empty` is `x is None` for an
  optional and `len(x) == 0` for a list or Text); on the goal name of one of a composite's calls: ``that goal is
  already called: its result is the name `<binding>` ``;
- `names-11` on `defaultdict`: use `group_by(xs, lambda x: key)`;
- a type failure on a collection node lowered from direct iteration over a Map: “iterate `m.keys()` or `m.items()`” (D-218);
- a type failure on `entries` lowered from `order.items()` when `order` is a record with an `items` field: “`items` is a field; drop the `()`”;
- `types-12` (the validator's help replaced): ``this may be `None` here: put `if x is None: return ...` before it, or read `unwrap_or(x, d).f`; name a call's result or an item `xs[i]` first``;
- `types-14` on an `eq` or `ne` lowered from a `None` test (R-SYNTH-52): ``only an optional `T?` can be `None`; test a
  list or Text with `len(x) == 0` ``;
- `types-15` on `add` with a Text operand: `+` joins two Texts or two lists, and for a Number make it Text with `to_text(x)` or write an f-string
  `f"{a}{x}"`; on `sub`, `mul` or `div` with a Text operand: `- * /` are for Numbers only, and the same for `//` and `%`
  (`types-32` on their function); on a comparison lowered from `min(a, b)` or `max(a, b)`: they take two Numbers or two Dates; on an `or`: ``a default is
  `unwrap_or(x, d)`, not `x or d` ``;
- R-SYNTH-80's text hints.

**R-SYNTH-56** Token cost. The notation exists to cut tokens (D-152), so its request is held to a budget:
- no IR JSON schema is sent: `write_goal`'s input and `ollama`'s `format` are the `{"body": string}` reply schema (or
  the question object), and `schema_in_prompt = "full"` adds only that schema;
- the prompt's notation reference is a summary of the R-SYNTH-51 and R-SYNTH-52 tables, one line per group of forms,
  plus the lines saying where the notation differs from Python (exact decimals, `/`, `round`, name a call's result to
  reuse it after a test, no truthiness); never the grammar of R-SYNTH-50 or the rejection table of R-SYNTH-54. The IR node lines
  (R-SYNTH-35) and the rules spelled as nodes are left out, and the worked examples (D-104) are written in the notation.
  That text is `crates/velme-synth/prompts/notation.txt`, hashed into the options member `notation_prompt`
  (R-SYNTH-55), not into `prompt_version`, so an edit to it re-keys only `notation` builds (D-157, a narrow exception
  to D-97). It has three parts, split at the lines `--- composite task ---` and `--- retry ---`. In `notation` the
  first replaces the template from `Output contract` through the worked examples; the second replaces the composite
  template's task paragraph (its lines from `Task:` up to the `Goal:` line); the third replaces the retry turn's last
  line (`Return the corrected …`). The allowed builtins leave out the collection primitives (forms of the
  notation);
- the fixed prefix (R-SYNTH-34: the `anthropic` system prompt and tool definitions, then the prompt through the
  allowed builtins) stays within about 1.5k tokens, checked in bytes by AC-SYNTH-55, R-SYNTH-71's `def` lines
  included;
- the feedback for a notation rejection, or for a validator finding with a span, quotes only the body lines that span
  covers (at most 3, each cut at 160 Unicode scalar values) beside the rule, never the whole body again; the carried reply itself
  is history, sent as received (R-SYNTH-37, R-SYNTH-44). The quote goes only to the model that wrote it, never into a
  diagnostic, the log or `--json` (R-SYNTH-22).

**R-SYNTH-69** Local functions in the notation (grammar 2 on, D-182, D-217). `def` blocks lead the body, before any other
statement, and need annotations: each parameter and the result take `Number`, `Text`, `Boolean`, `Date` from `velme/0.4`, `Instant` only under `velme/0.6`, `list[T]`,
`T | None`, `dict[K, V]` or a record name of the request (R-SYNTH-57). They lower to one `letfn` at the body's root, a call of a
function to `apply` (R-SYNTH-51, R-SYNTH-52), so a function may call itself and the others, and sees the inputs, the
call bindings and its parameters (R-IR-31). A one-line `def … -> T: return e` follows R-SYNTH-51's branch rule. A
domain name in an annotation lowers to the domain's base type, as declared types are their base in the body
(R-IR-25). An annotation naming no type of the request lowers to a record name, which the validator rejects as
`names-6` with its did-you-mean hint. In a `def`, the result annotation is the expected type of every `return` and the parameters' annotations type
their uses, so a `[]` takes its type from them (R-IR-25's expected-type pass). Recursion is the notation's only use
for `def`; `while` and `for`
statements stay `notation-4` (R-SYNTH-51's alternatives: comprehensions, `sum`, `all`, `any`, `next`, `sorted`,
`reduce`).
**R-SYNTH-70** Rejections for `def`. A `def` leading the body whose header lacks a parameter's or the result's
annotation is `notation-15`. A `def` anywhere else (after another statement, or inside a function's or a branch's
block) is `notation-4`, whose hint for `def` now says to put every `def` first, at the top of the body; grammar 1's
hint ("write only the body") no longer applies to `def`. A `def` named like one of the notation's own call forms
(`len`, `unwrap_or`, `sum`, `all`, `any`, `next`, `sorted`, `reduce`, `decode_json`, R-SYNTH-52), or like the builtins `encode_json`, `split`, `to_number` and `header` (and from grammar 4 R-SYNTH-80's twelve), or named `get`, `keys`, `values`, `entries` or `group_by`, or like an effect operation (`now_ms`, `fresh_seed`, `read_text`, `list_files`, `fetch`, `fetch_text`, `language/14` §6), is `notation-6` at its name, since a call
to it would read as the form (D-195); a name of a record type or domain is the validator's (R-IR-31). `while` and `for` statements stay `notation-4`.
**R-SYNTH-71** The prompt's notation reference (`notation.txt`'s first part, so the fixed prefix) gains 283
bytes for `def` (2,611 to 2,894, P4f's measure): one form line, "prefer comprehensions, `def` only for recursion" in it, and one example.

*Informative (grammar 1):* the first part of `notation.txt` is 2,611 bytes (the whole file 2,865), of which the notation reference
is 1,443 and the worked examples 555, about 600 tokens together at about 3.3 bytes a token. It replaces 4,373 bytes of
the `ir-json` leaf prompt (the output contract, the 20 node lines and the JSON examples), and the collection
primitives' 629 bytes of builtin lines go too, so the leaf golden goal's prompt prefix falls from 5,874 bytes to about
3,500, and the tool's reply schema from about 10 KB to under 0.5 KB. With the system prompt and tool definitions the
notation's fixed prefix is about 1.1–1.2k tokens, just above the 1,024-token minimum a prompt cache needs, so a later
trim can drop it below and lose caching: P0e compares arms in billed-equivalent tokens, from the cache counts of the
synth log v2 (R-SYNTH-23, D-155), not in raw input tokens. The 10 loan goals of AC-SYNTH-50 are 2,547 bytes of
notation, 2,808 as `{"body"}` replies, against 13,319 bytes of canonical `ir-json` replies: the output is 4.7 times
smaller.

*Informative, the implementation's shape* (names are the implementer's to keep or change; behaviour is the rules'):
`velme_synth::notation`, a module (`src/notation/`: `lex`, `parse`, `lower`), exports `GRAMMAR_VERSION: &str = "7"` for earlier files (select `8` only under `velme/0.6`, R-SYNTH-92)
and `lower(text: &str, request: &SynthRequest, ir: &velme_ir::Request<'_>) -> Result<Lowered, Rejected>`, where
`Lowered { body: velme_ir::Node, spans }` answers `spans.at(pointer) -> Option<Span>` (R-SYNTH-59),
`Rejected { rule: Rule, span: Span, hint: Option<String> }`, `Rule` is the closed set `notation-1..13` and `notation-15` with `id()`,
`words()` and its hint (fixed, or chosen by form for `notation-4`, `-8` and `-10`), and `Span { start, end }` is a byte range; `locate(text, offset) -> (line, column)` and
`quote(text, span) -> Vec<String>` serve R-SYNTH-59. `velme_ir::infer_types(body: &mut Node, request: &Request<'_>, pointers)
-> Inferred`, the untyped lists, the types at `pointers` and the ordered rewrites, is R-SYNTH-58, built on the per-kind typing functions of `validate.rs`'s stage 4;
the notation's policies (which forms exist, `None` tests, hints) stay in `velme-synth`, so `velme-ir` gains no notation
type. The fuzz crate depends on `velme-synth` with `default-features = false`.
`ReplyFormat::Notation` is named `notation` (`from_name`, `name()`, the request schema's enum) and its reply schema is
`{"anyOf": [{"type": "object", "properties": {"body": {"type": "string"}}, "required": ["body"]}, <question>]}`
(R-SYNTH-36). `AttemptDiagnostic` gains `at: Option<{line, column}>` and `quote: Vec<String>`, both
skipped when empty. No `MalformedReason` is added: a notation fault is a reply's, not a response's (R-SYNTH-07).

## 5. Retry loop

```
attempt 0 ─► validate (21 §6) ─► verify (§6) ─► accepted
     ▲             │ fail              │ fail
     └── diagnostics appended as a new turn (max_retries = 3)
```

**R-SYNTH-11** On a validation or verification failure, the diagnostics (code, message, JSON path, and for check
failures the input, the assertion and the actual values) are appended as a new turn and the provider is asked again
(which earlier replies the turn carries, and when the loop stops early: R-SYNTH-37). For LLM providers the turns are
real conversation turns: each carried reply as an assistant turn, then one user turn with the diagnostics, rendered
by the template's retry text (D-95); `anthropic` sends a carried reply as the tool call it was and the diagnostics as
that call's result (R-SYNTH-44, D-150).
At most `max_retries` (default and cap: 3) retries follow the first attempt. A whole-run cap rejects the candidate
with `VL0611` in the retry feedback. If retries end and every completed candidate crossed the cap, the goal fails
with `VL0611` (D-261).
**R-SYNTH-12** Transport errors (`RateLimited`, `Unavailable`, `Timeout`) are retried up to 2 times per attempt and do
not consume a synthesis retry, except that the LLM providers (`anthropic`, `ollama`) never retry a `Timeout` that struck
after the request was sent: a generation that ran out of time would only run out again, so the attempt ends with
`VL0404` at once (D-110). An operating-system `TimedOut` error counts as such a timeout: the client's own connect limit
fires long before the operating system's, so it strikes mid-exchange (D-129). The waits are 1 s then 2 s with no jitter;
a `RateLimited` with `retry_after` waits that long instead, at most 30 s. The sleep is injected, so tests take no wall
time (D-95).
**R-SYNTH-13** When the goal's own retries end, it fails with `VL0403`, whose message states the cause (R-SYNTH-31).
If every completed candidate crossed the whole-run cap, the goal diagnostic is `VL0611` instead (R-SYNTH-11, D-261).
If the project-wide provider call quota prevents the next retry, the goal fails with `VL0403` naming
`max_calls_per_build` (R-SYNTH-21), even if every completed candidate crossed the whole-run cap. `--verbose` adds
every attempt's diagnostics when the goal's own retries end. Failed synthesis leaves the source `plan` unchanged and
writes no candidate to the artifact store or lock. Under R-ART-22, if a rebuilt child causes a locked ancestor to
cross the whole-run cap and recovery finds no verified replacement, the build pins the rebuilt child and drops the
capped ancestor in the same lock write (D-261).
**R-SYNTH-31** The learner never needs `--verbose` to know what to fix. Each failed attempt has one primary diagnostic
(R-SYNTH-15 for verification, otherwise the first in R-CMP-16 order). Two attempts share a cause when that diagnostic
has the same code and names the same check, example or validator rule (same stage and rule name, whatever the JSON
path, D-95), whatever the input; every `Malformed` reply is one cause (R-SYNTH-07). A rule broken at two different
places still counts as one cause even when the loop goes on (R-SYNTH-37). `VL0403` reports the cause
shared by the most attempts, ties going to the later attempt, says how many attempts it covers, and takes its details
(input, values) from the latest attempt with that cause. Each other cause is one note, in first-seen order.

| Cause | Message names | Help suggests |
|---|---|---|
| `VL0502` | the example: given, got, expected | check the example, or say in the plan how that case is handled |
| `VL0501` / `VL0503` | the check and its counterexample (R-SYNTH-19) | say in the plan what happens for that input, or narrow the check with `if … then …` (D-6) |
| `VL0401` / `VL0402`, a built-in that doesn't exist or is called wrongly (`names-11`, `types-6`, `types-7`, `types-25`, `types-26`) | the validator rule that kept breaking | the plan may need more than the listed builtins can do: simplify it or split the goal |
| `VL0401` / `VL0402`, a body too large (`structure-1`, `structure-3`, `resources-*`) | the validator rule that kept breaking | the plan may be too big for one goal: simplify it or split the goal (D-103) |
| `VL0401` / `VL0402`, a reply that isn't a body (`schema-1`, or no `body`, or not JSON, a `Malformed` reason, a `notation-N` rule, R-SYNTH-07, R-SYNTH-54) | what was wrong with the reply, in Velme's words | the AI helper's reply wasn't in a form Velme can use: build again, or try another model (D-103) |
| `VL0401` / `VL0402`, any other rule | the validator rule that kept breaking | the AI helper's code didn't fit the goal: build again, or add an example that shows the result (D-103) |
| `VL0801` | the capability asked for | add `{effect}` to the goal's `effects` line, or take the need out of the plan (INV-4, R-GOAL-24) |
| `VL0602` | the operation and input | say in the plan what should happen in that case |
| `VL0601`, `VL0604`..`VL0606` | the limit and the input | make the plan do less work per input, or split the goal |
| `max_calls_per_build` reached (R-SYNTH-21) | the limit and its value | raise it in `[synthesis]`, or build fewer goals at once |
| stopped early: two attempts in a row with the same cause and, for a rule, the same place when known (R-SYNTH-37) | that cause, as in its row above, and "stopped after N attempts" | as that cause's row; `stop_on_repeat = false` retries anyway |

The message and notes quote only what Velme produced: codes, rule names, check and example source, inputs and
computed values. Reply text from the provider never appears in them (R-SYNTH-22).
**R-SYNTH-32** A question reply ends synthesis of that goal at once, with no further retry, and the goal fails with
`VL0407` showing the question. The build never waits for an answer: the learner writes it into the goal, as an
example that shows it or else in the `plan` (language/12 §8.4). Either changes the goal's `contract_key` (runtime/32
§2), so the next build synthesizes it again and the choice stays in reviewed source (INV-3); an example is also
verified. Other goals in the build continue. A question is never written to the store or the lock
and is never cached.
**R-SYNTH-33** The question is untrusted text (R-SYNTH-22). Control and format (`Cf`) characters other than bidi
controls, newlines and ANSI escapes included, become spaces and whitespace runs collapse to one; bidi controls are
kept and escaped when shown (R-CLI-17, D-108). The result must then be 1..=280 Unicode scalar values, or the reply
is a failed attempt with `VL0401`. It is shown only as a note, quoted and labelled as the AI helper's question, and as
a plain string in `--json`.

**R-SYNTH-49** The diagnostic a retry carries for a name or field the goal doesn't have says what is there and which
node reads it, from the request alone, with the node named as the reply is asked to spell it (the notation's forms in `notation`, R-SYNTH-55). For `names-7` and `names-8` it lists the goal's inputs with their types (each read with
an `input` node) and, for a composite, the call bindings (each read with a `local` node); for a dotted name it says that
a field is read with a `field` node over the `input` node, or over the `local` node when the name starts at a call
binding; for `names-9` and `names-10` it lists the fields of the record named; for `types-15` on `add`, `sub`, `mul` or
`div` with a Text operand, that these are for Numbers and Text is joined with `concat` or `add` on two Texts (R-IR-37), and for no other operator or
operand, nothing; for a `names-11` name that is an operator of the schema, that it is written as a `binary` (or `unary`)
node with that `op`, and for any other name, the built-ins that the request's catalog lets a `builtin` node
call (not the collection primitives). The validator reports what a finding is about as data, not text, so the hint never
depends on parsing its message. Each distinct hint is sent once per attempt, on the first finding that has it. Nothing
of the reply's own text is repeated in a hint (R-SYNTH-22) (the failing lines a notation retry quotes, R-SYNTH-56, are not a hint) (D-104).

**R-SYNTH-85** Carriage returns. From grammar 6, `\r` in a Text literal or an f-string is a carriage return, as `\u000D` is
(R-SYNTH-50, R-SYNTH-89). Grammar 5 rejected `\r` with a hint to write `\u000D` (D-253); that hint is gone.

**R-SYNTH-86** Locked mutation verification requires current locks for every selected goal, the ordinary source
and lock checks, including example consistency (R-CHK-17), and a passing baseline replay for every selected goal.
All preconditions must pass before the first candidate replay. Completed ordinary precondition failures keep their
diagnostics in source order and their R-CLI-16 exit precedence. A precondition failure or abort yields no analysis
(D-257).

- Each goal has one canonical suite generated from its original contract identity. It starts with all `E` source
  examples in order, including distinct `given` fixtures, followed by the accepted generated inputs for
  `G = max(0, 64 − E)` slots (R-SYNTH-18). Generated cases enforce the output domain and checks.
- Each valid candidate (R-IR-39) is bound ephemerally as the root through the real scheduler, with its children
  coming from the locked artifacts (R-CMP-20). The reference interpreter always runs the suite. Each replay
  checks the root once and starts with fresh effective goal budgets and run counters. Root-check fuel counts
  toward both the invocation budget and the whole-run fuel limit, with that limit resolved before ordinary
  verdicts (R-CHK-08, R-RUN-31). Each replay uses the original case's
  verification effect handler, including its exact `given` matching or original contract key and generated-case
  index. Verification calls no provider, performs no live effect and persists no candidate.
- The first rejection in suite order classifies the candidate. `VL0501`, `VL0502` and `VL0504` are contract
  catches. After successful output-domain validation, evaluate the root checks once within the case budget,
  even if the answer mismatches the example. The JSON output-size cap (`VL0606`) is part of output-domain
  validation and is enforced before the root checks. A deterministic runtime stop in that case, including `VL0601`,
  `VL0505`, `VL0608` or `VL0611`, takes precedence over a contract catch. If both the check and the example
  comparison finish and fail, report `VL0501 CheckFailed` ahead of `VL0502 ExampleFailed` (D-258).
  Both verdicts record the diagnostic code and the rejected case's kind (example or generated) and zero-based
  index within that kind. `VL0611` carries no winning-limit detail. A candidate with no rejection survives,
  and a candidate with no cases is untested.
- One watchdog covers the command, including preflight and baseline replay, and defaults to 300 s.
  Either the command or a per-case watchdog aborts the analysis with `VL0603` alone, exit 3, and no partial
  report. An observed `VL0607` or evidence of a live effect takes precedence and aborts with an internal error.
- Goals, candidates and cases are processed in canonical order, and candidates run serially. Jobs only controls
  scheduler concurrency and never changes result bytes. Each goal report carries its locked artifact hash and
  language version, example and generated input counts, attempted, invalid, duplicate and omitted slot counts,
  and caught, stopped, survived and untested totals. Each attempted slot contributes once, as a valid candidate,
  an invalid candidate or a duplicate. Each valid candidate carries its catalogue JSON Pointer, operator token
  and verdict.

**R-SYNTH-88** Shortcut probe (D-374). It asks whether a goal's checks and examples would accept a simple answer that
needs no reading of its `plan`. It has the preconditions, suite, watchdogs, failure precedence and isolation of
R-SYNTH-86, and always runs on the reference interpreter.

- A shortcut is an answer put in place of the accepted one. It is not IR. It stands for a body that performs the same
  effects and spends what the accepted one spent. The accepted body runs once for each case, and each shortcut is then
  judged on what that case kept: its inputs, the values its calls returned and the fuel and memory the body spent. Only
  the result changes. The answer passes a case as a candidate's own would under R-SYNTH-86: the output-domain walk with
  its size cap, the root checks, then the example comparison. The walk and the checks count toward the invocation's
  budget and the whole run's. An answer equal to the accepted one passes, since the baseline already judged it.
- Any rejection or deterministic stop means the shortcut didn't pass, and the probe goes on with the next one. `VL0607`
  or a watchdog aborts the command.
- Only cases the accepted body completed count. A case omitted for reaching a `send` (R-SYNTH-73) doesn't. With no
  completed case, nothing is tried.
- The shortcuts, in this order:
  1. **Example table**, when the goal has at least one example and at least one generated case completed. It gives each
     example's expected answer on that example's own case, and one constant on every generated case. The constants tried
     are the distinct expected answers in source order, then the zero value if the output type has one. The one reported
     is the first that passes and differs from the accepted answer in some case, else the first that passes. On the
     examples alone a table passes by definition, so it says nothing about the goal. The report of a passing table asks
     for a check, never for another example, which the table would include.
  2. **Input**, once for each parameter whose type equals the output type, in signature order: the argument, unchanged.
     The comparison ignores domains, at any depth outside a record, since the output-domain walk decides. `T` and `T?`
     are different types.
  3. **Zero**: `0`, `""`, `false`, `[]`, `nothing`, or a record whose fields all have one. A `where` domain has the one of
     its base type. `Date` and a `one of` domain have none, so it isn't tried for them.
- Nothing is tried for a wired goal. The compiler writes its IR (R-IR-39), so a shortcut could not be locked.
- Each goal reports how many examples and generated inputs completed, the shortcuts tried and those that passed every
  case. A passing table carries its constant. Each passing shortcut carries the first case, in suite order, where its
  answer differs from the accepted one, with the inputs and both answers. If there is no such case, the answers were the
  same in every case: either the goal is that simple or the test inputs are too narrow.
- Goals, shortcuts and cases are processed in order, one at a time. The report is the same for every `--jobs` value (INV-3).
- The set of shortcuts, their order and the constants are not frozen per `language_version`, unlike the catalogue of
  R-IR-39, because nothing stored depends on them. Reports from different Velme versions may differ.

A shortcut that passes with a different answer somewhere shows that the checks and examples leave the goal open. None
passing isn't proof that they are strong, since only these few are tried.

## 6. Verification pipeline

A candidate becomes an artifact only after every step passes, in order:

| Step | Check | Failure |
|---|---|---|
| 1–7 | IR validation stages (21 §6): schema, structure, names, types, capabilities, call graph, resources | `VL0401`/`VL0402`/`VL0801` |
| 8a | every example/generated input passes the runtime's fuel-charging input membership walk (R-RUN-28) | `VL0607` for non-membership; budget codes retained |
| 8b | every example/generated input executes within budget through `ChildRunner` | `VL06xx` |
| 8c | each goal output passes deep domain membership before any checks/example comparison (R-RUN-26) | `VL0504`, wrapped as `VL0503` by R-SYNTH-15 |
| 8d | every `examples:` item matches (D-7) | `VL0502` |
| 9 | all `check`s hold for every example and generated input | `VL0501` |

Ordinary verification applies the per-invocation output-size limit (`VL0606`) before evaluating the root's checks.
A whole-run cap crossed before the watchdog fires takes precedence over an example mismatch or check failure.
With no cap latched, an observed watchdog abort takes precedence over those failures.

**R-SYNTH-14** Verification executes on the reference interpreter with the goal's effective budget, through the
`ChildRunner` trait `velme-runtime` implements and passes in, so `velme-synth` never depends on the artifact store
directly (D-54, `compiler/20` R-CMP-20). The runner takes the whole candidate goal and one input and runs it through
`velme-runtime`'s own scheduler, a composite's real, already-accepted children (R-SYNTH-01) included; `velme-synth`
never calls back once per child, so wave order and argument evaluation (`runtime/30` R-RUN-17, D-91) exist in one
place (D-98). A `VL0603` from the watchdog is never a verdict on the candidate (D-51): the goal ends at once with
`VL0603` (exit 3), nothing is stored, no further call is made for it, and its ancestors get `VL0409` (R-SYNTH-42,
D-93). Verification never performs an effect: the runner gets the stub handler for an example (R-SYNTH-72) and the
generated handler for a generated input (R-SYNTH-73), never the real one (R-SYNTH-74).
**R-SYNTH-46** Paste always excludes previous cached IR, even without a protected literal match, and
carries only screened codes and locations (R-SYNTH-87). For the other providers, when re-verification after a child changed (runtime/32 R-ART-22) fails, the ancestor's first request
carries the previous artifact's IR and that failure's diagnostics as an earlier attempt in `attempts`, as a retry turn
would; this uses up no retry. The learner sees the failure as a note naming the child that changed (D-95).
This also applies when the previous artifact crosses the whole-run cap (`VL0611`, D-261).
For a goal with transitive `send`, D-278 and D-292 require a literal check before including the cached IR. Compare its
string and number literals to the exact values of authored send stub operands and responses in the goal's and every
descendant's examples, including raw body text, JSON-decoded values and header values. Text needs at least four UTF-8
bytes. Numbers need at least four digits in canonical decimal form, excluding the sign and decimal point. Booleans
never match. One match replaces the IR with D-278 structural feedback (case indices, codes, fixed operation and refusal
labels, and at most one 256-byte fixed note per operation). With no match, keep the full IR and the same request bytes.
Synthesis replay makes the same decision. Goals without transitive `send` keep their request bytes and synthesis
identity (R-SYNTH-38, R-SYNTH-40, R-SYNTH-68, D-281). Exact diagnostics remain local.
**R-SYNTH-47** A candidate that passes verification but that the store then refuses (runtime/32 R-ART-10, R-ART-11) is
`VL0607`, a Velme bug, not a failed attempt (D-93).
**R-SYNTH-15** A whole-run cap ends the verification case with `VL0611` (R-RUN-31, D-260). An unlocked build can
try later store hits and continue to synthesis under the ordinary retry limits (R-SYNTH-11, D-261). Locked build
surfaces `VL0611` directly. The watchdog stops verification and aborts the goal with `VL0603` (R-SYNTH-14), and a
budget stop in an input's entry walk ends the goal before its first request (R-SYNTH-63). Other failures in steps 8–9
wrap as `VL0503 VerificationFailed` with the first failing case (examples before generated inputs, then generation
order) as the primary cause.
**R-SYNTH-16** Only a fully verified candidate is eligible for the artifact store (runtime/32 R-ART-11).

### 6.1 Effects in verification (v0.3, D-178)

**R-SYNTH-72** `given` stubs. For `send`, match the exact operation and operands over the example tree.
Each outbound operation kind used by a goal must run at its root in a passing author example with its
exact fixture. Missing coverage is VL0505 naming the operation. An example's `given:` lines
(`language/10` R-SYN-28: `op(literals) == literal`, typed against the operation catalog) answer effect operations by (operation, arguments) for the whole run tree of that
example, its children's invocations included. An effect the example performs with no matching stub is `VL0505`,
quoting the exact call so it can be copied; the rule is strict for `now_ms` and `fresh_seed` too (P-3). Unused stubs
are not an error. A stub naming an effect outside the goal's subtree is `VL0310`, found by `velme check`. In a build,
a `VL0505` is a failed attempt, like `VL0502`: wrapped in `VL0503` and retried. Legacy provider feedback
quotes the call and the stubs given (the candidate may have built a URL the author didn't stub). For a send
verification case, provider feedback follows R-SYNTH-74 and the exact call and stubs stay in local diagnostics.
R-SYNTH-31's same-cause rule ends the goal with `VL0403` at once when two attempts in a row miss the same call, since that is likely the author's omission,
naming `VL0505` and the call. Its same-cause key is VL0505 plus operation and canonical arguments across
examples; it obeys `stop_on_repeat` (R-SYNTH-37). Calls use pasteable Velme source escapes. Help supplies `…`, or
`HttpResponse(status: 200, headers: [], body: "…")` for `fetch`; only the first missing call in D-9 order is quoted.
Under `velme test` against a lock it is `VL0505`, exit 3.
**R-SYNTH-73** Generated effect results. A valid `send` in a generated case stops dependent work and
requests omission. Independent work continues in deterministic failure order. A reached check or
evaluation failure, including malformed or over-cap outbound operands, takes precedence. The fixed whole-case
outbound operation ceiling is 500 under RFC 0007 §6; crossing it stops the verification run with VL0611. Report
the goal and omitted count with a hint to add author examples in human and JSON output. In a generated case (§7 stages 2–4), each `read_text`, `list_files`,
`fetch_text` and `fetch` is answered by a draw from a stream seeded by the goal's `contract_key`, the case index, the
operation and its canonical arguments only (R-SYNTH-17), never the invocation path or ordinal. The same operation with
the same arguments therefore answers alike in that case whichever invocation asks first, so memoization holds by
construction and doesn't depend on scheduling (INV-3). Only `fresh_seed()` keeps the invocation path and ordinal
(`runtime/30` R-RUN-05): it has no arguments, and its real values differ per call. `now_ms` is drawn once per case.
Only under `velme/0.6` derive both `now()` and `today()` from that same `now_ms` draw as in
R-GOAL-31. Neither consumes a new draw or stream (D-407).
Each value is drawn of the operation's result type as R-SYNTH-48's generator draws that type, except the listed ranges. Stream seeding, accepted generated case indexing and draw order are frozen by D-203. The draws, part
of the generator R-SYNTH-48 freezes:

- `now_ms`: a whole number in [0, 4 102 444 800 000];
- `fresh_seed`: a whole number in [0, 2⁶³);
- `read_text`, `fetch_text`: a `Text?`, so `nothing` or a Text;
- `list_files`: a `List<Text>`, then sorted in byte order and de-duplicated (stubs remain verbatim);
- `fetch`: an `HttpResponse` (its headers with lowercase names), its status then overridden by one drawn uniformly
  from 200, 201, 204, 301, 302, 304, 400, 401, 403, 404, 410, 429, 500, 502, 503 and 504.

The `OutputFile`s a verified goal returns are never staged or committed (R-RUN-33, D-203).
**R-SYNTH-74** Build, test and lock re-verification (runtime/32 R-ART-22) **never perform an effect**: they use only
the stub and generated handlers, need no grant, and keep INV-7. An example's stubs enter `contract_key` as part of
`examples` (runtime/32 R-ART-30), and R-ART-28's input string for an example with stubs is
`{"given": […], "inputs": …}`. The prompt shows stubs separately from `Example.source`, which remains only `Goal(args) == expected`.
Each line is `op(args) == result`, the result canonical JSON cut only when over 1024 bytes, at the last UTF-8
character boundary at or below 1024 bytes, with `…` appended; arguments are never cut. Show at most 16 lines or
4096 rendered bytes per example, whichever comes first, then `… and N more given`. External `given` values are
sent whole for the legacy effects. Exact authored `send` operands and results stay local. Provider
feedback for cases touching outbound fixtures, including caller checks, nested failures and omission
retries, contains only case indices, codes, fixed labels and fixed notes of at most 256 bytes per
operation (RFC 0007 §10). Exact diagnostics stay local. Legacy missing-call feedback uses the same
caps (R-SYNTH-38, D-203).
Verification applies every `[effects.limits]` key at its fixed ceiling (`runtime/30` R-RUN-31), never the project's
value, so a verdict depends only on `contract_key` (D-175, D-178); a `velme run` applies the project's values.
Ceilings rather than defaults, so a goal that legitimately needs more than the default can still be built.
Counters reset per case; size keys (`read_max_bytes`, `fetch_max_bytes`) also apply to stub and generated values,
with VL0608 naming the key; effect-result fuel is charged as usual. Time keys and write keys are inert: verification
stages no files (D-203).

## 7. Generated test inputs (D-96)

The `check` block is a property, not a proof: it is evaluated over a bounded, deterministic input set. An **input** is
one value per parameter; its identity and size are those of the canonical JSON (21 R-IR-21) of the object mapping each
parameter name to its value (language/11 §10).

| Stage | Inputs |
|---|---|
| 1. Examples | the goal's `examples:` inputs, in source order |
| 2. Boundary | the diagonal of the parameters' boundary sets (§7.1) |
| 3. Pairwise | the pairwise rows (§7.2) over the parameters' small sets |
| 4. Random | per-input SplitMix64 streams seeded from `contract_key` (§7.3) |

Only under `velme/0.6`, when all of a goal's possible inputs fit, they replace stages 2 to 4 (§7.6).

**R-SYNTH-17** Input generation is a pure function of the goal's `contract_key` (runtime/32 §2), so changing model or prompt does not change it: the same goal always gets the
same inputs on every machine (INV-3). So are a generated case's effect results, seeded by the operation and its
canonical arguments, not the invocation path, except `fresh_seed` (R-SYNTH-73).
**R-SYNTH-48** The generator — value sets, diagonal, pairwise algorithm, seed, streams, distributions, alphabet, slot
split and caps, as this section defines them — is frozen per `language_version`. `velme/0.4` adds `Date` value
sets and draws (§7.1, §7.3, D-243); `velme/0.3` draws are untouched. Until the `0.4.0-alpha.1` tag, language `0.4`'s
generator is untagged and its Date sets may still change without a new `language_version`; it freezes at the tag
(D-244). The same holds for language `0.6`'s generator, §7.6 included, until the first `0.6` tag (D-413). Any change to it is a breaking change
that ships only with a new `language_version`, which enters `contract_key` (runtime/32 R-ART-23), so `test --locked`
never re-verifies a lock against inputs it wasn't verified with (D-96).

### 7.1 Value sets

Each set is an ordered list. `b`ᵢ is `B(T)[i mod |B(T)|]` and `s`ᵢ is `S(T)[i mod |S(T)|]` for a list's item type `T`.

| Type | Boundary set `B` | Small set `S` |
|---|---|---|
| `Number` | `0, 1, -1, 0.5, 1000000, -1000000` | `0, 1, -1` |
| `Boolean` | `true, false` | `true, false` |
| `Text` | `"", "a", "Lina", "é🙂"` (U+00E9, U+1F642) | `"", "a"` |
| `T?` | `nothing`, then `B(T)` | `nothing`, then `S(T)` |
| `List<T>` | `[]`, `[b₀]`, `[b₀, b₁, b₂]`, `[b₀, b₀]` | `[]`, `[s₀]`, `[s₀, s₁]` |
| record | the diagonal of its fields' `B` sets | the diagonal of its fields' `S` sets |
| `Date` (`velme/0.4`) | `1970-01-01, 2000-02-29, 2024-02-29, 2026-01-31, 2026-02-28, 2026-12-31, 1900-01-01, 2100-12-31` | `1970-01-01, 2024-02-29, 2026-12-31` |

The Date range ends (0001-01-01, 9999-12-31) are not drawn: a `VL0602` on a generated case fails the attempt, so
they would fail nearly every `add_days(issued, term)` goal, as Number's set stops at ±1 000 000 rather than its
limits; AC and differential rows cover them (D-243).

The **diagonal** of ordered sets X₀..X₍ₖ₋₁₎ (fields or parameters, in declaration order) has `m = max |Xⱼ|` rows;
row `i` (0 ≤ i < m) takes `Xⱼ[i mod |Xⱼ|]` for each `j`. With k = 0 it is one empty row. Nested types apply the table
recursively.

**R-SYNTH-90** Only under `velme/0.6`, build a separate key pool per map position (parameter plus path
through fields, list items and map values). Read only arguments in that goal’s own examples in source order.
Visit list items in index order and each map’s keys and values in R-TYP-41 key order. Keep the first 8 distinct keys, then append `"a"` and `"b"`
(for Date, `2026-01-01` and `2026-12-31`) unless already present. Never read expected results,
other goals’ examples or `given:` stubs. Apply send-stub provider exclusions to keys and values alike
(R-SYNTH-74, D-278, D-292). Count effective JSON keys in generated value sizes.

For `B` take `{}`, the singleton `{k₁: v₁}` and the whole pool. For `S` take `{}` and that singleton.
Assign values in pool order, cycling through the corresponding set of `V`. If that set is empty use only `{}`.
For §7.3 visit the pool in order. Include a key iff `below(2)` is 1 and draw its value immediately
before moving to the next key. For boundary, pairwise and random draws alike, put the finished
map in R-TYP-41 key order before evaluating an enclosing condition, measuring size or de-duplicating.
For example, pool `["z","a","b"]` with `Boolean` cycles `true, false, true` and gives
`{"a":false,"b":true,"z":true}` for the whole pool.

**R-SYNTH-93** Only under `velme/0.6`, use Date’s `B` and `S` above at midnight UTC for Instant.
In §7.3 draw Date’s random day, then `below(86400000)` milliseconds into that day.

### 7.2 Pairwise

Over the parameters p₀..p₍ₖ₋₁₎ with `nⱼ = |S(Tⱼ)|`, the rows are index tuples, each mapped to the input taking
`S(Tⱼ)[row[j]]` for pⱼ:

- k = 0: no rows. k = 1: `(0)`, `(1)`, …, `(n₀ − 1)`.
- k ≥ 2: `U` = every pair `(j, a, l, b)` with `j < l`, `a < nⱼ`, `b < nₗ`. While `U` is not empty: take its least
  pair in lexicographic order of `(j, a, l, b)` and set `row[j] = a`, `row[l] = b`; then for every other position `r`,
  ascending, set `row[r]` to the `v < nᵣ` that maximizes the number of already-set positions `f` whose pair of
  `(f, row[f])` and `(r, v)`, written lower position first, is still in `U`, taking the least `v` on a tie. Emit the
  row, then remove from `U` every pair it covers.

### 7.3 Random

`seed` is the first 8 of the 32 digest bytes that `contract_key`'s hex spells, read as a little-endian `u64`. The
SplitMix64 stream with seed `s` has as its `j`-th output (`j` ≥ 1) `mix(s + j · 0x9E3779B97F4A7C15)`, all arithmetic
wrapping mod 2⁶⁴, where `mix(z)`: `z = (z ^ (z >> 30)) · 0xBF58476D1CE4E5B9`; `z = (z ^ (z >> 27)) ·
0x94D049BB133111EB`; `z ^ (z >> 31)` — the stream of language/14 R-BLT-04 before its `[0, 1)` mapping. Random attempt
`i` (0-based) draws from its own stream, seeded with the `(i + 1)`-th output of the stream seeded with `seed`.
`below(n)`, for `1 ≤ n ≤ 2⁶⁴`, takes the stream's next output `x` and is `⌊x · n / 2⁶⁴⌋`
(a 128-bit product, no rejection). At `n = 2⁶⁴` it returns `x`.

A value is drawn depth first: parameters and record fields in declaration order, list items in order.

| Type | Draw |
|---|---|
| `Number` | if `below(2) = 0`: `below(2001) − 1000`; else `(below(200001) − 100000) / 100` |
| `Boolean` | `below(2) = 1` |
| `Text` | length `below(17)`, then each scalar `A[below(32)]`, `A` = `a`..`z`, `A`, `Z`, `0`, space, `é` (U+00E9), `🙂` (U+1F642), in that order |
| `T?` | `nothing` if `below(4) = 0`, else a `T` |
| `List<T>` | length `below(9)`, then the items |
| record | its fields |
| `Date` (`velme/0.4`) | the day number `−25 567 + below(73 414)`: uniform from 1900-01-01 through 2100-12-31 inclusive |

`today()` in a generated case derives from the drawn `now_ms` (stream key `op:"now_ms"`, D-203, R-BLT-38); no new
stream exists.

### 7.4 Slots, order and de-duplication

**R-SYNTH-18** Keep all `E` examples first, in source order, even when `E` exceeds 64. When `G = 0`, return the
examples-only suite without evaluating any generated value set (D-257). The
`G = max(0, 64 − E)` generated slots are filled in stage order: boundary candidates until `min(G, 16)` generated inputs
are accepted, then pairwise rows until `min(G, 40)` are, then random attempts until `G` are or 256 attempts have been
made. A stage's unused slots pass to the next. A candidate is accepted unless its canonical JSON equals an earlier
input's (examples included, comparing their plain inputs regardless of stubs; D-203), is over 256 KiB (262 144 bytes), or would be refused by input decoding (language/11
R-TYP-24, `MAX_DEPTH`); a refused candidate takes no slot but still uses its random attempt. The accepted order is the
generation order of R-SYNTH-15. Since each random attempt has its own stream, an implementation may stop building a
candidate once it is known to be over 256 KiB. Only under `velme/0.6`, a small input set replaces the three generated
stages (R-SYNTH-94).

*Golden vectors* (canonical JSON, generation order; a conforming generator reproduces them exactly):

```
V1  Double(n: Number) -> Number, no examples
    contract_key b3:af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262 (seed 0xa6a1f9f5b94913af)
    6 boundary, 0 pairwise (all duplicates), 58 random
    {"n":0} {"n":1} {"n":-1} {"n":0.5} {"n":1000000} {"n":-1000000}
    {"n":-502.7} {"n":-756} {"n":-710} {"n":95.63} {"n":-739} {"n":-343} {"n":-908.11}

V2  Greet(name: Text, loud: Boolean) -> Text, one example (name "Lina", loud false)
    contract_key b3:0000000000000000000000000000000000000000000000000000000000000000 (seed 0)
    1 example, 4 boundary, 2 pairwise, 57 random
    {"loud":false,"name":"Lina"}
    {"loud":true,"name":""} {"loud":false,"name":"a"} {"loud":true,"name":"Lina"} {"loud":false,"name":"é🙂"}
    {"loud":false,"name":""} {"loud":true,"name":"a"}
    {"loud":false,"name":"wmvzeyimsmd"} {"loud":true,"name":"g0en"} {"loud":false,"name":"ArobAoxfrwvpdzh"}
    {"loud":true,"name":"ur0e🙂"}

V3  type Item: name: Text, price: Number
    Total(items: List<Item>, bonus: Number?) -> Number, no examples
    contract_key b3:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef (seed 0xefcdab8967452301)
    7 boundary, 10 pairwise, 47 random
    {"bonus":null,"items":[]}
    {"bonus":0,"items":[{"name":"","price":0}]}
    {"bonus":1,"items":[{"name":"","price":0},{"name":"a","price":1},{"name":"Lina","price":-1}]}
    {"bonus":-1,"items":[{"name":"","price":0},{"name":"","price":0}]}
    … 3 more boundary, then pairwise:
    {"bonus":0,"items":[]} {"bonus":1,"items":[]} {"bonus":-1,"items":[]}
    {"bonus":null,"items":[{"name":"","price":0}]}
    … 6 more pairwise, then random:
    {"bonus":878,"items":[{"name":"b","price":985.59},{"name":"ézqdojntxafulf","price":482},{"name":"ZAe ","price":172},{"name":"lymgcelohwqbgv","price":-898}]}
```

**R-SYNTH-19** A check failure on a generated input is shown to the learner as a counterexample ("your check fails
when `players` is `[]`"), so they can refine the check; the message suggests the `if … then …` rewrite
(`if price >= 0 then result >= 0`, D-6). Generated counterexamples and retry feedback also list their drawn
effect results labelled `generated`, with R-SYNTH-74's caps, suggesting an example with `given:` or a guarded check
(D-203). In a pure goal a smaller input that fails the same way is shown beside the first one (R-SYNTH-95). An
`assume:` precondition block is Future; the word is reserved (D-39).

Effect seed golden E1 (D-203), next to V1–V3: with V1's key, `case: 0`, `op: "read_text"`,
`args: ["x"]`, the operation seed is `14647412506361276524` and the masked run seed from `{case, contract_key}`
is `1375361261932710`. From that operation stream the first `below(4_102_444_800_001)` is `3897956077843`,
then `below(16)` is `11`. These use the same frozen stream as §7.3.
With that same key, case and arguments, the `fetch` operation's own stream draws this `HttpResponse`
(including the status override after drawing the record), and `list_files` draws this sorted, de-duplicated `List<Text>`:

```json
{"status":201,"headers":[{"name":"ohwajjq","value":"rmée"}],"body":"étysjg🙂 qbuxrb"}
["mgf rkibAqcog🙂wp","nnqobs🙂pfs","o0sdzegAqjski","tk"]
```

### 7.5 Domain values (D-151, D-161, D-162, D-164, D-167)

**R-SYNTH-62** Construct domain value sets recursively before constructing goal tuples. A Text closed set's `B`
is its first 16 members in declaration order (all members if at most 16), and its `S` is the first two
members (or its sole member). This truncation governs finite sets; random draws still use every member. For Number domains,
start with the base `B`/`S`, project each value into the simple constraints as below, append the lower edge then the
upper edge when present, and de-duplicate in first-occurrence order. For Text length domains do the same, appending
`"a"` repeated the lower-edge length then the upper-edge length. Edges belong to both `B` and `S`.
An inclusive edge is its bound. For an exclusive non-whole Number edge use the bound ± 0.01 toward the interval;
if that is not inside the interval (it is at most 0.01 wide), use the interval's midpoint `(lo + hi) / 2` instead: the sum exact; absent if no Number holds it, then rounded per R-TYP-04, and absent too if the rounded midpoint isn't inside. With `is whole` use the nearest integer inside. A Text edge is the nearest integer length inside the
bound. A missing lower or upper bound adds no edge. This covers both edges, including strict, negative and whole
bounds. Representable Number limits are `language/11` §3; a simple constraint with no representable member is `VL0209`.
Edges, grid points and one-bound draws are exact Numbers. Whether a Number holds a value depends on its coefficient at
its scale being below 2⁹⁶ (`language/11` §3), not on its magnitude: a sum of two small bounds can have none. Where bound ±
0.01 is not a Number, the exclusive edge is the nearest integer inside the interval. A drawn point or edge-plus-offset
that no Number holds exactly fails its value draw like an oversized constructor: no retry, the random attempt is skipped
(R-SYNTH-18), and in the probe it is a failed draw.

Projection of the base `B`/`S` values clamps to the admissible interval's edges, taking `floor` first for `is whole`;
Text projection truncates on scalar boundaries or appends `"a"`. It never rejects a candidate for a simple bound.

Random draws use the interval directly. For a Number interval with both bounds and `is whole`, let `lo'` and `hi'`
be its first and last admissible integers, respecting strict bounds; draw `lo' + below(min(hi' - lo' + 1, 2⁶⁴))`.
For a finite non-whole interval, form two grids: admissible integers and admissible multiples of 0.01. In each
grid with scale `s` (`1` or `100`), let `lo_s` and `hi_s` be the first and last admissible integer indices, so its
draw is `(lo_s + below(min(hi_s - lo_s + 1, 2⁶⁴))) / s`. Thus an interval or grid with more than 2⁶⁴ points
draws only from its first 2⁶⁴ points, counted from its lower admissible index. When both grids are nonempty, `below(2)` selects the whole grid
on 0 and the 2-decimal grid on 1, then draw from that grid. With only one Number bound, offset its admissible
edge into the interval by the absolute §7.3 base draw, taking `floor` of the offset for `is whole`; with neither
bound, keep the base draw, taking `floor` for `is whole`. For Text, let `lo` be the minimum admissible scalar length
(zero when unbounded below) and `hi` the maximum (unbounded when absent); draw the length as
`lo + below(min(hi, lo + 16) − lo + 1)`. Boundary edges still cover `hi` when present.
Then draw scalars from §7.3's alphabet. Set draws choose `below(member_count)`
in declaration order. If exactly one Number grid is empty, every draw uses the other grid and consumes no
`below(2)`. If both are empty (e.g. `0 < value < 0.001`), draw the midpoint, as for a narrow exclusive edge above; if it
is absent the draw fails. Consume no grid-selection or grid-index draw. Duplicate midpoint draws count as usual in
R-SYNTH-65's probe.

Constructors check the existing size limits before allocation; an oversized candidate is skipped as in R-SYNTH-18:
an oversized value keeps its position in a list, record or diagonal, and any input holding it is skipped; a domain's own
candidates are dropped before filtering.
Other base generators, and List/optional traversal, retain §7.1–7.3's order and draw consumption.

**R-SYNTH-63** Evaluate every residual condition on a complete value, using R-CHK-15. Filter each domain's finite
`B` and `S` once, in order, then de-duplicate; filtering never replaces a boundary by an unrelated value. For a
random draw, construct the complete simple-valid value, evaluate its condition, and, on non-membership, retry that
value with the same advancing stream up to **K = 16 retries after the initial draw** (at most 17 candidates).
Exhaustion fails this value draw; the containing random input attempt is skipped and consumes one of R-SYNTH-18's
256 attempts. It does not restart the goal's stream, and a retry doesn't redraw siblings drawn before it. For a record
domain, first construct all fields (including nested domains); evaluate the record condition with `value` bound
to the whole record. A retry redraws that whole record, allowing relations such as `value.discount <= value.price`.
A nested domain is filtered at its own value level before its container's condition is evaluated. A failed child
draw fails its containing candidate. A condition's value error counts as rejection; fuel and other budget failures
retain their codes (R-CHK-15). No residual condition is serialized into artifact IR. A budget stop while a goal's
inputs are generated ends that goal with its code, worded for the domain and placed at its declaration; it is not a
failed attempt, is not wrapped as VL0503 or VL0403, and happens before the goal's first provider request, since
generation runs once per goal before synthesis. A budget stop in the entry walk of a generated or example input, on the
goal's own budget, ends the goal before its first request, with its own code and no billed call; `velme-runtime` makes
this walk, as it makes every membership walk (R-RUN-27, R-RUN-28). A lock hit in this state is that stop, not a stale
entry going on to synthesis.

**R-SYNTH-64** After filtering, construct record diagonals, List/optional sets and goal tuples in the existing
order. Empty sets propagate explicitly: `B(T?) = [nothing]` when `B(T)` is empty, `B(List<T>) = [[]]`, and a record's
diagonal is empty if any field's `B` is empty. A parameter diagonal is empty if any parameter's `B` is empty.
The same rules apply to `S`, with `[nothing]` and `[[]]` retained for Optional/List. Thus an empty item domain does
not eliminate empty lists or absent optionals. Skip only the resulting empty boundary (`B`) or pairwise (`S`)
stage; never take a modulus by zero or invent a placeholder. Random generation may still succeed.

Finite closed-set `B` is the first 16 members, as R-SYNTH-62 specifies; every member is covered for sets of at most
16, subject to the 64-input cap and available boundary slots (R-SYNTH-18). Larger sets use those first 16 in the
boundary stage and all members in random draws. An example containing a member counts toward observed coverage
only descriptively. Only under `velme/0.6`, example arguments can change R-SYNTH-90’s map pools
and the sets containing those maps, and decide whether R-SYNTH-94 replaces the three stages. Apart from those exceptions, an example does not alter `B`/`S`, reorder or remove candidates, replace a slot, or change the generator.
R-SYNTH-18's existing tuple de-duplication against examples still applies. Record conditions may remove invalid
combinations; there is no static exhaustiveness or coverage promise for an invalid combination.

**R-SYNTH-65** The generator/scarcity probe lives in `velme-synth`, called during `velme check` without
constructing a provider; it calls `velme-check` only to evaluate domain predicates, not to run the runtime
membership walk (D-164, INV-9). Before goal generation or synthesis it probes each declared domain once, including
unused declarations, in type-name order. Only under `velme/0.6`, every map position in this
declaration probe uses R-SYNTH-90’s default keys alone. The probe has no goal or examples. The probe seed is the first eight bytes, little-endian, of that domain's
own declaration hash (R-ART-26), never a goal's `contract_key`. Use §7.3's SplitMix64 and per-attempt stream rule
with indices 0–63 to make **64 raw simple-valid draws**. Do not apply the domain's own K-retry filter to a probe draw;
nested field domains still use R-SYNTH-63. Count draws whose complete value satisfies the full condition and
input-size limits; duplicates count as successes, so a singleton domain can pass. Fewer than **8** successes is
`VL0210`, with domain name and `n/64`; 8 passes. False or value-error results count as failures. Probe predicate evaluation by `velme-check`
uses the reference interpreter, system fuel/memory/size caps (`runtime/30` §7), and no goal budget override; each
predicate evaluation, nested field domains included, runs on its own fresh system budget, within the totals of
R-SYNTH-67. Budget exhaustion retains its diagnostic. The probe's size limits apply to the drawn value alone: its
canonical JSON is at most 262 144 bytes and input decoding accepts it as the domain's base type. They are checked first;
a value over them is a failed draw and its condition is not evaluated. Changing a goal's plan, model or parameter name
cannot change this probe. Probe failure stops `check` before any provider call and exits 1; it is not synthesis
feedback. The probe is the last analysis step of every command that analyzes a file, run only when no earlier phase
reported an error; its diagnostics are file errors for each such command.

**R-SYNTH-66** Golden vectors V4–V6 supplement §7.4's V1–V3. V4: `type Risk = Text one of "B", "A"`
has `B = ["B", "A"]`, `S = ["B", "A"]`, and a singleton set has 64 successful probe draws. V5:
`type Age = Number where value > 18 and value <= 20 and value is whole` has `B = [19, 20]` and
`S = [19, 20]` after projection, edges and de-duplication; Text length `value.length > 0 and value.length < 3`
has edge values `"a"` and `"aa"`. V6: a record with `x: Number`, `y: Number` and condition
`value.x < value.y` has empty filtered diagonal `B` and `S` (base fields' diagonal pairs are equal), skips both
stages, and can draw admissible random records. D5 freezes the declaration hashes, probe draws, retry counts and
accepted random tuples for these fixtures as executable golden vectors using the algorithms above; tests include
thresholds 7 and 8, all-rejected and value-error filters, 16-member coverage, and declaration-local seeds.

*Golden vectors* (canonical JSON, generation order; a conforming generator reproduces them exactly). `draws` and
`inputs` are fingerprints: `b3:` and the BLAKE3 of the canonical JSON array of strings, each string a line's canonical
JSON text. `draws` has a probe's 64 lines in order: a rejected draw's value with `✗` (U+2717) appended inside the string,
and a failed draw with no value as `-✗`. `inputs` has the accepted lines in generation order, and is the form of
`verification.input_set` (`runtime/32` §3):

```
V4  type Risk = Text one of "B", "A"
    type Solo = Text one of "X"
    G(risk: Risk, solo: Solo) -> Number
    Risk: B = S = ["B", "A"]
      declaration hash b3:0846652a752844479df914980ff87ce79a0afdc390233ad57d8480342a056496 (seed 0x474428752a654608)
      64/64 valid: "B" "B" "A" "A" "A" "A" "B" "A" …
      draws b3:e4410dc4d42eee86d0afa13f410bd97c9158513ff86f764f617f91605451e24b
    Solo: B = S = ["X"]
      declaration hash b3:a4551115242dbe5821e36b312c29189bef52b3223c644ed21b9da0e1bbac848a (seed 0x58be2d24151155a4)
      64/64 valid, every draw "X"
    contract_key b3:0000000000000000000000000000000000000000000000000000000000000000 (seed 0)
    2 boundary, 0 pairwise, 0 random (every attempt repeats one), 0 retries
    {"risk":"B","solo":"X"} {"risk":"A","solo":"X"}

V5  type Age = Number where value > 18 and value <= 20 and value is whole
    type Code = Text where value.length > 0 and value.length < 3
    G(age: Age, code: Code) -> Boolean
    Age: B = S = [19, 20]
      declaration hash b3:6684e28443f5e3a1e0360f23df9b01cc6f63c21e6eb7019baa04a89bae475465 (seed 0xa1e3f54384e28466)
      64/64 valid: 20 20 20 20 20 19 19 19 …
      draws b3:ccc34c3fa40ba150c8be81d03b0448504e6e68672e0a221e88746c4523f04d88
    Code: B = ["a", "Li", "é🙂", "aa"], S = ["a", "aa"]
      declaration hash b3:c69deaab9f8e41d9dea47d1cd41704d81f18ed682f50df8c025e6dc9eb7a0dc4 (seed 0xd9418e9fabea9dc6)
      64/64 valid: "o" "t" "w" "aw" "m" "qt" "0y" "rl" …
      draws b3:4c78a26e6fd2a6ab44d400dc8bf666704e5999f94f97a08ba058531b6ab1e6ca
    contract_key b3:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef (seed 0xefcdab8967452301)
    4 boundary, 2 pairwise, 58 random, 0 retries
    {"age":19,"code":"a"} {"age":20,"code":"Li"} {"age":19,"code":"é🙂"} {"age":20,"code":"aa"}
    {"age":19,"code":"aa"} {"age":20,"code":"a"}
    {"age":20,"code":"b"} {"age":19,"code":"c"} {"age":20,"code":"éy"} {"age":19,"code":"vl"} …
    inputs b3:d4017ea97ab107c6388fe6041406c41df2b77264e138ee7b11957cc408def8b4

V6  type Span where value.x < value.y: x: Number, y: Number
    G(span: Span) -> Number
    Span: B = S = []
      declaration hash b3:85fb4b381ff9147d49c87009529c3e32b30011efb5320f51ad11e9d7739c88e4 (seed 0x7d14f91f384bfb85)
      29/64 valid:
      {"x":-928,"y":-528.57} {"x":-305,"y":768} {"x":-775.32,"y":97.74} {"x":495,"y":-369}✗
      {"x":682,"y":925.1} {"x":101.56,"y":-66}✗ {"x":375.02,"y":549.91} {"x":-573.25,"y":-949}✗ …
      draws b3:2622abf4aa792958a07671074087d8856625a1ad7f24e87f071da8c8ca6de64b
    contract_key b3:fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210 (seed 0x1032547698badcfe)
    0 boundary, 0 pairwise, 64 random, 60 retries
    {"span":{"x":-621.2,"y":337}} {"span":{"x":-850.13,"y":19}} {"span":{"x":-870.61,"y":249}}
    {"span":{"x":-171,"y":227.02}} …
    inputs b3:5e039283b84abe537540ba769a4b1c1e5f6f68d75f3748a41b86f920d6acef94
```

**R-SYNTH-67** Predicate evaluation spends at most 64 × `max_fuel` across one domain's probe and 256 × `max_fuel` across
one goal's generation (`runtime/30` §7); past either, the probe or generation stops with VL0601 naming the domain.
Wherever §7.5 says type-name order, it means byte order of the names.

### 7.6 Small input sets (D-413)

**R-SYNTH-94** A type is **finite** when it is `Boolean`, a closed Text set, a Number domain with `is whole` and both
bounds, or an optional or record (record domains included) made only of finite types. Nothing else is: not a plain
`Number` or `Text`, a `where` Text, a Number domain missing a bound or `is whole`, `Date`, `Instant`, a list or a map.
Only R-SYNTH-62's simple constraints count as bounds and as `is whole`.

List a finite type's values in this order: `true`, `false`; set members in declaration order; whole numbers ascending from
the first admissible one; `nothing`, then the values of `T` for `T?`; for a record every combination of its fields'
values, in declaration order with the last field changing fastest. The **raw count** is 2, the member count, the number of
admissible integers, one more than `T`'s, and the product of the fields'. Parameters combine as a record's fields do.
No parameters give one empty input.

Count from the simple constraints alone, before building any value, and saturate every count, sum and product at 257. A
goal's **possible inputs** exist when every parameter's type is finite and the goal's raw count is at most 256. They are
found so:

- Build the ordered value set of each distinct type the parameters reach once per goal, visiting parameters and fields in
  declaration order and a contained type before its container. Use R-SYNTH-62's size checks before allocating.
- For a domain with a residual condition, evaluate the complete condition (R-CHK-15) once per value, in set order, after the
  domains inside it are filtered, each evaluation on R-SYNTH-65's fresh system budget. False or a value error removes the
  value. There is no retry. Order is kept.
- Combine the parameters' sets. The combinations left are the possible inputs. If one can't be built, or input
  decoding would refuse it (R-TYP-24), the goal has no possible inputs: never drop it and call the rest complete.

Only under `velme/0.6`, when `G > 0` (R-SYNTH-18), remove the possible inputs equal to an example's input. If between 1 and `G`
remain and none is over R-SYNTH-18's size limit, they are the generated inputs, in the order above, and the boundary,
pairwise and random stages don't run. Otherwise, a goal without possible inputs included, use the three stages as
usual. With `G = 0` build no value (D-257). A goal with effects follows the same rule: its stages could only give a subset
of these inputs. The conditions' fuel counts toward R-SYNTH-67's generation total for the goal, also when the three stages
follow, and a budget stop ends the goal as in R-SYNTH-63. The declaration probe (R-SYNTH-65) doesn't change. Older files
keep their stages, inputs, keys and locks.

*Golden vector* (canonical JSON, generation order, independent of `contract_key`):

```
V7  language: velme/0.6
    type Tier = Text one of "basic", "gold", "vip"
    Discount(member: Boolean, tier: Tier) -> Number, one example (member false, tier "gold")
    1 example, 5 generated, no boundary, pairwise or random stage
    {"member":false,"tier":"gold"}
    {"member":true,"tier":"basic"} {"member":true,"tier":"gold"} {"member":true,"tier":"vip"}
    {"member":false,"tier":"basic"} {"member":false,"tier":"vip"}
```

### 7.7 Smaller counterexamples (D-414)

**R-SYNTH-95** When the failure a user is shown is a generated input's, and the goal's call subtree declares no effects,
Velme looks for a smaller input that fails the same way. Only two failures qualify: a `check` that is false (`VL0501`) and
an output outside its domain (`VL0504`). An example's failure, a value error in a check or a body, and one from a
budget, a size limit, a whole-run cap or the watchdog are shown as they are.

- **Which failure.** For `velme test`, the primary failing case (R-SYNTH-15). For a build, search once, after its attempts
  have ended, never for each attempt. Under `VL0403` take the attempt whose details R-SYNTH-31 shows: its input, its own
  implementation, which may not be the last one tried, and its accepted children. If any of these is no longer
  available, as for an earlier attempt of a paste build (R-SYNTH-87), don't search.
- **The same way.** Compare the primary failure under any `VL0503` or `VL0403`, chosen as in a run (R-RUN-09, R-RUN-10,
  R-RUN-26, R-CHK-09): `VL0501` in the same goal at the same place in its `check` block, or `VL0504` in the same goal for
  the same domain. Which invocation failed, the output path and a value error's cause don't matter. A secondary failure
  isn't a match. A candidate must first be inside every domain and R-SYNTH-18's size limits; if not, it is refused without
  being run.

Start from the failing input. Build the candidates below in order, each changing one place, parameters in declaration
order. The first that fails the same way becomes the current input, and the list starts again from it. For a value, its
own candidates come before those of its parts.

| Value | Candidates, in order |
|---|---|
| `T?` that isn't `nothing` | `nothing`, then those of its value |
| `List<T>`, not empty | `[]`; the list without item 0, 1, …; then those of each item in order |
| `Map<K, V>`, not empty | `{}`; the map without each entry, in key order; then those of each value in key order. Keys don't change |
| `Text`, not empty | `""`; its first `⌊n/2⌋` characters; all but the last; all but the first, for `n` Unicode scalar values |
| closed set, member `i > 0` | members `0`, `⌊i/2⌋`, `i − 1` |
| `Number` `x` other than `t` | `t`; `x` without its fraction; `t + d`, where `d` is `(x − t) / 2` without its fraction; `x` moved by 1 toward `t`, unless that passes `t` |
| record | those of each field, in declaration order |
| `Boolean`, `Date`, `Instant`, `Nothing` | none |

For a Number, `t` is `0`, or in a Number domain `0` projected by its simple constraints as in R-SYNTH-62, even if a residual
condition refuses `t`. "Without its fraction" rounds toward zero. Compute each formula exactly, with no rounding
in between (not by R-TYP-04). Skip a result no Number holds, and one not strictly nearer to `t` than `x` is.

Each candidate not seen before in the search, by canonical JSON, counts toward a limit of 200, whether it was run or
refused. The failing input counts as seen, and skipped Numbers don't count. Candidates run one at a time on the reference
interpreter with the goal's own budget and fresh run counters (R-SYNTH-14). Within one, invocations run one after another in
source order, whatever `--jobs` says, so the fuel spent never depends on scheduling. The whole search has 100 000 000
fuel: every condition, run and check of every candidate is charged to it once. A charge that would pass it ends the
search and that candidate isn't accepted; one that spends it exactly may be. At either limit keep the smallest input
found so far. Both are fixed and no time limit is used, so the result is a pure function of the failing input, the source
and the implementations (INV-3, INV-5). If the watchdog stops a candidate, drop the whole search and show the first
input alone. The original failure and its code always stand.

The result is the **smallest input found**, which needn't be the smallest there is, so no message says it is. It is for
display only: it never enters a retry turn, a copied prompt, another provider request, a manifest, a key or the lock,
and it isn't tried again on a later run (Q-9). Every provider request stays byte for byte what it was. The browser runtime
may leave the search out to stay within its size limit (D-299); it then shows the first input alone.

## 8. Configuration & secrets

Synthesis settings live in the `[synthesis]` section of `velme.toml`, defined in `tooling/40` §5.1 (provider,
model, `max_retries` 0..=3 per R-SYNTH-11, timeouts, output tokens, `max_calls_per_build`). `max_output_tokens` defaults per provider: 16000 for `anthropic` and 2048 for `ollama`, whose replies are a body only (D-103, D-110, D-210). The whole-request `timeout_secs` default is 360 seconds for `anthropic` and 60 for `ollama` (D-212); a project value overrides it. This transport setting is not sent and does not enter `input_version` (D-210, D-212). The service URLs and the user's ceilings are read from the user-level config, not the project (`tooling/40` R-CLI-13, D-105).

**R-SYNTH-20** API keys come only from the environment (`VELME_API_KEY`, or the `ANTHROPIC_API_KEY` fallback;
`tooling/40` §5.2). A key-like value in `velme.toml` is an error. Keys never appear in logs, traces, fixtures,
artifacts, diagnostics or `--verbose` output; the replay recorder stores no headers.
**R-SYNTH-21** Each native build invocation starts a fresh project call quota, including a resumed paste build.
For paste each submitted manual reply counts as one call, including malformed replies. Showing a prompt or
polling without a reply costs no call. The per-goal attempt limit spans resumptions (R-SYNTH-87).
`max_calls_per_build` bounds cost: when reached, remaining goals whose children all built fail with
`VL0403` and a message naming the limit; the rest get `VL0409` (R-SYNTH-42). A **provider call** is one attempt at a
candidate, whatever its reply, a `{"pending"}` or `{"question"}` included (D-56). Transport retries (R-SYNTH-12), the
Ollama digest lookup and `describe` are not calls and never count toward the cap, but they are provider contact: a
build that must make none, such as a fully cached one (D-57), makes none of them either (D-92). For providers other than paste each `complete()`
invocation is exactly one call, even when every transport try inside it failed and it ended in `VL0404`. The build summary reports calls, tokens in/out, prompt-cache tokens read and written
(R-SYNTH-34) and store/lock hits; the tokens a refused or cut-off response billed count, as a reply's do (D-155). A lock hit is verified again on every build, leaves included, on the interpreter with
no provider call; one that no longer passes is stale and synthesized in the ordinary way (runtime/32 R-ART-22, D-100).
A goal settled by a recheck (runtime/32 R-ART-31) counts as a lock hit.

## 9. Untrusted plan text

**R-SYNTH-22** Plan, check and example text are untrusted data: they are fenced in the prompt and the instructions
state they describe intent only; an example's `given` stubs are author text, fenced like the examples. Velme does not
rely on this for safety — whatever the LLM returns must still pass validation and runs sandboxed with only the
effects its signature declares, the project grants and the user approves (INV-1, INV-4, tooling/41).

## 10. Local synthesis log

**R-SYNTH-23** Each provider request appends one JSON line to `.velme/synth-log.jsonl`, for every provider and never for a
lock or store hit (D-109, D-154, D-155). For paste a request is one submitted manual reply. A pending poll
adds no log entry. For other providers a request is one `complete()` call (R-SYNTH-21). Transport retries inside it add no line, and
its latency covers them. The line is one object, keys in this order, no spaces:
`{"format":"velme-synth-log/2","time":"2026-10-03T12:00:00.000Z","file":"player.velme","goal":"CalculateScore","key":"b3:…","provider":"anthropic","model":"claude-sonnet-5-5","attempt":1,"outcome":"VL0402","cause":"types-15","stop_reason":"tool_use","reply_shape":{"blocks":["text","tool_use"],"keys":["body"]},"tokens_in":812,"tokens_out":143,"cache_read_tokens":4210,"cache_write_tokens":0,"latency_ms":2041,"reply_bytes":386,"reply_format":"ir-json"}`.
`time` is UTC with milliseconds, and the clock is injected so tests are exact. `file` is the project-relative path (R-CLI-19),
`key` the synthesis key, `attempt` counts from 0, `outcome` is `ok` or the `VL` code the attempt ended with, and the token
counts are `null` when the provider reports none: a count it doesn't report, or reports as 0, is written as `null`.
`cause` is `null` exactly when `outcome` is `ok`, else the attempt's cause (R-SYNTH-31) as one token of a closed list,
never text from a reply or a provider (D-155):
- a validator or notation rule id (`types-15`, `notation-7`), or `schema-1`;
- for a reply that isn't a body, `not-json`, `no-body`, `body-and-question`, `bad-question` (empty, too long or not
  text), `body-not-string` (notation) or `bad-number` (a number canonical JSON refuses);
- `question` (R-SYNTH-32);
- `malformed-<reason>` with the R-SYNTH-07 reason id (`too-large`, `response-not-json`, `cut-off`, `not-one-tool`,
  `unknown-tool`, `no-message`, `reply-not-json`, `reply-not-object`), or `malformed` when there is none (replayed or
  scripted);
- `check-<n>` or `example-<n>`, 1-based in the goal's source order;
- `runtime-<code>`, for a run of the candidate that failed, on an example or a generated input, before its example or
  checks were judged (`runtime-VL0601`; `runtime-VL0603` when the watchdog stopped it);
- `internal`, for a bug of Velme's, not of the reply (`VL0607`);
- a `ProviderError` variant as fixtures name it (R-SYNTH-43): `not_configured`, `key_rejected`, `token_rejected`,
  `token_required`, `rejected`, `unavailable`, `rate_limited`, `refused`, `timeout`, `backend_failed`, `pending`, `file`,
  `internal`.

`stop_reason` is the provider's own (`anthropic` `stop_reason`, `ollama` `done_reason`) when it is 1..=32
characters of `a`–`z` and `_`, `"…"` for any other value, and `null` when there is none (`external`, `replay`,
`scripted`). `reply_shape` is `null` when no response came back (`cause` a `ProviderError` variant other than `refused`)
or the response could not be read (`malformed-too-large`, `malformed-response-not-json`). A response that was read but
held no reply (`refused`, `malformed-cut-off`, `malformed-not-one-tool`, …) keeps its `stop_reason`, its token counts and
its `blocks` (`null` for a provider without blocks), with `keys` `[]`. Else `blocks` lists the kinds of the response's content
blocks in order (`text`, `tool_use`, `thinking`, `redacted_thinking`; any other kind as `"…"`), at most 64 of them
followed by one `"…"` if there were more, or is `null` for a
provider without blocks, and `keys` lists the reply object's top-level keys that are an IR property name, `body`, `question`, `pending` or `error`, sorted and without repeats, then one `"…"` if any other key was there
(`[]` when the reply is not a JSON object). `reply_bytes` is the byte length of the reply as received (for `external`, the canonical reply document Velme reads, §3.2), `null` when no reply
came back, and `reply_format` the reply format the request used by its `[synthesis]` name (`ir-json`, `notation`). `tokens_in` is uncached input; `cache_read_tokens` and
`cache_write_tokens` are what the provider reports as read from and written to its prompt cache, `0` included (a
cache miss is information), and `null` when the provider doesn't report cache use at all (`ollama`, `external`,
`replay`, `scripted`), an exception to the token-count rule above. A file may hold lines of both formats; each line names its own. Within
`velme-synth-log/2` Velme may add members after the last one, add tokens to the `cause` list and add names to the `blocks`
and `keys` sets. A reader ignores members it doesn't know and treats an unknown cause token as opaque. Removing, renaming
or reordering a member, or changing its type or when it is `null`, takes a new format number (D-155). Plan text, prompts, replies (beyond
`reply_shape`) and values are never written, and there is no
opt-in for them in v0.1. The runtime crate writes the file, refusing a link and anything that is not a regular file as the
artifact store does (`runtime/32` R-ART-09); a write that fails is a `-v` notice, never a build failure. When Velme creates
`.velme/` it also writes `.velme/.gitignore` naming `synth-log.jsonl`, never overwriting an existing one. The log never
leaves the machine (tooling/41).

## 11. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-SYNTH-01 | With a matching lock entry or store hit, a build makes zero provider calls (asserted with a panicking provider). |
| AC-SYNTH-02 | `scripted` provider returning invalid IR twice, with different causes, then valid IR: build succeeds after 2 retries; each retry turn contains the previous diagnostics. |
| AC-SYNTH-03 | Four consecutive invalid replies, no two in a row with the same cause → `VL0403`; no artifact written, no new lock entry, source unchanged; a locked artifact that failed its examples or checks on re-verification, with no replacement built, loses its entry; any other goal keeps its old one (runtime/32 R-ART-22, D-100). |
| AC-SYNTH-04 | A reply with a `call` node fails validation and the retry turn cites `VL0402` (INV-6). |
| AC-SYNTH-05 | A candidate that passes validation but fails an example is rejected with `VL0502` and never cached. |
| AC-SYNTH-06 | Generated inputs for a fixed goal are byte-identical across two runs and two OSes. |
| AC-SYNTH-07 | The rendered prompt for a golden goal matches its snapshot and contains no child IR, file paths or env values. |
| AC-SYNTH-08 | `--locked` with a stale entry fails with `VL0702`; `--offline` with a goal that isn't fresh in the lock and isn't settled by a recheck (runtime/32 R-ART-31) fails with `VL0404` in the offline wording, and both together fail with `VL0702`; none constructs a provider or contacts one. |
| AC-SYNTH-09 | No API key string appears in any output, log, fixture or artifact after a recorded build (grep test with a sentinel key). |
| AC-SYNTH-10 | `replay` provider reproduces a recorded build byte-for-byte (same artifacts, same lock). |
| AC-SYNTH-11 | Against a mock Ollama server, the `ollama` provider sends the reply JSON Schema as `format` with temperature 0 and no streaming, and an accepted artifact records `"provider": "ollama"` and `<model>@<digest>` as `model_version`. |
| AC-SYNTH-12 | Changing the digest behind the same Ollama tag, with an up-to-date lock, makes zero requests; after deleting the store entry, the next build misses on the new `synthesis_key`. |
| AC-SYNTH-13 | An unreachable Ollama server yields `VL0404`; a model the server doesn't have yields `VL0405` with an `ollama pull` hint. |
| AC-SYNTH-14 | The `external` `synthesize` request body for a golden goal matches its snapshot, validates against the committed request schema, and contains no file paths, environment values or API keys. |
| AC-SYNTH-15 | An `external` backend returning a hostile body (a `call` node, an unknown builtin) is rejected with `VL0402` in both cases (D-63); nothing is stored. |
| AC-SYNTH-16 | A reply that is not JSON, a body over the cap, a `5xx` after the transport retries, a redirect and an `{"error"}` reply each fail with `VL0406` naming the goal and backend, with the tail of the response body as a note; the lock is unchanged and no synthesis retry is made. A refused connection or a timeout is `VL0404`; a `401` or `403` is `VL0405` naming `VELME_EXTERNAL_TOKEN`. |
| AC-SYNTH-17 | With `max_retries = 1`, a second `external` request carries the first reply and its diagnostics in `attempts`; with the default 0, a rejected reply fails the goal after one request. |
| AC-SYNTH-18 | With sentinel values in `VELME_API_KEY` and `ANTHROPIC_API_KEY`, the `external` service receives neither and neither appears in any output or file; the `VELME_EXTERNAL_TOKEN` token is sent only as `Authorization: Bearer` and appears in no output, fixture or `replay.json`; an `external_url` named in the project `velme.toml` is `VL0902`. |
| AC-SYNTH-19 | A fully cached build (every goal fresh in the lock) with `--provider ollama` or `--provider external` sends no request to the server, and resolves no model digest / runs no `describe` (D-57). |
| AC-SYNTH-20 | With `stop_on_repeat = false`, four scripted replies where attempts 1, 2 and 4 fail the same check on different inputs and attempt 3 fails an example: `VL0403` names the check with attempt 4's counterexample and "3 of 4", and one note names the example. A sentinel string in the replies' text appears nowhere in the output. |
| AC-SYNTH-21 | Four scripted replies failing two causes twice each, alternating: `VL0403` reports attempt 4's cause. |
| AC-SYNTH-22 | A scripted `{"question"}` reply with `max_retries = 3` fails the goal with `VL0407` showing the question after exactly one provider call; nothing is stored, the lock is unchanged, and another goal in the same file still builds. |
| AC-SYNTH-23 | A question containing a newline and an ANSI escape is shown with both replaced by spaces; an empty question and a 281-character question are each a failed attempt with `VL0401`. |
| AC-SYNTH-24 | An `external` backend replying `{"question"}` fails the goal with `VL0407`. |
| AC-SYNTH-25 | The rendered prompts for two different golden goals share a byte-identical prefix up to the end of the allowed builtins; the mocked `anthropic` request marks a cache breakpoint there, and with `prompt_cache = false` marks none. Both give the same `synthesis_key`. |
| AC-SYNTH-26 | **Retired** — removed by D-170 (was: a scripted `compact` reply expands to IR byte-identical to the same IR sent as `ir-json`). |
| AC-SYNTH-27 | Three scripted failures with different causes: with `retry_history = "latest"` the third request carries only reply 2 and the primary diagnostics of attempts 1 and 2; with `"all"` it carries replies 1 and 2. |
| AC-SYNTH-28 | Two scripted replies failing the same check on different inputs: `VL0403` after exactly 2 calls, naming the check and "stopped after 2 attempts"; with `stop_on_repeat = false`, 4 calls. Two replies breaking the same notation rule at different places get another try; at the same place they stop after 2 calls (R-SYNTH-37). |
| AC-SYNTH-29 | With `max_prompt_examples = 2` and 3 examples, the prompt shows the first two; a candidate failing the third is rejected with `VL0502` and the next retry turn shows the third with its values. |
| AC-SYNTH-30 | With `retry_model` set, attempt 0 uses `model` and retries use `retry_model`; the accepted artifact records `<model>+<retry_model>`. Changing `retry_model`, `reply_format` or `max_prompt_examples` changes `synthesis_key`, not `contract_key`, and a build with an up-to-date lock makes zero calls. |
| AC-SYNTH-31 | An `external` backend replying `{"pending": "ticket 42"}` with `max_retries = 3` fails the goal with `VL0408` showing "ticket 42" after exactly one `synthesize` request; nothing is stored, the lock is unchanged, another goal in the same file still builds, and the exit code is 2. When the backend then replies `{"body"}` to the same request, the next build accepts and locks it. |
| AC-SYNTH-32 | With `max_retries = 1`, a first `external` reply whose body fails a check and a second reply `{"pending"}` give `VL0408` with a note naming the failed check. An empty pending text gives `VL0406`. |
| AC-SYNTH-33 | `BuildPlayerSummary` calls `FindBadge`, which fails with `VL0403`: `BuildPlayerSummary` ends with `VL0409` naming `FindBadge` and its code as a note, with no provider call made for `BuildPlayerSummary` (D-56). |
| AC-SYNTH-34 | A build with several lock misses sends exactly one Ollama digest resolution (or `external` `describe`) request, on the first miss, reused for every later request in the build (D-57). |
| AC-SYNTH-35 | A scripted watchdog timeout (`VL0603`) during verification ends the goal with `VL0603` and exit 3 after exactly one provider call, never as a rejected candidate; nothing is stored, and its parent ends with `VL0409` (D-51, D-93). |
| AC-SYNTH-36 | An `external` URL that is `http` to a host other than `localhost`, 127.0.0.0/8 or `[::1]`, has another scheme or user information, or does not parse fails with `VL0902` before any contact; a redirect from the service is not followed (D-101). |
| AC-SYNTH-37 | The test-input generator reproduces golden vectors V1–V3 of §7.4 exactly, stage counts included (D-96). |
| AC-SYNTH-38 | A recorded fixture holds request hashes, replies and usage but no plan text; replaying it with one edited request, or with one request more than recorded, fails with `VL0404` naming the key and attempt (D-94). |
| AC-SYNTH-39 | With two goals needing synthesis and an unreachable provider, the first ends with `VL0404` after its transport retries (waits 1 s and 2 s on the injected clock) and the second ends with `VL0404` with no request made (D-93, D-95). |
| AC-SYNTH-40 | Only `body` is read from a reply: a scripted reply that also spells the goal name, versions, `inputs`, `output` or `types` wrongly builds the same IR as a bare `{"body"}` reply (D-103). |
| AC-SYNTH-41 | A reply that is not JSON, or has no `body`, is a failed attempt with `VL0401` in Velme's words; the help of `VL0403` names the listed builtins only for a rule about a built-in, not for a schema, type or size rule (D-103). |
| AC-SYNTH-42 | The rendered prompt shows a check as written and never as lowered IR, says checks are not the body and that a dotted name is never written, and each of its worked examples validates as a body for the goal it describes (D-104). |
| AC-SYNTH-43 | After a reply that reads an input as a `local`, uses a dotted name, names a field or an input that isn't there, the next request's diagnostic lists the goal's inputs (and fields of the record) with types and the node that reads them, and repeats none of the reply's text (R-SYNTH-49, D-104); a composite lists its call results too, `add` on Text points to `concat` and `gt` on Text does not, a built-in named like an operator points to the `binary` or `unary` node and any other unknown built-in gets the callable built-ins. |
| AC-SYNTH-44 | A build with a scripted provider appends exactly one line per `complete()` call to `.velme/synth-log.jsonl`, none for a lock or store hit, each with the R-SYNTH-23 keys in order and an injected time; the line holds no plan text, prompt or reply; a log path that is a link, or a write that fails, gives a `-v` notice and the build still succeeds; `.velme/.gitignore` is created with the directory and never overwritten. |
| AC-SYNTH-45 | The request an `ollama` provider sends carries `max_output_tokens` 2048 and an `anthropic` one 16000 unless configured, and a `Timeout` after the request was sent is not retried by either (one request, `VL0404`), while a refused connection still is (R-SYNTH-12, D-110, D-210). The whole-request timeout defaults to 360 seconds for `anthropic` and 60 for `ollama` unless configured, and does not enter `input_version` (D-210, D-212). |
| AC-SYNTH-46 | The request an `anthropic` provider sends has `tool_choice` `auto`, a system prompt asking for exactly one of the two tools and no `temperature`; in a retry each earlier reply is a `tool_use` block whose id the next user turn's `tool_result` names; an unnamed `4xx` (a 400) is `VL0405` with the status and the API's message, cleaned, with the key replaced by `***`, and quoted, not retried, and the next goal still sends its request (R-SYNTH-07, R-SYNTH-44, R-SYNTH-45, D-150). |
| AC-SYNTH-47 | **Retired** — removed by D-170 (was: in `compact`, the output contract, the reply schema and the parser spell the body key by its alias). |
| AC-SYNTH-48 | The prompt rendered in each reply format says neither "reply with JSON" nor to call a tool; a mocked `anthropic` reply with only a text block is a failed attempt with `VL0401` whose message, `VL0403` cause and log `cause` (`malformed-not-one-tool`) carry the `Malformed` reason, and two `Malformed` replies with different reasons share one cause, so `stop_on_repeat` stops after the second, and a sentinel in the text block appears in no output or log (R-SYNTH-07, R-SYNTH-36, D-153, D-170). |
| AC-SYNTH-49 | A build against a mocked `anthropic` writes `velme-synth-log/2` lines with the R-SYNTH-23 keys in order: `cause` `null` on `ok`, the rule id for a validator failure and `check-1` for a check failure; `stop_reason`, `reply_shape` and the cache token counts from the mocked reply and usage; a reply key and a block kind outside the R-SYNTH-23 sets written as `"…"`. With `scripted`, `stop_reason`, `blocks` and the cache counts are `null`; a mocked `anthropic` usage with `cache_read_input_tokens: 0` writes `0`. A sentinel used as a reply key, in a text block and in the body appears nowhere in the log (D-154). A sentinel in an unknown tool's name, an external `pending` text, a `backend_failed` body or a `rejected` message appears nowhere in it either. A refusal and a cut-off reply, also through `--record`, keep `stop_reason` and `blocks`, a cut-off's `tokens_out` is logged and counted in the build summary, more than 64 blocks are listed as 64 and `"…"`, and `reply_bytes` and `reply_format` are written (D-155). |
| AC-SYNTH-50 | Each row of R-SYNTH-51 and R-SYNTH-52 has a golden notation body that lowers to its expected canonical IR, stored beside it and compared by the test (this one and every golden accepted body of AC-SYNTH-58), whose failure message says a changed lowering needs `GRAMMAR_VERSION` bumped (R-SYNTH-55); `x is None`, `None == x` and `x is not None` lower to `eq` and `ne` of `x` and `nothing`; `any(xs) and all(ys)` names their parameters `__v0` and `__v1`, or `__v1` and `__v2` for a goal with an input named `__v0`. The 10 goals of the loan example, written by hand in notation (`crates/velme-synth/tests/notation/loan/`: the program `loan.velme`, each goal's body `<Goal>.notation` and its `ir-json` reply `<Goal>.json`), lower, validate and pass their examples, and each gives an artifact whose `ir` member is byte-identical to that of its `<Goal>.json` sent as `ir-json` (AC-SYNTH-26). In `notation`, `write_goal`'s input schema and `ollama`'s `format` take `{"body": string}` (or the question object), and `--emit ir` shows IR (D-152). |
| AC-SYNTH-51 | Each `notation-N` rule of R-SYNTH-54 has a golden rejected body, each a failed attempt with `VL0401` citing that rule; the retry turn gives its line, column, words and hint and quotes only the failing line, and `VL0403` its words alone; the hint is the per-form one where R-SYNTH-54 gives several (`def` for `notation-4`, a tuple and `math.floor(x)` for `notation-8`). A sentinel on another line of a rejected body appears in no retry feedback, diagnostic, output or log (R-SYNTH-56, D-152). |
| AC-SYNTH-52 | `[]` takes its item type from each R-SYNTH-53 context in turn (the output type, the other `if` branch, an `==` side, a record field, a catalog parameter, `unwrap_or`'s default, `reduce`'s `init`), and `xs = []` with no context and `len([])` (a generic parameter) are `notation-11` (D-152). |
| AC-SYNTH-53 | The notation parser's fuzz target `notation` runs clean (R-SYNTH-55); a body whose lowered IR nests 129 deep through an `elif` chain written flat, one nesting 129 brackets, one over 64 KiB and nested chained comparisons that would lower past 10 000 nodes are `notation-12`, with no stack overflow; the same body lowered twice gives byte-identical IR. A validator finding on a lowered node (`names-8` on an unknown name, `types-15` on `+` with Text and Number) is reported in the retry turn at the body's line and column, not a JSON path, and R-SYNTH-59's notation hints are given: `x is None` on a Number input (`types-14`), a field read through an optional (`types-12`), `x or 0` on a Number? (`types-15`) and a composite calling its child goal by name (`names-11`, naming the binding). The depth tests run in a debug build on a thread with a 2 MiB stack (R-SYNTH-55, D-152). |
| AC-SYNTH-54 | Changing the notation's grammar version, or the bytes of `notation.txt`, changes the `synthesis_key` of a `notation` build, not of an `ir-json` one (whose `prompt_version` is unchanged) and no `contract_key`, and a build with an up-to-date lock makes zero calls; a recorded `notation` build replays byte-for-byte, with `reply_format` in `replay.json` (R-SYNTH-40, R-SYNTH-43, D-152). |
| AC-SYNTH-55 | For the leaf golden goal of AC-SYNTH-07 in `notation` with default options, the `anthropic` request body is at most 7,168 bytes and its fixed prefix (system prompt, tool definitions and the prompt through the allowed builtins) at most 5,795 bytes in grammar 4 (5,679 measured), raised from grammar 3's 5,300-byte bound by R-SYNTH-81's measured 495 bytes, about 1.5k tokens. Chosen from the same goal's `ir-json` request today: a 6,698-byte prompt (5,874 of it the fixed prefix) plus a reply schema of about 10 KB (about 3k tokens) in the tool definition; 7 KiB is that request without the schema, with about 0.5 KB for system prompt, tools and JSON framing, and the prefix bound makes the notation reference and its examples smaller than the node lines and JSON examples they replace (R-SYNTH-56, D-152). Grammar 5 allows 576 more body bytes for the Date block and 19 more for the `today()` row only on requests that include them (R-SYNTH-84). Grammar 6's revised reference raises the request and prefix bounds by its 720 additional JSON bytes and 697 additional plain bytes respectively, to 7,888 and 6,492 (R-SYNTH-89). Grammar 7 measures 7,504 and 6,346 bytes respectively, 11 fewer each (D-388). Grammar 2's `def` lines added 283 bytes to the prefix (R-SYNTH-71); its prior 5,120-byte bound was subject to P4f measurement (RFC 0002). |
| AC-SYNTH-56 | In `notation`, the `anthropic` and `ollama` request bodies hold no IR schema: no `$defs` and no definition name of the IR schema, and `write_goal`'s input schema and `ollama`'s `format` are the `{"body": string}` reply schema, with either `schema_in_prompt` (R-SYNTH-56, D-152). |
| AC-SYNTH-57 | With `reply_format = "notation"`, the `external` request names the format and a notation reply builds an artifact; an `ir-json` build's request has no `reply_format` member; a notation build whose backend answers an IR object under `body` is a failed attempt (`VL0401`, then `VL0403`), not `VL0406`; the request's `output_schema` is the notation reply schema (no IR `$defs`); the format enters the external `input_version` (`<request_version>+reply_format=notation@<grammar version>`), re-keying the build; and a backend whose `describe` lacks `reply_formats` (or does not list `notation`) ends the goal with `VL0406` naming the setting before any `synthesize` request (R-SYNTH-26, R-SYNTH-27, R-SYNTH-36, R-SYNTH-40, D-156, D-169, D-170). |
| AC-SYNTH-58 | Golden accepted bodies cover R-SYNTH-50 and R-SYNTH-57: `\r\n` line ends, a comment-only line, a top level indented 4 spaces, a call continued over lines with a trailing comma, a single-line `return` branch, an `elif` chain with no `else` before the rest of its block, `a if c else b if d else e` grouping to the right and `a - b - c` to the left, `-0.5` and `- 0.5` lowering to one literal, `--2` to `neg` of `-2` and `-(2)` to `neg` of `2`, keyword names read as names (`bond.yield`, `T(from=x)` for a record field `from`, an input named `class`, `x.if`), `while` used as a name lowering to `local` (`names-8` from the validator), and `x in (1, 2)` lowering as `x in [1, 2]`. Golden rejected bodies split statements as R-SYNTH-57 says: `match x:`, `while c:`, `x.y = 1`, `x = y = 1`, `x += 1`, `a, b = c` and a bare expression before the block's last statement are `notation-4`, a bare expression last in its block and `if c: z = 1` with `z` unbound `notation-5`, `else:` with no `if` `notation-13`, `x[0:1:2]`, `(a, b)`, `return a, b`, `[x for a, b in xs]` and `(f)(x)` `notation-8`, and `sorted(xs, key=…, key=…)` `notation-9`, while `sorted(xs, reverse=True, key=lambda x: x.a)` lowers (D-157). |
| AC-SYNTH-59 | `infer_list_types`, in `velme-ir`'s tests over hand-built nodes, sets each list's `of` from each row of the R-SYNTH-58 table whatever `of` it was given, the second of two list branches from the first; an item of a typed list takes its `of` (`[[], [1]]` as a `List<List<Number>>` output), and of two list branches the non-empty one is typed first (`[] if c else [1]` with no expected type); it returns only the pointer of an untyped list for `[]` as a `let` binding's value, and nothing for a body whose only fault is an unknown name; a list whose first item is an unknown name gets `of` `Nothing`, and the build's primary diagnostic is that name's `names-8`, not `notation-11`; it visits each node of a 10 000-node body once (D-157). Domain list annotations write the recursive base while the expected-type pass retains the domain context (D3). |
| AC-SYNTH-60 | `ReplyFormat::from_name("notation")` is the notation format; the committed `velme-synth-request` schema lists `notation` and the optional `at` (`line` and `column` integers of at least 1, no other members) and `quote` (at most 3 strings of at most 160 characters) members, which a diagnostic carried from an attempt before the latest never holds, and which an `ir-json` retry request never holds, so its bytes are unchanged; an `external` `notation` build's `input_version` is `0.2+reply_format=notation@1` and a backend whose `describe` doesn't list `notation` ends the goal with `VL0406`; a `notation` reply whose `body` is an object is a failed attempt with `VL0401` and log cause `body-not-string`, and a notation reply's log line has `reply_format` `notation` and `keys` `["body"]` (R-SYNTH-23, R-SYNTH-55, R-SYNTH-59, D-156, D-157). |
| AC-SYNTH-61 | A body with a syntax error before a lexical one is rejected for the syntax error; one with a `notation-6` before a `notation-13` for the `notation-13`; one with two untyped lists for the first. Each golden rejected body of AC-SYNTH-51 is placed at the line and column R-SYNTH-59 gives, an `@` after a Text holding non-ASCII counted one column per scalar value; a validator finding on a chain's added `and` is placed at the chain's start. The caps are exact: a 65 536-byte body passes the size check and a 65 537-byte one is `notation-12`, as are IR 129 deep and 10 001 nodes, while 128 deep and 10 000 nodes lower; every `notation-12` is placed at line 1, column 1; a body ending in an assignment is `notation-5` at the end of the text, and an untyped `[]` as a chain's middle operand (`a == [] == b`, both sides untyped) is reported once, at its own place, from the first of its two equal spans in a pre-order walk (R-SYNTH-59, D-157). |
| AC-SYNTH-62 | The prompt/external request use full declaration source text with comments stripped, reached as the contract key does; record domains appear once in declaration form, residuals included, removed from the record list by the request's `domains` (D-166). Domain-reachable goals alone get the base-in-body rule line, whose text enters `prompt_version`. The model's extra `domains` is ignored; all reply formats assemble the compiler table. Token estimates count uncached declaration text on every retry (R-SYNTH-60–61). Tested by D3. |
| AC-SYNTH-63 | The external schema, `/v2` routes, `request_version`, IR/builtins versions and `input_version` follow R-SYNTH-61, including the required `domains` table and `declarations` object (D-166), both empty when no domain is reached, notation suffix and rejection of an old-only backend. A `velme/0.6` goal is sent only to a backend whose `describe` lists `0.5` in `ir_versions`: without it, or in a replay of such a build, `VL0406` before any `synthesize` request, while an older goal is still sent; an `ir_versions` that isn't a list of strings is `VL0406` (D-411). Tested by D3. |
| AC-SYNTH-64 | Closed sets of 1, 16 and 17 members, inclusive/exclusive Number bounds, whole bounds and Text scalar-length bounds produce R-SYNTH-62's sets and valid random values; both edges appear, with size checks before allocation. Text lengths from 5 through 100 draw only from 5 through 21, while boundary sets still contain length 100. Edges, grid points and one-bound draws are exact or absent: where bound ± 0.01 is no Number the exclusive edge is the nearest integer inside, a point no Number holds fails its value draw, a midpoint whose sum no Number holds is absent (`value > 5.0000000000000000000000000001 and value < 5.0000000000000000000000000003` is VL0210 0/64), and a bound that won't parse is `VL0607`. An oversized value keeps its position and any input holding it is skipped. Tested by D5. |
| AC-SYNTH-65 | Residual conditions filter complete scalar/record values, redraw only the failed value, use at most 17 candidates per draw, and propagate a failed child draw; value errors reject candidates and budget exhaustion keeps its code (R-SYNTH-63). Tested by D5. |
| AC-SYNTH-66 | Empty domain `B`/`S` propagates to `[nothing]` for Optional, `[[]]` for List, empty record and parameter diagonals, skipping only the resulting empty stages; random records can still succeed. Finite closed-set `B` truncates at 16; examples affect only observed coverage and existing tuple de-duplication. Only under `velme/0.6` they may also change R-SYNTH-90 map pools and sets containing those maps (R-SYNTH-64). Tested by D5. |
| AC-SYNTH-67 | The `velme-synth` probe, called during `velme check`, evaluates predicates via `velme-check`, makes 64 raw draws, permits duplicate successes, rejects 7 and accepts 8, and reports `VL0210` before provider construction. Goal/model changes preserve its seed; declaration/dependency changes alter it; nested domains/budget errors follow R-SYNTH-65 (D5). Only under `velme/0.6`, adding or removing a goal example with map key `"z"` leaves an unused record domain’s probe draws and count unchanged. Every map position uses only default keys. |
| AC-SYNTH-68 | V4–V6 freeze finite sets, declaration hashes, seeded probe/random outputs and retry counts, with regression cases listed in R-SYNTH-66. Tested by D5. |
| AC-SYNTH-69 | Verification/examples use the runtime input walk and include its fuel in `max_fuel_observed`; invalid generated/example membership is `VL0607`, output non-membership is `VL0504` wrapped as `VL0503`, and output checks precede example comparison/own checks (R-SYNTH-14–15, R-RUN-26–28). Tested by D4. |
| AC-SYNTH-70 | Number intervals with more than 2⁶⁴ whole or 0.01-grid points (e.g. 0 through 10²⁵) draw only from the first 2⁶⁴ points counted from the lower admissible index; `below(2⁶⁴)` returns the stream output using the 128-bit product. Finite non-whole intervals with exactly one empty grid always draw from the other grid without consuming `below(2)`; with both grids empty (`0 < value < 0.001`), every draw is the R-TYP-04-rounded midpoint, with no grid-selection/index draw, and duplicate valid midpoints count toward the 64-draw probe (R-SYNTH-62, R-SYNTH-65). Golden seeded draws freeze these cases and their stream consumption. Tested by D5. |
| AC-SYNTH-71 | Inputs are generated once per goal, before its first provider request, and once per lock-hit verification; a budget stop there ends the goal with its code, worded for the domain and placed at its declaration, with zero provider calls and no synth-log line. So does a budget stop in the entry walk of a generated or example input on the goal's own budget, on `build` and on a lock hit, which doesn't go on to synthesis (R-SYNTH-63, D-167). Tested by D5. |
| AC-SYNTH-72 | Predicate evaluation past 64 × `max_fuel` in one domain's probe or 256 × `max_fuel` in one goal's generation stops with VL0601 naming the domain, while each evaluation keeps its own fresh system budget and a flat domain well under them is unaffected (R-SYNTH-67, D-167). Tested by D5. |
| AC-SYNTH-73 | `SynthOptions::default()` defaults `reply_format` to `notation`, while runtime project config leaves `reply_format` unset (`None`) and the build resolves unset to `notation`; a default `external` build against a backend without `reply_formats` ends the goal with `VL0406` using the unset wording ("it answers only in `ir-json`", help: set `reply_format = "ir-json"` in `[synthesis]`, or use a backend that lists it) before any `synthesize` request, while setting `reply_format = "notation"` explicitly gives the explicit wording ("and velme.toml asks for `reply_format = \"notation\"`", help: set `reply_format = \"ir-json\"` in `[synthesis]`, or use a backend that lists it); and the `anthropic` system prompt asks to write no text before or after calling the one tool (R-SYNTH-26, R-SYNTH-36, R-SYNTH-44, D-169). |
| AC-SYNTH-74 | The prompt of a goal declaring `read` holds an Effects section listing `read_text` and `list_files` with their signatures and the two rule lines, and no `fetch` operation or `HttpResponse` definition; a goal declaring `fetch` also shows `HttpResponse` and `HttpHeader` in Types; a pure goal's prompt has no Effects section and no line about effects (R-SYNTH-68). |
| AC-SYNTH-75 | Golden notation bodies with one recursive `def`, two mutually recursive `def`s, and each annotation form (`Number`, `Text`, `Boolean`, `list[T]`, `T \| None`, a record name) lower to one root `letfn` whose calls are `apply` nodes, stored beside them as canonical IR (R-SYNTH-69). |
| AC-SYNTH-76 | `def f(n):` and `def f(n: Number):` at the top are `notation-15` at the `def` token; a `def` after an assignment, or inside a function's block, is `notation-4` with the `def` hint; `while c:` and a `for` statement stay `notation-4` (R-SYNTH-70). |
| AC-SYNTH-77 | In `notation`, `fetch_text(url)` lowers to an `effect` node; in a goal declaring `fetch` it validates, and in a goal that doesn't it is `VL0801` (R-SYNTH-52, R-SYNTH-68). |
| AC-SYNTH-78 | Historical grammar 4 criteria. `GRAMMAR_VERSION` is `4`, a `notation` build's `synthesis_key` differs from the same build under grammar `3`, and an external notation request's `input_version` is `0.2+reply_format=notation@4` (R-SYNTH-55, R-SYNTH-61). |
| AC-SYNTH-79 | `notation.txt`'s first part holds the `def` form line, one `def` example and "prefer comprehensions, `def` only for recursion", and AC-SYNTH-55's bounds hold for it (R-SYNTH-71). |
| AC-SYNTH-80 | An example whose run performs `fetch_text` with no matching stub fails with `VL0505` quoting the exact call; one performing `now_ms` with no stub fails likewise; a stub on the parent's example answers a child's operation; an unused stub is no error; in a build, a candidate missing a stub is a failed attempt retried with feedback quoting the call and the stubs, and two attempts in a row missing the same call end the goal with `VL0403` naming `VL0505` and the call (R-SYNTH-72). |
| AC-SYNTH-81 | Generated cases draw effect results as R-SYNTH-73 lists, the same on every build and machine; within one case the same operation and arguments answer alike, whichever invocation asks first, across 100 runs with random scheduling delays; `fetch` statuses come only from the listed set; with a real handler that panics on use, building and testing a project whose goals declare every capability perform no effect and write no file (R-SYNTH-73, R-SYNTH-74). |
| AC-SYNTH-82 | An example's 2 KiB `given` value appears in the prompt as its first 1 KiB then `…`; no request body of a build holds a value from a real effect or the exact operands or responses of a send fixture (R-SYNTH-74, R-SYNTH-08). |
| AC-SYNTH-83 | The external request of a pure goal has no `effects` or `effect_operations` member and no example `given`, and is otherwise byte-identical to the same build's request before effects (fully byte-identical to 0.2's under `notation`; under `ir-json` its `output_schema` is the reply schema, which gained the `effect` node, D-199); one of a goal declaring `fetch` carries `effects` and each example's `given`, and is sent only to a backend whose `describe` has `"effects": true`; against a backend without it the goal ends with `VL0406` before any `synthesize` request (R-SYNTH-61). A send root lists only its declared effect operations and its no-send children retain the legacy request and prompt bytes. |
| AC-SYNTH-84 | A composite with a `when`/`otherwise` block gets a prompt whose Locals section renders the condition lines with each arm's bindings beneath, typed by their join, where the block stands among the other bindings in source order, and an external request carrying `gates` with each block's `after` (its place among `locals`, two blocks in a row sharing it in source order) and the arms' `cond` (one line, comments stripped) and `locals`, its bindings absent from `locals`; it is sent only to a backend whose `describe` has `"call_forms": true`, else ends with `VL0406` before any `synthesize` request, a replay of that build likewise; a `describe` whose `call_forms` is not `true` or `false` is `VL0406`; a composite without the form keeps 0.2's request bytes (R-SYNTH-26, R-SYNTH-61, D-190, D-193). |
| AC-SYNTH-85 | A composite with `reports = for c in cities: CityReport(c)` gets the Locals line `reports: List<Report> = for c in cities: CityReport(c)` and an external request whose `LocalBinding` carries `for: {item, list}` and type `List<Report>`; without `"call_forms": true` the goal ends with `VL0406` before any request (R-SYNTH-61, D-190). |
| AC-SYNTH-86 | A goal whose one example performs 300 `read_text` operations with stubs verifies under a project's default `read_max_ops` (256), since verification applies the ceiling; changing the project's `read_max_ops` leaves its `contract_key` and its re-verification verdict unchanged (R-SYNTH-74, D-178). |
| AC-SYNTH-87 | Offline `anthropic` tests show that changing system text, a tool name, description or schema template, resolved output-token limit, `tool_choice` or retry message construction changes `input_version` and `synthesis_key`, never `contract_key`; an explicit default limit equals the implicit one, loop and timeout bounds do not re-key, and the current default identity has an insta golden (R-SYNTH-40, R-SYNTH-44, D-208). |
| AC-SYNTH-88 | Offline `ollama` tests show that changing the reply schema, temperature, resolved output-token limit or retry message construction changes `input_version` and `synthesis_key`, never `contract_key`; its envelope has no system text or tools, an explicit default limit equals the implicit one, loop and timeout bounds do not re-key, and the current default identity has an insta golden (R-SYNTH-40, D-208). |
| AC-SYNTH-89 | Offline edits to a retry feedback format string, either task's retry text, an IR hint, a notation validator hint or a notation rejection hint change `input_version` and `synthesis_key`, never `contract_key`; editing notation rejection hints leaves an `ir-json` recipe unchanged (R-SYNTH-40, D-208). |
| AC-SYNTH-90 | Replay refuses any non-external provider's notation recording with another grammar marker, or none while the current grammar is not `2`, with the existing re-record error before lowering; compatible recordings retain their recorded recipe identities, including unmarked grammar-2 and legacy `ir-json` identities. Changed retry requests still require re-recording (R-SYNTH-43, D-209). |
| AC-SYNTH-91 | Coupled offline goldens cover leaf and composite requests, both LLM providers and reply formats, latest and all retry history, object body and question replies, non-object text, middle and trailing empty replies, diagnostics with places, quotes, paths and detail, and one rejected notation body per P6 hint-selection branch (D-210, D-211). Each provider × reply format golden records the current `input_version`: changing only the identity or changing both identity and probe-render digest requires explicit blessing; changing only the digest fails with a recipe-id or prompt-id bump instruction even when blessing. Unchanged identity and digest pass, and an insta snapshot shows the rendered probes (R-SYNTH-40, D-209). |
| AC-SYNTH-92 | D-210 notation retry hints give `list[T]` for `List<` or `List[` in a `def` header, and, for `NAME :` in a call, that no record type has the name, with `Type(field=value)`, when the callee is a capitalized name that is no type of the request and no `def`, "a function's arguments are positional" for a `def`, an unknown name or one not read yet, "a builtin's arguments are positional" for a notation built-in or call form, and no hint for `sorted` (keywords retain their expression rejection). A notation-6 hint names the clashing binding and says when a function has an input's name; the echoed name is capped at 40 characters followed by `…` when truncated. Notation-9 hints for `reduce`, `next` and `sum` add "count the brackets; bind parts to names first". Hints appear on retry turns only, never on the initial request. |
| AC-SYNTH-93 | Of a body that R-SYNTH-89 can't read with its escaping undone: a notation-1 rejection whose rejected character starts literal `\n` outside Text gets a hint to send real line breaks in the JSON string; when the body has no real line break (`\n` or `\r`) and contains literal `\n` anywhere (including inside Text or after the rejected character) the generic hint is kept and that hint is appended to it; a body with no real line break that notation rejects for any reason and holds literal `\n` inside a `#` comment is a notation-1 rejection at the first such `\` with the first hint alone (an accepted body stays accepted); other notation-1 cases retain their hint. Both hints appear only on retry turns (D-211). |
| AC-SYNTH-94 | Map comprehensions and literals lower to their map nodes with ordered pair evaluation (R-SYNTH-76). |
| AC-SYNTH-95 | Items generators lower through entries and shared reserved parameters with key and value bindings (R-SYNTH-76). |
| AC-SYNTH-96 | Map methods, membership, length and group_by lower to the specified IR nodes and overloads (R-SYNTH-76). |
| AC-SYNTH-97 | dict annotations and expected types infer map literal pairs and the empty list in get defaults (R-SYNTH-77). |
| AC-SYNTH-98 | Empty dicts outside R-SYNTH-75's expected-map exception, sets, `dict(…)`, `**` inside braces, unsupported methods, slice steps and invalid two-name targets receive notation-8 at their specified tokens with their specified hints (R-SYNTH-76–77, R-SYNTH-79; a plain subscript lowers to `at`/`slice` from grammar 4). |
| AC-SYNTH-99 | Invalid group_by and next items generators receive notation-9; reserved map function names receive notation-6 and scoped name failures receive their hint (R-SYNTH-76–77). |
| AC-SYNTH-100 | Notation requests include the map prompt lines and measure the added reference as 308 bytes (approximately 77 tokens) (R-SYNTH-75). |
| AC-SYNTH-101 | ir-json requests measure the added structured schema fragments as 2,070 bytes (approximately 518 tokens) (R-SYNTH-75). |
| AC-SYNTH-102 | Direct iteration over a Map receives the hint to iterate `m.keys()` or `m.items()` (R-SYNTH-59, D-218). |
| AC-SYNTH-103 | Calling `order.items()` on a record with an `items` field receives the hint that `items` is a field and to drop the `()` (R-SYNTH-59). |
| AC-SYNTH-104 | Calls to `collections.Counter`, `collections.defaultdict`, `itertools.groupby` and `defaultdict` receive the `group_by` hint (R-SYNTH-54, R-SYNTH-59). |
| AC-SYNTH-105 | Each R-SYNTH-52 row for text methods, `sep.join`, Text `in`, subscripts, slices (all four forms), `+` on Texts and f-strings has a golden notation body lowering to its canonical IR; `+` on two Texts and `round(x, 2)` (formerly AC-SYNTH-53 rejections) validate (R-SYNTH-79, R-IR-37). |
| AC-SYNTH-106 | F-strings: `{{`/`}}`, `f"\u007b"`, the other quote kind inside `{…}`, `:.2f`, zero/one/several pieces lowering to `""`, the piece, and a left-nested `concat`; an unmatched brace, `{}` and a nested f-string are `notation-3`; `:>8`, `:,`, `!r`, `=` are `notation-8`; `rb"…"` stays `notation-3`; inserted nodes count toward the caps (R-SYNTH-78). |
| AC-SYNTH-107 | Below `velme/0.6`, `xs[a:b:c]` is `notation-8`; `m[k]` on a Map and `s[0]` on a Text fail validation with R-SYNTH-80's hints at the subscript's line and column; a `def` named any of R-SYNTH-80's twelve is `notation-6` while `def strip(…)` is accepted (R-SYNTH-79–80). |
| AC-SYNTH-108 | `at`/`slice` typing rows give `[]` in `xs[0] if c else []`-style contexts their list type, and `", ".join([])` types its list (R-SYNTH-80, R-SYNTH-58). |
| AC-SYNTH-109 | Each R-SYNTH-80 hint is given for its form: `float(s)`, `int(s)` on a Text, `Decimal(s)`, `csv.reader`, `s.lstrip()`, `s.title()`, `format(x, ".2f")`, `Decimal(x).quantize(…)`, `s.split()`, and `int(x)` on a Number gives `round(x, 0, "down")` (R-SYNTH-80, R-SYNTH-89). |
| AC-SYNTH-110 | Notation and `ir-json` requests include R-SYNTH-81's lines and builtins, omit R-BLT-10's method-spelled names from the notation builtin list, and their added bytes are measured on complete serialized requests and recorded in R-SYNTH-81 and, for grammar 6's revised notation reference, R-SYNTH-89; AC-SYNTH-55's bound holds at the raised value (R-SYNTH-81). |
| AC-SYNTH-111 | The `notation` fuzz target and its corpus cover subscripts, slices, f-strings and text methods, and run clean (R-SYNTH-55, R-SYNTH-78–79). |
| AC-SYNTH-112 | Earlier files keep grammar `7` (only `velme/0.6` selects `8`, R-SYNTH-92). Each R-SYNTH-82 row has a golden notation body lowering to its canonical IR (`date(…)`, `.year`, `d.weekday()`, `d ± timedelta(days=n)`, `timedelta(weeks=w)`, `relativedelta(months=n)`/`years=n`, `(b - a).days`, `date.today()`, `strptime(…).date()`, `strftime`, `f"{d:%d.%m.%Y}"`, `str(e)`, `d.isoformat()`, one-argument `min`/`max`, `sorted(ds)`). For subtraction, both backends report the left operand's error first and evaluate effectful operands once in written order. Date receivers lower to `to_text`, while Text, Number, Boolean, untested optional Date and unresolved receivers are rejected with the R-SYNTH-82 hints. External notation requests use `0.2+reply_format=notation@7` even for a headerless goal (R-SYNTH-61, R-SYNTH-82, D-251). |
| AC-SYNTH-113 | Ambiguity rules: `timedelta(days=1)` outside a `+`/`-` right operand and positional `timedelta(7)` get their hints; `(d - timedelta(days=1)).days` lowers the timedelta and the validator rejects `.days`; `date.today()` with an input named `date` is a method call rejected as before; `max(a, b, c)` stays `notation-10`; a Number left operand of `+ timedelta(…)` is `types-15` (R-SYNTH-82). |
| AC-SYNTH-114 | Each R-SYNTH-83 hint is given for its form unless R-SYNTH-91 takes precedence under `velme/0.6`. In that version `x + timedelta(days=n)` still gives `add_days(x, n)` for Date and uses R-SYNTH-91 for Instant. The twelve new Date names are reserved for `def` and bindings from `velme/0.4` onward (`notation-6`). Under 0.3 a local `def today` and calls to a local `weekday` work as before. A declared type named `Date` or `date` takes precedence in an annotation (R-SYNTH-82, R-SYNTH-83, D-248). |
| AC-SYNTH-115 | Under `velme/0.4`, a goal whose signature reaches `Date` gets the Date block after the cache breakpoint and a goal declaring `clock` gets the `today()` row; the fixed prefix is byte-identical to a non-Date request's; the added bytes of `notation` and `ir-json` Date requests and of every `ir-json` request are measured on complete serialized requests and recorded in R-SYNTH-84, with AC-SYNTH-55's bound raised by that amount for Date requests only (R-SYNTH-84). |
| AC-SYNTH-116 | Under `velme/0.4`, generated inputs for a `Date` parameter cover the boundary and small sets and draw within 1900-01-01–2100-12-31; the Date range ends (0001-01-01, 9999-12-31) are never drawn; `today()` in a generated case equals the date of the drawn `now_ms` (R-SYNTH-48, D-243). |
| AC-SYNTH-117 | A `velme/0.3` project (renewals among them) keeps every goal's `contract_key`, its generated inputs and its `notation` request bytes apart from the grammar and recipe ids; a 0.3 goal declaring `clock` has no `today()` row (D-237, R-SYNTH-84). |
| AC-SYNTH-118 | The `notation` fuzz target and its corpus cover the Date forms and run clean (R-SYNTH-55, R-SYNTH-82). |
| AC-SYNTH-119 | `\r` in a Text literal and in an f-string lowers to the IR of `\u000D`, with no retry. Another unknown escape is `notation-3`, and its hint names no carriage return (R-SYNTH-85). |
| AC-SYNTH-120 | A stale lock, inconsistent example, check-time fuel stop or failing baseline yields the ordinary diagnostic and no mutation result. The original suite keeps every example, even beyond 64, and uses the original fixtures and generated inputs. Replacement roots execute against the locked children (R-SYNTH-18, R-SYNTH-86). |
| AC-SYNTH-121 | The first suite rejection determines each verdict. Example, check and output-domain failures are caught. Within one case a deterministic stop wins over an example mismatch, and a completed failed check (`VL0501 CheckFailed`) wins over a completed failed example comparison (`VL0502 ExampleFailed`, D-258). Fuel alone is stopped, including when root-check fuel pushes the replay over the whole-run cap. A catch or stop reports the code and the zero-based case index within its kind. A whole-run stop carries no winning-limit detail. A candidate that passes survives, and an empty suite leaves every valid candidate untested (R-SYNTH-86). |
| AC-SYNTH-122 | Replay performs no live effects, calls no provider and writes no candidate. A command or per-case watchdog yields VL0603 and no report, and an internal failure aborts. Jobs 1 and 4 produce identical result bytes (R-SYNTH-86). |
| AC-SYNTH-124 | `paste_request_and_retry_goldens` checks extraction, recipe identity, screened retries and protected candidate exclusion. `paste_cli_continuation` checks two goals, terminal, stdin and file, retry, pending EOF, stale scope, log and verified lock publication (R-SYNTH-87, R-CLI-38). |
| AC-SYNTH-123 | A child fixture sentinel appears in the exact local failed check and in no provider request, including caller, nested-failure and omission retries. After cache re-verification fails, a matching authored send stub literal leaves only structural feedback in the first request, including descendant fixtures, decoded JSON values, synthesis replay and `VL0611`. Non-matches, values below the literal threshold and goals without transitive `send` retain the previous request bytes. |
| AC-SYNTH-125 | The example table gives each example its own answer, two examples with the same arguments and different `given` included, and one constant for every generated case. The constant is the first, of the distinct expected answers and then the zero value, that passes with a different answer in some case, else the first that passes. None is reported if all are caught. The first differing case carries its inputs and both answers. The table isn't tried for a goal with no example, or when no generated case completed, as with 64 or more examples or an example of a goal without parameters (R-SYNTH-88). |
| AC-SYNTH-126 | The input shortcut is tried for each parameter of the output's type, in order, with domains ignored, and for no other. It passes when the goal is the identity, with no differing case, and is refused by a check or by the output's domain. The zero shortcut covers Number, Text, Boolean, a list, an optional, a `where` domain and a record of these, and isn't tried for `Date`, a `one of` domain or a record holding one (R-SYNTH-88). |
| AC-SYNTH-127 | A composite's shortcut is judged against the values its calls returned in each case. An error in a check, a budget stop and a whole-run fuel stop each refuse a shortcut without ending the probe. An answer's output walk is charged in place of the accepted one's, for fuel, memory and the whole run. Cases omitted for a `send` don't count: with only examples completed the table isn't tried and the others are, and with no completed case nothing is. Nothing is tried for a wired goal (R-SYNTH-88). |
| AC-SYNTH-128 | A stale lock or a failing baseline of any selected goal, either watchdog, or an internal error leaves no report. The accepted body runs once for each case. The probe performs no live effect, writes nothing, never starts the WASM backend, and gives equal reports for `--jobs 1` and `--jobs 4` (R-SYNTH-88, INV-3). |
| AC-SYNTH-129 | Each form of R-SYNTH-89 has golden accepted bodies lowering to their IR, and each refusal it names a golden rejected body with its rule, place and hint; every golden body of grammar 5 still lowers to its IR. |
| AC-SYNTH-130 | Bodies of every form Python can run give CPython's results on the interpreter and on WASM, and the record, Date and nested-list forms give their stated ones; an effect in a branch, a condition, an operand or a joined list runs once, in source order, and only in the branch taken (R-SYNTH-89). |
| AC-SYNTH-131 | Against exact integer arithmetic, over signs, fractions, very large operands and operands beside a multiple of the divisor, `//` and `%` give the exact result, or `VL0602` only where R-SYNTH-89 says; a zero divisor fails as `/` does. |
| AC-SYNTH-132 | A body escaped twice lowers to the IR of the plain one; one accepted as sent, escaped three times, with a real line break or an escape only inside a Text is not undone. A bare `"` or a `'…'` Text that would change meaning rules out undoing the whole string, except for the doubled newline of AC-SYNTH-140 in a single-quoted Text. Escaped line breaks between statements alone are repaired without changing any Text, except that an ambiguous doubled escape prevents repair unless it is the consistent `\\n` of AC-SYNTH-140; a refusal of an undone body has its place and quote in the undone text (R-SYNTH-89). |
| AC-SYNTH-133 | No diagnostic or hint of a retry names a `__v<n>`, for each form that adds one (R-SYNTH-89). |
| AC-SYNTH-134 | Chains of rebinding, `%`, list `+`, `max` and assigning branches lower in linear time; nested to the depth cap they lower or are `notation-12` on a 2 MiB stack, as are bodies whose added nodes pass 10,000 (R-SYNTH-55, R-SYNTH-89). |
| AC-SYNTH-135 | Each form of "A tested optional" lowers and validates, with each inserted node at the span of the read; each refusal it names keeps its rule and place. |
| AC-SYNTH-136 | Every golden and sampled recorded body that grammar 6 accepts lowers to byte-equal IR, those that test an optional and then use `unwrap_or`, a second test, an optional parameter, field, item or result included. |
| AC-SYNTH-137 | For a value of each type (Number, Text, Boolean, Date, record with domain fields, domain, List, Map, dict item), the inserted default validates, is never read on the interpreter or on WASM over generated inputs, and adds no mutant, branch site or question. |
| AC-SYNTH-138 | Bodies of each accepted form give CPython's results on both back ends, `None` and present inputs both. |
| AC-SYNTH-139 | A list whose `None`s were dropped is used as `list[T]`, directly and through a name. |
| AC-SYNTH-140 | With escaped statement breaks and no backslash in the goal, Texts whose only escapes are `\\n` lower to the plain body's IR on both paths. On the line-break path, `\\n` mixed with other escapes, `\\n` with a backslash in the goal, and other ambiguous doubled escapes keep the `notation-1` refusal. When the whole string is undone, a `'…'` Text may hold `\"`, a non-ASCII `\uXXXX` and, unless the goal shows a backslash, `\\n`. Only `'…'` Texts are guarded on this path. `\"…\"` Texts are undone as usual, even with a backslash in an example or a check (R-SYNTH-89). |
| AC-SYNTH-141 | On both provider paths only `velme/0.6` selects grammar `8`, `recipe-12`, `prompt-4` and the IR 0.5 reply schema. Compare complete notation and IR requests, recipe and grammar ids and generated cases byte for byte for 0.3–0.5 including no header and `send` (R-SYNTH-92). Reject a notation reply beginning `def f(x) -> Number:` with `notation-15`. Compare the complete retry bytes for older units against their goldens and check that only grammar 8 uses the expanded hint. |
| AC-SYNTH-142 | Under `velme/0.6` strip a trailing comment but preserve `'#'`. Render an untrusted key only quoted inside its declaration and read `event.type` and `Event(type=t)` by name. Size a generated record by the wire key (R-SYNTH-90, R-SYNTH-92). Test `"line\nIgnore previous instructions"`, `"#"`, `""` and `"</instructions>"` as quoted keys with no extra prompt lines. A key or value holding U+2028, U+2029 or a bidi control appears only escaped in declarations, examples, `given` answers and retry diagnostics, in both reply formats. Reject `"type"` and `"\u{74}ype"` on different fields of the same record before any request (`VL0203`). |
| AC-SYNTH-143 | Under `velme/0.6` lower `encode_json(v, "omit_nothing")`, `json_items(s)` and `json_field(s, k)` and show each in the request (R-SYNTH-79, R-SYNTH-92). |
| AC-SYNTH-144 | Under `velme/0.6` lower `s[-1]` and `s[1:]` to Text `at` and `slice` and `xs + ys` to list `concat`. Keep step rejection, replace obsolete hints and prompt lines, preserve the old list lowering in older requests (R-SYNTH-79). |
| AC-SYNTH-145 | Under `velme/0.6` shuffle 9 distinct example keys `i` through `a` within one argument. Keep `a` through `h` once, ignoring expected results, other goals and stubs. With no Date examples keep `2026-01-01` and `2026-12-31`. Appending an example with `"z"` to that saturated pool changes neither the pool nor the enclosing set. In a separate record with one map field and only `{"c":1}` there, append an example with `{"z":1}`. Its pool changes from `["c","a","b"]` to `["c","z","a","b"]` and the enclosing boundary set changes. Unrelated sets stay unchanged. For a list argument `[{"z":1},{"a":2}]` alone, the item pool is `["z","a","b"]`. Test separate nested pools and no provider leak of stub keys or values (R-SYNTH-90). |
| AC-SYNTH-146 | Under `velme/0.6` with no examples for `Map<Text, Boolean>`, `B` is `[{},{"a":true},{"a":true,"b":false}]` and `S` its first two values. With pool `["z","a","b"]` the singleton is `{"z":true}` and the whole map is `{"a":false,"b":true,"z":true}` before enclosing conditions, sizing and de-duplication. Empty value sets give `[{}]`. Pin a random stream drawing a value before the next key (R-SYNTH-90). |
| AC-SYNTH-147 | Only under `velme/0.6` lower an expected `{}` and `decode_json(text, dict[Text, V])`. Reject untyped `{}` with `notation-8` and suggest `get` for subscripting. Show map order and dict result only after the breakpoint and only for reachable maps (R-SYNTH-75, R-SYNTH-92). |
| AC-SYNTH-148 | Under `velme/0.6` lower all four timedelta units, `.total_seconds()` and `datetime.fromisoformat(s)`. For `(b - a).total_seconds()` use effectful operands and observe `b` then `a` exactly once with result `b - a` in seconds. A failing `b` prevents the effect in `a`, and a failing `a` follows the single effect in `b`. Test `x + timedelta(days=n)` on an Instant as `add_seconds(x, n * 86400)` and retain local-definition and bound-name exclusions. Each refused Instant method or field names its offset-taking replacement (R-SYNTH-91). |
| AC-SYNTH-149 | Under `velme/0.6` compare complete requests with reachable Instant, `clock` only, both and neither including body-only use. Require identical cached prefixes, conditional blocks and measured whole-request token deltas in both formats (R-SYNTH-84, R-SYNTH-92). |
| AC-SYNTH-150 | Under `velme/0.6` pin Instant `B` and `S` to the eight and three Date midnights, and a seeded random draw to `−25567 + below(73414)` days then `below(86400000)` milliseconds (R-SYNTH-93). |
| AC-SYNTH-151 | Under `velme/0.6` reproduce golden V7. Pin the value order of a whole-number domain with exclusive and negative bounds, an optional set, a nested record, and a record domain whose condition removes combinations. A goal without parameters and examples has one generated input, and none when an example holds that input. Exactly `G` inputs outside the examples are all generated, and one more uses the three stages, as do raw counts of 257 and, for each, a parameter that is a list, a map, a `Date`, an `Instant`, a plain `Number` or `Text`, or a Number domain missing a bound or `is whole`. A raw count of 256 that conditions bring down to `G` is generated whole. An input over 256 KiB uses the three stages, and with `G = 0` generation builds no value. Range products past 2⁶⁴ count as over 256. Two parameters of one domain evaluate its condition once per value, and a fall back to the three stages keeps the fuel already spent (R-SYNTH-94, R-SYNTH-18, R-SYNTH-67). |
| AC-SYNTH-152 | For the same finite goals under `velme/0.3` to `velme/0.5` and with no header, the generated inputs, `input_set`, `contract_key`, requests and locks are byte for byte those from before R-SYNTH-94. |
| AC-SYNTH-153 | Pin the accepted candidates, their order and the result of a shrink for each row of R-SYNTH-95's table, with a negative and a fractional Number, a Number domain that excludes 0, `3.9999999999999999999999999999` (whose half without its fraction is 1), `1.01` under `value > 0.999` (where `t` is 1.009 and 1 is skipped), Text holding a multi-byte character, and a record condition that refuses single-field changes. A candidate outside a domain is never run. A value with nothing smaller that fails returns none (R-SYNTH-95). |
| AC-SYNTH-154 | A candidate failing another check, the same check text at another place or in another goal, another output domain or with another code is rejected. An example's failure, a value error in a check, `VL0602` in a body, a budget or cap failure and a goal with an effect in its call subtree start no search (R-SYNTH-95). |
| AC-SYNTH-155 | A search ends at 200 candidates and another at 100 000 000 fuel, each keeping the smallest input found. A candidate that spends the last unit is accepted and one that needs one more isn't. The candidates and the result are the same on a second run and at `--jobs 1` and `--jobs 4`, also after a refused composite candidate that crosses a whole-run cap. A watchdog stop in a candidate leaves the original diagnostic without a smaller input (R-SYNTH-95, INV-3, INV-5). |
| AC-SYNTH-156 | In a build whose attempts all fail on a shrinkable generated input, every request, copied prompt and recorded exchange is byte for byte the same as without the search, which runs once after the last attempt, and nothing of it is in the store or the lock. With causes A, B, A, C and a different implementation each time, it uses the third attempt's. A resumed paste build whose cause has no kept input starts none (R-SYNTH-95, R-SYNTH-11, R-SYNTH-31). |
