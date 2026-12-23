// D-327. Only this lane owns shell bytes and the shell Worker. The Stage 0 dispatcher never awaits a submission.
import { decimal, reportSubscriberError, rowSelector, tabs, type Projections, type RecordId as Id, type ShellOutcome } from "./state.ts";
import { commitIntents, settingsPolicy } from "./intent-policy.ts";
import { frame, sections, yieldOnce, type Asset, type Digest } from "./stage1.ts";

const bindings = {
  set_theme: { goal: "SetTheme", values: ["system", "light", "dark"] },
  set_font: { goal: "SetFont", values: ["monospace", "Menlo", "Courier"] },
  set_size: { goal: "SetSize", values: ["16", "18", "20", "24"] },
} as const;
type Kind = keyof typeof bindings;
export type Change = { [K in Kind]: { kind: K; value: typeof bindings[K]["values"][number] } }[Kind];
export type Settings = { readonly [K in Kind as K extends `set_${infer Field}` ? Field : never]: typeof bindings[K]["values"][number] };
export type Outcome = "committed" | "refused" | "cancelled" | "superseded" | "disabled" | "overflow" | "failed";
type Fault = "worker" | "timeout" | "startup" | "handshake" | "startup_timeout";
type Entry = { change: Submission; sequence: string; settle: (outcome: Outcome, code?: Fault | "refused_commit" | "refused_step") => void };
export type Release = {
  manifest: Record<string, any>; wasm: ArrayBuffer; asset: Asset; digest: Digest;
  pin: { id: string; glueSource: string; shellWorker: string; shellWorkerSource: string; shellTable: string };
};
type Attempt = { assets: AbortController; instance: string; deadline: number; timer: number; worker?: Worker; ready: boolean };
type Step = { entry: Entry; fence: string; timer: number };
export const initial = JSON.stringify({ font: "monospace", size: "16", theme: "system" });
export type Layout = { readonly split: number };
export type Panel = { readonly selected: typeof tabs[number] };
export type Selection = { readonly row: string };
// `requirement` is host data: the latest host requirement when the user acted (D-366). The goal never sees it.
export type Submission = Change | { kind: "set_split"; value: number } |
  { kind: "set_panel"; value: Panel["selected"]; requirement: string } |
  { kind: "select_row"; value: string };
type Policy = {
  // An event without `values` takes a row selector instead of a catalog (D-368).
  state: string; initial: string; events: Record<string, { goal: string; values?: readonly (string | number)[] }>;
  // Without `busy`, the page announces the record's outcomes: only it knows whether an action is still the latest.
  warm: Submission; failure: string; busy?: string; next: (bytes: string, change: any) => object;
};
const records: Record<Id, Policy> = {
  settings: { state: "Settings", initial, events: bindings, warm: { kind: "set_theme", value: "system" },
    failure: "Settings weren’t changed. Your previous settings are still active.", busy: "Settings are",
    next: (bytes, { kind, value }) => ({ ...JSON.parse(bytes), [kind.slice(4)]: value }) },
  layout: { state: "Layout", initial: '{"split":55}', events: {
    set_split: { goal: "SetSplit", values: Array.from({ length: 101 }, (_, i) => i) },
  }, warm: { kind: "set_split", value: 55 },
    failure: "Layout wasn't changed. Your previous layout is still active.", busy: "Layout is",
    next: (_, { value }) => ({ split: Math.max(30, Math.min(70, value)) }) },
  panel: { state: "Panel", initial: '{"selected":"Check"}', events: { set_panel: { goal: "SelectPanel", values: tabs } },
    warm: { kind: "set_panel", value: "Check", requirement: "0" },
    failure: "Panel wasn't changed. Your previous panel is open again.",
    next: (_, { value }) => ({ selected: value }) },
  // Only warm-up sends the empty value (D-363).
  selection: { state: "Selection", initial: '{"row":""}', events: { select_row: { goal: "SelectRow" } },
    warm: { kind: "select_row", value: "" },
    failure: "The highlighted problem wasn't changed. The editor stays where it is.",
    next: (_, { value }) => ({ row: value }) },
};
const ids = Object.keys(records) as Id[];
const owner = (change: Submission): Id => ids.find(id => Object.hasOwn(records[id].events, change?.kind)) ?? "settings";
const fresh = (id: Id) => ({ bytes: records[id].initial, generation: 0n, failures: 0, code: "" });
const startup = 30_000;
const waiting = 8;
const watchdog = 100;
export const fallback = "Using built-in settings until reload.";
const payload = (value: string | number) => JSON.stringify({ value });

