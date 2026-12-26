<script lang="ts">
  // "Is this answer right?" after a verified build of a draft (R-WEB-22), one question at a time above the run form.
  import { tick } from "svelte";
  import Answer from "./Answer.svelte";
  import Values from "./Values.svelte";
  import { example, hiddenCharacters, hiddenNotice, nameOf, valuesForm, type Added, type Draft } from "./draft";
  import { firstField } from "./form";
  import { answered, examples, type Asking } from "./questions";
  import { safe } from "./selection";
  import type { Drafted } from "./host";

  export let draft: Draft;
  export let asking: Asking;
  /** Whether a save of an answer waits for its turn or runs. The page keeps it with `asking`. */
  export let waiting: boolean;
  /** What the status line says of the questions. */
  export let line: string;
  export let drafts: ReturnType<typeof import("./host").host>["drafts"];
  /** Adds the examples and builds. `corrected` is false when every one is an answer the program gave. */
  export let onbuild: (added: Added[], event: MouseEvent, corrected: boolean) => Promise<Drafted>;

  let view: HTMLElement | undefined;
  $: question = asking.left[0];
  $: run = question && example(draft, { goal: nameOf(draft, draft.root), ...question })!;
  $: made = run && valuesForm(draft, run)!;
  $: steps = question?.steps.map(step => {
    const run = example(draft, step);
    return { ...step, run, made: run && valuesForm(draft, run) };
  }) ?? [];
  $: open = asking.open;
  $: fixed = Object.keys(asking.steps).length;

  // A save is about the answer as it was at the press, so any later change takes it back.
  function change(to: Asking) {
    if (waiting) drafts.stop();
    asking = to;
  }
  async function saved<T>(save: Promise<T>) {
    waiting = true;
    try { return await save; }
    finally { waiting = false; }
  }

  // The pressed button goes with its question, so the focus moves on, unless the user has moved it elsewhere.
  async function next(to: Asking, said: string, selector = "h2") {
    change(to);
    line = said;
    await tick();
    const at = document.activeElement;
    if (view && (at === document.body || view.contains(at))) {
      (view.querySelector<HTMLElement>(selector) ?? document.getElementById("tab-Run"))?.focus();
    }
  }
  const answer = (said: string, right?: Added) => next(answered(asking, right),
    said + (asking.left.length > 1 ? "" : " That was the last question."));

  async function save(expected: string, event: MouseEvent) {
    const right = { ...run, expected };
    if (!question.steps.length) return saved(onbuild(examples({ ...asking, main: right }), event, true));
    const result = await saved(drafts.add([right], true));
    if (result.status === "done") await next({ ...asking, main: right, open: undefined }, "You corrected the answer.");
    return result;
  }
  async function saveStep(at: number, expected: string) {
    const right = { ...steps[at].run!, expected };
    const result = await saved(drafts.add([right], true));
    if (result.status === "done") {
      await next({ ...asking, open: undefined, steps: { ...asking.steps, [at]: right } }, "You corrected this step.", ".go");
    }
    return result;
  }
  function dropStep(at: number) {
    const { [at]: _, ...steps } = asking.steps;
    void next({ ...asking, open: undefined, steps }, "This step has the program's answer again.", ".go");
  }
  async function build(event: MouseEvent, corrected: boolean) {
    const result = await saved(onbuild(examples(asking), event, corrected));
    if (result.status !== "done") line = "message" in result ? result.message : "Velme can't use this.";
  }
</script>

<div class="questions" bind:this={view}>
  <p role="status">{line}</p>
  {#if question}
    <section class="item" aria-labelledby="question-title">
      <div class="trusted"><b>Velme</b>
        <h2 id="question-title" tabindex="-1">{asking.main ? "Is one of these wrong?" : "Is this answer right?"}</h2>
        {#if asking.main}
          <p>To get its answer, the program asked its other goals this. A wrong answer here has to be corrected too.</p>
        {:else}
          <p>Question {asking.asked.length + 1} of {asking.asked.length + asking.left.length}. None of your examples covers this.</p>
        {/if}
      </div>
      {#if !asking.main}
        <Values {made} answered="The program answered" />
        {#if hiddenCharacters(question.inputs, question.answer)}<div class="trusted"><b>Velme</b><p>{hiddenNotice}</p></div>{/if}
        {#if open}
          <Answer {made} text={open.text} ontext={text => change({ ...asking, open: { text } })} prefix="question-" onsave={save}
            save={question.steps.length ? "Save this answer" : "Save and build again"}
            oncancel={() => next({ ...asking, open: undefined }, "")} />
        {:else}
          <div class="trusted"><b>Velme</b>
            <div class="inline-actions">
              <button type="button" class="primary" on:click={() => answer("You said yes.", run)}>Yes</button>
              <button type="button" on:click={() => next({ ...asking, open: { text: made.expected } }, "", firstField)}>No, correct it</button>
              <button type="button" on:click={() => answer("Skipped.")}>Not sure</button>
            </div>
          </div>
        {/if}
      {:else}
        <ol>
          {#each steps as step, at (at)}
            {@const fix = asking.steps[at]}
            <li>
              <p>{safe(step.goal)}</p>
              {#if step.made}<Values made={fix ? valuesForm(draft, fix)! : step.made} answered={fix ? "Your answer" : "It answered"} />
              {:else}<pre>{safe(step.inputs)}</pre><p>It answered</p><pre>{safe(step.answer)}</pre>{/if}
              {#if hiddenCharacters(step.inputs, fix?.expected ?? step.answer)}<div class="trusted"><b>Velme</b><p>{hiddenNotice}</p></div>{/if}
              {#if open?.step === at && step.made}
                <Answer made={step.made} text={open.text} ontext={text => change({ ...asking, open: { step: at, text } })}
                  label={"The right answer of step " + (at + 1)} prefix={"step" + at + "-"} onsave={expected => saveStep(at, expected)}
                  onsame={fix && (() => dropStep(at))}
                  oncancel={() => next({ ...asking, open: undefined }, "")} />
              {:else if step.made && !open}
                <div class="trusted"><b>Velme</b><div class="inline-actions">
                  <button type="button" aria-label={"Correct it, step " + (at + 1)}
                    on:click={() => next({ ...asking, open: { step: at, text: valuesForm(draft, fix ?? step.run!)!.expected } }, "", firstField)}>Correct it</button>
                </div></div>
              {/if}
            </li>
          {/each}
        </ol>
        {#if !open}
          <div class="trusted"><b>Velme</b>
            {#if question.steps_left_out}<p>{question.steps_left_out} more {question.steps_left_out === 1 ? "step isn't" : "steps aren't"} shown.</p>{/if}
            <p>Your answers are then saved as examples, and the program is built again.</p>
            <div class="inline-actions">
              <button type="button" class="primary go" on:click={event => build(event, true)}>{fixed ? "Save and build again" : "None of these"}</button>
              <button type="button" on:click={() => next({ ...asking, main: undefined, open: { text: valuesForm(draft, asking.main!)!.expected } },
                "", firstField)}>Change your answer</button>
            </div>
          </div>
        {/if}
      {/if}
    </section>
  {:else if asking.held.length}
    <div class="trusted"><b>Velme</b>
      <h2 tabindex="-1">Save your answers</h2>
      <p>You said {asking.held.length === 1 ? "1 answer is" : asking.held.length + " answers are"} right. Saving adds them to
        your program as examples and builds it again. Nothing needs to be pasted.</p>
      <div class="inline-actions"><button type="button" class="primary" on:click={event => build(event, false)}>Save my answers</button></div>
    </div>
  {/if}
</div>
