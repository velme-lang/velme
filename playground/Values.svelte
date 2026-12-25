<script lang="ts">
  // An example's or a run's inputs and answer, to read (R-WEB-20, R-WEB-22). They are untrusted text, so this stands
  // outside the host's frame.
  import { form, type Field } from "./form";
  import { safe } from "./selection";
  import type { Values } from "./draft";

  export let made: Values;
  export let answered = "Expected answer";

  // The values as the form reads them, or none when a part would be left out, and their JSON text shows instead.
  function values({ signature }: Values, text: string, goal: string): Field[] | undefined {
    const { fields } = form(text, signature, goal);
    const hidden = (fields: Field[]): boolean => fields.some(field => field.hidden > 0 || hidden(field.children));
    return fields && !hidden(fields) ? fields : undefined;
  }
  function plain({ kind, state, value, members }: Field) {
    if (state !== "value") return state === "null" ? "no value" : "not set";
    if (kind === "boolean") return value === "true" ? "Yes" : "No";
    // A choice is quoted as a text is: a member may be called "no value".
    if (kind === "choice") return "“" + safe(members[Number(value.slice(1))] ?? value) + "”";
    return kind === "text" ? "“" + safe(value) + "”" : safe(value);
  }
  $: inputs = values(made, made.inputs, "inputs");
  $: answer = values(made, made.expected, "answer");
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

<p>Inputs</p>
{#if inputs}
  <ul>{#each inputs as input (input.name)}<li>{safe(input.name)}: {@render field(input)}</li>{:else}<li>none</li>{/each}</ul>
{:else}<pre>{safe(made.inputs)}</pre>{/if}
<p>{answered}</p>
{#if answer}<p>{@render field(answer[0])}</p>{:else}<pre>{safe(made.expected)}</pre>{/if}
