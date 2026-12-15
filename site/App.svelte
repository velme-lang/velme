<script lang="ts">
  import { onMount, tick } from "svelte";
  import type { Controller } from "./controller";
  import { host, diagnosticsOf, successful, verifiedArtifacts } from "./host";
  import { operationOf, tabs, type Tab, type Problem, type Operation } from "./state";
  import { activate, cap, frame, fragment, gallery, inflate, payload, readProject, unzip, zip,
    type Card, type Project } from "./project";

  export let controller: Controller;
  export let asset: (path: string, cap: number) => Promise<ArrayBuffer>;
  export let sha256: (bytes: ArrayBuffer) => Promise<string>;
  const manifest = controller.manifest;
  const release: string = manifest.release_id;
  const { state, results, edit, stop, abandon, replace, admit, install } = host(controller, release);
  const { dispatch } = state;
  const mobile = matchMedia("(max-width: 767px)");
  let phone = mobile.matches;
  let cards: Card[] = [];
  let project: Project | undefined;
  let original: Project;
  let previous: Project | undefined;
  let undoTimer = 0;
  let first = true;
  let loading = false;
  let message = "";
  let notice = "";
  let link = "";
  let archive: Uint8Array<ArrayBuffer> | undefined;
  let dialog: HTMLDialogElement;
  let menu = "";
  let proceed: (() => void) | undefined;
  let editor: ReturnType<typeof import("./editor").create> | undefined;
  let holder: HTMLDivElement;
  let cursor = -1;
  let activation = 0;
  let accepted = "";
  const safe = (value: string) => value.replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/g,
    c => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"));
  const name = (path: string) => safe(path.split("/").at(-1)!);
  const title = (path: string) => name(path).replace(/\.velme$/, "").replaceAll("_", " ");
  const text = (value: unknown) => (JSON.stringify(value, null, 2) ?? "").replace(/[\u202a-\u202e\u2066-\u2069]/g,
    c => "\\u" + c.charCodeAt(0).toString(16));
  const empty: Project = { id: "untitled.velme", source: "language: velme/0.3\n\n", lock: 'version = 1\nlanguage = "0.3"\n', artifacts: [],
    goal: "Main", input: "{}" };

  $: visible = phone ? tabs : tabs.slice(1);
  $: panel = !phone && $state.panel === "Code" ? "Check" : $state.panel;
  $: operation = operationOf($state.active);
  $: checked = results.get($state.check);
  $: ran = results.get($state.run);
  $: preview = results.get($state.preview);
  $: problems = diagnosticsOf(checked?.report);
  $: previewProblems = diagnosticsOf(preview?.report);
  $: editor?.mark(problems);
  $: output = ran?.report.results[0];
  $: args = output?.trace?.goal.inputs.map(arg => text(arg.value)).join(", ") ?? "";
  $: lines = output?.result === undefined || !project ? [] :
    (project.goal + "(" + args + ") = " + text(output.result)).split("\n");
  $: diagnostics = diagnosticsOf(ran?.report);
  $: verified = ran && successful(ran.report);
  $: artifacts = verifiedArtifacts(verified ? output?.trace?.goal : undefined);
  $: stale = [...new Set([...problems, ...diagnostics, ...previewProblems].filter(d => /^VL07/.test(d.code))
    .map(d => d.message.match(/`([A-Za-z_]\w*)`/)?.[1]).filter(Boolean))];
  $: goals = project ? Array.from(project.source.matchAll(/^goal\s+(\w+)/gm), m => m[1]) : [];
  $: changed = !!project && (project.source !== original.source || project.lock !== original.lock);
  $: if (project && holder) {
    holder.style.setProperty("--size", $state.size + "px");
    holder.style.setProperty("--font", $state.font);
  }
  let area: HTMLElement;
  $: area?.style.setProperty("--split", $state.split + "%");

  async function attach() {
    editor?.destroy();
    editor = undefined;
    cursor = -1;
    const id = activation;
    const { create } = await import("./editor");
    await tick();
    if (id !== activation || !project) return;
    editor = create(holder, project.source, source => {
      if (!project) return;
      project = { ...project, source };
      cursor = -1;
      previous = undefined;
      edit(project, source !== original.source || project.lock !== original.lock, false);
    });
    editor.focus();
  }

  async function open(id: string, shared?: ReturnType<typeof readProject> | true, origin = $state.revision, hash = "", token = ++activation) {
    const generation = $state.generation;
    abandon();
    loading = true;
    message = "";
    try {
      const card = cards.find(item => item.source === id);
      if (!card && id !== empty.id) throw Error("Unknown project");
      const base = card ? await activate(card, asset, sha256) : empty;
      const incoming = shared && shared !== true ? shared : undefined;
      const next = incoming ? { ...base, source: incoming.source, lock: incoming.lock } : { ...base };
      const bytes = frame(next, release);
      function superseded() {
        if (token !== activation || generation !== $state.generation) return true;
        if (origin === $state.revision || !$state.modified) return false;
        guard(() => void open(id, shared, $state.revision, hash));
        return true;
      }
      if (superseded()) return;
      await replace(async () => {
        if (superseded()) return;
        const admitted = card && await admit(bytes);
        if (superseded()) return;
        // A fresh link may be an unfinished source draft. It can be edited and
        // diagnosed, but cannot replace an existing project or publish a frame.
        if (card && !admitted && (!incoming || project)) throw Error("project refused");
        install(next, admitted ? bytes : undefined);
        accepted = hash;
        history.replaceState(null, "", location.pathname + accepted);
        original = base;
        project = next;
        notice = incoming && incoming.release !== release ? "Shared from " + incoming.release + " · current " + release : "";
        dispatch({ kind: "open", shared: !!shared, hint: first });
        first = false;
        previous = undefined;
        await attach();
      });
    } catch {
      if (token === activation) message = "Cannot open this project. Check its release, files and size limits.";
    } finally {
      if (token === activation) loading = false;
    }
  }

  async function follow(hash: string) {
    const token = ++activation;
    const origin = $state.revision;
    const generation = $state.generation;
    abandon();
    loading = false;
    try {
      if (hash.startsWith("#gallery=")) await open(decodeURIComponent(hash.slice(9)), true, origin, hash, token);
      else if (hash.startsWith("#project=")) {
        const incoming = readProject(await inflate(hash.slice(9)));
        if (token !== activation || generation !== $state.generation) return;
        if (origin !== $state.revision && $state.modified) {
          guard(() => void open(incoming.id, incoming, $state.revision, hash));
          return;
        }
        await open(incoming.id, incoming, origin, hash, token);
      } else if (hash) throw Error("Unknown link");
      else await home(origin, token);
    } catch {
      if (token === activation) message = "Invalid project link.";
    }
  }

  async function home(origin = $state.revision, token = ++activation) {
    const generation = $state.generation;
    abandon();
    await replace(async () => {
      if (token !== activation || generation !== $state.generation) return;
      if (origin !== $state.revision && $state.modified) {
        guard(() => void home());
        return;
      }
      install();
      editor?.destroy();
      editor = undefined;
      project = undefined;
      message = "";
      loading = false;
      dispatch({ kind: "gallery" });
      accepted = "";
      history.replaceState(null, "", location.pathname);
    });
  }

  function show(label: string) {
    menu = label;
    if (!dialog.open) dialog.showModal();
  }
  function guard(action: () => void) {
    if (!$state.modified) return action();
    proceed = action;
    show("Leave project?");
  }
  function changedHash() {
    const hash = location.hash;
    history.replaceState(null, "", location.pathname + accepted);
    guard(() => void follow(hash));
  }

  onMount(() => {
    try { cards = gallery(manifest, controller.manifestText); }
    catch { message = "Invalid gallery manifest."; return; }
    if (location.hash) void follow(location.hash);
    const resize = () => phone = mobile.matches;
    mobile.addEventListener("change", resize);
    return () => mobile.removeEventListener("change", resize);
  });

  function reset(all: boolean, undo = false) {
    if (!project) return;
    dialog.close();
    clearTimeout(undoTimer);
    const before = project;
    project = undo ? previous! : all ? { ...original } : { ...project, source: original.source };
    previous = undo ? undefined : before;
    if (!undo) undoTimer = window.setTimeout(() => {
      previous = undefined;
      dispatch({ kind: "expire" });
    }, 10000);
    edit(project, project.source !== original.source || project.lock !== original.lock, !undo);
    void attach();
  }

  async function share() {
    if (!project) return;
    const revision = $state.revision;
    if (new TextEncoder().encode(project.source).length > 262144) {
      message = "Reduce the source to 256 KiB before sharing.";
      return;
    }
    const bytes = payload(project, release);
    if (bytes.length > cap) {
      message = "Reduce the project to 4 MiB before sharing or downloading.";
      return;
    }
    message = "";
    const suffix = !changed && project.id !== empty.id ? "#gallery=" + encodeURIComponent(project.id)
      : await fragment(bytes);
    if (revision !== $state.revision) return;
    archive = bytes;
    link = location.origin + location.pathname + suffix;
    show("Share");
  }
  function download() {
    if (!archive) return;
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([zip(archive)], { type: "application/zip" }));
    a.download = "velme-project.zip";
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  }
  async function importFile(file?: File) {
    if (!file) return;
    try {
      if (file.size > cap + 128) throw Error("Size");
      const incoming = readProject(unzip(new Uint8Array(await file.arrayBuffer())));
      dialog.close();
      guard(() => void open(incoming.id, incoming));
    } catch { dialog.close(); message = "Invalid project archive."; }
  }

  function action(op: Operation) {
    if (!project) return;
    if (operationOf($state.active) === op) void stop();
    else dispatch({ kind: "explicit", operation: op });
  }
  function select(tab: Tab) { dispatch({ kind: "select", panel: tab }); }
  async function jump(problem: Problem) {
    if (phone) select("Code");
    await tick();
    editor?.jump(problem);
  }
  function keys(e: KeyboardEvent) {
    if (!project || dialog.open) return;
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") action(e.shiftKey ? "Check" : "Run");
    else if (e.key === "F8" && problems.length) {
      cursor = (cursor < 0 && e.shiftKey ? problems.length - 1 :
        (cursor + (e.shiftKey ? -1 : 1) + problems.length) % problems.length);
      void jump(problems[cursor]);
    } else if (e.key === "Escape" && $state.active && (e.target as HTMLElement).closest(".results")) void stop();
    else return;
    e.preventDefault();
    e.stopPropagation();
  }
  function tabKey(e: KeyboardEvent) {
    const index = visible.indexOf(panel);
    const next = e.key === "Home" ? 0 : e.key === "End" ? visible.length - 1 :
      e.key === "ArrowLeft" ? (index + visible.length - 1) % visible.length :
      e.key === "ArrowRight" ? (index + 1) % visible.length : -1;
    if (next < 0) return;
    e.preventDefault();
    select(visible[next]);
    document.getElementById("tab-" + visible[next])?.focus();
  }
  function settings(theme = $state.theme, font = $state.font, size = $state.size) {
    dispatch({ kind: "settings", theme, font, size });
  }
