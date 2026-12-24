<script lang="ts">
  // An app link's page (R-WEB-18): the host's statements in the trusted frame, and outside it the form, Run and the result,
  // which are the program's own.
  import { onMount } from "svelte";
  import Form from "./Form.svelte";
  import { layout, ready, statement, stage as staged } from "./appview";
  import { refusals, reader } from "./form";
  import { safe } from "./selection";
  import type { Problem } from "./state";

  export let goal: string;
  export let input: string;
  export let at: string;
  export let stage: ReturnType<typeof staged>;
  export let running: boolean;
  /** The status line of the latest run, in the host's words. */
  export let outcome: string;
  export let problems: Problem[];
  /** The successful run's value, or none. */
  export let result: unknown;
  export let view: "form" | "json";
  export let onchange: (input: string) => void;
  export let onrun: () => void;
  export let onretry: () => void;
  export let onopen: () => void;

  let frame: HTMLElement;
  onMount(() => frame.focus());
  const read = reader();
  $: made = view === "form" && stage.report ? read(input, stage.report.signature!, goal) : undefined;
  // A field shows its own refusal; the rest are listed here.
  $: loose = problems.filter(problem => !made?.fields || !Object.keys(refusals(made.fields, [problem])).length);
  $: laid = result === undefined || !stage.report ? undefined : layout(result, stage.report.signature!, goal);

  function download(value: string) {
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([value], { type: "text/plain;charset=utf-8" }));
    a.download = "velme-result.txt";
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  }
</script>

<main class="gallery app">
  <div class="trusted" tabindex="-1" bind:this={frame}><b>Velme</b>
    <p>{statement}</p>
    <p>{stage.report ? outcome || ready : stage.refusal ?? "Checking this app…"}</p>
    <div class="inline-actions">
      {#if stage.retry}<button on:click={() => { frame.focus(); onretry(); }}>Try again</button>{/if}
      <button on:click={onopen}>See how it works</button>
    </div>
  </div>
  {#if stage.report}
    <section aria-labelledby="app-title">
      <h1 id="app-title">{safe(goal)}</h1>
      <p class="where">This part is the app's own.</p>
      <Form {input} {goal} {at} bind:view {onchange} report={stage.report} checking={false} {problems} />
      <button class="primary" on:click={onrun}>{running ? "Cancel" : "Run"}</button>
      {#each loose as problem}<div class="row">{problem.code} · {problem.severity} · {safe(problem.message)}</div>{/each}
      {#if laid}
        <h2>Result</h2>
        {#if laid.kind === "table"}
          <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
          <div class="scroll laid" role="region" tabindex="0" aria-label="Result table">
            <table>
              <thead><tr>{#each laid.columns as name}<th scope="col">{name}</th>{/each}</tr></thead>
              <tbody>{#each laid.rows as row}<tr>{#each row as cell}<td>{cell}</td>{/each}</tr>{/each}</tbody>
            </table>
          </div>
          {#if laid.hidden}<p>{laid.hidden} rows hidden</p>{/if}
        {:else if laid.kind === "record"}
          <dl class="disclosure laid">{#each laid.entries as [name, value]}<dt>{name}</dt><dd>{value}</dd>{/each}</dl>
        {:else if laid.kind === "scalar"}
          <pre id="output">{laid.value}</pre>
        {:else}
          <pre id="output">{laid.text}</pre>
          {#if laid.hidden}<p>{laid.hidden} lines hidden</p>{/if}
          {#if laid.kind === "text"}<button on:click={() => download(laid.value)}>Download</button>{/if}
        {/if}
      {/if}
    </section>
  {/if}
</main>
