// The in-tree Stage 1 binding (RFC 0008 §7, D-305, D-306). It reads the state table and the role-fixed state Worker
// only through the verified deployment snapshot, refuses substituted bytes before creating the Worker, and sends one
// fenced, stateless step at a time. The Worker never keeps demo state: the host sends the committed state with each
// event and commits a reply only when its whole fence matches and it is `ok`.

export type StatePin = {
  id: string;
  glueSource: string;
  stateWorker: string;
  stateWorkerSource: string;
  stateTable: string;
};
export type Asset = (path: string, cap: number, signal?: AbortSignal) => Promise<ArrayBuffer>;
export type Digest = (bytes: ArrayBuffer) => Promise<string>;
/** Host-owned fence fields, each a canonical decimal u64. */
export type Fence = { epoch: string; revision: string; generation: string };
export type StepReply =
  | { status: "ok"; nextState: string; intents: string }
  | { status: "refused"; code: string };
export type DemoSpec = {
  id: string; file: string; initial: string; kinds: string[]; catalog: string[]; targets: string[];
  source: string; lock: string; artifacts: [string, string][]; goal: string; input: string;
  /** The event the start-up warm-up sends on the initial state (D-308): the first catalog event, else a sample. */
  warmup?: [kind: string, payload: string];
};

const protocol = "velme-web/1";
const tableCap = 1024 * 1024;
const frameCap = 256 * 1024;
const deadline = 30_000;
const codes = ["invalid_state", "invalid_intent", "fuel", "not_pinned", "malformed_protocol"];
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
const decimal = /^(0|[1-9]\d{0,19})$/;

function canonical(value: string) {
  if (!decimal.test(value) || BigInt(value) > 18446744073709551615n) throw Error("malformed_protocol");
  return value;
}

export function frame(fields: string[]) {
  const parts = fields.map(field => encoder.encode(field));
  const bytes = new Uint8Array(parts.reduce((sum, part) => sum + 4 + part.length, 0));
  const view = new DataView(bytes.buffer);
  let offset = 0;
  for (const part of parts) {
    view.setUint32(offset, part.length, true);
    bytes.set(part, offset + 4);
    offset += 4 + part.length;
  }
  if (bytes.length > frameCap) throw Error("browser_resource_limit");
  return bytes;
}

export function sections(bytes: Uint8Array) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  const out: string[] = [];
  let offset = 0;
  while (offset < bytes.length && out.length < 3) {
    const end = offset + 4 + view.getUint32(offset, true);
    if (end > bytes.length) throw Error("truncated reply");
    out.push(decoder.decode(bytes.subarray(offset + 4, end)));
    offset = end;
  }
  if (offset !== bytes.length) throw Error("extra reply sections");
  return out;
}

type Pending = { expected: string; resolve: (reply: StepReply) => void; reject: (error: Error) => void };

export class StateHost {
  #manifest: Record<string, any>;
  #wasm: ArrayBuffer;
  #pin: StatePin;
  #asset: Asset;
  #sha256: Digest;
  #worker?: Worker;
  // The Worker still in its handshake and how to abandon it: terminate() and a later start() both supersede it.
  #starting?: { worker: Worker; abort: (error: Error) => void };
  #start = 0;
  #instance = 0n;
  #event = 0n;
  #pending?: Pending;
  #demos: DemoSpec[] = [];

  constructor(manifest: Record<string, any>, wasm: ArrayBuffer, pin: StatePin, asset: Asset, sha256: Digest) {
    this.#manifest = manifest;
    this.#wasm = wasm;
    this.#pin = pin;
    this.#asset = asset;
    this.#sha256 = sha256;
  }

  get running() {
    return this.#worker !== undefined;
  }

  /** The demos of the verified table: ids, canonical initial states and event kinds. */
  get demos(): readonly DemoSpec[] {
    return this.#demos.map(demo => ({ ...demo, kinds: [...demo.kinds] }));
  }

  /** Verify the table against the snapshot and read the demos from it, without creating a Worker. */
  async load() {
    const { specs } = await this.#verify(() => {});
    this.#demos = specs;
    return this.demos;
  }

