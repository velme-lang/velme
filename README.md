# Velme

**Velme™** (Latvian *vēlme*, "wish") is an intent-driven programming language: **AI writes the implementation,
deterministic rules decide what's accepted.** You declare typed goals, describe what each should do in plain language,
and state the checks and examples the result must pass. You wrote or confirmed each of them. An LLM proposes an
implementation as typed Velme IR; a deterministic compiler, validator and sandboxed runtime decide whether it is
accepted, then lock it so it runs the same way offline. [What "accepted" means](docs/spec/reference/91-accepted.md)
covers what that promises and what it doesn't.

It's built for logic that has to be right: business rules, pricing and money calculations, data transformations and game
rules. It's also simple enough to learn programming with. The playground can also draft a program from your description,
and you confirm it item by item ([from a chore to a shared app](https://velme.dev/guide/describe/)).

```text
goal Add(a: Number, b: Number) -> Number:
    plan: "Add a and b."

    check:
        - result == a + b
```

## Where it fits

Velme suits bounded logic with clear rules, where an answer is right or wrong:

- **Pricing and money:** discounts, fees, tax and invoice totals, in exact decimals with no float rounding.
- **Business rules:** eligibility, approvals, routing and validation.
- **Data transformations:** reshaping and summarising records, text and JSON.
- **Game rules:** scoring, turns and level logic, with your goals fixing the structure.

It isn't for code whose correctness is a judgement call, such as a summary that's "good enough" or a layout that
"looks right", since no check can decide those.

## Why not just ask an AI to write the code?

You can, and for many jobs you should. Velme is for when you want the AI's help but not its judgement: you decide
what the program does, and a deterministic compiler decides whether the AI got it right.

| | AI writes the code | Velme |
|---|---|---|
| What you keep and review | code you didn't write, every line of it | the goal: its purpose, its calls and its examples |
| Who decides it works | tests, often written by the same AI | `check`s and `examples` you wrote or confirmed, run by the runtime, never by an LLM (INV-2) |
| What the AI output can do | anything the language can: files, network, endless loops | only typed IR that passes the validator (INV-1), in a sandbox with no files, network or clock (INV-4) and fixed budgets (INV-5) |
| Program structure | whatever the AI chose | fixed by your `call` blocks; the AI fills in single goals and can't add calls (INV-6) |
| Running it again | new chat, possibly different code | same source, inputs and lockfile give the same result, offline (INV-3, INV-7); an unchanged goal is never re-synthesized (AC-RDM-08) |
| When it fails | read the code to find out why | the failed example or check, with the values, names the goal that is wrong (AC-RDM-06) |

A rules engine or library gives you a runtime, but you still write every rule in its format and maintain it. In Velme
you describe each rule in plain language with the examples it must pass, and the AI writes the implementation. When a
rule changes, you change its goal, and only that goal is built again.

For learners this moves the effort to the parts of programming that stay a person's job: breaking a problem into
goals, saying precisely what each one should do, and giving examples that prove it.

It is not the right tool for everything. A goal's effects are limited to what it declares and the project grants:
files in granted folders, HTTPS fetches to granted hosts, one clock reading and seeded randomness. A run has fixed
budgets and a 300-second watchdog, so Velme is not for long-running services or interfaces. A one-line rule is no
shorter as a plan plus examples than as code plus a test. Velme saves the most on goals that are quick to describe but
long to implement.

Accepted means the implementation passed the checks and examples you wrote or confirmed, including on generated inputs
(up to 64 per goal). It's strong evidence, not a proof, so write checks that state what must always hold.

**Status:** [v0.5.1-alpha.1](https://github.com/velme-lang/velme/releases/tag/v0.5.1-alpha.1)
shipped on 28 December 2026. The playground now drafts a program from your description and shares it as an app, and
`velme bindings` types a locked goal for TypeScript. `velme` checks, builds, tests, runs,
traces and explains programs on a reference interpreter or a sandboxed WASM backend.
To hear about new releases, watch this repo (Watch → Custom →
Releases); progress notes are posted in [Discussions → Announcements](https://github.com/velme-lang/velme/discussions/categories/announcements).

- Specification: [`docs/spec/SPEC.md`](docs/spec/SPEC.md)
- Design decisions and open questions: [`docs/spec/reference/92-decisions-questions.md`](docs/spec/reference/92-decisions-questions.md)
- MVP plan: [`docs/plan/mvp-plan.md`](docs/plan/mvp-plan.md)

## Run it locally

Install the newest GitHub release, including pre-releases, into `~/.velme/bin`. The installers check
`SHA256SUMS` and verify the release attestation when `cosign` is available.

On macOS or Linux (glibc 2.35 or later), on x86-64 or ARM64, run

```sh
curl -fsSL https://raw.githubusercontent.com/velme-lang/velme/main/install.sh | sh
```

On x64 Windows, run this in PowerShell

```powershell
irm https://raw.githubusercontent.com/velme-lang/velme/main/install.ps1 | iex
```

Follow any PATH instructions and open a new terminal. To pin a release, set `VELME_VERSION` before installing.

To build from source with [Rust](https://rustup.rs) 1.98 or later, run

```sh
cargo install --git https://github.com/velme-lang/velme velme-cli --locked
```

Run `velme --version`. If it still shows the released version, run `~/.cargo/bin/velme` directly
or remove the binary install. On macOS and Linux, run `rm -rf ~/.velme` and remove its PATH line
from your shell profile. On Windows, remove `%USERPROFILE%\.velme` and its user PATH entry.

Then clone the repository for the examples.

```sh
git clone https://github.com/velme-lang/velme && cd velme
```

Every example comes with its `velme.lock` and its built goals in `.velme/artifacts`, so it runs with no API key and
no network:

```sh
$ velme run examples/beginner/add.velme --goal Add --arg a=2 --arg b=3
Add  ✓

Result:
5
$ velme test examples/beginner/add.velme
Add  ✓ 3 examples, 61 generated inputs
```

To have a model write goals of your own, copy an example to a new folder, change its plan and examples, and build it
with `ANTHROPIC_API_KEY` and a model id set, or with [Ollama](https://ollama.com) running and `--provider ollama`.
Both providers need a model: pass `--model <model-id>` or set `VELME_MODEL`.

```sh
mkdir my-goals && cp examples/beginner/hello.velme my-goals/
export ANTHROPIC_API_KEY=...        # or use --provider ollama instead of the key
export VELME_MODEL=<model-id>       # or pass --model <model-id> to velme build
velme build my-goals/hello.velme    # writes my-goals/velme.lock and my-goals/.velme/
velme run my-goals/hello.velme --goal SayHello --arg 'name="Mia"'
```

If a coding agent writes your goals, give it the [Velme skill](skills/velme/SKILL.md) (Agent Skills format): copy the
`skills/velme` folder to where your agent looks for skills.

`velme build` sends your plans, types, checks and examples to the provider and says so before it does. A second build
of an unchanged goal makes no provider call. [`examples/README.md`](examples/README.md) lists the examples.

## From a first goal to a real program

One language from the first lesson to production code: each step adds to what the one before taught, nothing is
thrown away.

1. **First goal** ([`examples/beginner`](examples/beginner)): one goal, a plan in plain words, a `check` that must
   always hold and an `examples:` list. This is already the whole loop: say what you want, and prove it.
2. **Your own types and several goals** ([`examples/intermediate`](examples/intermediate)): records like `Player`, and
   a `call` block that wires small goals into a bigger one. Goals that don't depend on each other run at the same time.
3. **Games** ([`examples/games`](examples/games)): a level summary built from six goals, where the structure is yours
   and each goal is small enough to check.
4. **Professional** ([`examples/professional`](examples/professional)): the same building blocks for business rules,
   with the lockfile committed and `velme test --locked` in CI, so a build is reviewed once and then reproduced offline.

## Architecture

```text
 source.velme ─▶ syntax ─▶ sema ─▶ IR ◀── synth (LLM provider: anthropic, ollama, external, replay)
                (parse)   (types,   │      proposes IR for each goal with a plan; the validator and
                           calls)   │      the goal's checks and examples decide whether it is accepted
                                    ▼
                    store + velme.lock (content-addressed artifacts, committed)
                                    │
                                    ▼
             runtime: scheduler and budgets ─▶ interpreter or WASM sandbox (no files, network or clock)
```

The pipeline is a set of Rust crates under [`crates/`](crates), with dependencies in one direction only (INV-9):
`velme-syntax` → `velme-sema` → `velme-ir` → `velme-interp` / `velme-wasm` → `velme-runtime` → `velme-cli`, with
`velme-check` and `velme-synth` between the interpreter and their users, and `velme-diagnostics` and `velme-builtins`
usable by any layer. No core crate depends on the CLI or on a concrete LLM provider. An LLM never produces executable
code, only IR that the validator must accept, and never decides whether a result passes: the runtime does (INV-1,
INV-2). The full component list is in
[`docs/spec/SPEC.md`](docs/spec/SPEC.md) §5.

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md).

## Build

Build the static site with `cd website && npm ci && npm run build`. The output is in `website/build/`.

```sh
cargo xtask verify            # the full quality gate
cargo run -p velme-cli -- --version
```

## License

Code is `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`); the spec and docs are CC BY 4.0
(`LICENSE-CC-BY`). The name and logo are trademarks and not licensed by these.
