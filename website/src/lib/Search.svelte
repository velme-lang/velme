<script>
  import { onMount } from "svelte";

  let hydrated = $state(false);
  onMount(() => { hydrated = true; });

  const path = "/pagefind/pagefind.js";
  let query = $state("");
  let hits = $state([]);
  let status = $state("");
  let sequence = 0;

  let input;

  function dismiss(event) {
    if (event.key === "Escape") {
      event.preventDefault();
      input.focus();
      search("");
    }
  }

  async function search(value) {
    const id = ++sequence;
    query = value;
    hits = [];
    status = "";
    if (!value.trim()) return;
    status = "Searching…";
    try {
      const engine = await import(/* @vite-ignore */ path);
      const { results } = await engine.search(value);
      const matches = await Promise.all(results.slice(0, 6).map(hit => hit.data()));
      if (sequence !== id) return;
      hits = matches;
      status = matches.length ? "" : "No results";
    } catch {
      if (sequence === id) status = "Search unavailable";
    }
  }
</script>

<div class="search" role="search"
  onfocusout={event => {
    if (!event.currentTarget.contains(event.relatedTarget)) search("");
  }}>
  <input type="search" data-hydrated={hydrated || undefined} aria-label="Search docs" placeholder="Search docs" value={query}
    oninput={event => search(event.currentTarget.value)}
    bind:this={input} onkeydown={dismiss} />
  {#if query.trim()}
    <div class="results" aria-live="polite">
      {status}
      {#each hits as hit}
        <a href={hit.url} onkeydown={dismiss} onclick={() => search("")}>{hit.meta.title ?? hit.url}</a>
      {/each}
    </div>
  {/if}
</div>
