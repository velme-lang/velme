<script>
  import { playground } from "../lib/playground.js";
</script>

<svelte:head>
  <meta name="description" content="Velme is an intent-driven programming language: AI writes the implementation, deterministic rules decide what's accepted. You declare typed goals, describe what each should do in plain language, and state the checks and examples the result must pass.">
  <meta property="og:title" content="Velme">
  <meta property="og:description" content="AI writes the implementation. Deterministic rules decide what's accepted.">
  <meta property="og:url" content="https://velme.dev/">
</svelte:head>

<div class="hero">
<div class="mascot" aria-hidden="true">
  <img class="main" src="/mascot/velme-idle.svg" alt="" width="200" height="178">
  <img class="alt" src="/mascot/velme-excited.svg" alt="" width="200" height="178" loading="lazy">
</div>
<span class="eyebrow">Latvian <i>vēlme</i>, “wish”</span>

# AI writes the implementation. Deterministic rules decide what's accepted.

<p class="lede">Velme is an intent-driven programming language for logic that has to be right: business rules, pricing
and money, data transformations and game rules. It's also simple enough to learn programming with.</p>

The playground can also draft a program from your description, and you confirm it item by item
([from a chore to a shared app](/guide/describe/), from its next release).

<p class="actions"><a href="/install/">Install Velme</a> <a href="/quickstart/">Five-minute quickstart →</a></p>
</div>

```velme
language: velme/0.3

# The smallest Velme program: one goal, its plan in plain words, a check and an example.
goal SayHello(name: Text) -> Text:
    plan: "Greet the person by name, like `Hello, Lina!`."
    check:
        - result != ""
    examples:
        - SayHello("Lina") == "Hello, Lina!"
```

## Why not ask an AI, or use a rules engine?

**Asking an AI for the code** gives you code you didn't write, often with tests the same AI wrote. In Velme you review
the goal instead: checks and examples you wrote or confirmed decide what is accepted, run by the runtime and never by
an LLM. The
accepted result is locked, so it runs the same way tomorrow, offline.

**A rules engine or library** gives you a runtime, but you still write every rule in its format and maintain it. In
Velme you describe each rule in plain language with the examples it must pass, and the AI writes the implementation.
When a rule changes, you change its goal, and only that goal is built again.

Velme fits bounded logic with clear right answers. A one-line rule is no shorter as a plan and examples than as code,
and no check can decide a judgement call like "looks right".
[The full comparison →](https://github.com/velme-lang/velme#why-not-just-ask-an-ai-to-write-the-code)

## How it works

<ol class="flow">
  <li><img src="/mascot/velme-thinking.svg" alt="" height="64"><h3>You write typed goals</h3><p>What each goal does in plain language, which goals it may call, and the checks and examples its result must pass.</p></li>
  <li><img src="/mascot/velme-confused.svg" alt="" height="64"><h3>An LLM proposes IR</h3><p>A validator accepts it or rejects it, never another LLM. The AI can't add calls or reach files, network or the clock.</p></li>
  <li><img src="/mascot/velme-happy.svg" alt="" height="64"><h3>The result is locked</h3><p>Accepted code runs in a sandbox on a fixed budget. Running it again gives the same result, offline.</p></li>
</ol>

## Status

<div class="status">
<img src="/mascot/velme-excited.svg" alt="" height="72">
<p>Velme is an early alpha. The <code>velme</code> command checks, builds, tests, runs, traces and explains programs,
on a reference interpreter or a sandboxed WASM backend. Every example ships with its lock, so it runs with no API key.
Releases are pre-releases on <a href="https://github.com/velme-lang/velme/releases">GitHub</a>; the
<a href="/install/">installer</a> fetches the newest one.</p>
</div>

<nav class="actions links" aria-label="Project links">
  <a href={playground}>Try the playground</a>
  <a href="https://github.com/velme-lang/velme">GitHub</a>
  <a href="https://github.com/velme-lang/velme/blob/main/docs/spec/SPEC.md">Specification</a>
  <a href="https://github.com/velme-lang/velme/discussions/categories/announcements">Devlogs</a>
  <a href="https://github.com/velme-lang/velme/discussions">Discussions</a>
  <a rel="me" href="https://hachyderm.io/@velme">Mastodon</a>
</nav>
