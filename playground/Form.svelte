<script lang="ts">
  // The run input (R-WEB-17): a form made from the goal's signature, one switch from the JSON text. The text is the value
  // Run sends and the only one stored; the form is read from it and writes it only on the user's own edit.
  import { onDestroy, tick } from "svelte";
  import { change as written, empty, fileText, pick, reader, refusals, sizeLimit, stand, table, today, token,
    type Field, type Path } from "./form";
  import { safe } from "./selection";
  import type { Problem, Report } from "./state";

  export let input: string;
  export let goal: string;
  /** The epoch and revision of the source the form is of. */
  export let at: string;
  /** The report of a check of the current revision, or none yet. */
  export let report: Report | undefined;
  export let checking: boolean;
  /** The current Run's problems; one with an `input` path shows beside its field. */
  export let problems: Problem[];
  export let view: "form" | "json";
  export let onchange: (input: string) => void;
  /** Set where the values aren't the run's input. */
  export let label = "Run input";
  export let jsonLabel = "Input (JSON)";
  /** Before every id of a control, so that two forms on a page share none. */
  export let prefix = "";

  // Read once for each input: a tick of a running operation re-runs this and gets the same answer.
  const read = reader();
  $: made = report?.signature ? read(input, report.signature, goal) : undefined;
  $: reason = made ? made.reason : checking ? "Checking this revision. The form shows when the check finishes." :
    !report ? "Check to show the form" : report.signature === null ? "The program's signature is too big for a form." :
    "The form needs a program without errors.";
  $: fields = made?.fields;
  $: shown = !!fields && view === "form";
  $: refused = refusals(fields ?? [], problems);

  // What was typed into a JSON field, or into a CSV box, is kept while it still stands for the input.
  let drafts: Record<string, { draft: string; text: string; stands?: "text" | "number"; error?: string }> = {};
  let pasted: Record<string, string> = {};
  // An error stands only while the input and the check it was made under do.
  let failure: { id: string; message: string; input: string; report: Report | undefined } | undefined;
  $: failed = Object.fromEntries([
    ...Object.entries(drafts).filter(([, held]) => held.error && held.text === input).map(([id, held]) => [id, held.error!]),
    ...failure && failure.input === input && failure.report === report ? [[failure.id, failure.message]] : [],
  ]) as Record<string, string>;
  // Optional fields whose `No value` was cleared and that hold nothing yet: the input stays `null`.
  let unticked: Record<string, boolean> = {};
  $: if (view === "json") unticked = {};
  let choices: Record<string, string> = {};
  let alive = true;
  onDestroy(() => alive = false);

  function send(next: string) {
    if (next === input) return;
    if (new TextEncoder().encode(next).length > sizeLimit) throw Error("The input would be too big.");
    onchange(next);
  }
  const fail = (id: string, error: unknown) => failure = { id, message: (error as Error).message, input, report };
  /** The input after the edit. */
  function change(path: Path, value: string | undefined): string {
    failure = undefined;
    try {
      const next = written(input, fields ?? [], path, value);
      send(next);
      return next;
    } catch (error) {
      fail("f-" + path.join("-"), error);
      return input;
    }
  }
  // A Number, Date or choice typed or cleared.
  function enter(field: Field, value: string) {
    if (field.optional) unticked = { ...unticked, [field.id]: value === "" };
    change(field.path, token(field, value));
  }
  function none(field: Field, checked: boolean) {
    const value = empty(field, checked);
    unticked = { ...unticked, [field.id]: !checked && value === "null" };
    if (checked || value !== "null") change(field.path, value);
  }
  function typed(field: Field, draft: string) {
    const stands = field.stands ?? (drafts[field.id]?.text === input ? drafts[field.id].stands : undefined);
    if (!stands) {
      if (field.optional) unticked = { ...unticked, [field.id]: !draft.trim() };
      drafts[field.id] = { draft, text: change(field.path, token(field, draft)) };
      return;
    }
    const value = stand(stands, draft);
    drafts[field.id] = { draft, stands, text: value === undefined ? input : change(field.path, value),
      error: value === undefined ? "This isn't a JSON " + (stands === "text" ? "string" : "value") +
        " yet, so the input is unchanged." : undefined };
  }
  // The row's button goes with it, so focus moves to the one now in its place (R-WEB-15).
  async function remove(button: HTMLElement, path: Path, at: number) {
    const list = button.closest("fieldset")!;
    unticked = {};
    change(path, undefined);
    await tick();
    const left = list.querySelectorAll<HTMLElement>(":scope > .scroll button.remove");
    (left[at] ?? left[at - 1] ?? list.querySelector<HTMLElement>(":scope > .entry button"))?.focus();
  }
  // A read is dropped when the input or the source moved on meanwhile, so it never overwrites a later edit. A later
  // check of the same source keeps it, if its field is still there.
  async function opened(box: HTMLInputElement, { path, kind, columns }: Field, id: string,
    use: (field: Field, text: string) => void) {
    const file = box.files?.[0];
    box.value = "";
    if (!file) return;
    const before = input, source = at;
    const same = () => alive && input === before && at === source;
    failure = undefined;
    try {
      const text = await fileText(file);
      let list = fields ?? [];
      let field: Field | undefined;
      for (const step of path) {
        field = list.find(item => item.path.at(-1) === step);
        list = field?.children ?? [];
      }
      if (same() && field?.kind === kind && !!field.columns === !!columns) use(field, text);
    } catch (error) { if (same()) fail(id, error); }
  }
  function fill(field: Field, text: string) {
    failure = undefined;
    unticked = {};
    try { send(written(input, fields ?? [], field.path, table(field, report!.signature!, goal, text))); }
    catch (error) { fail(field.id + "-csv", error); }
  }
  function add(field: Field, value: string) {
    change([...field.path, field.children.length + field.hidden], value);
  }
  // Each gets `aria-describedby` for its refusals, which also mark it invalid.
  const described = (field: Field, refused: Record<string, string[]>, failed: Record<string, string>) =>
    refused[field.id] || failed[field.id] ? "e-" + prefix + field.id : undefined;
