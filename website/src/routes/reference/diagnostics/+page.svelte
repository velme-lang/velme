<script>
  import Prose from "../Prose.svelte";
  let { data } = $props();
</script>

<h1>Diagnostics</h1>
<p>Search for the code from the CLI. Each entry gives the meaning and a sample message.
Velme fills in the placeholders for your program.</p>

<nav class="toc" aria-label="On this page" data-pagefind-ignore>
  <strong>Code ranges</strong>
  {#each data.diagnostics.filter((item, i, all) => !i || item.code.slice(0, 4) !== all[i-1].code.slice(0, 4)) as first}
    <a href={"#" + first.code}>{first.code.slice(0, 4)}xx</a>
  {/each}
</nav>
{#each data.diagnostics as entry}
  <section>
    <h2 id={entry.code}><a href={"#" + entry.code}>{entry.code}</a> {entry.name}</h2>
    <span class="meta">{entry.severity}{entry.retired ? " · retired" : ""}</span>
    <p><Prose text={entry.meaning} /></p>
    <blockquote><Prose text={entry.sample} /></blockquote>
  </section>
{/each}
