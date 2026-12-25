<script lang="ts">
  // One item of a draft (R-WEB-20). Every string of it is untrusted text and stands outside the host's frame; the page's
  // own words and buttons are inside it (R-WEB-05).
  import { tick } from "svelte";
  import Form from "./Form.svelte";
  import { changed, comparedLater, diagnosticsOf, exampleForm, nameOf, stateOf, titleOf, type Draft, type Editing,
    type Item, type Unsaved } from "./draft";
  import { form, type Field } from "./form";
  import { safe } from "./selection";
  import { goalSources, goalWords, words } from "./words";
  import type { Drafted } from "./host";
  import type { Problem, Report } from "./state";

  export let draft: Draft;
  export let item: Item;
  export let drafts: ReturnType<typeof import("./host").host>["drafts"];
  /** Takes a step, says what became of it and keeps the focus on this card. */
  export let step: (card: HTMLElement, said: string, run: () => Promise<Drafted>) => Promise<Drafted>;
  /** Says something on the view's status line. */
  export let say: (message: string) => void;
  /** This item's open change. It is kept outside the view, which comes and goes. */
  export let editing: Editing | undefined;
  export let onedit: (editing: Editing | undefined) => void;

  let card: HTMLElement;
  let problems: { inputs: Problem[]; expected: Problem[] } = { inputs: [], expected: [] };
  // A refusal no field of a form can take.
  let notes: { inputs?: string; expected?: string } = {};
  let views: { inputs: "form" | "json"; expected: "form" | "json" } = { inputs: "form", expected: "form" };

  $: ({ id, content } = item);
  $: title = safe(titleOf(draft, item));
  $: held = stateOf(draft, id);
  $: needed = (content.kind === "goal" ? content.after : [content.goal])
    .filter(goal => stateOf(draft, goal) !== "confirmed").map(goal => safe(nameOf(draft, goal)));
  $: goal = content.kind === "goal" ? goalWords(content, draft.types, draft.declared) : undefined;
  $: check = content.kind === "check" ? words(content.condition, draft.types) : undefined;
  $: example = content.kind === "example" ? exampleForm(draft, id) : undefined;
  $: diagnostics = diagnosticsOf(draft, id);
  // Stable while the change is open: the forms read their values again for another one.
  $: report = editing && ({ signature: editing.signature } as Report);

  // The values as the form reads them, or none when a part would be left out, and their JSON text shows instead.
  function values(text: string, goal: string): Field[] | undefined {
    const made = example && form(text, example.signature, goal);
    const hidden = (fields: Field[]): boolean => fields.some(field => field.hidden > 0 || hidden(field.children));
    return made?.fields && !hidden(made.fields) ? made.fields : undefined;
  }
  function plain({ kind, state, value, members }: Field) {
    if (state !== "value") return state === "null" ? "no value" : "not set";
    if (kind === "boolean") return value === "true" ? "Yes" : "No";
    // A choice is quoted as a text is: a member may be called "no value".
    if (kind === "choice") return "“" + safe(members[Number(value.slice(1))] ?? value) + "”";
    return kind === "text" ? "“" + safe(value) + "”" : safe(value);
  }

  const act = (said: string, run: () => Promise<Drafted>) => step(card, said, run);
  // The focus moves only within the card: the user may have gone elsewhere while a step ran.
  async function focus(selector: string) {
    await tick();
    const at = document.activeElement;
    if (at === document.body || card.contains(at)) card.querySelector<HTMLElement>(selector)?.focus();
  }
  function open() {
    if (!example) return;
    problems = { inputs: [], expected: [] };
    notes = {};
    onedit({ signature: example.signature, answer: example.answer, inputs: example.inputs, expected: example.expected });
  }
  async function change() {
    open();
    await focus(".changes input, .changes textarea, .changes select");
  }
  async function close() {
    onedit(undefined);
    await focus(".change");
  }
  // Beside the field it names, or else beside the box of its values.
  function show(found: (Unsaved & { code: string })[]) {
    problems = { inputs: [], expected: [] };
    notes = {};
    for (const { box, input, code, message } of found) {
      const goal = box === "inputs" ? "inputs" : "answer";
      const fields = editing && views[box] === "form" ? form(editing[box], editing.signature, goal).fields : undefined;
      const name = box === "expected" ? editing!.answer : input;
      if (fields?.some(field => field.name === name)) {
        problems[box] = [...problems[box], { code, message, input: [name!] } as unknown as Problem];
      } else notes[box] = safe((code ? code + " " : "") + message);
    }
  }
  // A refusal of a value shows beside the input it names.
  async function refused(result: Drafted) {
    if (result.status === "done") return;
    const about = (input: string | null | undefined, code: string, message: string) =>
      ({ box: input === null ? "expected" as const : "inputs" as const, input: input ?? undefined, code, message });
    const found = ("errors" in result ? result.errors ?? [] : []).filter(error => error.error === "value" && error.item === id)
      .map(error => about(error.input, error.problem?.code ?? "", error.problem?.message ?? ""));
    if ("input" in result) found.push(about(result.input, "", result.message));
    if (!found.length) return;
    if (!editing) {
      open();
      await tick();
    }
    show(found);
    await focus(".changes input, .changes textarea, .changes select");
  }
  async function save() {
    const next = changed(draft, id, editing!.inputs, editing!.expected);
    if ("message" in next) {
      say(safe(next.message));
      return show([{ ...next, code: "" }]);
    }
    const result = await act("Saved the change to " + title, () => drafts.edit(id, next));
    if (result.status === "done") await close();
    else await refused(result);
  }
  async function confirm() {
    await refused(await act("Confirmed " + title, () => drafts.confirm(id)));
  }
