<script lang="ts">
  import { onMount, tick } from "svelte";
  import type { Controller, FailedCheck } from "./controller";
  import { initial, type Change, type Settings } from "./shell";
  import { host, type Drafted, sourceBase, demoLinks, demoProject, previewSupported, previewUnsupported, successful, verifiedArtifacts } from "./host";
  import type { DemoSpec } from "./stage1";
  // D-309: the demo pane and Stage 1 binding are bundled into the integrity-checked controller; only the editor loads
  // lazily (Q-52).
  import DemoPane from "./Demo.svelte";
  import Form from "./Form.svelte";
  import CopyPrompt from "./CopyPrompt.svelte";
  import Describe, { describing } from "./Describe.svelte";
  import DraftView from "./Draft.svelte";
  import Drafting from "./Drafting.svelte";
  import AppView from "./AppView.svelte";
  import Failed from "./Failed.svelte";
  import Questions from "./Questions.svelte";
  import { ready, stage } from "./appview";
  import { example, runGoal, stateOf, valuesForm, nameOf, weakWords, type Added, type Draft, type Editing, type From } from "./draft";
  import { firstField } from "./form";
  import { found, none, wanted } from "./questions";
  import { operationOf, tabs, visiblePanel, type Tab, type Operation } from "./state";
  import { announce, isPlaced, safe, step, type List, type PlacedRow, type Row } from "./selection";
  import { activate, appRefusal, archiveCap, inputError, nameError, cap, frame, fragment, gallery, inflate, own, payload,
    readProject, unzip, zip, type Card, type Project } from "./project";

  export let controller: Controller;
  export let asset: (path: string, cap: number, signal?: AbortSignal) => Promise<ArrayBuffer>;
  export let sha256: (bytes: ArrayBuffer) => Promise<string>;
  declare const __RELEASE_TAG__: string;
  const manifest = controller.manifest;
  const release: string = manifest.release_id;
  const tuples = controller.enabledTuples;
  let selectedTupleId = tuples[0]?.id ?? "";
  let hasKey = controller.hasKey;
  let keyDraft = "";
  let keyError = "";
  const {
    state, results, find, disclosure, pastePrompt, pasteError, buildFeedback, lockMarks, builtArtifacts, testedArtifacts,
    demoView, loadDemos, startDemo, stopDemo, actDemo, restartDemo,
    editInput, edit, stop, startBuild, startPaste, switchToPaste, approveBuild, submitPasteReply, revertLock, abandon, replace, admit, install,
    drafts, resetDraft, questions, built,
  } = host(controller, release, updated => {
    project = updated;
    if (menu === "Build" && dialog?.open) dialog.close();
  }, () => shown(true) === "Code", (source, goal) => {
    if (!project) return;
    project = { ...project, source, goal };
    previous = undefined;
    edit(project, modified(project, original), false);
    editor?.replace(source);
  }, () => {
    // The reducer has required Lock by now, and this later choice wins (D-366).
    draftView = false;
    select("Run");
    // The dialog or panel the build was started from may be gone with the focus.
    void tick().then(() => { if (document.activeElement === document.body) document.getElementById("tab-Run")?.focus(); });
    void seekQuestions();
  });
  const { draft: drafted, started: draftingSince } = drafts;
  // Whether an open draft's cards are shown in place of the tabs and pane, and what was typed to ask for one.
  let draftView = true;
  // Which draft was opened: its cards start afresh with it.
  let opening = 0;
  // The open changes of a draft's examples, and how its last build ended if the Worker reported nothing of it.
  let unsaved: Record<string, Editing> = {};
  // What the last step said there, and a false check brought from a paste build that was ended for it (R-WEB-22).
  let told = "";
  let view: DraftView | undefined;
  let broken: { at: string; failed: FailedCheck } | undefined;
  // The questions after a verified build, and whether the build that runs only adds answers the program already gave.
  let asking = none;
  let asked = "";
  let saving = false;
  let answering = false;
  let building = false;
  let stopped = { status: "", at: "" };
  let memo = describing();
  let demos: DemoSpec[] = [];
  let demoActive: DemoSpec | undefined;
  // An app link's page instead of the workspace (R-WEB-18), and whether its link is of another release.
  let appView = false;
  let movedRelease = false;
  let runView: "form" | "json" = "form";
  // The last check report of a revision. A Run's own preflight clears the current one, and the form stays.
  let latest: { at: string; report: NonNullable<typeof checked>["report"] } | undefined;
  let pasteReply = "";
  let replyBox: HTMLTextAreaElement | undefined;
  let lastExchange = "";
  $: if (($pastePrompt?.exchange ?? "") !== lastExchange) {
    lastExchange = $pastePrompt?.exchange ?? "";
    pasteReply = "";
  }
  const { dispatch } = state;
  const mobile = matchMedia("(max-width: 767px)");
  let phone = mobile.matches;
  let cards: Card[] = [];
  let project: Project | undefined;
  let original: Project;
  // Whether this release's gallery has the project, and whether its files came in a link or an import (R-WEB-14).
  let listed = false;
  let foreign = false;
  let previous: Project | undefined;
  let undoTimer = 0;
  let first = true;
  let loading = false;
  let message = "";
  let notice = "";
  let link = "";
  let appLink = "";
  // What the open Share dialog was made from.
  let offered: { project: Project; refused: string } | undefined;
  let copied: { url: string; said: string } | undefined;
  let archive: Uint8Array<ArrayBuffer> | undefined;
  let dialog: HTMLDialogElement;
  let menu = "";
  let proceed: (() => void) | undefined;
  let editor: ReturnType<typeof import("./editor").create> | undefined;
  let holder: HTMLDivElement;
  // The row the editor last went to, where F8 continues from, the row a held F8 is showing before it is submitted, and
  // the row the status line says (D-368).
  let reached = "";
  let rowHeld = "";
  let spoken = "";
  // The latest submitted row, shown until its submission settles, and every one still waiting. A retired row shows nothing.
  type RowAction = { row: string };
  let rowAction: RowAction | undefined;
  let rowsWaiting: RowAction[] = [];
  let activation = 0;
  let attachment = 0;
  let accepted = "";
  const name = (path: string) => safe(path.split("/").at(-1)!);
  const title = (path: string) => name(path).replace(/\.velme$/, "").replaceAll("_", " ");
  const text = (value: unknown) => safe(JSON.stringify(value, null, 2) ?? "");
  const emptyLock = (language: string) => `version = 1\nlanguage = "${language}"\n`;
  const empty: Project = { id: "untitled.velme", source: "language: velme/0.3\n\n", lock: emptyLock("0.3"), artifacts: [],
    goal: "Main", input: "{}" };
  const draftId = "draft.velme";

  $: visible = phone ? tabs : tabs.slice(1);
  // The latest tab action, shown at once and dropped when its submission settles (R-WEB-04, D-366).
  type Selection = { tab: Tab; requirement: string };
  let selection: Selection | undefined;
  let waiting: Selection[] = [];
  let tabHeld = "";
  // A newer host requirement drops the preview in the same dispatch. An uncommitted tab is never read to authorize work.
  function shown(phone: boolean, preview = selection, { selected, required, requirement } = $state) {
    return preview?.requirement === requirement ? visiblePanel(preview.tab, undefined, phone) : visiblePanel(selected, required, phone);
  }
  $: panel = shown(phone, selection, $state);
  $: pasting = $state.active?.kind === "Build" && $state.active.mode === "paste";
  // The paste panel wins over a draft's cards.
  $: drafting = !!$drafted && draftView && !pasting;
  // Neither paste consent nor the cards share a phone screen with Code, so a diagnostic has nowhere to jump to (R-WEB-04).
  $: consent = phone && (pasting || drafting);
  $: watchBuild($state);
  function watchBuild({ active, queuedExplicit, status, epoch, revision }: typeof $state) {
    const now = active?.kind === "Build" || queuedExplicit?.kind === "Build";
    if (now) {
      stopped = { status: "", at: epoch + ":" + revision };
      told = "";
    }
    else if (building) {
      stopped = { status, at: epoch + ":" + revision };
      saving = false;
    }
    building = now;
  }
  // A change of an item the user rejected is dropped with it.
  $: if ($drafted) {
    const gone = Object.keys(unsaved).filter(id => $drafted!.decided[id] === "rejected");
    if (gone.length) unsaved = Object.fromEntries(Object.entries(unsaved).filter(([id]) => !gone.includes(id)));
  }
  // A cancelled build reports nothing, and Stage 0's status is all there is of it.
  $: ended = [$buildFeedback?.status ?? (stopped.at === at ? stopped.status : "")]
    .find(status => status !== "Build finished") ?? "";
  // The draft while its cards still say what the source is.
  $: unedited = $drafted?.source === project?.source ? $drafted : undefined;
  $: failed = $buildFeedback?.failed ?? (broken?.at === at ? [broken.failed] : []);
  $: weak = ($built?.weak ?? []).flatMap(({ goal, check }) => {
    const said = weakWords(check, goal, project!.source, unedited);
    return said ? [{ goal, ...said }] : [];
  });
  // What a step said goes with the cards it was about.
  $: if (!draftView) told = "";
  $: if (pasting) void focusPaste();
  // A tab action keeps its own focus. Any other move comes from the host or from a selection that failed.
  $: if (!pasting) keepPanelFocus(panel, selection?.requirement !== $state.requirement);

  // R-WEB-15: capture focus before Svelte removes the old pane. A diagnostic jump may focus the editor itself.
  async function keepPanelFocus(tab: Tab, moved: boolean) {
    const focused = document.activeElement;
    if (!focused?.closest(moved ? "#panel, #code, .paste-panel" : ".paste-panel") ||
        document.getElementById("tab-" + tab)?.getAttribute("aria-selected") === "true") return;
    await tick();
    if (focused.isConnected && !focused.closest("[hidden]")) return;
    if (document.activeElement === document.body || document.activeElement === focused) {
      document.getElementById("tab-" + tab)?.focus();
    }
  }

  // What started the paste build is gone, and the focus with it.
  async function focusPaste() {
    await tick();
    if (document.activeElement === document.body) document.getElementById("paste-title")?.focus();
  }

  // Up to three questions for a draft and its corrections, about the program just built (R-WEB-22).
  let questioned: { source: string; pins: typeof $builtArtifacts } | undefined;
  async function seekQuestions() {
    const about = $built;
    // The run goal is the draft's main goal once that is confirmed. Before that there is no answer of it to ask about.
    const open = () => $drafted?.source === project?.source && stateOf($drafted!, $drafted!.root) === "confirmed" ? $drafted : undefined;
    const pins = $builtArtifacts;
    const prior = questioned;
    if (asking.left.length && about && open() && prior && prior.source === project?.source && prior.pins.size === pins.size &&
        Array.from(pins).every(([goal, hash]) => prior.pins.get(goal) === hash)) return;
    questioned = undefined;
    asking = found(asking, []);
    asked = "";
    if (!about || !open() || !wanted(asking)) return;
    questioned = { source: project!.source, pins };
    const left = await questions(wanted(asking), asking.asked);
    // A step that left the source as it is made another draft, and the questions are still about this build.
    const draft = open();
    if ($built !== about || !draft) return;
    asking = found(asking, (left ?? []).filter(question => {
      const run = example(draft, { goal: nameOf(draft, draft.root), ...question });
      return run && valuesForm(draft, run);
    }));
    const { length } = asking.left;
    asked = !left ? "Velme didn't get to look for questions about this program." :
      length ? "Velme has " + (length === 1 ? "a question" : length + " questions") + " about your program." : "";
  }

  // The answers become examples of the draft, and the build follows. Until it is verified the draft view has what
  // comes of it.
  async function rebuild(added: Added[], event: MouseEvent, corrected: boolean): Promise<Drafted> {
    // Adding them outlasts the click, so its grant is minted now (D-310).
    const grant = controller.grant(event);
    const report = latest?.at === at ? latest.report : undefined;
    const result = await drafts.add(added);
    if (result.status !== "done") return result;
    // The build comes before the new source's own check. An example changes no signature, so the form stays.
    if (report) latest = { at: $state.epoch + ":" + $state.revision, report };
    questioned = undefined;
    asking = { ...none, asked: [...asking.asked, ...corrected ? [asking.left[0].inputs] : []] };
    asked = told = "";
    draftView = true;
    if ($drafted!.diagnostics.some(({ severity }) => severity === "error")) {
      told = "An answer doesn't agree with the rest of the program. Its card says why.";
      return result;
    }
    saving = !corrected;
    if (hasKey && selectedTuple) openBuild();
    else startPaste(undefined, grant);
    return result;
  }

  // Both ways out of a false check end the paste build and go on in the draft view.
  async function leavePaste() {
    stop();
    draftView = true;
    told = "";
    await tick();
  }
  function answerFailed(check: FailedCheck, editing: Editing | undefined) {
    broken = { at, failed: check };
    if (editing) unsaved = { ...unsaved, [JSON.stringify(check)]: editing };
    void leavePaste().then(() => document.querySelector<HTMLElement>(".failed " + firstField)?.focus());
  }

  async function verifyReply(event: MouseEvent) {
    if ($state.active?.phase !== "paste_awaiting" || !pasteReply.trim()) return;
    // Disabling the focused button can leave focus on the body until the Worker replies.
    const focused = document.activeElement === event.currentTarget;
    await submitPasteReply(pasteReply);
    await tick();
    if (!focused || document.activeElement !== document.body) return;
    if (pasting) replyBox?.focus();
    else document.getElementById("tab-" + panel)?.focus();
  }

  $: operation = operationOf($state.active);
  $: selectedTuple = tuples.find(t => t.id === selectedTupleId) ?? tuples[0];
  $: checked = results.get($state.check);
  $: ran = results.get($state.run);
  $: preview = results.get($state.preview);
  $: at = $state.epoch + ":" + $state.revision;
  $: if (checked?.revision === $state.revision) latest = { at, report: checked.report };
  // A build or a revert drops the check, so an app link never rests on an earlier lock (R-WEB-18).
  $: current = checked?.revision === $state.revision ? checked.report : undefined;
  // The last check of this revision, which a form and an app keep while a Run's preflight has cleared the current one.
  $: formed = latest?.at === at ? latest.report : undefined;
  $: app = appView && project ? stage(project.goal, formed,
    $state.active?.kind === "Check" || !!$state.pendingCheck, movedRelease) : undefined;
  // The status line of a run: its preflight's failure says "Check".
  $: outcome = operation === "Run" ? "Running…" :
    $state.status.startsWith("Run") || !current && $state.status.startsWith("Check ") && app?.report ? $state.status : "";
  $: refused = project ? appRefusal(project.goal, current) : "";
  $: if (offered && menu === "Share" && dialog.open && (offered.project !== project || offered.refused !== refused)) void share(true);
  // One array per Run result, not one per state change.
  let refusedRun: typeof ran;
  let runProblems: Row["problem"][] = [];
  $: if (ran !== refusedRun) {
    refusedRun = ran;
    runProblems = ran?.rows.map(row => row.problem) ?? [];
  }
  $: rows = { check: checked?.rows ?? [], run: ran?.rows ?? [], preview: preview?.rows ?? [], build: $buildFeedback?.rows ?? [] } as
    Record<List, Row[]>;
  $: marked = rows.check.filter(isPlaced);
  $: editor?.mark(marked);
  $: picked = find(rowHeld, $state) ?? find(rowAction?.row ?? $state.row, $state);
  $: pickedRow = picked && rows[picked.list].find(row => row.selector === picked.selector);
  // Said once per click or key release (R-WEB-15). A row that comes back after a hold selected nothing is not said again.
  // The region is not atomic, so a shell notice beside it isn't either.
  $: problemStatus = pickedRow && picked!.selector === spoken ? announce(picked!, pickedRow.problem.message) : "";
  $: if (panel) void reveal();
  $: keepRowFocus($state);
  $: output = ran?.report.results[0];
  $: args = output?.trace?.goal.inputs.map(arg => text(arg.value)).join(", ") ?? "";
  $: lines = output?.result === undefined || !project ? [] :
    (project.goal + "(" + args + ") = " + text(output.result)).split("\n");
  $: verified = ran && successful(ran.report);
  $: artifacts = verifiedArtifacts(verified ? output?.trace?.goal : undefined);
  $: stale = [...new Set([...rows.check, ...rows.run, ...rows.preview].filter(({ problem }) => /^VL07/.test(problem.code))
    .map(({ problem }) => problem.message.match(/`([A-Za-z_]\w*)`/)?.[1]).filter(Boolean))];
  $: goals = project ? Array.from(project.source.matchAll(/^goal\s+(\w+)/gm), m => m[1]) : [];
  // A draft would be lost with its project, so it asks before leaving as an edit does (R-WEB-19).
  function modified(current: Project, base: Project) {
    return !!$drafted || current.source !== base.source || current.lock !== base.lock || current.input !== base.input;
  }
  $: activeDeadline = $state.active?.kind === "Build" ? $state.buildDeadline : 30;
  $: showTimer = !!$state.active && ($state.active.kind !== "Build" || $state.active.phase === "in_flight");
  $: if (project && holder) {
    holder.style.setProperty("--size", preferences.size + "px");
    holder.style.setProperty("--font", preferences.font);
  }
  let area: HTMLElement;
  let splitPreview: number | undefined;
  let pointer: number | undefined;
  let key = "";
  let pending = 0;
  let gestureEpoch = 0;
  let startWidth = 55;
  $: width = splitPreview ?? $state.split;
  $: area?.style.setProperty("--split", width + "%");

  function abandonSplit() {
    gestureEpoch++;
    pending = 0;
    pointer = splitPreview = undefined;
    key = "";
  }

  function abandonGestures() {
    abandonSplit();
    selection = undefined;
    waiting = [];
    tabHeld = "";
    rowHeld = "";
    rowAction = undefined;
    rowsWaiting = [];
  }

  async function finishSplit() {
    if (pointer === undefined && !key) return;
    pointer = undefined;
    key = "";
    if (splitPreview === undefined || splitPreview === startWidth) {
      if (!pending) splitPreview = undefined;
      return;
    }
    const epoch = gestureEpoch;
    pending++;
    await controller.shell!.layout.submit(splitPreview);
    if (epoch !== gestureEpoch) return;
    pending--;
    if (!pending && pointer === undefined && !key) splitPreview = undefined;
  }

  function finishPointer(e: PointerEvent) {
    if (pointer === e.pointerId) void finishSplit();
  }

  function lockArtifact(goal: string) {
    return artifacts.get(goal) ?? $builtArtifacts.get(goal);
  }

  // A link's hashes prove that its files belong together, not that a goal passes its examples (D-46). A build here does.
  function lockedText(goal: string) {
    const artifact = lockArtifact(goal);
    return !artifact ? "" : foreign && !$testedArtifacts.has(goal + " " + artifact)
      ? "Built version " + artifact + "\nNot tested in this browser." : "Verified artifact " + artifact;
  }

  function lockStatus(goal: string) {
    if (stale.includes(goal)) return "needs build";
    if (lockArtifact(goal)) {
      const mark = $lockMarks.get(goal);
      return mark ? "locked · " + mark : "locked";
    }
    return "not verified";
  }

  async function attach(focus: "open" | "reset" | "undo" = "open") {
    editor?.destroy();
    editor = undefined;
    const id = activation;
    const pending = ++attachment;
    const { create } = await import("./editor");
    await tick();
    if (id !== activation || pending !== attachment || !project) return;
    editor = create(holder, project.source, source => {
      if (!project) return;
      project = { ...project, source };
      previous = undefined;
      edit(project, modified(project, original), false);
    });
    if (focus === "reset" || document.activeElement !== document.body) return;
    if (focus === "undo" && phone && panel !== "Code") document.getElementById("tab-" + panel)?.focus();
    else editor.focus();
  }

  // An assistant's reply becomes a project of its own, whose source grows as its parts are confirmed (R-WEB-19). A
  // refused reply changes nothing.
  async function startDraft(from: From): Promise<Drafted | { status: "leaving" }> {
    const token = activation;
    const read = await drafts.read(from);
    if (read.status !== "done") return read;
    const stale = { status: "stale", message: "The project changed, so this step was dropped." } as const;
    if (token !== activation) return stale;
    const begun = () => open(draftId, undefined, project, "", undefined, read.draft);
    if ($state.modified) {
      // The draft opens if the user leaves the current project, and is dropped if they stay.
      guard(() => { if (token === activation) void begun(); });
      return { status: "leaving" };
    }
    await begun();
    return $drafted === read.draft ? { status: "done" } : stale;
  }

  // "Show results" and "Back to the draft" (R-WEB-20). The button goes with its view, so the focus moves on.
  async function showResults() {
    draftView = false;
    await tick();
    document.getElementById("tab-" + panel)?.focus();
  }
  async function keepProgram() {
    if (!project) return;
    drafts.keep();
    unsaved = {};
    questioned = undefined;
    asking = none;
    asked = "";
    // A source that is as it was opened is no unsaved work any more.
    if (!modified(project, original)) editInput(project, false);
    await tick();
    document.getElementById("tab-" + panel)?.focus();
  }

  async function open(id: string, shared?: ReturnType<typeof readProject> | true, origin = project, hash = "", token = ++activation,
    begun?: Draft) {
    const { epoch, generation } = $state;
    abandon();
    loading = true;
    message = "";
    try {
      const card = cards.find(item => item.source === id);
      const demo = card || begun ? undefined : (await loadDemos()).find(item => demoProject(item).id === id);
      const incoming = shared && shared !== true ? shared : undefined;
      const linkedApp = !!incoming && hash.startsWith("#app=");
      if (!card && !demo && !incoming && !begun && id !== empty.id) throw Error("Unknown project");
      const base = card ? await activate(card, asset, sha256) : demo ? demoProject(demo) : incoming ? own(incoming) :
        begun ? { ...empty, id, source: begun.source, lock: emptyLock("0.4"), goal: runGoal(begun) } : empty;
      const next = incoming ? { ...base, source: incoming.source, lock: incoming.lock, artifacts: incoming.artifacts ?? base.artifacts,
        input: incoming.input ?? base.input, goal: incoming.goal ?? base.goal } : { ...base };
      const bytes = frame({ ...next, input: incoming ? "" : base.input }, release);
      function superseded() {
        if (token !== activation || epoch !== $state.epoch || generation !== $state.generation) return true;
        if (origin === project || !$state.modified) return false;
        guard(() => void open(id, shared, project, hash, undefined, begun));
        return true;
      }
      if (superseded()) return;
      await replace(async () => {
        if (superseded()) return;
        // An app link whose admission stops is not admitted, and the app's own check says what follows (R-WEB-18).
        const admitted = (card || demo || incoming) && await admit(bytes, !!incoming).catch(error => {
          if (linkedApp) return false;
          throw error;
        });
        if (superseded()) return;
        // A fresh link may be an unfinished source draft. It can be edited and
        // diagnosed, but cannot replace an existing project or publish a frame.
        // An app link always opens, to its refusal (R-WEB-18).
        if ((card || demo || incoming) && !admitted && !linkedApp && (!incoming || project)) throw Error("project refused");
        stopDemo();
        demoActive = undefined;
        install(next, admitted ? bytes : undefined, begun);
        accepted = hash;
        history.replaceState(null, "", location.pathname + accepted);
        original = base;
        project = next;
        appView = linkedApp;
        movedRelease = !!incoming && incoming.release !== release;
        listed = !!(card || demo);
        foreign = !!incoming;
        notice = incoming && incoming.release !== release ? "Shared from " + incoming.release + " · current " + release : "";
        // D-379: a gallery card the user picked gets one check, so the form shows, and so does an app link (R-WEB-18).
        // Any other link or an import gets none.
        dispatch({ kind: "open", shared: !!shared, hint: first, check: linkedApp || !shared && !!(card || demo) });
        if (begun) {
          dispatch({ kind: "input", modified: true });
          draftView = true;
          opening++;
          unsaved = {};
          questioned = undefined;
          asking = none;
          asked = told = "";
        }
        runView = "form";
        // The live preview runs this release's code, never a link's.
        if (demo && !incoming) {
          demoActive = demo;
          void startDemo(demo).catch(() => { message = "The live preview could not start. Open the example again to retry."; });
          dispatch({ kind: "require_panel", panel: "Preview" });
        }
        first = false;
        previous = undefined;
        if (linkedApp) {
          editor?.destroy();
          editor = undefined;
        } else await attach();
      });
    } catch {
      if (token === activation) message = "Cannot open this project. Check its release, files and size limits.";
    } finally {
      if (token === activation) loading = false;
    }
  }

  async function follow(hash: string) {
    const token = ++activation;
    const origin = project;
    const { epoch, generation } = $state;
    abandon();
    loading = false;
    try {
      if (hash.startsWith("#gallery=")) await open(decodeURIComponent(hash.slice(9)), true, origin, hash, token);
      else if (/^#(app|project)=/.test(hash)) {
        const app = hash.startsWith("#app=");
        const incoming = readProject(await inflate(hash.slice(hash.indexOf("=") + 1), app), app);
        if (token !== activation || epoch !== $state.epoch || generation !== $state.generation) return;
        if (origin !== project && $state.modified) {
          guard(() => void open(incoming.id, incoming, project, hash));
          return;
        }
        await open(incoming.id, incoming, origin, hash, token);
      } else if (hash) throw Error("Unknown link");
      else await home(origin, token);
    } catch {
      if (token === activation) message = "Invalid project link.";
    }
  }

  async function home(origin = project, token = ++activation) {
    const { epoch, generation } = $state;
    abandon();
    await replace(async () => {
      if (token !== activation || epoch !== $state.epoch || generation !== $state.generation) return;
      if (origin !== project && $state.modified) {
        guard(() => void home());
        return;
      }
      stopDemo();
      demoActive = undefined;
      install();
      editor?.destroy();
      editor = undefined;
      project = undefined;
      appView = false;
      message = "";
      loading = false;
      dispatch({ kind: "gallery" });
      accepted = "";
      history.replaceState(null, "", location.pathname);
    });
  }

  // "See how it works": the same project and input in the workspace. It starts nothing.
  // The editor is loaded first, so a failed load leaves the app and its button.
  async function seeHow() {
    const id = activation;
    try { await import("./editor"); }
    catch {
      if (id === activation) message = "The editor could not load. Try again, or reload the page.";
      return;
    }
    if (id !== activation) return;
    message = "";
    appView = false;
    dispatch({ kind: "require_panel", panel: "Code" });
    await attach();
  }

  function show(label: string) {
    menu = label;
    if (!dialog.open) dialog.showModal();
  }
  function closeDialog() {
    keyDraft = "";
    keyError = "";
    if (menu === "Build" && $state.active?.kind === "Build" && $state.active.mode !== "paste" && $state.active.phase !== "in_flight") {
      stop();
    }
    if (dialog.open) dialog.close();
  }
  function openBuild() {
    if (!project) return;
    if (operation === "Build") {
      stop();
      return;
    }
    keyDraft = "";
    keyError = "";
    hasKey = controller.hasKey;
    show("Build");
    if (selectedTuple && hasKey) startBuild(selectedTuple.id);
  }
  function beginPasteFromDialog(event?: Event) {
    if (!project) return;
    keyDraft = "";
    keyError = "";
    if (dialog.open) dialog.close();
    // An unsettled tab selection could otherwise still open Code beside the consent text.
    if (phone && (selection || panel === "Code")) dispatch({ kind: "require_panel", panel: "Lock" });
    if ($state.active?.kind === "Build" && $state.active.mode !== "paste") switchToPaste(event);
    else startPaste(event);
  }
  function selectTuple(id: string) {
    selectedTupleId = id;
    if ($state.active?.kind === "Build") stop();
    if (hasKey && project) startBuild(id);
  }
  function applyKey() {
    const candidate = keyDraft;
    keyDraft = "";
    keyError = "";
    try {
      controller.setKey(candidate);
      hasKey = controller.hasKey;
      if (selectedTuple && project && menu === "Build") startBuild(selectedTuple.id);
    } catch (error) {
      keyError = error instanceof Error ? error.message : "Invalid API key.";
    }
  }
  function clearKey() {
    keyDraft = "";
    keyError = "";
    controller.forgetKey();
    hasKey = controller.hasKey;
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

  const settingsSource = sourceBase(__RELEASE_TAG__) + "examples/shell/";
  let preferences: Settings = JSON.parse(initial);
  let shellNotice = "";
  onMount(() => {
    let announcements = Promise.resolve();
    controller.startShell(state, message => {
      announcements = announcements.then(async () => {
        shellNotice = "";
        await tick();
        shellNotice = message;
        await tick();
      });
    }, abandonGestures);
    controller.drafts = { ...drafts, start: startDraft, get current() { return $drafted; } };
    const unsubscribe = controller.shell!.subscribe(value => preferences = value);
    void loadDemos().then(list => demos = list);
    try { cards = gallery(manifest, controller.manifestText); }
    catch { message = "Invalid gallery manifest."; return; }
    const unsubKey = controller.onKeyChange(() => { hasKey = controller.hasKey; });
    if (location.hash) void follow(location.hash);
    const resize = () => phone = mobile.matches;
    mobile.addEventListener("change", resize);
    return () => {
      abandonGestures();
      unsubscribe();
      unsubKey();
      mobile.removeEventListener("change", resize);
    };
  });

  function reset(all: boolean, undo = false) {
    if (!project) return;
    dialog.close();
    clearTimeout(undoTimer);
    const before = project;
    // A reset draft has no confirmed root goal to run.
    project = undo ? previous! : all ? { ...original } :
      { ...project, source: original.source, ...($drafted && { goal: original.goal }) };
    if (!undo) {
      controller.shell?.reset();
      dispatch({ kind: "reset" });
    }
    resetDraft(undo);
    unsaved = {};
    questioned = undefined;
    asking = { ...none, asked: asking.asked };
    previous = undo ? undefined : before;
    const epoch = $state.epoch;
    if (!undo) undoTimer = window.setTimeout(() => {
      previous = undefined;
      dispatch({ kind: "expire", epoch });
    }, 10000);
    edit(project, modified(project, original), !undo);
    void attach(undo ? "undo" : "reset");
  }

  // The reason is on the page, and an open dialog would hide it behind an earlier project's links.
  function unshared(reason: string) {
    link = appLink = "";
    archive = offered = undefined;
    message = reason;
    if (dialog.open) dialog.close();
  }

  async function share(again = false) {
    if (!project) return;
    const { revision, epoch } = $state;
    if (new TextEncoder().encode(project.source).length > 262144) return unshared("Reduce the source to 256 KiB before sharing.");
    const from = { project, refused };
    const bytes = payload(project, release);
    try { archive = zip(project, release); }
    catch (error) {
      archive = undefined;
      if (error instanceof Error && error.message === inputError) return unshared(inputError);
    }
    // Not a reactive value: a refresh runs in the same update as the change, maybe before such a value follows.
    const suffix = listed && !modified(project, original) && project.goal === original.goal ? "#gallery=" + encodeURIComponent(project.id)
      : bytes.length <= cap ? await fragment(bytes) : "";
    // An app link always holds the whole project, a gallery project's too.
    const app = !refused && bytes.length <= cap ? await fragment(bytes, true) : "";
    if (epoch !== $state.epoch || revision !== $state.revision || from.project !== project ||
      again && !(dialog.open && menu === "Share")) return;
    if (!suffix && !archive) return unshared("Reduce the project to 4 MiB before sharing or downloading.");
    message = "";
    const base = location.origin + location.pathname;
    link = suffix && base + suffix;
    appLink = app && base + app;
    offered = from;
    if (!again) copied = undefined;
    // The dialog focuses its first field, so the links are there before it opens.
    menu = "Share";
    await tick();
    const opening = !dialog.open;
    show("Share");
    // The refresh above waits for an open dialog, so a reason that changed while the links were made is read again here.
    if (opening) offered = offered;
    // The Check button that had the focus is gone.
    if (document.activeElement === document.body) dialog.querySelector<HTMLElement>(".inline-actions button:last-child")?.focus();
  }
  function download() {
    if (!archive) return;
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([archive], { type: "application/zip" }));
    a.download = "velme-project.zip";
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  }
  async function importFile(file?: File) {
    if (!file) return;
    const token = activation;
    try {
      if (file.size > archiveCap) throw Error("Size");
      const incoming = await unzip(new Uint8Array(await file.arrayBuffer()));
      if (token !== activation) return;
      dialog.close();
      guard(() => { if (token === activation) void open(incoming.id, incoming); });
    } catch (error) {
      if (token !== activation) return;
      dialog.close();
      message = error instanceof Error && error.message === nameError ? nameError : "Invalid project archive.";
    }
  }

  function action(op: Operation) {
    if (!project) return;
    if (op === "Build") { openBuild(); return; }
    // The cards go with their view, so a focus on them moves to the tab that takes their place.
    const held = (op === "Check" || op === "Run") && !!document.activeElement?.closest(".draft-view");
    if (op === "Check" || op === "Run") draftView = false;
    if (operationOf($state.active) === op) void stop();
    else dispatch({ kind: "explicit", operation: op });
    if (held) void tick().then(() => document.getElementById("tab-" + panel)?.focus());
  }
  function previewTab(tab: Tab) {
    // The queued press loses its panel move now, even if this selection later fails.
    if ($state.queuedExplicit?.kind === "Run") dispatch({ kind: "keep_panel" });
    selection = { tab, requirement: $state.requirement };
  }
  async function submitTab() {
    tabHeld = "";
    const action = selection;
    if (!action) return;
    if (!waiting.length && !$state.required && action.tab === $state.selected) {
      selection = undefined;
      return controller.shell!.panel.unchanged();
    }
    waiting.push(action);
    const outcome = await controller.shell!.panel.submit(action.tab, action.requirement);
    waiting = waiting.filter(item => item !== action);
    if (selection !== action) return;
    // An earlier selection may still be waiting. Show it now, so its own commit moves nothing.
    selection = waiting.at(-1);
    if (outcome !== "committed" && action.requirement === $state.requirement) controller.shell!.panel.returned();
  }
  function finishTab() { if (tabHeld) void submitTab(); }
  function select(tab: Tab) {
    finishTab();
    previewTab(tab);
    void submitTab();
  }
  async function submitRow(row: string) {
    if (!rowsWaiting.length && row === $state.row) return controller.shell!.selection.unchanged();
    const action = rowAction = { row };
    rowsWaiting.push(action);
    const outcome = await controller.shell!.selection.submit(row);
    rowsWaiting = rowsWaiting.filter(item => item !== action);
    if (rowAction !== action) return;
    rowAction = rowsWaiting.at(-1);
    // A row that is gone, or that a newer hold has replaced, leaves nothing to announce.
    if (outcome !== "committed" && find(row, $state) && !find(rowHeld, $state)) controller.shell!.selection.returned();
  }
  async function choose(row: PlacedRow, held = false) {
    if (consent || !find(row.selector, $state)) return;
    reached = row.selector;
    rowHeld = held ? reached : "";
    spoken = "";
    if (!held) void submitRow(reached);
    if (phone) dispatch({ kind: "require_panel", panel: "Code" });
    await tick();
    if (!held) spoken = row.selector;
    editor?.jump(row);
    void reveal();
  }
  function finishRow() {
    const row = rowHeld;
    rowHeld = "";
    // An edit, a new report or a reset during the hold retired the row, so nothing is left to submit.
    if (!find(row, $state)) return;
    void submitRow(row);
    spoken = row;
  }
  // The browser scrolls at once here, so there is no motion to reduce. Focus stays where it is.
  async function reveal() {
    await tick();
    document.querySelector("#panel [aria-current]")?.scrollIntoView({ block: "nearest" });
  }
  // R-WEB-15: a new report can remove the focused row while its panel stays, which leaves the focus nowhere.
  async function keepRowFocus(_changed: unknown) {
    const focused = document.activeElement;
    if (!focused?.closest(".row")) return;
    await tick();
    if (!focused.isConnected && document.activeElement === document.body) document.getElementById("tab-" + panel)?.focus();
  }
  function setInput(input: string) {
    if (!project) return;
    previous = undefined;
    clearTimeout(undoTimer);
    project = { ...project, input };
    editInput(project, modified(project, original));
  }
  function keys(e: KeyboardEvent) {
    if (!project || dialog.open) return;
    // An app has only Run, while its form shows, and Cancel.
    if (appView && e.key !== "Escape" && !(app?.report && e.key === "Enter" && !e.shiftKey)) return;
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") action(e.shiftKey ? "Check" : "Run");
    // macOS sends no key-up for a key released under Cmd, so a modified F8 would never end its hold.
    else if (e.key === "F8" && !e.metaKey && !e.ctrlKey && !e.altKey && marked.length && !consent) {
      // A hold that lost its row has ended. Only a new press starts another.
      if (!e.repeat || find(rowHeld, $state)) {
        const from = find(reached, $state);
        void choose(marked[step(marked.length, from?.list === "check" ? from.index : undefined, e.shiftKey)], true);
      }
    } else if (e.key === "Escape" && $state.active && (e.target as HTMLElement).closest(".results, .app")) void stop();
    else return;
    e.preventDefault();
    e.stopPropagation();
  }
  function tabKey(e: KeyboardEvent) {
    const index = visible.indexOf(panel);
    const next = e.key === "Home" ? 0 : e.key === "End" ? visible.length - 1 :
      e.key === "ArrowLeft" ? (index + visible.length - 1) % visible.length :
      e.key === "ArrowRight" ? (index + 1) % visible.length : -1;
    if (next < 0 || e.metaKey || e.ctrlKey || e.altKey) return;
    e.preventDefault();
    if (e.repeat && !tabHeld) return;
    tabHeld = e.key;
    previewTab(visible[next]);
    document.getElementById("tab-" + visible[next])?.focus();
  }
  function settings(field: keyof Settings, select: HTMLSelectElement) {
    const value = select.value;
    select.value = preferences[field];
    const shell = controller.shell!;
    shell.change({ kind: "set_" + field, value } as Change);
  }