</script>

<svelte:window on:keydown|capture={keys} on:hashchange={changedHash}
  on:beforeunload={e => { if ($state.modified) { e.preventDefault(); e.returnValue = true; } }} />

<div class="shell" data-theme={$state.theme}>
  <header>
    <strong>Velme</strong>
    {#if project}
      <button class="link" on:click={() => guard(() => void home())}>Gallery</button>
      <span class="title">{title(project.id)}{$state.modified ? " • modified" : ""}</span>
      <button class="desktop" on:click={() => action("Check")}>{operation === "Check" ? "Cancel" : "Check"}</button>
      <button class="primary" on:click={() => action("Run")}>{operation === "Run" ? "Cancel" : "Run"}</button>
      <button class="desktop" disabled aria-label="Build arrives in a later release" title="Build arrives in a later release">Build</button>
      <button class="desktop" on:click={share}>Share</button>
      <button class="desktop" on:click={() => show("Reset")}>Reset</button>
      <button class="desktop" on:click={() => show("Settings")}>Settings</button>
      <button class="desktop" aria-label="Shortcuts" on:click={() => show("Shortcuts")}>?</button>
      <button class="mobile" aria-label="More" on:click={() => show("More")}>•••</button>
    {:else}
      <span>Playground</span>
    {/if}
  </header>
  {#if message}<p class="notice">{message}</p>{/if}
  {#if !project}
    <main class="gallery">
      <h1>Open an example</h1>
      <p>Choose a locked project to run and edit in your browser.</p>
      {#each cards as card}
        <button class="card" disabled={loading} on:click={() => open(card.source)}>
          <strong>{title(card.source)}</strong>
          <span>Follow a number through two goal calls.</span>
          <code>{name(card.source)}</code>
          <span>Check · Run · Trace · Lock · Preview</span>
        </button>
      {/each}
      <div class="actions">
        <button disabled={loading} on:click={() => open(empty.id)}>Start empty</button>
        <label>Import .zip <input type="file" accept=".zip" on:change={e => importFile(e.currentTarget.files?.[0])}></label>
      </div>
    </main>
  {:else}
    {#if $state.shared}<div class="notice">Untrusted project · Check before running. {notice}</div>{/if}
    {#if $state.hint}
      <aside class="hint"><strong>Three steps</strong> 1. Run to see the answer. 2. Edit the code. 3. Watch Check update.
        <button on:click={() => dispatch({ kind: "dismiss" })}>Got it</button></aside>
    {/if}
    <main class="workspace" bind:this={area}>
      <div class="code" hidden={phone && panel !== "Code"} role={phone ? "tabpanel" : "region"}
        aria-label="Code" id="code">
        <div class="files"><span>{name(project.id)}{phone && $state.modified ? " • modified" : ""}</span></div>
        <div class="editor" bind:this={holder}></div>
      </div>
      <input class="divider desktop" type="range" aria-label="Editor width" min="30" max="70" value={$state.split}
        on:input={e => dispatch({ kind: "split", split: e.currentTarget.valueAsNumber })}
        on:pointerdown={e => {
          e.preventDefault();
          e.currentTarget.focus();
          e.currentTarget.setPointerCapture(e.pointerId);
        }}
        on:pointermove={e => { if (e.currentTarget.hasPointerCapture(e.pointerId)) dispatch({ kind: "split", split: e.clientX / area.clientWidth * 100 }); }}>
      <div class="results">
        <div tabindex="-1" role="tablist" aria-label="Playground panels" on:keydown={tabKey}>
          {#each visible as tab}
            <button id={"tab-" + tab} role="tab" aria-selected={panel === tab}
              aria-controls={tab === "Code" ? "code" : "panel"} tabindex={panel === tab ? 0 : -1}
              on:click={() => select(tab)}>{tab}</button>
          {/each}
        </div>
        <div tabindex="0" id="panel" role="tabpanel" aria-labelledby={"tab-" + panel} hidden={panel === "Code"}>
          {#if panel === "Check"}
            <button class="mobile" on:click={() => action("Check")}>{operation === "Check" ? "Cancel" : "Check"}</button>
            <div class="trusted"><b>Velme</b>
              {#if checked}
                <h2>{problems.length || checked.report.status !== "ok" ? "Problems found" : "No problems"}</h2>
                <p>Checked revision {checked.revision} at {checked.time} · {checked.duration} ms</p>
                {#each problems as p}
                  <button class="row" on:click={() => jump(p)}>{p.code} · {p.severity} · {p.file}:{p.span?.line}:{p.span?.column}
                    <br>{safe(p.message)}</button>
                {/each}
              {:else}<p>{$state.active?.kind === "Check" ? "Checking…" : "Check this revision to see problems."}</p>{/if}
            </div>
          {:else if panel === "Run"}
            <div class="trusted"><b>Velme</b>
              {#if stale.length}
                <h2>Needs build</h2><p>{stale.join(", ")} changed since the last build.</p>
                <button disabled>Build {stale.length} {stale.length === 1 ? "goal" : "goals"}</button>
                <p>Build arrives in a later release.</p>
              {:else}<h2>{ran ? verified ? "Run finished" : "Run refused" : "Run this revision"}</h2>{/if}
              {#if ran}<p>Ran revision {ran.revision} at {ran.time} · {ran.duration} ms</p>{/if}
              {#each diagnostics as p}<button class="row" on:click={() => jump(p)}>{p.code} · {p.severity} · {p.file}:{p.span?.line}:{p.span?.column} {safe(p.message)}</button>{/each}
            </div>
            {#if lines.length}
              <h2>Output</h2><pre id="output">{lines.slice(0, 200).join("\n")}</pre>
              {#if lines.length > 200}<p>{lines.length - 200} lines hidden</p>{/if}
            {/if}
          {:else if panel === "Trace"}
            <div class="trusted"><b>Velme</b><h2>{output?.trace ? "Recorded calls" : "Run to record a trace"}</h2>
              {#each output?.trace?.goal.calls ?? [] as call}
                <details><summary>{call.goal}({call.args.map(arg => text(arg.value)).join(", ")})</summary><pre>{text(call)}</pre></details>
              {/each}
            </div>
          {:else if panel === "Lock"}
            <div class="trusted"><b>Velme</b><h2>Project lock</h2>
              {#each goals as goal}
                <details><summary>{goal} · {stale.includes(goal) ? "needs build" : artifacts.has(goal) ? "locked" : "not verified"}</summary>
                  {#if artifacts.has(goal)}<pre>Verified artifact {artifacts.get(goal)}</pre>
                  {:else}<p>Not verified</p>{/if}</details>
              {/each}
              <p>Build arrives in a later release.</p>
            </div>
            {#if project.lock !== original.lock}<h2>Unverified lock text</h2><pre>{safe(project.lock)}</pre>{/if}
          {:else if panel === "Preview"}
            <div class="trusted"><b>Velme</b><h2>Nothing was sent</h2>
              <button on:click={() => action("Preview")}>{operation === "Preview" ? "Cancel" : "Preview requests"}</button>
            </div>
            {#if preview}
              {#if !successful(preview.report)}<h2>Preview refused</h2>{/if}
              {#each previewProblems as p}
                <button class="row" on:click={() => jump(p)}>{p.code} · {p.severity} · {p.file}:{p.span?.line}:{p.span?.column} {safe(p.message)}</button>
              {/each}
              {#if successful(preview.report)}<pre>{text(preview.report.results[0]?.outbound_preview)}</pre>{/if}
            {/if}
          {/if}
        </div>
      </div>
    </main>
  {/if}
  <footer>
    <span role="status">{$state.status}{loading ? " · Opening…" : ""}</span>
    {#if $state.active}<span>{$state.elapsed} s {$state.elapsed >= 20 ? " · " + Math.max(0, 30 - $state.elapsed) + " s remaining" : ""}</span>{/if}
    {#if project}<span>Revision {$state.revision}</span>{/if}
    {#if $state.undo}<button on:click={() => reset(false, true)}>Undo reset</button>{/if}
    <span class="release" title={release}>Release {release.slice(0, 10)}</span>
  </footer>
  <dialog bind:this={dialog} aria-labelledby="dialog-title">
    <h2 id="dialog-title">{menu}</h2>
    {#if menu === "More"}
      <button on:click={() => { dialog.close(); action("Check"); }}>{operation === "Check" ? "Cancel" : "Check"}</button>
      <button on:click={share}>Share</button><button on:click={() => show("Reset")}>Reset</button>
      <button on:click={() => show("Settings")}>Settings</button><button on:click={() => show("Shortcuts")}>Shortcuts</button>
      <button disabled>Build arrives in a later release</button>
    {:else if menu === "Reset"}
      <button on:click={() => reset(false)}>Reset this file</button>
      <button on:click={() => reset(true)}>Reset project to the gallery original</button>
    {:else if menu === "Settings"}
      <label>Theme <select value={$state.theme} on:change={e => settings(e.currentTarget.value)}>
        <option>system</option><option>light</option><option>dark</option></select></label>
      <label>Font <select value={$state.font} on:change={e => settings(undefined, e.currentTarget.value)}>
        <option>monospace</option><option>Menlo</option><option>Courier</option></select></label>
      <label>Font size <select value={$state.size} on:change={e => settings(undefined, undefined, +e.currentTarget.value)}>
        {#each [16, 18, 20, 24] as size}<option value={size}>{size}</option>{/each}</select></label>
    {:else if menu === "Shortcuts"}
      <p>Ctrl or Cmd + Enter runs. Add Shift to check.</p>
      <p>F8 goes to the next problem. Shift + F8 goes back.</p>
      <p>Escape cancels in results. Escape then Tab leaves the editor.</p>
    {:else if menu === "Share"}
      <p>The link puts your program in browser history and anywhere you paste it.</p>
      <label>Project link <input readonly value={link}></label>
      {#if link.length > 8192}<p>Above 8 KiB, chat apps may truncate this link.</p>{/if}
      <button on:click={async e => {
        const button = e.currentTarget;
        try { await navigator.clipboard.writeText(link); button.textContent = "Copied"; }
        catch { button.textContent = "Select the link and copy it manually"; }
      }}>Copy link</button>
      <button on:click={download}>Download project (.zip)</button>
      <label>Import .zip <input type="file" accept=".zip" on:change={e => importFile(e.currentTarget.files?.[0])}></label>
    {:else if menu === "Leave project?"}
      <p>Leaving discards your unsaved changes.</p>
      <button on:click={() => { dialog.close(); proceed?.(); }}>Discard changes</button>
    {/if}
    <button class="primary" on:click={() => dialog.close()}>{menu === "Leave project?" ? "Stay" : "Close"}</button>
  </dialog>
</div>