  async #verify(current: () => void) {
    const pin = this.#pin;
    const hashes = this.#manifest.sha256 ?? {};
    const base = "releases/" + pin.id + "/";
    const tablePath = base + "state-table-" + pin.stateTable + ".json";
    const workerPath = base + "state-worker-" + pin.stateWorker + ".mjs";
    if (this.#manifest.release_id !== pin.id || this.#manifest.state_table !== "state-table.json" ||
        this.#manifest.workers?.state !== "state-worker.mjs" || hashes["state-table.json"] !== pin.stateTable ||
        hashes[tablePath] !== pin.stateTable || hashes["state-worker.mjs"] !== pin.stateWorker ||
        hashes[workerPath] !== pin.stateWorker) throw Error("mixed manifest");
    const table = await this.#asset(tablePath, tableCap);
    current();
    if (await this.#sha256(table) !== pin.stateTable) throw Error("mixed state table");
    current();
    const parsed = JSON.parse(decoder.decode(table));
    if (parsed.format !== "velme-state-table/1" || parsed.release !== pin.id) throw Error("mixed state table");
    return { table, specs: parsed.demos.map(spec) as DemoSpec[] };
  }

  /** Verify the table and Worker entry against the snapshot, then create the state Worker and check its handshake. */
  async start() {
    this.terminate();
    const token = this.#start;
    const current = () => {
      if (token !== this.#start) throw Error("terminated");
    };
    const pin = this.#pin;
    const { table, specs: demos } = await this.#verify(current);
    const workerPath = "releases/" + pin.id + "/state-worker-" + pin.stateWorker + ".mjs";
    const worker = new Worker("/" + workerPath, { type: "module", name: "state" });
    this.#instance += 1n;
    // One startup deadline covers the handshake and the warm-up; the step watchdog times neither (D-308).
    const timer = window.setTimeout(() => {
      if (this.#starting?.worker === worker) this.#starting.abort(Error("startup timeout"));
    }, deadline);
    const exchange = (post: () => void, accept: (data: any) => void) => new Promise<void>((resolve, reject) => {
      current();
      this.#starting = { worker, abort: reject };
      worker.onerror = () => reject(Error("Worker startup"));
      worker.onmessage = ({ data }) => {
        try {
          accept(data);
          resolve();
        } catch (error) {
          reject(error);
        }
      };
      post();
    });
    try {
      await exchange(() => {
        const bytes = this.#wasm.slice(0);
        worker.postMessage({ op: "init", bytes, table }, [bytes, table]);
      }, data => {
        if (data.error || data.build !== pin.id || data.protocol !== protocol || data.role !== "state" ||
            data.workerSource !== pin.stateWorkerSource || data.glueSource !== pin.glueSource ||
            data.stateTable !== pin.stateTable) throw Error(data.error ?? "mixed handshake");
      });
      // D-308: one untimed warm-up step per demo on its initial state, so the first timed step after a (re)start
      // never pays the cold scheduler path. Its reply (ok or refused) is discarded; a fault fails the start.
      for (const demo of demos) {
        if (!demo.warmup) continue;
        const { expected, bytes } = this.#frame(demo.id, demo.warmup[0], demo.initial, demo.warmup[1],
          { epoch: "0", revision: "0", generation: "0" });
        await exchange(() => worker.postMessage({ op: "step", frame: bytes }, [bytes.buffer]), data => {
          let header = "";
          try {
            if (data?.op === "step" && !data.error && data.reply instanceof Uint8Array) header = sections(data.reply)[0];
          } catch {}
          if (!header.startsWith(expected + ",")) throw Error("startup warm-up");
        });
      }
      current();
    } catch (error) {
      worker.terminate();
      throw error;
    } finally {
      clearTimeout(timer);
      worker.onmessage = worker.onerror = null;
      if (this.#starting?.worker === worker) this.#starting = undefined;
    }
    // A message or error from a Worker that is no longer the current one is discarded (R-WEB-02).
    worker.onmessage = ({ data }) => {
      if (this.#worker === worker) this.#reply(data);
    };
    worker.onerror = () => {
      if (this.#worker === worker) this.#fail(Error("state Worker failed"));
    };
    this.#worker = worker;
    this.#demos = demos;
  }

  /** Send one event. One step is in flight at a time (D-306); the controller's queue and watchdog own the rest. */
  step(demo: string, kind: string, state: string, payload: string, fence: Fence): Promise<StepReply> {
    if (!this.#worker) return Promise.reject(Error("unavailable"));
    if (this.#pending) return Promise.reject(Error("busy"));
    let framed: { expected: string; bytes: Uint8Array };
    try {
      framed = this.#frame(demo, kind, state, payload, fence);
    } catch (error) {
      return Promise.reject(error);
    }
    return new Promise<StepReply>((resolve, reject) => {
      this.#pending = { expected: framed.expected, resolve, reject };
      this.#worker!.postMessage({ op: "step", frame: framed.bytes }, [framed.bytes.buffer]);
    });
  }

  // One fenced step frame for this instance, and the fence prefix its reply header must echo.
  #frame(demo: string, kind: string, state: string, payload: string, fence: Fence) {
    const ids = {
      release: this.#pin.id, instance: this.#instance.toString(), epoch: canonical(fence.epoch),
      revision: canonical(fence.revision), event: (this.#event + 1n).toString(),
      generation: canonical(fence.generation),
    };
    const bytes = frame([JSON.stringify({ ...ids, demo, kind }), state, payload]);
    this.#event += 1n;
    return { expected: JSON.stringify(ids).slice(0, -1), bytes };
  }

  #reply(data: any) {
    const pending = this.#pending;
    if (!pending) return;
    let parts: string[] | undefined;
    try {
      if (data?.op === "step" && !data.error && data.reply instanceof Uint8Array) parts = sections(data.reply);
    } catch {}
    // A reply fenced to another instance or event is stale: discard it and keep waiting for the step's own reply.
    if (parts && !parts[0].startsWith(pending.expected + ",")) return;
    this.#pending = undefined;
    // An unfenced error (unreadable frame or Worker fault) belongs to the one step in flight (D-306): it carries one
    // code, never free text, and the Worker is terminated so the next start runs a clean instance (D-307).
    if (data?.op === "step" && data.error !== undefined) {
      this.terminate();
      pending.reject(Error(codes.includes(data.error) ? data.error : "malformed_protocol"));
      return;
    }
    try {
      if (data?.op !== "step") throw Error("malformed_protocol");
      if (data.error) throw Error(data.error);
      if (!parts) throw Error("malformed_protocol");
      const [header, nextState, intents] = parts;
      // The Worker echoes the whole fence in a fixed order: anything else is stale or forged.
      if (header === pending.expected + ',"status":"ok"}' && nextState !== undefined && intents !== undefined) {
        pending.resolve({ status: "ok", nextState, intents });
        return;
      }
      const prefix = pending.expected + ',"status":"refused","code":"';
      const code = header.startsWith(prefix) && nextState === undefined ? header.slice(prefix.length, -2) : "";
      if (!codes.includes(code) || header !== prefix + code + '"}') throw Error("stale");
      pending.resolve({ status: "refused", code });
    } catch (error) {
      pending.reject(error instanceof Error ? error : Error("malformed_protocol"));
    }
  }

  #fail(error: Error) {
    const pending = this.#pending;
    this.terminate();
    pending?.reject(error);
  }

  /** Terminate the state Worker: an in-flight step is discarded and commits nothing. */
  terminate() {
    this.#start += 1;
    // A start in progress ends its own Worker (once) when this abort reaches it.
    const starting = this.#starting;
    this.#starting = undefined;
    starting?.abort(Error("terminated"));
    const pending = this.#pending;
    this.#pending = undefined;
    if (this.#worker) {
      this.#worker.onmessage = this.#worker.onerror = null;
      this.#worker.terminate();
    }
    this.#worker = undefined;
    pending?.reject(Error("terminated"));
  }
}

function spec(demo: any): DemoSpec {
  const events: any[] = demo.events ?? [];
  const catalog: string[] = events.find(event => Array.isArray(event.payloads))?.payloads ?? [];
  const inputs: string[][] = demo.schema?.goals?.[events[0]?.goal]?.inputs ?? [];
  const fields: string[][] = events[0]?.fields ?? [];
  const sample = catalog[0] ?? "{" + fields.map(([name]) => JSON.stringify(name) + ":" + JSON.stringify(name)).join(",") + "}";
  const second = inputs[1]?.[0];
  const listed = events.find(event => Array.isArray(event.payloads) && event.payloads.length);
  const warmup: [string, string] | undefined = listed ? [listed.kind, listed.payloads[0]]
    : events[0] ? [events[0].kind, sample] : undefined;
  return {
    id: demo.id, file: demo.file ?? "", initial: demo.initial, kinds: events.map(event => event.kind), catalog,
    targets: demo.intents?.targets ?? [], source: demo.source ?? "", lock: demo.lock ?? "",
    artifacts: (demo.artifacts ?? []).map((artifact: any) => [artifact.id, artifact.text]),
    goal: events[0]?.goal ?? "",
    input: '{"state":' + demo.initial + (second ? "," + JSON.stringify(second) + ":" + sample : "") + "}",
    warmup,
  };
}

// The live preview lane (RFC 0008 §7, D-306). It owns the committed state of the active demo as opaque canonical bytes,
// sends one fenced step at a time, queues at most eight more events, and charges a slow or refused step to the demo
// without ever applying its next state or intents. Admission and validation stay in the Worker.
export type Intent = { kind: string; target: string };
export type Hooks = { stage0(kind: string, fields: Record<string, string>): boolean; changed(): void };
export type Port = Pick<StateHost, "start" | "step" | "terminate" | "running">;
type Sel = { sku: string; generation: bigint; committed?: bigint };
// `behind`: a step was running or waiting when the event was queued (R-WEB-03: such a select is refused).
type Item = { kind: string; payload: string; gesture: boolean; selector?: string; behind?: boolean };
type Run = {
  spec: DemoSpec; epoch: string; revision: bigint; generation: bigint; state: string; queue: Item[]; running?: Item;
  busy: boolean; selectors: Map<string, Sel>; serial: number; status: string; batch: number;
  intents: Intent[]; gesture: boolean;
};
export type LaneView = {
  id: string; status: string; queued: number; stepping: boolean; disabled: boolean; batch: number;
  intents: Intent[]; gesture: boolean; targets: string[];
  lines: { sku: string; name: string; price: string; quantity: string; selected: boolean; selector: string }[];
  total: string; catalog: { sku: string; name: string; price: string }[];
  fields: { name: string; value: string }[]; errors: { name: string; message: string }[];
};

export const maxQueued = 8;
export const maxFailures = 3;
const maxSelectors = 64;
const messages: Record<string, string> = {
  timeout: "A step took too long and was stopped. The last good state is kept.",
  worker_failed: "The preview worker stopped. The last good state is kept.",
  unavailable: "The preview could not start.",
  unsupported: "This browser is too old for the live preview; update it to use the demos.",
  disabled: "The preview stopped after three failed steps in a row. Reload the page to use it again.",
};
const refusal = "A step was refused. The last good state is kept.";

// One MessageChannel round trip: every task already queued (a Worker reply among them) runs first.
export function yieldOnce() {
  return new Promise<void>(resolve => {
    const channel = new MessageChannel();
    channel.port1.onmessage = () => {
      channel.port1.close();
      resolve();
    };
    channel.port2.postMessage(undefined);
  });
}

// Read canonical state or payload bytes for display: every number keeps its Velme text verbatim (R-WEB-03), so the
// page never rounds, reformats or computes a value no goal produced.
function parse(bytes: string): any {
  return (JSON.parse as (text: string, reviver: (key: string, value: unknown, context?: { source?: string }) => unknown) => any)(
    bytes, (_key, value, context) => typeof value === "number" ? context?.source ?? String(value) : value);
}

/**
 * D-312: the live preview shows Velme numbers as their source text, which needs JSON.parse source-text access (Chrome
 * and Edge 114+, Firefox 135+, Safari 18.4+). Detected once; without it no demo starts and no Worker is created.
 */
let sourceText: boolean | undefined;
export function previewSupported(): boolean {
  if (sourceText === undefined) {
    try {
      let seen = false;
      (JSON.parse as (text: string, reviver: (key: string, value: unknown, context?: { source?: string }) => unknown) => unknown)(
        "1", (_key, value, context) => (seen = context?.source === "1", value));
      sourceText = seen;
    } catch {
      sourceText = false;
    }
  }
  return sourceText;
}
export const previewUnsupported = messages.unsupported;

function text(value: string) {
  if (!(value as any).isWellFormed()) throw Error("malformed_protocol");
  return JSON.stringify(value);
}

export class DemoLane {
  #port: Port;
  #hooks: Hooks;
  #watchdog: number;
  #run?: Run;
  #disabled = new Set<string>();
  // Consecutive failures per demo for the page load (D-308): activation, Start over and leaving keep the count; only
  // a commit sets it to 0.
  #failures = new Map<string, number>();
  #starting?: Promise<void>;

  #supported: boolean;

  constructor(port: Port, hooks: Hooks, watchdog = 100, supported = previewSupported()) {
    this.#supported = supported;
    this.#port = port;
    this.#hooks = hooks;
    this.#watchdog = watchdog;
  }

  get active() {
    return this.#run?.spec.id;
  }

  /** Start a demo from its canonical initial state in `epoch`; the Worker starts now but a failure waits for an event. */
  activate(demo: DemoSpec, epoch: string) {
    if (this.#run?.running) this.#port.terminate();
    const run: Run = {
      spec: demo, epoch, revision: 0n, generation: 0n, state: demo.initial, queue: [], busy: false,
      selectors: new Map(), serial: 0, status: "", batch: 0, intents: [], gesture: false,
    };
    this.#run = run;
    this.#zero(run, "demo_activate", { demo: demo.id });
    if (!this.#supported) run.status = messages.unsupported;
    else if (this.#disabled.has(demo.id)) this.#off(run);
    else this.#ensure(run).catch(() => {});
    this.#hooks.changed();
  }

  deactivate() {
    this.#run = undefined;
    this.#port.terminate();
    this.#hooks.changed();
  }

  /** Back to the initial state: queued events are dropped and an in-flight reply is discarded when it arrives. */
  restart() {
    const run = this.#run;
    if (!run) return;
    run.revision += 1n;
    run.generation = 0n;
    run.state = run.spec.initial;
    run.queue = [];
    run.selectors.clear();
    run.intents = [];
    run.batch += 1;
    run.status = "";
    this.#zero(run, "demo_reset", { demo: run.spec.id });
    if (!this.#supported) run.status = messages.unsupported;
    else if (this.#disabled.has(run.spec.id)) this.#off(run);
    this.#hooks.changed();
  }

  /** Queue one event from the pane. At most eight wait behind the step in flight; the next is refused. */
  send(kind: string, args: string[], gesture: boolean) {
    const run = this.#run;
    if (!run || !run.spec.kinds.includes(kind)) return;
    if (!this.#supported) return this.#say(run, messages.unsupported);
    if (this.#disabled.has(run.spec.id)) return this.#say(run, messages.disabled);
    // P7p4b review finding 6: refuse before minting, so refused clicks never evict a committed selector.
    if (run.queue.length >= maxQueued) return this.#say(run, "Too many actions are waiting. This one was refused.");
    let item: Item;
    try {
      item = { ...this.#payload(run, kind, args), kind, gesture, behind: run.busy || run.queue.length > 0 };
    } catch {
      return this.#say(run, "That value cannot be sent.");
    }
    run.queue.push(item);
    this.#say(run, "");
    void this.#pump(run);
  }

  view(): LaneView | undefined {
    const run = this.#run;
    if (!run) return;
    let state: any = {};
    try {
      state = parse(run.state);
    } catch {}
    const picked = typeof state.selected === "string" ? run.selectors.get(state.selected) : undefined;
    const chosen = picked?.committed === run.generation ? picked : undefined;
    const lines = (Array.isArray(state.lines) ? state.lines : []).map((line: any) => ({
      sku: String(line.sku), name: String(line.name), price: String(line.price),
      quantity: String(line.quantity), selected: !!chosen && chosen.sku === line.sku,
      selector: chosen && chosen.sku === line.sku ? state.selected : "",
    }));
    const catalog = run.spec.catalog.map(payload => {
      const item = parse(payload);
      return { sku: String(item.sku), name: String(item.name), price: String(item.price) };
    });
    return {
      id: run.spec.id, status: run.status, queued: run.queue.length, stepping: !!run.running,
      disabled: this.#disabled.has(run.spec.id), batch: run.batch, intents: run.intents, gesture: run.gesture,
      targets: run.spec.targets, lines, total: state.total === undefined ? "" : String(state.total), catalog,
      fields: Array.isArray(state.fields) ? state.fields.map((f: any) => ({ name: String(f.name), value: String(f.value) })) : [],
      errors: Array.isArray(state.errors) ? state.errors.map((e: any) => ({ name: String(e.name), message: String(e.message) })) : [],
    };
  }

  // Every Stage 0 event names the epoch its run started in, so a late event of an earlier epoch is discarded there.
  #zero(run: Run, kind: string, fields: Record<string, string>) {
    return this.#hooks.stage0(kind, { ...fields, epoch: run.epoch });
  }

  #say(run: Run, status: string) {
    run.status = status;
    this.#hooks.changed();
  }

  #off(run: Run) {
    run.queue = [];
    run.status = messages.disabled;
    this.#zero(run, "demo_failed", {
      demo: run.spec.id, rev: String(run.revision), from: String(run.generation), code: "disabled",
    });
  }

  #payload(run: Run, kind: string, [first = "", second = ""]: string[]): { payload: string; selector?: string } {
    switch (kind) {
      case "add": {
        const payload = run.spec.catalog.find(item => JSON.parse(item).sku === first);
        if (!payload) throw Error("malformed_protocol");
        return { payload };
      }
      case "remove": return { payload: '{"sku":' + text(first) + "}" };
      case "select": {
        // Selectors are host-minted opaque ids; the table is bounded and forging one only selects a valid row.
        if (run.selectors.size >= maxSelectors) run.selectors.delete(run.selectors.keys().next().value!);
        const selector = "s" + ++run.serial;
        run.selectors.set(selector, { sku: first, generation: run.generation });
        return { payload: '{"selected":' + text(selector) + "}", selector };
      }
      case "commit": return { payload: '{"name":' + text(first) + ',"value":' + text(second) + "}" };
      case "reset": return { payload: "{}" };
    }
    throw Error("malformed_protocol");
  }

  // A selector still names a row only until the next commit, and only while that row is in the cart.
  #live(run: Run, selector: string) {
    const picked = run.selectors.get(selector);
    let lines: any[] = [];
    try {
      lines = JSON.parse(run.state).lines;
    } catch {}
    return !!picked && picked.committed === undefined && picked.generation === run.generation &&
      Array.isArray(lines) && lines.some(line => line.sku === picked.sku);
  }

  #ensure(run: Run) {
    if (this.#port.running) return Promise.resolve();
    this.#starting ??= this.#port.start().finally(() => {
      this.#starting = undefined;
    });
    return this.#starting.then(() => {
      if (this.#run !== run) throw Error("terminated");
    });
  }

  async #pump(run: Run) {
    if (run.busy) return;
    run.busy = true;
    try {
      while (this.#run === run) {
        const item = run.queue.shift();
        if (!item) break;
        this.#hooks.changed();
        if (item.selector && (item.behind || !this.#live(run, item.selector))) {
          this.#say(run, "That selection is out of date and was refused.");
          continue;
        }
        await this.#step(run, item);
      }
    } finally {
      run.busy = false;
    }
  }

  #fail(run: Run, code: string, rev: bigint, from: bigint, drop: boolean) {
    const failures = (this.#failures.get(run.spec.id) ?? 0) + 1;
    this.#failures.set(run.spec.id, failures);
    if (drop) run.queue = [];
    const last = failures >= maxFailures;
    if (last) this.#disabled.add(run.spec.id);
    this.#zero(run, "demo_failed", {
      demo: run.spec.id, rev: String(rev), from: String(from), code: last ? "disabled" : code,
    });
    if (last) run.queue = [];
    this.#say(run, last ? messages.disabled : messages[code] ?? refusal);
  }

