/// <reference types="vite/client" />
import { parseDecimalU64 } from "./provider.ts";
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
  input?: (string | number)[];
};
// The goals' signature in a Check report (R-WEB-16): display data in the binding descriptor's grammar. Absent after a
// source or config error, null when it was too big. Its names, members and conditions are untrusted text.
export type SignatureType = string | ["ref", string] | ["list" | "optional", SignatureType];
type SignatureField = [name: string, type: SignatureType];
export type SignatureNode = [name: string, kind: "record", fields: SignatureField[]] |
  [name: string, kind: "oneOf", members: string[]] |
  [name: string, kind: "where", base: SignatureType | ["record", SignatureField[]], condition: string];
export type Signature = {
  goals: [name: string, params: SignatureField[], output: SignatureType, pure: boolean][];
  types: SignatureNode[];
};
export type TraceGoal = {
  goal: string; artifact: string; inputs: { value: unknown }[];
  calls: { goal: string; args: { value: unknown }[]; run?: TraceGoal }[];
};
export type Report = {
  status: string; diagnostics: Problem[];
  results: { result: unknown; diagnostics: Problem[]; outbound_preview?: unknown;
    trace?: { goal: TraceGoal } }[];
  signature?: Signature | null;
  // The goals whose artifacts, their own and those of all they call, loaded in this check (R-WEB-18).
  locked?: string[] | null;
};
// A live preview demo (D-306): Stage 0 holds only its generation, demo-scoped revision and status. The state bytes,
// intents and queue are host data. `status` is advisory: no UI reads it, and a step that Start over discards leaves it
// "stepping" until the demo's next event, so a replay may show a status the lane no longer has.
export type DemoState = { generation: string; revision: string; status: "idle" | "stepping" | "failed" | "disabled" };
type Intent = { kind: Operation; revision: string; mode?: BuildMode };
export type Active = Intent & {
  epoch: string;
  generation: string;
  requestId: string;
  runAfter: boolean;
  automatic: boolean;
  phase?: BuildPhase;
};
export function operationOf(active?: Active): Operation | undefined {
  return active ? (active.runAfter ? "Run" : active.kind) : undefined;
}
type Settings = Readonly<{ theme: string; font: string; size: number }>;
const initialSettings: Settings = { theme: "system", font: "monospace", size: 16 };

export const initial = {
  epoch: "0", generation: "0", revision: "0", sequence: "0", elapsed: 0, buildDeadline: 90, status: "Ready",
  // D-366: `requirement` numbers every host requirement and keeps counting across resets.
  selected: "Check" as Tab, required: undefined as Exclude<Tab, "Trace"> | undefined, requirement: "0",
  // D-368: the selected diagnostic row. It may name a row that is gone, which then selects nothing.
  row: "",
  active: undefined as Active | undefined, queuedExplicit: undefined as (Intent & { skipPanel?: boolean }) | undefined,
  pendingCheck: undefined as { revision: string; ready: boolean } | undefined,
  admitting: 0, lastChecked: "", demos: {} as Readonly<Record<string, DemoState>>,
  check: "", run: "", preview: "", build: "", hasPreviousLock: false,
  modified: false, undo: false, hint: false,
  shared: false, settings: initialSettings, split: 55,
};
type State = typeof initial;

export function visiblePanel(selected: Tab, required: State["required"], phone: boolean): Tab {
  const panel = required ?? selected;
  return !phone && panel === "Code" ? "Check" : panel;
}

const increment = (id: string) => String(BigInt(id) + 1n);
const requirePanel = ({ requirement }: State, required: State["required"]) => ({ required, requirement: increment(requirement) });
export const decimal = (v: unknown): v is string => parseDecimalU64(v) !== undefined;
export const rowSelector = (v: unknown): v is string => typeof v === "string" && v.startsWith("s") && decimal(v.slice(1));
const identifier = (v: unknown): v is string => decimal(v) ||
  (typeof v === "string" && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(v));
