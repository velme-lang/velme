import { hostTables } from "./host-tables.ts";
import { derived, get, readonly } from "svelte/store";
import type { BuildResult, BuildSession, Controller, FailedCheck, Grant, PastePromptView, PasteSession } from "./controller";
import type { BuildLimits, DisclosureView } from "./provider";
import { add, assembling, begin, confirm, edit as editExample, isRefusal, reading, reject, remove, restart, runGoal, undo as undoItem,
  unconfirmed, type Added, type Assembled, type Draft, type Edit, type From, type Read, type Refusal, type WeakCheck } from "./draft.ts";
import type { Question } from "./questions.ts";
import { frame, inputError, oversized, parseExact, type Project } from "./project.ts";
import { registry, type Row } from "./selection.ts";
import { DemoLane, previewSupported, previewUnsupported, type DemoSpec } from "./stage1.ts";
import { session, type Active, type Problem, type Report, type TraceGoal } from "./state.ts";

export { previewSupported, previewUnsupported };

export type Result = { report: Report; rows: Row[]; time: string; duration: number; revision: string };
export type BuildDisclosureState = {
  disclosure: DisclosureView;
  goals: string[];
  requestText: string;
  requestBytes: number;
  cached: boolean;
  generation: string;
  requestId: string;
};
/** `failed` has the checks that were false in a build that failed (R-WEB-21). */
export type BuildFeedback = { status: string; rows: Row[]; epoch: string; report: string; failed: FailedCheck[] };
/** A verified build and the checks that tested nothing in it (R-CLI-41). Each build is an object of its own. */
export type Built = { at: string; weak: { goal: string; check: WeakCheck }[] };

/** How a drafting request or step ended. Everything but `done` left the draft and the source as they were. */
export type Drafted<T = object> = ({ status: "done" } & T) | { status: "refused"; refusals: unknown[]; retry: string } |
  (Refusal & { status: "refused" | "busy" | "cancelled" | "limit" | "failed" | "stale"; errors?: DraftError[] });
/** An error of assembling or asking (R-DRAFT-17). */
export type DraftError = { error: string; item?: string; goal?: string; input?: string | null; problem?: { code: string; path: string; message: string } };
type Answer = { read?: Read; refused?: { refusals: unknown[]; retry: string }; assembled?: Assembled; errors?: DraftError[];
  excerpt?: Excerpt; prompt?: string };
export type Excerpt = { text: string; cut: boolean; line_end: "none" | "lf" | "crlf" | "mixed" };

const handEdited: Refusal = { message: "You changed the program yourself. Undo your change to go on with the draft." };
// The errors of asking (R-DRAFT-17), each with the limit it breaks (R-DRAFT-18, R-DRAFT-19).
const askErrors: Record<string, string> = {
  blank_description: "Write a description of what you need first.",
  long_description: "The description is over 8 KiB. Make it shorter.",
  long_prompt: "The prompt is over 20 KiB with this description and sample. Make them shorter.",
  too_many_lines: "The sample excerpt is over 20 lines. Remove some.",
  too_long: "The sample excerpt is over 4 KiB. Make it shorter.",
};
// The Worker reads no message over this, and a lone half of a surrogate pair is text to the page and to no other reader.
const messageLimit = 32 * 1024 * 1024;
const broken = { status: "refused", message: "The text has a broken character. Copy it again." } as const;
const isBroken = (...texts: (string | undefined)[]) => texts.some(text => text !== undefined && /\p{Surrogate}/u.test(text));

export function diagnosticsOf(report?: Report) {
  return report ? [...report.diagnostics, ...report.results.flatMap(result => result.diagnostics)] : [];
}

export function verifiedArtifacts(root?: TraceGoal) {
  const artifacts = new Map<string, string>();
  const stack = root ? [root] : [];
  while (stack.length) {
    const goal = stack.pop()!;
    artifacts.set(goal.goal, goal.artifact);
    for (const call of goal.calls) if (call.run) stack.push(call.run);
  }
  return artifacts;
}

export function successful(report: Report) {
  return report.status === "ok" && !diagnosticsOf(report).some(p => p.severity === "error");
}

function lockPins(lockText: string, file: string): Map<string, string> {
  const pins = new Map<string, string>();
  for (const block of lockText.split("[[goal]]").slice(1)) {
    const f = /file\s*=\s*"([^"]+)"/.exec(block)?.[1];
    const n = /name\s*=\s*"([^"]+)"/.exec(block)?.[1];
    const a = /artifact\s*=\s*"([^"]+)"/.exec(block)?.[1];
    if (f === file && n && a) pins.set(n, a);
  }
  return pins;
}

