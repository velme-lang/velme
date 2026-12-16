<script>
  let { text } = $props();
</script>

{#each text.split("`") as part, i}{#if i % 2}<code>{part}</code>{:else}{part}{/if}{/each}
