import { get, writable } from "svelte/store";
import type { BuildResult, BuildSession, Controller, PastePromptView, PasteSession } from "./controller";
import type { BuildLimits, DisclosureView } from "./provider";
import { frame, parseExact, type Project } from "./project";
import { operationOf, session, type Active, type Problem, type Report, type TraceGoal } from "./state";

type Result = { report: Report; time: string; duration: number; revision: number };
export type BuildDisclosureState = {
  disclosure: DisclosureView;
  goals: string[];
  requestText: string;
  requestBytes: number;
  cached: boolean;
  generation: number;
  requestId: number;
};
export type BuildFeedback = {
  status: string;
  diagnostics: Problem[];
  error?: string;
};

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
  return "Build failed";
}

export function host(
  controller: Controller,
  release: string,
  onLockChange?: (next: Project) => void,
) {
  const state = session();
  const { dispatch } = state;
  const results = new Map<number, Result>();
  const buildFeedback = writable<BuildFeedback | undefined>(undefined);
  const disclosure = writable<BuildDisclosureState | undefined>(undefined);
  const pastePrompt = writable<PastePromptView | undefined>(undefined);
  const pasteError = writable<string | undefined>(undefined);
  const lockMarks = writable<ReadonlyMap<string, "added" | "changed">>(new Map());
  const builtArtifacts = writable<ReadonlyMap<string, string>>(new Map());
  let project: Project | undefined;
  let previousLock: { lock: string; artifacts: [string, string][] } | undefined;
  let lockGeneration = 0n;
  let active: Active | undefined;
  let activeSession: { session: BuildSession; requestId: number; generation: number } | undefined;
  let activePaste: { session: PasteSession; requestId: number; generation: number } | undefined;
  let buildChoice: { tuple: string; limits?: Partial<BuildLimits> } | undefined;
  let timer = 0;
  let operation = Promise.resolve();
  let transaction = Promise.resolve();
  let inspecting = false;
  let installing = false;

  controller.onReplacement(() => {
    if (!installing) dispatch({ kind: "invalidate" });
  });
  controller.onKeyChange(() => {
    dispatch({ kind: "key_changed" });
  });

  function sameJob(a?: Active, b?: Active) {
    return a?.generation === b?.generation && a?.requestId === b?.requestId;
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
    disclosure.set(undefined);
    pastePrompt.set(undefined);
    pasteError.set(undefined);
  }

  function applyBuildResult(draft: Project, result: BuildResult): { status: string; problems: boolean; published: boolean } {
    if (result.status === "ok" && typeof result.lock === "string") {
      previousLock = { lock: draft.lock, artifacts: draft.artifacts };
      const updated: Project = { ...draft, lock: result.lock, artifacts: result.artifacts };
      lockGeneration += 1n;
      lockMarks.set(diffLock(draft.lock, result.lock, draft.id));
      builtArtifacts.set(lockPins(result.lock, draft.id.split("/").at(-1) ?? draft.id));
      install(updated, frame(updated, release));
      onLockChange?.(updated);
      buildFeedback.set({ status: "Build finished", diagnostics: result.diagnostics });
      return { status: "Build finished", problems: false, published: true };
    }
    const status = "Build · problems found";
    buildFeedback.set({ status, diagnostics: result.diagnostics });
    return { status, problems: true, published: false };
  }

  async function execute(job: Active, draft: Project) {
    const { kind, requestId, revision, generation } = job;
    const label = operationOf(job)!;
    const key = kind === "Run" ? "run" : kind === "Check" ? "check" : "preview";
    const start = performance.now();
    const clock = window.setInterval(() => dispatch({ kind: "tick", requestId, generation,
      elapsed: Math.floor((performance.now() - start) / 1000) }), 1000);
    let status = label + " finished";
    let problems = false;
    let report = 0;
    try {
      await controller.ready();
      if (!sameJob(job, active)) return;
      const raw = await controller.draft(frame(draft, release), key, scope => scope.goal === draft.goal &&
        scope.preview === (kind === "Preview") && ["fetch", "send", "read", "write"].every(name =>
          Array.isArray(scope[name]) && scope[name].length === 0));
      if (!sameJob(job, active) || get(state).revision !== revision) return;
      const value: Report = parseExact(raw);
      problems = !successful(value);
      if (problems) status = (kind === "Check" ? "Check" : label) + " · problems found";
      results.set(requestId, { report: value, time: new Date().toLocaleTimeString(),
        duration: Math.round(performance.now() - start), revision });
      report = requestId;
    } catch (error) {
      status = label + (/limit|timeout/i.test(String(error)) ? " stopped at the limit" : " failed");
    } finally {
      clearInterval(clock);
      dispatch({ kind: "finish", generation, requestId, status, problems, report });
    }
  }

  async function beginBuild(job: Active, draft: Project) {
    const { requestId, revision, generation } = job;
    const choice = buildChoice;
    buildFeedback.set(undefined);
    disclosure.set(undefined);
    try {
      await controller.ready();
      if (!sameJob(job, active) || get(state).revision !== revision || !choice) return;
      const started = await controller.beginBuild(
        frame(draft, release),
        { tuple: choice.tuple, revision: BigInt(revision).toString(), limits: choice.limits },
        () => BigInt(get(state).revision).toString(),
      );
      if (!sameJob(job, active) || get(state).revision !== revision) {
        if ("cancel" in started) started.cancel();
        return;
      }
      if ("refused" in started) {
        const refused = started.refused;
        buildFeedback.set({ status: "Build refused", diagnostics: refused.diagnostics });
        dispatch({ kind: "finish", generation, requestId, status: "Build · problems found",
          report: requestId, problems: true, published: false });
        return;
      }
      activeSession = { session: started, requestId, generation };
      disclosure.set({
        disclosure: started.disclosure,
        goals: started.goals,
        requestText: started.requestText,
        requestBytes: started.requestBytes,
        cached: started.cached,
        generation,
        requestId,
      });
      dispatch({ kind: "disclosed", generation, requestId, buildMs: started.disclosure.build_ms });
    } catch (error) {
      if (!sameJob(job, active)) return;
      const status = safeBuildError(error);
      buildFeedback.set({ status, diagnostics: [], error: status });
      dispatch({ kind: "finish", generation, requestId, status, report: requestId, problems: true, published: false });
    }
  }

  async function runApprovedBuild(job: Active, draft: Project) {
    const { requestId, revision, generation } = job;
    const held = activeSession;
    if (!held || held.requestId !== requestId || held.generation !== generation) return;
    const start = performance.now();
    const clock = window.setInterval(() => dispatch({
      kind: "tick", requestId, generation, elapsed: Math.floor((performance.now() - start) / 1000),
    }), 1000);
    let status = "Build finished";
    let problems = false;
    let published = false;
    try {
      const result: BuildResult = await held.session.approve();
      if (!sameJob(job, active) || get(state).revision !== revision || get(state).generation !== generation) return;
      activeSession = undefined;
      disclosure.set(undefined);
      ({ status, problems, published } = applyBuildResult(draft, result));
    } catch (error) {
      if (!sameJob(job, active)) return;
      activeSession = undefined;
      disclosure.set(undefined);
      problems = true;
      status = safeBuildError(error);
      buildFeedback.set({ status, diagnostics: [], error: status });
    } finally {
      clearInterval(clock);
      dispatch({ kind: "finish", generation, requestId, status, problems, report: requestId, published });
    }
  }

  async function beginPaste(job: Active, draft: Project) {
    const { requestId, revision, generation } = job;
    buildFeedback.set(undefined);
    disclosure.set(undefined);
    pastePrompt.set(undefined);
    pasteError.set(undefined);
    try {
      await controller.ready();
      if (!sameJob(job, active) || get(state).revision !== revision) return;
      const started = await controller.beginPaste(frame(draft, release), {
        revision: BigInt(revision).toString(),
        lockGeneration: lockGeneration.toString(),
      });
      if (!sameJob(job, active) || get(state).revision !== revision) {
        if ("cancel" in started) started.cancel();
        return;
      }
      if ("refused" in started) {
        buildFeedback.set({ status: "Build refused", diagnostics: started.refused.diagnostics });
        dispatch({ kind: "finish", generation, requestId, status: "Build · problems found",
          report: requestId, problems: true, published: false });
        return;
      }
      if ("done" in started) {
        const outcome = applyBuildResult(draft, started.done);
        dispatch({ kind: "finish", generation, requestId, report: requestId, ...outcome });
        return;
      }
      activePaste = { session: started, requestId, generation };
      pastePrompt.set(started.prompt);
      dispatch({
        kind: "paste_prompt",
        generation,
        requestId,
        goalIndex: started.prompt.goal_index,
        goalTotal: started.prompt.goal_total,
        attempt: started.prompt.attempt,
      });
    } catch (error) {
      if (!sameJob(job, active)) return;
      const status = safeBuildError(error);
      buildFeedback.set({ status, diagnostics: [], error: status });
      dispatch({ kind: "finish", generation, requestId, status, report: requestId, problems: true, published: false });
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
      pasteError.set(`Reply exceeds the ${limit} byte limit.`);
      return;
    }
    pasteError.set(undefined);
    dispatch({ kind: "paste_submit", generation, requestId });
    try {
      const step = await held.session.submit(replyText);
      if (!sameJob(job, active) || get(state).revision !== revision || get(state).generation !== generation) return;
      if (step.kind === "prompt") {
        pastePrompt.set(step.prompt);
        dispatch({
          kind: "paste_prompt",
          generation,
          requestId,
          goalIndex: step.prompt.goal_index,
          goalTotal: step.prompt.goal_total,
          attempt: step.prompt.attempt,
        });
      } else {
        activePaste = undefined;
        pastePrompt.set(undefined);
        const outcome = applyBuildResult(draft, step.result);
        dispatch({ kind: "finish", generation, requestId, report: requestId, ...outcome });
      }
    } catch (error) {
      if (!sameJob(job, active)) return;
      const msg = error instanceof Error ? error.message : String(error);
      if (msg === "stale_handle" || msg === "reply_too_large") {
        pasteError.set(
          msg === "reply_too_large"
            ? `Reply exceeds the ${get(pastePrompt)?.max_reply_bytes ?? 0} byte limit.`
            : "Submission no longer matches the current prompt.",
        );
        dispatch({ kind: "paste_stale", generation, requestId });
        return;
      }
      activePaste = undefined;
      pastePrompt.set(undefined);
      const status = safeBuildError(error);
      buildFeedback.set({ status, diagnostics: [], error: status });
      dispatch({ kind: "finish", generation, requestId, status, report: requestId, problems: true, published: false });
    }
  }

  // Only the reducer chooses the next operation. Effects follow identity and phase changes.
  state.subscribe(next => {
    for (const key of results.keys()) {
      if (![next.check, next.run, next.preview].includes(key)) results.delete(key);
    }
    if (!next.pendingCheck) clearTimeout(timer);
    if (!next.hasPreviousLock && previousLock) {
      previousLock = undefined;
      lockMarks.set(new Map());
      builtArtifacts.set(new Map());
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
    builtArtifacts.set(new Map());
    dispatch({ kind: "edit", modified, undo });
    const { revision, generation } = get(state);
    clearTimeout(timer);
    timer = window.setTimeout(() => dispatch({ kind: "due", revision, generation }), 700);
  }

  function startBuild(tuple: string, limits?: Partial<BuildLimits>) {
    buildChoice = { tuple, limits };
    dispatch({ kind: "explicit", operation: "Build", mode: "direct" });
  }

  function startPaste() {
    dispatch({ kind: "explicit", operation: "Build", mode: "paste" });
  }

  function switchToPaste() {
    dispatch({ kind: "switch_to_paste" });
  }

  function approveBuild() {
    const current = get(state);
    if (current.active?.kind !== "Build" || current.active.phase !== "pending_approval") return;
    dispatch({ kind: "approve_build", generation: current.generation, requestId: current.active.requestId });
  }

  function revertLock() {
    if (!project || !previousLock) return;
    const restored: Project = { ...project, lock: previousLock.lock, artifacts: previousLock.artifacts };
    previousLock = undefined;
    lockGeneration += 1n;
    lockMarks.set(new Map());
    builtArtifacts.set(new Map());
    buildFeedback.set(undefined);
    install(restored, frame(restored, release));
    onLockChange?.(restored);
    dispatch({ kind: "revert_lock" });
  }

  function stop() {
    if (!active && get(state).queuedExplicit?.kind !== "Build") return;
    dispatch({ kind: "cancel" });
  }

  function abandon() {
    if (inspecting) controller.cancel();
  }

  // Reserve the single Worker slot without disturbing the current revision.
  // A refused or superseded candidate releases the slot with its old queue intact.
  function replace(action: () => Promise<void>) {
    dispatch({ kind: "reserve" });
    abandon();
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
        await action();
      } finally {
        dispatch({ kind: "release" });
      }
    });
    transaction = task.catch(() => {});
    return task;
  }

  async function admit(bytes: Uint8Array) {
    inspecting = true;
    try { return await controller.admit(bytes); }
    finally { inspecting = false; }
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
    state, results, disclosure, pastePrompt, pasteError, buildFeedback, lockMarks, builtArtifacts,
    stop, edit, startBuild, startPaste, switchToPaste, approveBuild, submitPasteReply, revertLock, abandon, replace, admit, install,
  };
}
