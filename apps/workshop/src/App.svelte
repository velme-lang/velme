<script lang="ts">
  import { onMount, tick } from "svelte";
  import { createAdapter } from "@velme/svelte";
  import { copy } from "./copy.ts";
  import { createAnswers, createFormPort, type WorkshopEvent } from "./form-port.ts";
  import { createBrowserLoader } from "./loader.ts";
  import {
    draftFromAnswers, emptyDraft, reviewEntries, stepProgress, validateDraftLengths,
    type AnswerField, type PageName,
  } from "./draft.ts";

  let session: ReturnType<typeof connect> | undefined;
  let draft = $state(emptyDraft());
  let page = $state<PageName>("attendance");
  let problem = $state("");
  let status = $state("");
  let validation = $state("");
  let startup = $state<"loading" | "failed" | "ready">("loading");
  let pending = $state(false);
  let progress = $derived(stepProgress(page, draft.attendance));
  let heading = $state<HTMLHeadingElement>();
  let latest = 0;

  function connect() {
    const port = createFormPort(createBrowserLoader());
    const adapter = createAdapter(port, () => { status = copy.status.stepFailed; });
    const unsubscribe = adapter.subscribe(state => {
      page = state.page as PageName;
      draft = draftFromAnswers(state.answers);
      problem = state.problem;
    });
    return { port, adapter, unsubscribe };
  }

  async function load() {
    const request = ++latest;
    startup = "loading";
    try {
      session ??= connect();
      const result = await session.port.warmup();
      if (request === latest) startup = result.ok ? "ready" : "failed";
    } catch {
      if (request === latest) startup = "failed";
    }
  }

  onMount(() => {
    void load();
    return () => {
      latest++;
      session?.unsubscribe();
      session?.adapter.dispose();
    };
  });

  async function submit(kind: WorkshopEvent["kind"]) {
    if (!session) return;
    if (pending && kind !== "start_over") return;
    const request = ++latest;
    // Publish an empty live region before repeating the same error.
    validation = "";
    status = "";
    let event: WorkshopEvent;
    if (kind === "start_over") {
      event = { kind };
    } else {
      const input = draft.grouping === "solo" ? { ...draft, team: "" } : draft;
      const check = validateDraftLengths(input);
      if (!check.ok) {
        problem = check.field;
        await tick();
        if (request !== latest) return;
        validation = copy.tooLongError(check.max);
        document.getElementById(problem)?.focus();
        return;
      }
      const answers = createAnswers(input);
      if (!answers.ok) {
        await tick();
        if (request === latest) status = copy.status.stepFailed;
        return;
      }
      event = { kind, draft: answers.value };
    }
    pending = true;
    status = kind === "start_over" ? copy.status.pendingStartOver : copy.status.pendingStep;
    const result = await session.adapter.submit(event).result;
    if (request !== latest) return;
    pending = false;
    status = "";
    if (result.kind === "failed") {
      if (startup === "loading") startup = "failed";
      else status = copy.status.stepFailed;
    } else if (result.kind === "committed") {
      startup = "ready";
      await tick();
      if (request !== latest) return;
      if (problem) {
        validation = document.getElementById("error-" + problem)?.textContent ?? "";
        document.querySelector<HTMLInputElement>('input[aria-invalid="true"], fieldset[aria-invalid="true"] input')?.focus();
      } else heading?.focus();
    }
  }

  function changed(field: AnswerField) {
    validation = "";
    if (problem === field) problem = "";
    status = "";
  }

  function label(field: AnswerField, value: string) {
    if (field === "name" || field === "team") return value;
    const choices: Record<string, string> = copy.choices[field];
    return choices[value];
  }
</script>

