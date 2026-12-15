<script lang="ts">
  import type { Writable } from "svelte/store";
  export let s: Writable<number>;
  const f = s.set;
  $s = 2;
</script>
<input bind:value={$s} />