// Dispatcher IDs have their own namespace. Only their original arrival can apply them.
const automaticId = (v: unknown) => typeof v === "string" && v.startsWith("@") && decimal(v.slice(1));
function validEventId(v: unknown) {
  if (identifier(v) || automaticId(v)) return true;
  if (typeof v !== "string") return false;
  const [request, kind, ...fields] = v.split(":");
  if (!decimal(request) || !fields.every(decimal)) return false;
  switch (kind) {
    case "paste_prompt": return fields.length === 2;
    case "paste_submit": case "paste_stale": case "tick": return fields.length === 1;
    case "disclosed": case "finish": case "drained": return fields.length === 0;
    default: return false;
  }
}
const demoId = (v: unknown): v is string => typeof v === "string" && /^[a-z][a-z0-9-]{0,31}$/.test(v);
const demoFence = { demo: demoId, rev: decimal, from: decimal };
const boolean = (v: unknown): v is boolean => typeof v === "boolean";
function oneOf<const T extends readonly string[]>(...values: T) {
  return (v: unknown): v is T[number] => typeof v === "string" && values.includes(v);
}
const operation = oneOf("Check", "Run", "Preview", "Build");
const terminal = oneOf(
  ...["Check", "Run", "Preview", "Build"].flatMap(op =>
    [" finished", " · problems found", " stopped at the limit", " failed"].map(end => op + end)),
  "Build stopped: protocol refusal", "Build cancelled",
);
const revision = { epoch: decimal, generation: identifier, revision: identifier };
const identity = { ...revision, requestId: identifier };
const schemas = {
  open: { shared: boolean, hint: boolean, check: boolean },
  input: { modified: boolean },
  edit: { modified: boolean, undo: boolean },
  explicit: { operation, mode: oneOf("direct", "paste") },
  switch_to_paste: {},
  due: revision,
  drained: identity,
  disclosed: { ...identity, buildMs: decimal },
  approve_build: identity,
  paste_prompt: { ...identity, goalIndex: decimal, goalTotal: decimal, attempt: decimal },
  paste_submit: { ...identity, submission: decimal },
  paste_stale: { ...identity, submission: decimal },
  finish: { ...identity, status: terminal, report: (v: unknown): v is string => v === "" || identifier(v),
    problems: boolean, published: boolean, onCode: boolean },
  select: { panel: oneOf(...tabs), requirement: decimal },
  keep_panel: {},
  select_row: { row: rowSelector },
  require_panel: { panel: oneOf("Preview", "Lock", "Code") },
  settings: { theme: oneOf("system", "light", "dark"), font: oneOf("monospace", "Menlo", "Courier"),
    size: oneOf("16", "18", "20", "24") },
  split: { split: decimal },
  tick: { ...identity, elapsed: (v: unknown): v is string => decimal(v) && Number.isSafeInteger(Number(v)) },
  demo_activate: { demo: demoId },
  demo_step: demoFence,
  demo_commit: demoFence,
  demo_failed: { ...demoFence, code: oneOf("invalid_state", "invalid_intent", "fuel", "not_pinned", "malformed_protocol",
    "timeout", "worker_failed", "unavailable", "disabled") },
  demo_reset: { demo: demoId },
  reserve: {}, release: {}, cancel: {}, key_changed: {}, revert_lock: {}, invalidate: {},
  dismiss: {}, expire: {}, gallery: {}, reset: {},
};
type Fields<K extends keyof typeof schemas> = {
  [P in keyof typeof schemas[K]]: typeof schemas[K][P] extends (v: unknown) => v is infer T ? T : never
};
type Optional = "mode" | "published" | "onCode" | "check";
type Event = {
  [K in keyof typeof schemas]: { kind: K } & Omit<Fields<K>, Optional> &
    Partial<Pick<Fields<K>, Extract<keyof Fields<K>, Optional>>>
}[keyof typeof schemas];
type Entry = Event & { epoch: string; eventId: string };

