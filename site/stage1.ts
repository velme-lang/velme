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
export type Asset = (path: string, cap: number) => Promise<ArrayBuffer>;
export type Digest = (bytes: ArrayBuffer) => Promise<string>;
/** Host-owned fence fields, each a canonical decimal u64. */
export type Fence = { epoch: string; revision: string; generation: string };
export type StepReply =
  | { status: "ok"; nextState: string; intents: string }
  | { status: "refused"; code: string };
export type DemoView = { id: string; initial: string; kinds: string[] };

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

function frame(fields: string[]) {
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

function sections(bytes: Uint8Array) {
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
  #demos: DemoView[] = [];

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
  get demos(): readonly DemoView[] {
    return this.#demos.map(demo => ({ ...demo, kinds: [...demo.kinds] }));
  }

  /** Verify the table and Worker entry against the snapshot, then create the state Worker and check its handshake. */
  async start() {
    this.terminate();
    const token = this.#start;
    const current = () => {
      if (token !== this.#start) throw Error("terminated");
    };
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
    const demos: DemoView[] = parsed.demos.map((demo: any) => ({
      id: demo.id, initial: demo.initial, kinds: demo.events.map((event: any) => event.kind),
    }));
    const worker = new Worker("/" + workerPath, { type: "module", name: "state" });
    this.#instance += 1n;
    let timer: number | undefined;
    try {
      await new Promise<void>((resolve, reject) => {
        this.#starting = { worker, abort: reject };
        timer = window.setTimeout(() => reject(Error("startup timeout")), deadline);
        worker.onerror = () => reject(Error("Worker startup"));
        worker.onmessage = ({ data }) => {
          if (data.error || data.build !== pin.id || data.protocol !== protocol || data.role !== "state" ||
              data.workerSource !== pin.stateWorkerSource || data.glueSource !== pin.glueSource ||
              data.stateTable !== pin.stateTable) reject(Error(data.error ?? "mixed handshake"));
          else resolve();
        };
        const bytes = this.#wasm.slice(0);
        worker.postMessage({ op: "init", bytes, table }, [bytes, table]);
      });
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
    let ids, bytes: Uint8Array;
    try {
      ids = {
        release: this.#pin.id, instance: this.#instance.toString(), epoch: canonical(fence.epoch),
        revision: canonical(fence.revision), event: (this.#event + 1n).toString(),
        generation: canonical(fence.generation),
      };
      bytes = frame([JSON.stringify({ ...ids, demo, kind }), state, payload]);
    } catch (error) {
      return Promise.reject(error);
    }
    this.#event += 1n;
    return new Promise<StepReply>((resolve, reject) => {
      this.#pending = { expected: JSON.stringify(ids).slice(0, -1), resolve, reject };
      this.#worker!.postMessage({ op: "step", frame: bytes }, [bytes.buffer]);
    });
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
    const starting = this.#starting;
    this.#starting = undefined;
    starting?.worker.terminate();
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