function stepReply(data: any) {
  if (data?.op !== "step" || !(data.reply instanceof Uint8Array) || data.reply.byteLength > 256 * 1024) {
    throw Error();
  }
  return sections(data.reply);
}

export function valid(change: Submission) {
  const { events } = records[owner(change)];
  if (!change || typeof change.kind !== "string" || !Object.hasOwn(events, change.kind)) return false;
  const panel = change.kind === "set_panel";
  const { values } = events[change.kind];
  return Object.keys(change).length === (panel ? 3 : 2) && Object.hasOwn(change, "kind") && Object.hasOwn(change, "value") &&
    (values ? values.includes(change.value) : rowSelector(change.value)) && (!panel || decimal(change.requirement));
}

// The digest pins the entire closure. Independently match the release policy to the host's closed binding.
async function verifiedTable({ manifest, wasm, pin, asset, digest }: Release, signal: AbortSignal) {
  const base = "releases/" + pin.id + "/";
  function pinned(file: string, name: string, ext: string, hash: string) {
    const path = base + name + "-" + hash + ext;
    if (manifest.release_id !== pin.id || file !== name + ext ||
        manifest.sha256[file] !== hash || manifest.sha256[path] !== hash) throw Error();
    return path;
  }
  const table = pinned(manifest.shell_table, "shell-table", ".json", pin.shellTable);
  const worker = pinned(manifest.workers?.shell, "shell-worker", ".mjs", pin.shellWorker);
  const [bytes, entry] = await Promise.all([asset(table, 1024 * 1024, signal), asset(worker, 64 * 1024, signal)]);
  if (await digest(bytes) !== pin.shellTable || await digest(entry) !== pin.shellWorker) throw Error();
  const parsed = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
  if (parsed.format !== "velme-shell-table/1" || parsed.release !== pin.id || parsed.demos.length !== ids.length) throw Error();
  for (const [i, id] of ids.entries()) {
    const record = parsed.demos[i];
    const { state, initial, events } = records[id];
    if (record.id !== id || record.state !== state || record.initial !== initial ||
        record.intents.kinds.length || record.intents.targets.length || record.intents.max_per_step !== 0 ||
        record.caps.next_state_bytes !== 65536 || record.caps.list_items !== 1000 ||
        record.events.length !== Object.keys(events).length) throw Error();
    for (const [index, [kind, binding]] of Object.entries(events).entries()) {
      const event = record.events[index];
      if (event.kind !== kind || event.goal !== binding.goal || event.payload !== "Change" ||
          JSON.stringify(event.payloads) !== JSON.stringify(binding.values?.map(payload) ?? null)) throw Error();
    }
  }
  return { url: "/" + worker, table: bytes, bytes: wasm.slice(0) };
}

export class ShellLane {
  #release: Release;
  #publish?: (bytes: string, id: Id) => void;
  #record: (entry: ShellOutcome) => void;
  #commit: (bytes: string, entry: ShellOutcome) => boolean;
  #notice: (message: string) => void;
  #attempt?: Attempt;
  #active?: Step;
  #queue: Entry[] = [];
  #states = { settings: fresh("settings"), layout: fresh("layout"), panel: fresh("panel"), selection: fresh("selection") };
  #epoch = 0n;
  #sequence = 0n;
  #instance = 0n;
  #busy = false;
  // The records whose failure the notice names, and whether the next one the page announces is named beside them.
  #message: Id[] = [];
  // The last admission before that failure. Only a commit admitted later clears the notice.
  #failedAt = 0n;
  #joined = false;
  #disposed = false;