// Copy only own data properties, in schema order, before a subscriber can mutate the input.
function checked(input: unknown, epoch: string, eventId: string): Entry | undefined {
  if (!input || typeof input !== "object" || Object.getPrototypeOf(input) !== Object.prototype) return;
  const fields = Object.getOwnPropertyDescriptors(input);
  const kind = fields.kind?.value;
  if (typeof kind !== "string" || !Object.hasOwn(schemas, kind)) return;
  const schema = schemas[kind as keyof typeof schemas];
  const copy: Record<string, unknown> = { kind };
  let count = 1;
  for (const [name, valid] of Object.entries({ ...schema, epoch: decimal, eventId: validEventId })) {
    if (!Object.hasOwn(fields, name)) {
      if (name === "mode" || name === "published" || name === "onCode" || name === "check") continue;
      if (name === "epoch" && !("epoch" in schema)) copy.epoch = epoch;
      else if (name === "eventId") copy.eventId = eventId;
      else return;
    } else {
      const value = fields[name].value;
      if (!valid(value)) return;
      copy[name] = value;
      count++;
    }
  }
  if (Reflect.ownKeys(fields).length !== count) return;
  return copy as Entry;
}

function start(state: State, kind: Operation, runAfter = false, automatic = false, mode?: BuildMode): State {
  const requestId = increment(state.sequence);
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
      epoch: state.epoch,
      requestId,
      revision: state.revision,
      generation: state.generation,
      runAfter,
      automatic,
      ...(isBuild ? { mode: buildMode, phase: buildMode === "paste" ? "paste_preparing" as const : "disclosing" as const } : {}),
    },
    check: kind === "Check" ? "" : state.check,
    run: runAfter || kind === "Run" ? "" : state.run,
    preview: kind === "Preview" ? "" : state.preview,
    build: isBuild ? "" : state.build,
    pendingCheck: kind === "Check" ? undefined : state.pendingCheck,
  };
}

function schedule(state: State): State {
  if (state.active || state.admitting) return state;
  if (state.queuedExplicit) {
    const { kind, mode, skipPanel } = state.queuedExplicit;
    // R-WEB-04: the first preflight moves once unless a later tab action superseded the press.
    if (kind === "Run" && !skipPanel) state = { ...state, ...requirePanel(state, "Run") };
    return start({ ...state, queuedExplicit: undefined }, kind === "Run" ? "Check" : kind, kind === "Run", false, mode);
  }
  if (!state.pendingCheck?.ready) return state;
  return state.lastChecked === state.pendingCheck.revision
    ? { ...state, pendingCheck: undefined } : start(state, "Check", false, true);
}

function setDemo(state: State, id: string, change: Partial<DemoState>): State {
  const demo = Object.hasOwn(state.demos, id) ? state.demos[id] : undefined;
  return demo ? { ...state, demos: { ...state.demos, [id]: { ...demo, ...change } } } : state;
}

function settingsProjection({ theme, font, size }: Projection): Settings {
  return { theme, font, size: Number(size) };
}

export function reduceSettings(settings: Settings, event: Extract<Event, { kind: "settings" | "reset" }>): Settings {
  if (event.kind === "reset") return settings;
  return settingsProjection(event);
}

export function reduceSplit(value: number) {
  return Math.max(30, Math.min(70, value));
}

