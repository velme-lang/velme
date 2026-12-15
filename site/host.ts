import { get } from "svelte/store";
import type { Controller } from "./controller";
import { frame, parseExact, type Project } from "./project";
import { operationOf, session, type Active, type Report, type TraceGoal } from "./state";

type Result = { report: Report; time: string; duration: number; revision: number };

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

export function host(controller: Controller, release: string) {
  const state = session();
  const { dispatch } = state;
  const results = new Map<number, Result>();
  let project: Project | undefined;
  let active: Active | undefined;
  let timer = 0;
  let operation = Promise.resolve();
  let transaction = Promise.resolve();
  let inspecting = false;
  let installing = false;

  controller.onReplacement(() => {
    if (!installing) dispatch({ kind: "invalidate" });
  });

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
      if (job !== active) return;
      const raw = await controller.draft(frame(draft, release), key, scope => scope.goal === draft.goal &&
        scope.preview === (kind === "Preview") && ["fetch", "send", "read", "write"].every(name =>
          Array.isArray(scope[name]) && scope[name].length === 0));
      if (job !== active || get(state).revision !== revision) return;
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

  // Only the reducer chooses the next operation. Effects follow identity changes.
  state.subscribe(next => {
    for (const key of results.keys()) {
      if (![next.check, next.run, next.preview].includes(key)) results.delete(key);
    }
    if (!next.pendingCheck) clearTimeout(timer);
    if (active === next.active) return;
    const previous = active;
    active = next.active;
    if (previous) controller.cancel();
    if (active && project) {
      const job = active;
      const draft = project;
      operation = operation.then(() => execute(job, draft));
    }
  });

  function edit(next: Project, modified: boolean, undo: boolean) {
    project = next;
    dispatch({ kind: "edit", modified, undo });
    const { revision, generation } = get(state);
    clearTimeout(timer);
    timer = window.setTimeout(() => dispatch({ kind: "due", revision, generation }), 700);
  }

  function stop() {
    if (!active) return;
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

  return { state, results, stop, edit, abandon, replace, admit, install };
}