function diffLock(previous: string, next: string, projectId: string): Map<string, "added" | "changed"> {
  const file = projectId.split("/").at(-1) ?? projectId;
  const before = lockPins(previous, file);
  const after = lockPins(next, file);
  const marks = new Map<string, "added" | "changed">();
  for (const [goal, artifact] of after) {
    const old = before.get(goal);
    if (!old) marks.set(goal, "added");
    else if (old !== artifact) marks.set(goal, "changed");
  }
  return marks;
}

function safeBuildError(error: unknown): string {
  const text = error instanceof Error ? error.message : String(error);
  if (text === "watchdog_stop" || /timeout/i.test(text)) return "Build stopped at the limit";
  if (text === "browser_resource_limit" || /limit/i.test(text)) return "Build stopped at the limit";
  if (text === "malformed_protocol") return "Build stopped: protocol refusal";
  if (text === "cancelled") return "Build cancelled";
  if (text === "user_activation") return "Build cancelled";
  return "Build failed";
}

const demoDir = "examples/playground/";

export function sourceBase(tag?: string) {
  return "https://github.com/velme-lang/velme/blob/" + (tag || "main") + "/";
}

export function demoLinks(demo: DemoSpec, tag?: string) {
  const base = sourceBase(tag);
  const project = demoProject(demo);
  return { source: base + project.id, lock: base + project.lockPath };
}

/** The project a pinned demo opens as: its source, lock and artifacts come from the verified state table. */
export function demoProject(demo: DemoSpec): Project {
  return { id: demoDir + demo.file, lockPath: demoDir + "velme.lock", goal: demo.goal, input: demo.input,
    source: demo.source, lock: demo.lock, artifacts: demo.artifacts };
}