</script>

{#snippet list(rows: Row[], stacked = false)}
  {#each rows as row, index (row.selector ?? index)}
    {@const { code, severity, message, file, span } = row.problem}
    {#if isPlaced(row)}
      <button class="row" aria-current={row.selector === picked?.selector ? "true" : undefined} on:click={() => choose(row)}>
        {code} · {severity} · {file}:{span?.line}:{span?.column} {#if stacked}<br>{/if}{safe(message)}</button>
    {:else}
      <div class="row">{code} · {severity} {#if stacked}<br>{:else}· {/if}{safe(message)}</div>
    {/if}
  {/each}
{/snippet}

<!-- A notice and never an error (R-CLI-41). The checks are the program's text, so they are outside the frame. -->
{#snippet untested()}
  {#if weak.length}
    <div class="trusted"><b>Velme</b><h2>Built, but not everything was tested</h2>
      <p>This tested nothing on any example or input Velme made up. An example that covers it would.</p></div>
    <ul class="weak">
      {#each weak as { goal, check, why }}<li>{safe(goal)}{check ? ": " + safe(check) : ""}<span class="where">{why}</span></li>{/each}
    </ul>
  {/if}
{/snippet}

{#snippet rewriting()}
  {#if saving}<p>Your answers are saved, but the program as it is didn't pass with them, so it has to be written again.</p>{/if}
{/snippet}

{#snippet linked(label: string, url: string)}
  {#if url}
    <label>{label} <input readonly value={url}></label>
    {#if url.length > 8192}<p>Above 8 KiB, chat apps may truncate this link.</p>{/if}
  {:else}<p>{label} exceeds 4 MiB.</p>{/if}
{/snippet}

{#snippet copy(label: string, url: string)}
  <button on:click={async () => {
    let said = "Copied";
    try { await navigator.clipboard.writeText(url); }
    catch { said = "Select the link and copy it manually"; }
    copied = { url, said };
  }}>{copied?.url === url ? copied.said : label}</button>
{/snippet}

<svelte:window on:blur={() => { void finishSplit(); finishTab(); finishRow(); }}
  on:keyup={e => { if (e.key === tabHeld) finishTab(); if (e.key === "F8") finishRow(); }}
  on:keydown|capture={keys} on:hashchange={changedHash}
  on:beforeunload={e => { if ($state.modified) { e.preventDefault(); e.returnValue = true; } }} />

<div class="shell" data-theme={preferences.theme}>
  <header>
    <strong>Velme</strong>
    {#if project}
      <button class="link" on:click={() => guard(() => void home())}>Gallery</button>
    {/if}
    {#if project && !appView}
      <span class="title">{title(project.id)}{$state.modified ? " • modified" : ""}</span>
      <button class="desktop" on:click={() => action("Check")}>{operation === "Check" ? "Cancel" : "Check"}</button>
      <button class="primary" on:click={() => action("Run")}>{operation === "Run" ? "Cancel" : "Run"}</button>
      <button class="desktop" on:click={openBuild}>{operation === "Build" ? "Cancel" : "Build"}</button>
      <button class="desktop" on:click={() => share()}>Share</button>
      <button class="desktop" on:click={() => show("Reset")}>Reset</button>
      <button class="desktop" on:click={() => show("Settings")}>Settings</button>
      <button class="desktop" aria-label="Shortcuts" on:click={() => show("Shortcuts")}>?</button>
      <button class="mobile" aria-label="More" on:click={() => show("More")}>•••</button>
    {:else if !project}
      <span>Playground</span>
    {/if}
  </header>
  {#if message}<p class="notice">{message}</p>{/if}
  {#if !project}
    <main class="gallery">
      <Describe bind:memo {drafts} started={$draftingSince} start={startDraft} />
      <h1>Open an example</h1>
      <p>Choose a locked project to run and edit in your browser.</p>
      {#each cards as card}
        <button class="card" disabled={loading} on:click={() => open(card.source)}>
          <strong>{title(card.source)}</strong>
          <span>{card.lesson}</span>
          <code>{name(card.source)}</code>
          <span>{card.panels.join(" · ")}</span>
        </button>
      {/each}
      {#if demos.length && !previewSupported()}<p class="notice">{previewUnsupported}</p>{/if}
      {#each demos as demo}
        <button class="demo-card" disabled={loading} on:click={() => open(demoProject(demo).id)}>
          <strong>{title(demo.file)}</strong>
          <span>A live preview that keeps its state as you use it.</span>
          <code>{name(demo.file)}</code>
          <span>Live preview · Check · Run · Lock</span>
        </button>
      {/each}
      <div class="actions">
        <button disabled={loading} on:click={() => open(empty.id)}>Start empty</button>
        <label>Import .zip <input type="file" accept=".zip" on:change={e => importFile(e.currentTarget.files?.[0])}></label>
      </div>
    </main>
  {:else if app}
    {#key $state.epoch}
      <AppView goal={project.goal} input={project.input} {at} stage={app} running={operation === "Run"} {outcome}
        problems={runProblems} result={ran && successful(ran.report) ? output?.result : undefined} bind:view={runView}
        onchange={setInput} onrun={() => action("Run")} onretry={() => action("Check")} onopen={() => void seeHow()} />
    {/key}
  {:else}
    {#if $state.shared}<div class="notice">Untrusted project · Check before running. {notice}</div>{/if}
    <!-- Its advice is wrong over a draft, which doesn't dismiss it. -->
    {#if $state.hint && !$drafted}
      <aside class="hint"><strong>Three steps</strong> 1. Run to see the answer. 2. Edit the code. 3. Watch Check update.
        <button on:click={() => dispatch({ kind: "dismiss" })}>Got it</button></aside>
    {/if}
    <main class="workspace" bind:this={area}>
      <div class="code" hidden={phone && panel !== "Code" || consent} role={phone ? "tabpanel" : "region"}
        aria-label="Code" aria-labelledby={phone && !pasting && !drafting ? "tab-Code" : undefined} id="code">
        <div class="files"><span>{name(project.id)}{phone && $state.modified ? " • modified" : ""}</span></div>
        <div class="editor" bind:this={holder}></div>
      </div>
      <input class="divider desktop" type="range" aria-label="Editor width" min="30" max="70" value={width}
        on:keydown={e => {
          if (pointer !== undefined) return e.preventDefault();
          if (/^(Arrow(Left|Right|Up|Down)|Home|End|PageUp|PageDown)$/.test(e.key)) {
            if (e.metaKey || e.ctrlKey || e.altKey) return e.preventDefault();
            if (!key) startWidth = width;
            if (e.repeat && !key) return e.preventDefault();
            key = e.key;
          }
        }}
        on:keyup={e => { if (key === e.key) void finishSplit(); }}
        on:blur={finishSplit}
        on:input={e => {
          if (!key && pointer === undefined) startWidth = width;
          splitPreview = e.currentTarget.valueAsNumber;
          if (!key && pointer === undefined) { key = "input"; void finishSplit(); }
        }}
        on:pointerdown={e => {
          e.preventDefault();
          if (pointer !== undefined) return;
          if (key) void finishSplit();
          startWidth = width;
          e.currentTarget.focus();
          e.currentTarget.setPointerCapture(e.pointerId);
          pointer = e.pointerId;
        }}
        on:pointermove={e => {
          if (pointer === e.pointerId) splitPreview = Math.max(30, Math.min(70, Math.round(e.clientX / area.clientWidth * 100)));
        }}
        on:pointerup={finishPointer} on:pointercancel={finishPointer} on:lostpointercapture={finishPointer}>
      <div class="results">
        {#if pasting}
          <section class="paste-panel" aria-label="Paste build">
            <div class="trusted"><b>Velme</b>
              <h2 id="paste-title" tabindex="-1">Paste build</h2>
              {#if !$pastePrompt}
                <p>Preparing paste prompt…</p>
                <button on:click={stop}>Cancel</button>
              {:else}
                <p class="paste-progress"><strong>Goal {$pastePrompt.goal_index} of {$pastePrompt.goal_total}</strong> · {$pastePrompt.goal}</p>
                {@render rewriting()}
                {#if $pastePrompt.verified_goals.length}
                  <p>Verified: {$pastePrompt.verified_goals.join(", ")}</p>
                {/if}
                <dl class="disclosure">
                  <dt>Provider</dt><dd>paste · manual</dd>
                  <dt>Goals in scope</dt><dd>{$pastePrompt.goals_in_scope.join(", ")}</dd>
                  <dt>Data sent</dt><dd>{$pastePrompt.data}</dd>
                  <dt>Prompt size</dt><dd>{$pastePrompt.prompt_bytes} B</dd>
                </dl>
                <p>{$pastePrompt.notice}</p>
                {#if $pastePrompt.attempt > 0 && $pastePrompt.feedback}
                  <p class="error-text" role="alert">Previous reply refused: {$pastePrompt.feedback}</p>
                  {#if $pastePrompt.failed_check}<p>Below is what the program answered{unedited ? ", and what you can do if the check is wrong" : ""}.</p>{/if}
                {/if}
                <ol class="paste-steps">
                  <li>
                    <strong>{$pastePrompt.attempt > 0 ? "Copy retry prompt" : "Copy prompt"}</strong>
                    {#key $pastePrompt.exchange}
                      <CopyPrompt label={$pastePrompt.attempt > 0 ? "Copy retry prompt" : "Copy prompt"}
                        text={$pastePrompt.prompt_text} />
                    {/key}
                    <details class="request-view">
                      <summary>Exact prompt text ({$pastePrompt.prompt_bytes} bytes)</summary>
                      <pre role="region" aria-label="Exact prompt text" tabindex="0">{safe($pastePrompt.prompt_text)}</pre>
                    </details>
                  </li>
                  <li>
                    <strong>Paste into your assistant</strong>
                    <p>Send the copied prompt to your assistant and copy its reply.</p>
                  </li>
                  <li>
                    <strong>Paste the reply</strong>
                    <label>Assistant reply
                      <textarea class="paste-box" rows="6" bind:this={replyBox} bind:value={pasteReply} placeholder={'{"body":"..."}'}></textarea>
                    </label>
                    {#if $pasteError}<p class="error-text">{$pasteError}</p>{/if}
                    <div class="inline-actions">
                      <button class="primary" disabled={!pasteReply.trim() || $state.active?.phase === "paste_verifying"}
                        on:click={verifyReply}>
                        {$state.active?.phase === "paste_verifying" ? "Verifying…" : "Verify reply"}
                      </button>
                      <button on:click={stop}>Cancel</button>
                    </div>
                  </li>
                </ol>
              {/if}
            </div>
            {#if $pastePrompt?.failed_check}
              {@const check = $pastePrompt.failed_check}
              <Failed failed={check} draft={unedited} {drafts} pasting onedit={editing => answerFailed(check, editing)}
                step={async (id, said, run) => { await leavePaste(); return view!.step(id, said, run); }} />
            {/if}
          </section>
        {:else if drafting}
          {#key opening}
            <DraftView bind:this={view} bind:outcome={told} {failed} draft={$drafted!} source={project.source} {drafts} started={$draftingSince} onresults={showResults}
              onbuild={openBuild} onkeep={keepProgram} {unsaved} onunsaved={next => unsaved = next} {ended}
              problems={rows.build} />
          {/key}
        {:else}
        {#if $drafted}
          <!-- A request's line and Cancel stay while it runs, also without the cards. -->
          {#if $draftingSince !== undefined}<Drafting started={$draftingSince} outcome="" stop={drafts.stop} />{/if}
          <button class="back-to-draft" on:click={() => draftView = true}>Back to the draft</button>
        {/if}
        <div tabindex="-1" role="tablist" aria-label="Playground panels" on:keydown={tabKey}
          on:focusout={e => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) finishTab(); }}>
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
                <h2>{rows.check.length || checked.report.status !== "ok" ? "Problems found" : "No problems"}</h2>
                <p>Checked revision {checked.revision} at {checked.time} · {checked.duration} ms</p>
                {@render list(rows.check, true)}
              {:else}<p>{$state.active?.kind === "Check" ? "Checking…" : "Check this revision to see problems."}</p>{/if}
            </div>
          {:else if panel === "Run"}
            {#if unedited && $built}
              <Questions draft={unedited} bind:asking bind:waiting={answering} bind:line={asked} {drafts} onbuild={rebuild} />
            {/if}
            {@render untested()}
            <Form input={project.input} goal={project.goal} {at} bind:view={runView} onchange={setInput}
              report={formed}
              checking={$state.active?.kind === "Check" || !!$state.pendingCheck}
              problems={runProblems} />
            <div class="trusted"><b>Velme</b>
              {#if stale.length}
                <h2>Needs build</h2><p>{stale.join(", ")} changed since the last build.</p>
                <button on:click={openBuild}>Build {stale.length} {stale.length === 1 ? "goal" : "goals"}</button>
              {:else}<h2>{ran ? verified ? "Run finished" : "Run refused" : "Run this revision"}</h2>{/if}
              {#if ran}<p>Ran revision {ran.revision} at {ran.time} · {ran.duration} ms</p>{/if}
              {@render list(rows.run)}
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
                <details><summary>{goal} · {lockStatus(goal)}</summary>
                  {#if lockedText(goal)}<pre>{lockedText(goal)}</pre>
                  {:else}<p>Not verified</p>{/if}</details>
              {/each}
              {#if $state.hasPreviousLock}
                <button on:click={revertLock}>Revert to previous lock</button>
              {/if}
              {#if $buildFeedback}
                <p>{$buildFeedback.status}</p>
                {@render list(rows.build)}
              {/if}
            </div>
            {@render untested()}
            {#if foreign && !listed || project.lock !== original.lock}<h2>Unverified lock text</h2><pre>{safe(project.lock)}</pre>{/if}
          {:else if panel === "Preview"}
            {#if demoActive}
              <DemoPane links={demoLinks(demoActive, __RELEASE_TAG__)} view={$demoView} modified={$state.modified} act={actDemo} restart={restartDemo} />
            {/if}
            <div class="trusted"><b>Velme</b><h2>Nothing was sent</h2>
              <button on:click={() => action("Preview")}>{operation === "Preview" ? "Cancel" : "Preview requests"}</button>
            </div>
            {#if preview}
              {#if !successful(preview.report)}<h2>Preview refused</h2>{/if}
              {@render list(rows.preview)}
              {#if successful(preview.report)}<pre>{text(preview.report.results[0]?.outbound_preview)}</pre>{/if}
            {/if}
          {/if}
        </div>
        {/if}
      </div>
    </main>
  {/if}
  <footer>
    <!-- An app's refusal or readiness is announced here, in the one live region (R-WEB-15). -->
    <span role="status">{$state.status}{app?.refusal ? " · " + app.refusal :
      app?.report && $state.status === "Check finished" ? " · " + ready : ""}{loading ? " · Opening…" : ""}</span>
    <span class="shell-notice" role="status" aria-atomic="false">{shellNotice}{#if pickedRow}<span
      class="problem-status">{problemStatus}</span>{/if}</span>
    {#if showTimer}<span>{$state.elapsed} s {$state.elapsed >= activeDeadline - 10 ? " · " + Math.max(0, activeDeadline - $state.elapsed) + " s remaining" : ""}</span>{/if}
    {#if project}<span>Revision {$state.revision}</span>{/if}
    {#if $state.undo}<button on:click={() => reset(false, true)}>Undo reset</button>{/if}
    <span class="release" title={release}>Release {release.slice(0, 10)}</span>
  </footer>
  <dialog bind:this={dialog} class:wide={menu === "Build"} aria-labelledby="dialog-title"
    on:cancel|preventDefault={closeDialog}>
    <h2 id="dialog-title">{menu}</h2>
    {#if menu === "More"}
      <button on:click={() => { dialog.close(); action("Check"); }}>{operation === "Check" ? "Cancel" : "Check"}</button>
      <button on:click={() => { dialog.close(); openBuild(); }}>{operation === "Build" ? "Cancel Build" : "Build"}</button>
      <button on:click={() => share()}>Share</button><button on:click={() => show("Reset")}>Reset</button>
      <button on:click={() => show("Settings")}>Settings</button><button on:click={() => show("Shortcuts")}>Shortcuts</button>
    {:else if menu === "Build"}
      <div class="trusted"><b>Velme</b>
        <div class="chooser">
          <button class:primary={!selectedTuple || !hasKey} on:click={e => beginPasteFromDialog(e)}>
            {$state.active?.kind === "Build" && $state.active.mode !== "paste" ? "Switch to paste" : "Paste prompt"}
          </button>
          {#if selectedTuple && hasKey}<span>Direct provider active</span>{/if}
        </div>
        {#if !selectedTuple}
          <p>No direct provider is enabled for this release. Use Paste to build with your own assistant.</p>
        {:else}
          <label>Provider and model
            <select value={selectedTuple.id} on:change={e => selectTuple(e.currentTarget.value)}>
              {#each tuples as item}
                <option value={item.id}>{item.provider} · {item.model}</option>
              {/each}
            </select>
          </label>
          <p>{selectedTuple.prerequisites}</p>
          <p>Your key stays in this tab's memory and goes only to {selectedTuple.provider} ({selectedTuple.url}) on Build.</p>
          <div class="key-row">
            <label>API key
              <input type="password" autocomplete="off" spellcheck="false" bind:value={keyDraft}
                placeholder={hasKey ? "Enter new key to replace" : "Paste provider key"}
                on:keydown={e => { if (e.key === "Enter" && keyDraft) applyKey(); }}>
            </label>
            <div class="inline-actions">
              <button disabled={!keyDraft} on:click={applyKey}>{hasKey ? "Replace key" : "Use key"}</button>
              <button disabled={!hasKey} on:click={clearKey}>Forget key</button>
            </div>
          </div>
          {#if hasKey}<p>API key is set in this tab's memory.</p>{/if}
          {#if keyError}<p class="error-text">{keyError}</p>{/if}

          {#if $state.active?.kind === "Build" && $state.active.phase === "disclosing"}
            <p>Preparing build disclosure…</p>
            <button on:click={stop}>Cancel</button>
          {:else if $state.active?.kind === "Build" && $state.active.phase === "pending_approval" && $disclosure}
            <h3>Build disclosure</h3>
            {#if $disclosure.goals.length}{@render rewriting()}{/if}
            <dl class="disclosure">
              <dt>Destination</dt><dd>{$disclosure.disclosure.target.provider} · {$disclosure.disclosure.target.url}</dd>
              <dt>Model</dt><dd>{$disclosure.disclosure.target.model}</dd>
              <dt>Goals in scope</dt><dd>{$disclosure.goals.length ? $disclosure.goals.join(", ") : "None (cached)"}</dd>
              <dt>Data sent</dt><dd>{$disclosure.disclosure.data}</dd>
              <dt>Output-token cap</dt><dd>{$disclosure.disclosure.output_tokens}</dd>
              <dt>Request size</dt><dd>{$disclosure.requestBytes} B (limit {$disclosure.disclosure.request_bytes} B)</dd>
              <dt>Limits</dt><dd>{$disclosure.disclosure.max_calls_per_build} calls · {$disclosure.disclosure.attempts} HTTP attempts · {Math.floor($disclosure.disclosure.build_ms / 1000)} s total · {Math.floor($disclosure.disclosure.attempt_ms / 1000)} s per attempt · reply cap {$disclosure.disclosure.reply_bytes} B</dd>
            </dl>
            <p>Charges are billed to your key by {$disclosure.disclosure.target.provider} with no estimate from the playground. {$disclosure.disclosure.charge_notice}</p>
            <div class="inline-actions">
              <button class="primary" on:click={approveBuild}>Approve and Build</button>
              <button on:click={closeDialog}>Cancel</button>
            </div>
          {:else if $state.active?.kind === "Build" && $state.active.phase === "in_flight"}
            <p>Building with {selectedTuple.provider} ({selectedTuple.model})… {$state.elapsed} s</p>
            <div class="inline-actions">
              <button on:click={stop}>Cancel build</button>
              <button on:click={e => beginPasteFromDialog(e)}>Switch to paste</button>
            </div>
          {:else if hasKey}
            {#if $buildFeedback}
              <p>{$buildFeedback.status}</p>
              {#each rows.build as { problem }}
                <p class="error-text">{problem.code} · {safe(problem.message)}</p>
              {/each}
            {/if}
            <div class="inline-actions">
              <button class="primary" on:click={() => startBuild(selectedTuple.id)}>Prepare build</button>
              {#if $buildFeedback}<button on:click={e => beginPasteFromDialog(e)}>Switch to paste</button>{/if}
            </div>
          {:else}
            <p>Set a key to build directly with {selectedTuple.provider}.</p>
          {/if}
        {/if}
      </div>
      {#if $state.active?.kind === "Build" && $state.active.phase === "pending_approval" && $disclosure}
        <details class="request-view">
          <summary>Exact request text ({$disclosure.requestBytes} bytes)</summary>
          <pre role="region" aria-label="Exact request text" tabindex="0">{$disclosure.requestText ? safe($disclosure.requestText) : "(No provider request needed — all goals hit the lock or store.)"}</pre>
        </details>
      {/if}
    {:else if menu === "Reset"}
      <button on:click={() => reset(false)}>Reset this file</button>
      <button on:click={() => reset(true)}>Reset project to {listed ? "the gallery original" : "how it was opened"}</button>
    {:else if menu === "Settings"}
      <span role="status">{shellNotice}</span>
      <label>Theme <select value={preferences.theme} on:change={e => settings("theme", e.currentTarget)}>
        <option>system</option><option>light</option><option>dark</option></select></label>
      <label>Font <select value={preferences.font} on:change={e => settings("font", e.currentTarget)}>
        <option>monospace</option><option>Menlo</option><option>Courier</option></select></label>
      <label>Font size <select value={preferences.size} on:change={e => settings("size", e.currentTarget)}>
        {#each [16, 18, 20, 24] as size}<option value={String(size)}>{size}</option>{/each}</select></label>
      <p><a href={settingsSource + "settings.velme"} target="_blank" rel="noopener">Source and tests</a> ·
        <a href={settingsSource + "velme.lock"} target="_blank" rel="noopener">Lock</a></p>
    {:else if menu === "Shortcuts"}
      <p>Ctrl or Cmd + Enter runs. Add Shift to check.</p>
      <p>F8 goes to the next problem. Shift + F8 goes back.</p>
      <p>Escape cancels in results. Escape then Tab leaves the editor.</p>
    {:else if menu === "Share"}
      {#if offered?.project === project}
      {#if link}<p>The link puts your program and the input values you entered in browser history and anywhere you paste it.</p>{/if}
      {@render linked("Project link", link)}
      {#if refused}
        <p>No app link. {safe(refused)}</p>
        {#if !current}<button on:click={() => action("Check")}>{operation === "Check" ? "Cancel check" : "Check"}</button>{/if}
      {:else if !offered?.refused}
        {@render linked("App link", appLink)}
        {#if appLink}<p>This link may stop running after a Velme update.</p>{/if}
      {/if}
      <div class="inline-actions">
        {#if link}{@render copy("Copy link", link)}{/if}
        {#if !refused && appLink}{@render copy("Copy app link", appLink)}{/if}
      </div>
      {#if archive}<button on:click={download}>Download project (.zip)</button>
      {:else}<p>Project archive exceeds 4 MiB.</p>{/if}
      {/if}
      <label>Import .zip <input type="file" accept=".zip" on:change={e => importFile(e.currentTarget.files?.[0])}></label>
    {:else if menu === "Leave project?"}
      <p>Leaving discards your unsaved changes.</p>
      <button on:click={() => { dialog.close(); proceed?.(); }}>Discard changes</button>
    {/if}
    <button class="primary" on:click={closeDialog}>{menu === "Leave project?" ? "Stay" : "Close"}</button>
  </dialog>
</div>
