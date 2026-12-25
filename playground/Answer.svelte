<script lang="ts">
  // The right answer in place of the program's, in the run form's controls (R-WEB-22).
  import { tick } from "svelte";
  import Form from "./Form.svelte";
  import { members, type Values } from "./draft";
  import { firstField, form } from "./form";
  import { safe } from "./selection";
  import type { Drafted } from "./host";
  import type { Problem, Report } from "./state";

  /** The run's values, with the program's answer. */
  export let made: Values;
  /** The text in the form, kept by the page, which may take this away and bring it back. */
  export let text: string;
  export let ontext: (text: string) => void;
  /** Before every id of a control. */
  export let prefix: string;
  export let label = "The right answer";
  export let save = "Save this answer";
  /** Takes the answer as JSON text. A refusal shows beside the field. */
  export let onsave: (answer: string, event: MouseEvent) => Promise<Drafted>;
  export let oncancel: () => void;
  /** Takes the program's own answer back in place of a correction. Without it that answer is refused. */
  export let onsame: (() => void) | undefined = undefined;

  let box: HTMLElement;
  let view: "form" | "json" = "form";
  let refused = "";
  const { signature } = made;
  const report = { signature } as Report;
  $: shown = view === "form" && !!form(text, signature, "answer").fields;
  $: problems = refused && shown ? [{ code: "", message: refused, input: [made.answer] } as unknown as Problem] : [];

  async function done(event: MouseEvent) {
    const button = event.currentTarget;
    refused = "";
    const found = members("expected", text, [made.answer]);
    const answer = "message" in found ? undefined : found.get(made.answer)!;
    const was = members("expected", made.expected, [made.answer]);
    if (answer === undefined) refused = (found as { message: string }).message;
    else if (!("message" in was) && was.get(made.answer) === answer) {
      if (onsame) return onsame();
      refused = "This is the answer the program gave. Change it, or go back.";
    } else {
      const sent = text;
      const result = await onsave(answer, event);
      // Typing on ends the save, and what it would have said is about the old text.
      if (result.status !== "done" && text === sent) refused = "message" in result ? result.message : "Velme can't use this.";
    }
    if (!refused) return;
    await tick();
    if ([button, document.body].includes(document.activeElement as HTMLElement)) box?.querySelector<HTMLElement>(firstField)?.focus();
  }
</script>

<div bind:this={box}><div class="changes">
  <p>{label}</p>
  <Form {label} jsonLabel={label + " (JSON)"} input={text} goal="answer" at={prefix} {prefix} {report} checking={false}
    {problems} bind:view onchange={next => { refused = ""; ontext(next); }} />
  {#if refused && !shown}<p class="field-error">{safe(refused)}</p>{/if}
</div></div>
<div class="trusted"><b>Velme</b>
  <div class="inline-actions">
    <button type="button" class="primary" on:click={done}>{save}</button>
    <button type="button" on:click={oncancel}>Go back</button>
  </div>
</div>