</script>

{#snippet field(f: Field)}
  {#if f.kind === "record" && f.state === "value"}
    <ul>{#each f.children as child (child.name)}<li>{safe(child.name)}: {@render field(child)}</li>{/each}</ul>
  {:else if f.kind === "list" && f.state === "value"}
    {#if !f.children.length}an empty list{:else}
      <ol>{#each f.children as row, i (i)}<li>{@render field(row)}</li>{/each}</ol>
    {/if}
  {:else}<span class="value">{plain(f)}</span>{/if}
{/snippet}

<article class="item" bind:this={card} data-item={id} aria-labelledby={"item-" + id}>
  <h3 id={"item-" + id}>{title}</h3>
  <div class="drafted">
    {#if content.kind === "goal" && goal}
      <p class="plan">{content.plan === null ? "No plan." : safe(content.plan)}</p>
      <p>Takes {#if !goal.inputs.length}nothing{/if}</p>
      <ul>{#each goal.inputs as input}<li>{safe(input)}</li>{/each}</ul>
      <p>Gives {safe(goal.result)}</p>
      {#if goal.calls.length}<p>Calls</p><ul>{#each goal.calls as call}<li>{safe(call)}</li>{/each}</ul>{/if}
      {#each goal.types as type (type.name)}
        <p>Type {safe(type.name)}{type.builtIn ? " (built in)" : ""}{type.head ? ": " + type.head : ""}</p>
        <ul>{#each type.lines as line}<li>{safe(line)}</li>{/each}</ul>
      {/each}
    {:else if content.kind === "check" && check !== undefined}
      <p class="words">{safe(check)}</p>
    {:else if content.kind === "example" && example}
      {#if !editing}
        {@const inputs = values(example.inputs, "inputs")}
        {@const expected = values(example.expected, "answer")}
        <p>Inputs</p>
        {#if inputs}
          <ul>{#each inputs as input (input.name)}<li>{safe(input.name)}: {@render field(input)}</li>{:else}<li>none</li>{/each}</ul>
        {:else}<pre>{safe(example.inputs)}</pre>{/if}
        <p>Expected answer</p>
        {#if expected}<p>{@render field(expected[0])}</p>{:else}<pre>{safe(example.expected)}</pre>{/if}
      {/if}
    {:else if content.kind === "goal"}
      {#each goalSources(item.source, content.reaches, draft.types, draft.declared) as source}
        <pre class="source">{safe(source)}</pre>
      {/each}
    {:else}
      <pre class="source">{safe(item.source)}</pre>
    {/if}
    {#if (goal ?? check ?? example) !== undefined}
      <details><summary>Source of {title}</summary><pre>{safe(item.source)}</pre></details>
    {/if}
    {#each item.warnings as warning}<p>{warning.code} · {warning.severity} · {safe(warning.message)}</p>{/each}
    {#each diagnostics as diagnostic}
      <p class="error-text">{diagnostic.code} · {diagnostic.severity} · {safe(diagnostic.message)}
        {#each diagnostic.related as related}<br>{safe(related.message)}{/each}</p>
    {/each}
  </div>
  {#if editing && report}
    <div class="changes">
      <p>Inputs</p>
      <Form label={"Inputs of " + title} jsonLabel="Inputs (JSON)" input={editing.inputs} goal="inputs" at={id}
        prefix={id + "-inputs-"} {report} checking={false} problems={problems.inputs} bind:view={views.inputs}
        onchange={text => onedit({ ...editing!, inputs: text })} />
      {#if notes.inputs}<p class="field-error">{notes.inputs}</p>{/if}
      <p>Expected answer</p>
      <Form label={"Expected answer of " + title} jsonLabel="Expected answer (JSON)" input={editing.expected} goal="answer"
        at={id} prefix={id + "-expected-"} {report} checking={false} problems={problems.expected}
        bind:view={views.expected} onchange={text => onedit({ ...editing!, expected: text })} />
      {#if notes.expected}<p class="field-error">{notes.expected}</p>{/if}
    </div>
  {/if}
  <div class="trusted"><b>Velme</b>
    <p class="state">{id === draft.root ? "Main goal · " : ""}{held === "confirmed" ? "Confirmed" : held === "rejected" ? "Rejected" : "Waiting for you"}{
      content.kind === "example" && draft.edits[id] ? " · You changed these values." : ""}</p>
    {#if held === "waiting" && needed.length}<p>Confirm {needed.join(" and ")} first.</p>{/if}
    {#each item.marks as mark}
      <p class="mark">{mark.mark === "hidden_characters" ? "It holds characters that show as nothing." :
        mark.lines?.join() === "1" ? "It repeats the first line of your sample, which may be a header." :
        "It holds, word for word, " + (mark.lines?.length === 1 ? "line " : "lines ") + mark.lines?.join(", ") +
        " of your sample."}</p>
    {/each}
    {#if comparedLater(draft, id) && content.kind !== "goal"}
      <p>This is compared with the rest only when the goal is built.</p>
    {/if}
    {#if content.kind === "example" && held !== "rejected" && !editing}<p>Is this right?</p>{/if}
    <div class="inline-actions">
      {#if editing}
        <button type="button" class="primary" on:click={save}>Save change</button>
        <button type="button" on:click={close}>Cancel change</button>
      {:else}
        {#if held === "waiting"}
          <button type="button" class="primary" on:click={confirm}>{content.kind === "example" ? "Yes" : "Confirm"}</button>
        {:else}
          <button type="button" on:click={() => act("Undone: " + title, () => drafts.undo(id))}>Undo</button>
        {/if}
        {#if content.kind === "example" && held !== "rejected" && example}
          <button type="button" class="change" on:click={change}>Change</button>
          {#if draft.edits[id]}
            <button type="button" on:click={() => act("Back to the drafted values of " + title, () => drafts.edit(id, {}))}>
              Return to the drafted values</button>
          {/if}
        {/if}
        {#if held === "waiting"}
          <button type="button" on:click={() => act("Rejected " + title, () => drafts.reject(id))}>Reject</button>
        {/if}
      {/if}
    </div>
  </div>
</article>
