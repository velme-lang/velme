import { writable } from "svelte/store";

export const tabs = ["Code", "Check", "Run", "Trace", "Lock", "Preview"] as const;
export type Tab = typeof tabs[number];
export type Operation = "Check" | "Run" | "Preview" | "Build";
export type BuildMode = "direct" | "paste";
export type BuildPhase =
  | "disclosing"
  | "pending_approval"
  | "in_flight"
  | "paste_preparing"
  | "paste_awaiting"
  | "paste_verifying";
export type Problem = {
  code: string; severity: string; message: string; file: string;
  span?: { line: number; column: number; start: number; end: number };
};
export type TraceGoal = {
  goal: string; artifact: string; inputs: { value: unknown }[];
  calls: { goal: string; args: { value: unknown }[]; run?: TraceGoal }[];
};
export type Report = {
  status: string; diagnostics: Problem[];
  results: { result: unknown; diagnostics: Problem[]; outbound_preview?: unknown;
    trace?: { goal: TraceGoal } }[];
};
type Intent = { kind: Operation; revision: number; mode?: BuildMode };
export type Active = Intent & {
  generation: number;
  requestId: number;
  runAfter: boolean;
  automatic: boolean;
  phase?: BuildPhase;
};
export function operationOf(active?: Active): Operation | undefined {
  return active ? (active.runAfter ? "Run" : active.kind) : undefined;
}
export const initial = {
  generation: 0, revision: 0, sequence: 0, elapsed: 0, buildDeadline: 90, status: "Ready", panel: "Check" as Tab,
  active: undefined as Active | undefined, queuedExplicit: undefined as Intent | undefined,
  pendingCheck: undefined as { revision: number; ready: boolean } | undefined,
  admitting: 0, lastChecked: -1,
  check: 0, run: 0, preview: 0, build: 0, hasPreviousLock: false,
  modified: false, undo: false, hint: false,
  shared: false, theme: "system", font: "monospace", size: 16, split: 55,
};
type State = typeof initial;
type Identity = Pick<Active, "generation" | "requestId">;
type Event =
  | { kind: "open"; shared: boolean; hint: boolean }
  | { kind: "edit"; modified: boolean; undo: boolean }
  | { kind: "explicit"; operation: Operation; mode?: BuildMode }
  | { kind: "switch_to_paste" }
  | { kind: "due"; revision: number; generation: number }
  | ({ kind: "disclosed"; buildMs: number } & Identity)
  | ({ kind: "approve_build" } & Identity)
  | ({ kind: "paste_prompt"; goalIndex: number; goalTotal: number; attempt: number } & Identity)
  | ({ kind: "paste_submit" | "paste_stale" } & Identity)
  | ({ kind: "finish"; status: string; report: number; problems: boolean; published?: boolean } & Identity)
  | { kind: "select"; panel: Tab }
  | { kind: "settings"; theme: string; font: string; size: number }
  | { kind: "split"; split: number }
  | ({ kind: "tick"; elapsed: number } & Identity)
  | { kind: "reserve" | "release" | "cancel" | "key_changed" | "revert_lock" | "invalidate" | "dismiss" | "expire" | "gallery" };

function start(state: State, kind: Operation, runAfter = false, automatic = false, mode?: BuildMode): State {
  const requestId = state.sequence + 1;
  const operation: Operation = runAfter ? "Run" : kind;
  const isBuild = kind === "Build";
  const buildMode: BuildMode | undefined = isBuild ? (mode ?? "direct") : undefined;
  return {
    ...state,
    sequence: requestId,
    elapsed: 0,
    buildDeadline: isBuild ? 90 : state.buildDeadline,
    status: isBuild ? (buildMode === "paste" ? "Preparing paste…" : "Preparing build…") : operation,
    active: {
      kind,
      requestId,
      revision: state.revision,
      generation: state.generation,
      runAfter,
      automatic,
      ...(isBuild ? { mode: buildMode, phase: buildMode === "paste" ? "paste_preparing" as const : "disclosing" as const } : {}),
    },
    check: kind === "Check" ? 0 : state.check,
    run: runAfter || kind === "Run" ? 0 : state.run,
    preview: kind === "Preview" ? 0 : state.preview,
    build: isBuild ? 0 : state.build,
    panel: operation === "Run" ? "Run" : state.panel,
    pendingCheck: kind === "Check" ? undefined : state.pendingCheck,
  };
}