export function reduce(state: State, event: Event): State {
  const { active, generation, revision } = state;
  switch (event.kind) {
    case "reset": {
      // A reset brings back what was opened, so an opened link stays untrusted (R-WEB-14).
      const { split, admitting, selected, row, shared } = state;
      const settings = reduceSettings(state.settings, event);
      return { ...initial, selected, row, ...requirePanel(state, "Code"), epoch: increment(state.epoch), settings, split, admitting, shared };
    }
    case "drained": return schedule({ ...state, active: undefined, status: "Edited" });
    case "invalidate":
    case "gallery":
    case "open": {
      const next = {
        ...state, generation: increment(generation), active: undefined, queuedExplicit: undefined,
        pendingCheck: undefined, lastChecked: "", elapsed: 0, status: "Ready",
        check: "", run: "", preview: "", build: "", hasPreviousLock: false,
      };
      if (event.kind === "invalidate") return next;
      const opened = {
        ...next, demos: {}, epoch: increment(state.epoch), revision: increment(revision), ...requirePanel(state, "Code"),
        modified: false, undo: false, shared: event.kind === "open" && event.shared,
        hint: event.kind === "open" && event.hint,
      };
      // D-379: the check of a picked card is an automatic one that is already due, so a Run press interrupts it.
      return event.kind === "open" && event.check
        ? schedule({ ...opened, pendingCheck: { revision: opened.revision, ready: true } }) : opened;
    }
    case "input": {
      // Keep the check, but drop any run requested for the previous input.
      const running = active?.kind === "Run" || active?.kind === "Preview";
      return schedule({
        ...state, run: "", preview: "", undo: false, modified: event.modified,
        active: running ? undefined : active?.runAfter ? { ...active, runAfter: false } : active,
        queuedExplicit: state.queuedExplicit?.kind === "Run" || state.queuedExplicit?.kind === "Preview" ? undefined : state.queuedExplicit,
        status: active?.runAfter ? active.kind : running || (!active && (state.run || state.preview)) ? "Edited" : state.status,
      });
    }
    case "edit": {
      const checking = active?.kind === "Check" ? active : undefined;
      const nextRevision = increment(revision);
      return {
        ...state, revision: nextRevision, active: checking,
        queuedExplicit: checking?.runAfter ? { kind: "Run", revision: nextRevision, skipPanel: true } : undefined,
        pendingCheck: { revision: nextRevision, ready: false }, elapsed: checking ? state.elapsed : 0,
        status: checking ? operationOf(checking)! : "Edited", check: "", run: "", preview: "", build: "",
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
        buildDeadline: Math.max(1, Number(BigInt(event.buildMs) / 1000n)),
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
        status: event.attempt !== "0"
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
        generation: increment(generation),
        active: undefined,
        queuedExplicit: undefined,
        pendingCheck: undefined,
        lastChecked: "",
        check: "",
        run: "",
        preview: "",
        build: "",
        hasPreviousLock: false,
        elapsed: 0,
        status: "Reverted to previous lock",
      };
    }
    case "demo_activate": return { ...state, demos: { ...state.demos, [event.demo]: {
      generation: "0", revision: "0", status: state.demos[event.demo]?.status === "disabled" ? "disabled" : "idle" } } };
    case "demo_step": return setDemo(state, event.demo, { status: "stepping" });
    case "demo_commit": return setDemo(state, event.demo, { generation: increment(state.demos[event.demo].generation), status: "idle" });
    case "demo_failed": return setDemo(state, event.demo, { status: event.code === "disabled" ? "disabled" : "failed" });
    case "demo_reset": return setDemo(state, event.demo, {
      generation: "0", revision: increment(state.demos[event.demo].revision),
      status: state.demos[event.demo].status === "disabled" ? "disabled" : "idle" });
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
      if (active.revision !== revision) return state;
      if (active.kind === "Build") {
        if (event.published) {
          return schedule({
            ...state,
            generation: increment(generation),
            active: undefined,
            pendingCheck: undefined,
            lastChecked: "",
            check: "",
            run: "",
            preview: "",
            build: event.report,
            hasPreviousLock: true,
            elapsed: 0,
            status: event.status,
            ...requirePanel(state, "Lock"),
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
        ...(checking && event.problems && !(active.automatic && (event.onCode ?? visiblePanel(state.selected, state.required, true) === "Code"))
          && requirePanel(state, "Check")),
      };
      if (active.runAfter && event.report && !event.problems && !state.queuedExplicit) return start(next, "Run");
      return schedule(next);
    }
    case "tick":
      if (generation !== event.generation || active?.requestId !== event.requestId) return state;
      if (active.kind === "Build" && active.phase !== "in_flight") return state;
      return { ...state, elapsed: Number(event.elapsed) };
    case "select": return { ...state, selected: event.panel,
      required: event.requirement === state.requirement ? undefined : state.required };
    // The action counts at once. Its selection may commit after this press starts, or never.
    case "keep_panel": return state.queuedExplicit?.kind === "Run"
      ? { ...state, queuedExplicit: { ...state.queuedExplicit, skipPanel: true } } : state;
    case "select_row": return { ...state, row: event.row };
    case "require_panel": return { ...state, ...requirePanel(state, event.panel) };
    case "settings": return { ...state, settings: reduceSettings(state.settings, event) };
    case "split": return { ...state, split: reduceSplit(Number(event.split)) };
    case "dismiss": return { ...state, hint: false };
    case "expire": return { ...state, undo: false };
  }
}

const version = "stage0/6";
type Program = { release: string; digest: string };
type Projection = { theme: string; font: string; size: string };
export type Projections = { settings: Projection; layout: { split: number }; panel: { selected: Tab; requirement: string };
  selection: { row: string } };
export type RecordId = keyof Projections;
export type ShellOutcome = {
  record: RecordId; sequence: string | null; program: Program;
  outcome: "committed" | "fallback" | "timeout" | "worker" | "refused_step" | "refused_commit" |
    "startup" | "handshake" | "startup_timeout" | "cancelled" | "superseded" | "overflow" | "refused" | "disabled";
  attempt?: string; projection?: Projections[RecordId];
};
// One entry per shell record: the Stage 0 event that commits it and the copy of its allowlisted fields each way.
type ShellBinding = { kind: "settings" | "split" | "select" | "select_row"; fields: (projection: any) => Record<string, string>;
  projection: (fields: Record<string, string>) => Projections[RecordId] };
const shells: Record<RecordId, ShellBinding> = {
  settings: { kind: "settings", fields: ({ theme, font, size }) => ({ theme, font, size }),
    projection: ({ theme, font, size }) => ({ theme, font, size }) },
  layout: { kind: "split", fields: ({ split }) => ({ split: Number.isInteger(split) && split >= 30 && split <= 70 ? String(split) : "" }),
    projection: ({ split }) => ({ split: Number(split) }) },
  panel: { kind: "select", fields: ({ selected, requirement }) => ({ panel: selected, requirement }),
    projection: ({ panel, requirement }) => ({ selected: panel as Tab, requirement }) },
  selection: { kind: "select_row", fields: ({ row }) => ({ row }), projection: ({ row }) => ({ row }) },
};
export function shellEvent(record: RecordId, projection: unknown) {
  const { kind, fields } = shells[record];
  return { kind, ...fields(projection) } as Extract<Event, { kind: ShellBinding["kind"] }>;
}
function commitShell(state: State, { record, projection }: ShellOutcome): State {
  if (!projection) return state;
  // A Settings commit never runs the TypeScript oracle.
  return record === "settings" ? { ...state, settings: settingsProjection(projection as Projection) }
    : reduce(state, shellEvent(record, projection));
}
type Recovery = { failures: number; disabled: boolean; program: Program; attempt?: string };
type Recoveries = { readonly [K in RecordId]?: Recovery };
type Snapshot = State & { recoveries?: Recoveries };
type RecordEntry = { arrival: string; event: Entry } | { arrival: string; shell: ShellOutcome };
type Log = { version: string; checkpoint: Snapshot; events: RecordEntry[] };
const startupCodes = ["startup", "handshake", "startup_timeout"];
const failureCodes = [...startupCodes, "timeout", "worker", "refused_step", "refused_commit"];
const programId = (value: unknown): value is string =>
  typeof value === "string" && value.length <= 128 && /^[A-Za-z0-9._-]+$/.test(value);

// D-358. Copy only the allowlisted fields before retaining a terminal outcome.
function shellEntry(input: ShellOutcome, previous?: Recovery): ShellOutcome | undefined {
  if (!input || !Object.hasOwn(shells, input.record) || previous?.disabled && input.outcome === "committed") return;
  const { sequence, outcome, attempt, projection } = input;
  const { release, digest } = input.program ?? {};
  if (!programId(release) || !programId(digest)) return;
  const entry: ShellOutcome = { record: input.record, sequence, outcome, program: { release, digest } };
  if (startupCodes.includes(outcome)) {
    if (sequence !== null || !decimal(attempt) || BigInt(attempt) <= BigInt(previous?.attempt ?? 0)) return;
    entry.attempt = attempt;
  } else if (["refused", "overflow", "disabled", "fallback"].includes(outcome)) {
    if (sequence !== null) return;
  } else if (![...failureCodes, "cancelled", "superseded", "committed"].includes(outcome) ||
      !decimal(sequence) || sequence === "0") return;
  if (outcome === "committed" || outcome === "fallback") {
    if (!projection || outcome === "fallback" && !previous?.disabled) return;
    const { kind, fields, projection: copy } = shells[entry.record];
    const values = fields(projection);
    if (!Object.entries(schemas[kind]).every(([name, valid]) => valid(values[name]))) return;
    entry.projection = copy(values);
  }
  return entry;
}

function recover(previous: Recovery | undefined, shell: ShellOutcome): Recovery {
  const { outcome, program } = shell;
  const attempt = shell.attempt ?? previous?.attempt;
  const failures = previous?.disabled ? previous.failures : outcome === "committed" ? 0 :
    (previous?.failures ?? 0) + Number(failureCodes.includes(outcome));
  return { failures, disabled: failures >= 3, program, ...(attempt ? { attempt } : {}) };
}

function advance(state: Snapshot, entry: RecordEntry): Snapshot {
  const { recoveries } = state;
  if ("event" in entry) {
    const next = reduce(state, entry.event);
    return recoveries ? { ...next, recoveries } : next;
  }
  const { shell } = entry;
  const previous = recoveries?.[shell.record];
  const next = previous?.disabled && shell.outcome === "committed" ? state : commitShell(state, shell);
  return { ...next, recoveries: { ...recoveries, [shell.record]: recover(previous, shell) } };
}

export function replay(log: Log) {
  if (log.version !== version) throw Error("Reducer version mismatch");
  return log.events.reduce(advance, log.checkpoint);
}

const logLimit = 256 * 1024;
const byteLength = (value: unknown) => new TextEncoder().encode(JSON.stringify(value)).length;

function append(log: Log, entry: RecordEntry) {
  log.events.push(entry);
  while (log.events.length && (log.events.length > 1000 || byteLength(log) > logLimit)) {
    log.checkpoint = advance(log.checkpoint, log.events.shift()!);
  }
}

function stale(state: State, event: Entry) {
  if (event.epoch !== state.epoch) return true;
  if ("demo" in event) {
    // A demo event applies to its own demo at the generation and revision it was sent from, in this epoch.
    if (event.kind === "demo_activate") return false;
    const demo = Object.hasOwn(state.demos, event.demo) ? state.demos[event.demo] : undefined;
    if (!demo) return true;
    return "from" in event && (event.from !== demo.generation || event.rev !== demo.revision);
  }
  if (!("generation" in event)) return false;
  if (event.generation !== state.generation) return true;
  if (event.kind === "due") return event.revision !== state.pendingCheck?.revision;
  if (event.requestId !== state.active?.requestId || event.revision !== state.active.revision) return true;
  // R-WEB-07 keeps the old Check and its timer alive, never its verdict.
  if (event.kind === "tick") return false;
  return event.kind === "drained" ? event.revision === state.revision : event.revision !== state.revision;
}

// Reduce synchronously so even a reentrant caller knows its outcome. Deliver snapshots in order.
export function reportSubscriberError(error: unknown) {
  try {
    if (typeof globalThis.reportError === "function") globalThis.reportError(error);
    else console.error(error);
  } catch {}
}

export function session() {
  let state = initial;
  const store = writable(state);
  const { set } = store;
  function subscribe(listener: (value: typeof state) => void, invalidate?: () => void) {
    return store.subscribe(value => {
      try { listener(value); } catch (error) { reportSubscriberError(error); }
    }, () => {
      try { invalidate?.(); } catch (error) { reportSubscriberError(error); }
    });
  }
  const queue: State[] = [];
  const counts = { refused: 0, discarded: 0, applied: 0 };
  const log: Log | undefined = (import.meta.env?.DEV ?? true)
    ? { version, checkpoint: initial, events: [] } : undefined;
  const seen = new Set<string>();
  let arrival = 0n;
  let draining = false;
  const recoveries: { [K in RecordId]?: Recovery } = {};
  // One sequence across all records. Keep only settlements beyond the first outstanding gap.
  let settled = 0n;
  const ahead = new Set<bigint>();
  function claim({ sequence }: ShellOutcome) {
    if (sequence === null) return true;
    const id = BigInt(sequence);
    if (id <= settled || ahead.has(id)) return false;
    ahead.add(id);
    while (ahead.delete(settled + 1n)) settled++;
    return true;
  }
  function dispatch(input: Event & { epoch?: string; eventId?: string }, commit?: ShellOutcome) {
    const event = checked(input, state.epoch, "@" + String(++arrival));
    if (!event) {
      counts.refused++;
      if (import.meta.env?.DEV) {
        const kind = input && Object.getOwnPropertyDescriptor(input, "kind")?.value;
        console.debug(typeof kind === "string" && Object.hasOwn(schemas, kind) ? kind : "unknown");
      }
      return false;
    }
    const automatic = automaticId(event.eventId);
    const duplicate = automatic ? event.eventId !== "@" + arrival : seen.has(event.eventId);
    if (stale(state, event) || duplicate) {
      counts.discarded++;
      return false;
    }
    let shell: ShellOutcome | undefined;
    const record = (Object.keys(shells) as RecordId[]).find(id => shells[id].kind === event.kind);
    if (commit && commit.record !== record) return false;
    if (record && (commit || recoveries[record]?.disabled)) {
      const values = event as unknown as Record<string, string>;
      shell = shellEntry(commit ?? { record, sequence: null, outcome: "fallback", program: recoveries[record]!.program,
        projection: shells[record].projection(values) }, recoveries[record]);
      if (!shell?.projection || Object.entries(shellEvent(record, shell.projection)).some(([name, value]) => values[name] !== value)) return false;
    }
    const next = commit && shell ? commitShell(state, shell) : reduce(state, event);
    // Reserve 4 KiB for the envelope and every record's recovery: a program identity of up to 256 characters, an attempt,
    // the failure count and the disabled flag.
    if (byteLength(next) > logLimit - 4096) {
      counts.refused++;
      return false;
    }
    if (shell) {
      if (!claim(shell)) return false;
      recoveries[shell.record] = recover(recoveries[shell.record], shell);
    }
    if (next.epoch !== state.epoch) seen.clear();
    else {
      if (!automatic) seen.add(event.eventId);
      // A completion id "<request>:..." names its request, and an event of a request that is not active is stale, so
      // those ids are dropped when the active request changes. The oldest go past 1,000 ids, the log's event window:
      // ids without a request prefix are test-only and are not deduplicated once 1,000 newer ids have passed.
      const current = next.active?.requestId;
      if (current !== state.active?.requestId) {
        for (const id of seen) if (id.includes(":") && id.split(":")[0] !== current) seen.delete(id);
      }
      while (seen.size > 1000) seen.delete(seen.values().next().value!);
    }
    counts.applied++;
    if (log) append(log, shell ? { arrival: String(arrival), shell } : { arrival: String(arrival), event });
    if (next !== state) queue.push(state = next);
    if (!draining) {
      draining = true;
      try {
        while (queue.length) set(queue.shift()!);
      } finally {
        draining = false;
      }
    }
    return true;
  }
  function recordShell(input: ShellOutcome) {
    const shell = shellEntry(input, recoveries[input?.record]);
    if (!shell || shell.projection || !claim(shell)) return false;
    recoveries[shell.record] = recover(recoveries[shell.record], shell);
    if (log) append(log, { arrival: String(++arrival), shell });
    return true;
  }
  return { subscribe, dispatch, recordShell, counts, log, seenIds: () => seen.size };
}
