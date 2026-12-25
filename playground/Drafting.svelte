<script lang="ts">
  // The status line of a drafting request (R-WEB-08): how long it has run, Cancel, the countdown, then its outcome.
  import { onDestroy } from "svelte";

  export let started: number | undefined;
  export let outcome: string;
  export let stop: () => void;
  let now = 0;
  let timer = 0;
  $: watch(started);
  function watch(since: number | undefined) {
    clearInterval(timer);
    if (since === undefined) return;
    now = performance.now();
    timer = window.setInterval(() => now = performance.now(), 250);
  }
  onDestroy(() => clearInterval(timer));
  $: elapsed = started === undefined ? 0 : Math.max(0, Math.floor((now - started) / 1000));
</script>

<!-- The seconds are outside the live region, so a request is announced once (R-WEB-15). -->
<div class="drafting">
  <p role="status">{started === undefined ? outcome : "Working…"}</p>
  {#if started !== undefined}
    <span>{elapsed} s{elapsed >= 20 ? " · " + Math.max(0, 30 - elapsed) + " s remaining" : ""}</span>
    <button type="button" on:click={stop}>Cancel</button>
  {/if}
</div>