function schedule(state: State): State {
  if (state.active || state.admitting) return state;
  if (state.queuedExplicit) {
    const { kind, mode } = state.queuedExplicit;
    return start({ ...state, queuedExplicit: undefined }, kind === "Run" ? "Check" : kind, kind === "Run", false, mode);
  }
  if (!state.pendingCheck?.ready) return state;
  return state.lastChecked === state.pendingCheck.revision
    ? { ...state, pendingCheck: undefined } : start(state, "Check", false, true);
}

export function reduce(state: State, event: Event): State {
  const { active, generation, revision } = state;
  switch (event.kind) {
    case "invalidate":
    case "gallery":
    case "open": {
      const next = {
        ...state, generation: generation + 1, active: undefined, queuedExplicit: undefined,
        pendingCheck: undefined, lastChecked: -1, elapsed: 0, status: "Ready",
        check: 0, run: 0, preview: 0, build: 0, hasPreviousLock: false,
      };
      return event.kind === "invalidate" ? next : {
        ...next, revision: revision + 1, panel: "Code" as const,
        modified: false, undo: false, shared: event.kind === "open" && event.shared,
        hint: event.kind === "open" && event.hint,
      };
    }
    case "edit": {
      const checking = active?.kind === "Check" ? active : undefined;
      const nextRevision = revision + 1;
      return {
        ...state, revision: nextRevision, active: checking,
        queuedExplicit: checking?.runAfter ? { kind: "Run", revision: nextRevision } : undefined,
        pendingCheck: { revision: nextRevision, ready: false }, elapsed: checking ? state.elapsed : 0,
        status: checking ? operationOf(checking)! : "Edited", check: 0, run: 0, preview: 0, build: 0,
        modified: event.modified, hint: false, undo: event.undo,
      };
    }
    case "due":
      if (generation !== event.generation || state.pendingCheck?.revision !== event.revision) return state;
      return schedule({ ...state, pendingCheck: { revision, ready: true } });
    case "explicit": {
      if (event.operation === "Build" && active?.kind === "Build") return state;
      if (event.operation === "Check" && active?.kind === "Check" && active.runAfter) return state;
      const interrupt = (event.operation === "Run" || event.operation === "Build") &&
        active?.kind === "Check" && active.automatic;
      return schedule({
        ...state, active: interrupt ? undefined : active,
        queuedExplicit: { kind: event.operation, revision, ...(event.mode ? { mode: event.mode } : {}) },
      });
    }
    case "switch_to_paste": {
      if (active?.kind === "Build" && active.mode === "paste") return state;
      const interrupt = active?.kind === "Build" || (active?.kind === "Check" && active.automatic);
      return schedule({
        ...state,
        active: interrupt ? undefined : active,
        elapsed: interrupt ? 0 : state.elapsed,
        queuedExplicit: { kind: "Build", revision, mode: "paste" },
      });
    }
    case "disclosed": {
      if (generation !== event.generation || active?.kind !== "Build" || active.mode === "paste" ||
          active.requestId !== event.requestId || active.phase !== "disclosing" ||
          active.revision !== revision) return state;
      return {
        ...state,
        active: { ...active, phase: "pending_approval" },
        elapsed: 0,
        buildDeadline: Math.max(1, Math.floor(event.buildMs / 1000)),
        status: "Build awaiting approval",
      };
    }
    case "approve_build": {
      if (generation !== event.generation || active?.kind !== "Build" || active.mode === "paste" ||
          active.requestId !== event.requestId || active.phase !== "pending_approval" ||
          active.revision !== revision) return state;
      return {
        ...state,
        active: { ...active, phase: "in_flight" },
        elapsed: 0,
        status: "Build",
      };
    }
    case "paste_prompt": {
      if (generation !== event.generation || active?.kind !== "Build" || active.mode !== "paste" ||
          active.requestId !== event.requestId ||
          (active.phase !== "paste_preparing" && active.phase !== "paste_verifying") ||
          active.revision !== revision) return state;
      return {
        ...state,
        active: { ...active, phase: "paste_awaiting" },
        elapsed: 0,
        status: event.attempt > 0
          ? `Paste · retry goal ${event.goalIndex} of ${event.goalTotal}`
          : `Paste · goal ${event.goalIndex} of ${event.goalTotal}`,
      };
    }
    case "paste_submit": {
      if (generation !== event.generation || active?.kind !== "Build" || active.mode !== "paste" ||
          active.requestId !== event.requestId || active.phase !== "paste_awaiting" ||
          active.revision !== revision) return state;
      return {
        ...state,
        active: { ...active, phase: "paste_verifying" },
        status: "Verifying reply…",
      };
    }
    case "paste_stale": {
      if (generation !== event.generation || active?.kind !== "Build" || active.mode !== "paste" ||
          active.requestId !== event.requestId || active.phase !== "paste_verifying" ||
          active.revision !== revision) return state;
      return {
        ...state,
        active: { ...active, phase: "paste_awaiting" },
        status: "Stale submission refused",
      };
    }
    case "key_changed": {
      const building = active?.kind === "Build" && active.mode !== "paste";
      const queuedBuild = state.queuedExplicit?.kind === "Build" && state.queuedExplicit.mode !== "paste";
      if (!building && !queuedBuild) return state;
      return schedule({
        ...state,
        active: building ? undefined : active,
        queuedExplicit: queuedBuild ? undefined : state.queuedExplicit,
        elapsed: building ? 0 : state.elapsed,
        status: building ? "Build cancelled (key changed)" : state.status,
      });
    }
    case "revert_lock": {
      if (!state.hasPreviousLock) return state;
      return {
        ...state,
        generation: generation + 1,
        active: undefined,
        queuedExplicit: undefined,
        pendingCheck: undefined,
        lastChecked: -1,
        check: 0,
        run: 0,
        preview: 0,
        build: 0,
        hasPreviousLock: false,
        elapsed: 0,
        status: "Reverted to previous lock",
      };
    }
    case "reserve": return { ...state, admitting: state.admitting + 1 };
    case "release": return schedule({ ...state, admitting: Math.max(0, state.admitting - 1) });
    case "cancel": {
      if (!active) {
        if (state.queuedExplicit?.kind === "Build") {
          return { ...state, queuedExplicit: undefined, status: "Build cancelled" };
        }
        return state;
      }
      const isBuild = active.kind === "Build";
      const status = isBuild && active.mode === "paste"
        ? "Paste cancelled"
        : isBuild && active.phase !== "in_flight"
          ? "Build cancelled"
          : operationOf(active) + " stopped by the user after " + state.elapsed + " s";
      return schedule({
        ...state,
        active: undefined,
        elapsed: 0,
        queuedExplicit: (active.runAfter && state.queuedExplicit?.kind === "Run") ||
          (isBuild && state.queuedExplicit?.kind === "Build") ? undefined : state.queuedExplicit,
        status,
      });
    }
    case "finish": {
      if (generation !== event.generation || active?.requestId !== event.requestId) return state;
      if (active.revision !== revision) return schedule({ ...state, active: undefined, status: "Edited" });
      if (active.kind === "Build") {
        if (event.published) {
          return schedule({
            ...state,
            generation: generation + 1,
            active: undefined,
            pendingCheck: undefined,
            lastChecked: -1,
            check: 0,
            run: 0,
            preview: 0,
            build: event.report,
            hasPreviousLock: true,
            elapsed: 0,
            status: event.status,
            panel: "Lock" as const,
          });
        }
        return schedule({
          ...state,
          active: undefined,
          build: event.report,
          elapsed: 0,
          status: event.status,
        });
      }
      const checking = active.kind === "Check";
      const next = {
        ...state, active: undefined, status: event.status, [active.kind.toLowerCase()]: event.report,
        lastChecked: checking && event.report ? revision : state.lastChecked,
        panel: checking && event.problems ? "Check" as const : state.panel,
      };
      if (active.runAfter && event.report && !event.problems && !state.queuedExplicit) return start(next, "Run");
      return schedule(next);
    }
    case "tick":
      if (generation !== event.generation || active?.requestId !== event.requestId) return state;
      if (active.kind === "Build" && active.phase !== "in_flight") return state;
      return { ...state, elapsed: event.elapsed };
    case "select": return { ...state, panel: event.panel };
    case "settings": return { ...state, theme: event.theme, font: event.font, size: event.size };
    case "split": return { ...state, split: Math.max(30, Math.min(70, event.split)) };
    case "dismiss": return { ...state, hint: false };
    case "expire": return { ...state, undo: false };
  }
}

// Subscribers may enqueue another event while the current notification is being delivered.
export function session() {
  let state = initial;
  const { subscribe, set } = writable(state);
  const queue: Event[] = [];
  let draining = false;
  function dispatch(event: Event) {
    queue.push(event);
    if (draining) return;
    draining = true;
    try {
      while (queue.length) {
        const next = reduce(state, queue.shift()!);
        if (next !== state) set(state = next);
      }
    } finally {
      draining = false;
    }
  }
  return { subscribe, dispatch };
}
