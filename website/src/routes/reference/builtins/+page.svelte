<script>
  import Prose from "../Prose.svelte";
  let { data } = $props();
</script>

<h1>Builtins</h1>
<p>Each signature lists where you can use it and the first supported header for that overload.
IR is the implementation Velme builds for a goal. <code>T</code>, <code>U</code> and <code>V</code>
stand for types. A question mark marks an optional value.</p>

<nav class="toc" aria-label="On this page" data-pagefind-ignore>
  <strong>On this page</strong>
  <a href="#functions">Functions</a>
  <a href="#effects">Effect operations</a>
  <a href="#modes">Round modes</a>
</nav>

{#snippet signature(sig)}
  <div class="signature">
    <code>{sig.text}</code>
    <div class="meta">{[sig.checks && "checks", sig.ir && "IR", sig.since].filter(Boolean).join(" · ")}</div>
    {#if sig.note}<div><Prose text={sig.note} /></div>{/if}
  </div>
{/snippet}

<h2 id="functions">Functions</h2>
<nav class="index" aria-label="Functions" data-pagefind-ignore>
  {#each data.catalog as item}<a href={"#" + item.name}><code>{item.name}</code></a>{/each}
</nav>
{#each data.catalog as item}
  <section>
    <h3 id={item.name}><a href={"#" + item.name}>{item.name}</a></h3>
    {#each item.signatures as sig}{@render signature(sig)}{/each}
  </section>
{/each}

<h2 id="effects">Effect operations</h2>
<p>Declare the <a href="/guide/effects/">capability</a> on the goal before using an operation.</p>
{#each data.capabilities as capability}
  <h3 id={"capability-" + capability}>{capability}</h3>
  {#each data.effects.filter(op => op.capability === capability) as op}
    {@render signature(op.signature)}
  {:else}
    <p>Return <code>OutputFile</code> values to save files. There is no write operation.</p>
  {/each}
{/each}

<h2 id="modes">Round modes</h2>
<p>Pass a mode as the third argument to <a href="#round"><code>round</code></a>.</p>
{#each data.modes as mode}<code>"{mode}"</code>{" "}{/each}
