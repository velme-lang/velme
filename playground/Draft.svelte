<script lang="ts">
  // A draft's cards in place of the tabs and pane (R-WEB-20): one for each item, then Build, and the way out (D-383).
  import { onMount, tick } from "svelte";
  import Card from "./Card.svelte";
  import Drafting from "./Drafting.svelte";
  import Failed from "./Failed.svelte";
  import { cardsOf, titleOf, unconfirmed, type Draft, type Editing } from "./draft";
  import { safe } from "./selection";
  import type { FailedCheck } from "./controller";
  import type { Drafted } from "./host";
  import type { Row } from "./selection";

  export let draft: Draft;
  export let source: string;
  export let drafts: ReturnType<typeof import("./host").host>["drafts"];
  export let started: number | undefined;
  export let onresults: () => void;
  export let onbuild: () => void;
  export let onkeep: () => void;
  /** The examples whose change is open, by id. */
  export let unsaved: Record<string, Editing>;
  export let onunsaved: (unsaved: Record<string, Editing>) => void;
  /** How the last build ended, unless it was verified, and what it found. */
  export let ended: string;
  export let problems: Row[];
  /** The checks that were false in it (R-WEB-22). */
  export let failed: FailedCheck[];
  /** What the status line says of the latest step. */
  export let outcome = "";

  /** Gone while a step ends without the view. */
  let view: HTMLElement | undefined;
  let heading: HTMLElement;
  let leaving: HTMLElement;
  let asked = false;
  onMount(() => heading.focus());

  // The user typed into the program, so no step writes over it.
  $: byHand = source !== draft.source;
  $: left = unconfirmed(draft, source);
  $: buildable = /^goal\s/m.test(source) && !left.length;
  $: goals = draft.items.filter(item => item.content.kind === "goal").length;
  $: open = [...draft.items.filter(item => Object.hasOwn(unsaved, item.id)).map(item => titleOf(draft, item)),
    ...failed.filter(check => unsaved[JSON.stringify(check)]).map(check => "Your answer for " + check.goal)];

  function edit(id: string, editing: Editing | undefined) {
    const { [id]: _, ...rest } = unsaved;
    onunsaved(editing ? { ...rest, [id]: editing } : rest);
  }
  const say = (message: string) => outcome = message;

  export async function step(id: string, said: string, run: () => Promise<Drafted>) {
    outcome = "";
    const result = await run();
    outcome = result.status === "done" ? said + "." : "message" in result ? result.message : "Velme can't use this.";
    await tick();
    // The clicked button is gone with the focus, or was on the paste panel this view replaced. The focus goes to the first
    // button of the item's card, or to the top when the card is gone too. A user who went elsewhere stays there.
    if (view && [document.body, heading].includes(document.activeElement as HTMLElement)) {
      (view.querySelector<HTMLElement>(`[data-item="${id}"] .trusted button`) ?? heading).focus();
    }
    return result;
  }
  async function ask(value: boolean) {
    asked = value;
    await tick();
    leaving.querySelector<HTMLElement>("button")?.focus();
  }
</script>

{#snippet leave()}
  <div class="trusted" bind:this={leaving}><b>Velme</b>
    {#if byHand}
      <p>You changed the program yourself. Undo your change to go on with the draft, or keep your program and drop the
        draft.</p>
    {/if}
    {#if asked}
      <p>Drop the draft? What you haven't confirmed is gone. Your program stays as it is.</p>
      <div class="inline-actions">
        <button type="button" on:click={onkeep}>Drop the draft</button>
        <button type="button" on:click={() => ask(false)}>Stay with the draft</button>
      </div>
    {:else}
      <div class="inline-actions">
        <button type="button" on:click={() => ask(true)}>Keep my program, drop the draft</button>
      </div>
    {/if}
  </div>
{/snippet}

<section class="draft-view" aria-labelledby="draft-title" bind:this={view}>
  <div class="trusted"><b>Velme</b>
    <h2 id="draft-title" tabindex="-1" bind:this={heading}>Your draft</h2>
    <p>A goal is one job for Velme: what goes in, and what should come out.{goals > 1 ?
      " The main goal uses the others as steps." : ""}</p>
    <p>Check each part. Only what you confirm is written into the program.</p>
    <div class="inline-actions"><button type="button" on:click={onresults}>Show results</button></div>
  </div>
  <Drafting {started} {outcome} stop={drafts.stop} />
  {#if byHand}{@render leave()}{/if}
  {#each cardsOf(draft) as item (item.id)}
    <Card {draft} {item} {drafts} {step} {say} editing={unsaved[item.id]} onedit={editing => edit(item.id, editing)} />
  {/each}
  <div class="trusted build"><b>Velme</b>
    {#if open.length}
      <p>{safe(open.join(" and "))} {open.length === 1 ? "has a change that isn't saved. Save or cancel it" :
        "have changes that aren't saved. Save or cancel them"} before building.</p>
    {:else if buildable}
      <p>Every goal in your program is confirmed and has a confirmed example.</p>
      <div class="inline-actions"><button type="button" class="primary" on:click={onbuild}>Build</button></div>
    {:else if left.length}
      <p>Still to confirm before building: {safe(left.join(", "))}.</p>
    {:else}
      <p>Confirm a goal and one of its examples before building.</p>
    {/if}
    {#if ended}<p>{ended}</p>{/if}
  </div>
  <!-- A build's messages quote the program, so they are outside the frame. -->
  {#if problems.length}
    <div class="build-problems">
      {#each problems as { problem }}
        <p class="error-text">{problem.code} · {problem.severity} · {safe(problem.message)}</p>
      {/each}
    </div>
  {/if}
  {#each failed as check}
    {@const key = JSON.stringify(check)}
    <Failed failed={check} draft={byHand ? undefined : draft} {drafts} {step} editing={unsaved[key]} onedit={editing => edit(key, editing)} />
  {/each}
  {#if !byHand}{@render leave()}{/if}
</section>
