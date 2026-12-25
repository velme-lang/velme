# 90 — Error Codes, Enumerations & Glossary

**Status:** Reference · **Area:** ERR
**Read when:** emitting or matching a diagnostic, adding a code, needing the exact values of a failure kind or reserved
word, or checking what a term means.
**Depends on:** [SPEC](../SPEC.md), [92-decisions-questions](92-decisions-questions.md)

## 1. Purpose & boundaries

The single catalog of diagnostic codes (D-17), runtime failure kinds, reserved words and project vocabulary. Rules that
*raise* a code live in the owning spec; this file owns the code, its name and its learner-facing message.

**R-ERR-01** Codes are `VL` + 4 digits, grouped by phase (D-17). A released code is never reused or renamed to a
different meaning (INV-10); a retired code stays in the table marked `retired`.
**R-ERR-02** Each code is defined once in `velme-diagnostics` (name, severity, message template, help template) and
referenced by name everywhere, tests included (CC-CONST).
**R-ERR-03** Messages follow the style guide in `tooling/40` §3.5. `{…}` placeholders below are filled from the
diagnostic's data.

## 2. Diagnostic codes

| Code | Name | Raised in | Meaning | Learner message (sample) | Was |
|---|---|---|---|---|---|
| VL0101 | UnexpectedToken | syntax | parser met a token it can't use here, incl. `result` named before a goal's last call binding, used as a call argument or in a condition, or bound in an arm of a block with no `otherwise` (D-62, `language/12` R-GOAL-23) | I didn't expect `{found}` here — I was looking for {expected}. / `result` can only name the last binding. / `result` needs an `otherwise:` arm that binds it too. / A condition can't use `result`: the goal hasn't made it yet. | A001 |
| VL0102 | InconsistentIndentation | syntax | dedent to a width no enclosing block uses | This line's indentation doesn't line up with the lines above it. | A001 |
| VL0103 | TabIndentation | syntax | tab in leading whitespace (D-19) | Please indent with spaces, not tabs. | A001 |
| VL0104 | ReservedWord | syntax | reserved future word used (D-24) | `{word}` is coming in a later Velme version — try another name. | — |
| VL0105 | UnterminatedText | syntax | text literal missing closing quote | This text starts with `"` but never ends. | A001 |
| VL0106 | UnsupportedLanguageVersion | syntax | header is not exactly `velme/0.3` or `velme/0.4`, including `velme/0.2` and `velme/0.1` (D-185, D-237) | This file is written for `{version}`, but this Velme understands `velme/0.3` and `velme/0.4`. Only for an older known header (`velme/0.1`, `velme/0.2`) add help: Change the header to `language: velme/0.4` and rebuild the lock. | — |
| VL0107 | LintWarning | syntax, names/types | warning: naming convention (`language/10` R-SYN-06), bidi control character in text (R-SYN-22), declaration named like a built-in (D-64) (D-69) | `{name}` works, but Velme style writes it `{suggestion}`. | — |
| VL0201 | UnknownType | names/types | type name not declared | I don't know a type called `{name}`. | A003 |
| VL0202 | UnknownName | names/types | identifier not in scope; an effect operation named in a check (`language/13` R-CHK-03) | I don't know what `{name}` is here. (help, for an effect operation: "`now_ms` uses the `clock` effect, and checks never use effects (R-CHK-03)", naming the operation and its capability; in a `when` condition "… and conditions never use effects; call a goal that declares `clock` on an earlier line and test its result", in a domain's condition "… and a domain's condition never uses effects") | — |
| VL0203 | DuplicateDeclaration | names/types | type/goal/field/parameter declared twice, or a user type named like a prelude record `OutputFile`, `HttpResponse` or `HttpHeader`, with a rename hint (`language/11` R-TYP-34), or a second `given:` stub for the same operation and arguments in one example ("already given on line N", `language/12` R-GOAL-31) | `{name}` is already defined on line {line}. | — |
| VL0204 | TypeMismatch | names/types | value's type differs from the expected type, a source literal violates a domain's set/simple constraints or HIR-checked residual condition, or a closed-set comparison names a non-member literal (R-TYP-31–32), including a domain-typed constant inside a record or list literal of a `check` item (D-171), or a list item of a different domain than the list's element; a `when` condition that isn't Boolean (`language/13` R-CHK-16); a conditional binding with no `otherwise` arm, of type `T?`, passed where `T` is expected, with help suggesting `otherwise:`, or a name whose arms' types have no join, with help naming both arms (`language/12` R-GOAL-28, D-192); a `given:` stub that doesn't type against its operation (R-GOAL-31); a `for` over a path that isn't a list ("Expected a list, but got {found}"), with help suggesting `otherwise:` for a `List<T>?` bound by a block with no `otherwise` (`language/12` R-GOAL-29) | Expected {expected}, but got {found}. Domain non-member: `{value}` isn't a valid `{domain}`: {reason}. | A004 |
| VL0205 | UnknownField | names/types | record has no such field | A `{type}` doesn't have a field called `{field}`. | — |
| VL0206 | InvalidOperandType | names/types | operator applied to unsupported types | `{op}` can't be used with {left} and {right}. | A004 |
| VL0207 | NullableAccess | names/types | field access on un-narrowed `T?` (D-6) | `{expr}` might be empty — check `is not empty` first. For a value without a name, such as `maximum(xs)`, which can't be narrowed (R-TYP-22): `{expr}` might be empty, and `is not empty` can't rule that out for a value without a name. | — |
| VL0208 | RecursiveType | names/types | record type contains itself directly or indirectly | `{type}` contains itself, which Velme doesn't allow yet. | — |
| VL0209 | InvalidDomain | names/types | invalid domain declaration (R-TYP-29, R-CHK-14): unsupported base; empty, duplicate or non-Text set member; more than 1 000 members or over 64 KiB total decoded UTF-8 across members; ill-typed/non-Boolean condition; a simple constraint on the wrong base; repeated lower/upper/whole constraint; a negative or fractional literal Text length bound (computed bounds remain residual filters); no representable value in the simple interval; a domain-typed constant in a record or list literal of its condition that is not a member (D-171) | Domain `{domain}` is invalid: {reason}. | — |
| VL0210 | TooFewValidValues | names/types | `velme check` declaration-local probe finds fewer than 8 valid draws out of 64 (R-SYNTH-65); includes residual value-error rejections, not budget failures | Domain `{domain}` produced only {valid}/64 valid values; at least 8 are needed. Loosen its condition. | — |
| VL0301 | UnknownGoal | calls/graph | call names an undeclared goal | I don't know a goal called `{name}`. | A002 |
| VL0302 | CallArityMismatch | calls/graph | wrong number of arguments | `{goal}` needs {expected} inputs, but got {found}. | A006 |
| VL0303 | InvalidCall | calls/graph | call not allowed here (e.g. goal used outside its `call` block, self-call outside `examples`) | `{goal}` can only be used after it's listed in `call:`. | A006 |
| VL0304 | CallCycle | calls/graph | cycle in the goal call graph, incl. self-call | These goals call each other in a circle: {cycle}. | A005 |
| VL0305 | BindingUsedBeforeDefinition | calls/graph | binding referenced before its line | `{name}` is used before it's made — move its line up. | — |
| VL0306 | DuplicateBinding | calls/graph | two bindings share a name, a binding shadows an input, or a `for` variable reuses an input or binding name (`language/12` R-GOAL-29) | `{name}` is already used in this goal. | — |
| VL0307 | GoalHasNoBody | calls/graph | goal has neither `plan` nor `result` binding (D-4) | `{goal}` needs a `plan:` that says what it should do. | — |
| VL0308 | InvalidBudget | calls/graph | `budget` line has an unknown key or unit, a bad (including any `.`, D-78) or repeated value, or a value above the system cap (D-8, `language/12` R-GOAL-20) | `budget` can only make limits smaller — `{key}` can be at most `{cap}`. | — |
| VL0309 | EffectNotDeclared | calls/graph | a goal's `effects` line lacks an effect one of its `call` children declares (`language/12` R-GOAL-25, D-186) | `{goal}` calls `{child}`, which uses `{effect}` — add `{effect}` to `{goal}`'s `effects` line. | — |
| VL0310 | InvalidEffects | calls/graph | an unknown or repeated capability name in an `effects` line (R-GOAL-24, R-SYN-25), or a `given:` stub naming no operation for the selected language version or an effect outside the goal's subtree (R-GOAL-31) (D-186) | `{name}` isn't an effect Velme knows. Effects are: {capabilities for the language version}. / `{name}` is listed twice in `{goal}`'s `effects` line. / This example gives `{op}`, but `{goal}` doesn't use `{effect}`. / `{name}` isn't an effect operation. Operations are: {operations for the language version}. | — |
| VL0311 | BranchMismatch | calls/graph | the arms of one `when` or `choose` block don't bind the same names (R-GOAL-28, D-186) | Every choice in this block must make the same values — `{name}` is missing from the `{arm}` choice. | — |
| VL0401 | IRSchemaInvalid | IR/synthesis | the reply is not a `{"body"}` document, or the body fails the IR schema (D-103), or a signature, `literal.type` or `decode.as` contains a Map/Entry excluded by the schema ([RFC 0003](../../../rfc/0003-maps-and-group.md), D-213), or a notation body breaks a `notation-N` rule (`compiler/22` R-SYNTH-54, D-152) | The generated program wasn't in the right shape. | A007 |
| VL0402 | IRInvalid | IR/synthesis | IR schema-valid but fails validation (names, types, capabilities, `Call`), including an unknown effect `op` (stage 3, D-63), invalid map keys, map equality or map JSON encoding (stage 4, D-213, D-215, D-219) | The generated program broke a rule: {rule}. | A007 |
| VL0403 | SynthesisFailed | IR/synthesis | no accepted IR after max retries, or `max_calls_per_build` reached; states the cause (`compiler/22` R-SYNTH-31) | Velme couldn't build `{goal}`: {cause} ({count} of {tries} tries). | A008 |
| VL0404 | ProviderUnavailable | IR/synthesis | provider unreachable, rate-limited, or `--offline` with a goal that neither the lock nor a recheck (`runtime/32` R-ART-31) settles | Velme couldn't reach the AI helper to build `{goal}`. / With `--offline`: `{goal}` needs building, and `--offline` is on. (help: run `velme build` without `--offline`) | — |
| VL0405 | ProviderNotConfigured | IR/synthesis | no provider/model/API key/external URL configured, an API key or `VELME_EXTERNAL_TOKEN` that can't be one, the Ollama server lacking the model, the provider rejecting the key, or the `external` backend rejecting the token or wanting one (a 401 or 403), or the Anthropic API not knowing the model (a 404), or the provider rejecting a generation request with another `4xx` (`compiler/22` R-SYNTH-07, D-150), or a model outside the user's `allowed_models` (`tooling/40` R-CLI-26) | I can't write `{goal}` because no AI provider is set up. The CLI names what is missing instead: "The {provider} provider needs {an API key, a model or a URL}, and there isn't one." (help: the flag or `{env_var}` to set), "The API key in `{env_var}` can't be used." / "The token in `VELME_EXTERNAL_TOKEN` can't be used." (help: a token is 16 or more visible ASCII characters with no spaces: fix the variable, or unset it), "The Ollama server doesn't have the model `{model}`.", "The Anthropic API doesn't know the model `{model}`.", "The model `{model}` isn't in your allowed models." (help: you allow {list}; pick one with `--model` or `VELME_MODEL`); a rejected key: "I can't write `{goal}` because the API key was rejected."; a rejected token: "I can't write `{goal}` because the external backend rejected the token." (help: check the token in `VELME_EXTERNAL_TOKEN`, or unset it if the backend needs none); a 401 or 403 with no token sent: "I can't write `{goal}` because the external backend wants a token." (help: set `VELME_EXTERNAL_TOKEN` to the token the backend expects); a rejected request: "I can't write `{goal}` because the provider rejected the request (HTTP {status})." (help: check that the model takes this kind of request, or choose another model with `--model`; note: `The provider said: "{message}"`, the API's own message with the key taken out, cleaned and bounded, when it gave one), or "I can't write `{goal}` because the provider rejected the request." when no status is known (a script's `rejected`) | — |
| VL0406 | BackendFailed | IR/synthesis | `external` backend answered a `5xx` after the transport retries, another non-2xx status or a redirect, replied with non-JSON or a body over 2 MiB, a reply of no known kind, `{"error"}`, a `describe` that doesn't list the `reply_format` the project asks for (or the default `notation`), a `describe` whose `effects` or `call_forms` is not `true` or `false`, or a goal using what its backend's `describe` doesn't advertise: `when`/`choose` blocks or `for` lines without `"call_forms": true`, effects without `"effects": true`, refused before any `synthesize` request (`compiler/22` R-SYNTH-26, R-SYNTH-61, D-156, D-169, D-190); the notes carry the last 4 KiB of the response body (D-42, D-101) | The backend `{backend}` couldn't build `{goal}`: {reason}; when `describe` lacks an unset format: The backend `{backend}` couldn't build `{goal}`: it answers only in {only}. (help: set `reply_format = "ir-json"` in `[synthesis]`, or use a backend that lists it); when set explicitly: The backend `{backend}` couldn't build `{goal}`: it answers only in {only}, and velme.toml asks for `reply_format = "{asked}"`. (help: set `reply_format = "ir-json"` in `[synthesis]`, or use a backend that lists it); when the goal uses what `describe` doesn't advertise: The backend `{backend}` couldn't build `{goal}`: it doesn't take {what}. (help: use a backend whose `describe` says `"{member}": true`), {what} e.g. "`when`, `choose` or `for` lines" and {member} `call_forms` | — |
| VL0407 | PlanUnclear | IR/synthesis | the AI helper or `external` backend replied with a question instead of IR (`compiler/22` R-SYNTH-32, D-43) | Velme needs more detail to build `{goal}`. Add the answer as an example, or to the plan, and build again. | — |
| VL0408 | SynthesisPending | IR/synthesis | the `external` backend replied `{"pending"}`: the request is queued for a person or tool and has no answer yet (`compiler/22` R-SYNTH-41, D-45) | `{goal}` is waiting for an implementation from `{backend}`. Build again once it's ready. | — |
| VL0409 | SynthesisBlocked | IR/synthesis | an ancestor of a goal that ended with no artifact (for any reason: `VL0403`..`VL0409`, a `VL06xx` such as `VL0603`, or `VL0607`; under `--locked`, `VL0701`, `VL0702` or `VL0703`) is not synthesized (`compiler/22` R-SYNTH-42, D-56) | `{goal}` wasn't built because `{child}` {reason}. Under `--locked`, which builds nothing, and where the child's code is `VL0701`, `VL0702` or `VL0703`: `{goal}` wasn't checked because `{child}` isn't usable. | — |
| VL0501 | CheckFailed | checks | a `check` assertion evaluated false | `{goal}` didn't pass its check: `{check}`. | A009 |
| VL0502 | ExampleFailed | checks | an `examples:` item produced a different value | For {given}, `{goal}` gave {got} but the example expects {expected}. | A009 |
| VL0503 | VerificationFailed | checks | candidate IR failed checks/examples during build (per-attempt; final is VL0403, except a compiler-built wired goal that fails its own examples or checks, whose final code is VL0503) | The generated program didn't pass `{check}` for {input}. | A009 |
| VL0504 | OutputOutsideDomain | checks | a goal output is outside its declared domain, deeply, before its own checks; a condition value error counts as non-membership, budget failures keep their code (R-RUN-26) | `{goal}` returned a value outside `{domain}` at `{path}`: {reason}. | — |
| VL0505 | EffectNotGiven | checks | an example performs an effect that no `given:` stub answers, or no passing root example exercises an outbound operation with its exact stub, `now_ms` and `fresh_seed` included (`language/12` R-GOAL-31, D-186); in a build it is a failed attempt, wrapped in `VL0503` and retried, and two attempts in a row missing the same call end the goal with `VL0403` naming `VL0505` and the call under default `stop_on_repeat` (`compiler/22` R-SYNTH-72); under `velme test` against a lock it is reported itself | This example doesn't say what `{call}` gives. (help: Add `given:` with `{call} == …`. For `fetch`, use `HttpResponse(status: 200, headers: [], body: "…")` as the result placeholder.) | — |
| VL0506 | ExampleContradictsCheck | checks | an example's expected value fails a check, or two examples have equal inputs and different expected values (R-CHK-17, D-250) | This example contradicts a check or another example for `{goal}`. | — |
| VL0601 | BudgetExceeded | runtime | fuel exhausted (deterministic, D-10); a domain predicate out of budget while values are generated or probed, alone or past the totals of R-SYNTH-67 (D-167) | `{goal}` took too many steps and was stopped. For a domain: Checking whether a value is a `{domain}` took too many steps. | A010 |
| VL0602 | ArithmeticError | runtime | divide by zero, overflow, non-integer or out-of-range integer argument, `split` by an empty separator (D-22, D-36, `language/14` R-BLT-16) | `{goal}` tried to {op}, which has no answer. | — |
| VL0603 | Timeout | runtime | wall-clock watchdog fired (non-reproducible, D-10); time waiting on `fetch` is excluded (`runtime/30` R-RUN-24) | `{goal}` ran too long and was stopped. | A011 |
| VL0604 | MemoryLimitExceeded | runtime | memory limit reached | `{goal}` needed more memory than it's allowed. | A012 |
| VL0605 | CallLimitExceeded | runtime | `max_goal_calls`, a goal's `calls=` or `max_call_depth` exceeded, found statically by `velme check` (for `max_goal_calls` and `calls=`, a subtree with no `for`, counting each gate block's most expensive arm); a subtree with a `for` is metered at run time, and crossing that is `VL0611` (D-181, D-187) | Too many goals were called while running `{goal}`. (`max_goal_calls`) / Goals call each other too deeply while running `{goal}`. (`max_call_depth`) | A010 |
| VL0606 | SizeLimitExceeded | runtime | list, map entry count or output size cap exceeded (D-219) | `{goal}` made a list or answer that's too big. | A010 |
| VL0607 | InternalError | any | invariant violated inside Velme (a bug), including generated/example input membership failure (R-RUN-28); or, under `--backend wasm`, a leaf goal the WASM backend can't run (R-SBX-02, R-SBX-16, D-117, D-121) | Something went wrong inside Velme. Please report it: {report_url}. A decline, which is not a bug, has its own message and no report link (D-123): The WASM backend can't run `{goal}` yet. Note: the backend has no code for {why}; run it without `--backend wasm`. | — |
| VL0608 | EffectFailed | runtime | an effect failed for a reason outside the program: a transport failure that survived the retries (DNS, TLS, connection, timeout, too many redirects, a body or headers past their cap, a body that isn't UTF-8), an authenticated fetch response reflecting its credential (R-SEC-19), an outbound transport or checked-response failure, a reflected credential in an outbound response, a checked non-2xx staged send, a `fetch_text` final status other than 2xx, 404 or 410, or a `read` of a file that isn't regular (a FIFO, device or socket); a `list_files` of a missing or non-directory `dir` (`language/14` §6); a `read_text` file past `read_max_bytes`, the reason naming it with help to raise it (`runtime/30` R-RUN-32); a `list_files` whose scanned names pass `read_max_bytes` or one of whose names isn't UTF-8 (`runtime/30` R-RUN-32); a commit's temporary write or rename that fails, naming the path, or a missing absolute grant directory (`runtime/30` R-RUN-34) (D-177, D-186, D-201) | `{goal}` couldn't {action} `{target}`: {reason}. | — |
| VL0609 | EffectLimitExceeded | runtime | `fetch_max_wait` or `send_max_wait` ran out (timing, not a monotone verdict; `runtime/30` R-RUN-32); the run counters of `[effects.limits]` report `VL0611` (D-175, D-186, D-187) | This run spent more than {cap} fetching (depends on network speed). (help: raise `fetch_max_wait` in `[effects.limits]`, up to {ceiling}; values in human units) / Outbound requests reached the send_max_wait limit of {limit_ms} ms. | — |
| VL0610 | NestingTooDeep | runtime | local recursion deeper than `max_recursion_depth` = 256 frames, or a scratch-stack push past `SCRATCH_STACK_BYTES`, including map builders (D-219); on WASM, `velme_reason` 5 and 6 (D-182, D-184, D-186) | `{goal}`'s code called itself too deeply (more than {cap} levels). / `{goal}`'s code nested too deeply: its lists inside lists needed more than {cap} of working space at once. | — |
| VL0611 | RunLimitExceeded | runtime | a run-time-metered whole-run cap was crossed: `max_goal_calls` or a goal's `calls=` in a subtree with a `for`, `max_run_fuel`, `max_run_output_bytes`, or a run counter of `[effects.limits]` (`read_max_ops`, `fetch_max_ops`, `write_max_files`, `write_max_bytes`); one code for all, since which cap a run reaches first depends on timing, and the key reached first goes only in the trace's `stopped_by` and `-v` output (`runtime/30` R-RUN-31); outranks every other failure (D-181, D-186, D-187, D-188) | This run went past a whole-run limit and was stopped. (help: the limits are `max_goal_calls` = 10 000 invocations, `max_run_fuel` = 5 × 10⁹ steps, `max_run_output_bytes` = 256 MiB of results, and the project's `read_max_ops`, `fetch_max_ops`, `write_max_files` and `write_max_bytes`, or a goal's `budget calls=`; the four run counters can be raised in `[effects.limits]` up to their ceilings, and a goal's `budget calls=` up to the system cap) | — |
| VL0612 | WriteConflict | runtime | two different texts staged for one path, or two spellings of one path equal under NFKC and Unicode case folding, whatever their texts, or two paths that reach one file at commit (an absolute spelling, a followed link) with different texts; nothing is written (D-174, D-186, D-201) | Different texts were saved to `{path}`, so nothing was saved. For two spellings: `{first}` and `{second}` were both saved, so nothing was saved. For two paths reaching one file: Different texts were saved to `{first}` and `{path}`, so nothing was saved. | — (two spellings add the note "the two spellings name one file on a file system that ignores case, so neither can be saved"; two paths reaching one file, "the two paths reach one file") |
| VL0701 | ArtifactUnavailable | artifacts | referenced artifact missing from store | The built version of `{goal}` is missing — run `velme build`. | A013 |
| VL0702 | LockStale | artifacts | lock entry missing or changed, or a locked artifact that no longer passes its examples (`--locked`, `run`, `test`, `artifact`) | `{goal}` changed since it was last built — run `velme build`. A goal with no entry: `{goal}` has no verified build in `velme.lock` — run `velme build`. A goal that fails re-verification: `{goal}` no longer passes its examples — run `velme build`. | — |
| VL0703 | ArtifactCorrupt | artifacts | artifact bytes don't match their hash, are longer than any artifact, or aren't the canonical JSON the store writes (`runtime/32` R-ART-10) | The built version of `{goal}` was changed or damaged. | — |
| VL0801 | CapabilityDenied | capabilities | IR or module requests an ungranted capability/host function: an IR `effect` node whose capability the goal's `effects` doesn't declare (validation stage 5), or a WASM effect import the IR's `effects` doesn't declare (D-173, D-184) | `{goal}` tried to use `{capability}`, which goals aren't allowed to use. | A014 |
| VL0802 | EffectNotAllowed | capabilities | before the entry goal runs, its transitive effect set isn't within the effective grant (the project grant narrowed by the user's approval), or a run or preview whose subtree declares `fetch` is under `--offline`, or a live run whose subtree declares `send` is under `--offline`, or `--allow-effects` is given with a fetch binding or transitive send, or send approval or a private route pin is missing or changed (R-CLI-37); no goal runs (D-173, D-186, D-266) | This project doesn't let goals use `{effect}`. / Run `velme allow` to let this project use: {list}. / `{effect}` can't be used with `--offline`. / `--allow-effects` can't be used with `[effects.fetch_auth]`. / `--allow-effects` can't be used with `send`. / A private send route is missing its approved pin or has changed. | For a fetch binding with `--allow-effects`: Run `velme allow` to approve this project's fetch bindings. For transitive `send` with `--allow-effects`: Run `velme allow` to approve this project's send grants. For a missing or changed private route pin: Run `velme allow` to verify and approve this project's private send routes. Otherwise — |
| VL0803 | EffectOutOfScope | capabilities | an operation's capability isn't granted, or its method, path, host or DNS answer is outside the grant or refused by the fixed floor; a send operand or display matches the credential snapshot, including a decoded JSON body key or string value (D-287); a refusal from the path's text alone depends only on the arguments, one found while walking (a link, a protected file reached by identity) depends on the file system and is recorded as the operation's failure (D-175, D-186, D-201) | `{goal}` tried to {action} `{target}`, which this project doesn't allow: {reason}. The reasons: `{cap}` isn't granted in `velme.toml`; a path can't be empty; a path can be at most 1024 bytes; a path can't contain `..`; a path can't contain `\`, `:`, `<`, `>`, `"`, `|`, `?`, `*`, or control or invisible formatting characters; a name ending in a dot or a space, or a device name such as `CON` or `NUL`, means something else on Windows; it isn't inside a directory granted to `{cap}` in `velme.toml`; a goal can never save Velme's own files (`velme.toml`, `velme.lock`, `.velme/` or a `*.velme` file); it goes through a symbolic link, and `{cap}_follow_symlinks` is off; it goes through a symbolic link that doesn't lead inside a `{cap}` grant | For an ungranted capability: Set `{cap} = true` under `[effects]`. For `..`: Name it from the project root, or from inside an absolute grant, without `..`. Outside the grant: Add its directory to `{cap}` under `[effects]` in `velme.toml`. A link with the option off: Set `{cap}_follow_symlinks = true` under `[effects.options]` to follow links that stay inside a `{cap}` grant. For sensitive send body data: Remove the sensitive value from the body. Otherwise — |
| VL0804 | SecretMissing | capabilities | a secret for an effective fetch or send binding is missing or unusable before the entry goal runs (D-267); exit 3 | `{name}` isn't set. The note names the binding and source tried, and whether a value was unusable. | Set the environment variable `VELME_SECRET_{NAME}`, or add `{name} = "…"` under `[secrets]` in `{dir}/secrets.toml`. |
| VL0805 | SendNotConfirmed | capabilities | trusted terminal preflight fails, outbound consent or unattended admission is refused, a prior required failure closed the immediate gate, or preview reaches a prepared immediate request (R-CLI-37); exit 3 | Velme couldn't open the trusted terminal for send consent. / Preview cannot perform this immediate request. Downstream preview is unavailable. / The outbound request was not authorized. | — |
| VL0901 | FileError | CLI/IO | unverifiable send approval store (D-271), or source/config/input file unreadable (a user-level config or `external_ca_file` included), or on a path that isn't UTF-8; `velme.lock` unreadable, malformed, of another format or not a regular file; a stored artifact that isn't a regular file, or a `.velme` directory that is a symbolic link (`runtime/32` R-ART-09); a replay fixture or `replay.json` that is a link, not a regular file, too large or unreadable (`compiler/22` R-SYNTH-43); a `--record` file that can't be written (`tooling/40` R-CLI-32) | I couldn't open `{path}`. | — |
| VL0902 | InvalidInput | CLI/IO | invalid send grant, opt-in or user origin ceiling, or terminal stdin with live send and `--input -` (R-CLI-30–31, R-CLI-37); input JSON fails base shape or deep domain membership (R-RUN-28), or config doesn't match expected shape (D-23), including an unsupported `project.language` (R-CLI-29); only an older known version (`velme/0.1`, `velme/0.2`) gets help to change the setting to `velme/0.4` and rebuild the lock; a bad `[effects]`, `[effects.limits]`, `[effects.options]` or `[effects.record]` value: a wrong type, an unknown key or option, a value above its ceiling or below its floor (`fetch_retries` takes 0..5; every other limit is at least 1 byte or 1 ms after conversion), or a limit string with no unit or an unknown one, whose help lists the units (D-175); a bad `[effects.fetch_auth]` table or binding, including duplicates or overlapping destinations (R-CLI-30, D-262–D-265); a config file with bad TOML, an unknown key, a wrong type or an out-of-range value, or a service URL or `external_url`/`ollama_url` in a project's `velme.toml` (D-105); an invalid flag, a `--record` path that is `velme.toml`, `velme.lock`, the source file or under `.velme` (`tooling/40` R-CLI-32), `--build` with `--locked`, `--mutants` or `--shortcuts` with `--build`, `--backend wasm`, `--backend auto` or each other (R-CLI-36, R-CLI-42), a provider flag without `--build`, or an unknown `--backend` value (D-108, D-117); an `external` URL that is plain `http` to a host other than `localhost`, 127.0.0.0/8 or `[::1]`, has another scheme or user information, or does not parse (D-101) | Input `{name}` should be {expected}, but got {found}. / Input `{path}` is outside `{domain}`: {reason}. / `{key}` in `{file}` should be {expected}, but got {found}. / `{flag}` can't be used here: {reason}. / Input `{name}` isn't valid JSON. / The input isn't valid JSON. / The input is too big. / The input should be a record with one field per input, but got {found}. / `{goal}` has no input called `{name}`. | — |
| VL0903 | GoalNotFound | CLI/IO | `--goal` names no goal in the file | There's no goal called `{name}`. Did you mean `{suggestion}`? | — |
| VL0904 | ReplayUnavailable | CLI/IO | `--replay` given a record with invalid format, schema or policy shape, another `execution_id`, incompatible IR/builtins versions, or successful `read`/`fetch` payloads that need `--live`; with `--live`, changed fetch credential bindings or other approval config, a failed live operation or changed result digest (naming the lowest path and ordinal found); divergence across Velme versions names the recorded version (D-179, D-186, D-205) | This record can't be replayed: {reason}. | — |

Severity: all codes above are errors except `VL0107`, the one warning (D-69). Further warnings
use the same groups with names ending in `Warning`.

## 3. Runtime result and failure kinds

Each goal invocation ends in exactly one outcome (`runtime/30` §5):

| Kind | Code | Reproducible |
|---|---|---|
| `Success(value)` | — | yes |
| `CheckFailed` | VL0501 | yes |
| `BudgetExceeded` | VL0601 | yes |
| `ArithmeticError` | VL0602 | yes |
| `CallLimitExceeded` | VL0605 | yes |
| `SizeLimitExceeded` | VL0606 | yes |
| `MemoryLimitExceeded` | VL0604 | yes (limit is deterministic on each backend) |
| `Timeout` | VL0603 | **no** (D-10) |
| `CapabilityDenied` | VL0801 | yes |
| `EffectFailed` | VL0608 | no (environment) |
| `EffectLimitExceeded` | VL0609 | no (timing, `fetch_max_wait`) |
| `NestingTooDeep` | VL0610 | yes |
| `RunLimitExceeded` | VL0611 | yes (which cap was reached first is not, so it isn't part of the outcome) |
| `WriteConflict` | VL0612 | yes |
| `EffectOutOfScope` | VL0803 | yes from the path's text, and at staging. A refusal found while walking (a link, a file identity) or a DNS refusal at an operation is recorded as an effect failure, and one at commit depends on the file system (D-201) |
| `Unavailable` | VL0701 / VL0404 | no (environment) |
| `ChildFailed(binding, kind)` | child's code | as child (D-9) |

Original `Failure(error)` and `ValidationFailed` map to the specific kinds above. A `VL0611` ends the whole run and
outranks every other failure, whichever cap was crossed (D-181, D-187); `VL0612` fails a run whose goals all succeeded (D-174).

**R-ERR-04** Domain membership diagnostics name the domain and first deep value path; predicate value errors
are retained as causes of `VL0902`/`VL0504`, and of `VL0204` for a source literal (R-TYP-31). Declaration failures give the invalid-declaration reason (`VL0209`);
scarcity gives the success count out of 64 (`VL0210`). These codes use the same human/JSON rendering contract as
other diagnostics. For a base-typed source argument supplied by goal `X` where `Age` is expected, `VL0204`
adds help "declare `X`'s output as `Age`"; a non-member literal states the value, domain and failed reason (P-6).
Active `where` and contextual `value`/`one`/`of`/`whole` follow R-SYN-24;
they are not additions to the future-reserved-word table below. A candidate whose output fails membership follows the existing failed-verification retry path,
retaining `VL0504` as its cause; final synthesis exhaustion remains `VL0403`, and wired verification uses `VL0503`.

## 4. Reserved words

| Word | Status |
|---|---|
| `language type goal call plan check examples budget result nothing true false and or not is empty every some in has if then` | v0.1 keywords |
| `where` | keyword since 0.2 (`language/10` R-SYN-24) |
| `effects for when choose otherwise` | keywords since 0.3, formerly reserved (D-185) → `VL0101` as a name |
| `pure import module fallback retry optional assume sample` | reserved (D-24, D-87) → `VL0104` |

Exact lexical rules (which words are contextual: `value`, `one of`, `whole`, `given` and the capability names) are
owned by `language/10`.

## 5. Component names

| Name | What it is | Crate |
|---|---|---|
| **Spellbook** | synthesis subsystem: prompt, provider, retry, verification | `velme-synth` |
| **VibeVM** | runtime: scheduler, budgets, trace, artifact store, backends | `velme-runtime` (+ `velme-interp`, `velme-wasm`) |
| **Coach** | background optimizer (Future) | — |
| **Velme Cloud** | hosted product (Future, private) | — |

## 6. Glossary

| Term | Meaning |
|---|---|
| **goal** | a typed, named unit of behaviour: signature + optional `effects`, `budget`, `call`, `plan`, `check`, `examples` |
| **leaf goal** | goal with no `call` block; its whole body is synthesized IR |
| **composite goal** | goal with a `call` block; the DAG is compiled, the tail is synthesized (D-5) |
| **wired goal** | composite goal whose `call` block binds `result`; no synthesis (D-4) |
| **tail** | the synthesized IR expression computing a composite goal's output from inputs and bindings |
| **binding** | a name bound to a call's result in a `call` block; for a `for` binding, the list of its calls' results |
| **`for` binding** | a binding that calls a goal once per item of a list, the iterations running concurrently in one wave (D-181) |
| **conditional block** | a `when`/`otherwise` or `choose` block in a `call` block, which picks one arm by its source conditions (D-180) |
| **arm** | one `when` or `otherwise` branch of a conditional block; the bindings of an arm not taken are not calls, and the block's `gate` trace entry lists them as `not_taken` (D-189) |
| **gate** | a conditional block's condition, evaluated at run time on the parent's budget; traced as a `gate` entry with each condition evaluated and its value, and the index of the arm taken (`runtime/30` R-RUN-29, D-189) |
| **call DAG** | dependency graph of a goal's bindings; acyclic by construction (INV-6) |
| **wave** | set of bindings whose dependencies are all complete; run concurrently |
| **plan** | natural-language intent; input to synthesis, documentation for wired goals |
| **check** | deterministic assertion over inputs, bindings and `result` (INV-2) |
| **example** | an equality between a call of the goal on literals and an expected value (D-7) |
| **narrowing** | refining `T?` to `T` after `is not empty` in a check or a condition (D-6) |
| **effect** | a goal's use of the world beyond its inputs (the clock, a fresh seed, files, HTTPS, saved files), declared with `effects`, granted by the project and performed only at run time (INV-4, D-173) |
| **capability** | one of the effect kinds `clock`, `random`, `read`, `fetch`, `write`, each with a closed set of operations (`language/14` §6) |
| **effect operation** | an operation of a capability, such as `fetch_text(url)`; an IR `effect` node, never callable from checks |
| **grant** | the `[effects]` table of `velme.toml`: what each capability may reach (directories, hosts); with `[effects.limits]` and `[effects.options]`, effect config, which may widen reach but never change meaning (D-175) |
| **approval** | the user's record, made by `velme allow` in the user-level `approvals.toml`, of a project's grant hash; needed for `fetch`, `write` and a `read` grant with an absolute entry; `--allow-effects` approves one run |
| **effective grant** | the project grant narrowed by the user's approval; the entry goal's effect set must fit it (`VL0802`) |
| **fixed floor** | the effect rules no config changes: protected files never written, link-local and metadata addresses refused, no `..`, plain `http` only to a granted loopback port, path and URL length caps, fixed semantics |
| **prelude type** | a record type always visible with no declaration: `OutputFile`, `HttpResponse`, `HttpHeader` (`language/11` R-TYP-34) |
| **staged write** | an `OutputFile` found in the output of a goal that declares `write`, saved only after the whole run succeeds (D-174) |
| **`given` stub** | a line `op(literals) == literal` under an example's `given:`, stating an effect's result for verification (D-178) |
| **run seed** | one run's seed, from `--seed` or the operating system, recorded; `fresh_seed()` derives from it |
| **invocation path** | a JSON array from the run's root goal (`[]` for the root) to one goal invocation: each step a binding name, followed by its index as a number for a `for` iteration, e.g. `["reports", 2, "weather"]`; a gate arm adds no step; with the ordinal, it identifies each effect event (`runtime/30` R-RUN-05) |
| **ordinal** | the count of effect operations within one invocation, from 0, a failing one included |
| **effect handler** | the `EffectHandler` trait in `velme-builtins`: real, stub, generated or replay; one handler serves both backends |
| **run record** | a `velme-run/1` file written by `--record` and re-executed by `--replay` (D-179) |
| **local function** | a function inside one goal's IR (`letfn`, called by `apply`) that may recurse; fuel-metered, at most 256 frames deep, never calls goals (D-182) |
| **scratch stack** | the last-in, first-out working space of collection nodes: a frame of 64 + 24 × n bytes per open node, at most `SCRATCH_STACK_BYTES` = 16 MiB per invocation, outside `max_memory` (D-182) |
| **monotone verdict** | a run-wide counter's cap failure, deterministic despite concurrency because a partial run starts only invocations the complete run also starts and the counter only grows (D-181) |
| **IR** | Velme intermediate representation; typed JSON the LLM emits and the validator accepts (INV-1) |
| **artifact** | immutable, content-addressed accepted IR plus manifest (INV-8) |
| **manifest** | artifact metadata: versions, fingerprints, provider/model, verification record |
| **fingerprint** | BLAKE3 hash over canonical inputs identifying a synthesis request or artifact (D-11, D-21) |
| **signature fingerprint** | hash of a goal's name, parameter and output types only |
| **lock / `velme.lock`** | committed map from goal to accepted artifact hash (D-12) |
| **provider** | an implementation of `SynthProvider` (`anthropic`, `ollama`, `external`, `replay`, `scripted`) |
| **external backend** | a user-chosen program that answers synthesis requests with IR over the `compiler/22` §3.2 protocol (D-42) |
| **replay fixture** | recorded prompt/response pair served by the `replay` provider |
| **verification** | the pipeline a candidate IR must pass before it is accepted (`compiler/22`) |
| **budget** | per-goal resource limits; `budget` lines only tighten system caps (D-8) |
| **fuel** | deterministic step counter; exhaustion is `BudgetExceeded` |
| **epoch** | Wasmtime's coarse interruption tick driving the wall-clock watchdog |
| **host function** | function the runtime exposes to WASM modules; allowlisted, the effect imports included (INV-4) |
| **reference interpreter** | `velme-interp`; defines execution semantics (P-4) |
| **differential test** | same IR + inputs on interpreter and WASM, results must match |
| **golden test** | snapshot of a deterministic output (AST, diagnostics, IR, trace) |

## 7. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-ERR-01 | Every code in §2 exists in `velme-diagnostics` with the listed name, and no code there is missing from §2. |
| AC-ERR-02 | Using each §4 reserved word as an identifier yields `VL0104`. |
| AC-ERR-03 | Every rendered diagnostic ends its first line with `[VLnnnn]` and its `--json` form carries the same code. |
| AC-ERR-04 | Invalid declarations render `VL0209` with the precise reason and scarce domains render `VL0210` with `n/64`, using identical codes in human and JSON output (R-ERR-04). Tested by D2 (`VL0209`) and D5 (`VL0210`). |
| AC-ERR-05 | Deep input/output failures render `VL0902`/`VL0504` with domain, path and value-error cause; predicate budget errors are not relabelled, and synthesis preserves membership failure as verification feedback (R-ERR-04). Tested by D4. |
| AC-ERR-06 | A `velme/0.1` or `velme/0.2` header renders existing `VL0106` and help to use `language: velme/0.4` and rebuild the lock (amended P6d1a); newer unsupported headers receive no downgrade advice. Config `project.language` uses `VL0902` and the same migration wording for the setting (R-SYN-15, R-CLI-29). Tested by P4b. |
| AC-ERR-07 | A source domain non-member uses "`{value}` isn't a valid `{domain}`: {reason}."; a base-typed argument from goal `X` expected as `Age` adds "declare `X`'s output as `Age`" in human/JSON help (R-ERR-04, R-TYP-31). Tested by D2. |
