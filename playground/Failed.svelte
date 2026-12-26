<script lang="ts">
  // A check that was false for a candidate (R-WEB-22): the check, the input and the answer, and what the user can do if
  // the check is the wrong one. Only an open draft that is as it was assembled has something to offer.
  import { tick } from "svelte";
  import Answer from "./Answer.svelte";
  import Values from "./Values.svelte";
  import { checkAt, hiddenCharacters, hiddenNotice, example, titleOf, valuesForm, type Draft, type Editing } from "./draft";
  import { firstField } from "./form";
  import { safe } from "./selection";
  import { words } from "./words";
  import type { FailedCheck } from "./controller";
  import type { Drafted } from "./host";

  export let failed: FailedCheck;
  export let draft: Draft | undefined;
  export let drafts: ReturnType<typeof import("./host").host>["drafts"];
  export let step: (id: string, said: string, run: () => Promise<Drafted>) => Promise<Drafted>;
  /** The answer open in the form, kept outside this view, which comes and goes. */
  export let editing: Editing | undefined = undefined;
  export let onedit: (editing: Editing | undefined) => void;
  /** Whether a paste build waits, which either offer ends. */
  export let pasting = false;

  $: item = draft && checkAt(draft, failed.goal, failed.check);
  $: run = draft && example(draft, { ...failed, answer: failed.result });
  $: made = run && valuesForm(draft!, run);
  $: check = item?.content.kind === "check" ? words(item.content.condition, draft!.types) ?? item.source : "";

  let section: HTMLElement;
  // The buttons and the form take each other's place, and the focus goes with them.
  async function edit(next: Editing | undefined) {
    onedit(next);
    await tick();
    section?.querySelector<HTMLElement>(next ? firstField : "button")?.focus();
  }
  async function save(expected: string) {
    const { goal } = run!;
    const id = goal + ".added" + draft!.added.filter(held => held.goal === goal).length;
    const result = await step(id, "Added your example to " + failed.goal, () => drafts.add([{ ...run!, expected }]));
    if (result.status === "done") onedit(undefined);
    return result;
  }
</script>

<section class="item failed" aria-label="A check that was false" bind:this={section}>
  <div class="trusted"><b>Velme</b>
    <h3>A check was false</h3>
    <p>Velme tried the program on {failed.generated ? "an input it made up" : "the input of an example"}, and this check
      was false. The check may be wrong, or this attempt at the program was.</p>
  </div>
  <p>{safe(item ? titleOf(draft!, item) : "Check " + (failed.check + 1) + " of " + failed.goal)}{check ? ": " + safe(check) : ""}</p>
  {#if made}<Values {made} answered="The program answered" />
  {:else}
    <p>Inputs</p><pre>{safe(failed.inputs)}</pre>
    <p>The program answered</p><pre>{safe(failed.result)}</pre>
  {/if}
  {#if hiddenCharacters(failed.inputs, failed.result)}<div class="trusted"><b>Velme</b><p>{hiddenNotice}</p></div>{/if}
  {#if editing && made}
    <Answer {made} text={editing.expected} ontext={expected => onedit({ ...editing!, expected })} prefix="failed-"
      onsave={save} oncancel={() => edit(undefined)} />
  {:else if item && made}
    <div class="trusted"><b>Velme</b>
      <p>{pasting ? "To let the assistant try again, copy the retry prompt above." : "To try again, build once more."} If the
        check is wrong, drop it.{failed.generated ? " You can also add this input as an example with the answer you want." : ""}{
        pasting ? " Either way ends this paste build and goes back to your draft." : ""}</p>
      <div class="inline-actions">
        <button type="button" on:click={() => step(item!.id, "Rejected " + safe(titleOf(draft!, item!)), () => drafts.reject(item!.id))}>Drop this check</button>
        <!-- An example says its answer already. -->
        {#if failed.generated}<button type="button" on:click={() => edit(made)}>Say what the answer should be</button>{/if}
      </div>
    </div>
  {/if}
</section>