  constructor(release: Release, commit: (bytes: string, entry: ShellOutcome) => boolean, notice: (message: string) => void,
    publish?: (bytes: string, id: Id) => void, logOutcome?: (entry: ShellOutcome) => void) {
    this.#record = entry => {
      try { logOutcome?.(entry); } catch { /* Logging must never interrupt settlement. */ }
    };
    this.#release = release;
    this.#commit = commit;
    this.#publish = publish;
    this.#notice = notice;
  }

  get status() { return this.inspect("settings"); }

  inspect(id: Id) {
    const state = this.#states[id];
    return { ready: !!this.#attempt?.ready, failures: state.failures, disabled: state.failures >= 3,
      code: state.code, bytes: state.bytes, generation: String(state.generation), epoch: String(this.#epoch) };
  }

  start() {
    if (!this.#instance && !this.#disposed) this.#start();
  }

  #outcome(outcome: ShellOutcome["outcome"], sequence: string | null, record: Id): ShellOutcome {
    const { id, shellTable } = this.#release.pin;
    return { record, sequence, outcome, program: { release: id, digest: shellTable } };
  }

  submit(change: Submission) {
    const id = owner(change);
    let entry: Entry | undefined;
    const result = new Promise<Outcome>(resolve => {
      const settle: Entry["settle"] = (outcome, code) => {
        const logged = code ?? outcome;
        if (logged !== "committed" && logged !== "failed") {
          this.#record(this.#outcome(logged, entry?.sequence ?? null, id));
        }
        resolve(outcome);
      };
      if (this.#disposed) return settle("superseded");
      this.#joined = false;
      if (this.inspect(id).disabled) return settle("disabled");
      if (!valid(change)) return settle("refused");
      if (this.#queue.length >= waiting) {
        const { busy } = records[id];
        if (busy) {
          this.#busy = true;
          // The page's own records announce an action once, so this notice ends theirs.
          this.#message = this.#message.filter(named => records[named].busy);
          this.#notice(busy + " busy. Try again after the pending changes finish.");
        }
        return settle("overflow");
      }
      entry = { change: { ...change }, sequence: String(++this.#sequence), settle };
      this.#queue.push(entry);
      this.#drain();
    });
    return { result, sequence: entry?.sequence ?? null, cancel: () => { if (entry) this.#afterCommit(() => this.#cancel(entry!)); } };
  }

  #deferred?: (() => void)[];

  synchronize(bytes: string, fallbackCommit = false, id: Id = "settings") {
    const through = this.#sequence;
    this.#afterCommit(() => {
      if (this.#disposed || (!fallbackCommit && bytes === this.#states[id].bytes)) return;
      if (!fallbackCommit && (this.#active || this.#pending(through))) this.#reset(through);
      // The built-in path answered this action, so a later notice must not repeat the failure before it.
      if (fallbackCommit && this.#message.includes(id)) this.#message = [];
      this.#publishBytes(bytes, id);
    });
  }

  #publishBytes(bytes: string, id: Id) {
    this.#states[id].bytes = bytes;
    this.#states[id].generation++;
    this.#publish?.(bytes, id);
  }

  // Capture the last admission at the call, before deferring past the current publication.
  reset() {
    const through = this.#sequence;
    this.#afterCommit(() => this.#reset(through));
  }

  #afterCommit(action: () => void) {
    if (this.#deferred) this.#deferred.push(action);
    else action();
  }

  #reset(through: bigint) {
    this.#epoch++;
    this.#retire("superseded");
    this.#flush(through);
    if (this.#busy && !this.#disposed) this.#showStatus();
  }

  dispose() {
    this.#afterCommit(() => {
      this.#disposed = true;
      this.#reset(this.#sequence);
    });
  }

  #start() {
    const attempt: Attempt = { assets: new AbortController(), instance: String(++this.#instance), ready: false,
      deadline: performance.now() + startup, timer: window.setTimeout(() => {
        if (this.#attempt === attempt && !attempt.ready) this.#fault("startup_timeout");
      }, startup) };
    this.#attempt = attempt;
    void verifiedTable(this.#release, attempt.assets.signal).then(({ url, bytes, table }) => {
      if (this.#attempt !== attempt) return;
      if (performance.now() >= attempt.deadline) return this.#fault("startup_timeout");
      const worker = attempt.worker = new Worker(url, { type: "module", name: "shell" });
      const warming = ids.filter(id => !this.inspect(id).disabled);
      let warmup: string | undefined;
      const warm = () => {
        const record = records[warming[0]];
        const step = this.#frame(attempt, "0", record.warm, record.initial);
        warmup = step.fence;
        worker.postMessage({ op: "step", frame: step.bytes }, [step.bytes.buffer]);
      };
      worker.onerror = worker.onmessageerror = () => {
        if (this.#attempt === attempt) this.#fault(attempt.ready ? "worker" : "startup");
      };
      worker.onmessage = ({ data }) => {
        if (this.#attempt !== attempt) return;
        if (attempt.ready) return this.#reply(data);
        if (performance.now() >= attempt.deadline) return this.#fault("startup_timeout");
        if (warmup) {
          try {
            const [header, bytes, intents] = stepReply(data);
            if (data.error || header !== warmup + ',"status":"ok"}' || bytes !== records[warming[0]].initial || intents !== "[]") {
              throw Error();
            }
            warming.shift();
            if (warming.length) return warm();
          } catch { return this.#fault("startup"); }
          clearTimeout(attempt.timer);
          attempt.ready = true;
          return this.#drain();
        }
        const { pin } = this.#release;
        if (data?.error || data?.role !== "shell" || data.protocol !== "velme-web/1" ||
            data.build !== pin.id || data.instance !== attempt.instance || data.shellTable !== pin.shellTable ||
            data.workerSource !== pin.shellWorkerSource || data.glueSource !== pin.glueSource) {
          return this.#fault("handshake");
        }
        // Event zero belongs only to startup (D-363).
        try { warm(); } catch { this.#fault("startup"); }
      };
      worker.postMessage({ op: "init", bytes, table, instance: attempt.instance }, [bytes, table]);
    }).catch(() => { if (this.#attempt === attempt) this.#fault("startup"); });
  }

  #frame(attempt: Attempt, event: string, change: Submission, state: string) {
    const record = owner(change);
    const ids = { release: this.#release.pin.id, instance: attempt.instance, epoch: String(this.#epoch),
      revision: "0", event, generation: String(this.#states[record].generation) };
    const bytes = frame([JSON.stringify({ ...ids, demo: record, kind: change.kind }), state, payload(change.value)]);
    const fence = JSON.stringify({ ...ids, record }).slice(0, -1);
    return { bytes, fence };
  }

  #drain() {
    if (this.#deferred || this.#active || !this.#queue.length || this.#disposed) return;
    const attempt = this.#attempt;
    if (!attempt) return this.#start();
    if (!attempt.ready) return;
    const entry = this.#queue.shift()!;
    const { bytes, fence } = this.#frame(attempt, entry.sequence, entry.change, this.#states[owner(entry.change)].bytes);
    const timer = window.setTimeout(() => void yieldOnce().then(() => {
      if (this.#active?.entry === entry) this.#fault("timeout");
    }), watchdog);
    this.#active = { entry, fence, timer };
    try {
      attempt.worker!.postMessage({ op: "step", frame: bytes }, [bytes.buffer]);
    } catch { this.#fault("worker"); }
  }

  #reply(data: any) {
    const step = this.#active;
    if (!step || this.#deferred) return;
    let parts: string[];
    try { parts = stepReply(data); } catch { return this.#fault("worker"); }
    const [header, bytes, intents] = parts;
    // Only reset, retirement and commit can change the current fence. All three remove the outstanding step.
    if (!header?.startsWith(step.fence + ",")) return;
    clearTimeout(step.timer);
    const { change } = step.entry;
    const id = owner(change);
    const expected = records[id].next(this.#states[id].bytes, change);
    // Subscribers may invalidate work synchronously during dispatch or publication.
    const deferred: (() => void)[] = [];
    this.#deferred = deferred;
    try {
      this.#complete(step, header, bytes, intents, expected);
    } finally {
      for (const action of deferred) {
        try { action(); } catch (error) { reportSubscriberError(error); }
      }
      this.#deferred = undefined;
      this.#drain();
    }
  }

  #complete(step: Step, header: string, bytes: string, intents: string, expected: object) {
    let code: "refused_step" | "refused_commit" = "refused_step";
    const { change } = step.entry;
    const id = owner(change);
    if (header === step.fence + ',"status":"ok"}') {
      code = "refused_commit";
      if (bytes === JSON.stringify(expected)) {
        const accepted = commitIntents(settingsPolicy, intents,
          () => this.#commit(bytes, { ...this.#outcome("committed", step.entry.sequence, id),
            projection: { ...expected, ...(change.kind === "set_panel" && { requirement: change.requirement }) } as Projections[Id] }),
          () => this.#publishStep(step, bytes));
        if (accepted) return;
      }
    }
    if (this.#active !== step) return;
    this.#active = undefined;
    step.entry.settle("refused", code);
    this.#failure(code, id);
    this.#failed([id]);
  }

  // The page announces an unsuccessful tab or row itself. Only a stale busy notice needs clearing here.
  #failed(stopped: Id[]) {
    const named = stopped.filter(id => records[id].busy);
    if (named.length) this.#showFailure(named);
    else if (this.#busy) this.#showStatus();
    return !!named.length;
  }

  // Keep the other records' failures beside its own when one fault stopped them all.
  announce(id: Id) {
    if (this.#disposed) return;
    this.#showFailure(this.#joined ? [...this.#message, id] : [id]);
    this.#joined = true;
  }

  // Choosing what is already stored submits nothing, but it is a newer action than that record's failure.
  dismiss(id: Id) {
    if (!this.#message.includes(id)) return;
    this.#message = this.#message.filter(named => named !== id);
    if (!this.#busy) this.#showStatus();
  }

  #publishStep(step: Step, bytes: string) {
    if (this.#active !== step) return;
    this.#active = undefined;
    const id = owner(step.entry.change);
    this.#states[id].failures = 0;
    this.#states[id].code = "";
    step.entry.settle("committed");
    this.#publishBytes(bytes, id);
    if (this.#message.includes(id) && BigInt(step.entry.sequence) > this.#failedAt) this.#message = [];
    else if (!this.#busy) return;
    this.#showStatus();
  }

  #failure(code: string, id: Id) {
    this.#states[id].code = code;
    this.#states[id].failures++;
    if (this.inspect(id).disabled) this.#queue = this.#queue.filter(entry => {
      if (owner(entry.change) !== id) return true;
      entry.settle("superseded");
      return false;
    });
  }

  #showFailure(named: Id[]) {
    this.#failedAt = this.#sequence;
    this.#message = [...new Set(named)];
    this.#showStatus();
  }

  #showStatus() {
    this.#busy = false;
    this.#notice(this.#message.map(id => records[id].failure).join(" "));
  }

  #fault(code: Fault) {
    // Every caller holds a live attempt. A ready one is either running a step or idle with an empty queue.
    const { ready, instance } = this.#attempt!;
    // The notice names every change the fault stops, not only the records whose failure it counts.
    const stopped = [...this.#active ? [this.#active.entry] : [], ...this.#queue].map(entry => owner(entry.change));
    const affected = ready ? stopped.slice(0, 1) : ids.filter(id => !this.inspect(id).disabled);
    if (!ready) {
      for (const id of affected) this.#record({ ...this.#outcome(code, null, id), attempt: instance });
    }

    this.#retire("failed", code);
    this.#flush();
    for (const id of affected) this.#failure(code, id);
    this.#joined = this.#failed(stopped.length ? stopped : affected.slice(0, 1));
  }

  #cancel(entry: Entry) {
    if (this.#active?.entry === entry) {
      this.#retire("cancelled");
      this.#drain();
    } else {
      const index = this.#queue.indexOf(entry);
      if (index < 0) return;
      this.#queue.splice(index, 1);
      entry.settle("cancelled");
    }
    if (this.#busy) this.#showStatus();
  }

  #retire(outcome: Outcome, code?: Fault) {
    const attempt = this.#attempt;
    const step = this.#active;
    this.#attempt = undefined;
    this.#active = undefined;
    if (step) {
      clearTimeout(step.timer);
      step.entry.settle(outcome, code);
    }
    if (attempt) {
      clearTimeout(attempt.timer);
      attempt.assets.abort();
      attempt.worker?.terminate();
    }
  }

  #pending(through: bigint) {
    return this.#queue.length && BigInt(this.#queue[0].sequence) <= through;
  }

  #flush(through = this.#sequence) {
    while (this.#pending(through)) this.#queue.shift()!.settle("superseded");
  }
}