  async #step(run: Run, item: Item) {
    const rev = run.revision;
    const from = run.generation;
    const fresh = () => this.#run === run && run.revision === rev && run.generation === from;
    const ids = { demo: run.spec.id, rev: String(rev), from: String(from) };
    run.running = item;
    this.#zero(run, "demo_step", ids);
    this.#hooks.changed();
    let outcome: StepReply | "timeout" | Error;
    try {
      await this.#ensure(run);
      outcome = fresh() ? await this.#guarded(run, item) : new Error("terminated");
    } catch (error) {
      outcome = error instanceof Error ? error : Error("worker_failed");
    }
    run.running = undefined;
    // Anything that changed under the step (reset, activation, a newer epoch) discards its reply: no commit, no intents.
    if (!fresh()) {
      this.#hooks.changed();
      return;
    }
    if (outcome === "timeout") return this.#fail(run, "timeout", rev, from, true);
    if (outcome instanceof Error) {
      const known = codes.includes(outcome.message);
      return this.#fail(run, known ? outcome.message : /handshake|startup|manifest|table/.test(outcome.message) ? "unavailable" : "worker_failed",
        rev, from, true);
    }
    if (outcome.status === "refused") return this.#fail(run, outcome.code, rev, from, false);
    // A commit Stage 0 refuses or discards (an id outside its grammar, a lane/Stage 0 desync) fails the step loudly
    // instead of freezing the demo: nothing is committed and it counts toward the Disable rule.
    if (!this.#zero(run, "demo_commit", ids)) return this.#fail(run, "malformed_protocol", rev, from, true);
    run.state = outcome.nextState;
    run.generation = from + 1n;
    this.#failures.delete(run.spec.id);
    if (item.selector) {
      const picked = run.selectors.get(item.selector);
      if (picked) picked.committed = run.generation;
    }
    run.intents = this.#intents(outcome.intents);
    run.gesture = item.gesture;
    run.batch += 1;
    this.#say(run, "");
  }

  // The watchdog bounds the page-observed round trip from post to reply (D-308). At expiry it yields once, so a reply
  // already queued behind page work (rendering, GC) wins, and only then terminates the Worker.
  #guarded(run: Run, item: Item) {
    return new Promise<StepReply | "timeout">((resolve, reject) => {
      let settled = false;
      const settle = (done: () => void) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        done();
      };
      const timer = setTimeout(() => void yieldOnce().then(() => settle(() => {
        this.#port.terminate();
        resolve("timeout");
      })), this.#watchdog);
      this.#port.step(run.spec.id, item.kind, run.state, item.payload,
        { epoch: run.epoch, revision: String(run.revision), generation: String(run.generation) }).then(
        reply => settle(() => resolve(reply)),
        error => settle(() => reject(error)));
    });
  }

  // The Worker already checked kinds and targets against the table; only targets that name a host element are kept.
  #intents(bytes: string): Intent[] {
    try {
      const list = JSON.parse(bytes);
      return Array.isArray(list) ? list.map((i: any) => ({ kind: String(i.kind), target: String(i.target) })).slice(0, 4) : [];
    } catch {
      return [];
    }
  }
}

/** Apply focus and scroll intents through the closed target map of the demo pane, never a query built from the target. */
export function applyIntents(pane: HTMLElement, targets: readonly string[], intents: readonly Intent[], gesture: boolean) {
  const elements = new Map<string, HTMLElement>();
  pane.querySelectorAll<HTMLElement>("[data-target]").forEach(element => elements.set(element.dataset.target!, element));
  const allowed = new Set(targets);
  let focus: HTMLElement | undefined;
  for (const { kind, target } of intents) {
    const element = elements.get(target);
    if (!element || !(allowed.has(target) || target.startsWith("cart.line:"))) continue;
    if (kind === "scroll") element.scrollIntoView({ block: "nearest" });
    else if (kind === "focus") focus = element;
  }
  // The last focus wins. It applies only for a gesture inside the pane while focus is still there (or nowhere because
  // the control that had it was just replaced), so an edit in the editor is never interrupted (WCAG 3.2.1, 3.2.2).
  const held = document.activeElement;
  if (focus && gesture && (pane.contains(held) || held === document.body)) focus.focus();
}
