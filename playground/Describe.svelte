<script module lang="ts">
  /** What the user typed and pasted, kept while the page lives and stored nowhere (R-WEB-20). */
  export const describing = () => ({
    description: "", excerpt: undefined as import("./host").Excerpt | undefined, prompt: "", reply: "", outcome: "",
    refused: undefined as { refusals: { code?: string; rule?: string; line: number }[]; retry: string } | undefined,
  });
</script>

<script lang="ts">
  // "Describe what you need" (R-WEB-20): the description and sample, the disclosure, then the paste steps.
  import CopyPrompt from "./CopyPrompt.svelte";
  import Drafting from "./Drafting.svelte";
  import { fileText } from "./form";
  import { safe } from "./selection";
  import type { Drafted } from "./host";
  import type { From } from "./draft";

  export let memo: ReturnType<typeof describing>;
  export let drafts: ReturnType<typeof import("./host").host>["drafts"];
  export let started: number | undefined;
  export let start: (from: From) => Promise<Drafted | { status: "leaving" }>;

  $: bytes = new TextEncoder().encode(memo.prompt).length;
  // What a box can't show, named beside it. A carriage return before a newline is the excerpt's line end (R-DRAFT-18).
  $: unseen = [...new Set(Array.from(memo.excerpt?.text.replaceAll("\r\n", "\n") ?? "").map(safe).filter(c => c.length > 1
    && c.startsWith("\\")))];

  // An edit retires the prompt made from the earlier text, with its Copy button.
  function described(description: string) {
    memo = { ...memo, description, prompt: "", refused: undefined };
  }
  function shown(text: string) {
    memo = { ...memo, excerpt: { ...memo.excerpt!, text }, prompt: "", refused: undefined };
  }
  function remove() {
    memo = { ...memo, excerpt: undefined, prompt: "", refused: undefined, outcome: "Sample removed." };
  }
  async function sample(input: HTMLInputElement) {
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    let text: string;
    try { text = await fileText(file); }
    catch (error) {
      memo = { ...memo, outcome: (error as Error).message };
      return;
    }
    const result = await drafts.excerpt(text);
    memo = result.status === "done"
      ? { ...memo, excerpt: result.excerpt, prompt: "", refused: undefined, outcome: "Sample added." }
      : { ...memo, outcome: "message" in result ? result.message : "" };
  }
  async function make() {
    const { description, excerpt } = memo;
    memo = { ...memo, prompt: "", refused: undefined, outcome: "" };
    const result = await drafts.prompt({ description, ...(excerpt && { excerpt }) });
    // Typed over meanwhile: this prompt is of an earlier text.
    if (memo.description !== description || memo.excerpt !== excerpt) return;
    memo = result.status === "done" ? { ...memo, prompt: result.prompt, outcome: "The prompt is ready." }
      : { ...memo, outcome: "message" in result ? result.message : "" };
  }
  async function draft() {
    const { reply, excerpt } = memo;
    memo = { ...memo, refused: undefined, outcome: "" };
    const result = await start({ reply, ...(excerpt && { sample: excerpt.text }) });
    if (result.status === "done") memo = { ...memo, reply: "", outcome: "" };
    // The page asks its own question about the open project, and says nothing more here.
    else if (result.status === "leaving") return;
    else if ("refusals" in result) {
      memo = { ...memo, refused: result as NonNullable<typeof memo.refused>, outcome: "Velme refused the reply." };
    } else memo = { ...memo, outcome: result.message };
  }
</script>

<section class="describe" aria-labelledby="describe-title">
  <div class="trusted"><b>Velme</b>
    <h2 id="describe-title">Describe what you need</h2>
    <label>What should the program do?
      <textarea class="paste-box prose" rows="4" value={memo.description}
        on:input={e => described(e.currentTarget.value)}></textarea>
    </label>
    <div class="entry">
      <label class="file">Add a sample file (optional)<input type="file" on:change={e => sample(e.currentTarget)}></label>
    </div>
    {#if memo.excerpt}
      <label>Sample excerpt, which you can edit
        <textarea class="paste-box" rows="6" spellcheck="false" value={memo.excerpt.text}
          on:input={e => shown(e.currentTarget.value)}></textarea>
      </label>
      {#if unseen.length}<p>The excerpt holds characters that don't show: {unseen.join(" ")}. They are sent with it.</p>{/if}
      <p>{memo.excerpt.cut ? "The file goes on after this excerpt." : "This excerpt is the whole file."}</p>
      <div class="inline-actions"><button type="button" on:click={remove}>Remove the sample</button></div>
    {/if}
    <div class="inline-actions">
      <button type="button" class="primary" on:click={make}>Make the prompt</button>
    </div>
    <Drafting {started} outcome={memo.outcome} stop={drafts.stop} />
    {#if memo.prompt}
      <p>The prompt holds your description, {memo.excerpt ? "the sample excerpt above, " : ""}and fixed instructions from
        Velme. This page sends nothing: you paste the prompt into an assistant, whose own terms apply to it.</p>
      <dl class="disclosure">
        <dt>Data sent</dt><dd>description{memo.excerpt ? ", sample excerpt" : ""}, fixed instructions</dd>
        <dt>Prompt size</dt><dd>{bytes} B</dd>
      </dl>
      <ol class="paste-steps">
        <li>
          <strong>Copy prompt</strong>
          <CopyPrompt label="Copy prompt" text={memo.prompt} />
          <details class="request-view">
            <summary>Exact prompt text ({bytes} bytes)</summary>
            <pre role="region" aria-label="Exact prompt text" tabindex="0">{safe(memo.prompt)}</pre>
          </details>
        </li>
        <li>
          <strong>Paste into your assistant</strong>
          <p>Send the copied prompt to your assistant and copy its reply.</p>
        </li>
        <li>
          <strong>Paste the reply</strong>
          <label>Assistant reply
            <textarea class="paste-box" rows="6" spellcheck="false" value={memo.reply}
              on:input={e => memo = { ...memo, reply: e.currentTarget.value }}></textarea>
          </label>
          <div class="inline-actions">
            <button type="button" class="primary" disabled={!memo.reply.trim()} on:click={draft}>Make the draft</button>
          </div>
          {#if memo.refused}
            {#if memo.refused.refusals.some(refusal => refusal.rule === "no-program")}
              <p>The assistant may have declined. Its reason is in the chat.</p>
              <p>To ask again, send it this retry prompt.</p>
            {/if}
            <ul class="refusals">
              {#each memo.refused.refusals as { code, rule, line }}
                <li>Line {line}: {code ? "error " + code : "draft rule " + rule}</li>
              {/each}
            </ul>
            <CopyPrompt label="Copy retry prompt" text={memo.refused.retry} />
          {/if}
        </li>
      </ol>
    {/if}
  </div>
</section>