</script>

{#snippet notes(f: Field)}
  {#each f.conditions as condition}<span class="where">where {safe(condition)}</span>{/each}
  {#if refused[f.id] || failed[f.id]}
    <span class="field-error" id={"e-" + prefix + f.id}>{#each refused[f.id] ?? [] as error}<span>{safe(error)}</span>{/each}
      {#if failed[f.id]}<span>{safe(failed[f.id])}</span>{/if}</span>
  {/if}
{/snippet}

{#snippet novalue(f: Field, label: string, off: boolean)}
  {#if f.optional && f.kind !== "boolean" && f.kind !== "choice"}
    <label class="none"><input type="checkbox" aria-label={safe(label) + ": No value"} disabled={off}
      checked={f.state === "null" && !unticked[f.id]} on:change={e => none(f, e.currentTarget.checked)}> No value</label>
  {/if}
{/snippet}

{#snippet control(f: Field, label: string, bare: boolean, off: boolean)}
  {@const described_by = described(f, refused, failed)}
  {@const invalid = described_by ? true : undefined}
  {@const unset = off || f.state === "null" && !unticked[f.id]}
  {@const raw = f.kind === "json" || (f.kind === "text" || f.kind === "number") && drafts[f.id]?.text === input && !!drafts[f.id].stands}
  {#if f.kind === "record" || f.kind === "list"}
    <fieldset aria-describedby={described_by}>
      <legend class:unseen={bare}>{safe(label)}</legend>
      {@render notes(f)}
      {@render novalue(f, label, off)}
      {#if f.kind === "record"}
        {#each f.children as child (child.name)}{@render control(child, child.name, false, unset)}{/each}
      {:else}{@render list(f, label, unset)}{/if}
    </fieldset>
  {:else if f.kind === "boolean"}
    <fieldset role="radiogroup" class="choices" aria-invalid={invalid} aria-describedby={described_by}>
      <legend class:unseen={bare}>{safe(label)}</legend>
      {#each f.optional ? [["true", "Yes"], ["false", "No"], ["null", "No value"]] : [["true", "Yes"], ["false", "No"]] as [value, word]}
        <label><input type="radio" name={prefix + f.id} {value} disabled={off} checked={f.value === value}
          on:change={() => change(f.path, value)}> {word}</label>
      {/each}
      {@render notes(f)}
    </fieldset>
  {:else}
    <div class="field">
      <label for={prefix + f.id} class:unseen={bare}>{safe(label)}</label>
      <div class="entry">
        {#if raw}
          <textarea id={prefix + f.id} class="raw" rows="3" spellcheck="false" disabled={unset} aria-invalid={invalid}
            aria-describedby={described_by} placeholder="JSON"
            value={drafts[f.id]?.text === input ? drafts[f.id].draft : f.value}
            on:input={e => typed(f, e.currentTarget.value)}></textarea>
        {:else if f.kind === "choice"}
          <select id={prefix + f.id} disabled={off} aria-invalid={invalid} aria-describedby={described_by} value={f.value}
            on:change={e => enter(f, e.currentTarget.value)}>
            <option value="" disabled={typeof f.path.at(-1) === "number"}>Not set</option>
            {#if f.optional}<option value="null">No value</option>{/if}
            {#each f.members as member, i}<option value={"m" + i}>{safe(member)}</option>{/each}
          </select>
        {:else if f.kind === "date"}
          <input id={prefix + f.id} type="date" max="9999-12-31" disabled={unset} aria-invalid={invalid}
            aria-describedby={described_by} value={f.value}
            on:input={e => enter(f, e.currentTarget.value)}>
          <button type="button" aria-label={"Today for " + safe(label)} disabled={unset}
            on:click={() => enter(f, today())}>Today</button>
        {:else if f.kind === "number"}
          <input id={prefix + f.id} type="text" inputmode="decimal" spellcheck="false" autocomplete="off" disabled={unset}
            placeholder={f.state === "unset" ? "not set" : undefined} aria-invalid={invalid}
            aria-describedby={described_by} value={f.value}
            on:input={e => enter(f, e.currentTarget.value)}>
        {:else}
          <textarea id={prefix + f.id} rows={Math.min(f.value.split("\n").length, 6)} disabled={unset} aria-invalid={invalid}
            placeholder={f.state === "unset" ? "not set" : undefined} aria-describedby={described_by} value={f.value}
            on:input={e => change(f.path, token(f, e.currentTarget.value))}></textarea>
          <label class="file">File<input type="file" aria-label={"Read " + safe(label) + " from a file"} disabled={unset}
            on:change={e => opened(e.currentTarget, f, f.id, (field, text) => change(field.path, token(field, text)))}></label>
        {/if}
        {@render novalue(f, label, off)}
      </div>
      {@render notes(f)}
    </div>
  {/if}
{/snippet}

{#snippet list(f: Field, label: string, off: boolean)}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="scroll" role="region" tabindex="0" aria-label={safe(label) + " table"}>
    <table>
      <thead><tr>
        {#each f.columns ?? [{ name: "Value", conditions: [] }] as column}
          <th scope="col">{safe(column.name)}{#each column.conditions as condition}<span class="where">where {safe(condition)}</span>{/each}</th>
        {/each}
        <th scope="col"><span class="unseen">Row</span></th>
      </tr></thead>
      <tbody>
        {#each f.children as row, i (i)}
          {@const at = label + " row " + (i + 1)}
          <tr>
            {#if f.item === "record"}
              {#each row.children as cell (cell.name)}<td>{@render control(cell, at + " " + cell.name, true, off)}</td>{/each}
            {:else}<td>{@render control(row, at, true, off)}</td>{/if}
            <td><button type="button" class="remove" aria-label={"Remove " + safe(at)} disabled={off}
              on:click={e => remove(e.currentTarget, row.path, i)}>Remove</button></td>
          </tr>
          {#if f.item === "record" && refused[row.id]}
            <tr><td colspan={(f.columns?.length ?? 1) + 1}>{@render notes({ ...row, conditions: [] })}</td></tr>
          {/if}
        {/each}
      </tbody>
    </table>
  </div>
  {#if f.hidden}<p>{f.hidden} more rows are in the JSON.</p>{/if}
  <div class="entry">
    {#if f.itemOptional || f.item === "record" || f.item === "text" || f.item === "number" || f.item === "date"}
      <button type="button" aria-label={"Add row to " + safe(label)} disabled={off}
        on:click={() => add(f, f.itemOptional ? "null" : f.item === "record" ? f.itemBlank! : '""')}>Add row</button>
    {:else if f.item === "boolean"}
      {#each [["true", "Yes"], ["false", "No"]] as [value, word]}
        <button type="button" aria-label={"Add " + word + " to " + safe(label)} disabled={off}
          on:click={() => add(f, value)}>Add {word}</button>
      {/each}
    {:else}
      <select aria-label={"New " + safe(label) + " value"} disabled={off} value={pick(f.itemMembers!, choices[f.id])}
        on:change={e => choices[f.id] = e.currentTarget.value}>
        {#each f.itemMembers ?? [] as member}<option value={member}>{safe(member)}</option>{/each}
      </select>
      <button type="button" aria-label={"Add row to " + safe(label)} disabled={off}
        on:click={() => add(f, JSON.stringify(pick(f.itemMembers!, choices[f.id])))}>Add row</button>
    {/if}
  </div>
  {#if f.item === "record"}
    <details>
      <summary>CSV for {safe(label)}</summary>
      <label>Paste CSV, with the field names in its first line. It replaces every row.
        <textarea rows="3" spellcheck="false" disabled={off} aria-invalid={failed[f.id + "-csv"] ? true : undefined}
          aria-describedby={failed[f.id + "-csv"] ? "e-" + prefix + f.id + "-csv" : undefined} bind:value={pasted[f.id]}></textarea>
      </label>
      {#if failed[f.id + "-csv"]}<span class="field-error" id={"e-" + prefix + f.id + "-csv"}>{safe(failed[f.id + "-csv"])}</span>{/if}
      <div class="entry">
        <button type="button" disabled={off || !pasted[f.id]} on:click={() => fill(f, pasted[f.id])}>Use CSV</button>
        <label class="file">Open CSV file<input type="file" accept=".csv,text/csv" disabled={off}
          on:change={e => opened(e.currentTarget, f, f.id + "-csv", fill)}></label>
      </div>
    </details>
  {/if}
{/snippet}

<section aria-label={label} class="run-form">
  <div class="entry" role="group" aria-label="Input view">
    <button type="button" aria-pressed={shown} disabled={!fields} on:click={() => view = "form"}>Form</button>
    <button type="button" aria-pressed={!shown} on:click={() => view = "json"}>JSON</button>
  </div>
  {#if reason}<p>{safe(reason)}</p>{/if}
  <!-- Hidden rather than removed, so it keeps its place and its undo history across the switch. -->
  <label hidden={shown}>{jsonLabel}
    <textarea class="run-input" rows="3" spellcheck="false" value={input} on:focus={() => view = "json"}
      on:input={e => onchange(e.currentTarget.value)}></textarea>
  </label>
  {#if shown}
    {#each fields! as field (field.name)}{@render control(field, field.name, false, false)}{:else}
      <p>This goal takes no input.</p>
    {/each}
  {/if}
</section>
