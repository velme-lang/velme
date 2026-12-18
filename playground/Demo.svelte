<script lang="ts">
  import { tick } from "svelte";
  import { applyIntents, type LaneView } from "./stage1";

  export let links: { source: string; lock: string };
  export let view: LaneView | undefined;
  export let modified = false;
  export let act: (kind: string, args: string[], gesture: boolean) => void;
  export let restart: () => void;
  let pane: HTMLElement;
  let applied = -1;
  const safe = (value: string) => value.replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f‪-‮⁦-⁩]/g,
    c => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"));
  // Focus applies only to a trusted gesture made inside this pane (WCAG 3.2.1, 3.2.2).
  const gesture = (e: Event) => e.isTrusted && pane.contains(document.activeElement);

  $: if (view && pane && view.batch !== applied) {
    applied = view.batch;
    const { targets, intents, gesture: from } = view;
    void tick().then(() => applyIntents(pane, targets, intents, from));
  }
</script>

<section class="demo" bind:this={pane} aria-label="Live preview">
  <h2>Live preview</h2>
  <p>Runs on Velme: <a href={links.source} rel="noopener">source and tests</a> ·
    <a href={links.lock} rel="noopener">lock</a></p>
  <p>This runs the release version of the locked goals, not your edits.
    {#if modified}Your edits do not change it.{/if}</p>
  {#if view}
    <p class="demo-status" role="status">{view.status}{view.queued ? " · " + view.queued + " waiting" : ""}</p>
    {#if view.id === "cart"}
      <h3>Catalog</h3>
      <ul class="demo-catalog">
        {#each view.catalog as item (item.sku)}
          <li><button data-target={"cart.add:" + item.sku} disabled={view.disabled}
            on:click={e => act("add", [item.sku], gesture(e))}>Add {safe(item.name)} · {item.price}</button></li>
        {/each}
      </ul>
      <h3>Cart</h3>
      <ul data-target="cart.lines" tabindex="-1">
        {#each view.lines as line (line.sku)}
          <li>
            <button data-target={line.selector ? "cart.line:" + line.selector : undefined} aria-pressed={line.selected}
              disabled={view.disabled} on:click={e => act("select", [line.sku], gesture(e))}>
              {safe(line.name)} × {line.quantity} · {line.price}</button>
            <button aria-label={"Remove one " + safe(line.name)} disabled={view.disabled}
              on:click={e => act("remove", [line.sku], gesture(e))}>Remove one</button>
          </li>
        {:else}
          <li>The cart is empty.</li>
        {/each}
      </ul>
      <p data-target="cart.total" tabindex="-1">Total: {view.total}</p>
    {:else if view.id === "form"}
      <h3>Form</h3>
      {#each view.fields as field (field.name)}
        <label>{safe(field.name)}
          <input data-target={"form.field:" + field.name} value={field.value} maxlength="200" disabled={view.disabled}
            on:change={e => act("commit", [field.name, e.currentTarget.value], gesture(e))}>
        </label>
      {/each}
      <div data-target="form.errors" tabindex="-1" role="group" aria-label="Errors">
        {#each view.errors as error}<p>{safe(error.name)}: {safe(error.message)}</p>{/each}
      </div>
      <button disabled={view.disabled} on:click={e => act("reset", [], gesture(e))}>Clear the form</button>
    {/if}
    <button on:click={restart}>Start over</button>
  {/if}
</section>