export function host(
  controller: Controller,
  release: string,
  onLockChange?: (next: Project) => void,
  // Whether the page shows Code, counting a tab selection still waiting for its commit (R-WEB-04).
  onCode?: () => boolean,
  // Writes a draft's assembled source where typing would (R-WEB-19).
  onDraftSource?: (source: string, goal: string) => void,
  // A build of a project with an open draft was just published.
  onDraftBuilt?: () => void,
) {
  const state = session();
  const { dispatch } = state;
  const { record, retain, results, buildFeedback, built, disclosure, pastePrompt, pasteError, lockMarks, builtArtifacts, testedArtifacts, drafted, drafting,
    demoView } = hostTables();
  const selectors = registry();
  // R-WEB-07: a build's problems show only while Stage 0 still names that build.
  const currentFeedback = derived([state, buildFeedback], ([{ epoch, build }, feedback]) =>
    feedback?.epoch === epoch && feedback.report === build ? feedback : undefined);
  const currentBuild = derived([state, built], ([{ epoch, revision }, built]) => built?.at === epoch + ":" + revision ? built : undefined);
  let project: Project | undefined;
  let previousLock: { lock: string; artifacts: [string, string][] } | undefined;
  let lockGeneration = 0n;
  let active: Active | undefined;
  let activeSession: { session: BuildSession; requestId: string; generation: string } | undefined;
  let activePaste: { session: PasteSession; submissions: bigint; requestId: string; generation: string } | undefined;
  let buildChoice: { tuple: string; limits?: Partial<BuildLimits> } | undefined;
  let timer = 0;
  let operation = Promise.resolve();
  let transaction = Promise.resolve();
  let inspecting = false;
  let installing = false;
  let asking: { stopped: boolean; stop: () => void } | undefined;
  // Ends a request for questions, which gives way to everything else that wants the Worker.
  let stopSeeking: (() => void) | undefined;
  let beforeReset: Draft | undefined;

  // The live preview (D-306): the lane lives with the page, and only this file writes its view.
  let lane: DemoLane | undefined;
  let pinned: DemoSpec | undefined;
  let laneEpoch = "";
  let loading: Promise<DemoSpec[]> | undefined;

  function loadDemos() {
    loading ??= controller.stateHost().then(shared => shared.load()).then(list => [...list], () => {
      loading = undefined;
      return [] as DemoSpec[];
    });
    return loading;
  }

  let wanted = 0;
  // D-310: single-use grants minted by the latest Paste / Switch to paste and Approve clicks.
  let pasteGrant: Grant | undefined;
  let approveGrant: Grant | undefined;

  async function startDemo(demo: DemoSpec) {
    const token = ++wanted;
    // The shared binding may be unavailable while the build Worker restarts: retry briefly, then report it.
    let shared: Awaited<ReturnType<typeof controller.stateHost>> | undefined;
    for (let attempt = 0; !shared; attempt++) {
      try {
        shared = await controller.stateHost();
      } catch (error) {
        if (attempt >= 20) throw error;
        await new Promise(resolve => setTimeout(resolve, 250));
      }
      // P7p4b review finding 5: leaving the demo (or opening another) while the awaits ran cancels this start.
      if (token !== wanted) return;
    }
    lane ??= new DemoLane(shared, {
      stage0: (kind, fields) => kind !== "settings" && kind !== "split" && kind !== "select" &&
        kind !== "select_row" && dispatch({ ...fields, kind } as
          Exclude<Parameters<typeof dispatch>[0], { kind: "settings" | "split" | "select" | "select_row" }>),
      changed: () => demoView.write(lane?.view()),
    });
    pinned = demo;
    laneEpoch = get(state).epoch;
    lane.activate(demo, laneEpoch);
  }

  function stopDemo() {
    wanted += 1;
    pinned = undefined;
    lane?.deactivate();
  }

  controller.onReplacement(() => {
    if (!installing) dispatch({ kind: "invalidate" });
  });
  controller.onKeyChange(() => {
    dispatch({ kind: "key_changed" });
  });

  function sameJob(a?: Active, b?: Active) {
    return a?.epoch === b?.epoch && a?.generation === b?.generation && a?.requestId === b?.requestId;
  }

  function complete(job: Active,
    event: Exclude<Parameters<typeof dispatch>[0], { kind: "settings" | "split" | "select" | "select_row" }>) {
    const before = state.counts.refused;
    const fields = [job.requestId, event.kind];
    switch (event.kind) {
      case "paste_prompt": fields.push(event.goalIndex, event.attempt); break;
      case "paste_submit": case "paste_stale": fields.push(event.submission); break;
      case "tick": fields.push(event.elapsed); break;
    }
    const eventId = fields.join(":");
    const applied = dispatch({ ...event, eventId });
    if (!applied && state.counts.refused !== before && sameJob(job, active)) {
      const { epoch, revision, generation, requestId } = job;
      dispatch({ kind: "finish", epoch, revision, generation, requestId, eventId: requestId + ":finish",
        status: job.kind + " failed", problems: true, report: "" });
    }
    return applied;
  }

  function clearPendingSession() {
    if (activeSession) {
      const s = activeSession.session;
      activeSession = undefined;
      s.cancel();
    }
    if (activePaste) {
      const p = activePaste.session;
      activePaste = undefined;
      p.cancel();
    }
    disclosure.write(undefined);
    pastePrompt.write(undefined);
    pasteError.write(undefined);
  }

  function reportBuild(job: Active, draft: Project, status: string, problems: Problem[] = [], failed: FailedCheck[] = []) {
    const { epoch, requestId: report } = job;
    buildFeedback.write({ status, rows: selectors.mint("build", job, draft.id, problems), epoch, report, failed });
  }

  function applyBuildResult(job: Active, draft: Project, result: BuildResult): { status: string; problems: boolean; published: boolean } {
    if (result.status === "ok" && typeof result.lock === "string") {
      previousLock = { lock: draft.lock, artifacts: draft.artifacts };
      const updated: Project = { ...draft, input: project?.input ?? draft.input, lock: result.lock, artifacts: result.artifacts };
      lockGeneration += 1n;
      lockMarks.write(diffLock(draft.lock, result.lock, draft.id));
      const pins = lockPins(result.lock, draft.id.split("/").at(-1) ?? draft.id);
      builtArtifacts.write(pins);
      testedArtifacts.write(new Set([...get(testedArtifacts), ...Array.from(pins, pin => pin.join(" "))]));
      install(updated, frame({ ...updated, input: "" }, release));
      onLockChange?.(updated);
      reportBuild(job, draft, "Build finished", result.diagnostics);
      built.write({ at: job.epoch + ":" + job.revision,
        weak: result.goals.flatMap(({ goal, weak_checks = [] }) => weak_checks.map(check => ({ goal, check }))) });
      return { status: "Build finished", problems: false, published: true };
    }
    const status = "Build · problems found";
    reportBuild(job, draft, status, result.diagnostics, result.goals.flatMap(goal => goal.failed_check ?? []));
    return { status, problems: true, published: false };
  }

  // With a draft open, a verified build ends on the Run panel, where its form is, instead of the Lock panel (R-WEB-04).
  function showRun(published: boolean) {
    if (published && get(drafted)) onDraftBuilt?.();
  }

  async function execute(job: Active, draft: Project) {
    const { kind, requestId, revision, generation } = job;
    const label = kind;
    const key = kind === "Run" ? "run" : kind === "Check" ? "check" : "preview";
    const start = performance.now();
    const clock = window.setInterval(() => complete(job, { kind: "tick", epoch: job.epoch, revision, requestId, generation,
      elapsed: String(Math.floor((performance.now() - start) / 1000)) }), 1000);
    let status = label + " finished";
    let problems = false;
    let report = "";
    try {
      await controller.ready();
      if (!sameJob(job, active)) return;
      const rawInput = kind === "Check" ? "" : draft.input;
      let value: Report;
      if (oversized(rawInput)) {
        value = { status: "error", results: [], diagnostics: [
          { code: "VL0902", severity: "error", file: draft.id, message: inputError },
        ] };
      } else {
        const input = kind === "Check" || rawInput.trim() ? rawInput : "{}";
        const raw = await controller.draft(frame({ ...draft, input }, release), key, scope => scope.goal === draft.goal &&
          scope.preview === (kind === "Preview") && ["fetch", "send", "read", "write"].every(name =>
            Array.isArray(scope[name]) && scope[name].length === 0));
        if (!sameJob(job, active) || get(state).revision !== revision) return;
        value = parseExact(raw);
      }
      problems = !successful(value);
      if (problems) status = (kind === "Check" ? "Check" : label) + " · problems found";
      record(requestId, { report: value, rows: selectors.mint(key, job, draft.id, diagnosticsOf(value)),
        time: new Date().toLocaleTimeString(), duration: Math.round(performance.now() - start), revision });
      report = requestId;
    } catch (error) {
      status = label + (/limit|timeout/i.test(String(error)) ? " stopped at the limit" : " failed");
    } finally {
      clearInterval(clock);
      complete(job, { kind: "finish", epoch: job.epoch, revision, generation, requestId, status, problems, report,
        ...(job.automatic && onCode && { onCode: onCode() }) });
      if (sameJob(job, active) && revision !== get(state).revision) {
        complete(job, { kind: "drained", epoch: job.epoch, revision, generation, requestId });
      }
    }
  }

  // R-WEB-19: no prompt or disclosure is made for a drafted goal before the user confirmed it and an example of it.
  function refuseUnconfirmed(job: Active, draft: Project) {
    const { epoch, requestId, revision, generation } = job;
    const held = get(drafted);
    const missing = held ? unconfirmed(held, draft.source) : [];
    if (!missing.length) return false;
    reportBuild(job, draft, `Confirm ${missing.join(" and ")} first.`);
    complete(job, { kind: "finish", epoch, revision, generation, requestId, status: "Build · problems found",
      report: requestId, problems: true, published: false });
    return true;
  }

  async function beginBuild(job: Active, draft: Project) {
    const { requestId, revision, generation } = job;
    const choice = buildChoice;
    buildFeedback.write(undefined);
    disclosure.write(undefined);
    try {
      await controller.ready();
      if (!sameJob(job, active) || get(state).revision !== revision || !choice) return;
      if (refuseUnconfirmed(job, draft)) return;
      const started = await controller.beginBuild(
        frame({ ...draft, input: "" }, release),
        { tuple: choice.tuple, revision: BigInt(revision).toString(), limits: choice.limits },
        () => BigInt(get(state).revision).toString(),
      );
      if (!sameJob(job, active) || get(state).revision !== revision) {
        if ("cancel" in started) started.cancel();
        return;
      }
      if ("refused" in started) {
        reportBuild(job, draft, "Build refused", started.refused.diagnostics);
        complete(job, { kind: "finish", epoch: job.epoch, revision, generation, requestId, status: "Build · problems found",
          report: requestId, problems: true, published: false });
        return;
      }
      activeSession = { session: started, requestId, generation };
      disclosure.write({
        disclosure: started.disclosure,
        goals: started.goals,
        requestText: started.requestText,
        requestBytes: started.requestBytes,
        cached: started.cached,
        generation,
        requestId,
      });
      complete(job, { kind: "disclosed", epoch: job.epoch, revision, generation, requestId, buildMs: String(Math.floor(started.disclosure.build_ms)) });
    } catch (error) {
      if (!sameJob(job, active)) return;
      const status = safeBuildError(error);
      reportBuild(job, draft, status);
      complete(job, { kind: "finish", epoch: job.epoch, revision, generation, requestId, status, report: requestId, problems: true, published: false });
    }
  }

  async function runApprovedBuild(job: Active, draft: Project) {
    const { requestId, revision, generation } = job;
    const held = activeSession;
    if (!held || !sameJob(job, active) || held.requestId !== requestId || held.generation !== generation) return;
    const start = performance.now();
    const clock = window.setInterval(() => complete(job, {
      kind: "tick", epoch: job.epoch, revision, requestId, generation, elapsed: String(Math.floor((performance.now() - start) / 1000)),
    }), 1000);
    let status = "Build finished";
    let problems = false;
    let published = false;
    try {
      const grant = approveGrant;
      approveGrant = undefined;
      const result: BuildResult = await held.session.approve(grant);
      if (!sameJob(job, active) || get(state).revision !== revision || get(state).generation !== generation) return;
      activeSession = undefined;
      disclosure.write(undefined);
      ({ status, problems, published } = applyBuildResult(job, draft, result));
    } catch (error) {
      // D-310: a refused approval leaves the controller's handle and Worker slot held; free them as a user Cancel does.
      if (error instanceof Error && error.message === "user_activation") held.session.cancel();
      if (!sameJob(job, active)) return;
      activeSession = undefined;
      disclosure.write(undefined);
      problems = true;
      status = safeBuildError(error);
      reportBuild(job, draft, status);
    } finally {
      clearInterval(clock);
      complete(job, { kind: "finish", epoch: job.epoch, revision, generation, requestId, status, problems, report: requestId, published });
      showRun(published);
    }
  }

  async function beginPaste(job: Active, draft: Project) {
    const { requestId, revision, generation } = job;
    buildFeedback.write(undefined);
    disclosure.write(undefined);
    pastePrompt.write(undefined);
    pasteError.write(undefined);
    try {
      await controller.ready();
      if (!sameJob(job, active) || get(state).revision !== revision) return;
      const grant = pasteGrant;
      pasteGrant = undefined;
      if (refuseUnconfirmed(job, draft)) return;
      const started = await controller.beginPaste(frame({ ...draft, input: "" }, release), {
        revision: BigInt(revision).toString(),
        lockGeneration: lockGeneration.toString(),
      }, grant);
      if (!sameJob(job, active) || get(state).revision !== revision) {
        if ("cancel" in started) started.cancel();
        return;
      }
      if ("refused" in started) {
        reportBuild(job, draft, "Build refused", started.refused.diagnostics);
        complete(job, { kind: "finish", epoch: job.epoch, revision, generation, requestId, status: "Build · problems found",
          report: requestId, problems: true, published: false });
        return;
      }
      if ("done" in started) {
        const outcome = applyBuildResult(job, draft, started.done);
        complete(job, { kind: "finish", epoch: job.epoch, revision, generation, requestId, report: requestId, ...outcome });
        showRun(outcome.published);
        return;
      }
      activePaste = { session: started, submissions: 0n, requestId, generation };
      pastePrompt.write(started.prompt);
      complete(job, {
        kind: "paste_prompt", epoch: job.epoch, revision,
        generation,
        requestId,
        goalIndex: String(started.prompt.goal_index),
        goalTotal: String(started.prompt.goal_total),
        attempt: String(started.prompt.attempt),
      });
    } catch (error) {
      if (!sameJob(job, active)) return;
      const status = safeBuildError(error);
      reportBuild(job, draft, status);
      complete(job, { kind: "finish", epoch: job.epoch, revision, generation, requestId, status, report: requestId, problems: true, published: false });
    }
  }

  async function submitPasteReply(replyText: string) {
    const current = get(state);
    const job = current.active;
    const held = activePaste;
    const draft = project;
    if (!job || !held || !draft || job.kind !== "Build" || job.mode !== "paste" ||
        job.phase !== "paste_awaiting" || held.requestId !== job.requestId || held.generation !== job.generation) {
      return;
    }
    const { requestId, revision, generation } = job;
    const limit = get(pastePrompt)?.max_reply_bytes;
    if (limit !== undefined && new TextEncoder().encode(replyText).byteLength > limit) {
      pasteError.write(`Reply exceeds the ${limit} byte limit.`);
      return;
    }
    pasteError.write(undefined);
    const submission = String(++held.submissions);
    if (!complete(job, { kind: "paste_submit", submission, epoch: job.epoch, revision, generation, requestId })) return;
    try {
      const step = await held.session.submit(replyText);
      if (!sameJob(job, active) || get(state).revision !== revision || get(state).generation !== generation) return;
      if (step.kind === "prompt") {
        const applied = complete(job, {
          kind: "paste_prompt", epoch: job.epoch, revision,
          generation,
          requestId,
          goalIndex: String(step.prompt.goal_index),
          goalTotal: String(step.prompt.goal_total),
          attempt: String(step.prompt.attempt),
        });
        if (applied) pastePrompt.write(step.prompt);
        else if (sameJob(job, active)) {
          // A redelivered prompt consumed this submission without advancing the exchange.
          complete(job, { kind: "paste_stale", submission, epoch: job.epoch, revision, generation, requestId });
        }
      } else {
        activePaste = undefined;
        pastePrompt.write(undefined);
        const outcome = applyBuildResult(job, draft, step.result);
        complete(job, { kind: "finish", epoch: job.epoch, revision, generation, requestId, report: requestId, ...outcome });
        showRun(outcome.published);
      }
    } catch (error) {
      if (!sameJob(job, active)) return;
      const msg = error instanceof Error ? error.message : String(error);
      if (msg === "stale_handle" || msg === "reply_too_large") {
        pasteError.write(
          msg === "reply_too_large"
            ? `Reply exceeds the ${get(pastePrompt)?.max_reply_bytes ?? 0} byte limit.`
            : "Submission no longer matches the current prompt.",
        );
        complete(job, { kind: "paste_stale", submission, epoch: job.epoch, revision, generation, requestId });
        return;
      }
      activePaste = undefined;
      pastePrompt.write(undefined);
      const status = safeBuildError(error);
      reportBuild(job, draft, status);
      complete(job, { kind: "finish", epoch: job.epoch, revision, generation, requestId, status, report: requestId, problems: true, published: false });
    }
  }

  // Only the reducer chooses the next operation. Effects follow identity and phase changes.
  state.subscribe(next => {
    // A reset starts a new epoch: the demo starts again from its initial state.
    if (pinned && lane && next.epoch !== laneEpoch) {
      laneEpoch = next.epoch;
      lane.activate(pinned, laneEpoch);
    }
    retain([next.check, next.run, next.preview]);
    if (!next.pendingCheck) clearTimeout(timer);
    if (!next.hasPreviousLock && previousLock) {
      previousLock = undefined;
      lockMarks.write(new Map());
      builtArtifacts.write(new Map());
    }
    const previous = active;
    active = next.active;
    if (sameJob(previous, active)) {
      if (previous?.kind === "Build" && active?.kind === "Build" &&
          previous.phase === "pending_approval" && active.phase === "in_flight" && project) {
        const job = active;
        const draft = project;
        operation = operation.then(() => runApprovedBuild(job, draft));
      }
      return;
    }
    if (previous) {
      if (previous.kind === "Build") clearPendingSession();
      controller.cancel();
    }
    if (active && project) {
      const job = active;
      const draft = project;
      if (job.kind === "Build") {
        operation = operation.then(() => job.mode === "paste" ? beginPaste(job, draft) : beginBuild(job, draft));
      } else operation = operation.then(() => execute(job, draft));
    }
  });

  function edit(next: Project, modified: boolean, undo: boolean) {
    project = next;
    builtArtifacts.write(new Map());
    dispatch({ kind: "edit", modified, undo });
    const { epoch, revision, generation } = get(state);
    clearTimeout(timer);
    timer = window.setTimeout(() => dispatch({ kind: "due", epoch, revision, generation }), 700);
  }

  function startBuild(tuple: string, limits?: Partial<BuildLimits>) {
    buildChoice = { tuple, limits };
    dispatch({ kind: "explicit", operation: "Build", mode: "direct" });
  }

  // D-310: the click that asks for a paste or an approval mints the grant now; the queued work spends it later.
  // A step before the build outlasts its click, so that click's grant can be minted first and passed on.
  function startPaste(event?: Event, grant = controller.grant(event)) {
    pasteGrant = grant;
    dispatch({ kind: "explicit", operation: "Build", mode: "paste" });
  }

  function switchToPaste(event?: Event) {
    pasteGrant = controller.grant(event);
    dispatch({ kind: "switch_to_paste" });
  }

  function approveBuild(event?: Event) {
    const current = get(state);
    if (current.active?.kind !== "Build" || current.active.phase !== "pending_approval") return;
    approveGrant = controller.grant(event);
    dispatch({ kind: "approve_build", epoch: current.epoch, revision: current.revision, generation: current.generation, requestId: current.active.requestId });
  }

  function revertLock() {
    if (!project || !previousLock) return;
    const restored: Project = { ...project, lock: previousLock.lock, artifacts: previousLock.artifacts };
    previousLock = undefined;
    lockGeneration += 1n;
    lockMarks.write(new Map());
    builtArtifacts.write(new Map());
    buildFeedback.write(undefined);
    built.write(undefined);
    install(restored, frame({ ...restored, input: "" }, release));
    onLockChange?.(restored);
    dispatch({ kind: "revert_lock" });
  }

  function stop() {
    if (!active && get(state).queuedExplicit?.kind !== "Build") return;
    dispatch({ kind: "cancel" });
  }

  function abandon() {
    stopSeeking?.();
    if (inspecting) controller.cancel();
  }

  // Reserve the single Worker slot without disturbing the current revision.
  // A refused or superseded candidate releases the slot with its old queue intact.
  function replace(action: () => Promise<void>) {
    const task = reserve(action);
    // The reserved action starts later, so this stops only one that already runs.
    abandon();
    return task;
  }

  function reserve<T>(action: () => Promise<T>) {
    dispatch({ kind: "reserve" });
    const task = transaction.then(async () => {
      try {
        // A Run includes its preflight. Wait for the reducer to finish both.
        if (active) await new Promise<void>(resolve => {
          const unsubscribe = state.subscribe(next => {
            if (!next.active) {
              unsubscribe();
              resolve();
            }
          });
        });
        await controller.ready();
        return await action();
      } finally {
        dispatch({ kind: "release" });
      }
    });
    transaction = task.then(() => {}, () => {});
    return task;
  }

  async function admit(bytes: Uint8Array, imported: boolean) {
    inspecting = true;
    try { return await controller.admit(bytes, imported); }
    finally { inspecting = false; }
  }

  // One drafting request, in a Check's slot, limits and cancel (R-WEB-08). Its answer is used only while what it was
  // asked for is current, and `use` runs in the slot, so nothing starts between the answer and the step it makes.
  async function draftRequest<T>(request: string, use: (answer: Answer) => Drafted<T>, current = () => true): Promise<Drafted<T>> {
    const { queuedExplicit } = get(state);
    if (new TextEncoder().encode(request).length > messageLimit) {
      return { status: "limit", message: "The file is too big for one step. Use a smaller one." };
    }
    if (asking) return { status: "busy", message: "Wait for the last step to end, or cancel it." };
    if (active?.kind === "Build" || queuedExplicit?.kind === "Build") return { status: "busy", message: "Finish or cancel the build first." };
    const stale = { status: "stale", message: "The project changed, so this step was dropped." } as const;
    const cancelled = { status: "cancelled", message: "Stopped by you." } as const;
    let sent = false;
    let release: (outcome: Drafted<T>) => void;
    const stopped = new Promise<Drafted<T>>(resolve => { release = resolve; });
    const mine = { stopped: false, stop() {
      mine.stopped = true;
      if (sent) controller.cancel();
      release(cancelled);
    } };
    asking = mine;
    stopSeeking?.();
    drafting.write(performance.now());
    const task = reserve(async (): Promise<Drafted<T>> => {
      if (mine.stopped) return cancelled;
      if (!current()) return stale;
      sent = inspecting = true;
      try {
        const answer: Answer = parseExact(await controller.ask(request));
        return mine.stopped ? cancelled : current() ? use(answer) : stale;
      } catch (error) {
        const code = error instanceof Error ? error.message : "";
        return !current() ? stale : code === "cancelled" ? cancelled :
          /limit|timeout/.test(code) ? { status: "limit", message: "Stopped at the limit." } : { status: "failed", message: "This step failed. Try again." };
      } finally { sent = inspecting = false; }
    });
    try { return await Promise.race([task, stopped]); }
    catch { return { status: "failed", message: "This step failed. Try again." }; }
    finally {
      asking = undefined;
      drafting.write(undefined);
    }
  }

  /** Up to `wanted` questions about the verified project (R-WEB-21), or nothing if there was no answer. It takes a slot as
   * any request does and shows no progress. A press that needs the slot ends it, and so does a change of what it is about. */
  async function questions(wanted: number, asked: readonly string[]): Promise<Question[] | undefined> {
    const about = get(currentBuild);
    if (!project || !about) return;
    const bytes = frame({ ...project, input: asked.length ? "[" + asked.join(",") + "]" : "" }, release, wanted);
    let stopped = false;
    let sent = false;
    const stop = () => {
      if (stopped) return;
      stopped = true;
      if (sent) controller.cancel();
    };
    stopSeeking = stop;
    const unwatch = state.subscribe(next => { if (next.queuedExplicit || get(currentBuild) !== about) stop(); });
    try {
      return await reserve(async () => {
        if (stopped) return;
        sent = true;
        try {
          const { questions }: { questions?: Question[] } = JSON.parse(await controller.draft(bytes, "run", () => false));
          return stopped ? undefined : questions;
        } finally { sent = false; }
      });
    } catch { return; }
    finally {
      unwatch();
      if (stopSeeking === stop) stopSeeking = undefined;
    }
  }

  const refusedBy = (errors: DraftError[] = []) =>
    ({ status: errors.length ? "refused" : "failed", message: errors.find(({ problem }) => problem)?.problem!.message ??
      errors.map(({ error }) => askErrors[error]).find(Boolean) ?? "Velme can't use this.", errors } as const);

  // One step of the user on the draft. Only assembled source is written, and never over what the user typed. A trial
  // writes nothing and says whether the step could be taken.
  async function change(step: (draft: Draft) => Draft | Refusal, trial = false): Promise<Drafted> {
    const draft = get(drafted);
    if (!draft) return { status: "stale", message: "No draft is open." };
    const next = step(draft);
    if (isRefusal(next)) return { ...next, status: "refused" };
    const byHand = () => project?.source !== draft.source;
    const request = assembling(next);
    if (request === assembling(draft)) {
      // The source stays as it is, but a step that is running started from this draft.
      if (next === draft || trial) return { status: "done" };
      if (asking) return { status: "busy", message: "Wait for the last step to end, or cancel it." };
      drafted.write(next);
      // The reset's undo would drop this step, as it would an edit.
      if (beforeReset) {
        beforeReset = undefined;
        dispatch({ kind: "expire", epoch: get(state).epoch });
      }
      return { status: "done" };
    }
    if (byHand()) return { ...handEdited, status: "refused" };
    const { epoch } = get(state);
    return draftRequest<object>(request, ({ assembled, errors }) => {
      if (!assembled) return refusedBy(errors);
      if (byHand()) return { ...handEdited, status: "refused" };
      if (trial) return { status: "done" };
      drafted.write({ ...next, ...assembled });
      onDraftSource?.(assembled.source, runGoal(next));
      return { status: "done" };
    }, () => get(drafted) === draft && get(state).epoch === epoch);
  }

  const drafts = {
    draft: readonly(drafted), started: readonly(drafting),
    /** Reads an assistant's reply. Nothing is opened: the page does that with the draft (R-WEB-19). */
    read: async (from: From): Promise<Drafted<{ draft: Draft }>> => isBroken(from.reply, from.sample, from.signature) ? broken :
      draftRequest<{ draft: Draft }>(reading(from), ({ read, refused, errors }) =>
        read ? { status: "done", draft: begin(from, read) } : refused ? { status: "refused", ...refused } : refusedBy(errors)),
    excerpt: async (file: string): Promise<Drafted<{ excerpt: Excerpt }>> => isBroken(file) ? broken :
      draftRequest<{ excerpt: Excerpt }>(JSON.stringify({ excerpt: { file } }), ({ excerpt, errors }) =>
        excerpt ? { status: "done", excerpt } : refusedBy(errors)),
    prompt: async (asked: { description: string; excerpt?: Excerpt; signature?: string }): Promise<Drafted<{ prompt: string }>> =>
      isBroken(asked.description, asked.excerpt?.text, asked.signature) ? broken :
        draftRequest<{ prompt: string }>(JSON.stringify({ prompt: asked }), ({ prompt, errors }) =>
          prompt === undefined ? refusedBy(errors) : { status: "done", prompt }),
    confirm: (id: string) => change(draft => confirm(draft, id)),
    reject: (id: string) => change(draft => reject(draft, id)),
    undo: (id: string) => change(draft => undoItem(draft, id)),
    edit: (id: string, values: Edit) => change(draft => editExample(draft, id, values)),
    /** Adds examples to confirmed goals, all or none (R-DRAFT-23). */
    add: (examples: Added[], trial = false) => change(draft => add(draft, examples), trial),
    remove: (id: string) => change(draft => remove(draft, id)),
    stop: () => asking?.stop(),
    /** Keeps the program and drops the draft (D-383): the project stays as it is, and a reset's undo brings no draft back. */
    keep() {
      // Its Cancel goes with the view, and it would hold the Worker.
      asking?.stop();
      beforeReset = undefined;
      drafted.write(undefined);
    },
  };

  // A reset leaves the header alone, so every item waits again until its undo.
  function resetDraft(undo: boolean) {
    const held = get(drafted);
    if (!held) return;
    drafted.write(undo ? beforeReset ?? held : restart(held));
    beforeReset = undo ? undefined : held;
  }

  function install(next?: Project, bytes?: Uint8Array) {
    installing = true;
    try {
      if (bytes) controller.load(bytes);
      else controller.unload();
      project = next;
    } finally { installing = false; }
  }

  return {
    state, results: { get: results.get.bind(results) }, find: selectors.find,
    disclosure: readonly(disclosure), pastePrompt: readonly(pastePrompt), pasteError: readonly(pasteError),
    buildFeedback: currentFeedback, lockMarks: readonly(lockMarks), builtArtifacts: readonly(builtArtifacts),
    testedArtifacts: readonly(testedArtifacts),
    demoView: readonly(demoView), loadDemos, startDemo, stopDemo,
    actDemo: (kind: string, args: string[], gesture: boolean) => lane?.send(kind, args, gesture),
    restartDemo: () => lane?.restart(),
    editInput(next: Project, modified: boolean) {
      project = next;
      dispatch({ kind: "input", modified });
    },
    stop, edit, startBuild, startPaste, switchToPaste, approveBuild, submitPasteReply, revertLock, abandon, replace, admit,
    drafts, resetDraft, questions, built: currentBuild,
    // Only opening or closing a project comes through here. A build and a revert keep what was verified and the draft.
    install(next?: Project, bytes?: Uint8Array, draft?: Draft) {
      testedArtifacts.write(new Set());
      built.write(undefined);
      install(next, bytes);
      beforeReset = undefined;
      drafted.write(draft);
    },
  };
}