<svelte:head><title>{copy.pageTitle}</title></svelte:head>
<header>
  <svg aria-hidden="true" viewBox="0 0 48 48" width="42" height="42">
    <path d="M24 6v8M5 23v9m38-9v9" stroke="currentColor" stroke-width="4" stroke-linecap="round" />
    <circle cx="24" cy="6" r="4" fill="currentColor" />
    <rect x="9" y="13" width="30" height="29" rx="8" fill="currentColor" />
    <path d="M18 23v4m12-4v4m-10 7h8" stroke="var(--paper)" stroke-width="3.5" stroke-linecap="round" />
  </svg>
  {copy.appHeading}
  {#if startup !== "failed"}
    <button class="reset" type="button" onclick={() => submit("start_over")}>{copy.buttons.startOver}</button>
  {/if}
</header>

{#snippet textField(field: "name" | "team", title: string)}
  {@const check = validateDraftLengths(draft)}
  {@const tooLong = !check.ok && check.field === field}
  {@const invalid = problem === field || tooLong}
  <div>
    <label for={field}>{title}</label>
    <input type="text" id={field} bind:value={draft[field]} readonly={pending}
      oninput={() => changed(field)} aria-invalid={invalid} aria-describedby={invalid ? "error-" + field : undefined} />
    {#if invalid}
      <p id={"error-" + field} class="error">{tooLong ? copy.tooLongError(check.max) : copy.fieldErrors[field]}</p>
    {/if}
  </div>
{/snippet}

{#snippet choices(field: "attendance" | "kit" | "grouping", title: string)}
  {@const invalid = problem === field}
  <fieldset role="radiogroup" aria-invalid={invalid} aria-describedby={invalid ? "error-" + field : undefined}>
    <legend>{title}</legend>
    {#each Object.entries(copy.choices[field]) as [value, text]}
      <label class="choice">
        <input type="radio" name={field} {value} checked={draft[field] === value}
          aria-describedby={invalid ? "error-" + field : undefined}
          aria-disabled={pending}
          onclick={e => { if (pending) e.preventDefault(); }}
          onkeydown={e => { if (pending && e.key.startsWith("Arrow")) e.preventDefault(); }}
          onchange={() => {
            changed(field);
            draft[field] = value;
            if (field === "grouping" && value === "solo" && problem === "team") problem = "";
          }} />
        {text}
      </label>
    {/each}
    {#if invalid}<p class="error" id={"error-" + field}>{copy.fieldErrors[field]}</p>{/if}
  </fieldset>
{/snippet}

{#if startup === "failed"}
  <p role="alert">{copy.status.loadFailed}</p>
  <button class="primary" onclick={load}>{copy.buttons.tryAgain}</button>
{:else if startup === "ready"}
  <div class="progress">
    {copy.stepCounter(progress.current, progress.total)}
    {#each Array(progress.total) as _, i}
      <span class:filled={i < progress.current}></span>
    {/each}
  </div>
  <h1 bind:this={heading} tabindex="-1">{copy.headings[page]}</h1>
  <form autocomplete="off" onsubmit={e => { e.preventDefault(); void submit("advance"); }}>
    {#if page === "attendance"}
      {@render textField("name", copy.fields.nameLabel)}
      {@render choices("attendance", copy.fields.attendanceLegend)}
    {:else if page === "equipment"}
      {@render choices("kit", copy.fields.kitLegend)}
    {:else if page === "team"}
      {@render choices("grouping", copy.fields.groupingLegend)}
      {#if draft.grouping === "team"}
        {@render textField("team", copy.fields.teamLabel)}
      {/if}
    {:else}
      <dl>
        {#each reviewEntries(draft) as entry}
          <div><dt>{copy.review.labels[entry.field]}</dt><dd>{label(entry.field, entry.value)}</dd></div>
        {/each}
      </dl>
      <p>{copy.review.notice}</p>
    {/if}
    <footer>
      {#if page !== "attendance"}
        <button type="button" aria-disabled={pending} onclick={() => submit("back")}>{copy.buttons.back}</button>
      {/if}
      {#if page !== "review"}
        <button class="primary" type="submit" aria-disabled={pending}>{copy.buttons.continue}</button>
      {/if}
    </footer>
  </form>
{/if}
<p role="status">{startup === "loading" && !pending ? copy.status.loading : status}<span class="visually-hidden">{validation}</span></p>
