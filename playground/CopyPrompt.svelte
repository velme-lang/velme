<script lang="ts">
  // A button that copies a prompt, with a box to copy it from when the clipboard is refused (R-WEB-11).
  import { tick } from "svelte";

  export let text: string;
  export let label: string;
  let status = "";
  let fallback = false;
  let box: HTMLTextAreaElement | undefined;
  // What was said of one text says nothing of the next.
  $: unsaid(text);
  function unsaid(_: string) {
    status = "";
    fallback = false;
  }

  async function copy(event: MouseEvent) {
    if (!event.isTrusted) return;
    try {
      if (!navigator.clipboard?.writeText) throw Error("Clipboard unavailable");
      await navigator.clipboard.writeText(text);
      status = "Prompt copied";
      fallback = false;
    } catch {
      fallback = true;
      status = "Clipboard access refused — select and copy the prompt below.";
      await tick();
      box?.focus();
      box?.select();
    }
  }
</script>

<div class="inline-actions">
  <button type="button" class="primary" on:click={copy}>{label}</button>
</div>
{#if status}<p>{status}</p>{/if}
{#if fallback}
  <label>Selectable prompt
    <textarea class="paste-box" readonly rows="6" bind:this={box} value={text}></textarea>
  </label>
{/if}
